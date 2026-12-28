//! Calendar days: the day of a time where the user is, and the one text form that files keep.

use chrono::{DateTime, Local, NaiveDate, TimeZone};

/// The first day that a day the user gives may have; what a wrong clock gives is before it.
pub const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();

/// The day of Unix seconds in the local time zone.
pub fn local_day(ts: i64) -> NaiveDate {
    day_in(ts, &Local)
}

fn day_in(ts: i64, zone: &impl TimeZone) -> NaiveDate {
    DateTime::from_timestamp(ts, 0)
        .unwrap_or_default()
        .with_timezone(zone)
        .date_naive()
}

/// A day from its text, YYYY-MM-DD. The databases sort days by their text, so no other form is
/// accepted.
pub fn parse_day(text: &str) -> Option<NaiveDate> {
    text.parse()
        .ok()
        .filter(|day: &NaiveDate| text.len() == 10 && day.to_string() == text)
}

/// Days in a file, for serde's `with`.
pub mod day_text {
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use crate::t;

    pub fn serialize<S: Serializer>(day: &NaiveDate, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(day)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
        let text = String::deserialize(d)?;
        super::parse_day(&text).ok_or_else(|| D::Error::custom(t!("backup.bad_date", date = text)))
    }
}

/// The same for a day that may be missing, which is null.
pub mod optional_day_text {
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::day_text;

    #[derive(Deserialize)]
    struct Day(#[serde(with = "day_text")] NaiveDate);

    pub fn serialize<S: Serializer>(day: &Option<NaiveDate>, s: S) -> Result<S::Ok, S::Error> {
        day.map(|d| d.to_string()).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
        Ok(Option::<Day>::deserialize(d)?.map(|day| day.0))
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Days, FixedOffset, NaiveTime};

    use super::*;

    /// One second before and after midnight, east and west of Greenwich.
    #[test]
    fn a_day_begins_at_midnight_in_the_time_zone() {
        // 2026-12-27 00:00 UTC.
        let utc = 1_798_329_600;
        for hours in [-11, -5, 0, 9, 13] {
            let zone = FixedOffset::east_opt(hours * 3600).unwrap();
            let midnight = utc - i64::from(hours) * 3600;
            assert_eq!(day_in(midnight - 1, &zone).to_string(), "2026-12-26");
            assert_eq!(day_in(midnight, &zone).to_string(), "2026-12-27");
        }
        // The zone of this computer: noon is on its day, whatever the clocks do at night.
        let day = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        for day in [day, day.checked_sub_days(Days::new(180)).unwrap()] {
            let noon = day.and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap());
            let noon = Local.from_local_datetime(&noon).single().unwrap();
            assert_eq!(local_day(noon.timestamp()), day);
        }
    }

    #[test]
    fn only_one_text_form_is_a_day() {
        let day = NaiveDate::from_ymd_opt(2026, 2, 3);
        assert_eq!(parse_day("2026-02-03"), day);
        for bad in [
            "2026-2-3",
            "2026-02-30",
            " 2026-02-03",
            "+2026-02-03",
            "03.02.2026",
            "",
        ] {
            assert_eq!(parse_day(bad), None, "{bad:?}");
        }
    }
}
