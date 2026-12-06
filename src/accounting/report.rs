//! Read-only financial summaries over persisted half-hour accounting, never raw telemetry.
use super::*;
use chrono::{Datelike, Days, Months, NaiveDate};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Deserialize, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Period {
    Today,
    Week,
    Month,
    Year,
    All,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReportFilter {
    period: Option<Period>,
    offset: Option<u32>,
}

fn bounds(period: Period, offset: u32, now: i64, started: i64) -> Option<Range<i64>> {
    let today = london_today(DateTime::from_timestamp(now, 0)?);
    let (start, end) = match period {
        Period::Today => {
            let d = today.checked_sub_days(Days::new(offset.into()))?;
            (d, d.checked_add_days(Days::new(1))?)
        }
        Period::Week => {
            let d = today.checked_sub_days(Days::new(
                today.weekday().num_days_from_monday() as u64 + u64::from(offset) * 7,
            ))?;
            (d, d.checked_add_days(Days::new(7))?)
        }
        Period::Month => {
            let d = today.with_day(1)?.checked_sub_months(Months::new(offset))?;
            (d, d.checked_add_months(Months::new(1))?)
        }
        Period::Year => {
            let d = NaiveDate::from_ymd_opt(
                today.year().checked_sub(i32::try_from(offset).ok()?)?,
                1,
                1,
            )?;
            (d, d.checked_add_months(Months::new(12))?)
        }
        Period::All => {
            if offset != 0 {
                return None;
            }
            let first = london_today(DateTime::from_timestamp(started.min(now), 0)?);
            (first, today.checked_add_days(Days::new(1))?)
        }
    };
    Some(
        crate::demand_accuracy::day_bounds(start).start
            ..crate::demand_accuracy::day_bounds(end).start,
    )
}

const METRICS: &[&str] = &[
    "household",
    "grid_import",
    "grid_export",
    "fit_ac",
    "hybrid_solar_dc",
    "total_solar_mixed_ac_dc",
    "estimated_solar_ac_equivalent",
    "battery_charge_reported",
    "battery_discharge_reported",
];
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}
fn seconds(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0).clamp(0, PERIOD)
}
fn add(total: &mut Option<f64>, value: f64) {
    let next = total.unwrap_or(0.) + value;
    if next.is_finite() {
        *total = Some(next);
    }
}
#[derive(Default, Serialize)]
struct Total {
    kwh: Option<f64>,
    covered_seconds: i64,
    unchanged_estimate_seconds: i64,
    unchanged_nonzero_estimate_seconds: i64,
    nighttime_fit_estimate_seconds: i64,
}
impl Total {
    fn include(&mut self, value: &Value) {
        let covered = seconds(&value["covered_seconds"]);
        if covered > 0
            && let Some(kwh) = number(&value["kwh"])
        {
            add(&mut self.kwh, kwh);
            self.covered_seconds += covered;
            self.unchanged_estimate_seconds +=
                seconds(&value["unchanged_estimate_seconds"]).min(covered);
            self.unchanged_nonzero_estimate_seconds +=
                seconds(&value["unchanged_nonzero_estimate_seconds"]).min(covered);
            self.nighttime_fit_estimate_seconds +=
                seconds(&value["nighttime_fit_estimate_seconds"]).min(covered);
        }
    }
}

