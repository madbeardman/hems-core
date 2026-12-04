use super::*;
use crate::history::HistoryConfig;
use axum::{Json, Router, http::StatusCode, routing::get};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn config() -> Config {
    Config {
        location: "Test location".into(),
        latitude: 51.5,
        longitude: 0.,
        refresh_seconds: 10800,
        timeout_seconds: 10,
    }
}

fn history_config(path: String) -> HistoryConfig {
    HistoryConfig {
        path,
        interval: 60,
        days: 30,
    }
}

fn date(value: &str) -> NaiveDate {
    value.parse().unwrap()
}

fn fixture(today: NaiveDate, offset: i64, temperature: f64) -> Value {
    let fixed_midnight =
        |day: NaiveDate| day.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - offset;
    let start = fixed_midnight(today - Days::new(1));
    let daily: Vec<_> = (0..11).map(|n| start + n * 86400).collect();
    let hourly: Vec<_> = (0..264).map(|n| start + n * 3600).collect();
    json!({
        "timezone":"Europe/London", "utc_offset_seconds":offset,
        "daily_units":{
            "time":"unixtime", "weather_code":"wmo code", "temperature_2m_min":"°C",
            "temperature_2m_max":"°C", "sunrise":"unixtime", "sunset":"unixtime",
            "precipitation_probability_max":"%", "precipitation_sum":"mm",
            "sunshine_duration":"s", "shortwave_radiation_sum":"MJ/m²"
        },
        "daily":{
            "time":daily,"weather_code":vec![63;11],"temperature_2m_min":vec![temperature-3.;11],
            "temperature_2m_max":vec![temperature;11],
            "sunrise":daily.iter().map(|t|t+8*3600).collect::<Vec<_>>(),
            "sunset":daily.iter().map(|t|t+17*3600).collect::<Vec<_>>(),
            "precipitation_probability_max":vec![65;11],"precipitation_sum":vec![6.;11],
            "sunshine_duration":vec![3600;11],"shortwave_radiation_sum":vec![7.2;11]
        },
        "hourly_units":{
            "time":"unixtime","temperature_2m":"°C","cloud_cover":"%","relative_humidity_2m":"%",
            "precipitation":"mm","weather_code":"wmo code","shortwave_radiation":"W/m²",
            "wind_speed_10m":"km/h","sunshine_duration":"s","precipitation_probability":"%"
        },
        "hourly":{
            "time":hourly,"temperature_2m":vec![temperature;264],"cloud_cover":vec![80;264],
            "relative_humidity_2m":vec![90;264],"precipitation":vec![1.;264],
            "weather_code":vec![63;264],"shortwave_radiation":vec![100.;264],
            "wind_speed_10m":vec![12;264],"sunshine_duration":vec![60;264],
            "precipitation_probability":vec![65;264]
        }
    })
}

fn offset(date: NaiveDate) -> i64 {
    date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() - provider::midnight(date)
}

#[test]
fn validates_configuration_and_weather_code_mapping() {
    assert!(config().validate().is_ok());
    assert!(
        Config {
            latitude: f64::NAN,
            ..config()
        }
        .validate()
        .is_err()
    );
    assert!(
        Config {
            longitude: 181.,
            ..config()
        }
        .validate()
        .is_err()
    );
    assert!(
        Config {
            timeout_seconds: 0,
            ..config()
        }
        .validate()
        .is_err()
    );
    assert!(
        Config {
            refresh_seconds: 60,
            ..config()
        }
        .validate()
        .is_err()
    );
    assert!(
        Config {
            location: String::new(),
            ..config()
        }
        .validate()
        .is_err()
    );
    assert_eq!(condition(0), ("Clear sky", "sun"));
    assert_eq!(condition(65), ("Rain", "rain"));
    assert_eq!(condition(86), ("Snow showers", "snow"));
    assert_eq!(condition(97), ("Thunderstorm", "storm"));
    assert_eq!(condition(200), ("Unknown conditions", "cloud"));
}

