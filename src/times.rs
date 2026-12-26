//! Tick-based date/time values (the crate has no date dependencies, so times
//! are carried as .NET tick counts: 100ns units since 0001-01-01, and
//! [`ScribeDateTimeOffset`] stores UTC ticks + offset minutes exactly like
//! the wire format). Formatting/parsing helpers mirror the other ports.

use crate::errors::*;

/// Ticks per second (100ns units).
pub const TICKS_PER_SECOND: i64 = 10_000_000;
/// Ticks per minute.
pub const TICKS_PER_MINUTE: i64 = 600_000_000;
/// Ticks per day.
pub const TICKS_PER_DAY: i64 = 864_000_000_000;
/// Ticks at the Unix epoch (1970-01-01T00:00:00Z).
pub const EPOCH_TICKS_1970: i64 = 621_355_968_000_000_000;

/// A DateTimeOffset value: UTC instant ticks + offset from UTC in minutes.
/// The *clock* reading (wall time shown with the offset) is
/// `utc_ticks + offset_minutes * TICKS_PER_MINUTE` — the tick count stored on
/// the wire after the offset word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScribeDateTimeOffset {
    /// UTC instant in ticks.
    pub utc_ticks: i64,
    /// Offset from UTC in minutes (−14h…+14h in practice).
    pub offset_minutes: i16,
}

impl ScribeDateTimeOffset {
    /// Epoch with zero offset.
    pub const ZERO: ScribeDateTimeOffset = ScribeDateTimeOffset { utc_ticks: 0, offset_minutes: 0 };

    /// Builds from UTC ticks and an offset.
    pub fn new(utc_ticks: i64, offset_minutes: i16) -> ScribeDateTimeOffset {
        ScribeDateTimeOffset { utc_ticks, offset_minutes }
    }

    /// Builds from clock (wall-time) ticks and an offset: UTC = clock − offset.
    pub fn from_clock(clock_ticks: i64, offset_minutes: i16) -> ScribeDateTimeOffset {
        ScribeDateTimeOffset {
            utc_ticks: clock_ticks - offset_minutes as i64 * TICKS_PER_MINUTE,
            offset_minutes,
        }
    }

    /// The clock (wall-time) tick reading shown with the offset suffix.
    pub fn clock_ticks(&self) -> i64 {
        self.utc_ticks + self.offset_minutes as i64 * TICKS_PER_MINUTE
    }
}

/// Days from civil date (proleptic Gregorian), days since 0001-01-01 (day 0).
/// Howard Hinnant's algorithm, shifted so day zero is 0001-01-01.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Days since 1970-01-01 via the standard algorithm, then shift.
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64; // [0,11] Mar=0
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_1970 = era * 146097 + doe - 719468;
    days_since_1970 + 719162
}

