use std::fmt;

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_DAY: u32 = 24 * 60 * 60;
const MICROS_PER_DAY: i64 = SECONDS_PER_DAY as i64 * MICROS_PER_SECOND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseExpiryError {
    ExpiryTimestamp,
    ComparisonTimestamp,
}

impl fmt::Display for LeaseExpiryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ExpiryTimestamp => "invalid or unsupported lease expiry timestamp",
            Self::ComparisonTimestamp => "invalid or unsupported comparison timestamp",
        })
    }
}

impl std::error::Error for LeaseExpiryError {}

/// Compare a decoded `expires_at` against a supplied aware timestamp. Equality is expired.
///
/// Both inputs accept `Z` or a numeric UTC offset, including offsets with fractional seconds.
/// Calendar and ISO week dates accept extended and compact spellings, including a single Unicode
/// date/time separator or an escaped surrogate decoded as WTF-8. Fractional seconds are truncated
/// to microseconds. A `24:00` clock rolls over to the next date. The resulting local date must be
/// in years 1 through 9999. Subtracting the offset may take the instant beyond that range.
///
/// The clock may end with a single ignored byte or with ignored bytes after six fractional digits.
/// An offset may end with a lone NUL or a NUL and suffix after six fractional digits.
pub fn lease_expired(expires_at: &[u8], comparison_time: &[u8]) -> Result<bool, LeaseExpiryError> {
    let expiry = parse(expires_at, ParseMode::Compare).ok_or(LeaseExpiryError::ExpiryTimestamp)?;
    let now =
        parse(comparison_time, ParseMode::Compare).ok_or(LeaseExpiryError::ComparisonTimestamp)?;
    Ok(expiry <= now)
}

/// Microseconds since 0001-01-01 UTC for an aware source-format timestamp.
pub(crate) fn aware_timestamp(text: &str) -> Option<i64> {
    parse(text.as_bytes(), ParseMode::Compare)
}

pub(crate) fn iso_aware_timestamp(text: &[u8]) -> Option<i64> {
    instant(text, ParseMode::Compare)
}

pub(crate) fn utc_date(text: &str) -> Option<String> {
    let instant = parse(text.as_bytes(), ParseMode::Compare)?;
    let utc_day = instant.div_euclid(MICROS_PER_DAY);
    let (year, month, day) = calendar_date(u32::try_from(utc_day).ok()?)?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

pub(crate) fn benchmark_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    parse(bytes, ParseMode::Compare).or_else(|| {
        let end = date_end(bytes)?;
        let tail = text.get(end..)?;
        if tail.is_empty() {
            return Some(i64::from(date_index(bytes, false)?) * MICROS_PER_DAY);
        }
        let time = tail.get(tail.chars().next()?.len_utf8()..)?;
        if time.contains(['+', '-', 'Z']) {
            return None;
        }
        parse(format!("{text}+00:00").as_bytes(), ParseMode::Compare)
    })
}

pub(crate) fn isoformat_range_error(text: &str) -> Option<String> {
    let end = date_end(text.as_bytes())?;
    let (date, time) = text.split_at_checked(end)?;
    let (year, month, day) = calendar_components(date.as_bytes())?;
    let clock = if let Some(separator) = time.chars().next() {
        let time = &time[separator.len_utf8()..];
        let time = time.strip_suffix('Z').unwrap_or(time);
        let clock = match time.find(['+', '-']) {
            Some(at) => {
                parse_time(&time.as_bytes()[at + 1..], false)?;
                &time[..at]
            }
            None => time,
        };
        Some(parse_time(clock.as_bytes(), true)?)
    } else {
        None
    };
    if year == 0 {
        return Some("year must be in 1..9999, not 0".into());
    }
    if !(1..=12).contains(&month) {
        return Some(format!("month must be in 1..12, not {month}"));
    }
    let last = month_lengths(year)[month as usize];
    if !(1..=last).contains(&day) {
        return Some(format!(
            "day {day} must be in range 1..{last} for month {month} in year {year}"
        ));
    }
    let clock = clock?;
    if clock.hour == 24 {
        return (clock.micros() != MICROS_PER_DAY)
            .then(|| "minute, second, and microsecond must be 0 when hour is 24".into());
    }
    [
        ("hour", clock.hour, 23),
        ("minute", clock.minute, 59),
        ("second", clock.second, 59),
    ]
    .into_iter()
    .find_map(|(field, value, maximum)| {
        (value > maximum).then(|| format!("{field} must be in 0..{maximum}, not {value}"))
    })
}

