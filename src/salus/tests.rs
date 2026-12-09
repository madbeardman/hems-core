use super::*;
use crate::history::HistoryConfig;
use chrono::{NaiveTime, Timelike};
use protocol::Attribute;

const WEEKDAY: &str = "6XB08NA0;0A0=0A0A0C0FN?0";
const WEEKEND: &str = "80@09NA0;0A0=0B0@0C0G0?0";
fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}
fn attrs(demand: &str) -> Attributes {
    let mut a = Attributes::new();
    for (key, value) in [
        ("A84", "2000"),
        ("A85", "1900"),
        ("A87", demand),
        ("A88", "0"),
        ("A89", "0"),
        ("A90", "0"),
        ("S10", "0"),
        ("online", "1"),
    ] {
        a.insert(
            key.into(),
            Attribute {
                value: value.into(),
                updated: Some(utc("2026-12-07T18:00:00Z")),
            },
        );
    }
    for day in 0..7 {
        a.insert(
            format!("A0{day}"),
            Attribute {
                value: if day < 5 { WEEKDAY } else { WEEKEND }.into(),
                updated: None,
            },
        );
    }
    a
}
fn history() -> History {
    History::open(HistoryConfig {
        path: ":memory:".into(),
        interval: 60,
        days: 30,
    })
    .unwrap()
}
#[test]
fn configuration_safe_by_default_and_validation_is_nonfatal() {
    assert!(matches!(config_from(|_| None), Configuration::Disabled));
    assert!(matches!(
        config_from(|k| (k == "SALUS_ENABLED").then(|| "true".into())),
        Configuration::Invalid
    ));
    let config = config_from(|k| match k {
        "SALUS_ENABLED" => Some("true".into()),
        "SALUS_USERNAME" => Some("fixture".into()),
        "SALUS_PASSWORD" => Some("fixture".into()),
        _ => None,
    });
    let Configuration::Enabled(c) = config else {
        panic!("expected enabled");
    };
    assert_eq!(c.timing.idle.as_secs(), 60);
    assert_eq!(c.timing.active.as_secs(), 15);
    assert_eq!(c.timing.timeout.as_secs(), 20);
    assert_eq!(c.timing.connect.as_secs(), 10);
    assert!(c.device.is_none());
    assert!(matches!(
        config_from(|k| match k {
            "SALUS_ENABLED" => Some("true".into()),
            "SALUS_USERNAME" | "SALUS_PASSWORD" => Some("fixture".into()),
            "SALUS_POLL_INTERVAL_IDLE_SECONDS" => Some("0".into()),
            _ => None,
        }),
        Configuration::Invalid
    ));
}
#[test]
fn adaptive_polling_and_backoff() {
    let timing = Timing::default();
    assert_eq!(timing.normal(Some(false)).as_secs(), 60);
    assert_eq!(timing.normal(None).as_secs(), 60);
    assert_eq!(timing.normal(Some(true)).as_secs(), 15);
    assert_eq!(
        (1..=6)
            .map(|n| timing.backoff(n, None).as_secs())
            .collect::<Vec<_>>(),
        vec![60, 120, 240, 300, 300, 300]
    );
    assert_eq!(
        timing.backoff(1, Some(Duration::from_secs(500))).as_secs(),
        500
    );
}
#[test]
fn weekday_weekend_and_fractional_schedule_and_rejection() {
    let w = schedule::decode(WEEKDAY).unwrap();
    let got = w.map(|p| (p.time.hour(), p.time.minute(), p.target));
    assert_eq!(
        got,
        [
            (6, 40, 18.),
            (8, 30, 17.),
            (11, 0, 17.),
            (13, 0, 17.),
            (17, 0, 19.),
            (22, 30, 15.)
        ]
    );
    let got = schedule::decode(WEEKEND)
        .unwrap()
        .map(|p| (p.time.hour(), p.time.minute(), p.target));
    assert_eq!(
        got,
        [
            (8, 0, 16.),
            (9, 30, 17.),
            (11, 0, 17.),
            (13, 0, 18.),
            (16, 0, 19.),
            (23, 0, 15.)
        ]
    );
    assert_eq!(
        schedule::decode(&WEEKDAY.replacen("6XB0", "6XB5", 1)).unwrap()[0].target,
        18.5
    );
    for bad in [
        "",
        "6XB0",
        "6XB08NA0;0A0=0A0A0C0FN?X",
        "PXB08NA0;0A0=0A0A0C0FN?0",
        "6zB08NA0;0A0=0A0A0C0FN?0",
        "6X008NA0;0A0=0A0A0C0FN?0",
        "6XB06XB0;0A0=0A0A0C0FN?0",
    ] {
        assert!(schedule::decode(bad).is_none(), "{bad}");
    }
}
#[test]
fn next_period_week_rollover_midnight_identical_targets_and_missing_days() {
    let s = Snapshot::parse(attrs("0")).unwrap();
    let next = |now| schedule::next(&s.programme, utc(now)).unwrap();
    assert_eq!(
        next("2026-12-07T08:30:00Z").at.to_rfc3339(),
        "2026-12-07T11:00:00+00:00"
    );
    assert_eq!(next("2026-12-07T11:00:00Z").target_c, 17.);
    assert_eq!(
        next("2026-12-11T23:00:00Z").at.to_rfc3339(),
        "2026-12-12T08:00:00+00:00"
    );
    assert_eq!(
        next("2026-12-13T23:01:00Z").at.to_rfc3339(),
        "2026-12-14T06:40:00+00:00"
    );
    assert_eq!(next("2026-12-14T00:00:00Z").source_attribute, "A00");
    let mut p = s.programme;
    p[5] = None;
    assert!(schedule::next(&p, utc("2026-12-11T23:00:00Z")).is_none());
}
#[test]
fn dst_nonexistent_period_skipped_and_repeated_period_once() {
    let base =
        [(0, 30), (1, 30), (2, 30), (4, 0), (10, 0), (22, 0)].map(|(h, m)| schedule::Period {
            time: NaiveTime::from_hms_opt(h, m, 0).unwrap(),
            target: 18.,
        });
    let p = [Some(base); 7];
    let n = schedule::next(&p, utc("2027-03-28T00:45:00Z")).unwrap();
    assert_eq!(n.at.to_rfc3339(), "2027-03-28T02:30:00+01:00");
    let n = schedule::next(&p, utc("2027-10-31T00:00:00Z")).unwrap();
    assert_eq!(n.at.to_rfc3339(), "2027-10-31T01:30:00+01:00");
    let n = schedule::next(&p, utc("2027-10-31T00:45:00Z")).unwrap();
    assert_eq!(n.at.to_rfc3339(), "2027-10-31T02:30:00+00:00");
}
#[test]
fn missing_invalid_and_mode_attributes_preserve_valid_readings() {
    let mut a = attrs("1");
    a.remove("A85");
    a.get_mut("A84").unwrap().value = "garbage".into();
    a.get_mut("A00").unwrap().value = "bad".into();
    let s = Snapshot::parse(a).unwrap();
    assert_eq!(s.demand, Some(true));
    assert_eq!(s.current, None);
    assert_eq!(s.target, None);
    assert!(s.programme[0].is_none());
    for (key, mode) in [
        ("A89", "off"),
        ("S10", "holiday"),
        ("A90", "frost_protection"),
        ("A88", "hold"),
    ] {
        let mut a = attrs("0");
        a.get_mut(key).unwrap().value = "1".into();
        let s = Snapshot::parse(a).unwrap();
        assert_eq!(s.mode, mode);
        assert_eq!(s.target, Some(19.));
    }
    let mut a = attrs("2");
    a.remove("S10");
    let s = Snapshot::parse(a).unwrap();
    assert_eq!(s.mode, "unknown");
    assert_eq!(s.demand, None);
}
#[test]
fn last_known_cache_and_source_timestamp_independent_of_retrieval() {
    let timing = Timing::default();
    let mut cache = Cache::new(true, "connecting", timing, None);
    let at = utc("2026-12-07T19:00:00Z");
    cache.success(Snapshot::parse(attrs("1")).unwrap(), at, timing);
    let v = cache.view(at);
    assert_eq!(v.freshness, "fresh");
    assert_eq!(v.heating_demand, Some(true));
    assert_eq!(v.polling_interval_seconds, Some(15));
    assert_eq!(
        v.source_attribute_timestamps["A87"],
        utc("2026-12-07T18:00:00Z")
    );
    for seconds in [45, 60, 120, 3599, 3600] {
        assert_eq!(
            cache
                .view(at + chrono::Duration::seconds(seconds))
                .freshness,
            "fresh"
        );
    }
    assert_eq!(
        cache.view(at + chrono::Duration::seconds(3601)).freshness,
        "stale"
    );
    cache.failure(Failure::new("request_timeout"), Duration::from_secs(60));
    let v = cache.view(at + chrono::Duration::seconds(20));
    assert_eq!(v.freshness, "last_known");
    assert_eq!(v.connection_status, "unavailable");
    assert_eq!(v.current_temperature_c, Some(20.));
    assert_eq!(v.heating_demand, Some(true));
    assert_eq!(v.last_successful_retrieval_at, Some(at));
    assert_eq!(
        cache.view(at + chrono::Duration::seconds(3601)).freshness,
        "stale"
    );
    let mut a = attrs("1");
    a.get_mut("online").unwrap().value = "0".into();
    cache.success(Snapshot::parse(a).unwrap(), at, timing);
    let v = cache.view(at);
    assert_eq!(v.freshness, "device_offline");
    assert_eq!(v.polling_interval_seconds, Some(60));
}
#[tokio::test]
async fn persistence_only_transitions_checkpoints_and_recovery_not_each_poll() {
    let h = history();
    let mut r = Recorder::default();
    let at = utc("2026-12-07T19:00:00Z");
    let off = Snapshot::parse(attrs("0")).unwrap();
    let on = Snapshot::parse(attrs("1")).unwrap();
    r.observe(&h, &off, at).await;
    r.observe(&h, &off, at + chrono::Duration::seconds(60))
        .await;
    r.observe(&h, &on, at + chrono::Duration::seconds(120))
        .await;
    r.observe(&h, &on, at + chrono::Duration::seconds(135))
        .await;
    r.observe(&h, &on, at + chrono::Duration::seconds(1920))
        .await;
    let mut unknown = on.clone();
    unknown.demand = None;
    r.observe(&h, &unknown, at + chrono::Duration::seconds(1935))
        .await;
    r.observe(&h, &on, at + chrono::Duration::seconds(1950))
        .await;
    let mut offline = on.clone();
    offline.online = Some(false);
    r.observe(&h, &offline, at + chrono::Duration::seconds(1965))
        .await;
    h.run(move|db|{
        let mut q=db.prepare("SELECT kind,demand_on,observed_at_ms,source_updated_at_ms,temperature_c,target_c FROM heating_demand_observations ORDER BY id")?;
        let rows=q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,f64>(4)?,r.get::<_,f64>(5)?)))?.collect::<Result<Vec<_>,_>>()?;
        assert_eq!(rows.len(),4);assert_eq!(rows.iter().map(|r|r.0.as_str()).collect::<Vec<_>>(),vec!["initial","transition","checkpoint","recovery"]);
        assert_eq!(rows[1].2,at.timestamp_millis()+120000);assert_eq!(rows[1].3,utc("2026-12-07T18:00:00Z").timestamp_millis());assert_eq!(rows[1].4,20.);assert_eq!(rows[1].5,19.);
        Ok(())
    }).await.unwrap();
}
#[tokio::test]
async fn disabled_invalid_configuration_returns_no_task_or_cloud_state() {
    let (_tx, rx) = watch::channel(false);
    let h = history();
    let (state, task) = start_config(
        Configuration::Disabled,
        "http://127.0.0.1:1",
        h.clone(),
        rx.clone(),
    );
    assert!(task.is_none());
    assert!(!state.0.read().unwrap().view(Utc::now()).enabled);
    let (state, task) = start_config(Configuration::Invalid, "http://127.0.0.1:1", h.clone(), rx);
    assert!(task.is_none());
    let v = state.0.read().unwrap().view(Utc::now());
    assert!(v.enabled);
    assert_eq!(v.connection_status, "configuration_error");
    assert!(v.heating_demand.is_none());
}

