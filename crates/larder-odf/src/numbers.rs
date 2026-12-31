//! Numbers written as spreadsheets show them: rounded as Excel and
//! LibreOffice round, in fixed or scientific notation, and days counted
//! in the proleptic Gregorian calendar. Shared by the preview of Excel
//! workbooks and OpenDocument's number formats.

/// `value` as General shows it: up to ten significant digits, without
/// trailing zeros; very large and small values in scientific notation.
pub(crate) fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let size = value.abs();
    if !(1e-9..1e11).contains(&size) {
        return trimmed_scientific(value);
    }
    let whole_digits = format!("{:.0}", size.trunc()).len();
    let decimals = if size < 1.0 {
        10
    } else {
        10usize.saturating_sub(whole_digits)
    };
    let shown = trim_zeros(rounded(size, decimals));
    if value < 0.0 && shown != "0" {
        format!("-{shown}")
    } else {
        shown
    }
}

/// `text` without the zeros ending its decimals, nor a lone point.
pub(crate) fn trim_zeros(text: String) -> String {
    if !text.contains('.') {
        return text;
    }
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `value` in scientific notation, its decimals trimmed: `1.5E+12`.
pub(crate) fn trimmed_scientific(value: f64) -> String {
    let shown = scientific(value, 5);
    match shown.split_once('E') {
        Some((mantissa, exponent)) => format!("{}E{exponent}", trim_zeros(mantissa.to_owned())),
        None => shown,
    }
}

/// `value` in scientific notation with `decimals` decimals: `1.23E+04`.
pub(crate) fn scientific(value: f64, decimals: usize) -> String {
    let shown = format!("{value:.decimals$e}");
    let Some((mantissa, exponent)) = shown.split_once('e') else {
        return shown;
    };
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exponent),
    };
    format!("{mantissa}E{sign}{digits:0>2}")
}

/// `value` with `decimals` decimals, rounded half away from zero, its
/// thousands grouped if `thousands`.
pub(crate) fn fixed(value: f64, decimals: usize, thousands: bool) -> String {
    let shown = rounded(value.abs(), decimals);
    let (whole, fraction) = shown.split_once('.').unwrap_or((shown.as_str(), ""));
    let mut grouped = String::new();
    if thousands {
        for (index, digit) in whole.chars().enumerate() {
            if index > 0 && (whole.len() - index) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(digit);
        }
    } else {
        grouped.push_str(whole);
    }
    let negative = value < 0.0 && shown.chars().any(|c| matches!(c, '1'..='9'));
    let sign = if negative { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

/// `size` (not negative) with `decimals` decimals, as Excel rounds: to
/// its 15 significant digits first, then half away from zero, worked on
/// the decimal digits so `2.675` gives `2.68`.
pub(crate) fn rounded(size: f64, decimals: usize) -> String {
    let written = format!("{size:.14e}");
    let Some((mantissa, exponent)) = written.split_once('e') else {
        return format!("{size:.decimals$}");
    };
    let Ok(exponent) = exponent.parse::<i64>() else {
        return format!("{size:.decimals$}");
    };
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|digit| digit - b'0')
        .collect();
    // Where the point goes in `digits`, zeros put before them if the
    // number is below 1.
    let mut point = match usize::try_from(exponent + 1) {
        Ok(point) => point,
        Err(_) => {
            let zeros = usize::try_from(-(exponent + 1)).unwrap_or(0);
            let mut padded = vec![0; zeros];
            padded.extend(digits);
            digits = padded;
            0
        }
    };
    let keep = point + decimals;
    if digits.len() <= keep {
        digits.resize(keep + 1, 0);
    }
    let up = digits[keep] >= 5;
    digits.truncate(keep);
    if up {
        let mut index = keep;
        loop {
            if index == 0 {
                digits.insert(0, 1);
                point += 1;
                break;
            }
            index -= 1;
            if digits[index] == 9 {
                digits[index] = 0;
            } else {
                digits[index] += 1;
                break;
            }
        }
    }
    let text = |digits: &[u8]| -> String {
        digits
            .iter()
            .map(|digit| char::from(b'0' + digit))
            .collect()
    };
    let whole = text(&digits[..point]);
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    if decimals == 0 {
        whole.to_owned()
    } else {
        format!("{whole}.{}", text(&digits[point..]))
    }
}

/// `value`, a whole number, as an integer, if it is one that fits.
pub(crate) fn whole(value: f64) -> Option<i64> {
    // 2^53: past it, not every whole number is a distinct `f64`.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if value.fract() != 0.0 || value.abs() > EXACT {
        return None;
    }
    format!("{value:.0}").parse().ok()
}

/// A day of the proleptic Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDate {
    /// The year: 2024.
    pub year: i64,
    /// The month, from 1.
    pub month: i64,
    /// The day of the month, from 1.
    pub day: i64,
}

/// The days from 1970-01-01 to `year`-`month`-`day`.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The day `days` after 1970-01-01.
pub(crate) fn civil(days: i64) -> CivilDate {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    CivilDate {
        year: year_of_era + era * 400 + i64::from(month <= 2),
        month,
        day,
    }
}
