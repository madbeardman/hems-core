//! Read-only heating monitor. One background task; the dashboard reads a cache.
mod protocol;
mod schedule;

use crate::history::History;
use axum::{Json, Router, extract::State, routing::get};
use chrono::{DateTime, Utc};
use protocol::{Attributes, Cloud, Failure};

const STALE_AFTER_SECONDS: i64 = 3600;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

#[derive(Clone, Copy)]
struct Timing {
    idle: Duration,
    active: Duration,
    timeout: Duration,
    connect: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(60),
            active: Duration::from_secs(15),
            timeout: Duration::from_secs(20),
            connect: Duration::from_secs(10),
        }
    }
}
impl Timing {
    fn normal(self, demand: Option<bool>) -> Duration {
        if demand == Some(true) {
            self.active
        } else {
            self.idle
        }
    }
    fn backoff(self, failures: u32, retry_after: Option<Duration>) -> Duration {
        let base = self
            .idle
            .as_secs()
            .saturating_mul(1u64 << failures.saturating_sub(1).min(8))
            .min(300);
        Duration::from_secs(base).max(retry_after.unwrap_or_default())
    }
}

struct Config {
    username: String,
    password: String,
    device: Option<u64>,
    timing: Timing,
}
enum Configuration {
    Disabled,
    Invalid,
    Enabled(Config),
}

fn config_from(mut get: impl FnMut(&str) -> Option<String>) -> Configuration {
    let enabled = get("SALUS_ENABLED").unwrap_or_else(|| "false".into());
    match enabled.trim().to_ascii_lowercase().as_str() {
        "false" | "0" => return Configuration::Disabled,
        "true" | "1" => {}
        _ => return Configuration::Invalid,
    }
    let parse = (|| {
        let username = get("SALUS_USERNAME").filter(|v| !v.trim().is_empty())?;
        let password = get("SALUS_PASSWORD").filter(|v| !v.is_empty())?;
        let device = match get("SALUS_DEVICE_ID").filter(|v| !v.trim().is_empty()) {
            Some(v) => Some(v.trim().parse::<u64>().ok().filter(|id| *id > 0)?),
            None => None,
        };
        let mut duration = |key, default, min, max| {
            let v = get(key).map_or(Some(default), |s| s.trim().parse::<u64>().ok())?;
            (min..=max).contains(&v).then(|| Duration::from_secs(v))
        };
        let timing = Timing {
            idle: duration("SALUS_POLL_INTERVAL_IDLE_SECONDS", 60, 5, 300)?,
            active: duration("SALUS_POLL_INTERVAL_ACTIVE_SECONDS", 15, 5, 300)?,
            timeout: duration("SALUS_REQUEST_TIMEOUT_SECONDS", 20, 1, 120)?,
            connect: duration("SALUS_CONNECT_TIMEOUT_SECONDS", 10, 1, 120)?,
        };
        if timing.active > timing.idle || timing.connect > timing.timeout {
            return None;
        }
        Some(Config {
            username,
            password,
            device,
            timing,
        })
    })();
    parse.map_or(Configuration::Invalid, Configuration::Enabled)
}

fn binary(attrs: &Attributes, key: &str) -> Option<bool> {
    match attrs.get(key)?.value.as_str() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}
fn online(attrs: &Attributes) -> Option<bool> {
    match attrs.get("online")?.value.to_ascii_lowercase().as_str() {
        "true" | "1" | "online" | "on" => Some(true),
        "false" | "0" | "offline" | "off" => Some(false),
        _ => None,
    }
}
fn temperature(attrs: &Attributes, key: &str, target: bool) -> Option<f64> {
    let value = attrs.get(key)?.value.parse::<i32>().ok()? as f64 / 100.;
    let range = if target { 5.0..=35.0 } else { -30.0..=60.0 };
    range.contains(&value).then_some(value)
}

#[derive(Clone)]
struct Snapshot {
    demand: Option<bool>,
    current: Option<f64>,
    target: Option<f64>,
    online: Option<bool>,
    mode: &'static str,
    programme: [Option<[schedule::Period; 6]>; 7],
    timestamps: BTreeMap<String, DateTime<Utc>>,
}
impl Snapshot {
    fn parse(attrs: Attributes) -> Result<Self, Failure> {
        let demand = binary(&attrs, "A87");
        let current = temperature(&attrs, "A84", false);
        let target = temperature(&attrs, "A85", true);
        if demand.is_none() && current.is_none() && target.is_none() {
            return Err(Failure::new("invalid_thermostat_readings"));
        }
        let (off, frost, holiday, hold) = (
            binary(&attrs, "A89"),
            binary(&attrs, "A90"),
            binary(&attrs, "S10"),
            binary(&attrs, "A88"),
        );
        let mode = if off == Some(true) {
            "off"
        } else if holiday == Some(true) {
            "holiday"
        } else if frost == Some(true) {
            "frost_protection"
        } else if hold == Some(true) {
            "hold"
        } else if [off, frost, holiday, hold]
            .iter()
            .all(|v| *v == Some(false))
        {
            "automatic"
        } else {
            "unknown"
        };
        let programme = std::array::from_fn(|day| {
            attrs
                .get(&format!("A0{day}"))
                .and_then(|a| schedule::decode(&a.value))
        });
        let timestamps = attrs
            .iter()
            .filter_map(|(name, attr)| attr.updated.map(|t| (name.clone(), t)))
            .collect();
        Ok(Self {
            demand,
            current,
            target,
            online: online(&attrs),
            mode,
            programme,
            timestamps,
        })
    }
}

