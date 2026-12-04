use super::{Config, Daily, Kind};
use chrono::{DateTime, Days, NaiveDate, Utc};
use chrono_tz::Europe::London;
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

const HOURLY: &str = "temperature_2m,cloud_cover,relative_humidity_2m,precipitation,weather_code,shortwave_radiation,wind_speed_10m,sunshine_duration";
const DAILY: &str = "weather_code,temperature_2m_min,temperature_2m_max,sunrise,sunset,precipitation_sum,sunshine_duration,shortwave_radiation_sum";
const MAX_RESPONSE_BYTES: usize = 512 * 1024;

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct Hour {
    // UTC interval-ending timestamp for precipitation, sunshine and radiation.
    #[serde(rename = "ts")]
    time: i64,
    #[serde(rename = "t_c")]
    temperature_c: Option<f64>,
    #[serde(rename = "cloud_pct")]
    cloud_percent: Option<f64>,
    #[serde(rename = "rh_pct")]
    humidity_percent: Option<f64>,
    #[serde(rename = "precip_mm")]
    precipitation_mm: Option<f64>,
    #[serde(rename = "wmo")]
    weather_code: Option<u8>,
    #[serde(rename = "sw_wm2")]
    shortwave_w_m2: Option<f64>,
    #[serde(rename = "wind_kmh")]
    wind_km_h: Option<f64>,
    #[serde(rename = "sun_s")]
    sunshine_seconds: Option<f64>,
    #[serde(rename = "pop_pct")]
    precipitation_probability_percent: Option<f64>,
}

#[derive(Debug)]
pub(super) struct Snapshot {
    pub daily: Daily,
    pub hourly: Vec<Hour>,
}

pub(super) fn url(config: &Config, kind: Kind, start: NaiveDate, end: NaiveDate) -> Url {
    let mut url = Url::parse(match kind {
        Kind::Forecast => "https://api.open-meteo.com/v1/forecast",
        Kind::Reanalysis => "https://archive-api.open-meteo.com/v1/archive",
    })
    .expect("fixed Open-Meteo URL");
    let mut query = url.query_pairs_mut();
    query
        .append_pair("latitude", &config.latitude.to_string())
        .append_pair("longitude", &config.longitude.to_string())
        .append_pair("timezone", "Europe/London")
        .append_pair("timeformat", "unixtime")
        .append_pair("temperature_unit", "celsius")
        .append_pair("wind_speed_unit", "kmh")
        .append_pair("precipitation_unit", "mm");
    match kind {
        Kind::Forecast => {
            query
                .append_pair("hourly", &format!("{HOURLY},precipitation_probability"))
                .append_pair("daily", &format!("{DAILY},precipitation_probability_max"))
                .append_pair("past_days", "1")
                // Extra day covers London midnight rollover and hourly sums at day end.
                .append_pair("forecast_days", "10");
        }
        Kind::Reanalysis => {
            query
                .append_pair("hourly", HOURLY)
                .append_pair("daily", DAILY)
                .append_pair("models", "era5")
                .append_pair("start_date", &(start - Days::new(1)).to_string())
                .append_pair("end_date", &(end + Days::new(1)).to_string());
        }
    }
    drop(query);
    url
}

pub(super) async fn fetch(
    client: &Client,
    url: Url,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<Snapshot>, &'static str> {
    fn request_error(error: reqwest::Error) -> &'static str {
        if error.is_timeout() {
            "Provider request timed out"
        } else {
            "Provider connection failed"
        }
    }
    let mut response = client.get(url).send().await.map_err(request_error)?;
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            429 => "Provider rate limit reached",
            400..=499 => "Provider rejected the request",
            _ => "Provider unavailable",
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(request_error)? {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err("Provider response exceeded the size limit");
        }
        body.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| "Invalid provider JSON")?;
    let snapshots = decode(&data, start, end)?;
    if snapshots.iter().all(|day| {
        day.daily.weather_code.is_none() && day.daily.min_c.is_none() && day.daily.max_c.is_none()
    }) {
        return Err("Provider returned no usable daily weather");
    }
    Ok(snapshots)
}

