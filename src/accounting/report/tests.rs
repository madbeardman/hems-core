use super::*;
use crate::history::HistoryConfig;

fn ts(value: &str) -> i64 {
    value.parse::<DateTime<Utc>>().unwrap().timestamp()
}
fn fixture(start: i64) -> History {
    let h = History::open(HistoryConfig {
        path: ":memory:".into(),
        interval: 60,
        days: 30,
    })
    .unwrap();
    // Tests set tracking in their database closure; no host-local time dependence.
    let _ = start;
    h
}
fn begin(db: &Connection, start: i64) -> Result<(), Error> {
    db.execute(
        "UPDATE accounting_tracking SET started_at=?1,next_finalize=?2 WHERE id=1",
        params![start, interval_start(start)],
    )?;
    Ok(())
}
fn put(
    db: &Connection,
    at: i64,
    finalized: bool,
    actual: f64,
    counter: f64,
    rate: Option<f64>,
    covered: i64,
    standalone: f64,
) -> Result<(), Error> {
    let metric = |kwh: f64| json!({"kwh":kwh,"covered_seconds":PERIOD,"unchanged_estimate_seconds":PERIOD,"nighttime_fit_estimate_seconds":0});
    let actual_cost = rate.map(|r| actual * r);
    let counter_cost = rate.map(|r| counter * r);
    let record = json!({"status":if covered==PERIOD&&rate.is_some(){"complete"}else{"incomplete"},
        "methodology_version":3,"energy":{"household":metric(2.),"grid_import":metric(standalone),"grid_export":metric(0.2),"fit_ac":metric(0.3),
            "hybrid_solar_dc":metric(0.5),"total_solar_mixed_ac_dc":metric(0.8),"estimated_solar_ac_equivalent":metric(0.78),
            "battery_charge_reported":metric(1.),"battery_discharge_reported":metric(0.4),"grid_source":"home_mini",
            "soc_start":{"percent":40,"observed_at":at-10,"sample_at":at,"unchanged":true},
            "soc_end":{"percent":60,"observed_at":at+PERIOD,"sample_at":at+PERIOD,"unchanged":false}},
        "financial":{"recorded_actual_import_gbp":rate.map(|r|standalone*r),"actual_import_gbp":rate.map(|r|standalone*r),
            "rate":rate.map(|r|json!({"gbp_per_kwh":r})), "comparison":{"actual_import_kwh":actual,"no_battery_import_kwh":counter,
                "covered_seconds":covered,"financial_covered_seconds":if rate.is_some(){covered}else{0},
                "recorded_cash_difference_gbp":actual_cost.zip(counter_cost).map(|(a,c)|c-a),
                "unchanged_estimate_seconds":covered,"nighttime_fit_estimate_seconds":covered},
            "no_battery_import":metric(counter),"standing_charges_gbp":12,"fit_payments_gbp":23,"export_revenue_gbp":34},
        "assumptions":{"hybrid_dc_to_ac":0.96}});
    let day = london_today(DateTime::from_timestamp(at, 0).unwrap());
    db.execute(
        "INSERT INTO accounting_intervals VALUES(?1,?2,?3,?4,?5,3,?6)",
        params![
            at,
            at + PERIOD,
            day.to_string(),
            finalized,
            at + PERIOD,
            record.to_string()
        ],
    )?;
    Ok(())
}
fn close(value: &Value, expected: f64) {
    assert!(
        (value.as_f64().unwrap() - expected).abs() < 1e-10,
        "{value} != {expected}"
    );
}

