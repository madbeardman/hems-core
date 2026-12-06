//! Live household load totals from the existing, persisted power samples.
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use chrono::{DateTime, Days, NaiveDate, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::{
    demand_accuracy::{IntegratedHousehold, day_bounds, integrate_household},
    history::History,
    modelling::MAX_POWER_GAP_SECONDS,
    planner::{DemandForecast, london_today, stored_forecast},
};

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(crate) fn recording_start(db: &Connection) -> Result<i64, Error> {
    Ok(db.query_row(
        "SELECT started_at FROM household_tracking WHERE id=1",
        [],
        |row| row.get(0),
    )?)
}

struct Cache {
    cursor: i64,
    measured: IntegratedHousehold,
}

fn cache(db: &Connection, day: NaiveDate) -> Result<Option<Cache>, Error> {
    Ok(db.query_row(
        "SELECT cursor_at, energy_kwh, covered_seconds, latest_sample_at, latest_measurement_at, latest_valid
         FROM household_live WHERE day=?1",
        [day.to_string()],
        |row| Ok(Cache {
            cursor: row.get(0)?,
            measured: IntegratedHousehold {
                energy: row.get(1)?, covered: row.get(2)?,
                latest_sample: row.get(3)?, latest_measurement: row.get(4)?,
                latest_valid: row.get(5)?,
            },
        }),
    ).optional()?)
}

/// Called only for a newly inserted household sample, within the sample transaction.
pub(crate) fn record_sample(db: &Connection, sampled_at: i64) -> Result<(), Error> {
    let started = recording_start(db)?;
    if sampled_at < started {
        return Ok(());
    }
    let day = london_today(DateTime::from_timestamp(sampled_at, 0).ok_or("Invalid sample time")?);
    let current = cache(db, day)?;
    update_day(db, day, sampled_at, started, current)?;

    // An out-of-order point just before midnight can change the next day's first
    // interval. Rebuild that one affected day if it already has a cache.
    let next = day + Days::new(1);
    if day_bounds(next).start - sampled_at <= MAX_POWER_GAP_SECONDS
        && let Some(existing) = cache(db, next)?
    {
        update_day(db, next, existing.cursor, started, None)?;
    }
    Ok(())
}

fn update_day(
    db: &Connection,
    day: NaiveDate,
    sampled_at: i64,
    started: i64,
    existing: Option<Cache>,
) -> Result<(), Error> {
    let bounds = day_bounds(day);
    let cursor = existing
        .as_ref()
        .map_or(sampled_at, |old| old.cursor.max(sampled_at));
    // Normally just the previous and new row are read. A newly inserted older
    // point requires rebuilding its bounded local day in timestamp order.
    let (from, mut total) = match existing {
        Some(old) if old.cursor < sampled_at => (old.cursor, old.measured),
        _ => (
            (bounds.start - MAX_POWER_GAP_SECONDS).max(started),
            IntegratedHousehold::default(),
        ),
    };
    let increment = integrate_household(db, &bounds, from, cursor)?;
    total.energy += increment.energy;
    total.covered += increment.covered;
    if increment.latest_sample.is_some() {
        total.latest_sample = increment.latest_sample;
        total.latest_measurement = total.latest_measurement.max(increment.latest_measurement);
    }
    total.latest_valid = increment.latest_valid;
    db.execute(
        "INSERT INTO household_live VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(day) DO UPDATE SET energy_kwh=excluded.energy_kwh,
           covered_seconds=excluded.covered_seconds, cursor_at=excluded.cursor_at,
           latest_sample_at=excluded.latest_sample_at, latest_measurement_at=excluded.latest_measurement_at,
           latest_valid=excluded.latest_valid",
        params![day.to_string(), total.energy, total.covered, cursor,
            total.latest_sample, total.latest_measurement, total.latest_valid],
    )?;
    Ok(())
}

#[derive(Serialize)]
struct Today {
    date: NaiveDate,
    timezone: &'static str,
    day_type: Option<String>,
    usage_rating: Option<u8>,
    forecast: Option<DemandForecast>,
    forecast_at: Option<DateTime<Utc>>,
    forecast_origin: Option<String>,
    predicted_kwh: Option<f64>,
    consumed_kwh: Option<f64>,
    percent_consumed: Option<f64>,
    remaining_kwh: Option<f64>,
    above_prediction_kwh: Option<f64>,
    covered_seconds: i64,
    elapsed_seconds: i64,
    coverage_percent: Option<f64>,
    status: &'static str,
    partial_first_day: bool,
    latest_valid_measurement_at: Option<DateTime<Utc>>,
    latest_measurement_confidence: &'static str,
    latest_valid_sample_at: Option<DateTime<Utc>>,
    recording_started_at: DateTime<Utc>,
}

fn report(db: &Connection, now: DateTime<Utc>) -> Result<Today, Error> {
    let date = london_today(now);
    let bounds = day_bounds(date);
    let started = recording_start(db)?;
    let elapsed = (now.timestamp() - bounds.start).clamp(0, bounds.end - bounds.start);
    let first_partial = started > bounds.start && started < bounds.end;
    let (day_type, usage_rating, raw, forecast_at, forecast_origin) = db
        .query_row(
            "SELECT day_type, usage_rating, demand_forecast, forecast_at, forecast_origin
         FROM household_plans WHERE plan_date=?1",
            [date.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?
        .unwrap_or_default();
    let forecast = if forecast_at.is_none_or(|at| at < bounds.start) {
        stored_forecast(raw)?
    } else {
        None
    };
    let predicted_kwh = forecast
        .as_ref()
        .map(|forecast| forecast.expected_demand_kwh);
    let measured = cache(db, date)?
        .filter(|cache| cache.cursor <= now.timestamp())
        .map_or_else(IntegratedHousehold::default, |cache| cache.measured);
    let consumed_kwh =
        (measured.covered > 0 && measured.energy.is_finite()).then_some(measured.energy);
    let paired = consumed_kwh.zip(predicted_kwh);
    let percent_consumed = paired
        .filter(|(_, predicted)| *predicted > 0.)
        .map(|(actual, predicted)| (actual / predicted) * 100.)
        .filter(|value| value.is_finite());
    let latest_valid_measurement_at = measured
        .latest_measurement
        .and_then(|at| DateTime::from_timestamp(at, 0));
    let latest_valid_sample_at = measured
        .latest_sample
        .and_then(|at| DateTime::from_timestamp(at, 0));
    // A successfully retrieved unchanged state remains a lower-confidence
    // subtotal, while an expired or failed collection still marks it stale.
    let latest_unchanged = if let Some(at) = measured.latest_sample {
        crate::power_history::load(db, "household", at, at)?
            .first()
            .and_then(|point| point.reading.as_ref())
            .is_some_and(|reading| reading.unchanged)
    } else {
        false
    };
    let status = if consumed_kwh.is_none() {
        "unavailable"
    } else if !measured.latest_valid
        || !latest_unchanged
            && measured
                .latest_measurement
                .is_none_or(|at| now.timestamp() - at > 300)
        || measured
            .latest_sample
            .is_none_or(|at| now.timestamp() - at > 300)
    {
        "stale"
    } else if first_partial
        || measured
            .latest_sample
            .is_none_or(|at| measured.covered < at - bounds.start)
    {
        "incomplete"
    } else {
        "covered"
    };
    Ok(Today {
        date,
        timezone: "Europe/London",
        day_type,
        usage_rating,
        forecast,
        forecast_at: forecast_at.and_then(|at| DateTime::from_timestamp(at, 0)),
        forecast_origin,
        predicted_kwh,
        consumed_kwh,
        percent_consumed,
        remaining_kwh: paired.map(|(actual, predicted)| (predicted - actual).max(0.)),
        above_prediction_kwh: paired.map(|(actual, predicted)| (actual - predicted).max(0.)),
        covered_seconds: measured.covered,
        elapsed_seconds: elapsed,
        coverage_percent: (elapsed > 0).then(|| measured.covered as f64 / elapsed as f64 * 100.),
        status,
        partial_first_day: first_partial,
        latest_valid_measurement_at,
        latest_measurement_confidence: if latest_unchanged {
            "unchanged_state_estimate"
        } else if latest_valid_measurement_at.is_some() {
            "recent_report"
        } else {
            "unavailable"
        },
        latest_valid_sample_at,
        recording_started_at: DateTime::from_timestamp(started, 0)
            .ok_or("Invalid recording start")?,
    })
}

async fn today(State(history): State<History>) -> Result<Json<Today>, (StatusCode, &'static str)> {
    history
        .run(|db| report(db, Utc::now()))
        .await
        .map(Json)
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Household demand today is unavailable.",
            )
        })
}

