use super::*;
use crate::history::HistoryConfig;
use chrono::{Days, Timelike};
use serde_json::json;

fn cfg(path: String) -> HistoryConfig {
    HistoryConfig {
        path,
        interval: 60,
        days: 30,
    }
}
fn settings() -> Settings {
    Settings {
        pv_confirmed: true,
        rate_entities: ["event.agile".into(), "event.agile_next".into()],
        hybrid_dc_to_ac: 0.96,
    }
}
fn timestamp(s: &str) -> i64 {
    s.parse::<DateTime<Utc>>().unwrap().timestamp()
}
fn utc(at: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(at, 0).unwrap()
}
fn close(actual: Option<f64>, expected: f64) {
    assert!(
        (actual.unwrap() - expected).abs() < 1e-9,
        "{actual:?} != {expected}"
    )
}
fn start(db: &Connection, at: i64) -> Result<(), Error> {
    db.execute(
        "UPDATE accounting_tracking SET started_at=?1,next_finalize=?2 WHERE id=1",
        params![at, interval_start(at)],
    )?;
    Ok(())
}
fn entity(metric: &str) -> String {
    if metric == "grid_net" {
        CONFIRMED_GRID_NET.into()
    } else {
        format!("sensor.{metric}")
    }
}
fn point(
    db: &Connection,
    metric: &str,
    at: i64,
    value: f64,
    status: &str,
    observed: i64,
) -> Result<(), Error> {
    db.execute(
        "INSERT OR IGNORE INTO samples VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            at,
            metric,
            utc(at).to_rfc3339(),
            utc(observed).to_rfc3339(),
            value,
            if metric == "soc_percent" { "%" } else { "W" },
            status,
            json!({"entity_id":entity(metric)}).to_string()
        ],
    )?;
    Ok(())
}
fn field(
    db: &Connection,
    metric: &str,
    start: i64,
    end: i64,
    step: usize,
    value: impl Fn(i64) -> f64,
) -> Result<(), Error> {
    for at in (start..=end).step_by(step) {
        point(db, metric, at, value(at), "valid", at)?;
    }
    Ok(())
}
fn import_rate(
    db: &Connection,
    start: i64,
    value: f64,
    seen: i64,
    source: &str,
) -> Result<(), Error> {
    db.execute("INSERT INTO prices(tariff,start_at,end_at,value,first_seen,provenance) VALUES ('E-1R-AGILE-X',?1,?2,?3,?4,?5)",
        params![start,start+PERIOD,value,seen,json!({"entity_id":source,"unit":"GBP/kWh","vat_included":true}).to_string()])?;
    Ok(())
}
fn number(record: &Value, path: &str) -> Option<f64> {
    record.pointer(path).and_then(Value::as_f64)
}
fn complete_channels(db: &Connection, at: i64) -> Result<(), Error> {
    for (metric, watts) in [
        ("household", 1000.),
        ("fit_pv", 200.),
        ("hybrid_pv_1", 300.),
        ("hybrid_pv_2", 200.),
        ("electricity_meter_demand", 500.),
        ("grid_net", 500.),
        ("hybrid_ac", 300.),
        ("charge_power_w", 600.),
        ("discharge_power_w", 0.),
        ("soc_percent", 50.),
    ] {
        field(db, metric, at, at + PERIOD, 60, |_| watts)?;
    }
    Ok(())
}

