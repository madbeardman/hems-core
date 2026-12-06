//! Persistent, UTC-aligned energy and import expenditure accounting.
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, ops::Range};

use crate::{
    history::History,
    modelling::MAX_POWER_GAP_SECONDS,
    planner::london_today,
    power_history::{self, Point},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
const PERIOD: i64 = 1800;
const GRACE: i64 = 600;
const BATCH: usize = 4;
const METHODOLOGY_VERSION: i64 = 4;
const MAX_SOURCE_SKEW: f64 = 120.;
const CONFIRMED_GRID_NET: &str = "sensor.solis_s6_eh1p_grid_power_net";

#[derive(Clone)]
pub(crate) struct Settings {
    pub pv_confirmed: bool,
    pub rate_entities: [String; 2],
    pub hybrid_dc_to_ac: f64,
}

fn interval_start(at: i64) -> i64 {
    at.div_euclid(PERIOD) * PERIOD
}

#[derive(Clone, Copy)]
struct Segment<'a> {
    start: i64,
    end: i64,
    values: [f64; 2],
    alignment: [i64; 2],
    unchanged: bool,
    unchanged_nonzero: bool,
    old_report: bool,
    nighttime_fit_estimate: bool,
    entity: &'a str,
}

impl Segment<'_> {
    fn at(self, time: i64) -> f64 {
        self.values[0]
            + (self.values[1] - self.values[0]) * (time - self.start) as f64
                / (self.end - self.start) as f64
    }
    fn alignment_at(self, time: i64) -> f64 {
        self.alignment[0] as f64
            + (self.alignment[1] - self.alignment[0]) as f64 * (time - self.start) as f64
                / (self.end - self.start) as f64
    }
}

fn segments(points: &[Point]) -> Vec<Segment<'_>> {
    points
        .windows(2)
        .filter_map(|pair| {
            let (a, b) = (&pair[0], &pair[1]);
            let (x, y) = (a.reading.as_ref()?, b.reading.as_ref()?);
            if x.entity != y.entity || !(1..=MAX_POWER_GAP_SECONDS).contains(&(b.at - a.at)) {
                return None;
            }
            // Never interpolate between assumed nighttime zero and nonzero power.
            // A qualified zero-to-zero transition is still an estimate.
            if x.nighttime_fit_estimate != y.nighttime_fit_estimate
                && (x.value != 0. || y.value != 0.)
            {
                return None;
            }
            // Two successful retrieves of the very same HA observation and
            // value are evidence of a held state even inside the 300s age limit.
            // Align this estimate by retrieval, not by rewriting observations.
            let stable = !x.nighttime_fit_estimate
                && !y.nighttime_fit_estimate
                && x.observed_at == y.observed_at
                && x.value == y.value
                && x.retrieved_at.is_some()
                && y.retrieved_at.is_some();
            let unchanged = x.unchanged || y.unchanged || stable;
            let alignment = if stable {
                [x.retrieved_at.unwrap(), y.retrieved_at.unwrap()]
            } else if x.nighttime_fit_estimate != y.nighttime_fit_estimate {
                // Align the zero transition using successful current retrievals.
                [x.retrieved_at?, y.retrieved_at?]
            } else {
                [x.alignment_at, y.alignment_at]
            };
            Some(Segment {
                start: a.at,
                end: b.at,
                values: [x.value, y.value],
                alignment,
                unchanged,
                unchanged_nonzero: (x.unchanged && x.value != 0.)
                    || (y.unchanged && y.value != 0.)
                    || (stable && x.value != 0.),
                old_report: x.unchanged || y.unchanged,
                nighttime_fit_estimate: x.nighttime_fit_estimate || y.nighttime_fit_estimate,
                entity: &x.entity,
            })
        })
        .collect()
}

#[derive(Default, Serialize)]
struct Energy {
    kwh: Option<f64>,
    covered_seconds: i64,
    unchanged_estimate_seconds: i64,
    unchanged_nonzero_estimate_seconds: i64,
    nighttime_fit_estimate_seconds: i64,
    coverage_percent: f64,
    source_entities: BTreeSet<String>,
}

