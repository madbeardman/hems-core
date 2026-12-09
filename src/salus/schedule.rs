//! Decode the iT500's six four-character daily programmes.
use chrono::{DateTime, Datelike, Days, LocalResult, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Europe::London;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Period {
    pub time: NaiveTime,
    pub target: f64,
}

pub(super) fn decode(encoded: &str) -> Option<[Period; 6]> {
    let bytes = encoded.as_bytes();
    if bytes.len() != 24 || !bytes.is_ascii() {
        return None;
    }
    let mut result = Vec::with_capacity(6);
    for group in bytes.chunks_exact(4) {
        let hour = group[0].checked_sub(b'0')?;
        let minute = group[1].checked_sub(b'0')?;
        let whole = group[2].checked_sub(b'0')?;
        let fraction = group[3].checked_sub(b'0')?;
        if fraction > 9 {
            return None;
        }
        // The fractional digit is assumed to be tenths of a degree; not yet
        // verified against the physical display. Reject out-of-range values.
        let target = f64::from(whole) + f64::from(fraction) / 10.;
        if !(5.0..=35.0).contains(&target) {
            return None;
        }
        let time = NaiveTime::from_hms_opt(hour.into(), minute.into(), 0)?;
        if result.last().is_some_and(|p: &Period| p.time >= time) {
            return None;
        }
        result.push(Period { time, target });
    }
    result.try_into().ok()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub(super) struct Next {
    pub at: DateTime<chrono_tz::Tz>,
    pub target_c: f64,
    pub source_attribute: String,
}

// Programme periods are wall-clock times. In autumn, choose the first
// occurrence once; in spring, skip nonexistent local times. The physical
// thermostat's DST policy is not independently verified.
pub(super) fn next(programme: &[Option<[Period; 6]>; 7], now: DateTime<Utc>) -> Option<Next> {
    let today = now.with_timezone(&London).date_naive();
    for offset in 0..=7 {
        let day = today.checked_add_days(Days::new(offset))?;
        let index = day.weekday().num_days_from_monday() as usize;
        // A missing intervening day means the next period cannot be guaranteed.
        let periods = programme[index].as_ref()?;
        for period in periods {
            let local = NaiveDateTime::new(day, period.time);
            let date = match London.from_local_datetime(&local) {
                LocalResult::Single(t) => t,
                LocalResult::Ambiguous(a, b) => a.min(b),
                LocalResult::None => continue,
            };
            if date.with_timezone(&Utc) > now {
                return Some(Next {
                    at: date,
                    target_c: period.target,
                    source_attribute: format!("A0{index}"),
                });
            }
        }
    }
    None
}