#[tokio::test]
async fn measured_flows_and_vat_inclusive_finance_are_independent_of_battery_charge() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history
        .run(|db| {
            let at = timestamp("2026-12-05T00:00:00Z");
            complete_channels(db, at)?;
            import_rate(db, at, 0.2817, at - 60, "event.agile")?;
            let result = calculate(db, at, at - 60, at + PERIOD + GRACE, &settings(), true)?;
            assert_eq!(result["status"], "complete");
            for (path, expected) in [
                ("/energy/household/kwh", 0.5),
                ("/energy/fit_ac/kwh", 0.1),
                ("/energy/hybrid_pv_2_dc/kwh", 0.1),
                ("/energy/hybrid_solar_dc/kwh", 0.25),
                ("/energy/total_solar_mixed_ac_dc/kwh", 0.35),
                ("/energy/estimated_solar_ac_equivalent/kwh", 0.34),
                ("/energy/grid_import/kwh", 0.25),
                ("/energy/grid_export/kwh", 0.),
                ("/energy/battery_charge_reported/kwh", 0.3),
                ("/energy/battery_discharge_reported/kwh", 0.),
                ("/financial/rate/p_per_kwh", 28.17),
                ("/financial/actual_import_gbp", 0.070425),
                ("/financial/no_battery_import/kwh", 0.16),
                ("/financial/no_battery_import_gbp", 0.045072),
                ("/financial/comparison/cash_difference_gbp", -0.025353),
            ] {
                close(number(&result, path), expected);
            }
            assert_eq!(result["energy"]["grid_source"], "home_mini");
            assert_eq!(result["financial"]["comparison_coverage_percent"], 100.);
            assert_eq!(result["energy"]["soc_start"]["percent"], 50.);
            assert_eq!(result["energy"]["soc_end"]["percent"], 50.);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn crossing_deficits_and_signed_grid_are_not_netted_across_the_half_hour() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history
        .run(|db| {
            let at = timestamp("2026-12-05T01:00:00Z");
            for metric in [
                "household",
                "fit_pv",
                "hybrid_pv_1",
                "hybrid_pv_2",
                "electricity_meter_demand",
            ] {
                field(db, metric, at, at + PERIOD, 60, |t| match metric {
                    "household" => 1000.,
                    "fit_pv" => 2000. * (1. - (t - at) as f64 / PERIOD as f64),
                    "electricity_meter_demand" => 1000. - 2000. * (t - at) as f64 / PERIOD as f64,
                    _ => 0.,
                })?;
            }
            import_rate(db, at, 0.50, at - 1, "event.agile")?;
            let result = calculate(db, at, at - 60, at + PERIOD + GRACE, &settings(), true)?;
            close(number(&result, "/energy/household/kwh"), 0.5);
            close(number(&result, "/energy/fit_ac/kwh"), 0.5);
            close(number(&result, "/energy/grid_import/kwh"), 0.125);
            close(number(&result, "/energy/grid_export/kwh"), 0.125);
            close(number(&result, "/financial/no_battery_import/kwh"), 0.125);
            close(
                number(&result, "/financial/comparison/cash_difference_gbp"),
                0.,
            );
            assert_eq!(result["financial"]["comparison_complete"], true);
            // Positive savings retain both zero and negative-rate revisions.
            db.execute(
                "UPDATE samples SET value=0 WHERE metric='electricity_meter_demand'",
                [],
            )?;
            for (seen, rate) in [(at + 1, 0.5), (at + 2, 0.), (at + 3, -0.1)] {
                import_rate(db, at, rate, seen, "event.agile")?;
                let r = calculate(db, at, at - 60, at + PERIOD + GRACE, &settings(), true)?;
                close(
                    number(&r, "/financial/comparison/cash_difference_gbp"),
                    0.125 * rate,
                );
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn missing_invalid_and_asynchronous_telemetry_never_become_zero() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db|{
        let at=timestamp("2026-12-05T02:00:00Z");
        complete_channels(db,at)?;
        // Missing tariff keeps financial coverage at zero even with complete energy overlap.
        let missing=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        assert_eq!(missing["financial"]["rate"],Value::Null);
        assert_eq!(missing["financial"]["comparison"]["covered_seconds"],PERIOD);
        assert_eq!(missing["financial"]["comparison_coverage_percent"],0.);
        assert!(missing["financial"]["actual_import_gbp"].is_null());
        import_rate(db,at,0.30,at-1,"event.unrelated")?;
        assert!(calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?["financial"]["rate"].is_null());
        import_rate(db,at,0.3,at-2,"event.agile")?;
        // Observation timestamps are accepted individually but are too far apart for a shared estimate.
        for t in (at..=at+PERIOD).step_by(60) {
            db.execute("UPDATE samples SET observed_at=?1 WHERE metric='hybrid_pv_2' AND sampled_at=?2",params![utc(t-200).to_rfc3339(),t])?;
        }
        let misaligned=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        close(number(&misaligned,"/energy/hybrid_pv_2_dc/kwh"),0.1);
        assert!(misaligned["financial"]["no_battery_import"]["kwh"].is_null());
        close(number(&misaligned,"/financial/actual_import_gbp"),0.075);
        assert!(misaligned["financial"]["comparison"]["cash_difference_gbp"].is_null());

        db.execute("UPDATE samples SET status='assumed_zero' WHERE metric='fit_pv'",[])?;
        let invalid=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        assert!(invalid["energy"]["fit_ac"]["kwh"].is_null());
        assert!(invalid["energy"]["total_solar_mixed_ac_dc"]["kwh"].is_null());
        assert_eq!(invalid["status"],"incomplete");
        // If the smart-meter series develops a gap, only a complete confirmed
        // Solis net series can replace it, and the selection remains explicit.
        db.execute("DELETE FROM samples WHERE metric='electricity_meter_demand' AND sampled_at BETWEEN ?1 AND ?2",
            params![at+120,at+360])?;
        let fallback=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        assert_eq!(fallback["energy"]["grid_source"],"solis_net");
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn irregular_points_split_at_midnight_boundary_and_match_step_five() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history
        .run(|db| {
            let at = timestamp("2026-12-05T00:00:00Z");
            for (offset, watts) in [
                (-40, 0.),
                (40, 3600.),
                (100, 3600.),
                (180, 7200.),
                (400, 7200.),
            ] {
                point(db, "household", at + offset, watts, "valid", at + offset)?;
            }
            point(db, "household", at + 100, 9000., "valid", at + 100)?; // ignored duplicate
            let result = calculate(db, at, at - 120, at + 400, &settings(), false)?;
            let expected = crate::demand_accuracy::integrate_household(
                db,
                &(at..at + 400),
                at - 120,
                at + 400,
            )?;
            close(number(&result, "/energy/household/kwh"), expected.energy);
            assert_eq!(result["energy"]["household"]["covered_seconds"], 180);
            assert_eq!(result["status"], "in_progress");
            // Data arriving out of order fills the gap on the next bounded calculation.
            point(db, "household", at + 290, 7200., "valid", at + 290)?;
            let repaired = calculate(db, at, at - 120, at + 400, &settings(), false)?;
            assert_eq!(repaired["energy"]["household"]["covered_seconds"], 400);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn battery_ingestion_preserves_normalized_units_and_rejects_stale_power() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    let at = timestamp("2026-12-05T03:00:00Z");
    for t in [at, at + 60] {
        let payload = json!({"soc_percent":50.0,"charge_power_w":1000.0,"discharge_power_w":0.0,
        "freshness":{"fetched_at":utc(t),"sources":{
          "soc_percent":{"entity_id":"sensor.soc","status":"fresh","observed_at":utc(t)},
          "charge_power_w":{"entity_id":"sensor.charge","status":"fresh","observed_at":utc(t)},
          "discharge_power_w":{"entity_id":"sensor.discharge","status":"older_report_accepted_via_group","observed_at":utc(t-400)}
        }}});
        history.record("battery", payload, utc(t)).await.unwrap();
    }
    history
        .run(move |db| {
            let result = calculate(db, at, at - 60, at + 60, &settings(), false)?;
            close(
                number(&result, "/energy/battery_charge_reported/kwh"),
                1. / 60.,
            );
            assert!(result["energy"]["battery_discharge_reported"]["kwh"].is_null());
            assert_eq!(result["energy"]["soc_start"]["percent"], 50.);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn first_partial_interval_restart_late_data_and_idempotent_finalization() {
    let p = std::env::temp_dir().join(format!(
        "hems-accounting-{}-{}.sqlite3",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let config = cfg(p.to_string_lossy().into());
    let at = timestamp("2026-12-05T01:00:00Z");
    let started = at + 600;
    let history = History::open(config.clone()).unwrap();
    history
        .run(move |db| {
            start(db, started)?;
            complete_channels(db, at)?; // older points in first period must be excluded.
            import_rate(db, at, 0.3, at - 2, "event.agile")?;
            tick_at(db, at + 900, &settings())?;
            let payload: String = db.query_row(
                "SELECT payload FROM accounting_intervals WHERE start_at=?1",
                [at],
                |r| r.get(0),
            )?;
            let result: Value = serde_json::from_str(&payload)?;
            assert_eq!(result["partial_first_interval"], true);
            assert_eq!(result["partial_first_day"], true);
            close(number(&result, "/energy/household/kwh"), 1. / 12.);
            Ok(())
        })
        .await
        .unwrap();
    drop(history);
    let history = History::open(config).unwrap();
    history
        .run(move |db| {
            assert_eq!(tracking(db)?.0, started);
            tick_at(db, at + PERIOD + 300, &settings())?;
            import_rate(db, at, 0.5, at + PERIOD + 301, "event.agile")?;
            tick_at(db, at + PERIOD + GRACE, &settings())?;
            let (payload, finalized): (String, bool) = db.query_row(
                "SELECT payload,finalized FROM accounting_intervals WHERE start_at=?1",
                [at],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let result: Value = serde_json::from_str(&payload)?;
            assert!(finalized);
            assert_eq!(result["status"], "incomplete");
            assert!(result["financial"]["comparison"]["cash_difference_gbp"].is_null());
            close(number(&result, "/financial/rate/p_per_kwh"), 50.);
            close(number(&result, "/energy/household/kwh"), 1. / 3.);
            import_rate(db, at, -1., at + PERIOD + GRACE + 1, "event.agile")?;
            tick_at(db, at + PERIOD + GRACE + 60, &settings())?;
            assert_eq!(
                payload,
                db.query_row(
                    "SELECT payload FROM accounting_intervals WHERE start_at=?1",
                    [at],
                    |r| r.get::<_, String>(0)
                )?
            );
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM accounting_intervals WHERE start_at<?1",
                    [at],
                    |r| r.get::<_, i64>(0)
                )?,
                0
            );
            // Outage recovery remains bounded and records unavailable periods.
            tick_at(db, at + 10 * PERIOD, &settings())?;
            assert_eq!(tracking(db)?.1, at + 5 * PERIOD);
            Ok(())
        })
        .await
        .unwrap();
    drop(history);
    std::fs::remove_file(p).unwrap();
}

#[tokio::test]
async fn aligned_asynchronous_streams_and_partial_grid_coverage() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db|{
        let at=timestamp("2026-12-05T04:00:00Z");
        let end=at+PERIOD;
        for (metric,offset,value) in [
            ("household",0,1000.),("fit_pv",30,100.),("hybrid_pv_1",15,200.),
            ("hybrid_pv_2",45,100.),("electricity_meter_demand",5,500.),
            ("discharge_power_w",5,400.),
        ] {
            field(db,metric,at-60+offset,end+60+offset,60,|_|value)?;
        }
        import_rate(db,at,1.25,at-1,"event.agile")?;
        let complete=calculate(db,at,at-120,end+GRACE,&settings(),true)?;
        close(number(&complete,"/energy/battery_discharge_reported/kwh"),0.2);
        close(number(&complete,"/financial/no_battery_import/kwh"),0.306);
        close(number(&complete,"/financial/comparison/cash_difference_gbp"),0.07);
        db.execute("DELETE FROM samples WHERE metric='electricity_meter_demand' AND sampled_at>?1 AND sampled_at<?2",
            params![at+300,at+600])?;
        let partial=calculate(db,at,at-120,end+GRACE,&settings(),true)?;
        assert!(partial["financial"]["actual_import_gbp"].is_null());
        assert!(partial["financial"]["comparison"]["cash_difference_gbp"].is_null());
        assert!(number(&partial,"/financial/recorded_actual_import_gbp").unwrap()>0.);
        assert!(number(&partial,"/financial/comparison_coverage_percent").unwrap()<100.);
        assert!(number(&partial,"/financial/no_battery_import_gbp").is_some());
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn diagnostic_api_is_read_only_and_range_queries_are_bounded() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    let start_at = Utc::now().timestamp();
    history
        .run(move |db| {
            start(db, start_at)?;
            tick_at(db, start_at, &settings())?;
            Ok(())
        })
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/accounting", listener.local_addr().unwrap());
    let app = Router::new().nest("/api/accounting", router(history));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let response: Value = client
        .get(&base)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["status"], "in_progress");
    assert_eq!(
        response["current"]["partial_first_interval"],
        start_at != interval_start(start_at)
    );
    let list: Value = client
        .get(format!(
            "{base}/intervals?from={}&to={}&limit=1",
            interval_start(start_at),
            start_at + 1800
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        client.post(&base).send().await.unwrap().status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        client
            .get(format!("{base}/intervals?from=0&to=9999999999"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    server.abort();
}

#[test]
fn london_calendar_days_have_46_or_50_distinct_utc_slots() {
    for (date, count) in [("2026-03-29", 46), ("2026-10-25", 50)] {
        let day: chrono::NaiveDate = date.parse().unwrap();
        let bounds = crate::demand_accuracy::day_bounds(day);
        let starts: Vec<_> = (bounds.start..bounds.end)
            .step_by(PERIOD as usize)
            .collect();
        assert_eq!(starts.len(), count);
        assert!(
            starts
                .iter()
                .all(|t| london_today(utc(*t)) == day && interval_start(*t) == *t)
        );
        assert_eq!(london_today(utc(bounds.end)), day + Days::new(1));
        let local_one = starts
            .iter()
            .filter(|t| utc(**t).with_timezone(&chrono_tz::Europe::London).hour() == 1)
            .count();
        assert_eq!(local_one, if count == 46 { 0 } else { 4 });
    }
}

#[tokio::test]
async fn twelve_hour_unchanged_grid_zero_retains_coverage_and_original_report() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db| {
        let at = timestamp("2026-12-05T00:00:00Z");
        for slot in [at, at + 11 * 3600 + PERIOD] {
            complete_channels(db, slot)?;
            import_rate(db, slot, 0.35, slot - 60, "event.agile")?;
            db.execute("UPDATE samples SET value=0 WHERE metric='grid_net' AND sampled_at BETWEEN ?1 AND ?2", params![slot,slot+PERIOD])?;
            db.execute("UPDATE samples SET value=0,status='unchanged',observed_at=?1,provenance=json_set(provenance,'$.retrieval_status','retrieved') WHERE metric='electricity_meter_demand' AND sampled_at BETWEEN ?2 AND ?3", params![utc(at-3600).to_rfc3339(), slot, slot+PERIOD])?;
            let result=calculate(db, slot, at-60, slot+PERIOD+GRACE, &settings(), true)?;
            assert_eq!(result["energy"]["grid_source"], "home_mini");
            close(number(&result,"/energy/grid_import/kwh"),0.);
            close(number(&result,"/energy/grid_import/unchanged_estimate_seconds"),1800.);
            close(number(&result,"/financial/actual_import_gbp"),0.);
            assert_eq!(result["financial"]["comparison_confidence"],"includes_unchanged_zero_estimates");
        }
        db.execute("UPDATE samples SET value=500 WHERE metric='grid_net'", [])?;
        let result=calculate(db, at, at-60, at+PERIOD+GRACE, &settings(), true)?;
        assert_eq!(result["energy"]["grid_source"], "solis_net");
        assert_eq!(result["energy"]["home_mini_held_conflict_seconds"],1800);
        // A materially contradicted old non-zero state is also excluded.
        db.execute("UPDATE samples SET value=300 WHERE metric='electricity_meter_demand'", [])?;
        let result=calculate(db, at, at-60, at+PERIOD+GRACE, &settings(), true)?;
        assert_eq!(result["energy"]["grid_source"], "solis_net");
        assert_eq!(result["energy"]["home_mini_import"]["covered_seconds"],0);
        // Two contradictory old estimates are not independent proof of either.
        db.execute("UPDATE samples SET status='unchanged',observed_at=?1,provenance=json_set(provenance,'$.retrieval_status','retrieved') WHERE metric='grid_net'",params![utc(at-3600).to_rfc3339()])?;
        let conflict=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        assert_eq!(conflict["energy"]["grid_source"],"unavailable");
        assert_eq!(conflict["energy"]["home_mini_held_conflict_seconds"],1800);
        assert_eq!(conflict["energy"]["solis_held_conflict_seconds"],1800);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn nighttime_fit_zero_enables_labelled_savings_without_rewriting_observation() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db| {
        let at = timestamp("2026-12-05T00:00:00Z");
        complete_channels(db, at)?;
        import_rate(db, at, 0.30, at - 60, "event.agile")?;
        let observed = utc(at - 3600).to_rfc3339();
        let provenance = json!({
            "entity_id": crate::api::FIT_POWER_ENTITY,
            "retrieval_status": "retrieved", "source_status": "unavailable_state",
            "assumption": crate::api::FIT_NIGHT_ASSUMPTION,
            "source_timestamps": {"observed_at": observed},
        }).to_string();
        db.execute("UPDATE samples SET status='assumed_zero',value=0,observed_at=?1,provenance=?2 WHERE metric='fit_pv'", params![observed,provenance])?;
        db.execute("UPDATE samples SET value=0 WHERE metric IN ('electricity_meter_demand','grid_net','hybrid_pv_1','hybrid_pv_2')", [])?;
        let result = calculate(db, at, at-60, at+PERIOD+GRACE, &settings(), true)?;
        assert_eq!(result["methodology_version"], 4);
        close(number(&result,"/energy/fit_ac/kwh"),0.);
        close(number(&result,"/energy/fit_ac/nighttime_fit_estimate_seconds"),1800.);
        close(number(&result,"/energy/total_solar_mixed_ac_dc/nighttime_fit_estimate_seconds"),1800.);
        close(number(&result,"/financial/actual_import_gbp"),0.);
        close(number(&result,"/financial/no_battery_import_gbp"),0.15);
        close(number(&result,"/financial/comparison/cash_difference_gbp"),0.15);
        close(number(&result,"/financial/comparison/nighttime_fit_estimate_seconds"),1800.);
        assert_eq!(result["financial"]["comparison_confidence"],"includes_nighttime_fit_estimates");
        db.execute("UPDATE samples SET status='unchanged',observed_at=?1,provenance=json_set(provenance,'$.retrieval_status','retrieved') WHERE metric IN ('hybrid_pv_1','hybrid_pv_2')",params![observed])?;
        let both=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        assert_eq!(both["financial"]["comparison_confidence"],"includes_nighttime_fit_and_unchanged_zero_estimates");
        close(number(&both,"/financial/comparison/cash_difference_gbp"),0.15);
        // Preserve a finalized v2 payload even if now sufficient evidence exists.
        save(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        db.execute("UPDATE accounting_intervals SET methodology_version=2,payload='{\"methodology_version\":2}' WHERE start_at=?1",params![at])?;
        save(db,at,at-60,at+PERIOD+GRACE+60,&settings(),true)?;
        let saved:(i64,String)=db.query_row("SELECT methodology_version,payload FROM accounting_intervals WHERE start_at=?1",params![at],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(saved.0,2);
        assert_eq!(serde_json::from_str::<Value>(&saved.1)?["methodology_version"],2);
        let strict = power_history::load(db,"fit_pv",at,at+PERIOD)?;
        assert!(strict.iter().all(|p| p.reading.is_none()));
        let accepted=power_history::load_with_fit_estimate(db,"fit_pv",at,at+PERIOD,true)?;
        assert_eq!(accepted[0].reading.as_ref().unwrap().observed_at,at-3600);
        assert_eq!(accepted[0].reading.as_ref().unwrap().alignment_at,at);
        let mut unconfirmed=settings();
        unconfirmed.pv_confirmed=false;
        assert!(calculate(db,at,at-60,at+PERIOD+GRACE,&unconfirmed,true)?["financial"]["comparison"]["cash_difference_gbp"].is_null());

        // Every required provenance element is independently mandatory.
        for (path, bad) in [
            ("$.source_status","unknown_state"),
            ("$.retrieval_status","failed"),
            ("$.assumption","generic zero fallback"),
            ("$.entity_id","sensor.unrelated"),
        ] {
            db.execute("UPDATE samples SET provenance=json_set(?1,?2,?3) WHERE metric='fit_pv'",params![provenance,path,bad])?;
            let rejected=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
            assert_eq!(rejected["energy"]["fit_ac"]["covered_seconds"],0);
            assert!(rejected["financial"]["comparison"]["cash_difference_gbp"].is_null());
        }
        db.execute("UPDATE samples SET provenance=?1 WHERE metric='fit_pv'",params![provenance])?;
        db.execute("UPDATE samples SET status='ha_timeout',value=NULL WHERE metric='fit_pv' AND sampled_at=?1",params![at+900])?;
        let partial=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        close(number(&partial,"/financial/comparison/nighttime_fit_estimate_seconds"),1680.);
        assert!(partial["financial"]["comparison"]["cash_difference_gbp"].is_null());
        assert_eq!(partial["financial"]["comparison_status"],"incomplete");
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn twelve_hour_unchanged_nonzero_and_zero_power_are_estimated_with_provenance() {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db|{
        let at=timestamp("2026-12-05T00:00:00Z");
        // Long-lived valid HA states (with and without same-inverter witness);
        // unchanged signed export, SOC and battery direction are not exceptions.
        for (metric,value,status) in [
            ("fit_pv",20.,"older_report_accepted_via_group"),
            ("hybrid_pv_1",0.,"unchanged"),("hybrid_pv_2",0.,"unchanged"),
            ("household",200.,"unchanged"),("grid_net",-10.,"unchanged"),
            ("electricity_meter_demand",-10.,"unchanged"),
            ("charge_power_w",0.,"unchanged"),("discharge_power_w",220.,"unchanged"),
        ] {
            for t in (at..=at+12*3600).step_by(60) {
                point(db,metric,t,value,status,at-3600)?;
            }
        }
        db.execute("UPDATE samples SET provenance=json_set(provenance,'$.retrieval_status','retrieved')",[])?;
        db.execute("UPDATE samples SET provenance=json_set(provenance,'$.entity_id',?1) WHERE metric='fit_pv'",params![crate::api::FIT_POWER_ENTITY])?;
        for slot in (at..at+12*3600).step_by(PERIOD as usize){
            import_rate(db,slot,0.30,slot-60,"event.agile")?;
            let r=calculate(db,slot,at-60,slot+PERIOD+GRACE,&settings(),true)?;
            assert_eq!(r["methodology_version"],4);
            close(number(&r,"/energy/fit_ac/kwh"),0.01);
            close(number(&r,"/energy/fit_ac/unchanged_nonzero_estimate_seconds"),1800.);
            close(number(&r,"/energy/hybrid_solar_dc/kwh"),0.);
            close(number(&r,"/energy/hybrid_solar_dc/unchanged_nonzero_estimate_seconds"),0.);
            close(number(&r,"/energy/grid_export/kwh"),0.005);
            close(number(&r,"/energy/grid_import/kwh"),0.);
            close(number(&r,"/financial/comparison/cash_difference_gbp"),0.027);
            close(number(&r,"/financial/comparison/unchanged_nonzero_estimate_seconds"),1800.);
            assert_eq!(r["financial"]["comparison_confidence"],"includes_unchanged_nonzero_estimates");
        }
        let points=power_history::load(db,"fit_pv",at+11*3600,at+11*3600+60)?;
        let original=points[0].reading.as_ref().unwrap();
        assert_eq!(original.observed_at,at-3600);
        assert!(original.unchanged);
        assert_eq!(original.alignment_at,at+11*3600);

        // A successful old nonzero does not authorize missing or invalid readings.
        for (status,value,retrieved,unit) in [
            ("ha_connection_failed",Some(20.),"failed","W"),
            ("unavailable_state",Some(20.),"retrieved","W"),
            ("unknown_state",Some(20.),"retrieved","W"),
            ("unchanged",Some(20.),"failed","W"),
            ("unchanged",Some(20.),"retrieved","kWh"),
            ("unchanged",Some(-20.),"retrieved","W"),
            ("unchanged",None,"retrieved","W"),
        ] {
            db.execute("UPDATE samples SET status=?1,value=?2,unit=?3,provenance=json_set(provenance,'$.retrieval_status',?4) WHERE metric='fit_pv' AND sampled_at=?5",params![status,value,unit,retrieved,at+900])?;
            let r=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
            close(number(&r,"/energy/fit_ac/covered_seconds"),1680.);
            assert!(r["financial"]["comparison"]["cash_difference_gbp"].is_null());
        }
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn repeated_recent_state_aligns_without_relaxing_genuine_skew_and_zero_transition_is_estimated()
 {
    let history = History::open(cfg(":memory:".into())).unwrap();
    history.run(|db|{
        let at=timestamp("2026-12-05T00:00:00Z");
        complete_channels(db,at)?;
        import_rate(db,at,0.3,at-60,"event.agile")?;
        db.execute("UPDATE samples SET provenance=json_set(provenance,'$.retrieval_status','retrieved')",[])?;
        // The first three minutes share one actual observation; it is old
        // enough to fail the 120s alignment check but still a recent HA status.
        db.execute("UPDATE samples SET observed_at=?1,value=20 WHERE metric='fit_pv' AND sampled_at BETWEEN ?2 AND ?3",params![utc(at-120).to_rfc3339(),at,at+180])?;
        let r=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        // the stable first three segments are accepted; the changed observation
        // at minute four is genuinely skewed and remains a gap.
        close(number(&r,"/energy/fit_ac/unchanged_nonzero_estimate_seconds"),180.);
        close(number(&r,"/financial/comparison/covered_seconds"),1740.);
        let points=power_history::load(db,"fit_pv",at,at+180)?;
        assert_eq!(points[0].reading.as_ref().unwrap().observed_at,at-120);
        // Restore fit state to a qualified measured zero, transition into the
        // nighttime FIT estimate and then back to an actual nonzero report.
        db.execute("UPDATE samples SET value=0,observed_at=fetched_at,provenance=json_set(provenance,'$.entity_id',?1) WHERE metric='fit_pv'",params![crate::api::FIT_POWER_ENTITY])?;
        db.execute("UPDATE samples SET status='assumed_zero',provenance=json_set(provenance,'$.source_status','unavailable_state','$.assumption',?1) WHERE metric='fit_pv' AND sampled_at BETWEEN ?2 AND ?3",params![crate::api::FIT_NIGHT_ASSUMPTION,at+60,at+120])?;
        db.execute("UPDATE samples SET value=100 WHERE metric='fit_pv' AND sampled_at=?1",params![at+180])?;
        let result=calculate(db,at,at-60,at+PERIOD+GRACE,&settings(),true)?;
        close(number(&result,"/energy/fit_ac/nighttime_fit_estimate_seconds"),120.);
        close(number(&result,"/energy/fit_ac/covered_seconds"),1740.);
        Ok(())
    }).await.unwrap();
}

/// Explicit Step 8 oracle: the expected GBP values below are calculated from
/// the requirements, not from production integration or cost helpers.
#[tokio::test]
async fn step8_independent_financial_operating_scenarios() {
    let h = History::open(cfg(":memory:".into())).unwrap();
    h.run(|db| {
        let at = timestamp("2026-12-06T00:00:00Z");
        // household, FIT AC, hybrid DC inputs, signed grid, hybrid AC,
        // reported battery charge and discharge (W), price GBP/kWh,
        // independent expected actual, no-battery, and matched difference GBP.
        let cases = [
            (
                "A expensive discharge",
                2000.,
                0.,
                0.,
                0.,
                0.,
                2000.,
                0.,
                2100.,
                0.60,
                0.,
                0.60,
                0.60,
            ),
            (
                "B overnight charging",
                400.,
                0.,
                0.,
                0.,
                5400.,
                -5000.,
                4800.,
                0.,
                0.20,
                0.54,
                0.04,
                -0.50,
            ),
            (
                "C solar surplus; both arrays",
                1000.,
                1040.,
                600.,
                400.,
                -1000.,
                960.,
                0.,
                0.,
                0.30,
                0.,
                0.,
                0.,
            ),
            (
                "D negative tariff charging",
                400.,
                0.,
                0.,
                0.,
                5400.,
                -5000.,
                4800.,
                0.,
                -0.10,
                -0.27,
                -0.02,
                0.25,
            ),
            // 1.5 kWh household, 0.3 FIT + 0.48 hybrid AC, 0.25 actual grid.
            (
                "solar plus battery discharge",
                3000.,
                600.,
                600.,
                400.,
                500.,
                1900.,
                0.,
                1000.,
                0.40,
                0.10,
                0.288,
                0.188,
            ),
            // Household only 0.6 kWh while PV is charging battery; no grid.
            (
                "solar charging battery",
                1200.,
                240.,
                1500.,
                500.,
                0.,
                960.,
                1000.,
                0.,
                0.30,
                0.,
                0.,
                0.,
            ),
            // 2.5 kWh load, 1.5 kWh supplied by battery, 1 kWh imported.
            (
                "load exceeds battery",
                5000.,
                0.,
                0.,
                0.,
                2000.,
                3000.,
                0.,
                3200.,
                0.50,
                0.50,
                1.25,
                0.75,
            ),
        ];
        // Independent records so one scenario's endpoint can't alter the next.
        for (
            i,
            (
                label,
                house,
                fit,
                p1,
                p2,
                grid_w,
                ac,
                charge,
                discharge,
                tariff,
                actual,
                counter,
                saving,
            ),
        ) in cases.into_iter().enumerate()
        {
            let slot = at + i as i64 * 2 * PERIOD;
            for (metric, value) in [
                ("household", house),
                ("fit_pv", fit),
                ("hybrid_pv_1", p1),
                ("hybrid_pv_2", p2),
                ("electricity_meter_demand", grid_w),
                ("grid_net", grid_w),
                ("hybrid_ac", ac),
                ("charge_power_w", charge),
                ("discharge_power_w", discharge),
                ("soc_percent", 50.),
            ] {
                field(db, metric, slot, slot + PERIOD, 60, |_| value)?;
            }
            import_rate(db, slot, tariff, slot - 60, "event.agile")?;
            let r = calculate(db, slot, at - 60, slot + PERIOD + GRACE, &settings(), true)?;
            assert_eq!(r["financial"]["comparison_complete"], true, "{label}");
            close(number(&r, "/financial/actual_import_gbp"), actual);
            close(number(&r, "/financial/no_battery_import_gbp"), counter);
            close(
                number(&r, "/financial/comparison/cash_difference_gbp"),
                saving,
            );
            close(number(&r, "/energy/ac_balance_difference/kwh"), 0.);
            // Neither battery-flow channel enters household or solar output.
            close(number(&r, "/energy/household/kwh"), house / 2000.);
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn step8_independent_missing_and_variable_solar_no_netting_or_hidden_import() {
    let h = History::open(cfg(":memory:".into())).unwrap();
    h.run(|db| {
        let at = timestamp("2026-12-06T12:00:00Z");
        // E. 1 kWh imported at 25p; FIT omitted. Standalone cost is known,
        // the counterfactual and matched difference must be unavailable.
        for (metric, value) in [
            ("household", 2000.),
            ("hybrid_pv_1", 0.),
            ("hybrid_pv_2", 0.),
            ("electricity_meter_demand", 2000.),
        ] {
            field(db, metric, at, at + PERIOD, 60, |_| value)?;
        }
        import_rate(db, at, 0.25, at - 60, "event.agile")?;
        let e = calculate(db, at, at - 60, at + PERIOD + GRACE, &settings(), true)?;
        close(number(&e, "/financial/actual_import_gbp"), 0.25);
        assert!(e["financial"]["comparison"]["cash_difference_gbp"].is_null());
        assert_eq!(e["financial"]["comparison"]["covered_seconds"], 0);

        // F. Constant 2 kW load, solar linearly rises from zero to 4 kW.
        // Half-hour totals both equal 1 kWh, but the first 15 minutes have
        // a triangular deficit: 0.5 * 0.25 h * 2 kW = 0.25 kWh.
        // Signed grid crosses from +2 kW to -2 kW: separate 0.25 kWh each.
        let slot = at + 2 * PERIOD;
        for t in (slot..=slot + PERIOD).step_by(60) {
            let progress = (t - slot) as f64 / 1800.;
            for (metric, value) in [
                ("household", 2000.),
                ("fit_pv", 4000. * progress),
                ("hybrid_pv_1", 0.),
                ("hybrid_pv_2", 0.),
                ("electricity_meter_demand", 2000. - 4000. * progress),
            ] {
                point(db, metric, t, value, "valid", t)?;
            }
        }
        import_rate(db, slot, 0.40, slot - 60, "event.agile")?;
        let f = calculate(db, slot, at - 60, slot + PERIOD + GRACE, &settings(), true)?;
        close(number(&f, "/energy/grid_import/kwh"), 0.25);
        close(number(&f, "/energy/grid_export/kwh"), 0.25);
        close(number(&f, "/energy/household/kwh"), 1.);
        close(number(&f, "/energy/fit_ac/kwh"), 1.);
        close(number(&f, "/financial/no_battery_import/kwh"), 0.25);
        close(number(&f, "/financial/actual_import_gbp"), 0.10);
        close(number(&f, "/financial/comparison/cash_difference_gbp"), 0.);
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn step8_interrupted_accounting_transaction_recovers_without_duplicate_or_rewrite() {
    let h = History::open(cfg(":memory:".into())).unwrap();
    h.run(|db| {
        let at = timestamp("2026-12-06T00:00:00Z");
        start(db, at)?;
        complete_channels(db, at)?;
        import_rate(db, at, 0.30, at - 60, "event.agile")?;
        // Simulate a process termination before SQLite commits the accounting
        // record and durable cursor in the same transaction.
        {
            let tx = db.transaction()?;
            save(&tx, at, at, at + PERIOD + GRACE, &settings(), true)?;
            tx.execute(
                "UPDATE accounting_tracking SET next_finalize=?1 WHERE id=1",
                params![at + PERIOD],
            )?;
            // Drop without committing, like transaction interruption.
        }
        assert_eq!(tracking(db)?.1, at);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM accounting_intervals WHERE start_at=?1",
                params![at],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        tick_at(db, at + PERIOD + GRACE, &settings())?;
        assert_eq!(tracking(db)?.1, at + PERIOD);
        let payload: String = db.query_row(
            "SELECT payload FROM accounting_intervals WHERE start_at=?1",
            params![at],
            |row| row.get(0),
        )?;
        tick_at(db, at + PERIOD + GRACE + 60, &settings())?;
        assert_eq!(
            payload,
            db.query_row(
                "SELECT payload FROM accounting_intervals WHERE start_at=?1",
                params![at],
                |row| row.get::<_, String>(0)
            )?
        );
        Ok(())
    })
    .await
    .unwrap();
}
