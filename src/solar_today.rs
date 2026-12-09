//! Today's solar totals from saved accounting slots, including the current
//! provisional slot. No raw telemetry scans, new writes or provider requests.
use crate::{demand_accuracy::day_bounds, history::History, planner::london_today};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
type Error = Box<dyn std::error::Error + Send + Sync>;
const METRICS: [&str; 3] = ["fit_ac", "hybrid_pv_1_dc", "hybrid_pv_2_dc"];

#[derive(Clone)]
pub(crate) struct Mapping {
    pub confirmed: bool,
    pub entities: [String; 3],
    pub nw_input: Option<usize>,
}
impl Mapping {
    pub(crate) fn new(confirmed: bool, entities: [String; 3], nw: Option<&str>) -> Self {
        let default_inputs = entities[1] == "sensor.solis_s6_eh1p_pv_power_1"
            && entities[2] == "sensor.solis_s6_eh1p_pv_power_2";
        // User-confirmed installation: input 2 NW, input 1 W. A custom
        // entity mapping requires explicit orientation confirmation.
        let nw_input = match nw {
            Some("1") => Some(1),
            Some("2") => Some(2),
            None if default_inputs => Some(2),
            _ => None,
        };
        let distinct = entities.iter().all(|id| !id.is_empty())
            && entities.iter().collect::<BTreeSet<_>>().len() == 3;
        Self {
            confirmed: confirmed && distinct,
            entities,
            nw_input,
        }
    }
}
#[derive(Default, Serialize)]
struct Total {
    actual_kwh: Option<f64>,
    raw_kwh: Option<f64>,
    covered_seconds: i64,
    unchanged_estimate_seconds: i64,
    unchanged_nonzero_estimate_seconds: i64,
    nighttime_fit_estimate_seconds: i64,
    source_entities: BTreeSet<String>,
}
fn finite(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.)
}
fn seconds(v: &Value, max: i64) -> i64 {
    v.as_i64().unwrap_or(0).clamp(0, max)
}
fn sources(v: &Value) -> Option<BTreeSet<String>> {
    Some(
        v["source_entities"]
            .as_array()?
            .iter()
            .map(|s| s.as_str().map(str::to_owned))
            .collect::<Option<BTreeSet<_>>>()?,
    )
}
impl Total {
    fn include(&mut self, value: &Value, max: i64, factor: f64, expected: &BTreeSet<String>) {
        let covered = seconds(&value["covered_seconds"], max);
        let Some(kwh) = finite(&value["kwh"]) else {
            return;
        };
        if covered == 0
            || value["covered_seconds"].as_i64() != Some(covered)
            || sources(value).as_ref() != Some(expected)
        {
            return;
        }
        let actual = self.actual_kwh.unwrap_or(0.) + kwh * factor;
        let raw = self.raw_kwh.unwrap_or(0.) + kwh;
        if !actual.is_finite() || !raw.is_finite() {
            return;
        }
        self.actual_kwh = Some(actual);
        self.raw_kwh = Some(raw);
        self.covered_seconds += covered;
        self.unchanged_estimate_seconds += seconds(&value["unchanged_estimate_seconds"], covered);
        self.unchanged_nonzero_estimate_seconds +=
            seconds(&value["unchanged_nonzero_estimate_seconds"], covered);
        self.nighttime_fit_estimate_seconds +=
            seconds(&value["nighttime_fit_estimate_seconds"], covered);
        self.source_entities.extend(expected.iter().cloned());
    }
    fn view(&self, elapsed: i64, basis: &str) -> Value {
        let mut v = serde_json::to_value(self).unwrap();
        v["coverage_percent"] = json!(if elapsed > 0 {
            Some(100. * self.covered_seconds as f64 / elapsed as f64)
        } else {
            None
        });
        v["status"] = json!(if self.actual_kwh.is_none() {
            "unavailable"
        } else if self.covered_seconds < elapsed {
            "partial"
        } else {
            "covered"
        });
        v["basis"] = json!(basis);
        v
    }
}
fn today(db: &Connection, mapping: &Mapping, now: i64) -> Result<Value, Error> {
    let date = london_today(DateTime::from_timestamp(now, 0).ok_or("invalid time")?);
    let bounds = day_bounds(date);
    let elapsed = (now - bounds.start).clamp(0, bounds.end - bounds.start);
    let mut totals: [Total; 3] = Default::default();
    let mut combined = Total::default();
    let expected: [BTreeSet<String>; 3] =
        std::array::from_fn(|i| BTreeSet::from([mapping.entities[i].clone()]));
    let all = mapping.entities.iter().cloned().collect::<BTreeSet<_>>();
    let mut factors = Vec::<f64>::new();
    let mut last_calculated = None::<i64>;
    // UTC half-hours align with London midnight (46, 48 or 50). The PK
    // guarantees one row per slot, so provisional and finalized never double count.
    let mut query=db.prepare_cached("SELECT start_at,payload FROM accounting_intervals WHERE start_at>=?1 AND start_at<?2 AND start_at<=?3 ORDER BY start_at LIMIT 50")?;
    let mut rows = query.query(params![bounds.start, bounds.end, now])?;
    while let Some(row) = rows.next()? {
        let start: i64 = row.get(0)?;
        let r: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let max = (now - start)
            .clamp(0, 1800)
            .min(seconds(&r["elapsed_seconds"], 1800));
        if max == 0 || !mapping.confirmed || r["assumptions"]["pv_mappings_confirmed"] != true {
            continue;
        }
        let factor = finite(&r["assumptions"]["hybrid_dc_to_ac"]).filter(|f| *f > 0. && *f <= 1.);
        if let Some(at) = r["calculated_at"].as_i64().filter(|at| *at <= now) {
            last_calculated = last_calculated.max(Some(at));
        }
        totals[0].include(&r["energy"][METRICS[0]], max, 1., &expected[0]);
        if let Some(factor) = factor {
            if !factors.contains(&factor) {
                factors.push(factor);
            }
            for i in 1..3 {
                totals[i].include(&r["energy"][METRICS[i]], max, factor, &expected[i]);
            }
            // This existing aggregate uses time-matched overlapping coverage,
            // not a sum of independent subtotals with potentially different gaps.
            combined.include(&r["energy"]["estimated_solar_ac_equivalent"], max, 1., &all);
        }
    }
    let fit = totals[0].view(elapsed, "FIT reported AC output");
    let hybrid = |i: usize| totals[i].view(elapsed, "Hybrid DC input converted to estimated AC");
    let orientations = if let Some(nw) = mapping.nw_input.filter(|_| mapping.confirmed) {
        json!({"fit":fit,"hybrid_1":hybrid(nw),"hybrid_2":hybrid(3-nw)})
    } else {
        json!({"fit":fit,"hybrid_1":null,"hybrid_2":null})
    };
    // Combined coverage comes from the jointly observed source series. Keep
    // independent DC inputs accessible even if custom orientations aren't confirmed.
    let combined = if totals.iter().all(|t| t.actual_kwh.is_some()) {
        combined.view(elapsed, "Time-matched estimated AC equivalent")
    } else {
        Total::default().view(elapsed, "Time-matched estimated AC equivalent")
    };
    Ok(
        json!({"date":date,"timezone":"Europe/London","elapsed_seconds":elapsed,"last_calculated_at":last_calculated.and_then(|at|DateTime::from_timestamp(at,0)),
        "mapping_confirmed":mapping.confirmed && mapping.nw_input.is_some(),"nw_pv_input":mapping.nw_input.filter(|_|mapping.confirmed),
        "arrays":orientations,"hybrid_inputs":{"pv1":hybrid(1),"pv2":hybrid(2)},"combined":combined,
        "hybrid_dc_to_ac_factors":factors,"limitations":"FIT power direction and 20 W keep-alive unresolved; recorded FIT AC plus estimated hybrid AC, no battery discharge; no extrapolation."}),
    )
}
#[derive(Clone)]
struct App {
    history: History,
    mapping: Mapping,
}
async fn get_today(State(app): State<App>) -> Result<Json<Value>, (StatusCode, &'static str)> {
    app.history
        .run(move |db| today(db, &app.mapping, Utc::now().timestamp()))
        .await
        .map(Json)
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "Solar actuals unavailable"))
}
pub(crate) fn router(history: History, mapping: Mapping) -> Router {
    Router::new()
        .route("/", get(get_today))
        .with_state(App { history, mapping })
}
#[cfg(test)]
mod tests;
