//! Completed London days, using the final planner forecast and saved household-load samples.
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use chrono::{DateTime, Days, NaiveDate, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::ops::Range;

use crate::{
    history::History,
    modelling::{MAX_POWER_GAP_SECONDS, integrate_power},
    planner::{DemandForecast, london_today, stored_forecast},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
const MAX_DAYS: u64 = 90;
const GRACE_SECONDS: i64 = 2 * 3600;
const BATCH_SIZE: usize = 4;

pub(crate) fn day_bounds(day: NaiveDate) -> Range<i64> {
    let midnight = |date: NaiveDate| {
        date.and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono_tz::Europe::London)
            .single()
            .unwrap()
            .timestamp()
    };
    midnight(day)..midnight(day + Days::new(1))
}

#[derive(Default)]
pub(crate) struct IntegratedHousehold {
    pub energy: f64,
    pub covered: i64,
    pub latest_sample: Option<i64>,
    pub latest_measurement: Option<i64>,
    pub latest_valid: bool,
}

pub(crate) fn integrate_household(
    db: &Connection,
    bounds: &Range<i64>,
    from: i64,
    through: i64,
) -> Result<IntegratedHousehold, Error> {
    // Only the configured household sensor has valid status and entity provenance.
    // The shared loader rejects the derived AC balance and all assumed zeros.
    let points = crate::power_history::load(db, "household", from, through)?;
    let mut previous = None;
    let mut result = IntegratedHousehold::default();
    for point in &points {
        if bounds.contains(&point.at) {
            result.latest_valid = false;
        }
        let Some(reading) = &point.reading else {
            previous = None;
            continue;
        };
        let current = (point.at, reading.value);
        if let Some((last, last_entity)) = previous
            && last_entity == &reading.entity
            && let Some((kwh, seconds)) = integrate_power(last, current, bounds)
        {
            result.energy += kwh;
            result.covered += seconds;
        }
        if bounds.contains(&point.at) {
            result.latest_sample = Some(point.at);
            result.latest_measurement = result.latest_measurement.max(Some(reading.observed_at));
            result.latest_valid = true;
        }
        previous = Some((current, &reading.entity));
    }
    Ok(result)
}

fn actual_consumption(
    db: &Connection,
    bounds: &Range<i64>,
    recording_start: i64,
) -> Result<(Option<f64>, i64, Option<f64>), Error> {
    let result = integrate_household(
        db,
        bounds,
        (bounds.start - MAX_POWER_GAP_SECONDS).max(recording_start),
        bounds.end + MAX_POWER_GAP_SECONDS,
    )?;
    // Only a full day qualifies for forecast accuracy reporting.
    let actual = (result.covered == bounds.end - bounds.start && result.energy.is_finite())
        .then_some(result.energy);
    let recorded = (result.covered > 0 && result.energy.is_finite()).then_some(result.energy);
    Ok((actual, result.covered, recorded))
}

pub(crate) async fn reconcile(history: &History) -> Result<bool, Error> {
    let retention_days = history.config.days as u64;
    history
        .run(move |db| reconcile_at(db, Utc::now(), retention_days))
        .await
}

pub(crate) fn reconcile_at(
    db: &mut Connection,
    now: DateTime<Utc>,
    retention_days: u64,
) -> Result<bool, Error> {
    let today = london_today(now);
    let recording_start = crate::demand_today::recording_start(db)?;
    let mut pending = Vec::with_capacity(BATCH_SIZE);
    {
        let mut cached =
            db.prepare("SELECT actual_kwh, reconciled_at FROM household_actuals WHERE day=?1")?;
        for age in 1..=MAX_DAYS.min(retention_days + 1) {
            let day = today - Days::new(age);
            let bounds = day_bounds(day);
            if bounds.end <= recording_start {
                break; // Never create or revise pre-Step-5 historical records.
            }
            if now.timestamp() < bounds.end + GRACE_SECONDS {
                continue;
            }
            let retry_seconds = if age <= 3 { 3600 } else { 7 * 86400 };
            let mut rows = cached.query([day.to_string()])?;
            if let Some(row) = rows.next()?
                && (row.get::<_, Option<f64>>(0)?.is_some()
                    || now.timestamp() - row.get::<_, i64>(1)? < retry_seconds)
            {
                continue;
            }
            pending.push((day, bounds));
            if pending.len() == BATCH_SIZE {
                break;
            }
        }
    }
    if pending.is_empty() {
        return Ok(false);
    }
    let mut results = Vec::with_capacity(pending.len());
    for (day, bounds) in pending {
        let (actual, covered, recorded) = actual_consumption(db, &bounds, recording_start)?;
        results.push((day, actual, covered, recorded));
    }
    let tx = db.transaction()?;
    {
        let mut save = tx.prepare(
            "INSERT INTO household_actuals (day, actual_kwh, covered_seconds, reconciled_at, recorded_kwh)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(day) DO UPDATE SET actual_kwh=excluded.actual_kwh,
                 covered_seconds=excluded.covered_seconds, reconciled_at=excluded.reconciled_at,
                 recorded_kwh=excluded.recorded_kwh
             WHERE household_actuals.actual_kwh IS NULL",
        )?;
        for (day, actual, covered, recorded) in &results {
            save.execute(params![
                day.to_string(),
                actual,
                covered,
                now.timestamp(),
                recorded
            ])?;
        }
    }
    tx.commit()?;
    Ok(results.len() == BATCH_SIZE)
}

#[derive(Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum ActualStatus {
    Complete,
    Provisional,
    Incomplete,
    Unavailable,
    Pending,
}

