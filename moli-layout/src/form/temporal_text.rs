// SPDX-License-Identifier: MIT OR Apache-2.0

//! The text inside a date or time input. The DOM has already sanitized the
//! value. Chromium formats it in the language of its user interface, which
//! `Emulation.setLocaleOverride` does not change, so it is US English here.

use crate::LayoutTimePrecision;

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(super) fn date_text(value: &str) -> String {
    let mut fields = value.split('-');
    let (Some(year), Some(month), Some(day)) = (fields.next(), fields.next(), fields.next()) else {
        return "mm/dd/yyyy".to_owned();
    };

    format!("{month}/{day}/{year}")
}

pub(super) fn date_time_text(value: &str, precision: LayoutTimePrecision) -> String {
    let (date, time) = value.split_once(['T', ' ']).unwrap_or_default();

    format!("{}, {}", date_text(date), time_text(time, precision))
}

pub(super) fn month_text(value: &str) -> String {
    let month_name = |month: &str| {
        let index = month.parse::<usize>().ok()?.checked_sub(1)?;
        MONTH_NAMES.get(index).copied()
    };

    value
        .split_once('-')
        .and_then(|(year, month)| Some(format!("{} {year}", month_name(month)?)))
        .unwrap_or_else(|| "--------- ----".to_owned())
}

pub(super) fn week_text(value: &str) -> String {
    let (year, week) = value.split_once("-W").unwrap_or(("----", "--"));

    format!("Week {week}, {year}")
}

pub(super) fn time_text(value: &str, precision: LayoutTimePrecision) -> String {
    let empty_time = match precision {
        LayoutTimePrecision::Minute => "--:-- --",
        LayoutTimePrecision::Second => "--:--:-- --",
        LayoutTimePrecision::Millisecond => "--:--:--.--- --",
    };
    let Some((hour, rest)) = value.split_once(':') else {
        return empty_time.to_owned();
    };
    let Ok(hour) = hour.parse::<u32>() else {
        return empty_time.to_owned();
    };
    let (minute, seconds) = rest.split_once(':').unwrap_or((rest, "00"));
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));

    let clock_hour = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    let period = if hour < 12 { "AM" } else { "PM" };
    let shown_seconds = match precision {
        LayoutTimePrecision::Minute => String::new(),
        LayoutTimePrecision::Second => format!(":{second}"),
        LayoutTimePrecision::Millisecond => format!(":{second}.{fraction:0<3}"),
    };

    format!("{clock_hour:02}:{minute}{shown_seconds} {period}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayoutTimePrecision::{Millisecond, Minute, Second};

    #[test]
    fn empty_inputs_show_the_fields_to_fill_in() {
        assert_eq!(date_text(""), "mm/dd/yyyy");
        assert_eq!(date_time_text("", Minute), "mm/dd/yyyy, --:-- --");
        assert_eq!(month_text(""), "--------- ----");
        assert_eq!(week_text(""), "Week --, ----");
        assert_eq!(time_text("", Minute), "--:-- --");
        assert_eq!(time_text("", Second), "--:--:-- --");
        assert_eq!(time_text("", Millisecond), "--:--:--.--- --");
    }

    #[test]
    fn values_have_the_format_of_us_english() {
        assert_eq!(date_text("2026-12-25"), "12/25/2026");
        assert_eq!(
            date_time_text("2026-12-25T13:30", Minute),
            "12/25/2026, 01:30 PM"
        );
        assert_eq!(month_text("2026-12"), "December 2026");
        assert_eq!(week_text("2026-W52"), "Week 52, 2026");
        assert_eq!(time_text("00:05", Minute), "12:05 AM");
        assert_eq!(time_text("12:05:00", Minute), "12:05 PM");
        assert_eq!(time_text("12:05", Second), "12:05:00 PM");
        assert_eq!(time_text("23:59:07", Second), "11:59:07 PM");
        assert_eq!(time_text("12:05", Millisecond), "12:05:00.000 PM");
        assert_eq!(time_text("09:00:00.5", Millisecond), "09:00:00.500 AM");
    }
}
