use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, put},
};
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, Utc, Weekday};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{history::History, weather};

type ApiError = (StatusCode, Json<Value>);
type StorageError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct DemandModel {
    baseline_rating: u8,
    baseline_kwh: f64,
    increment_kwh: f64,
}

impl Default for DemandModel {
    fn default() -> Self {
        Self {
            baseline_rating: 4,
            baseline_kwh: 8.5,
            increment_kwh: 1.0,
        }
    }
}

impl DemandModel {
    pub(crate) fn from_env() -> Result<Self, String> {
        fn setting<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
            match std::env::var(name) {
                Ok(value) => value.parse().map_err(|_| format!("Invalid {name}")),
                Err(std::env::VarError::NotPresent) => Ok(default),
                Err(error) => Err(format!("Invalid {name}: {error}")),
            }
        }

        let defaults = Self::default();
        Self {
            baseline_rating: setting("HEMS_DEMAND_BASELINE_RATING", defaults.baseline_rating)?,
            baseline_kwh: setting("HEMS_DEMAND_BASELINE_KWH", defaults.baseline_kwh)?,
            increment_kwh: setting("HEMS_DEMAND_INCREMENT_KWH", defaults.increment_kwh)?,
        }
        .validate()
    }

    fn validate(self) -> Result<Self, String> {
        if self.baseline_rating > 10
            || !self.increment_kwh.is_finite()
            || self.increment_kwh <= 0.0
            || !self.expected_kwh(Some(0)).is_some_and(|kwh| kwh >= 0.0)
            || !self.expected_kwh(Some(10)).is_some_and(f64::is_finite)
        {
            return Err("Demand model needs a baseline rating from 0 to 10, a positive increment and finite non-negative estimates".into());
        }
        Ok(self)
    }

    /// Expected daily household electricity consumption in kWh.
    pub(crate) fn expected_kwh(self, rating: Option<u8>) -> Option<f64> {
        rating.filter(|rating| *rating <= 10).map(|rating| {
            self.baseline_kwh
                + (f64::from(rating) - f64::from(self.baseline_rating)) * self.increment_kwh
        })
    }

    fn forecast(self, rating: Option<u8>) -> Option<DemandForecast> {
        self.expected_kwh(rating)
            .map(|expected_demand_kwh| DemandForecast {
                expected_demand_kwh,
                model: self,
            })
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct DemandForecast {
    pub(crate) expected_demand_kwh: f64,
    model: DemandModel,
}

pub(crate) fn stored_forecast(
    value: Option<String>,
) -> Result<Option<DemandForecast>, StorageError> {
    Ok(value.as_deref().map(serde_json::from_str).transpose()?)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DayType {
    Wfh,
    InOffice,
    NonWorkingDay,
    AwayForTheDay,
    OnHoliday,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct FreeWindow {
    start: String,
    end: String,
}

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    usage_rating: Option<u8>,
    day_type: Option<DayType>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    free_windows: Vec<FreeWindow>,
}

#[derive(Serialize)]
struct Day {
    date: NaiveDate,
    suggested_day_type: Option<DayType>,
    weather: Option<weather::DayWeather>,
    expected_demand_kwh: Option<f64>,
    #[serde(flatten)]
    plan: Plan,
}

#[derive(Serialize)]
struct SavedPlan {
    #[serde(flatten)]
    plan: Plan,
    expected_demand_kwh: Option<f64>,
}

#[derive(Serialize)]
struct Week {
    today: NaiveDate,
    days: Vec<Day>,
    weather: Option<weather::Status>,
}

#[derive(Clone)]
struct PlannerState {
    history: History,
    model: DemandModel,
    weather: Option<weather::Config>,
}

pub fn router(history: History, model: DemandModel, weather: Option<weather::Config>) -> Router {
    Router::new()
        .route("/", get(week))
        .route("/{date}", put(update))
        .with_state(PlannerState {
            history,
            model,
            weather,
        })
}

pub(crate) fn london_today(now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(&chrono_tz::Europe::London).date_naive()
}

fn suggested_day_type(date: NaiveDate) -> Option<DayType> {
    match date.weekday() {
        Weekday::Fri | Weekday::Sat | Weekday::Sun => Some(DayType::NonWorkingDay),
        _ => None,
    }
}

fn error(status: StatusCode, message: &str) -> ApiError {
    (status, Json(json!({"error": message})))
}

fn storage_error(_: StorageError) -> ApiError {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Planner storage is unavailable.",
    )
}

async fn week(
    State(PlannerState {
        history,
        model,
        weather,
    }): State<PlannerState>,
) -> Result<Json<Week>, ApiError> {
    history
        .run(move |db| {
            let now = Utc::now();
            let mut week = read_week(db, london_today(now), model)?;
            if let Some(config) = weather {
                match weather::planner_forecast(db, &config, now) {
                    Ok((status, mut forecast)) => {
                        week.weather = Some(status);
                        for day in &mut week.days {
                            day.weather = forecast.remove(&day.date);
                        }
                    }
                    Err(error) => {
                        eprintln!("Planner weather cache could not be read: {error}");
                        week.weather = Some(weather::Status::unavailable(&config));
                    }
                }
            }
            Ok(week)
        })
        .await
        .map(Json)
        .map_err(storage_error)
}

pub(crate) async fn roll_week(
    history: &History,
    model: DemandModel,
) -> Result<usize, StorageError> {
    history
        .run(move |db| roll_week_at(db, Utc::now(), model))
        .await
}

fn roll_week_at(
    db: &mut Connection,
    now: DateTime<Utc>,
    model: DemandModel,
) -> Result<usize, StorageError> {
    let today = london_today(now);
    // Tomorrow through day seven use sources from six days ago through today.
    let tx = db.transaction()?;
    let inserted = tx.execute(
                "INSERT INTO household_plans (plan_date, usage_rating, day_type, notes, free_windows, forecast_origin, forecast_at)
                SELECT date(plan_date, '+7 days'), usage_rating, day_type, '', '[]', 'inherited',
                       CASE WHEN usage_rating IS NOT NULL THEN ?3 END
                FROM household_plans
                WHERE plan_date BETWEEN ?1 AND ?2
                    AND (usage_rating IS NOT NULL OR day_type IS NOT NULL)
                ON CONFLICT(plan_date) DO NOTHING",
                params![(today - Days::new(6)).to_string(), today.to_string(), now.timestamp()],
            )?;
    // Capture new and pre-upgrade rated plans in the editable window only.
    let pending = {
        let mut query = tx.prepare(
            "SELECT plan_date, usage_rating FROM household_plans
                     WHERE plan_date BETWEEN ?1 AND ?2
                       AND usage_rating IS NOT NULL AND demand_forecast IS NULL",
        )?;
        query
            .query_map(
                [
                    (today + Days::new(1)).to_string(),
                    (today + Days::new(7)).to_string(),
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, u8>(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?
    };
    if !pending.is_empty() {
        let mut update = tx.prepare(
                    "UPDATE household_plans SET demand_forecast=?2, forecast_at=COALESCE(forecast_at, ?3) WHERE plan_date=?1",
                )?;
        for (date, rating) in pending {
            if let Some(forecast) = model.forecast(Some(rating)) {
                update.execute(params![
                    date,
                    serde_json::to_string(&forecast)?,
                    now.timestamp()
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(inserted)
}

fn read_week(db: &Connection, today: NaiveDate, model: DemandModel) -> Result<Week, StorageError> {
    let mut query = db.prepare(
        "SELECT usage_rating, day_type, notes, free_windows, demand_forecast FROM household_plans WHERE plan_date=?1",
    )?;
    let mut days = Vec::with_capacity(7);
    for offset in 1..=7 {
        let date = today + Days::new(offset);
        let row = query
            .query_row([date.to_string()], |row| {
                Ok((
                    row.get::<_, Option<u8>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .optional()?;
        let (plan, forecast) = match row {
            Some((usage_rating, day_type, notes, free_windows, forecast)) => (
                Plan {
                    usage_rating,
                    day_type: day_type
                        .map(Value::String)
                        .map(serde_json::from_value)
                        .transpose()?,
                    notes,
                    free_windows: serde_json::from_str(&free_windows)?,
                },
                stored_forecast(forecast)?,
            ),
            None => (Plan::default(), None),
        };
        let expected_demand_kwh = forecast
            .map(|forecast| forecast.expected_demand_kwh)
            .or_else(|| model.expected_kwh(plan.usage_rating));
        days.push(Day {
            date,
            suggested_day_type: suggested_day_type(date),
            weather: None,
            expected_demand_kwh,
            plan,
        });
    }
    Ok(Week {
        today,
        days,
        weather: None,
    })
}

fn save_plan_at(
    db: &Connection,
    date: NaiveDate,
    plan: &Plan,
    model: DemandModel,
    now: DateTime<Utc>,
) -> Result<Option<f64>, StorageError> {
    let day_type = serde_json::to_value(plan.day_type)?;
    let forecast = model
        .forecast(plan.usage_rating)
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let stored = db.query_row(
        "INSERT INTO household_plans (plan_date, usage_rating, day_type, notes, free_windows, demand_forecast, forecast_at, forecast_origin)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, CASE WHEN ?6 IS NOT NULL THEN ?7 END, 'manual')
        ON CONFLICT(plan_date) DO UPDATE SET usage_rating=excluded.usage_rating,
        day_type=excluded.day_type, notes=excluded.notes, free_windows=excluded.free_windows,
        demand_forecast=CASE WHEN household_plans.usage_rating IS excluded.usage_rating
            THEN COALESCE(household_plans.demand_forecast, excluded.demand_forecast)
            ELSE excluded.demand_forecast END,
        forecast_at=CASE
            WHEN excluded.demand_forecast IS NULL THEN NULL
            WHEN household_plans.demand_forecast IS NULL
                 OR household_plans.usage_rating IS NOT excluded.usage_rating
                 OR household_plans.day_type IS NOT excluded.day_type THEN excluded.forecast_at
            ELSE household_plans.forecast_at END,
        forecast_origin=CASE
            WHEN household_plans.usage_rating IS NOT excluded.usage_rating
                 OR household_plans.day_type IS NOT excluded.day_type THEN 'manual'
            ELSE household_plans.forecast_origin END
        RETURNING demand_forecast",
        params![
            date.to_string(),
            plan.usage_rating,
            day_type.as_str(),
            plan.notes,
            serde_json::to_string(&plan.free_windows)?,
            forecast,
            now.timestamp(),
        ],
        |row| row.get::<_, Option<String>>(0),
    )?;
    Ok(stored_forecast(stored)?.map(|forecast| forecast.expected_demand_kwh))
}

fn clock_time(value: &str) -> Option<NaiveTime> {
    let time = NaiveTime::parse_from_str(value, "%H:%M").ok()?;
    (time.format("%H:%M").to_string() == value).then_some(time)
}

fn validate_plan(plan: &mut Plan) -> Result<(), &'static str> {
    if plan.usage_rating.is_some_and(|rating| rating > 10) {
        return Err("Usage rating must be a whole number from 0 to 10.");
    }
    if plan.notes.chars().count() > 1000 {
        return Err("Notes must be 1,000 characters or fewer.");
    }
    if plan.free_windows.len() > 24 {
        return Err("Add up to 24 free electricity windows per day.");
    }
    for window in &plan.free_windows {
        match (clock_time(&window.start), clock_time(&window.end)) {
            (Some(start), Some(end)) if start < end => {}
            _ => return Err("Each window needs a start and a later end on the same day (HH:MM)."),
        }
    }
    plan.free_windows
        .sort_unstable_by(|a, b| a.start.cmp(&b.start));
    if plan
        .free_windows
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start)
    {
        return Err("Free electricity windows cannot overlap.");
    }
    Ok(())
}

fn save_future_plan(
    db: &Connection,
    date: NaiveDate,
    plan: Plan,
    model: DemandModel,
    now: DateTime<Utc>,
) -> Result<Option<SavedPlan>, StorageError> {
    let today = london_today(now);
    if !(today + Days::new(1)..=today + Days::new(7)).contains(&date) {
        return Ok(None);
    }
    let expected_demand_kwh = save_plan_at(db, date, &plan, model, now)?;
    Ok(Some(SavedPlan {
        plan,
        expected_demand_kwh,
    }))
}

async fn update(
    State(PlannerState { history, model, .. }): State<PlannerState>,
    Path(date): Path<String>,
    payload: Result<Json<Plan>, JsonRejection>,
) -> Result<Json<SavedPlan>, ApiError> {
    let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .ok()
        .filter(|parsed| parsed.to_string() == date)
        .ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "Use a calendar date in YYYY-MM-DD format.",
            )
        })?;
    let Json(mut plan) = payload.map_err(|rejection| {
        error(
            rejection.status(),
            "Invalid plan. Check the usage rating, day type, notes and windows.",
        )
    })?;
    validate_plan(&mut plan).map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
    let saved = history
        .run(move |db| save_future_plan(db, date, plan, model, Utc::now()))
        .await
        .map_err(storage_error)?;
    saved.map(Json).ok_or_else(|| {
        error(
            StatusCode::BAD_REQUEST,
            "Only the next seven London calendar dates can be edited.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::HistoryConfig;

    fn midday(date: NaiveDate) -> DateTime<Utc> {
        date.and_hms_opt(12, 0, 0).unwrap().and_utc()
    }

    async fn roll_week(
        history: &History,
        today: NaiveDate,
        model: DemandModel,
    ) -> Result<usize, StorageError> {
        history
            .run(move |db| roll_week_at(db, midday(today), model))
            .await
    }

    fn save_plan(
        db: &Connection,
        date: NaiveDate,
        plan: &Plan,
        model: DemandModel,
    ) -> Result<Option<f64>, StorageError> {
        save_plan_at(db, date, plan, model, midday(date - Days::new(1)))
    }

    fn date(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    fn config(path: String) -> HistoryConfig {
        HistoryConfig {
            path,
            interval: 60,
            days: 30,
        }
    }

    #[tokio::test]
    async fn week_rolls_at_london_midnight_across_dst_and_year_boundaries() {
        let history = History::open(config(":memory:".into())).unwrap();
        history
            .run(|db| {
                for (instant, expected_start, expected_end) in [
                    ("2026-10-24T22:59:59Z", "2026-10-25", "2026-10-31"),
                    ("2026-10-24T23:00:00Z", "2026-10-26", "2026-11-01"),
                    ("2026-10-25T23:59:59Z", "2026-10-26", "2026-11-01"),
                    ("2026-10-26T00:00:00Z", "2026-10-27", "2026-11-02"),
                    ("2026-12-31T12:00:00Z", "2027-01-01", "2027-01-07"),
                ] {
                    let week = read_week(
                        db,
                        london_today(instant.parse().unwrap()),
                        DemandModel::default(),
                    )?;
                    let expected: Vec<_> = (0..7)
                        .map(|n| date(expected_start) + Days::new(n))
                        .collect();
                    assert_eq!(
                        week.days.iter().map(|d| d.date).collect::<Vec<_>>(),
                        expected
                    );
                    assert_eq!(week.days.last().unwrap().date, date(expected_end));
                    for day in week.days {
                        assert_eq!(day.plan.usage_rating, None);
                        assert_eq!(day.plan.day_type, None);
                        assert_eq!(
                            day.suggested_day_type,
                            (day.date.weekday().number_from_monday() >= 5)
                                .then_some(DayType::NonWorkingDay),
                        );
                    }
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn upserts_survive_restart_and_expired_dates_remain_in_storage() {
        let path = std::env::temp_dir().join(format!(
            "hems-planner-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let cfg = config(path.to_string_lossy().into());
        let today = date("2026-11-28");
        let planned_date = date("2026-11-29");
        let history = History::open(cfg.clone()).unwrap();
        history
            .run(move |db| {
                save_plan(
                    db,
                    planned_date,
                    &Plan {
                        usage_rating: Some(8),
                        ..Plan::default()
                    },
                    DemandModel::default(),
                )?;
                save_plan(
                    db,
                    planned_date,
                    &Plan {
                        usage_rating: Some(0),
                        day_type: Some(DayType::AwayForTheDay),
                        notes: "Back after dinner".into(),
                        free_windows: vec![FreeWindow {
                            start: "09:00".into(),
                            end: "11:00".into(),
                        }],
                    },
                    DemandModel::default(),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(history);

        let history = History::open(cfg).unwrap();
        history
            .run(move |db| {
                let week = read_week(db, today, DemandModel::default())?;
                let plan = &week.days[0].plan;
                assert_eq!(plan.usage_rating, Some(0));
                assert_eq!(plan.day_type, Some(DayType::AwayForTheDay));
                assert_eq!(plan.notes, "Back after dinner");
                assert_eq!(plan.free_windows[0].end, "11:00");
                assert_eq!(week.days[1].plan.usage_rating, None);
                assert!(
                    read_week(db, planned_date, DemandModel::default())?
                        .days
                        .iter()
                        .all(|day| day.date > planned_date)
                );
                let count: i64 =
                    db.query_row("SELECT count(*) FROM household_plans", [], |row| row.get(0))?;
                assert_eq!(count, 1);
                Ok(())
            })
            .await
            .unwrap();
        drop(history);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn rollover_catches_up_after_restart_and_preserves_explicit_plans() {
        let path = std::env::temp_dir().join(format!(
            "hems-rollover-{}-{}.sqlite3",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let cfg = config(path.to_string_lossy().into());
        let history = History::open(cfg.clone()).unwrap();
        history
            .run(|db| {
                db.execute_batch(
                    r#"INSERT INTO household_plans (plan_date, usage_rating, day_type, notes, free_windows) VALUES
                       ('2026-10-19', 0, 'in_office', 'source note', '[{"start":"09:00","end":"10:00"}]'),
                       ('2026-10-20', 6, NULL, '', '[]'),
                       ('2026-10-21', NULL, 'wfh', '', '[]'),
                       ('2026-10-22', 4, 'wfh', '', '[]'),
                       ('2026-10-23', NULL, NULL, 'notes only', '[]'),
                       ('2026-10-25', 9, 'on_holiday', '', '[]'),
                       ('2026-10-29', NULL, NULL, 'explicitly cleared', '[]');"#,
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(history);

        let history = History::open(cfg).unwrap();
        // First London midnight before the autumn clock change, after several missed runs.
        let today = london_today("2026-10-24T23:00:00Z".parse().unwrap());
        assert_eq!(today, date("2026-10-25"));
        assert_eq!(
            roll_week(&history, today, DemandModel::default())
                .await
                .unwrap(),
            4
        );
        assert_eq!(
            roll_week(&history, today, DemandModel::default())
                .await
                .unwrap(),
            0
        );
        history
            .run(move |db| {
                let week = read_week(db, today, DemandModel::default())?;
                let plans: Vec<_> = week.days.iter().map(|day| &day.plan).collect();
                assert_eq!(
                    (plans[0].usage_rating, plans[0].day_type),
                    (Some(0), Some(DayType::InOffice))
                );
                assert!(plans[0].notes.is_empty());
                assert!(plans[0].free_windows.is_empty());
                assert_eq!((plans[1].usage_rating, plans[1].day_type), (Some(6), None));
                assert_eq!(
                    (plans[2].usage_rating, plans[2].day_type),
                    (None, Some(DayType::Wfh))
                );
                assert_eq!(plans[3].notes, "explicitly cleared");
                assert_eq!(plans[3].usage_rating, None);
                assert_eq!(plans[3].day_type, None);
                assert_eq!(*plans[4], Plan::default());
                assert_eq!(*plans[5], Plan::default());
                assert_eq!(
                    (plans[6].usage_rating, plans[6].day_type),
                    (Some(9), Some(DayType::OnHoliday))
                );
                let source = read_week(db, date("2026-10-18"), DemandModel::default())?;
                assert_eq!(source.days[0].plan.notes, "source note");
                assert_eq!(source.days[0].plan.free_windows.len(), 1);
                save_plan(
                    db,
                    week.days[0].date,
                    &Plan {
                        usage_rating: Some(5),
                        day_type: Some(DayType::Wfh),
                        ..Plan::default()
                    },
                    DemandModel::default(),
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let tomorrow = london_today("2026-10-26T00:00:00Z".parse().unwrap());
        assert_eq!(
            roll_week(&history, tomorrow, DemandModel::default())
                .await
                .unwrap(),
            1
        );
        history
            .run(move |db| {
                let week = read_week(db, tomorrow, DemandModel::default())?;
                let last = week.days.last().unwrap();
                assert_eq!(last.date, date("2026-11-02"));
                assert_eq!(
                    (last.plan.usage_rating, last.plan.day_type),
                    (Some(5), Some(DayType::Wfh))
                );
                Ok(())
            })
            .await
            .unwrap();
        drop(history);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn estimates_the_full_rating_scale_and_validates_calibration() {
        let model = DemandModel::default();
        let expected = [4.5, 5.5, 6.5, 7.5, 8.5, 9.5, 10.5, 11.5, 12.5, 13.5, 14.5];
        for (rating, kwh) in (0..=10).zip(expected) {
            assert_eq!(model.expected_kwh(Some(rating)), Some(kwh));
        }
        assert_eq!(model.expected_kwh(None), None);
        assert_eq!(model.expected_kwh(Some(11)), None);

        let calibrated = DemandModel {
            baseline_rating: 5,
            baseline_kwh: 12.0,
            increment_kwh: 2.0,
        }
        .validate()
        .unwrap();
        assert_eq!(calibrated.expected_kwh(Some(0)), Some(2.0));
        assert_eq!(calibrated.expected_kwh(Some(7)), Some(16.0));
        for invalid in [
            DemandModel {
                baseline_rating: 11,
                ..calibrated
            },
            DemandModel {
                baseline_kwh: 1.0,
                ..calibrated
            },
            DemandModel {
                baseline_kwh: f64::NAN,
                ..calibrated
            },
            DemandModel {
                increment_kwh: f64::INFINITY,
                ..calibrated
            },
            DemandModel {
                increment_kwh: 0.0,
                ..calibrated
            },
        ] {
            assert!(invalid.validate().is_err());
        }
    }

    #[tokio::test]
    async fn calibration_preserves_stored_forecasts_and_applies_to_new_inheritance() {
        let history = History::open(config(":memory:".into())).unwrap();
        let original = DemandModel::default();
        let calibrated = DemandModel {
            baseline_kwh: 10.0,
            increment_kwh: 1.5,
            ..original
        };
        let today = date("2026-12-01");
        let past = date("2026-11-24");
        let tomorrow = date("2026-12-02");
        history.run(move |db| {
            save_plan(db, past, &Plan { usage_rating: Some(7), ..Plan::default() }, original)?;
            db.execute(
                "INSERT INTO household_plans (plan_date, usage_rating, day_type, notes, free_windows)
                 VALUES (?1, 7, 'wfh', 'pre-upgrade plan', '[]')",
                [tomorrow.to_string()],
            )?;
            Ok(())
        }).await.unwrap();
        roll_week(&history, today, original).await.unwrap();
        roll_week(&history, tomorrow, calibrated).await.unwrap();
        history
            .run(move |db| {
                let week = read_week(db, today, calibrated)?;
                assert_eq!(week.days[0].expected_demand_kwh, Some(11.5));
                assert_eq!(week.days[0].plan.notes, "pre-upgrade plan");
                assert_eq!(week.days[0].plan.day_type, Some(DayType::Wfh));
                assert_eq!(
                    save_plan(
                        db,
                        tomorrow,
                        &Plan {
                            usage_rating: Some(7),
                            notes: "Edited note".into(),
                            ..Plan::default()
                        },
                        calibrated
                    )?,
                    Some(11.5)
                );
                let next_week = read_week(db, tomorrow, calibrated)?;
                assert_eq!(next_week.days[6].expected_demand_kwh, Some(14.5));

                for (date, model) in [
                    (past, original),
                    (tomorrow, original),
                    (next_week.days[6].date, calibrated),
                ] {
                    let value = db.query_row(
                        "SELECT demand_forecast FROM household_plans WHERE plan_date=?1",
                        [date.to_string()],
                        |row| row.get(0),
                    )?;
                    assert_eq!(stored_forecast(value)?, model.forecast(Some(7)));
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn planner_api_returns_inherited_edited_zero_and_unset_estimates() {
        let history = History::open(config(":memory:".into())).unwrap();
        let model = DemandModel::default();
        let today = london_today(Utc::now());
        let target = today + Days::new(7);
        history
            .run(move |db| {
                save_plan(
                    db,
                    today,
                    &Plan {
                        usage_rating: Some(7),
                        ..Plan::default()
                    },
                    model,
                )?;
                Ok(())
            })
            .await
            .unwrap();
        roll_week(&history, today, model).await.unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/planner", listener.local_addr().unwrap());
        let app = Router::new().nest("/api/planner", router(history, model, None));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let initial: Value = client
            .get(&base)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(initial["days"][6]["expected_demand_kwh"], 11.5);
        assert_eq!(initial["days"][0]["expected_demand_kwh"], Value::Null);
        let target_url = format!("{base}/{target}");
        for (rating, expected) in [
            (json!(10), json!(14.5)),
            (json!(0), json!(4.5)),
            (Value::Null, Value::Null),
        ] {
            let saved: Value = client
                .put(&target_url)
                .json(&json!({"usage_rating": rating, "day_type": "wfh", "notes": "Saved"}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(saved["usage_rating"], rating);
            assert_eq!(saved["day_type"], "wfh");
            assert_eq!(saved["notes"], "Saved");
            assert_eq!(saved["free_windows"], json!([]));
            assert_eq!(saved["expected_demand_kwh"], expected);

            let week: Value = client
                .get(&base)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            let day = week["days"]
                .as_array()
                .unwrap()
                .iter()
                .find(|day| day["date"] == target.to_string())
                .unwrap();
            assert_eq!(day["expected_demand_kwh"], expected);
        }
        for invalid in [json!(11), json!(-1), json!(4.5), json!("4")] {
            let response = client
                .put(&target_url)
                .json(&json!({"usage_rating": invalid}))
                .send()
                .await
                .unwrap();
            assert!(response.status().is_client_error());
        }
        server.abort();
    }

    #[tokio::test]
    async fn forecast_freezes_at_london_midnight_after_manual_revision_of_inheritance() {
        let history = History::open(config(":memory:".into())).unwrap();
        history
            .run(|db| {
                let original = DemandModel::default();
                let calibrated = DemandModel {
                    baseline_kwh: 10.,
                    ..original
                };
                let source = date("2026-10-17");
                let target = date("2026-10-24");
                save_plan(
                    db,
                    source,
                    &Plan {
                        usage_rating: Some(7),
                        ..Plan::default()
                    },
                    original,
                )?;
                let inherited_at = midday(source);
                roll_week_at(db, inherited_at, original)?;
                let read = |db: &Connection| {
                    db.query_row(
                "SELECT demand_forecast, forecast_at, forecast_origin, day_type FROM household_plans
                 WHERE plan_date='2026-10-24'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?,
                          row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?)),
            )
                };
                let inherited = read(db)?;
                assert_eq!(inherited.1, inherited_at.timestamp());
                assert_eq!(inherited.2, "inherited");

                let cutoff: DateTime<Utc> = "2026-10-23T23:00:00Z".parse()?;
                let edited_at = cutoff - chrono::Duration::seconds(1);
                let edited = save_future_plan(
                    db,
                    target,
                    Plan {
                        usage_rating: Some(4),
                        day_type: Some(DayType::Wfh),
                        ..Plan::default()
                    },
                    original,
                    edited_at,
                )?
                .unwrap();
                assert_eq!(edited.expected_demand_kwh, Some(8.5));
                let final_forecast = read(db)?;
                assert_eq!(final_forecast.1, edited_at.timestamp());
                assert_eq!(final_forecast.2, "manual");
                assert_eq!(final_forecast.3.as_deref(), Some("wfh"));

                assert!(
                    save_future_plan(db, target, Plan::default(), calibrated, cutoff)?.is_none()
                );
                roll_week_at(db, cutoff, calibrated)?;
                assert_eq!(read(db)?, final_forecast);
                assert_eq!(
                    stored_forecast(Some(final_forecast.0))?,
                    original.forecast(Some(4))
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn validates_ratings_notes_and_windows() {
        for rating in [json!(-1), json!(1.5), json!("0")] {
            assert!(serde_json::from_value::<Plan>(json!({"usage_rating": rating})).is_err());
        }
        assert!(serde_json::from_value::<Plan>(json!({"day_type": "weekend"})).is_err());
        let mut plan = Plan {
            usage_rating: Some(11),
            ..Plan::default()
        };
        assert!(validate_plan(&mut plan).is_err());
        plan.usage_rating = Some(0);
        plan.notes = "x".repeat(1001);
        assert!(validate_plan(&mut plan).is_err());
        plan.notes.clear();
        for (start, end) in [
            ("9:00", "11:00"),
            ("09:00", "09:00"),
            ("22:00", "01:00"),
            ("09:00", "25:00"),
        ] {
            plan.free_windows = vec![FreeWindow {
                start: start.into(),
                end: end.into(),
            }];
            assert!(validate_plan(&mut plan).is_err());
        }
        plan.free_windows = vec![
            FreeWindow {
                start: "10:59".into(),
                end: "12:00".into(),
            },
            FreeWindow {
                start: "09:00".into(),
                end: "11:00".into(),
            },
        ];
        assert!(validate_plan(&mut plan).is_err());
        plan.free_windows[1].start = "11:00".into();
        assert!(validate_plan(&mut plan).is_ok());
        assert_eq!(plan.free_windows[0].start, "09:00");
    }
}