#[derive(Serialize)]
struct Day {
    date: NaiveDate,
    day_type: Option<String>,
    usage_rating: Option<u8>,
    forecast: Option<DemandForecast>,
    forecast_at: Option<DateTime<Utc>>,
    forecast_origin: Option<String>,
    actual_demand_kwh: Option<f64>,
    recorded_kwh: Option<f64>,
    partial_first_day: bool,
    actual_status: ActualStatus,
    covered_seconds: Option<i64>,
    day_seconds: i64,
    reconciled_at: Option<DateTime<Utc>>,
    difference_kwh: Option<f64>,
    absolute_error_kwh: Option<f64>,
    percentage_error: Option<f64>,
}

#[derive(Serialize)]
struct Summary {
    valid_days: usize,
    total_predicted_kwh: f64,
    total_actual_kwh: f64,
    average_predicted_kwh: Option<f64>,
    average_actual_kwh: Option<f64>,
    mean_signed_error_kwh: Option<f64>,
    mean_absolute_error_kwh: Option<f64>,
    mean_absolute_percentage_error: Option<f64>,
}

fn summarize(days: &[Day]) -> Summary {
    let (mut valid, mut predicted, mut actual, mut signed, mut absolute) = (0, 0.0, 0.0, 0.0, 0.0);
    let (mut mape_count, mut mape_total) = (0, 0.0);
    for day in days {
        if let Some((forecast, measured)) = day.forecast.as_ref().zip(day.actual_demand_kwh)
            && let Some(difference) = day.difference_kwh
        {
            valid += 1;
            predicted += forecast.expected_demand_kwh;
            actual += measured;
            signed += difference;
            absolute += difference.abs();
            if let Some(percent) = day.percentage_error {
                mape_count += 1;
                mape_total += percent.abs();
            }
        }
    }
    let average = |total| (valid > 0).then(|| total / valid as f64);
    Summary {
        valid_days: valid,
        total_predicted_kwh: predicted,
        total_actual_kwh: actual,
        average_predicted_kwh: average(predicted),
        average_actual_kwh: average(actual),
        mean_signed_error_kwh: average(signed),
        mean_absolute_error_kwh: average(absolute),
        mean_absolute_percentage_error: (mape_count > 0).then(|| mape_total / mape_count as f64),
    }
}

#[derive(Serialize)]
struct Report {
    timezone: &'static str,
    summary: Summary,
    days: Vec<Day>,
}