fn calendar_date(index: u32) -> Option<(u32, u32, u32)> {
    if index >= days_before(10_000) {
        return None;
    }
    let mut low = 1;
    let mut high = 10_000;
    while low + 1 < high {
        let middle = (low + high) / 2;
        if days_before(middle) <= index {
            low = middle;
        } else {
            high = middle;
        }
    }
    let mut remaining = index - days_before(low);
    let months = month_lengths(low);
    for (month, length) in months.iter().enumerate().skip(1) {
        if remaining < *length {
            return Some((low, month as u32, remaining + 1));
        }
        remaining -= length;
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Validate,
    Compare,
}

pub(super) fn valid(text: &[u8]) -> bool {
    parse(text, ParseMode::Validate).is_some()
}

fn parse(text: &[u8], mode: ParseMode) -> Option<i64> {
    let replaced;
    let text = if let Some(at) = text.iter().position(|byte| *byte == b'Z') {
        let mut normalized = text[..at].to_vec();
        for part in text[at + 1..].split(|byte| *byte == b'Z') {
            normalized.extend_from_slice(b"+00:00");
            normalized.extend_from_slice(part);
        }
        replaced = normalized;
        replaced.as_slice()
    } else {
        text
    };
    instant(text, mode)
}

fn instant(text: &[u8], mode: ParseMode) -> Option<i64> {
    let date_end = date_end(text)?;
    let separator_width = match *text.get(date_end)? {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let separator_end = date_end + separator_width;
    let separator = text.get(date_end..separator_end)?;
    let time = &text[separator_end..];
    if mode == ParseMode::Compare {
        let valid_separator = std::str::from_utf8(separator).is_ok()
            || matches!(separator, [0xed, 0xa0..=0xbf, 0x80..=0xbf]);
        if !valid_separator || std::str::from_utf8(time).is_err() {
            return None;
        }
    }
    let zone = time
        .iter()
        .position(|byte| matches!(byte, b'+' | b'-' | b'Z'))?;
    let tail = &time[zone + 1..];
    let (sign, offset) = match time[zone] {
        b'Z' if matches!(tail, [] | [0, ..]) => (b'+', b"00".as_slice()),
        b'Z' => return None,
        sign => (sign, tail),
    };
    let clock = &time[..zone];
    let clock = parse_time(clock, true)?;
    let offset = parse_time(offset, false)?;
    let midnight =
        clock.hour == 24 && clock.minute == 0 && clock.second == 0 && clock.microsecond == 0;
    if offset.seconds() >= SECONDS_PER_DAY
        || !midnight && (clock.hour >= 24 || clock.minute >= 60 || clock.second >= 60)
    {
        return None;
    }

    let day = date_index(&text[..date_end], midnight)?;
    // CPython uses UTC when the offset has zero whole seconds, even with a fraction.
    let offset = if offset.seconds() == 0 {
        0
    } else {
        offset.micros()
    };
    let signed_offset = if sign == b'-' { -offset } else { offset };
    // Fewer than 3.7 million days since 0001-01-01 and a sub-day offset fit in i64 microseconds.
    Some(i64::from(day) * MICROS_PER_DAY + clock.micros() % MICROS_PER_DAY - signed_offset)
}

fn date_index(date: &[u8], midnight: bool) -> Option<u32> {
    let mut year = decimal(date.get(..4)?)?;
    if let [_, _, _, _, b'-', b'W', week1, week2, rest @ ..]
    | [_, _, _, _, b'W', week1, week2, rest @ ..] = date
    {
        let day = match rest.strip_prefix(b"-").unwrap_or(rest) {
            [] => 1,
            [digit @ b'1'..=b'7'] => u32::from(digit - b'0'),
            _ => return None,
        };
        let week = decimal(&[*week1, *week2])?;
        if year == 0 || week == 0 {
            return None;
        }
        let monday = week_one(year) + (week - 1) * 7;
        let index = monday + day - 1 + u32::from(midnight);
        return (monday < week_one(year + 1) && index < days_before(10_000)).then_some(index);
    }

    let (_, mut month, mut day) = calendar_components(date)?;
    let month_length = *month_lengths(year).get(month as usize)?;
    if midnight && day <= month_length {
        day += 1;
        if day > month_length {
            month += 1;
            day = 1;
            if month == 13 {
                month = 1;
                year += 1;
            }
        }
    }
    let months = month_lengths(year);
    let month = month as usize;
    if !(1..=9999).contains(&year) || !(1..=*months.get(month)?).contains(&day) {
        return None;
    }
    let days_in_earlier_months: u32 = months[..month].iter().sum();
    Some(days_before(year) + days_in_earlier_months + day - 1)
}

fn calendar_components(date: &[u8]) -> Option<(u32, u32, u32)> {
    match date {
        [year @ .., b'-', a, b, b'-', c, d] | [year @ .., a, b, c, d] if year.len() == 4 => {
            Some((decimal(year)?, decimal(&[*a, *b])?, decimal(&[*c, *d])?))
        }
        _ => None,
    }
}

fn date_end(text: &[u8]) -> Option<usize> {
    Some(match text.get(4..6)? {
        // In the ambiguous extended week-date form, Python treats '-' at byte 8 as the time separator.
        b"-W" if text.get(8) == Some(&b'-') && !text.get(10).is_some_and(u8::is_ascii_digit) => 10,
        b"-W" => 8,
        [b'-', _] => 10,
        [b'W', _] => {
            let end = 7 + text
                .get(7..)?
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if end < 9 {
                end
            } else if end % 2 == 0 {
                7
            } else {
                8
            }
        }
        _ => 8,
    })
}

struct Time {
    hour: u32,
    minute: u32,
    second: u32,
    microsecond: u32,
}

impl Time {
    fn seconds(&self) -> u32 {
        self.hour * 3600 + self.minute * 60 + self.second
    }

    fn micros(&self) -> i64 {
        i64::from(self.seconds()) * MICROS_PER_SECOND + i64::from(self.microsecond)
    }
}

fn parse_time(mut text: &[u8], clock: bool) -> Option<Time> {
    let mut components = [0; 3];
    let mut colons = false;
    let mut microsecond = 0;
    for (index, component) in components.iter_mut().enumerate() {
        *component = decimal(text.get(..2)?)?;
        text = &text[2..];
        match text {
            [] => break,
            // CPython treats a single byte at the end of the clock as a separator.
            [last] if clock || *last == 0 => break,
            [_] => return None,
            [_, ..] if index == 2 => {
                let fraction = match text {
                    [b'.' | b',', fraction @ ..] => fraction,
                    fraction if !colons => fraction,
                    _ => return None,
                };
                let (micros, rest) = fraction.split_at(fraction.len().min(6));
                if !clock
                    && rest
                        .iter()
                        .find(|byte| !byte.is_ascii_digit())
                        .is_some_and(|byte| *byte != 0)
                {
                    return None;
                }
                microsecond = decimal(micros)? * 10_u32.pow(6 - micros.len() as u32);
            }
            _ => {
                if index == 0 {
                    colons = text.starts_with(b":");
                }
                if colons {
                    text = text.strip_prefix(b":")?;
                }
            }
        }
    }
    let [hour, minute, second] = components;
    Some(Time {
        hour,
        minute,
        second,
        microsecond,
    })
}

fn decimal(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0, |sum, byte| {
        byte.is_ascii_digit()
            .then(|| sum * 10 + u32::from(byte - b'0'))
    })
}

fn month_lengths(year: u32) -> [u32; 13] {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    [
        0,
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn days_before(year: u32) -> u32 {
    let completed = year - 1;
    365 * completed + completed / 4 - completed / 100 + completed / 400
}

fn week_one(year: u32) -> u32 {
    let jan_fourth = days_before(year) + 3;
    jan_fourth - jan_fourth % 7
}
