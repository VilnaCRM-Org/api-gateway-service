//! A parser for the RFC 3339 times that the User service writes, as whole microseconds since 1970.
//!
//! The parser takes `YYYY-MM-DDTHH:MM:SS`, an optional fraction of a second, and `Z` or a numeric
//! offset `+HH:MM` or `-HH:MM`; the `T` may also be a space, as PHP writes it. A time before 1970
//! is refused.

/// The microseconds from the Unix epoch to the instant of `text`; none for text that is not an
/// RFC 3339 time of 1970 or later.
pub(super) fn micros_since_epoch(text: &str) -> Option<u64> {
    let (date, rest) = text.split_once(['T', 't', ' '])?;
    let days = days_since_epoch(date)?;
    let (clock, offset) = split_offset(rest)?;
    let (seconds, micros) = clock_micros(clock)?;
    let local = days
        .checked_mul(86_400)?
        .checked_add(seconds)?
        .checked_sub(offset)?;
    let whole = u64::try_from(local).ok()?;
    whole.checked_mul(1_000_000)?.checked_add(micros)
}

/// The date `YYYY-MM-DD` as days since 1970-01-01, in the proleptic Gregorian calendar.
fn days_since_epoch(date: &str) -> Option<i64> {
    let (year, month, day) = civil_date(date)?;
    // The shifted year starts in March, so the leap day is the last day of the year.
    let shifted = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let year_of_era = shifted.rem_euclid(400);
    let in_era = day_of_era(year_of_era, day_of_year(month, day)?)?;
    shifted
        .div_euclid(400)
        .checked_mul(146_097)?
        .checked_add(in_era)?
        .checked_sub(719_468)
}

/// The day of the year counted from the first of March.
fn day_of_year(month: i64, day: i64) -> Option<i64> {
    let month_index = month.checked_add(9)?.rem_euclid(12);
    153_i64
        .checked_mul(month_index)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)
}

/// The day of the 400-year era.
fn day_of_era(year_of_era: i64, day_of_year: i64) -> Option<i64> {
    year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?
        .checked_add(day_of_year)
}

/// The year, month and day of `YYYY-MM-DD`; none when the day does not exist.
fn civil_date(date: &str) -> Option<(i64, i64, i64)> {
    let mut parts = date.split('-');
    let year: i64 = number(parts.next()?, 4)?;
    let month: i64 = number(parts.next()?, 2)?;
    let day: i64 = number(parts.next()?, 2)?;
    let exists = parts.next().is_none()
        && (1..=12).contains(&month)
        && (1..=days_in(year, month)).contains(&day);
    exists.then_some((year, month, day))
}

/// The number of days of `month` in `year`.
const fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if year.rem_euclid(4) == 0
            && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0) =>
        {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The clock text without its offset, and the offset in seconds east of UTC.
fn split_offset(rest: &str) -> Option<(&str, i64)> {
    if let Some(clock) = rest.strip_suffix(['Z', 'z']) {
        return Some((clock, 0));
    }
    let at = rest.rfind(['+', '-'])?;
    let (clock, sign_and_offset) = rest.split_at(at);
    let sign: i64 = if sign_and_offset.starts_with('-') {
        -1
    } else {
        1
    };
    let (hours, minutes) = sign_and_offset.get(1..)?.split_once(':')?;
    let hours: i64 = number(hours, 2)?;
    let minutes: i64 = number(minutes, 2)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let seconds = seconds_of(hours, minutes, 0)?;
    Some((clock, seconds.checked_mul(sign)?))
}

/// The seconds of `hours`, `minutes` and `seconds`.
fn seconds_of(hours: i64, minutes: i64, seconds: i64) -> Option<i64> {
    hours
        .checked_mul(3_600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)
}

/// The clock `HH:MM:SS[.fraction]` as the seconds of the day and the microseconds of the second.
fn clock_micros(clock: &str) -> Option<(i64, u64)> {
    let (whole, fraction) = match clock.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (clock, None),
    };
    let mut parts = whole.split(':');
    let hours: i64 = number(parts.next()?, 2)?;
    let minutes: i64 = number(parts.next()?, 2)?;
    let seconds: i64 = number(parts.next()?, 2)?;
    if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 60 {
        return None;
    }
    let micros = fraction.map_or(Some(0), micros_of_fraction)?;
    Some((seconds_of(hours, minutes, seconds)?, micros))
}

/// The microseconds of a fraction of a second written as digits; digits beyond the sixth are cut.
fn micros_of_fraction(fraction: &str) -> Option<u64> {
    if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits: String = fraction.chars().chain("000000".chars()).take(6).collect();
    digits.parse().ok()
}

/// The unsigned number written with exactly `width` digits.
fn number<T: std::str::FromStr>(text: &str, width: usize) -> Option<T> {
    if text.len() != width || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests;
