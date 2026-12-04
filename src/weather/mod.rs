//! Open-Meteo collection, cached planner forecasts and revision history.
mod provider;

use crate::{history::History, planner::london_today};
use chrono::{DateTime, Days, NaiveDate, Utc};
use reqwest::Client;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

type Error = Box<dyn std::error::Error + Send + Sync>;
const EXPIRY_SECONDS: i64 = 24 * 3600;
const ERA5_DELAY_DAYS: u64 = 7;
const ARCHIVE_BATCH_DAYS: u64 = 14;

#[derive(Clone)]
pub(crate) struct Config {
    location: String,
    latitude: f64,
    longitude: f64,
    refresh_seconds: i64,
    timeout_seconds: u64,
}

impl Config {
    pub(crate) fn from_env() -> Result<Option<Self>, Error> {
        fn setting<T: std::str::FromStr>(key: &str, default: T) -> Result<T, Error> {
            match std::env::var(key) {
                Ok(value) => value.parse().map_err(|_| format!("Invalid {key}").into()),
                Err(std::env::VarError::NotPresent) => Ok(default),
                Err(error) => Err(error.into()),
            }
        }
        if !setting("HEMS_WEATHER_ENABLED", false)? {
            return Ok(None);
        }
        Self {
            location: std::env::var("HEMS_WEATHER_LOCATION")
                .unwrap_or_default()
                .trim()
                .into(),
            latitude: setting("HEMS_WEATHER_LATITUDE", f64::NAN)?,
            longitude: setting("HEMS_WEATHER_LONGITUDE", f64::NAN)?,
            refresh_seconds: setting("HEMS_WEATHER_REFRESH_SECONDS", 10800)?,
            timeout_seconds: setting("HEMS_WEATHER_TIMEOUT_SECONDS", 10)?,
        }
        .validate()
        .map(Some)
    }

    fn validate(self) -> Result<Self, Error> {
        if self.location.is_empty()
            || self.location.chars().count() > 80
            || !(-90.0..=90.0).contains(&self.latitude)
            || !(-180.0..=180.0).contains(&self.longitude)
            || !(1800..=43200).contains(&self.refresh_seconds)
            || !(1..=30).contains(&self.timeout_seconds)
        {
            return Err("Weather requires a location name, valid coordinates, a 1800–43200 second refresh and a 1–30 second timeout".into());
        }
        Ok(self)
    }