#[test]
fn decodes_units_and_keeps_missing_values_null() {
    let today = date("2026-12-01");
    let mut data = fixture(today, 0, 9.);
    data["daily"]["temperature_2m_min"][1] = Value::Null;
    data["daily"]["precipitation_sum"][1] = json!("unavailable");
    data["hourly"]["shortwave_radiation"][24] = Value::Null;
    let rows = provider::decode(&data, today, today + Days::new(8)).unwrap();
    assert_eq!(rows.len(), 9);
    let first = &rows[0];
    assert_eq!(first.daily.min_c, None);
    assert_eq!(first.daily.max_c, Some(9.));
    assert_eq!(first.daily.precipitation_mm, None);
    assert_eq!(first.daily.shortwave_mj_m2, Some(7.2));
    assert_eq!(
        first.daily.sunrise.unwrap().timestamp(),
        provider::midnight(today) + 8 * 3600
    );
    let hours = serde_json::to_value(&first.hourly).unwrap();
    assert_eq!(hours[0]["sw_wm2"], Value::Null);
    assert_eq!(hours[1]["sw_wm2"], 100.);
    assert_eq!(hours[1]["wind_kmh"], 12.);
    assert_eq!(hours[1]["rh_pct"], 90.);
    data["hourly_units"]["shortwave_radiation"] = json!("kWh");
    assert!(provider::decode(&data, today, today).is_err());
    data["hourly_units"]["shortwave_radiation"] = json!("W/m²");
    data["daily"]["sunrise"] = json!([]);
    assert!(provider::decode(&data, today, today).is_err());
    assert!(
        provider::decode(
            &fixture(today, 0, 9.),
            today + Days::new(15),
            today + Days::new(15)
        )
        .is_err()
    );
}

#[test]
fn daylight_saving_days_are_cut_using_real_london_midnights() {
    for (value, hours, fixed_offset) in [("2026-03-29", 23, 0), ("2026-10-25", 25, 3600)] {
        let today = date(value);
        let rows = provider::decode(
            &fixture(today, fixed_offset, 9.),
            today,
            today + Days::new(7),
        )
        .unwrap();
        assert_eq!(rows[0].hourly.len(), hours);
        assert_eq!(rows[1].hourly.len(), 24);
        assert_eq!(rows[0].daily.precipitation_mm, Some(hours as f64));
        assert!((rows[0].daily.shortwave_mj_m2.unwrap() - hours as f64 * 0.36).abs() < 1e-9);
        let hourly = serde_json::to_value(&rows[0].hourly).unwrap();
        let local_hours: Vec<_> = hourly
            .as_array()
            .unwrap()
            .iter()
            .map(|h| {
                DateTime::from_timestamp(h["ts"].as_i64().unwrap(), 0)
                    .unwrap()
                    .with_timezone(&chrono_tz::Europe::London)
                    .format("%H %z")
                    .to_string()
            })
            .collect();
        assert_eq!(
            local_hours.iter().filter(|h| h.starts_with("01 ")).count(),
            if hours == 23 { 0 } else { 2 }
        );
        assert_eq!(rows[7].daily.date, today + Days::new(7));
    }
}