#[derive(Clone)]
struct Cache {
    enabled: bool,
    connection: &'static str,
    last_success: Option<DateTime<Utc>>,
    last_attempt: Option<DateTime<Utc>>,
    snapshot: Option<Snapshot>,
    polling: Duration,
    timeout: Duration,
    error: Option<&'static str>,
}
impl Cache {
    fn new(
        enabled: bool,
        connection: &'static str,
        timing: Timing,
        error: Option<&'static str>,
    ) -> Self {
        Self {
            enabled,
            connection,
            last_success: None,
            last_attempt: None,
            snapshot: None,
            polling: timing.idle,
            timeout: timing.timeout,
            error,
        }
    }
    fn success(&mut self, snapshot: Snapshot, at: DateTime<Utc>, timing: Timing) {
        self.polling = timing.normal(if snapshot.online == Some(false) {
            None
        } else {
            snapshot.demand
        });
        self.last_success = Some(at);
        self.snapshot = Some(snapshot);
        self.connection = "connected";
        self.error = None;
    }
    fn failure(&mut self, e: Failure, delay: Duration) {
        self.connection = "unavailable";
        self.polling = delay;
        self.error = Some(e.kind);
        // Keep the last successful snapshot, not a fabricated zero/off state.
    }
    fn view(&self, now: DateTime<Utc>) -> View {
        let age = self.last_success.map(|at| (now - at).num_seconds().max(0));
        let freshness = if !self.enabled {
            "disabled"
        } else if self.snapshot.is_none() {
            "unavailable"
        } else if age.is_none_or(|age| age > STALE_AFTER_SECONDS) {
            "stale"
        } else if self.connection != "connected" {
            "last_known"
        } else if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.online == Some(false))
        {
            "device_offline"
        } else {
            "fresh"
        };
        let s = self.snapshot.as_ref();
        let next = s.and_then(|s| schedule::next(&s.programme, now));
        View {
            enabled: self.enabled,
            connection_status: self.connection,
            thermostat_online: s.and_then(|s| s.online),
            heating_demand: s.and_then(|s| s.demand),
            current_temperature_c: s.and_then(|s| s.current),
            target_temperature_c: s.and_then(|s| s.target),
            operating_mode: s.map_or("unknown", |s| s.mode),
            next_normal_session: next,
            last_successful_retrieval_at: self.last_success,
            last_attempt_at: self.last_attempt,
            source_attribute_timestamps: s.map(|s| s.timestamps.clone()).unwrap_or_default(),
            polling_interval_seconds: (!matches!(
                self.connection,
                "disabled" | "configuration_error"
            ))
            .then_some(self.polling.as_secs()),
            request_timeout_seconds: self.timeout.as_secs(),
            freshness,
            last_error: self.error,
            age_seconds: age,
            stale_after_seconds: STALE_AFTER_SECONDS,
        }
    }
}
#[derive(Serialize)]
struct View {
    enabled: bool,
    connection_status: &'static str,
    thermostat_online: Option<bool>,
    heating_demand: Option<bool>,
    current_temperature_c: Option<f64>,
    target_temperature_c: Option<f64>,
    operating_mode: &'static str,
    next_normal_session: Option<schedule::Next>,
    last_successful_retrieval_at: Option<DateTime<Utc>>,
    last_attempt_at: Option<DateTime<Utc>>,
    source_attribute_timestamps: BTreeMap<String, DateTime<Utc>>,
    polling_interval_seconds: Option<u64>,
    request_timeout_seconds: u64,
    freshness: &'static str,
    last_error: Option<&'static str>,
    age_seconds: Option<i64>,
    stale_after_seconds: i64,
}
#[derive(Clone)]
pub(crate) struct HeatingState(Arc<RwLock<Cache>>);
impl HeatingState {
    fn new(cache: Cache) -> Self {
        Self(Arc::new(RwLock::new(cache)))
    }
    fn update(&self, f: impl FnOnce(&mut Cache)) {
        f(&mut self.0.write().unwrap_or_else(|p| p.into_inner()));
    }
}
async fn status(State(state): State<HeatingState>) -> Json<View> {
    Json(
        state
            .0
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .view(Utc::now()),
    )
}
pub(crate) fn router(state: HeatingState) -> Router {
    Router::new().route("/", get(status)).with_state(state)
}