    fn site(&self) -> String {
        format!("{},{}", self.latitude, self.longitude)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Forecast,
    Reanalysis,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Forecast => "forecast",
            Self::Reanalysis => "era5_reanalysis",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Daily {
    pub date: NaiveDate,
    weather_code: Option<u8>,
    min_c: Option<f64>,
    max_c: Option<f64>,
    sunrise: Option<DateTime<Utc>>,
    sunset: Option<DateTime<Utc>>,
    precipitation_probability_percent: Option<f64>,
    precipitation_mm: Option<f64>,
    sunshine_seconds: Option<f64>,
    shortwave_mj_m2: Option<f64>,
}

fn condition(code: u8) -> (&'static str, &'static str) {
    match code {
        0 => ("Clear sky", "sun"),
        1 => ("Mainly clear", "sun"),
        2 => ("Partly cloudy", "cloud"),
        3 => ("Overcast", "cloud"),
        45 => ("Fog", "fog"),
        48 => ("Freezing fog", "fog"),
        51 | 53 | 55 => ("Drizzle", "rain"),
        56 | 57 => ("Freezing drizzle", "rain"),
        61 | 63 | 65 => ("Rain", "rain"),
        66 | 67 => ("Freezing rain", "rain"),
        71 | 73 | 75 | 77 => ("Snow", "snow"),
        80..=82 => ("Rain showers", "rain"),
        85 | 86 => ("Snow showers", "snow"),
        95 | 97 => ("Thunderstorm", "storm"),
        96 | 99 => ("Thunder and hail", "storm"),
        _ => ("Unknown conditions", "cloud"),
    }
}

#[derive(Serialize)]
pub(crate) struct DayWeather {
    #[serde(flatten)]
    daily: Daily,
    condition: Option<&'static str>,
    icon: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct Status {
    location: String,
    provider: &'static str,
    freshness: &'static str,
    provider_status: &'static str,
    last_attempt_at: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    next_attempt_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    archive_last_success_at: Option<DateTime<Utc>>,
    archive_last_error: Option<String>,
}

impl Status {
    pub(crate) fn unavailable(config: &Config) -> Self {
        Self {
            location: config.location.clone(),
            provider: "Open-Meteo",
            freshness: "unavailable",
            provider_status: "pending",
            last_attempt_at: None,
            last_success_at: None,
            next_attempt_at: None,
            last_error: None,
            archive_last_success_at: None,
            archive_last_error: None,
        }
    }
}

#[derive(Default)]
struct Attempt {
    attempted_at: Option<i64>,
    succeeded_at: Option<i64>,
    next_at: i64,
    error: Option<String>,
    failures: u32,
    archive_through: Option<String>,
}

fn attempt(db: &Connection, site: &str, kind: Kind) -> Result<Attempt, Error> {
    Ok(db
        .query_row(
            "SELECT attempted_at, succeeded_at, next_at, error, failures, archive_through
         FROM weather_refresh WHERE site=?1 AND kind=?2",
            params![site, kind.as_str()],
            |row| {
                Ok(Attempt {
                    attempted_at: row.get(0)?,
                    succeeded_at: row.get(1)?,
                    next_at: row.get(2)?,
                    error: row.get(3)?,
                    failures: row.get(4)?,
                    archive_through: row.get(5)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

pub(crate) fn planner_forecast(
    db: &Connection,
    config: &Config,
    now: DateTime<Utc>,
) -> Result<(Status, BTreeMap<NaiveDate, DayWeather>), Error> {
    let site = config.site();
    let forecast = attempt(db, &site, Kind::Forecast)?;
    let archive = attempt(db, &site, Kind::Reanalysis)?;
    let timestamp = |value: Option<i64>| value.and_then(|v| DateTime::from_timestamp(v, 0));
    let mut status = Status::unavailable(config);
    status.last_attempt_at = timestamp(forecast.attempted_at);
    status.last_success_at = timestamp(forecast.succeeded_at);
    status.next_attempt_at = timestamp(forecast.attempted_at.map(|_| forecast.next_at));
    status.last_error = forecast.error;
    status.archive_last_success_at = timestamp(archive.succeeded_at);
    status.archive_last_error = archive.error;
    status.provider_status = if status.last_error.is_some() {
        "error"
    } else if status.last_success_at.is_some() {
        "ok"
    } else {
        "pending"
    };

    let mut weather = BTreeMap::new();
    if let Some(fetched) = forecast.succeeded_at {
        let age = now.timestamp() - fetched;
        status.freshness = if age >= EXPIRY_SECONDS {
            "expired"
        } else if age > config.refresh_seconds || status.last_error.is_some() {
            "stale"
        } else {
            "fresh"
        };
        if status.freshness != "expired" {
            let today = london_today(now);
            let mut query = db.prepare(
                "SELECT daily FROM weather_snapshots
                 WHERE site=?1 AND kind='forecast' AND target_day=?2
                 ORDER BY retrieved_at DESC LIMIT 1",
            )?;
            for n in 1..=7 {
                let date = today + Days::new(n);
                let raw: Option<String> = query
                    .query_row(params![site, date.to_string()], |r| r.get(0))
                    .optional()?;
                if let Some(raw) = raw {
                    let daily: Daily = serde_json::from_str(&raw)?;
                    if daily.date == date {
                        let (description, icon) = daily.weather_code.map(condition).unzip();
                        weather.insert(
                            date,
                            DayWeather {
                                daily,
                                condition: description,
                                icon,
                            },
                        );
                    }
                }
            }
        }
    }
    Ok((status, weather))
}

pub(crate) struct Collector {
    config: Config,
    client: Client,
    // The existing collector owns this state. Only one tick can fetch at a time.
    schedules: Option<[i64; 2]>,
    #[cfg(test)]
    endpoint_override: Option<reqwest::Url>,
}

impl Collector {
    pub(crate) fn new(config: Config) -> Result<Self, Error> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(config.timeout_seconds))
            .build()?;
        Ok(Self {
            config,
            client,
            schedules: None,
            #[cfg(test)]
            endpoint_override: None,
        })
    }

    pub(crate) async fn tick(&mut self, history: &History) -> Result<(), Error> {
        let site = self.config.site();
        let now = Utc::now();
        let schedules = match self.schedules {
            Some(next) => next,
            None => {
                let site = site.clone();
                let refresh = self.config.refresh_seconds;
                let next = history
                    .run(move |db| {
                        let forecast = attempt(db, &site, Kind::Forecast)?;
                        let next_forecast = if forecast.error.is_none() {
                            forecast.succeeded_at.map_or(0, |at| at + refresh)
                        } else {
                            forecast.next_at
                        };
                        Ok([next_forecast, attempt(db, &site, Kind::Reanalysis)?.next_at])
                    })
                    .await?;
                self.schedules = Some(next);
                next
            }
        };
        let Some(index) = schedules.iter().position(|&next| next <= now.timestamp()) else {
            return Ok(());
        };
        let kind = [Kind::Forecast, Kind::Reanalysis][index];
        let cache_site = site.clone();
        let prior = history
            .run(move |db| attempt(db, &cache_site, kind))
            .await?;
        let (start, end) = requested_days(
            kind,
            now,
            prior
                .archive_through
                .as_deref()
                .map(str::parse)
                .transpose()?,
        );
        let url = provider::url(&self.config, kind, start, end);
        #[cfg(test)]
        let url = self.endpoint_override.clone().unwrap_or(url);
        let snapshots = provider::fetch(&self.client, url, start, end).await;
        let finished = Utc::now();
        let metadata = outcome(
            prior,
            kind,
            now,
            finished,
            end,
            self.config.refresh_seconds,
            snapshots.as_ref().err().copied(),
        );
        let next_at = metadata.next_at;
        // Apply an in-memory cooldown even if SQLite is busy; the next tick
        // must not issue another external request for the same attempt.
        self.schedules.as_mut().unwrap()[index] = next_at;
        history
            .run(move |db| persist(db, &site, kind, finished, metadata, snapshots.ok()))
            .await
    }
}

fn requested_days(
    kind: Kind,
    now: DateTime<Utc>,
    through: Option<NaiveDate>,
) -> (NaiveDate, NaiveDate) {
    let today = london_today(now);
    match kind {
        Kind::Forecast => (today, today + Days::new(8)),
        Kind::Reanalysis => {
            let end = today - Days::new(ERA5_DELAY_DAYS);
            let start = through
                .map_or(end, |day| day + Days::new(1))
                .clamp(end - Days::new(ARCHIVE_BATCH_DAYS - 1), end);
            (start, end)
        }
    }
}

fn outcome(
    mut previous: Attempt,
    kind: Kind,
    started: DateTime<Utc>,
    finished: DateTime<Utc>,
    end: NaiveDate,
    refresh_seconds: i64,
    error: Option<&str>,
) -> Attempt {
    previous.attempted_at = Some(started.timestamp());
    previous.error = error.map(str::to_owned);
    let delay = if error.is_some() {
        previous.failures = (previous.failures + 1).min(5);
        (300 * 2_i64.pow(previous.failures - 1)).min(3600)
    } else {
        previous.succeeded_at = Some(finished.timestamp());
        previous.failures = 0;
        if kind == Kind::Reanalysis {
            previous.archive_through = Some(end.to_string());
            // Due the next London day rather than or before the next UTC day.
            (london_today(finished) + Days::new(1))
                .and_hms_opt(4, 0, 0)
                .unwrap()
                .and_local_timezone(chrono_tz::Europe::London)
                .single()
                .unwrap()
                .timestamp()
                - finished.timestamp()
        } else {
            refresh_seconds
        }
    };
    previous.next_at = finished.timestamp() + delay;
    previous
}

fn persist(
    db: &mut Connection,
    site: &str,
    kind: Kind,
    now: DateTime<Utc>,
    metadata: Attempt,
    snapshots: Option<Vec<provider::Snapshot>>,
) -> Result<(), Error> {
    let tx = db.transaction()?;
    if let Some(snapshots) = snapshots {
        let mut previous = tx.prepare(
            "SELECT daily, hourly FROM weather_snapshots
             WHERE site=?1 AND kind=?2 AND target_day=?3 ORDER BY retrieved_at DESC LIMIT 1",
        )?;
        let mut insert = tx.prepare(
            "INSERT OR IGNORE INTO weather_snapshots (site, kind, target_day, retrieved_at, daily, hourly)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for snapshot in snapshots {
            let date = snapshot.daily.date;
            let daily = serde_json::to_string(&snapshot.daily)?;
            let hourly = serde_json::to_string(&snapshot.hourly)?;
            let prior: Option<(String, String)> = previous
                .query_row(params![site, kind.as_str(), date.to_string()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            if prior
                .as_ref()
                .is_none_or(|(d, h)| *d != daily || *h != hourly)
            {
                insert.execute(params![
                    site,
                    kind.as_str(),
                    date.to_string(),
                    now.timestamp(),
                    daily,
                    hourly
                ])?;
            }
        }
    }
    tx.execute(
        "INSERT INTO weather_refresh
             (site, kind, attempted_at, succeeded_at, next_at, error, failures, archive_through)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(site, kind) DO UPDATE SET attempted_at=excluded.attempted_at,
             succeeded_at=excluded.succeeded_at, next_at=excluded.next_at, error=excluded.error,
             failures=excluded.failures, archive_through=excluded.archive_through",
        params![
            site,
            kind.as_str(),
            metadata.attempted_at,
            metadata.succeeded_at,
            metadata.next_at,
            metadata.error,
            metadata.failures,
            metadata.archive_through
        ],
    )?;
    if kind == Kind::Reanalysis && metadata.error.is_none() {
        tx.execute(
            "DELETE FROM weather_snapshots WHERE rowid IN (
                SELECT rowid FROM weather_snapshots WHERE retrieved_at < ?1 LIMIT 1024
             )",
            [now.timestamp() - 400 * 86400],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