/// Civil date (year, month, day) for a day count since 0001-01-01.
pub fn civil_from_days(days_since_year1: i64) -> (i64, u32, u32) {
    let z = days_since_year1 - 719162 + 719468; // days since 0000-03-01
    let era = z.div_euclid(146097);
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0,399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153; // [0,11] Mar=0
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn pad2(v: i64) -> String {
    format!("{v:02}")
}

fn fraction_text(subsec_ticks: i64) -> String {
    if subsec_ticks == 0 {
        String::new()
    } else {
        let trimmed = format!("{subsec_ticks:07}").trim_end_matches('0').to_string();
        format!(".{trimmed}")
    }
}

/// Splits ticks into (days since year 1, seconds of day, sub-second ticks).
fn split_ticks(ticks: i64) -> (i64, i64, i64, i64) {
    let days = ticks.div_euclid(TICKS_PER_DAY);
    let rem = ticks.rem_euclid(TICKS_PER_DAY);
    let secs = rem / TICKS_PER_SECOND;
    (days, secs / 3600, (secs % 3600) / 60, secs % 60)
    // note: returns (days, hour, minute, second) — frac handled by caller via ticks
}

/// Formats ticks as the invariant debug-preview text
/// `MM/dd/yyyy HH:mm:ss[.fffffff]` (mirrors the .NET inspect previews).
pub fn format_datetime_ticks(ticks: i64) -> String {
    let (days, h, mi, s) = split_ticks(ticks);
    let (y, m, d) = civil_from_days(days);
    let frac = ticks.rem_euclid(TICKS_PER_SECOND);
    format!(
        "{}/{}/{:04} {}:{}:{}{}",
        pad2(m as i64),
        pad2(d as i64),
        y,
        pad2(h),
        pad2(mi),
        pad2(s),
        fraction_text(frac)
    )
}

/// Formats a TimeSpan tick count in .NET "c" (constant) format:
/// `[-][d.]hh:mm:ss[.fffffff]`.
pub fn format_timespan_ticks(ticks: i64) -> String {
    let negative = ticks < 0;
    let mut rest = ticks.unsigned_abs();
    let frac = rest % 10_000_000;
    rest /= 10_000_000;
    let seconds = rest % 60;
    rest /= 60;
    let minutes = rest % 60;
    rest /= 60;
    let hours = rest % 24;
    let days = rest / 24;
    let sign = if negative { "-" } else { "" };
    let day_text = if days > 0 { format!("{days}.") } else { String::new() };
    format!(
        "{sign}{day_text}{}:{}:{}{}",
        pad2(hours as i64),
        pad2(minutes as i64),
        pad2(seconds as i64),
        fraction_text(frac as i64)
    )
}

/// Parses .NET "c"-format TimeSpan text into ticks.
pub fn parse_timespan_ticks(text: &str) -> Result<i64> {
    let s = text.trim();
    // [-][d.]hh:mm:ss[.fffffff]
    let (sign, body) = if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else {
        (1i64, s)
    };
    let (days, hms) = match body.split_once('.') {
        // Ambiguity: "1.02:03:04" (days) vs fraction ".5" after seconds.
        // Days form has a ':' after the dot; fraction form does not.
        Some((a, b)) if b.contains(':') => {
            let d: i64 = a.parse().map_err(|_| bad_timespan(text))?;
            (d, b)
        }
        _ => (0, body),
    };
    let (hms, frac_text) = match hms.split_once('.') {
        Some((h, f)) => (h, f),
        None => (hms, ""),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 {
        return Err(bad_timespan(text));
    }
    let hours: i64 = parts[0].parse().map_err(|_| bad_timespan(text))?;
    let minutes: i64 = parts[1].parse().map_err(|_| bad_timespan(text))?;
    let seconds: i64 = parts[2].parse().map_err(|_| bad_timespan(text))?;
    if !frac_text.is_empty() && !frac_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad_timespan(text));
    }
    let frac_padded = format!("{frac_text:<07}").replace(' ', "0");
    let frac: i64 = if frac_text.is_empty() {
        0
    } else {
        frac_padded[..frac_text.len().min(7)].parse().unwrap_or(0) * 10i64.pow((7 - frac_text.len().min(7)) as u32)
    };
    let total_seconds = ((days * 24 + hours) * 60 + minutes) * 60 + seconds;
    Ok(sign * (total_seconds * TICKS_PER_SECOND + frac))
}

fn bad_timespan(text: &str) -> ScribeError {
    ScribeError::format(format!("invalid TimeSpan string '{text}'"))
}

/// Formats ticks as ISO-8601 UTC with millisecond precision and `Z`
/// (the JSON projection form used by the other ports for `datetime`).
pub fn format_datetime_iso_utc(ticks: i64) -> String {
    let (days, h, mi, s) = split_ticks(ticks);
    let (y, m, d) = civil_from_days(days);
    let ms = (ticks.rem_euclid(TICKS_PER_SECOND)) / 10_000;
    format!(
        "{:04}-{}-{}T{}:{}:{}.{:03}Z",
        y,
        pad2(m as i64),
        pad2(d as i64),
        pad2(h),
        pad2(mi),
        pad2(s),
        ms
    )
}

/// Parses an ISO-8601 UTC datetime (`...Z`, millisecond or finer precision)
/// into ticks.
pub fn parse_datetime_iso_utc(text: &str) -> Result<i64> {
    parse_iso_with_offset(text).map(|(clock, _off)| clock)
}