// Observations, never inferred transition times. Record only initial/recovery,
// changed demand, and thirty-minute checkpoints.
#[derive(Default)]
struct Recorder {
    last: Option<(bool, DateTime<Utc>)>,
    gap: bool,
}
impl Recorder {
    async fn observe(&mut self, history: &History, snapshot: &Snapshot, at: DateTime<Utc>) {
        let Some(demand) = snapshot.demand.filter(|_| snapshot.online != Some(false)) else {
            self.gap = true;
            return;
        };
        let kind = match self.last {
            None => "initial",
            Some(_) if self.gap => "recovery",
            Some((previous, _)) if previous != demand => "transition",
            Some((_, previous)) if (at - previous).num_seconds() >= 1800 => "checkpoint",
            _ => return,
        };
        let source = snapshot.timestamps.get("A87").map(|t| t.timestamp_millis());
        let (current, target) = (snapshot.current, snapshot.target);
        let result=history.run(move|db|{
            db.execute("INSERT INTO heating_demand_observations(observed_at_ms,demand_on,source_updated_at_ms,temperature_c,target_c,kind) VALUES (?1,?2,?3,?4,?5,?6)",
                rusqlite::params![at.timestamp_millis(),demand,source,current,target,kind])?;
            Ok(())
        }).await;
        if result.is_ok() {
            self.last = Some((demand, at));
            self.gap = false;
        } else {
            if !self.gap {
                eprintln!(
                    "Heating observation persistence failed; retrying on the next valid observation"
                );
            }
            self.gap = true;
        }
        // Keep the prior persisted marker if a transaction fails. Never log raw
        // provider bodies/errors; the next observation retries persistence.
    }
}

async fn poll(
    mut cloud: Cloud,
    state: HeatingState,
    history: History,
    timing: Timing,
    mut stop: watch::Receiver<bool>,
) {
    let mut failures = 0u32;
    let mut recorder = Recorder::default();
    loop {
        if *stop.borrow() {
            break;
        }
        state.update(|cache| cache.last_attempt = Some(Utc::now()));
        let reading = tokio::select! {
            biased;
            _=stop.changed()=>break,
            result=cloud.read()=>result.and_then(Snapshot::parse),
        };
        let at = Utc::now();
        let delay = match reading {
            Ok(snapshot) => {
                failures = 0;
                let delay = timing.normal(if snapshot.online == Some(false) {
                    None
                } else {
                    snapshot.demand
                });
                // Publish the cache before interacting with the existing DB.
                state.update(|cache| cache.success(snapshot.clone(), at, timing));
                recorder.observe(&history, &snapshot, at).await;
                delay
            }
            Err(e) => {
                failures = failures.saturating_add(1);
                recorder.gap = true;
                let delay = timing.backoff(failures, e.retry_after);
                state.update(|cache| cache.failure(e, delay));
                delay
            }
        };
        tokio::select! { biased; _=stop.changed()=>break, _=tokio::time::sleep(delay)=>{} }
    }
}

pub(crate) fn start(
    history: History,
    stop: watch::Receiver<bool>,
) -> (HeatingState, Option<JoinHandle<()>>) {
    start_config(
        config_from(|key| std::env::var(key).ok()),
        protocol::BASE,
        history,
        stop,
    )
}
fn start_config(
    config: Configuration,
    base: &str,
    history: History,
    stop: watch::Receiver<bool>,
) -> (HeatingState, Option<JoinHandle<()>>) {
    let config = match config {
        Configuration::Disabled => {
            return (
                HeatingState::new(Cache::new(false, "disabled", Timing::default(), None)),
                None,
            );
        }
        Configuration::Invalid => {
            return (
                HeatingState::new(Cache::new(
                    true,
                    "configuration_error",
                    Timing::default(),
                    Some("invalid_configuration"),
                )),
                None,
            );
        }
        Configuration::Enabled(c) => c,
    };
    let timing = config.timing;
    match Cloud::new(
        base,
        config.username,
        config.password,
        config.device,
        timing.timeout,
        timing.connect,
    ) {
        Ok(cloud) => {
            let state = HeatingState::new(Cache::new(true, "connecting", timing, None));
            let task = tokio::spawn(poll(cloud, state.clone(), history, timing, stop));
            (state, Some(task))
        }
        Err(e) => (
            HeatingState::new(Cache::new(
                true,
                "configuration_error",
                timing,
                Some(e.kind),
            )),
            None,
        ),
    }
}

#[cfg(test)]
mod tests;