#[tokio::test]
async fn planner_cache_preserves_revisions_and_distinguishes_failure_expiry_and_archive() {
    let path = std::env::temp_dir().join(format!(
        "hems-weather-{}-{}.sqlite3",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap()
    ));
    let storage = history_config(path.to_string_lossy().into());
    let first = History::open(storage.clone()).unwrap();
    let today = date("2026-12-01");
    let now = DateTime::from_timestamp(provider::midnight(today) + 3600, 0).unwrap();
    first
        .run(move |db| {
            let config = config();
            let site = config.site();
            let end = today + Days::new(8);
            for (hours, value) in [(0, 9.), (3, 9.), (6, 10.)] {
                let fetched = now + chrono::Duration::hours(hours);
                let meta = outcome(
                    Attempt::default(),
                    Kind::Forecast,
                    fetched,
                    fetched,
                    end,
                    10800,
                    None,
                );
                persist(
                    db,
                    &site,
                    Kind::Forecast,
                    fetched,
                    meta,
                    Some(provider::decode(&fixture(today, 0, value), today, end)?),
                )?;
            }
            let last = now + chrono::Duration::hours(6);
            let (status, days) = planner_forecast(db, &config, last)?;
            assert_eq!(status.freshness, "fresh");
            assert_eq!(days.len(), 7);
            for n in 1..=7 {
                let day = today + Days::new(n);
                assert_eq!(days[&day].daily.date, day);
                assert_eq!(days[&day].daily.max_c, Some(10.));
            }
            let count: i64 = db.query_row(
                "SELECT count(*) FROM weather_snapshots WHERE kind='forecast' AND target_day=?1",
                [(today + Days::new(1)).to_string()],
                |r| r.get(0),
            )?;
            assert_eq!(count, 2);
            let original: String = db.query_row(
                "SELECT daily FROM weather_snapshots WHERE retrieved_at=?1 LIMIT 1",
                [now.timestamp()],
                |r| r.get(0),
            )?;
            assert_eq!(serde_json::from_str::<Daily>(&original)?.max_c, Some(9.));

            let archive_date = today - Days::new(ERA5_DELAY_DAYS);
            persist(
                db,
                &site,
                Kind::Reanalysis,
                last,
                outcome(
                    Attempt::default(),
                    Kind::Reanalysis,
                    last,
                    last,
                    archive_date,
                    10800,
                    None,
                ),
                Some(provider::decode(
                    &fixture(archive_date, 0, 3.),
                    archive_date,
                    archive_date,
                )?),
            )?;
            let failed = now + chrono::Duration::hours(9);
            let previous = attempt(db, &site, Kind::Forecast)?;
            let failed_request = outcome(
                previous,
                Kind::Forecast,
                failed,
                failed,
                end,
                10800,
                Some("Provider unavailable"),
            );
            assert_eq!(failed_request.next_at, failed.timestamp() + 300);
            persist(db, &site, Kind::Forecast, failed, failed_request, None)?;
            Ok(())
        })
        .await
        .unwrap();
    drop(first);

    let reopened = History::open(storage).unwrap();
    reopened
        .run(move |db| {
            let config = config();
            let failed = now + chrono::Duration::hours(9);
            let (status, days) = planner_forecast(db, &config, failed)?;
            assert_eq!(status.freshness, "stale");
            assert_eq!(status.provider_status, "error");
            assert_eq!(status.last_attempt_at, Some(failed));
            assert_eq!(
                status.last_success_at,
                Some(now + chrono::Duration::hours(6))
            );
            assert!(status.archive_last_success_at.is_some());
            assert_eq!(days.len(), 7);
            let (expired, days) = planner_forecast(db, &config, now + chrono::Duration::hours(30))?;
            assert_eq!(expired.freshness, "expired");
            assert!(days.is_empty());
            let (other, _) = planner_forecast(
                db,
                &Config {
                    longitude: 1.,
                    ..config
                },
                failed,
            )?;
            assert_eq!(other.freshness, "unavailable");
            Ok(())
        })
        .await
        .unwrap();
    drop(reopened);
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn fetches_mock_provider_and_honors_timeouts_and_schedule_without_overlaps() {
    let today = london_today(Utc::now());
    let requests = Arc::new(AtomicUsize::new(0));
    let served = requests.clone();
    let payload = Arc::new(fixture(today, offset(today), 9.));
    let history = History::open(history_config(":memory:".into())).unwrap();
    let planner_history = history.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let app = Router::new()
            .nest(
                "/api/planner",
                crate::planner::router(
                    planner_history,
                    crate::planner::DemandModel::default(),
                    Some(config()),
                ),
            )
            .route(
                "/ok",
                get(move || {
                    let payload = payload.clone();
                    let served = served.clone();
                    async move {
                        served.fetch_add(1, Ordering::Relaxed);
                        Json((*payload).clone())
                    }
                }),
            )
            .route(
                "/timeout",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    StatusCode::OK
                }),
            )
            .route(
                "/failure",
                get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let client = Client::builder()
        .timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    let end = today + Days::new(8);
    assert_eq!(
        provider::fetch(
            &client,
            format!("{base}/timeout").parse().unwrap(),
            today,
            end
        )
        .await
        .unwrap_err(),
        "Provider request timed out"
    );
    assert_eq!(
        provider::fetch(
            &client,
            format!("{base}/failure").parse().unwrap(),
            today,
            end
        )
        .await
        .unwrap_err(),
        "Provider unavailable"
    );

    history
        .run(|db| {
            let now = Utc::now();
            let last = london_today(now) - Days::new(ERA5_DELAY_DAYS);
            persist(
                db,
                &config().site(),
                Kind::Reanalysis,
                now,
                outcome(
                    Attempt::default(),
                    Kind::Reanalysis,
                    now,
                    now,
                    last,
                    10800,
                    None,
                ),
                None,
            )
        })
        .await
        .unwrap();

    for _ in 0..2 {
        let mut collector = Collector::new(config()).unwrap();
        collector.endpoint_override = Some(format!("{base}/ok").parse().unwrap());
        for _ in 0..3 {
            collector.tick(&history).await.unwrap();
        }
    }
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    let planner: Value = Client::new()
        .get(format!("{base}/api/planner"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(planner["weather"]["location"], "Test location");
    assert_eq!(planner["weather"]["freshness"], "fresh");
    let days = planner["days"].as_array().unwrap();
    assert_eq!(days.len(), 7);
    for day in days {
        assert_eq!(day["weather"]["date"], day["date"]);
        assert_eq!(day["weather"]["condition"], "Rain");
        assert!(day["weather"].get("hourly").is_none());
        assert!(day.get("expected_demand_kwh").is_some());
    }
    history
        .run(|db| {
            let (status, days) = planner_forecast(db, &config(), Utc::now())?;
            assert_eq!(status.provider_status, "ok");
            assert_eq!(days.len(), 7);
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
}