#[tokio::test]
async fn matched_costs_keep_signed_values_and_exclude_standing_and_export_income() {
    let at = ts("2026-12-05T00:00:00Z");
    let h = fixture(at);
    h.run(move |db| {
        begin(db, at)?;
        put(db, at, true, 0., 1., Some(0.3), 1800, 0.)?; // 30p avoided, zero grid import
        put(db, at + 1800, true, 2., 1., Some(0.2), 1800, 2.)?; // charging costs more, -20p
        put(db, at + 3600, true, 1., 1., Some(-0.1), 1800, 1.)?; // negative tariff, zero saving
        put(db, at + 5400, true, 0.25, 0.5, Some(0.4), 900, 1.)?; // matched v standalone differ
        put(db, at + 7200, true, 1., 2., None, 1800, 1.)?; // missing tariff
        put(db, at + 9000, false, 10., 10., Some(1.), 1800, 10.)?; // provisional ignored
        let r = report(db, Period::Today, 0, at + 12600)?;
        let f = &r["financial"];
        let c = &r["coverage"];
        close(&f["actual_import_gbp"], 0.4);
        close(&f["estimated_no_battery_gbp"], 0.6);
        close(&f["savings_gbp"], 0.2);
        close(&f["percentage_reduction"], 100. / 3.);
        close(&f["standalone_actual_import_gbp"], 0.7);
        assert!(
            f["standing_charges_gbp"].is_null()
                && f["export_revenue_gbp"].is_null()
                && f["fit_payments_gbp"].is_null()
        );
        assert_eq!(r["limitations"]["fit_deemed_export_fraction"], 0.5);
        assert_eq!(c["comparison_seconds"], 6300);
        assert_eq!(c["missing_tariff_seconds"], 1800);
        assert_eq!(c["pending_or_missing_completed_seconds"], 3600);
        assert_eq!(c["nighttime_fit_estimate_seconds"], 6300);
        assert_eq!(c["finalized_intervals"], 5);
        assert_eq!(r["status"], "partial");
        close(&r["energy"]["fit_ac"]["kwh"], 1.5);
        close(&r["energy"]["hybrid_solar_dc"]["kwh"], 2.5);
        close(&r["energy"]["battery_charge_reported"]["kwh"], 5.);
        assert_eq!(r["opening_soc"]["percent"], 40);
        assert!(r["closing_soc"].is_null());
        assert_eq!(
            db.query_row("SELECT count(*) FROM accounting_intervals", [], |r| r
                .get::<_, i64>(0))?,
            6
        );
        Ok(())
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn zero_and_negative_denominators_and_empty_history_are_not_invented() {
    let at = ts("2026-12-05T00:00:00Z");
    let h = fixture(at);
    h.run(move |db| {
        begin(db, at)?;
        let empty = report(db, Period::Today, 0, at + 3600)?;
        assert_eq!(empty["status"], "empty");
        assert!(empty["financial"]["savings_gbp"].is_null());
        put(db, at, true, 2., 0., Some(0.2), 1800, 2.)?;
        let r = report(db, Period::Today, 0, at + 1800)?;
        close(&r["financial"]["savings_gbp"], -0.4);
        assert!(r["financial"]["percentage_reduction"].is_null());
        put(db, at + 1800, true, 0., 1., Some(-1.), 1800, 0.)?;
        let r = report(db, Period::Today, 0, at + 3600)?;
        close(&r["financial"]["estimated_no_battery_gbp"], -1.);
        close(&r["financial"]["savings_gbp"], -1.4);
        assert!(r["financial"]["percentage_reduction"].is_null());
        let previous = report(db, Period::Today, 1, at + 3600)?;
        assert_eq!(previous["status"], "empty");
        assert_eq!(previous["coverage"]["eligible_elapsed_seconds"], 0);
        Ok(())
    })
    .await
    .unwrap();
}

#[test]
fn london_days_weeks_months_years_and_leap_boundaries() {
    let start = ts("2024-01-01T00:00:00Z");
    let range = |p, o, n| bounds(p, o, ts(n), start).unwrap();
    let spring = range(Period::Today, 0, "2026-03-29T12:00:00Z");
    assert_eq!((spring.end - spring.start) / PERIOD, 46);
    let autumn = range(Period::Today, 0, "2026-10-25T12:00:00Z");
    assert_eq!((autumn.end - autumn.start) / PERIOD, 50);
    let week = range(Period::Week, 0, "2026-03-29T12:00:00Z");
    assert_eq!(week.start, ts("2026-03-23T00:00:00Z"));
    assert_eq!(week.end - week.start, 7 * 86400 - 3600);
    let leap = range(Period::Month, 0, "2024-02-29T12:00:00Z");
    assert_eq!(leap.end - leap.start, 29 * 86400);
    let year = range(Period::Year, 0, "2024-02-29T12:00:00Z");
    assert_eq!(year.end - year.start, 366 * 86400);
    assert_eq!(
        range(Period::Today, 1, "2026-12-05T12:00:00Z").start,
        ts("2026-12-04T00:00:00Z")
    );
    assert_eq!(
        range(Period::Month, 1, "2026-01-01T12:00:00Z").start,
        ts("2025-12-01T00:00:00Z")
    );
    assert_eq!(
        range(Period::Year, 1, "2026-01-01T12:00:00Z").start,
        ts("2025-01-01T00:00:00Z")
    );
}

#[tokio::test]
async fn calendar_aggregation_and_midnight_inventory_do_not_reprice_charge() {
    let at = ts("2026-12-04T23:30:00Z");
    let h = fixture(at);
    h.run(move |db| {
        begin(db, at)?;
        put(db, at, true, 2., 0., Some(0.1), 1800, 2.)?;
        put(db, at + 1800, true, 0., 1., Some(0.4), 1800, 0.)?;
        let now = at + 3600;
        let yesterday = report(db, Period::Today, 1, now)?;
        close(&yesterday["financial"]["savings_gbp"], -0.2);
        assert_eq!(yesterday["closing_soc"]["percent"], 60);
        let today = report(db, Period::Today, 0, now)?;
        close(&today["financial"]["savings_gbp"], 0.4);
        assert_eq!(today["opening_soc"]["percent"], 40);
        for period in [Period::Week, Period::Month, Period::Year, Period::All] {
            let r = report(db, period, 0, now)?;
            close(&r["financial"]["savings_gbp"], 0.2);
            assert_eq!(r["coverage"]["comparison_seconds"], 3600);
            assert!(r["coverage"]["before_collection_seconds"].as_i64().unwrap() > 0);
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn endpoint_rejects_invalid_period_and_returns_empty_state() {
    let h = fixture(0);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, super::super::router(h))
            .await
            .unwrap();
    });
    let client = reqwest::Client::new();
    for q in [
        "period=bogus",
        "period=all&offset=1",
        "offset=999999",
        "unknown=1",
    ] {
        assert_eq!(
            client
                .get(format!("{url}/report?{q}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let value: Value = client
        .get(format!("{url}/report?period=all"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(value["status"], "empty");
    task.abort();
}

#[tokio::test]
async fn file_report_uses_read_only_snapshot_and_preserves_existing_records() {
    let path = std::env::temp_dir().join(format!(
        "hems-savings-report-{}-{}.sqlite3",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let h = History::open(HistoryConfig {
        path: path.to_string_lossy().into(),
        interval: 60,
        days: 30,
    })
    .unwrap();
    let at = ts("2026-12-04T23:30:00Z");
    h.run(move |db| {
        begin(db, at)?;
        put(db, at, true, 0., 0.11025, Some(0.3169), 1800, 0.)?;
        Ok(())
    })
    .await
    .unwrap();
    let r = h
        .run_report(move |db| {
            assert!(db.execute("DELETE FROM accounting_intervals", []).is_err());
            report(db, Period::Today, 1, at + 1800)
        })
        .await
        .unwrap();
    close(&r["financial"]["savings_gbp"], 0.034938225);
    assert_eq!(r["coverage"]["comparison_seconds"], 1800);
    assert_eq!(r["coverage"]["before_collection_seconds"], 84600);
    assert_eq!(r["status"], "partial");
    h.run(|db| {
        assert_eq!(
            db.query_row("SELECT count(*) FROM accounting_intervals", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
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

#[tokio::test]
async fn full_dst_days_have_exact_actual_coverage() {
    let h = fixture(0);
    h.run(|db| {
        begin(db, ts("2026-03-28T00:00:00Z"))?;
        for day in ["2026-03-29", "2026-10-25"] {
            let date = NaiveDate::parse_from_str(day, "%Y-%m-%d")?;
            let range = crate::demand_accuracy::day_bounds(date);
            let slots = (range.end - range.start) / PERIOD;
            for at in (range.start..range.end).step_by(PERIOD as usize) {
                put(db, at, true, 0., 0.1, Some(0.2), 1800, 0.)?;
            }
            let r = report(db, Period::Today, 1, range.end)?;
            assert_eq!(r["status"], "complete");
            assert_eq!(r["coverage"]["finalized_intervals"], slots);
            close(&r["coverage"]["comparison_percent"], 100.);
            close(&r["financial"]["savings_gbp"], slots as f64 * 0.02);
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn aggregates_nonzero_estimate_coverage_without_reclassifying_older_records() {
    let at = ts("2026-12-05T00:00:00Z");
    let h = fixture(at);
    h.run(move|db|{
        begin(db,at)?;
        put(db,at,true,0.,1.,Some(0.3),1800,0.)?;
        put(db,at+PERIOD,true,0.,1.,Some(0.3),1800,0.)?;
        db.execute("UPDATE accounting_intervals SET methodology_version=4,payload=json_set(payload,'$.methodology_version',4,'$.financial.comparison.unchanged_nonzero_estimate_seconds',900,'$.financial.no_battery_import.unchanged_nonzero_estimate_seconds',900,'$.energy.fit_ac.unchanged_nonzero_estimate_seconds',900) WHERE start_at=?1",params![at+PERIOD])?;
        let old:String=db.query_row("SELECT payload FROM accounting_intervals WHERE start_at=?1",params![at],|r|r.get(0))?;
        let r=report(db,Period::Today,0,at+2*PERIOD)?;
        assert_eq!(r["methodology_versions"],json!([3,4]));
        assert_eq!(r["coverage"]["unchanged_estimate_seconds"],3600);
        assert_eq!(r["coverage"]["unchanged_nonzero_estimate_seconds"],900);
        assert_eq!(r["energy"]["fit_ac"]["unchanged_nonzero_estimate_seconds"],900);
        assert_eq!(r["estimated_no_battery_import"]["unchanged_nonzero_estimate_seconds"],900);
        assert_eq!(old,db.query_row("SELECT payload FROM accounting_intervals WHERE start_at=?1",params![at],|r|r.get::<_,String>(0))?);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn step8_nonoverlapping_calendar_reports_reconcile_costs_and_recompute_percentages() {
    let first = ts("2026-12-31T23:30:00Z");
    let h = fixture(first);
    h.run(move |db| {
        begin(db, first)?;
        put(db, first, true, 1., 3., Some(0.2), 1800, 1.)?;
        put(db, first + PERIOD, true, 2., 1., Some(0.4), 1800, 2.)?;
        let now = first + 2 * PERIOD;
        let previous = report(db, Period::Today, 1, now)?;
        let current = report(db, Period::Today, 0, now)?;
        for period in [Period::Month, Period::Year] {
            let a = report(db, period, 1, now)?;
            let b = report(db, period, 0, now)?;
            close(&a["financial"]["savings_gbp"], 0.4);
            close(&b["financial"]["savings_gbp"], -0.4);
            assert_eq!(a["coverage"]["comparison_seconds"], 1800);
            assert_eq!(b["coverage"]["comparison_seconds"], 1800);
        }
        close(
            &previous["financial"]["percentage_reduction"],
            100. * 2. / 3.,
        );
        close(&current["financial"]["percentage_reduction"], -100.);
        for period in [Period::Week, Period::All] {
            let combined = report(db, period, 0, now)?;
            close(&combined["financial"]["actual_import_gbp"], 1.);
            close(&combined["financial"]["estimated_no_battery_gbp"], 1.);
            close(&combined["financial"]["savings_gbp"], 0.);
            close(&combined["financial"]["percentage_reduction"], 0.);
            assert_eq!(combined["coverage"]["comparison_seconds"], 3600);
        }
        Ok(())
    })
    .await
    .unwrap();
}
