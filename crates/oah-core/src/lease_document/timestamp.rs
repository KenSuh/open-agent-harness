pub(super) fn valid(text: &[u8]) -> bool {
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
    check(text).is_some()
}

fn check(text: &[u8]) -> Option<()> {
    let year = decimal(text.get(..4)?)?;
    let date_end = date_end(text)?;
    let separator_width = match *text.get(date_end)? {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let time = text.get(date_end + separator_width..)?;
    let offset_at = time.iter().position(|byte| matches!(byte, b'+' | b'-'))?;
    let clock = parse_time(&time[..offset_at], true)?;
    let offset = parse_time(&time[offset_at + 1..], false)?;
    let midnight =
        clock.hour == 24 && clock.minute == 0 && clock.second == 0 && clock.fraction_zero;
    if offset.hour * 3600 + offset.minute * 60 + offset.second >= 24 * 3600
        || !midnight && (clock.hour >= 24 || clock.minute >= 60 || clock.second >= 60)
    {
        return None;
    }

    let date = &text[..date_end];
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
        return (monday < week_one(year + 1)
            && monday + day - 1 + u32::from(midnight) < days_before(10_000))
        .then_some(());
    }

    let (mut month, mut day) = match date {
        [_, _, _, _, b'-', a, b, b'-', c, d] | [_, _, _, _, a, b, c, d] => {
            (decimal(&[*a, *b])?, decimal(&[*c, *d])?)
        }
        _ => return None,
    };
    let mut year = year;
    if midnight && day <= month_days(year, month)? {
        day += 1;
        if day > month_days(year, month)? {
            month += 1;
            day = 1;
            if month == 13 {
                month = 1;
                year += 1;
            }
        }
    }
    ((1..=9999).contains(&year) && (1..=month_days(year, month)?).contains(&day)).then_some(())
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
    fraction_zero: bool,
}

fn parse_time(mut text: &[u8], clock: bool) -> Option<Time> {
    let mut components = [0; 3];
    let mut colons = false;
    let mut fraction_zero = true;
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
                let remainder = rest.iter().find(|byte| !byte.is_ascii_digit());
                if !micros.iter().all(u8::is_ascii_digit)
                    || !clock && remainder.is_some_and(|byte| *byte != 0)
                {
                    return None;
                }
                fraction_zero = micros.iter().all(|byte| *byte == b'0');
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
        fraction_zero,
    })
}

fn decimal(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0, |sum, byte| {
        byte.is_ascii_digit()
            .then(|| sum * 10 + u32::from(byte - b'0'))
    })
}

fn month_days(year: u32, month: u32) -> Option<u32> {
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
    .get(month as usize)
    .copied()
}

fn days_before(year: u32) -> u32 {
    let completed = year - 1;
    365 * completed + completed / 4 - completed / 100 + completed / 400
}

fn week_one(year: u32) -> u32 {
    let jan_fourth = days_before(year) + 3;
    jan_fourth - jan_fourth % 7
}
