//! Strict, timestamp-preserving readings from persisted telemetry.
use chrono::{DateTime, Utc};
use rusqlite::Connection;

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(crate) struct Point {
    pub at: i64,
    pub reading: Option<Reading>,
}

pub(crate) struct Reading {
    pub value: f64,
    pub entity: String,
    pub observed_at: i64,
    pub alignment_at: i64,
    pub retrieved_at: Option<i64>,
    pub unchanged: bool,
    pub nighttime_fit_estimate: bool,
}

pub(crate) fn load(
    db: &Connection,
    metric: &str,
    from: i64,
    through: i64,
) -> Result<Vec<Point>, Error> {
    load_with_fit_estimate(db, metric, from, through, false)
}

/// Accounting-only opt-in for the explicit nighttime FIT assumption.
pub(crate) fn load_with_fit_estimate(
    db: &Connection,
    metric: &str,
    from: i64,
    through: i64,
    allow_night_fit: bool,
) -> Result<Vec<Point>, Error> {
    let battery = matches!(
        metric,
        "charge_power_w" | "discharge_power_w" | "soc_percent"
    );
    let signed = matches!(
        metric,
        "grid_net" | "electricity_meter_demand" | "hybrid_ac"
    );
    let unit = if metric == "soc_percent" { "%" } else { "W" };
    let mut query = db.prepare_cached(
        "SELECT sampled_at, value, observed_at, fetched_at,
                coalesce(json_extract(provenance, '$.entity_id'), json_extract(provenance, '$.reading.entity_id')), status, unit, coalesce(json_extract(provenance, '$.retrieval_status'),json_extract(provenance, '$.reading.retrieval_status')), json_extract(provenance, '$.source_status'), json_extract(provenance, '$.assumption')
         FROM samples WHERE metric=?1 AND sampled_at BETWEEN ?2 AND ?3 ORDER BY sampled_at",
    )?;
    let mut rows = query.query(rusqlite::params![metric, from, through])?;
    let mut points = Vec::new();
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let value: Option<f64> = row.get(1)?;
        let observed = row
            .get::<_, Option<String>>(2)?
            .and_then(|s| s.parse::<DateTime<Utc>>().ok());
        let fetched = row.get::<_, String>(3)?.parse::<DateTime<Utc>>().ok();
        let entity: Option<String> = row.get(4)?;
        let status: String = row.get(5)?;
        let actual_unit: Option<String> = row.get(6)?;
        let retrieval: Option<String> = row.get(7)?;
        let source_status: Option<String> = row.get(8)?;
        let assumption: Option<String> = row.get(9)?;
        let recently_reported = status == "valid"
            || battery && matches!(status.as_str(), "fresh" | "future_within_tolerance");
        let unchanged = matches!(
            status.as_str(),
            "unchanged" | "older_report_accepted_via_group"
        ) || metric == "soc_percent" && status == "last_known";
        let value = value.filter(|v| {
            actual_unit.as_deref() == Some(unit)
                && v.is_finite()
                && (signed || *v >= 0.)
                && (metric != "soc_percent" || *v <= 100.)
        });
        let reading = value
            .zip(entity.filter(|id| !id.is_empty()))
            .zip(observed.zip(fetched))
            .and_then(|((value, entity), (observed, fetched))| {
                let retrieved = retrieval.as_deref() == Some("retrieved")
                    && (at - fetched.timestamp()).abs()
                        <= crate::home_assistant::RECENT_REPORT_SECONDS
                    && crate::home_assistant::report_age_seconds(observed, fetched) >= -30;
                let hold = unchanged && retrieved;
                let fresh = recently_reported
                    && retrieval.as_deref() != Some("failed")
                    && crate::home_assistant::report_is_recent(observed, fetched);
                // The collector already checked confirmed mapping and civil twilight
                // at retrieval. Never infer this estimate from a generic missing row.
                let night = allow_night_fit
                    && metric == "fit_pv"
                    && entity == crate::api::FIT_POWER_ENTITY
                    && status == "assumed_zero"
                    && source_status.as_deref() == Some("unavailable_state")
                    && assumption.as_deref() == Some(crate::api::FIT_NIGHT_ASSUMPTION)
                    && retrieved
                    && value == 0.;
                (fresh || hold || night).then(|| Reading {
                    value,
                    entity,
                    observed_at: observed.timestamp(),
                    alignment_at: if hold || night {
                        fetched.timestamp()
                    } else {
                        observed.timestamp()
                    },
                    retrieved_at: retrieved.then(|| fetched.timestamp()),
                    unchanged: hold,
                    nighttime_fit_estimate: night,
                })
            });
        points.push(Point { at, reading });
    }
    Ok(points)
}