/// Formats a DateTimeOffset in the JSON projection form:
/// clock ISO (millisecond precision) + `±hh:mm` (or `Z` handled as `+00:00`
/// by the offset; the other ports always emit the numeric offset).
pub fn format_datetime_offset_json(dto: &ScribeDateTimeOffset) -> String {
    let clock = dto.clock_ticks();
    let (days, h, mi, s) = split_ticks(clock);
    let (y, m, d) = civil_from_days(days);
    let ms = clock.rem_euclid(TICKS_PER_SECOND) / 10_000;
    let sign = if dto.offset_minutes < 0 { '-' } else { '+' };
    let abs = (dto.offset_minutes as i32).abs();
    format!(
        "{:04}-{}-{}T{}:{}:{}.{:03}{}{}:{}",
        y,
        pad2(m as i64),
        pad2(d as i64),
        pad2(h),
        pad2(mi),
        pad2(s),
        ms,
        sign,
        pad2((abs / 60) as i64),
        pad2((abs % 60) as i64)
    )
}

/// Parses ISO-8601 datetime text with `Z` or `±hh:mm` suffix.
/// Returns (clock ticks, offset minutes).
pub fn parse_datetime_offset_text(text: &str) -> Result<ScribeDateTimeOffset> {
    let (clock, offset) = parse_iso_with_offset(text)?;
    Ok(ScribeDateTimeOffset::from_clock(clock, offset))
}

fn parse_iso_with_offset(text: &str) -> Result<(i64, i16)> {
    let s = text.trim();
    // Suffix: Z or ±hh:mm
    let (body, offset_minutes): (&str, i16) = if let Some(b) = s.strip_suffix('Z') {
        (b, 0)
    } else if s.len() >= 6 {
        let tail = &s[s.len() - 6..];
        let sign_ok = tail.starts_with('+') || tail.starts_with('-');
        let colon_ok = tail.as_bytes().get(3) == Some(&b':');
        if sign_ok && colon_ok {
            let sign = if tail.starts_with('-') { -1i32 } else { 1i32 };
            let hh: i32 = tail[1..3].parse().map_err(|_| bad_iso(text))?;
            let mm: i32 = tail[4..6].parse().map_err(|_| bad_iso(text))?;
            (&s[..s.len() - 6], (sign * (hh * 60 + mm)) as i16)
        } else {
            return Err(bad_iso(text));
        }
    } else {
        return Err(bad_iso(text));
    };
    // Body: yyyy-MM-ddTHH:mm:ss[.fraction]
    let (date_part, time_part) = body
        .split_once('T')
        .ok_or_else(|| bad_iso(text))?;
    let (time_main, frac_text) = match time_part.split_once('.') {
        Some((t, f)) => (t, f),
        None => (time_part, ""),
    };
    let date_bits: Vec<&str> = date_part.split('-').collect();
    let time_bits: Vec<&str> = time_main.split(':').collect();
    if date_bits.len() != 3 || time_bits.len() != 3 {
        return Err(bad_iso(text));
    }
    let year: i64 = date_bits[0].parse().map_err(|_| bad_iso(text))?;
    let month: u32 = date_bits[1].parse().map_err(|_| bad_iso(text))?;
    let day: u32 = date_bits[2].parse().map_err(|_| bad_iso(text))?;
    let hour: i64 = time_bits[0].parse().map_err(|_| bad_iso(text))?;
    let minute: i64 = time_bits[1].parse().map_err(|_| bad_iso(text))?;
    let second: i64 = time_bits[2].parse().map_err(|_| bad_iso(text))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return Err(bad_iso(text));
    }
    let frac_ticks: i64 = if frac_text.is_empty() {
        0
    } else {
        if !frac_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad_iso(text));
        }
        let take = frac_text.len().min(7);
        let mut v: i64 = frac_text[..take].parse().map_err(|_| bad_iso(text))?;
        v *= 10i64.pow((7 - take) as u32);
        v
    };
    let days = days_from_civil(year, month, day);
    let clock = days * TICKS_PER_DAY
        + (hour * 3600 + minute * 60 + second) * TICKS_PER_SECOND
        + frac_ticks;
    Ok((clock, offset_minutes))
}

fn bad_iso(text: &str) -> ScribeError {
    ScribeError::format(format!("invalid ISO 8601 date-time string '{text}'"))
}