#[tokio::test]
async fn single_background_poller_caches_api_reads_recovers_and_stops_without_overlap() {
    use axum::{
        extract::State,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Clone, Default)]
    struct Mock {
        auth: Arc<AtomicUsize>,
        calls: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }
    async fn auth(State(m): State<Mock>) -> Json<serde_json::Value> {
        m.auth.fetch_add(1, Ordering::SeqCst);
        Json(serde_json::json!({"userId":7,"securityToken":"private-fixture-token"}))
    }
    async fn read(State(m): State<Mock>) -> Response {
        let active = m.active.fetch_add(1, Ordering::SeqCst) + 1;
        m.max_active.fetch_max(active, Ordering::SeqCst);
        let call = m.calls.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(Duration::from_millis(100)).await;
        m.active.fetch_sub(1, Ordering::SeqCst);
        if call == 2 {
            return (StatusCode::BAD_GATEWAY, "private-fixture-error").into_response();
        }
        let demand = if call == 1 { "1" } else { "0" };
        format!("<response><A84>2000</A84><A85>1900</A85><A87>{demand}</A87><online>1</online></response>").into_response()
    }
    let mock = Mock::default();
    let upstream = Router::new()
        .route("/acc/applications/SalusService/sessions", post(auth))
        .route(
            "/zdk/services/zamapi/getDeviceAttributesWithValues",
            get(read),
        )
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let upstream_task = tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let (tx, rx) = watch::channel(false);
    let h = history();
    let config = Config {
        username: "fixture".into(),
        password: "fixture".into(),
        device: Some(42),
        timing: Timing {
            idle: Duration::from_secs(1),
            active: Duration::from_secs(1),
            timeout: Duration::from_secs(1),
            connect: Duration::from_secs(1),
        },
    };
    let (state, task) = start_config(Configuration::Enabled(config), &base, h.clone(), rx);
    let task = task.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let api = tokio::spawn(async move {
        axum::serve(listener, router(state)).await.unwrap();
    });
    let client = reqwest::Client::new();
    async fn view(client: &reqwest::Client, url: &str) -> serde_json::Value {
        client.get(url).send().await.unwrap().json().await.unwrap()
    }
    let live = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let v = view(&client, &url).await;
            if v["connection_status"] == "connected" {
                break v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(live["heating_demand"], true);
    // User-facing API requests do not create an upstream queue.
    for _ in 0..8 {
        let cached = view(&client, &url).await;
        assert_eq!(cached["heating_demand"], true);
        assert!(!cached.to_string().contains("private-fixture-token"));
    }
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        client.post(&url).send().await.unwrap().status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let failed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let v = view(&client, &url).await;
            if v["connection_status"] == "unavailable" {
                break v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(failed["heating_demand"], true);
    assert_eq!(failed["freshness"], "last_known");
    assert_eq!(failed["last_error"], "http_error");
    assert!(!failed.to_string().contains("private-fixture-error"));
    let recovered = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let v = view(&client, &url).await;
            if v["connection_status"] == "connected" && v["heating_demand"] == false {
                break v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(recovered["freshness"], "fresh");
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(mock.auth.load(Ordering::SeqCst), 1);
    assert_eq!(mock.max_active.load(Ordering::SeqCst), 1);
    h.run(|db| {
        let count: i64 = db.query_row(
            "SELECT count(*) FROM heating_demand_observations",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 2);
        Ok(())
    })
    .await
    .unwrap();
    upstream_task.abort();
    api.abort();
}