pub(crate) fn router(history: History) -> Router {
    Router::new().route("/", get(today)).with_state(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::HistoryConfig;
    use serde_json::json;

    fn at(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }
    fn instant(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).unwrap()
    }
    fn cfg(path: String) -> HistoryConfig {
        HistoryConfig {
            path,
            interval: 60,
            days: 30,
        }
    }
    fn set_start(db: &Connection, started: i64) -> Result<(), Error> {
        db.execute("UPDATE household_tracking SET started_at=?1", [started])?;
        Ok(())
    }
    fn forecast(db: &Connection, day: NaiveDate, kwh: f64, written: i64) -> Result<(), Error> {
        let value = json!({"expected_demand_kwh":kwh,"model":{"baseline_rating":4,"baseline_kwh":8.5,"increment_kwh":1.0}});
        db.execute(
            "INSERT INTO household_plans (plan_date, usage_rating, day_type, notes, free_windows, demand_forecast, forecast_at, forecast_origin)
             VALUES (?1, 10, 'non_working_day', '', '[]', ?2, ?3, 'manual')",
            params![day.to_string(), value.to_string(), written],
        )?;
        Ok(())
    }
    fn insert(
        db: &Connection,
        bucket: i64,
        watts: f64,
        status: &str,
        observed: i64,
        entity: &str,
    ) -> Result<(), Error> {
        let inserted = db.execute(
            "INSERT OR IGNORE INTO samples VALUES (?1,'household',?2,?3,?4,'W',?5,?6)",
            params![
                bucket,
                instant(bucket).to_rfc3339(),
                instant(observed).to_rfc3339(),
                watts,
                status,
                json!({"entity_id":entity}).to_string()
            ],
        )?;
        if inserted != 0 {
            record_sample(db, bucket)?;
        }
        Ok(())
    }
    fn complete_point(db: &Connection, bucket: i64, watts: f64) -> Result<(), Error> {
        insert(db, bucket, watts, "valid", bucket, "sensor.household")
    }

    #[tokio::test]
    async fn integrates_irregular_intervals_and_rebuilds_only_for_late_rows() {
        let history = History::open(cfg(":memory:".into())).unwrap();
        history
            .run(|db| {
                let start = at("2026-12-04T00:00:00Z").timestamp();
                set_start(db, start)?;
                for (offset, watts) in [(0, 0.), (90, 3600.), (150, 3600.)] {
                    complete_point(db, start + offset, watts)?;
                }
                let first = report(db, instant(start + 150))?;
                assert_eq!(first.covered_seconds, 150);
                assert!((first.consumed_kwh.unwrap() - 0.105).abs() < 1e-10);
                // A late point changes the previously interpolated interval.
                complete_point(db, start + 30, 3600.)?;
                complete_point(db, start + 30, 9000.)?; // Duplicate bucket is ignored.
                let revised = report(db, instant(start + 150))?;
                assert!((revised.consumed_kwh.unwrap() - 0.135).abs() < 1e-10);
                assert_eq!(revised.covered_seconds, 150);
                assert_eq!(revised.status, "covered");

                insert(
                    db,
                    start + 210,
                    9000.,
                    "stale",
                    start + 210,
                    "sensor.household",
                )?;
                assert_eq!(report(db, instant(start + 210))?.status, "stale");
                complete_point(db, start + 270, 3600.)?;
                complete_point(db, start + 600, 3600.)?; // Excessive gap.
                insert(
                    db,
                    start + 660,
                    3600.,
                    "valid",
                    start + 200,
                    "sensor.household",
                )?;
                complete_point(db, start + 720, 3600.)?;
                complete_point(db, start + 780, 3600.)?;
                let gapped = report(db, instant(start + 780))?;
                assert_eq!(gapped.covered_seconds, 210);
                assert!((gapped.consumed_kwh.unwrap() - 0.195).abs() < 1e-10);
                assert_eq!(gapped.status, "incomplete");
                assert_eq!(report(db, instant(start + 1200))?.status, "stale");
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn real_ingestion_and_restart_preserve_first_day_cutoff_and_frozen_prediction() {
        let path = std::env::temp_dir().join(format!(
            "hems-demand-today-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let config = cfg(path.to_string_lossy().into());
        let start = at("2026-12-04T12:00:00Z");
        let day = london_today(start);
        let history = History::open(config.clone()).unwrap();
        history
            .run(move |db| {
                set_start(db, start.timestamp())?;
                forecast(db, day, 14.5, day_bounds(day).start - 3600)?;
                complete_point(db, start.timestamp() - 60, 3600.)?;
                let absent = report(db, start)?;
                assert!(absent.partial_first_day);
                assert_eq!(absent.consumed_kwh, None);
                assert_eq!(absent.predicted_kwh, Some(14.5));
                Ok(())
            })
            .await
            .unwrap();

        let payload = |t: DateTime<Utc>| {
            json!({"household":{"status":"valid","entity_id":"sensor.household",
            "reading":{"value":3600,"unit":"W","observed_at":t}}})
        };
        history
            .record("energy", payload(start), start)
            .await
            .unwrap();
        history
            .record("energy", payload(start), start)
            .await
            .unwrap();
        drop(history);
        let history = History::open(config).unwrap();
        let next = start + chrono::Duration::minutes(1);
        history.record("energy", payload(next), next).await.unwrap();
        history
            .run(move |db| {
                let today = report(db, next)?;
                assert!((today.consumed_kwh.unwrap() - 0.06).abs() < 1e-10);
                assert_eq!(today.predicted_kwh, Some(14.5));
                assert_eq!(today.usage_rating, Some(10));
                assert_eq!(today.latest_valid_measurement_at, Some(next));
                assert_eq!(today.status, "incomplete");
                assert_eq!(today.covered_seconds, 60);
                assert!(today.partial_first_day);
                assert_eq!(
                    today.forecast_at,
                    Some(instant(day_bounds(day).start - 3600))
                );
                let following = report(db, instant(day_bounds(day).end))?;
                assert_eq!(following.consumed_kwh, None);
                assert_eq!(following.predicted_kwh, None);
                assert!(!following.partial_first_day);
                Ok(())
            })
            .await
            .unwrap();
        drop(history);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn compares_below_equal_above_and_zero_without_fabricating_a_forecast() {
        let history = History::open(cfg(":memory:".into())).unwrap();
        history
            .run(|db| {
                let start = at("2026-12-04T00:00:00Z").timestamp();
                let day = london_today(instant(start));
                set_start(db, start)?;
                forecast(db, day, 1., start - 1)?;
                for (offset, expected) in [
                    (0, None),
                    (100, Some(50.)),
                    (200, Some(100.)),
                    (300, Some(150.)),
                ] {
                    complete_point(db, start + offset, 18000.)?;
                    let today = report(db, instant(start + offset))?;
                    assert_eq!(today.percent_consumed, expected);
                    if let Some(percent) = expected {
                        assert_eq!(today.remaining_kwh, Some((1. - percent / 100.).max(0.)));
                        assert_eq!(
                            today.above_prediction_kwh,
                            Some((percent / 100. - 1.).max(0.))
                        );
                    }
                }
                db.execute("DELETE FROM household_plans", [])?;
                assert_eq!(report(db, instant(start + 300))?.predicted_kwh, None);
                forecast(db, day, 0., start - 1)?;
                let zero = report(db, instant(start + 300))?;
                assert_eq!(zero.percent_consumed, None);
                assert_eq!(zero.above_prediction_kwh, Some(1.5));
                db.execute("UPDATE household_plans SET forecast_at=?1", [start])?;
                assert!(report(db, instant(start + 300))?.predicted_kwh.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn live_endpoint_is_read_only_without_a_forecast_or_measurement() {
        let history = History::open(cfg(":memory:".into())).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/demand-today", listener.local_addr().unwrap());
        let app = Router::new().nest("/api/demand-today", router(history.clone()));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let response: serde_json::Value = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(response["status"], "unavailable");
        assert!(response["consumed_kwh"].is_null());
        assert!(response["predicted_kwh"].is_null());
        assert_eq!(
            client.post(&base).send().await.unwrap().status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        history
            .run(|db| {
                let count: i64 =
                    db.query_row("SELECT count(*) FROM household_live", [], |row| row.get(0))?;
                assert_eq!(count, 0);
                Ok(())
            })
            .await
            .unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn finalizes_new_london_days_with_same_method_and_preserves_old_records() {
        let history = History::open(cfg(":memory:".into())).unwrap();
        history.run(|db| {
            for (date, hours) in [("2026-03-29", 23), ("2026-10-25", 25)] {
                let day: NaiveDate = date.parse()?;
                let bounds = day_bounds(day);
                assert_eq!(bounds.end - bounds.start, hours * 3600);
                set_start(db, bounds.start)?;
                db.execute("INSERT INTO household_actuals (day, actual_kwh, covered_seconds, reconciled_at) VALUES (?1, 8., 86400, 1)",
                    [(day - Days::new(1)).to_string()])?;
                // Real elapsed seconds, including both occurrences of the folded hour.
                for offset in (0..=hours * 3600).step_by(120) {
                    complete_point(db, bounds.start + offset, 1000.)?;
                }
                let at = instant(bounds.end + 7200);
                crate::demand_accuracy::reconcile_at(db, at, 30)?;
                crate::demand_accuracy::reconcile_at(db, at, 30)?;
                let (actual, recorded, covered): (f64, f64, i64) = db.query_row(
                    "SELECT actual_kwh, recorded_kwh, covered_seconds FROM household_actuals WHERE day=?1",
                    [date], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                assert!((actual - hours as f64).abs() < 1e-8);
                assert_eq!(actual, recorded);
                assert_eq!(covered, hours * 3600);
                let (old, count): (f64, u32) = db.query_row(
                    "SELECT actual_kwh, (SELECT count(*) FROM household_actuals) FROM household_actuals WHERE day=?1",
                    [(day - Days::new(1)).to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?;
                assert_eq!(old, 8.);
                assert_eq!(count, 2); // No earlier dates were reconstructed.
                db.execute("DELETE FROM household_actuals", [])?;
            }

            let start = at("2026-12-04T12:00:00Z").timestamp();
            set_start(db, start)?;
            complete_point(db, start, 1000.)?;
            complete_point(db, start + 60, 1000.)?;
            let day = london_today(instant(start));
            let next = instant(day_bounds(day).end + 7200);
            crate::demand_accuracy::reconcile_at(db, next, 30)?;
            let (actual, recorded, coverage): (Option<f64>, f64, i64) = db.query_row(
                "SELECT actual_kwh, recorded_kwh, covered_seconds FROM household_actuals WHERE day=?1",
                [day.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            assert_eq!(actual, None);
            assert!((recorded - 1. / 60.).abs() < 1e-10);
            assert_eq!(coverage, 60);
            Ok(())
        }).await.unwrap();
    }
}
