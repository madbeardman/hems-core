//! Date-scoped forecast availability. The existing history collector is the
//! only upstream reader; the dashboard uses its observations and snapshots.
use crate::{
    api::{CollectionConfig, FORECAST_INPUTS, forecast_orientation},
    history::{History, target_day},
};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use chrono::{DateTime, Duration, Utc};
use rusqlite::params;
use serde_json::{Value, json};

pub fn router(history: History, config: CollectionConfig) -> Router {
    Router::new()
        .route("/", get(get_forecasts))
        .with_state((history, config))
}

async fn get_forecasts(
    State((history, config)): State<(History, CollectionConfig)>,
) -> Result<Json<Value>, StatusCode> {
    view(
        &history,
        config.forecast_entities,
        config.forecast_confirmed,
        Utc::now(),
    )
    .await
    .map(Json)
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

fn usable(entry: &Value) -> bool {
    entry["status"] == "valid"
        && entry["reading"]["unit"] == "kWh"
        && entry["reading"]["value"]
            .as_f64()
            .is_some_and(|n| n.is_finite() && n >= 0.0)
}

async fn view(
    history: &History,
    ids: Vec<String>,
    confirmed: bool,
    now: DateTime<Utc>,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let latest = history
        .forecast_observations
        .lock()
        .map_err(|_| "forecast lock poisoned")?
        .clone();
    let today = now.with_timezone(&chrono_tz::Europe::London).date_naive();
    history.run(move |db| {
        let mut result = Vec::new();
        // Do not expose old snapshots for unconfirmed or conflicting mappings.
        let eligible = |index: usize| ids.get(index).filter(|id| !id.is_empty()
            && ids.iter().filter(|other| *other == *id).count() == 1 && confirmed);
        let observations = latest.as_ref().and_then(|v| v["forecasts"].as_array());
        for (index, &(array, horizon, _)) in FORECAST_INPUTS.iter().enumerate() {
            let day = (today + Duration::days(i64::from(horizon == "tomorrow"))).to_string();
            let mut entry = json!({"array":array,"horizon":horizon,"target_day":day,
                "orientation":forecast_orientation(array),"entity_id":ids.get(index),
                "source":"Forecast.Solar via Home Assistant","status":"unavailable","reading":null,"cached":false});
            if let Some(id) = eligible(index) {
                let live = observations.and_then(|entries| entries.iter().find(|e|
                    e["entity_id"] == id.as_str() && e["array"] == array && e["horizon"] == horizon));
                if let Some(live) = live {
                    entry["status"] = live["status"].clone();
                }
                // The same horizon's current valid observation wins; a delayed
                // report must never be relabelled just because we fetched it today.
                if let Some(live) = live.filter(|e| usable(e) && target_day(e, now) == day) {
                    entry = live.clone();
                    entry["cached"] = json!(false);
                } else {
                    if entry["status"] == "valid" { entry["status"] = json!("awaiting_date_rollover"); }
                    let retrieval_status = entry["status"].clone();
                    let mut best: Option<(i64, i64, Value)> = None;
                    // Indexed lookups for this array's two configured sources only.
                    for source_index in [index / 2 * 2, index / 2 * 2 + 1] {
                        let Some(source_id) = eligible(source_index) else { continue };
                        let source_horizon = FORECAST_INPUTS[source_index].1;
                        let source = format!("{array}:{source_horizon}:{source_id}");
                        let mut query = db.prepare_cached(
                            "SELECT first_seen,id,payload FROM snapshots WHERE kind='forecasts' AND source=?1 AND target_day=?2 AND status='valid' ORDER BY id DESC"
                        )?;
                        let mut rows = query.query(params![source, day])?;
                        // Legacy snapshots used last_updated for their stored date.
                        // Skip any inconsistent attribution rather than rewriting it.
                        while let Some(row) = rows.next()? {
                            let (seen, row_id, payload): (i64, i64, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
                            let value: Value = serde_json::from_str(&payload)?;
                            if usable(&value) && target_day(&value, now) == day {
                                if best.as_ref().is_none_or(|(s,i,_)| (seen,row_id) > (*s,*i)) {
                                    best = Some((seen,row_id,value));
                                }
                                break;
                            }
                        }
                    }
                    if let Some((_,_,value)) = best {
                        entry = value;
                        entry["source_horizon"] = entry["horizon"].clone();
                        entry["cached"] = json!(true);
                        entry["retrieval_status"] = retrieval_status;
                    }
                }
            } else {
                entry["status"] = json!(if ids.get(index).is_none_or(|id| id.is_empty()) {"not_configured"} else if !confirmed {"mapping_unverified"} else {"duplicate_entity"});
            }
            entry["horizon"] = json!(horizon);
            entry["target_day"] = json!(day);
            result.push(entry);
        }
        Ok(json!({"timezone":"Europe/London","fetched_at":latest.as_ref().map(|v| &v["fetched_at"]),
            "expected_update_interval_seconds":7200,"mappings_confirmed":confirmed,"forecasts":result}))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::HistoryConfig;
    fn at(stamp: &str) -> DateTime<Utc> {
        stamp.parse().unwrap()
    }
    fn ids() -> Vec<String> {
        FORECAST_INPUTS
            .iter()
            .map(|(a, h, _)| format!("sensor.{a}_{h}"))
            .collect()
    }
    fn payload(updated: &str, reported: &str, valid: bool) -> Value {
        json!({"fetched_at":reported,"forecasts":FORECAST_INPUTS.iter().enumerate().map(|(i,(array,horizon,_))|
            json!({"array":array,"horizon":horizon,"entity_id":ids()[i],"status":if valid {"valid"} else {"upstream_error"},
                "source_timestamps":{"last_updated":updated,"last_reported":reported,"observed_at":reported},
                "reading":if valid {json!({"value":i as f64,"unit":"kWh","observed_at":reported})} else {Value::Null}})).collect::<Vec<_>>()})
    }
    fn config(path: String) -> HistoryConfig {
        HistoryConfig {
            path,
            interval: 60,
            days: 30,
        }
    }
    #[tokio::test]
    async fn availability_rollover_outage_and_restart() {
        let path = std::env::temp_dir().join(format!(
            "hems-forecast-{}-{}.sqlite",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let cfg = config(path.to_string_lossy().into_owned());
        let history = History::open(cfg.clone()).unwrap();
        // 00:10 BST on July 2, so tomorrow is July 3.
        let report = "2026-07-01T23:10:00Z";
        let first = at(report);
        history
            .record("forecasts", payload(report, report, true), first)
            .await
            .unwrap();
        for hour in [2, 6, 12] {
            let v = view(&history, ids(), true, first + Duration::hours(hour))
                .await
                .unwrap();
            assert_eq!(v["forecasts"][0]["reading"]["value"], 0.0);
            assert_eq!(v["forecasts"][1]["cached"], false);
        }
        // Nearly 31 hours old but still applicable to July 3; delayed HA rollover.
        let later = first + Duration::hours(31);
        history
            .record("forecasts", payload(report, report, true), later)
            .await
            .unwrap();
        let v = view(&history, ids(), true, later).await.unwrap();
        assert_eq!(v["forecasts"][0]["target_day"], "2026-07-03");
        assert_eq!(v["forecasts"][0]["reading"]["value"], 1.0);
        assert_eq!(v["forecasts"][0]["source_horizon"], "tomorrow");
        assert_eq!(v["forecasts"][0]["cached"], true);
        assert_eq!(v["forecasts"][1]["status"], "awaiting_date_rollover");
        assert!(v["forecasts"][1]["reading"].is_null());
        // Same numeric values reported again on the new date, even though
        // last_updated is still yesterday.
        let refreshed = later.to_rfc3339();
        history
            .record("forecasts", payload(report, &refreshed, true), later)
            .await
            .unwrap();
        let v = view(&history, ids(), true, later).await.unwrap();
        assert_eq!(v["forecasts"][0]["reading"]["value"], 0.0);
        assert_eq!(v["forecasts"][1]["target_day"], "2026-07-04");
        assert_eq!(v["forecasts"][1]["cached"], false);
        history
            .record(
                "forecasts",
                payload(report, &refreshed, false),
                later + Duration::minutes(5),
            )
            .await
            .unwrap();
        let v = view(&history, ids(), true, later + Duration::minutes(5))
            .await
            .unwrap();
        assert_eq!(v["forecasts"][0]["reading"]["value"], 0.0);
        assert_eq!(v["forecasts"][0]["cached"], true);
        assert_eq!(v["forecasts"][0]["retrieval_status"], "upstream_error");
        drop(history);
        let reopened = History::open(cfg).unwrap();
        let v = view(&reopened, ids(), true, later).await.unwrap();
        assert_eq!(v["forecasts"][1]["reading"]["value"], 1.0);
        assert_eq!(v["forecasts"][1]["cached"], true);
        assert!(
            view(&reopened, ids(), false, later).await.unwrap()["forecasts"][0]["reading"]
                .is_null()
        );
        let mut duplicates = ids();
        duplicates[2] = duplicates[0].clone();
        assert!(
            view(&reopened, duplicates, true, later).await.unwrap()["forecasts"][0]["reading"]
                .is_null()
        );
        drop(reopened);
        std::fs::remove_file(path).unwrap();
    }
}