const HOURLY_UNITS: &[(&str, &str)] = &[
    ("temperature_2m", "°C"),
    ("cloud_cover", "%"),
    ("relative_humidity_2m", "%"),
    ("precipitation", "mm"),
    ("weather_code", "wmo code"),
    ("shortwave_radiation", "W/m²"),
    ("wind_speed_10m", "km/h"),
    ("sunshine_duration", "s"),
    ("precipitation_probability", "%"),
];
const DAILY_UNITS: &[(&str, &str)] = &[
    ("weather_code", "wmo code"),
    ("temperature_2m_min", "°C"),
    ("temperature_2m_max", "°C"),
    ("sunrise", "unixtime"),
    ("sunset", "unixtime"),
    ("precipitation_sum", "mm"),
    ("sunshine_duration", "s"),
    ("shortwave_radiation_sum", "MJ/m²"),
    ("precipitation_probability_max", "%"),
];

struct Series<'a> {
    fields: &'a Value,
    times: Vec<i64>,
}

impl<'a> Series<'a> {
    fn read(
        fields: &'a Value,
        units: &Value,
        variables: &[(&str, &str)],
        step: i64,
    ) -> Result<Self, &'static str> {
        if units["time"] != "unixtime" {
            return Err("Provider returned unexpected timestamp units");
        }
        let times: Vec<i64> = fields["time"]
            .as_array()
            .ok_or("Provider returned no time series")?
            .iter()
            .map(|t| {
                t.as_i64()
                    .filter(|&t| DateTime::from_timestamp(t, 0).is_some())
            })
            .collect::<Option<_>>()
            .ok_or("Provider returned an invalid timestamp")?;
        if times.is_empty()
            || times.len() > 500
            || times
                .windows(2)
                .any(|w| w[1].checked_sub(w[0]) != Some(step))
        {
            return Err("Provider returned a discontinuous time series");
        }
        for &(name, unit) in variables {
            if !fields[name].is_null() {
                if units[name] != unit {
                    return Err("Provider returned unexpected weather units");
                }
                if fields[name]
                    .as_array()
                    .is_none_or(|values| values.len() != times.len())
                {
                    return Err("Provider returned mismatched weather columns");
                }
            }
        }
        Ok(Self { fields, times })
    }

    fn number(&self, name: &str, i: usize, range: std::ops::RangeInclusive<f64>) -> Option<f64> {
        self.fields[name][i].as_f64().filter(|v| range.contains(v))
    }

    fn code(&self, i: usize) -> Option<u8> {
        self.fields["weather_code"][i]
            .as_u64()
            .and_then(|code| u8::try_from(code).ok())
    }

    fn solar_time(&self, name: &str, i: usize, date: NaiveDate) -> Option<DateTime<Utc>> {
        self.fields[name][i]
            .as_i64()
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .filter(|t| t.with_timezone(&London).date_naive() == date)
    }

    fn hour(&self, i: usize) -> Hour {
        Hour {
            time: self.times[i],
            temperature_c: self.number("temperature_2m", i, -100.0..=70.0),
            cloud_percent: self.number("cloud_cover", i, 0.0..=100.0),
            humidity_percent: self.number("relative_humidity_2m", i, 0.0..=100.0),
            precipitation_mm: self.number("precipitation", i, 0.0..=1000.0),
            weather_code: self.code(i),
            shortwave_w_m2: self.number("shortwave_radiation", i, 0.0..=2000.0),
            wind_km_h: self.number("wind_speed_10m", i, 0.0..=500.0),
            sunshine_seconds: self.number("sunshine_duration", i, 0.0..=3600.0),
            precipitation_probability_percent: self.number(
                "precipitation_probability",
                i,
                0.0..=100.0,
            ),
        }
    }
}

pub(super) fn midnight(date: NaiveDate) -> i64 {
    date.and_hms_opt(0, 0, 0)
        .unwrap()
        .and_local_timezone(London)
        .single()
        .unwrap()
        .timestamp()
}