impl Energy {
    fn add(&mut self, kwh: f64, seconds: i64, sources: &[Segment<'_>]) {
        let total = self.kwh.unwrap_or(0.) + kwh;
        if !kwh.is_finite() || !total.is_finite() {
            return;
        }
        self.kwh = Some(total);
        self.covered_seconds += seconds;
        if sources.iter().any(|source| source.unchanged) {
            self.unchanged_estimate_seconds += seconds;
        }
        if sources.iter().any(|source| source.unchanged_nonzero) {
            self.unchanged_nonzero_estimate_seconds += seconds;
        }
        if sources.iter().any(|source| source.nighttime_fit_estimate) {
            self.nighttime_fit_estimate_seconds += seconds;
        }
        self.coverage_percent = self.covered_seconds as f64 / PERIOD as f64 * 100.;
        self.source_entities
            .extend(sources.iter().map(|source| source.entity.to_owned()));
    }
    fn full(&self) -> Option<f64> {
        (self.covered_seconds == PERIOD)
            .then_some(self.kwh)
            .flatten()
    }
}

/// Integrate independently sampled, linear segments only where every required
/// stream has coverage. The callback receives endpoints at the common times.
fn intersect(
    streams: &[&[Segment<'_>]],
    bounds: &Range<i64>,
    mut accept: impl FnMut(&[Segment<'_>], i64, i64),
) {
    let mut indices = vec![0; streams.len()];
    let mut selected = Vec::with_capacity(streams.len());
    loop {
        selected.clear();
        for (stream, index) in streams.iter().zip(&indices) {
            let Some(segment) = stream.get(*index) else {
                return;
            };
            selected.push(*segment);
        }
        let start = selected
            .iter()
            .map(|s| s.start)
            .max()
            .unwrap()
            .max(bounds.start);
        let end = selected.iter().map(|s| s.end).min().unwrap();
        let clipped_end = end.min(bounds.end);
        if clipped_end > start {
            accept(&selected, start, clipped_end);
        }
        if end >= bounds.end {
            return;
        }
        for (segment, index) in selected.iter().zip(&mut indices) {
            if segment.end == end {
                *index += 1;
            }
        }
    }
}

// Independent aligned grid evidence can contradict a held state. Prefer a
// directly reported flow to a repeated recent state, and either to an old
// state. Two equally uncertain contradictory holds are both excluded.
fn reject_conflicting_holds<'a>(
    primary: &[Segment<'a>],
    other: &[Segment<'_>],
    bounds: &Range<i64>,
) -> (Vec<Segment<'a>>, i64) {
    let mut rejected = BTreeSet::new();
    intersect(&[primary, other], bounds, |pair, start, end| {
        let uncertainty = |s: Segment<'_>| {
            if s.old_report {
                2
            } else if s.unchanged {
                1
            } else {
                0
            }
        };
        let primary_confidence = uncertainty(pair[0]);
        let other_confidence = uncertainty(pair[1]);
        if primary_confidence > 0
            && primary_confidence >= other_confidence
            && aligned(pair, start, end)
            && [start, end]
                .into_iter()
                .any(|t| (pair[0].at(t) - pair[1].at(t)).abs() > 100.)
        {
            rejected.insert(pair[0].start);
        }
    });
    let seconds = primary
        .iter()
        .filter(|s| rejected.contains(&s.start))
        .map(|s| (s.end.min(bounds.end) - s.start.max(bounds.start)).max(0))
        .sum();
    (
        primary
            .iter()
            .copied()
            .filter(|s| !rejected.contains(&s.start))
            .collect(),
        seconds,
    )
}

fn integral(a: f64, b: f64, seconds: i64) -> f64 {
    (a + b) / 2. * seconds as f64 / 3_600_000.
}

// Integrate max(0, p(t)) exactly, including a zero crossing inside a segment.
fn positive(a: f64, b: f64, seconds: i64) -> f64 {
    if a >= 0. && b >= 0. {
        integral(a, b, seconds)
    } else if a <= 0. && b <= 0. {
        0.
    } else {
        let high = a.max(b);
        integral(0., high, seconds) * high / (a.abs() + b.abs())
    }
}

fn aligned(sources: &[Segment<'_>], start: i64, end: i64) -> bool {
    let unique = sources.iter().map(|s| s.entity).collect::<BTreeSet<_>>();
    unique.len() == sources.len()
        && [start, end].into_iter().all(|at| {
            let (min, max) = sources
                .iter()
                .map(|s| s.alignment_at(at))
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), v| {
                    (min.min(v), max.max(v))
                });
            max - min <= MAX_SOURCE_SKEW
        })
}

fn combined(
    streams: &[&[Segment<'_>]],
    bounds: &Range<i64>,
    require_alignment: bool,
    transform: impl Fn(&[Segment<'_>], i64) -> f64,
    nonnegative: bool,
) -> Energy {
    let mut result = Energy::default();
    intersect(streams, bounds, |sources, start, end| {
        if require_alignment && !aligned(sources, start, end) {
            return;
        }
        let (a, b) = (transform(sources, start), transform(sources, end));
        let energy = if nonnegative {
            positive(a, b, end - start)
        } else {
            integral(a, b, end - start)
        };
        result.add(energy, end - start, sources);
    });
    result
}

fn individual(stream: &[Segment<'_>], bounds: &Range<i64>) -> Energy {
    let mut result = Energy::default();
    for segment in stream {
        if let Some((kwh, seconds)) = crate::modelling::integrate_power(
            (segment.start, segment.values[0]),
            (segment.end, segment.values[1]),
            bounds,
        ) {
            result.add(kwh, seconds, &[*segment]);
        }
    }
    result
}

fn grid(stream: &[Segment<'_>], bounds: &Range<i64>) -> (Energy, Energy) {
    let import = combined(&[stream], bounds, false, |s, t| s[0].at(t), true);
    let export = combined(&[stream], bounds, false, |s, t| -s[0].at(t), true);
    (import, export)
}

#[derive(Serialize)]
struct Soc {
    percent: f64,
    sample_at: i64,
    observed_at: i64,
    unchanged: bool,
    entity: String,
}
fn soc(points: &[Point], at: i64) -> Option<Soc> {
    let point = points.iter().rev().find(|p| p.at <= at)?;
    let reading = point.reading.as_ref()?;
    (at - point.at <= MAX_POWER_GAP_SECONDS && at - reading.alignment_at <= 300).then(|| Soc {
        percent: reading.value,
        sample_at: point.at,
        observed_at: reading.observed_at,
        unchanged: reading.unchanged,
        entity: reading.entity.clone(),
    })
}

#[derive(Serialize)]
struct Rate {
    tariff: String,
    revision_id: i64,
    first_seen: i64,
    source_entity: String,
    p_per_kwh: f64,
    gbp_per_kwh: f64,
    vat_included: bool,
}
fn rate(db: &Connection, start: i64, settings: &Settings, now: i64) -> Result<Option<Rate>, Error> {
    // Select an exact published UTC validity period from the configured import
    // feeds; do not infer a price or use a rate from an unrelated tariff.
    Ok(db
        .query_row(
            "SELECT tariff,id,first_seen,value,json_extract(provenance,'$.entity_id') FROM prices
         WHERE start_at=?1 AND end_at=?2 AND first_seen<=?3
           AND tariff LIKE 'E-1R-AGILE-%'
           AND json_extract(provenance,'$.entity_id') IN (?4,?5) AND json_extract(provenance,'$.entity_id')<>''
           AND json_extract(provenance,'$.vat_included')=1
           AND json_extract(provenance,'$.unit')='GBP/kWh'
         ORDER BY first_seen DESC, CASE WHEN json_extract(provenance,'$.entity_id')=?4 THEN 0 ELSE 1 END,id DESC LIMIT 1",
            params![
                start,
                start + PERIOD,
                now,
                settings.rate_entities[0],
                settings.rate_entities[1]
            ],
            |r| {
                let value: f64 = r.get(3)?;
                Ok(Rate {
                    tariff: r.get(0)?,
                    revision_id: r.get(1)?,
                    first_seen: r.get(2)?,
                    source_entity: r.get(4)?,
                    p_per_kwh: value * 100.,
                    gbp_per_kwh: value,
                    vat_included: true,
                })
            },
        )
        .optional()?
        .filter(|r| r.gbp_per_kwh.is_finite() && r.p_per_kwh.is_finite()))
}

#[derive(Serialize)]
struct Comparison {
    covered_seconds: i64,
    financial_covered_seconds: i64,
    unchanged_estimate_seconds: i64,
    unchanged_nonzero_estimate_seconds: i64,
    nighttime_fit_estimate_seconds: i64,
    actual_import_kwh: Option<f64>,
    no_battery_import_kwh: Option<f64>,
    recorded_cash_difference_gbp: Option<f64>,
    cash_difference_gbp: Option<f64>,
}
fn comparison(
    grid: &[Segment<'_>],
    pv: &[&[Segment<'_>]],
    bounds: &Range<i64>,
    factor: f64,
    rate: Option<f64>,
) -> Comparison {
    let mut streams = pv.to_vec();
    streams.push(grid);
    let mut actual = None;
    let mut counter = None;
    let mut covered = 0;
    let mut unchanged_seconds = 0;
    let mut unchanged_nonzero_seconds = 0;
    let mut nighttime_fit_seconds = 0;
    intersect(&streams, bounds, |sources, start, end| {
        if !aligned(&sources[..4], start, end) {
            return;
        }
        let deficit = |at| {
            sources[0].at(at) - sources[1].at(at) - (sources[2].at(at) + sources[3].at(at)) * factor
        };
        let a = positive(sources[4].at(start), sources[4].at(end), end - start);
        let n = positive(deficit(start), deficit(end), end - start);
        let next_actual = actual.unwrap_or(0.) + a;
        let next_counter = counter.unwrap_or(0.) + n;
        if !next_actual.is_finite() || !next_counter.is_finite() {
            return;
        }
        actual = Some(next_actual);
        counter = Some(next_counter);
        covered += end - start;
        if sources.iter().any(|source| source.unchanged) {
            unchanged_seconds += end - start;
        }
        if sources.iter().any(|source| source.unchanged_nonzero) {
            unchanged_nonzero_seconds += end - start;
        }
        if sources.iter().any(|source| source.nighttime_fit_estimate) {
            nighttime_fit_seconds += end - start;
        }
    });
    let recorded = actual.zip(counter).zip(rate).map(|((a, n), r)| (n - a) * r);
    Comparison {
        covered_seconds: covered,
        financial_covered_seconds: if rate.is_some() { covered } else { 0 },
        unchanged_estimate_seconds: unchanged_seconds,
        unchanged_nonzero_estimate_seconds: unchanged_nonzero_seconds,
        nighttime_fit_estimate_seconds: nighttime_fit_seconds,
        actual_import_kwh: actual,
        no_battery_import_kwh: counter,
        recorded_cash_difference_gbp: recorded,
        cash_difference_gbp: if covered == PERIOD { recorded } else { None },
    }
}

fn calculate(
    db: &Connection,
    start: i64,
    started: i64,
    now: i64,
    settings: &Settings,
    finalized: bool,
) -> Result<Value, Error> {
    let end = start + PERIOD;
    let effective_end = now.min(end);
    let bounds = start.max(started)..effective_end;
    let from = (start - MAX_POWER_GAP_SECONDS).max(started);
    let through = (effective_end + MAX_POWER_GAP_SECONDS).min(now);
    let points = |name| power_history::load(db, name, from, through);
    let household = points("household")?;
    let fit =
        power_history::load_with_fit_estimate(db, "fit_pv", from, through, settings.pv_confirmed)?;
    let pv1 = points("hybrid_pv_1")?;
    let pv2 = points("hybrid_pv_2")?;
    let meter = points("electricity_meter_demand")?;
    let net = points("grid_net")?;
    let ac = points("hybrid_ac")?;
    let charge = points("charge_power_w")?;
    let discharge = points("discharge_power_w")?;
    let soc_points = points("soc_percent")?;
    let (h, f, p1, p2, m, n, a, c, d) = (
        segments(&household),
        segments(&fit),
        segments(&pv1),
        segments(&pv2),
        segments(&meter),
        segments(&net),
        segments(&ac),
        segments(&charge),
        segments(&discharge),
    );
    let n: Vec<_> = n
        .into_iter()
        .filter(|s| s.entity == CONFIRMED_GRID_NET)
        .collect();
    let (meter_checked, meter_conflict_seconds) = reject_conflicting_holds(&m, &n, &bounds);
    let (n, solis_conflict_seconds) = reject_conflicting_holds(&n, &m, &bounds);
    let m = meter_checked;
    let meter_energy = grid(&m, &bounds);
    let solis_energy = grid(&n, &bounds);
    // Keep one source throughout the interval; never splice overlapping meter
    // and inverter readings. Prefer the billing-boundary Home Mini.
    let (grid_source, grid_segments) = if meter_energy.0.covered_seconds > 0
        && (meter_energy.0.covered_seconds >= solis_energy.0.covered_seconds
            || solis_energy.0.full().is_none())
    {
        ("home_mini", m.as_slice())
    } else if solis_energy.0.covered_seconds > 0 {
        ("solis_net", n.as_slice())
    } else {
        ("unavailable", &[][..])
    };
    let (grid_import, grid_export) = grid(grid_segments, &bounds);
    let household_energy = individual(&h, &bounds);
    let fit_energy = individual(&f, &bounds);
    let pv1_energy = individual(&p1, &bounds);
    let pv2_energy = individual(&p2, &bounds);
    let charging = individual(&c, &bounds);
    let discharging = individual(&d, &bounds);
    let empty: &[Segment<'_>] = &[];
    let (f, p1, p2) = if settings.pv_confirmed {
        (f.as_slice(), p1.as_slice(), p2.as_slice())
    } else {
        (empty, empty, empty)
    };
    let hybrid = combined(
        &[p1, p2],
        &bounds,
        true,
        |s, t| s[0].at(t) + s[1].at(t),
        false,
    );
    let solar = combined(
        &[f, p1, p2],
        &bounds,
        true,
        |s, t| s.iter().map(|p| p.at(t)).sum(),
        false,
    );
    let ac_equivalent = combined(
        &[f, p1, p2],
        &bounds,
        true,
        |s, t| s[0].at(t) + (s[1].at(t) + s[2].at(t)) * settings.hybrid_dc_to_ac,
        false,
    );
    let streams = [h.as_slice(), f, p1, p2];
    let no_battery = combined(
        &streams,
        &bounds,
        true,
        |s, t| s[0].at(t) - s[1].at(t) - (s[2].at(t) + s[3].at(t)) * settings.hybrid_dc_to_ac,
        true,
    );
    let ac_balance = combined(
        &[h.as_slice(), n.as_slice(), f, a.as_slice()],
        &bounds,
        true,
        |s, t| s[0].at(t) - s[1].at(t) - s[2].at(t) - s[3].at(t),
        false,
    );
    let meter_discrepancy = combined(
        &[m.as_slice(), n.as_slice()],
        &bounds,
        true,
        |s, t| s[0].at(t) - s[1].at(t),
        false,
    );
    let rate = rate(db, start, settings, now)?;
    let price = rate.as_ref().map(|r| r.gbp_per_kwh);
    let comparison = comparison(
        grid_segments,
        &streams,
        &bounds,
        settings.hybrid_dc_to_ac,
        price,
    );
    let expenditure = |energy: Option<f64>| {
        energy
            .zip(price)
            .map(|(k, r)| k * r)
            .filter(|cost| cost.is_finite())
    };
    let actual = expenditure(grid_import.full());
    let counter = expenditure(no_battery.full());
    let expected = PERIOD;
    let finance_complete = comparison.cash_difference_gbp.is_some();
    let required_measurements = [
        &household_energy,
        &fit_energy,
        &pv1_energy,
        &pv2_energy,
        &grid_import,
        &grid_export,
        &charging,
        &discharging,
    ];
    let minimum_coverage = required_measurements
        .iter()
        .map(|energy| energy.covered_seconds)
        .min()
        .unwrap_or(0);
    let measurements_complete = minimum_coverage == PERIOD && solar.full().is_some();
    let soc_start = soc(&soc_points, start);
    let soc_end = if effective_end == end {
        soc(&soc_points, end)
    } else {
        None
    };
    let status = if now < end {
        "in_progress"
    } else if finance_complete && measurements_complete && soc_start.is_some() && soc_end.is_some()
    {
        "complete"
    } else if [
        &household_energy,
        &fit_energy,
        &pv1_energy,
        &pv2_energy,
        &grid_import,
        &charging,
        &discharging,
    ]
    .into_iter()
    .all(|e| e.kwh.is_none())
    {
        "unavailable"
    } else {
        "incomplete"
    };
    let local_date = london_today(DateTime::from_timestamp(start, 0).ok_or("Invalid interval")?);
    let first_partial = started > start && started < end;
    Ok(json!({
        "start_at":start,"end_at":end,"local_date":local_date,"status":status,"finalized":finalized,
        "methodology_version": METHODOLOGY_VERSION,"calculated_at":now,
        "partial_first_interval":first_partial,
        "partial_first_day":london_today(DateTime::from_timestamp(started,0).ok_or("Invalid start")?)==local_date
            && crate::demand_accuracy::day_bounds(local_date).start<started,
        "expected_seconds":expected,"elapsed_seconds":(effective_end-start).max(0),
        "minimum_metric_covered_seconds":minimum_coverage, "minimum_metric_coverage_percent":minimum_coverage as f64 / PERIOD as f64 * 100.,
        "energy":{
            "household":household_energy,"fit_ac":fit_energy,"hybrid_pv_1_dc":pv1_energy,"hybrid_pv_2_dc":pv2_energy,
            "hybrid_solar_dc":hybrid,"total_solar_mixed_ac_dc":solar,"estimated_solar_ac_equivalent":ac_equivalent,
            "grid_import":grid_import,"grid_export":grid_export,"grid_source":grid_source,
            "home_mini_held_conflict_seconds":meter_conflict_seconds,"solis_held_conflict_seconds":solis_conflict_seconds,
            "home_mini_import":meter_energy.0,"home_mini_export":meter_energy.1,
            "solis_net_import":solis_energy.0,"solis_net_export":solis_energy.1,
            "battery_charge_reported":charging,"battery_discharge_reported":discharging,
            "soc_start":soc_start,"soc_end":soc_end,"soc_latest":soc(&soc_points,effective_end),
            "ac_balance_difference":ac_balance,"meter_minus_solis_net":meter_discrepancy
        },
        "financial":{
            "rate":rate,"actual_import_gbp":actual,"no_battery_import_gbp":counter,
            "recorded_actual_import_gbp":expenditure(grid_import.kwh),
            "recorded_no_battery_import_gbp":expenditure(no_battery.kwh),
            "no_battery_import":no_battery,"comparison":comparison,"comparison_complete":finance_complete,
            "comparison_coverage_percent":comparison.financial_covered_seconds as f64 / PERIOD as f64 * 100.,
            "comparison_confidence":if comparison.nighttime_fit_estimate_seconds>0 && comparison.unchanged_nonzero_estimate_seconds>0 {"includes_nighttime_fit_and_unchanged_nonzero_estimates"} else if comparison.unchanged_nonzero_estimate_seconds>0 {"includes_unchanged_nonzero_estimates"} else if comparison.nighttime_fit_estimate_seconds>0 && comparison.unchanged_estimate_seconds>0 {"includes_nighttime_fit_and_unchanged_zero_estimates"} else if comparison.nighttime_fit_estimate_seconds>0 {"includes_nighttime_fit_estimates"} else if comparison.unchanged_estimate_seconds>0 {"includes_unchanged_zero_estimates"} else if comparison.covered_seconds>0 {"recent_reports"} else {"unavailable"},
            "comparison_status":if finance_complete {"complete"} else if comparison.recorded_cash_difference_gbp.is_some() {"incomplete"} else {"unavailable"}
        },
        "assumptions":{"hybrid_dc_to_ac":settings.hybrid_dc_to_ac,"pv_mappings_confirmed":settings.pv_confirmed,
            "max_gap_seconds":MAX_POWER_GAP_SECONDS,"max_source_skew_seconds":MAX_SOURCE_SKEW,
            "battery_boundary":"reported inverter battery power; AC/DC boundary unverified",
            "export_income":"excluded; no confirmed separately billed export tariff",
            "standing_charges":"excluded","nighttime_fit_policy":"recorded confirmed FIT unavailable below civil twilight; estimated zero coverage, never measured generation","unchanged_state_policy":"successfully retrieved valid numeric state; estimated coverage, not a device heartbeat; repeated identical observations align by retrieval time"}
    }))
}

fn tracking(db: &Connection) -> Result<(i64, i64), Error> {
    Ok(db.query_row(
        "SELECT started_at,next_finalize FROM accounting_tracking WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn save(
    db: &Connection,
    start: i64,
    started: i64,
    now: i64,
    settings: &Settings,
    finalized: bool,
) -> Result<(), Error> {
    let value = calculate(db, start, started, now, settings, finalized)?;
    db.execute(
        "INSERT INTO accounting_intervals (start_at,end_at,local_date,finalized,calculated_at,methodology_version,payload)
         VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(start_at) DO UPDATE SET finalized=excluded.finalized,calculated_at=excluded.calculated_at,methodology_version=excluded.methodology_version,payload=excluded.payload
         WHERE accounting_intervals.finalized=0",
        params![start,start+PERIOD,value["local_date"].as_str(),finalized,now,METHODOLOGY_VERSION,value.to_string()],
    )?;
    Ok(())
}

fn tick_at(db: &mut Connection, now: i64, settings: &Settings) -> Result<(), Error> {
    let (started, mut next) = tracking(db)?;
    let current = interval_start(now);
    if now < started {
        return Ok(());
    }
    let tx = db.transaction()?;
    // At most four outstanding periods per tick, even following a long outage.
    // A durable finalization watermark prevents reconstruction before deployment.
    for _ in 0..BATCH {
        if next + PERIOD + GRACE > now {
            break;
        }
        save(&tx, next, started, now, settings, true)?;
        next += PERIOD;
    }
    tx.execute(
        "UPDATE accounting_tracking SET next_finalize=?1 WHERE id=1 AND next_finalize<>?1",
        [next],
    )?;
    let previous = current - PERIOD;
    if previous >= next && previous >= interval_start(started) && previous + PERIOD + GRACE > now {
        let needs_preview:bool=tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM accounting_intervals WHERE start_at=?1 AND json_extract(payload,'$.status')<>'in_progress')",
            [previous],|r|r.get(0))?;
        if needs_preview {
            save(&tx, previous, started, now, settings, false)?;
        }
    }
    save(&tx, current, started, now, settings, false)?;
    tx.commit()?;
    Ok(())
}

pub(crate) async fn tick(history: &History, settings: &Settings) -> Result<(), Error> {
    let settings = settings.clone();
    history
        .run(move |db| tick_at(db, Utc::now().timestamp(), &settings))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    from: Option<i64>,
    to: Option<i64>,
    limit: Option<usize>,
}

type ApiResult = Result<Json<Value>, (StatusCode, &'static str)>;
async fn status(State(history): State<History>) -> ApiResult {
    history.run(|db| {
        let now=Utc::now().timestamp();
        let current=interval_start(now);
        let (started,next)=tracking(db)?;
        let load=|sql:&str|->Result<Option<Value>,Error>{
            let raw:Option<String>=db.query_row(sql,[current],|r|r.get(0)).optional()?;
            Ok(raw.map(|text|serde_json::from_str(&text)).transpose()?)
        };
        let current_record=load("SELECT payload FROM accounting_intervals WHERE start_at=?1")?;
        let last=load("SELECT payload FROM accounting_intervals WHERE start_at<?1 ORDER BY start_at DESC LIMIT 1")?;
        Ok(json!({"recording_started_at":DateTime::from_timestamp(started,0),"next_finalize_at":next,
            "current_interval_start_at":current,"status":current_record.as_ref().and_then(|record|record["status"].as_str()).unwrap_or("waiting_for_collection"),
            "current":current_record,"latest_completed":last}))
    }).await.map(Json).map_err(|_|(StatusCode::SERVICE_UNAVAILABLE,"Accounting unavailable"))
}
async fn intervals(State(history): State<History>, Query(filter): Query<Filter>) -> ApiResult {
    let to = filter.to.unwrap_or_else(|| Utc::now().timestamp());
    let from = filter.from.unwrap_or_else(|| to.saturating_sub(86400));
    let limit = filter.limit.unwrap_or(48);
    if from < 0
        || to <= from
        || to.saturating_sub(from) > 31 * 86400
        || !(1..=1500).contains(&limit)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Use a range up to 31 days and limit 1–1500.",
        ));
    }
    history.run(move |db|{
        let mut query=db.prepare("SELECT payload FROM accounting_intervals WHERE start_at>=?1 AND start_at<?2 ORDER BY start_at LIMIT ?3")?;
        let mut rows=query.query(params![from,to,limit as i64+1])?;
        let mut result=Vec::new();
        while let Some(row)=rows.next()? {result.push(serde_json::from_str::<Value>(&row.get::<_,String>(0)?)?);}
        let truncated=result.len()>limit;result.truncate(limit);
        Ok(json!({"rows":result,"truncated":truncated}))
    }).await.map(Json).map_err(|_|(StatusCode::SERVICE_UNAVAILABLE,"Accounting unavailable"))
}
pub(crate) fn router(history: History) -> Router {
    Router::new()
        .route("/", get(status))
        .route("/intervals", get(intervals))
        .route("/report", get(report::get))
        .with_state(history)
}

mod report;

#[cfg(test)]
mod tests;
