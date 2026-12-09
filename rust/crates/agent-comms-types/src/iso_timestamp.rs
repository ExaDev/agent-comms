//! Strict ISO 8601 / RFC 3339 timestamp parsing for stored and exchanged expiry bounds.

/// Checks and parses an ISO 8601 timestamp matching
/// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?(?:Z|[+-]\d{2}:\d{2})$`
/// into milliseconds since the Unix epoch.
///
/// Refuses invalid calendar dates, out-of-range clock components, and non-matching syntax
/// so malformed expiries are never compared against the clock as valid.
#[must_use]
pub fn parse_iso_timestamp_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    // Minimum length: "YYYY-MM-DDTHH:MM:SSZ" = 20 bytes
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year = parse_digits(&bytes[0..4])?;
    let month = parse_digits(&bytes[5..7])?;
    let day = parse_digits(&bytes[8..10])?;
    let hour = parse_digits(&bytes[11..13])?;
    let minute = parse_digits(&bytes[14..16])?;
    let second = parse_digits(&bytes[17..19])?;

    if !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if !(1..=max_day).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let mut pos = 19;
    let mut millis: i64 = 0;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if !(1..=9).contains(&frac_len) {
            return None;
        }
        let frac = &bytes[frac_start..pos];
        let d0 = i64::from(frac[0] - b'0');
        let d1 = frac.get(1).map_or(0, |b| i64::from(b - b'0'));
        let d2 = frac.get(2).map_or(0, |b| i64::from(b - b'0'));
        millis = d0 * 100 + d1 * 10 + d2;
    }

    let offset_minutes: i64 = match *bytes.get(pos)? {
        b'Z' => {
            if pos + 1 != bytes.len() {
                return None;
            }
            0
        }
        sign @ (b'+' | b'-') => {
            if pos + 6 != bytes.len() || bytes[pos + 3] != b':' {
                return None;
            }
            let off_h = parse_digits(&bytes[pos + 1..pos + 3])?;
            let off_m = parse_digits(&bytes[pos + 4..pos + 6])?;
            if off_h > 23 || off_m > 59 {
                return None;
            }
            let total = i64::from(off_h) * 60 + i64::from(off_m);
            if sign == b'-' { -total } else { total }
        }
        _ => return None,
    };

    let days = days_from_civil(i64::from(year), u32::from(month), u32::from(day));
    let secs_of_day = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let total_ms = days
        .checked_mul(86_400_000)?
        .checked_add(secs_of_day * 1_000)?
        .checked_add(millis)?
        .checked_sub(offset_minutes * 60_000)?;
    Some(total_ms)
}

/// Whether `text` is a valid ISO 8601 timestamp accepted by [`parse_iso_timestamp_ms`].
#[must_use]
pub fn is_iso_timestamp(text: &str) -> bool {
    parse_iso_timestamp_ms(text).is_some()
}

/// Formats milliseconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SS.mmmZ`,
/// matching JavaScript `new Date(ms).toISOString()`.
#[must_use]
pub fn format_iso_timestamp_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem_ms = ms.rem_euclid(86_400_000);
    let hour = rem_ms / 3_600_000;
    let minute = (rem_ms % 3_600_000) / 60_000;
    let second = (rem_ms % 60_000) / 1_000;
    let millis = rem_ms % 1_000;
    let (year, month, day) = civil_from_days(days);
    if (0..=9999).contains(&year) {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    } else if year < 0 {
        format!(
            "-{:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z",
            year.unsigned_abs()
        )
    } else {
        format!("+{year:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
}

fn parse_digits(slice: &[u8]) -> Option<u16> {
    let mut value: u16 = 0;
    for &byte in slice {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u16::from(byte - b'0');
    }
    Some(value)
}

const fn is_leap_year(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

const fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm relative to 1970-01-01.
const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's inverse days-to-civil algorithm relative to 1970-01-01.
const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::{format_iso_timestamp_ms, is_iso_timestamp, parse_iso_timestamp_ms};

    #[test]
    fn rejects_unparseable_expiries() {
        for bad in [
            "",
            "soon",
            "tomorrow",
            "2099",
            "Jan 1 2099",
            "2099-01-01",
            "2099-13-01T00:00:00.000Z",
            "2099-01-01T25:00:00.000Z",
            "2099-01-01 00:00:00Z",
            "NaN",
            "2099-02-29T00:00:00Z",
        ] {
            assert_eq!(parse_iso_timestamp_ms(bad), None, "{bad}");
            assert!(!is_iso_timestamp(bad), "{bad}");
        }
    }

    #[test]
    fn parses_valid_timestamps_including_offsets_and_leap_day() {
        assert_eq!(
            parse_iso_timestamp_ms("2099-01-01T00:00:00+01:00"),
            parse_iso_timestamp_ms("2098-12-31T23:00:00.000Z"),
        );
        assert_eq!(parse_iso_timestamp_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_timestamp_ms("1969-12-31T23:59:59.999Z"), Some(-1));
        assert!(is_iso_timestamp("2024-02-29T12:34:56.789123Z"));
    }

    #[test]
    fn formats_timestamps_matching_to_iso_string() {
        assert_eq!(format_iso_timestamp_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_iso_timestamp_ms(-1), "1969-12-31T23:59:59.999Z");
        for sample in [
            "2024-02-29T12:34:56.005Z",
            "2026-01-01T00:01:00.000Z",
            "2099-12-31T23:59:59.999Z",
        ] {
            let ms = parse_iso_timestamp_ms(sample).unwrap();
            assert_eq!(format_iso_timestamp_ms(ms), sample);
        }
    }
}
