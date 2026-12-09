use super::*;
use crate::history::HistoryConfig;
fn ts(s: &str) -> i64 {
    s.parse::<DateTime<Utc>>().unwrap().timestamp()
}
fn settings() -> Mapping {
    Mapping::new(
        true,
        [
            "sensor.solis_s6_gr1p_active_power",
            "sensor.solis_s6_eh1p_pv_power_1",
            "sensor.solis_s6_eh1p_pv_power_2",
        ]
        .map(str::to_owned),
        None,
    )
}
fn config(path: String) -> HistoryConfig {
    HistoryConfig {
        path,
        interval: 60,
        days: 30,
    }
}
fn close(v: &Value, expected: f64) {
    assert!(
        (v.as_f64().unwrap() - expected).abs() < 1e-9,
        "{v} != {expected}"
    );
}
fn record(
    db: &Connection,
    at: i64,
    elapsed: i64,
    values: [Option<f64>; 3],
    shared: Option<f64>,
    factor: f64,
    finalized: bool,
) -> Result<(), Error> {
    let map = settings();
    let item = |kwh: Option<f64>, ids: Vec<String>| json!({"kwh":kwh,"covered_seconds":if kwh.is_some(){elapsed}else{0},"unchanged_estimate_seconds":if kwh.is_some(){elapsed}else{0},"unchanged_nonzero_estimate_seconds":if kwh.is_some_and(|v|v>0.){elapsed}else{0},"nighttime_fit_estimate_seconds":0,"source_entities":ids});
    let r = json!({"elapsed_seconds":elapsed,"calculated_at":at+elapsed,"assumptions":{"pv_mappings_confirmed":true,"hybrid_dc_to_ac":factor},"energy":{
        "fit_ac":item(values[0],vec![map.entities[0].clone()]),"hybrid_pv_1_dc":item(values[1],vec![map.entities[1].clone()]),"hybrid_pv_2_dc":item(values[2],vec![map.entities[2].clone()]),"estimated_solar_ac_equivalent":item(shared,map.entities.to_vec())}});
    db.execute(
        "INSERT OR REPLACE INTO accounting_intervals VALUES(?1,?2,?3,?4,?5,4,?6)",
        params![
            at,
            at + 1800,
            london_today(DateTime::from_timestamp(at, 0).unwrap()).to_string(),
            finalized,
            at + elapsed,
            r.to_string()
        ],
    )?;
    Ok(())
}
#[tokio::test]
async fn confirmed_reverse_orientation_conversion_and_provisional_deduplication() {
    let h = History::open(config(":memory:".into())).unwrap();
    h.run(|db| {
        let start = ts("2026-12-08T00:00:00Z");
        record(
            db,
            start,
            1800,
            [Some(1.), Some(2.), Some(3.)],
            Some(5.8),
            0.96,
            true,
        )?;
        record(
            db,
            start + 1800,
            300,
            [Some(0.1), Some(0.2), Some(0.3)],
            Some(0.58),
            0.96,
            false,
        )?;
        let r = today(db, &settings(), start + 2100)?;
        assert_eq!(r["nw_pv_input"], 2);
        close(&r["arrays"]["fit"]["actual_kwh"], 1.1);
        close(&r["arrays"]["hybrid_1"]["actual_kwh"], 3.168);
        close(&r["arrays"]["hybrid_2"]["actual_kwh"], 2.112);
        close(&r["arrays"]["hybrid_1"]["raw_kwh"], 3.3);
        close(&r["combined"]["actual_kwh"], 6.38);
        assert_eq!(r["combined"]["covered_seconds"], 2100);
        assert_eq!(
            r["arrays"]["fit"]["unchanged_nonzero_estimate_seconds"],
            2100
        );
        record(
            db,
            start + 1800,
            1800,
            [Some(0.2), Some(0.4), Some(0.6)],
            Some(1.1),
            0.9,
            true,
        )?;
        let r = today(db, &settings(), start + 3600)?;
        close(&r["arrays"]["hybrid_1"]["actual_kwh"], 3.42);
        close(&r["combined"]["actual_kwh"], 6.9);
        assert_eq!(r["combined"]["covered_seconds"], 3600);
        assert_eq!(r["hybrid_dc_to_ac_factors"], json!([0.96, 0.9]));
        Ok(())
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn missing_and_zero_are_distinct_and_combined_uses_shared_coverage() {
    let h = History::open(config(":memory:".into())).unwrap();
    h.run(|db| {
        let start = ts("2026-12-08T00:00:00Z");
        record(
            db,
            start,
            1800,
            [Some(0.), Some(0.), None],
            None,
            0.96,
            true,
        )?;
        let r = today(db, &settings(), start + 1800)?;
        close(&r["arrays"]["fit"]["actual_kwh"], 0.);
        assert!(r["arrays"]["hybrid_1"]["actual_kwh"].is_null());
        assert!(r["combined"]["actual_kwh"].is_null());
        record(
            db,
            start + 1800,
            1800,
            [Some(1.), Some(2.), Some(3.)],
            Some(5.8),
            0.96,
            true,
        )?;
        let r = today(db, &settings(), start + 3600)?;
        close(&r["combined"]["actual_kwh"], 5.8);
        assert_eq!(r["combined"]["covered_seconds"], 1800);
        assert_eq!(r["combined"]["status"], "partial");
        close(&r["arrays"]["fit"]["coverage_percent"], 100.);
        let mut m = settings();
        m.nw_input = None;
        let r = today(db, &m, start + 3600)?;
        assert!(r["arrays"]["hybrid_1"].is_null());
        assert!(r["combined"]["actual_kwh"].is_number());
        m.entities[2] = "sensor.unrelated".into();
        let r = today(db, &m, start + 3600)?;
        assert!(r["combined"]["actual_kwh"].is_null());
        Ok(())
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn london_midnight_dst_and_file_restart_without_new_storage() {
    let path = std::env::temp_dir().join(format!(
        "hems-solar-today-{}.sqlite3",
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let cfg = config(path.to_string_lossy().into());
    let h = History::open(cfg.clone()).unwrap();
    h.run(|db| {
        let start = ts("2026-10-24T23:00:00Z"); // London 25 October midnight, 25h day
        let end = ts("2026-10-26T00:00:00Z");
        record(
            db,
            start - 1800,
            1800,
            [Some(9.), Some(9.), Some(9.)],
            Some(26.28),
            0.96,
            true,
        )?;
        for t in (start..end).step_by(1800) {
            record(
                db,
                t,
                1800,
                [Some(0.1), Some(0.), Some(0.)],
                Some(0.1),
                0.96,
                true,
            )?;
        }
        let r = today(db, &settings(), end - 1)?;
        assert_eq!(r["date"], "2026-10-25");
        // Last fixture is finalized one second after this requested instant;
        // it is deliberately excluded rather than prorated or double counted.
        close(&r["combined"]["actual_kwh"], 4.9);
        Ok(())
    })
    .await
    .unwrap();
    drop(h);
    let h = History::open(cfg).unwrap();
    h.run(|db| {
        let end = ts("2026-10-26T00:00:00Z");
        let old = today(db, &settings(), end - 1)?;
        close(&old["combined"]["actual_kwh"], 4.9);
        let new = today(db, &settings(), end)?;
        assert_eq!(new["date"], "2026-10-26");
        assert!(new["combined"]["actual_kwh"].is_null());
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            8
        );
        Ok(())
    })
    .await
    .unwrap();
    drop(h);
    std::fs::remove_file(path).unwrap();
}