fn report(
    db: &Connection,
    now: DateTime<Utc>,
    length: u64,
    retention_days: u64,
) -> Result<Report, Error> {
    let today = london_today(now);
    let recording_start = crate::demand_today::recording_start(db)?;
    let mut query = db.prepare(
        "WITH RECURSIVE dates(day) AS (
             VALUES (?1)
             UNION ALL SELECT date(day, '+1 day') FROM dates WHERE day < ?2
         )
         SELECT dates.day, p.day_type, p.usage_rating, p.demand_forecast, p.forecast_at, p.forecast_origin,
                a.actual_kwh, a.covered_seconds, a.reconciled_at, a.recorded_kwh
         FROM dates
         LEFT JOIN household_plans p ON p.plan_date=dates.day
         LEFT JOIN household_actuals a ON a.day=dates.day
         ORDER BY dates.day",
    )?;
    let mut rows = query.query([
        (today - Days::new(length)).to_string(),
        (today - Days::new(1)).to_string(),
    ])?;
    let mut days = Vec::with_capacity(length as usize);
    while let Some(row) = rows.next()? {
        let date: NaiveDate = row.get::<_, String>(0)?.parse()?;
        let bounds = day_bounds(date);
        let written_at: Option<i64> = row.get(4)?;
        let forecast = if written_at.is_none_or(|at| at < bounds.start) {
            // Step 2 snapshots were already write-protected after London midnight.
            stored_forecast(row.get(3)?)?
        } else {
            None
        };
        let actual_demand_kwh: Option<f64> = row.get(6)?;
        let covered_seconds: Option<i64> = row.get(7)?;
        let checked: Option<i64> = row.get(8)?;
        let actual_status = if actual_demand_kwh.is_some() {
            ActualStatus::Complete
        } else if checked.is_none() && bounds.end <= recording_start {
            ActualStatus::Unavailable
        } else if now.timestamp() < bounds.end + GRACE_SECONDS {
            ActualStatus::Provisional
        } else if let Some(seconds) = covered_seconds {
            if seconds > 0 {
                ActualStatus::Incomplete
            } else {
                ActualStatus::Unavailable
            }
        } else if bounds.end <= recording_start || date < today - Days::new(retention_days + 1) {
            ActualStatus::Unavailable
        } else {
            ActualStatus::Pending
        };
        let predicted = forecast
            .as_ref()
            .map(|forecast| forecast.expected_demand_kwh);
        let difference_kwh = actual_demand_kwh.zip(predicted).map(|(a, p)| a - p);
        let percentage_error = difference_kwh
            .zip(predicted)
            .filter(|(_, p)| *p > 0.)
            .map(|(difference, p)| difference / p * 100.)
            .filter(|value| value.is_finite());
        days.push(Day {
            date,
            day_type: row.get(1)?,
            usage_rating: row.get(2)?,
            forecast_at: written_at.and_then(|at| DateTime::from_timestamp(at, 0)),
            forecast_origin: row.get(5)?,
            forecast,
            actual_demand_kwh,
            recorded_kwh: row.get::<_, Option<f64>>(9)?.or(actual_demand_kwh),
            partial_first_day: recording_start > bounds.start && recording_start < bounds.end,
            actual_status,
            covered_seconds,
            day_seconds: bounds.end - bounds.start,
            reconciled_at: checked.and_then(|at| DateTime::from_timestamp(at, 0)),
            difference_kwh,
            absolute_error_kwh: difference_kwh.map(f64::abs),
            percentage_error,
        });
    }
    Ok(Report {
        timezone: "Europe/London",
        summary: summarize(&days),
        days,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Period {
    days: Option<u64>,
}

async fn accuracy(
    State(history): State<History>,
    Query(period): Query<Period>,
) -> Result<Json<Report>, (StatusCode, &'static str)> {
    let length = period.days.unwrap_or(7);
    if !matches!(length, 7 | 30 | 90) {
        return Err((StatusCode::BAD_REQUEST, "Use a period of 7, 30 or 90 days."));
    }
    let retention_days = history.config.days as u64;
    history
        .run(move |db| report(db, Utc::now(), length, retention_days))
        .await
        .map(Json)
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Household demand history is unavailable.",
            )
        })
}