fn report(db: &Connection, period: Period, offset: u32, now: i64) -> Result<Value, Error> {
    let (started, _) = tracking(db)?;
    let calendar = bounds(period, offset, now, started).ok_or("Invalid reporting period")?;
    let elapsed_end = calendar.end.min(now).max(calendar.start);
    // Include the partial commencement slot in recorded coverage, never claim earlier seconds.
    let eligible_start = calendar.start.max(started).min(elapsed_end);
    let expected = elapsed_end - eligible_start;
    let query_start = interval_start(eligible_start).max(calendar.start);
    let query_end = interval_start(elapsed_end);
    let mut energy: BTreeMap<&str, Total> =
        METRICS.iter().map(|&key| (key, Total::default())).collect();
    let mut no_battery = Total::default();
    let (mut matched_actual, mut matched_counter, mut difference, mut standalone) =
        (None, None, None, None);
    let (
        mut actual_seconds,
        mut comparison_seconds,
        mut common_energy_seconds,
        mut unchanged,
        mut unchanged_nonzero,
        mut assumed,
        mut no_tariff,
        mut row_seconds,
    ) = (0, 0, 0, 0, 0, 0, 0, 0);
    let (mut finalized_count, mut complete_count, mut partial_count, mut unpriced_count) =
        (0, 0, 0, 0);
    let (mut opening, mut closing) = (None, None);
    let (mut first, mut last) = (None, None);
    let mut methods = BTreeSet::new();
    let mut grid_sources = BTreeSet::new();
    let mut conversion_factors = Vec::new();
    // Primary-key range; stream one compact half-hour payload at a time.
    // No raw telemetry queries, no materialization of historical rows.
    let mut statement=db.prepare("SELECT start_at,payload,methodology_version FROM accounting_intervals WHERE start_at>=?1 AND start_at<?2 AND finalized=1 ORDER BY start_at")?;
    let mut rows = statement.query(params![query_start, query_end])?;
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let record: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let duration = (at + PERIOD).min(elapsed_end) - at.max(eligible_start);
        if duration <= 0 {
            continue;
        }
        row_seconds += duration;
        finalized_count += 1;
        methods.insert(row.get::<_, i64>(2)?);
        if record["status"] == "complete" {
            complete_count += 1;
        } else {
            partial_count += 1;
        }
        first.get_or_insert(at);
        last = Some(at);
        if at == query_start && at >= eligible_start {
            opening = record["energy"]["soc_start"]
                .as_object()
                .map(|_| record["energy"]["soc_start"].clone());
        }
        closing = record["energy"]["soc_end"]
            .as_object()
            .map(|_| record["energy"]["soc_end"].clone());
        if let Some(source) = record["energy"]["grid_source"].as_str() {
            grid_sources.insert(source.to_string());
        }
        if let Some(factor) = number(&record["assumptions"]["hybrid_dc_to_ac"])
            && !conversion_factors.contains(&factor)
        {
            conversion_factors.push(factor);
        }
        for (&key, total) in &mut energy {
            total.include(&record["energy"][key]);
        }
        let f = &record["financial"];
        no_battery.include(&f["no_battery_import"]);
        let comparison = &f["comparison"];
        common_energy_seconds += seconds(&comparison["covered_seconds"]).min(duration);
        let rate = number(&f["rate"]["gbp_per_kwh"]);
        if rate.is_none() {
            no_tariff += duration;
            unpriced_count += 1;
        }
        if let Some(cost) = number(&f["recorded_actual_import_gbp"]) {
            let covered =
                seconds(&record["energy"]["grid_import"]["covered_seconds"]).min(duration);
            if covered > 0 && rate.is_some() {
                add(&mut standalone, cost);
                actual_seconds += covered;
            }
        }
        let covered = seconds(&comparison["financial_covered_seconds"]).min(duration);
        if covered > 0
            && let (Some(rate), Some(actual), Some(counter), Some(delta)) = (
                rate,
                number(&comparison["actual_import_kwh"]),
                number(&comparison["no_battery_import_kwh"]),
                number(&comparison["recorded_cash_difference_gbp"]),
            )
        {
            let (a, n) = (actual * rate, counter * rate);
            if a.is_finite() && n.is_finite() {
                add(&mut matched_actual, a);
                add(&mut matched_counter, n);
                add(&mut difference, delta);
                comparison_seconds += covered;
                unchanged += seconds(&comparison["unchanged_estimate_seconds"]).min(covered);
                unchanged_nonzero +=
                    seconds(&comparison["unchanged_nonzero_estimate_seconds"]).min(covered);
                assumed += seconds(&comparison["nighttime_fit_estimate_seconds"]).min(covered);
            }
        }
    }
    // Only exact boundary SOC is shown, with its original timestamp; a missing
    // first/last interval must not be presented as a reporting-boundary reading.
    if last.is_none_or(|at| at + PERIOD != query_end) {
        closing = None;
    }
    let percentage = match (difference, matched_counter) {
        (Some(d), Some(n)) if n > 0. => Some(d / n * 100.).filter(|v| v.is_finite()),
        _ => None,
    };
    let finished = (query_end - eligible_start).max(0);
    let status = if finalized_count == 0 {
        "empty"
    } else if comparison_seconds == expected
        && expected > 0
        && eligible_start == calendar.start
        && elapsed_end == calendar.end
    {
        "complete"
    } else {
        "partial"
    };
    Ok(json!({
        "period":period,"offset":offset,"timezone":"Europe/London","status":status,
        "calendar_start_at":calendar.start,"calendar_end_at":calendar.end,"as_of":now,
        "recording_started_at":started,"reporting_start_at":eligible_start,"elapsed_end_at":elapsed_end,
        "first_finalized_interval_at":first,"last_finalized_interval_at":last,
        "accounted_through_at":last.map(|at|at+PERIOD),
        "coverage":{"calendar_elapsed_seconds":elapsed_end-calendar.start,"eligible_elapsed_seconds":expected,
            "before_collection_seconds":eligible_start-calendar.start,"finalized_interval_seconds":row_seconds,
            "pending_or_missing_completed_seconds":(finished-row_seconds).max(0),"current_partial_seconds":expected-finished,
            "finalized_intervals":finalized_count,"complete_intervals":complete_count,"partial_intervals":partial_count,"unpriced_intervals":unpriced_count,
            "missing_tariff_seconds":no_tariff,"common_energy_seconds":common_energy_seconds,
            "missing_comparable_energy_seconds":(row_seconds-common_energy_seconds).max(0),
            "actual_expenditure_seconds":actual_seconds,"comparison_seconds":comparison_seconds,
            "comparison_percent":if expected>0 {Some(comparison_seconds as f64/expected as f64*100.)}else{None},
            "unchanged_estimate_seconds":unchanged,"unchanged_nonzero_estimate_seconds":unchanged_nonzero,"nighttime_fit_estimate_seconds":assumed},
        "financial":{"actual_import_gbp":matched_actual,"estimated_no_battery_gbp":matched_counter,"savings_gbp":difference,"percentage_reduction":percentage,
            "standalone_actual_import_gbp":standalone,"standing_charges_gbp":null,"export_revenue_gbp":null,"fit_payments_gbp":null},
        "energy":energy,"estimated_no_battery_import":no_battery,"opening_soc":opening,"closing_soc":closing,
        "methodology_versions":methods,"grid_sources":grid_sources,"hybrid_dc_to_ac_factors":conversion_factors,
        "limitations":{"supplier_confirmed":false,"standing_charges_included":false,"fit_payments_included":false,
            "metered_export_income_included":false,"fit_deemed_export_fraction":0.5,"inventory_valuation_included":false,
            "counterfactual":"Same household and both solar installations; removes battery only, fixed observed solar output",
            "coverage_basis":"Finalized half-hour records only; no extrapolation; matched financial coverage for primary figures"}
    }))
}

pub(super) async fn get(
    State(history): State<History>,
    Query(filter): Query<ReportFilter>,
) -> ApiResult {
    let period = filter.period.unwrap_or(Period::Today);
    let offset = filter.offset.unwrap_or(0);
    if offset > 3660 || matches!(period, Period::All) && offset != 0 {
        return Err((StatusCode::BAD_REQUEST, "Invalid reporting period offset"));
    }
    history
        .run_report(move |db| report(db, period, offset, Utc::now().timestamp()))
        .await
        .map(Json)
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Savings reporting unavailable",
            )
        })
}

#[cfg(test)]
mod tests;
