/*!
UTC timestamps used to prefix migration tags: 14 digits, `YYYYMMDDhhmmss`
*/

use std::time::{SystemTime, UNIX_EPOCH};

/// Whether `s` is a 14-digit `YYYYMMDDhhmmss` stamp naming a valid UTC date
/// and time. A seconds value of `60` (leap second) is accepted.
pub(crate) fn is_valid(s: &str) -> bool {
    if s.len() != 14 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // Every byte is an ascii digit, so each fixed-width field parses.
    let field = |start: usize, end: usize| -> u32 { s[start..end].parse().unwrap_or(u32::MAX) };
    let (year, month, day) = (field(0, 4), field(4, 6), field(6, 8));
    let (hour, minute, second) = (field(8, 10), field(10, 12), field(12, 14));
    (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && hour < 24
        && minute < 60
        && second <= 60
}

/// The current UTC time as a stamp
pub(crate) fn now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    from_unix(secs)
}

/// Format seconds since the unix epoch as a UTC stamp
fn from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        year,
        month,
        day,
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

fn is_leap_year(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Convert days since 1970-01-01 to a proleptic Gregorian `(year, month, day)`.
///
/// Howard Hinnant's `civil_from_days`
/// (<https://howardhinnant.github.io/date_algorithms.html#civil_from_days>).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants() {
        assert_eq!(from_unix(0), "19700101000000");
        assert_eq!(from_unix(86_399), "19700101235959");
        // 2000 is a leap year (divisible by 400)
        assert_eq!(from_unix(951_782_400), "20000229000000");
        assert_eq!(from_unix(951_868_800), "20000301000000");
        assert_eq!(from_unix(1_709_164_800), "20240229000000");
        assert_eq!(from_unix(1_798_761_599), "20261231235959");
        assert_eq!(from_unix(4_102_444_800), "21000101000000");
        // 2100 is not a leap year
        assert_eq!(from_unix(4_107_456_000), "21000228000000");
        assert_eq!(from_unix(4_107_542_400), "21000301000000");
    }

    #[test]
    fn consecutive_days_are_valid_and_increasing() {
        // 1970 through 2199: each day's stamp is valid, sorts after the
        // previous day's, and is exactly the next calendar day.
        let mut prev = from_unix(0);
        for day in 1..(230 * 366) {
            let stamp = from_unix(day * 86_400);
            assert!(is_valid(&stamp), "{stamp}");
            assert!(stamp > prev, "{stamp} <= {prev}");
            let field = |s: &str, a: usize, b: usize| s[a..b].parse::<u32>().unwrap();
            let (py, pm, pd) = (field(&prev, 0, 4), field(&prev, 4, 6), field(&prev, 6, 8));
            let expected = if pd < days_in_month(py, pm) {
                (py, pm, pd + 1)
            } else if pm < 12 {
                (py, pm + 1, 1)
            } else {
                (py + 1, 1, 1)
            };
            let got = (
                field(&stamp, 0, 4),
                field(&stamp, 4, 6),
                field(&stamp, 6, 8),
            );
            assert_eq!(expected, got, "day after {prev}");
            prev = stamp;
        }
    }

    #[test]
    fn now_is_a_valid_stamp() {
        let stamp = now();
        assert!(is_valid(&stamp), "{stamp}");
        assert!(stamp.as_str() > "20260101000000", "{stamp}");
    }

    #[test]
    fn validates_calendar_and_clock_fields() {
        assert!(is_valid("20170812145327"));
        assert!(is_valid("20240229000000"));
        assert!(is_valid("20261231235959"));
        assert!(is_valid("20261231235960"));

        assert!(!is_valid("2017081214532"));
        assert!(!is_valid("201708121453271"));
        assert!(!is_valid("2017081214532a"));
        assert!(!is_valid("+2017081214532"));
        assert!(!is_valid("20171312145327"));
        assert!(!is_valid("20170012145327"));
        assert!(!is_valid("20170800145327"));
        assert!(!is_valid("20170431000000"));
        assert!(!is_valid("20230229000000"));
        assert!(!is_valid("21000229000000"));
        assert!(!is_valid("20170812245327"));
        assert!(!is_valid("20170812146027"));
        assert!(!is_valid("20170812145361"));
    }
}