pub(crate) fn router(history: History) -> Router {
    Router::new().route("/", get(accuracy)).with_state(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::HistoryConfig;

    fn instant(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }

    fn config(path: String) -> HistoryConfig {
        HistoryConfig {
            path,
            interval: 60,
            days: 30,
        }
    }

    fn insert_sample(
        db: &Connection,
        at: i64,
        watts: f64,
        metric: &str,
        status: &str,
    ) -> Result<(), Error> {
        let timestamp = DateTime::from_timestamp(at, 0).unwrap().to_rfc3339();
        db.execute(
            r#"INSERT INTO samples VALUES (?1, ?2, ?3, ?3, ?4, 'W', ?5,
                '{"entity_id":"sensor.household"}')"#,
            params![at, metric, timestamp, watts, status],
        )?;
        Ok(())
    }

    fn load_day(
        db: &Connection,
        bounds: &Range<i64>,
        watts: f64,
        omit_end: bool,
    ) -> Result<(), Error> {
        for at in (bounds.start..=bounds.end).step_by(60) {
            if omit_end && at == bounds.end {
                break;
            }
            insert_sample(db, at, watts, "household", "valid")?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn integrates_complete_spring_and_autumn_days_and_excludes_unreliable_readings() {
        let history = History::open(config(":memory:".into())).unwrap();
        history.run(|db| {
            for (day, hours) in [("2026-03-29", 23), ("2026-10-25", 25)] {
                let bounds = day_bounds(day.parse()?);
                assert_eq!(bounds.end - bounds.start, hours * 3600);
                load_day(db, &bounds, 500., false)?;
                insert_sample(db, bounds.start, 9000., "grid_import", "valid")?;
                insert_sample(db, bounds.start, 9000., "household_ac_balance", "derived")?;
                let (kwh, seconds, _) = actual_consumption(db, &bounds, i64::MIN)?;
                assert!((kwh.unwrap() - hours as f64 / 2.).abs() < 1e-9);
                assert_eq!(seconds, hours * 3600);
                db.execute(
                    "UPDATE samples SET status='estimated_with_assumed_zero' WHERE metric='household' AND sampled_at=?1",
                    [bounds.start + 3600],
                )?;
                let (kwh, coverage, _) = actual_consumption(db, &bounds, i64::MIN)?;
                assert_eq!(kwh, None);
                assert_eq!(coverage, seconds - 120);
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn overnight_grace_and_retry_survive_restart_without_rewriting_complete_days() {
        let path = std::env::temp_dir().join(format!(
            "hems-demand-accuracy-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let cfg = config(path.to_string_lossy().into());
        let late = instant("2026-12-02T01:59:59Z");
        let first_check = instant("2026-12-02T02:00:00Z");
        let day = london_today(late) - Days::new(1);
        let history = History::open(cfg.clone()).unwrap();
        history
            .run(move |db| {
                load_day(db, &day_bounds(day), 500., true)?;
                db.execute(
                    "UPDATE household_tracking SET started_at=?1",
                    [day_bounds(day).start],
                )?;
                reconcile_at(db, late, 30)?;
                let provisional = report(db, late, 7, 30)?.days.pop().unwrap();
                assert_eq!(provisional.actual_status, ActualStatus::Provisional);
                assert_eq!(provisional.actual_demand_kwh, None);
                reconcile_at(db, first_check, 30)?;
                let incomplete = report(db, first_check, 7, 30)?.days.pop().unwrap();
                assert_eq!(incomplete.actual_status, ActualStatus::Incomplete);
                assert_eq!(incomplete.covered_seconds, Some(86400 - 60));
                assert_eq!(incomplete.actual_demand_kwh, None);
                Ok(())
            })
            .await
            .unwrap();
        drop(history);

        let history = History::open(cfg).unwrap();
        history
            .run(move |db| {
                insert_sample(db, day_bounds(day).end, 500., "household", "valid")?;
                let second_check = instant("2026-12-02T03:00:00Z");
                reconcile_at(db, second_check, 30)?;
                let complete = report(db, second_check, 7, 30)?.days.pop().unwrap();
                assert_eq!(complete.actual_status, ActualStatus::Complete);
                assert!((complete.actual_demand_kwh.unwrap() - 12.).abs() < 1e-9);
                reconcile_at(db, instant("2026-12-02T09:00:00Z"), 30)?;
                let (count, last_checked): (u32, i64) = db.query_row(
                    "SELECT count(*), max(reconciled_at) FROM household_actuals WHERE day=?1",
                    [day.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                assert_eq!(count, 1);
                assert_eq!(last_checked, second_check.timestamp());
                Ok(())
            })
            .await
            .unwrap();
        drop(history);
        std::fs::remove_file(path).unwrap();
    }

    fn forecast(db: &Connection, day: &str, kwh: f64, stamp: Option<i64>) -> Result<(), Error> {
        let saved = serde_json::json!({
            "expected_demand_kwh": kwh,
            "model": {"baseline_rating": 4, "baseline_kwh": 8.5, "increment_kwh": 1.}
        });
        db.execute(
            "INSERT INTO household_plans
             (plan_date, usage_rating, day_type, notes, free_windows, demand_forecast, forecast_at)
             VALUES (?1, 7, 'in_office', '', '[]', ?2, ?3)",
            params![day, saved.to_string(), stamp],
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn calculates_errors_on_matching_days_and_excludes_today_and_late_forecasts() {
        let history = History::open(config(":memory:".into())).unwrap();
        history
            .run(|db| {
                let now = instant("2026-12-08T08:00:00Z");
                let after_midnight = instant("2026-12-06T00:00:00Z").timestamp();
                for (date, value, stamp) in [
                    ("2026-12-01", 10., None),
                    ("2026-12-02", 8., None),
                    ("2026-12-03", 0., None),
                    ("2026-12-04", 50., None),
                    ("2026-12-06", 90., Some(after_midnight)),
                    ("2026-12-08", 10., None),
                ] {
                    forecast(db, date, value, stamp)?;
                }
                for (day, actual) in [
                    ("2026-12-01", Some(12.)),
                    ("2026-12-02", Some(7.)),
                    ("2026-12-03", Some(3.)),
                    ("2026-12-04", None),
                    ("2026-12-05", Some(100.)),
                    ("2026-12-06", Some(100.)),
                    ("2026-12-08", Some(100.)),
                ] {
                    db.execute(
                        "INSERT INTO household_actuals (day, actual_kwh, covered_seconds, reconciled_at) VALUES (?1, ?2, 3600, ?3)",
                        params![day, actual, now.timestamp()],
                    )?;
                }

                let output = report(db, now, 7, 30)?;
                assert_eq!(output.days.len(), 7);
                assert_eq!(output.days[6].date.to_string(), "2026-12-07");
                assert_eq!(output.days[0].difference_kwh, Some(2.));
                assert_eq!(output.days[0].percentage_error, Some(20.));
                assert_eq!(output.days[1].difference_kwh, Some(-1.));
                assert_eq!(output.days[1].percentage_error, Some(-12.5));
                assert_eq!(output.days[2].absolute_error_kwh, Some(3.));
                assert_eq!(output.days[2].percentage_error, None);
                assert_eq!(output.days[3].actual_status, ActualStatus::Incomplete);
                assert!(output.days[4].forecast.is_none());
                assert!(output.days[5].forecast.is_none());
                assert_eq!(output.summary.valid_days, 3);
                assert_eq!(output.summary.total_predicted_kwh, 18.);
                assert_eq!(output.summary.total_actual_kwh, 22.);
                assert_eq!(output.summary.average_predicted_kwh, Some(6.));
                assert_eq!(output.summary.average_actual_kwh, Some(22. / 3.));
                assert_eq!(output.summary.mean_signed_error_kwh, Some(4. / 3.));
                assert_eq!(output.summary.mean_absolute_error_kwh, Some(2.));
                assert_eq!(output.summary.mean_absolute_percentage_error, Some(16.25));
                assert_eq!(report(db, now, 30, 30)?.days.len(), 30);
                assert_eq!(report(db, now, 90, 30)?.days.len(), 90);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn accuracy_api_is_read_only_and_validates_period() {
        let history = History::open(config(":memory:".into())).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!(
            "http://{}/api/demand-accuracy",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().nest("/api/demand-accuracy", router(history)),
            )
            .await
            .unwrap()
        });
        let client = reqwest::Client::new();
        for (suffix, expected) in [("", 7), ("?days=30", 30), ("?days=90", 90)] {
            let response: serde_json::Value = client
                .get(format!("{base}{suffix}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(response["days"].as_array().unwrap().len(), expected);
            assert_eq!(response["summary"]["valid_days"], 0);
        }
        assert_eq!(
            client
                .get(format!("{base}?days=5"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            client.post(&base).send().await.unwrap().status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        server.abort();
    }
}