pub(super) fn decode(
    data: &Value,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<Snapshot>, &'static str> {
    if data["timezone"] != "Europe/London" {
        return Err("Provider returned an unexpected timezone");
    }
    let offset = data["utc_offset_seconds"]
        .as_i64()
        .filter(|s| matches!(s, 0 | 3600))
        .ok_or("Provider returned an invalid London offset")?;
    let daily = Series::read(&data["daily"], &data["daily_units"], DAILY_UNITS, 86400)?;
    let hourly = Series::read(&data["hourly"], &data["hourly_units"], HOURLY_UNITS, 3600)?;
    let by_date: BTreeMap<_, _> = daily
        .times
        .iter()
        .enumerate()
        .filter_map(|(i, &time)| {
            DateTime::from_timestamp(time + offset, 0).map(|dt| (dt.date_naive(), i))
        })
        .collect();

    (0..=(end - start).num_days())
        .map(|n| {
            let date = start + Days::new(n as u64);
            let i = *by_date
                .get(&date)
                .ok_or("Provider forecast does not cover all required dates")?;
            let from = midnight(date);
            let until = midnight(date + Days::new(1));
            let first = hourly
                .times
                .binary_search(&from)
                .map_err(|_| "Provider data misses London midnight")?;
            let last = hourly
                .times
                .binary_search(&until)
                .map_err(|_| "Provider data misses the end of a London day")?;
            let hours: Vec<_> = (first..last).map(|i| hourly.hour(i)).collect();

            // Open-Meteo aggregates using a single offset across the response. When
            // either end of its day differs, calculate from real London-day hours.
            let provider_day_matches = daily.times[i] == from && until - from == 86400;
            let (weather_code, min_c, max_c, probability, precipitation, sunshine, radiation) =
                if provider_day_matches {
                    (
                        daily.code(i),
                        daily.number("temperature_2m_min", i, -100.0..=70.0),
                        daily.number("temperature_2m_max", i, -100.0..=70.0),
                        daily.number("precipitation_probability_max", i, 0.0..=100.0),
                        daily.number("precipitation_sum", i, 0.0..=24000.0),
                        daily.number("sunshine_duration", i, 0.0..=90000.0),
                        daily.number("shortwave_radiation_sum", i, 0.0..=150.0),
                    )
                } else {
                    let ending_hours: Vec<_> = (first + 1..=last).map(|i| hourly.hour(i)).collect();
                    (
                        hours
                            .iter()
                            .map(|h| h.weather_code)
                            .collect::<Option<Vec<_>>>()
                            .and_then(|v| v.into_iter().max()),
                        hours
                            .iter()
                            .map(|h| h.temperature_c)
                            .collect::<Option<Vec<_>>>()
                            .and_then(|v| v.into_iter().reduce(f64::min)),
                        hours
                            .iter()
                            .map(|h| h.temperature_c)
                            .collect::<Option<Vec<_>>>()
                            .and_then(|v| v.into_iter().reduce(f64::max)),
                        hours
                            .iter()
                            .map(|h| h.precipitation_probability_percent)
                            .collect::<Option<Vec<_>>>()
                            .and_then(|v| v.into_iter().reduce(f64::max)),
                        ending_hours
                            .iter()
                            .map(|h| h.precipitation_mm)
                            .sum::<Option<f64>>(),
                        ending_hours
                            .iter()
                            .map(|h| h.sunshine_seconds)
                            .sum::<Option<f64>>(),
                        ending_hours
                            .iter()
                            .map(|h| h.shortwave_w_m2)
                            .sum::<Option<f64>>()
                            .map(|sum| sum * 0.0036),
                    )
                };
            let (min_c, max_c) = match min_c.zip(max_c) {
                Some((min, max)) if min > max => (None, None),
                _ => (min_c, max_c),
            };
            // Store each UTC hour only once. The adjacent date contains the
            // interval ending at the following midnight.
            Ok(Snapshot {
                daily: Daily {
                    date,
                    weather_code,
                    min_c,
                    max_c,
                    sunrise: daily.solar_time("sunrise", i, date),
                    sunset: daily.solar_time("sunset", i, date),
                    precipitation_probability_percent: probability,
                    precipitation_mm: precipitation,
                    sunshine_seconds: sunshine,
                    shortwave_mj_m2: radiation,
                },
                hourly: hours,
            })
        })
        .collect()
}
