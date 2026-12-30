//! Formatting shared by the server render and the browser, so both produce the
//! same text (no hydration mismatches): times relative to a `now` sent by the
//! server, and links to folders.

use std::fmt::Write;

/// "just now", "5 minutes ago", "3 hours ago", "2 days ago", or the date for
/// anything older than 30 days. Times are seconds since 1970.
pub fn relative_time(now: i64, then: i64) -> String {
    let seconds = (now - then).max(0);
    let plural = |count: i64, unit: &str| {
        if count == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{count} {unit}s ago")
        }
    };
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => plural(seconds / 60, "minute"),
        3_600..86_400 => plural(seconds / 3_600, "hour"),
        86_400..2_592_000 => plural(seconds / 86_400, "day"),
        _ => utc_date_time(then)[..10].to_owned(),
    }
}

/// `YYYY-MM-DD HH:MM UTC` for seconds since 1970.
pub fn utc_date_time(time: i64) -> String {
    let days = time.div_euclid(86_400);
    let seconds = time.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds / 3_600,
        seconds % 3_600 / 60
    )
}

/// `Monday, 21 December 2026` (UTC) for seconds since 1970 (D-061).
pub fn utc_day(time: i64) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    const MONTHS: [&str; 12] = [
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
    let days = time.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = WEEKDAYS[usize::try_from(days.rem_euclid(7)).unwrap_or_default()];
    let month = MONTHS[usize::try_from(month - 1).unwrap_or_default()];
    format!("{weekday}, {day} {month} {year}")
}

/// `14:05` (UTC) for seconds since 1970.
pub fn utc_clock(time: i64) -> String {
    let seconds = time.rem_euclid(86_400);
    format!("{:02}:{:02}", seconds / 3_600, seconds % 3_600 / 60)
}

/// The start of the UTC day `YYYY-MM-DD`, in seconds since 1970.
#[cfg(any(feature = "ssr", test))]
pub fn day_start(date: &str) -> Option<i64> {
    let mut parts = date.trim().splitn(3, '-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1..=9999).contains(&year) {
        return None;
    }
    // Howard Hinnant's `days_from_civil`.
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    // Days past the month's end (31 February) are refused.
    (civil_from_days(days).2 == day).then_some(days * 86_400)
}

/// Gregorian date of a day count since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A size in bytes for people: "512 B", "293.0 KiB", "4.0 MiB", "1.5 GiB".
pub fn format_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[expect(clippy::cast_precision_loss, reason = "one decimal is shown")]
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // 1023.95 and above would show as "1024.0": that is the next unit.
    while value >= 1023.95 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Bytes in `text`, a size as an admin types it: a number (decimals
/// allowed) and a unit, B, KiB, MiB, GiB or TiB, also written KB, MB, GB or
/// TB, meaning the same binary units `format_size` shows (D-047). Empty text
/// is `Ok(None)`: no quota.
#[cfg(any(feature = "ssr", test))]
pub fn parse_size(text: &str) -> Result<Option<i64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let split = text
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let invalid = || "Enter a size such as 10 GiB, or nothing for no quota.".to_owned();
    let number: f64 = number.parse().map_err(|_| invalid())?;
    let power = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        _ => return Err(invalid()),
    };
    let bytes = (number * 1024_f64.powi(power)).round();
    if !(0.0..9.0e18).contains(&bytes) {
        return Err(invalid());
    }
    #[expect(clippy::cast_possible_truncation, reason = "checked to fit above")]
    Ok(Some(bytes as i64))
}

/// Link to a folder of a library. The path goes in the query string (`p`),
/// which the server and the browser decode the same way (D-016).
pub fn folder_href(library_id: &str, path: &str) -> String {
    if path.is_empty() || path == "/" {
        return format!("/library/{library_id}");
    }
    let mut href = format!("/library/{library_id}?p=");
    push_query_value(&mut href, path);
    href
}

/// Link that downloads the file at `path` (D-019).
pub fn download_href(library_id: &str, path: &str) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/download?path=");
    push_query_value(&mut href, path);
    href
}

/// Where the document at `path` downloads converted from; the format
/// (`md`, `html`) goes on the end as `&format=` (D-084).
#[must_use]
pub fn export_href(library_id: &str, path: &str) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/export?path=");
    push_query_value(&mut href, path);
    href
}

/// Where the pictures inside `version` of the document at `path` load from:
/// a picture's part name (such as `Pictures/a.png`) goes on the end
/// (D-081). A version never changes, so the browser may keep them.
pub fn picture_base(library_id: &str, path: &str, version: i64) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/picture?path=");
    push_query_value(&mut href, path);
    write!(href, "&version={version}&part=").expect("writing to a String cannot fail");
    href
}

/// The thumbnail of the image at `path`, `pixels` (64 or 256) on its longer
/// side. The modification time makes a changed file a new URL, so the
/// browser's cached copy is never stale (D-030).
pub fn thumbnail_href(library_id: &str, path: &str, pixels: u32, changed_at: i64) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/thumbnail?path=");
    push_query_value(&mut href, path);
    href.push_str(&format!("&size={pixels}&t={changed_at}"));
    href
}

/// The page that shows the file at `path`.
pub fn file_href(library_id: &str, path: &str) -> String {
    let mut href = format!("/library/{library_id}/file?p=");
    push_query_value(&mut href, path);
    href
}

/// The file at `path` served inline for its preview (D-028).
pub fn view_href(library_id: &str, path: &str) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/view?path=");
    push_query_value(&mut href, path);
    href
}

/// The page of the share link `token` at `path` inside it (D-035).
pub fn link_page_href(token: &str, path: &str) -> String {
    let mut href = format!("/d/{token}");
    if path != "/" && !path.is_empty() {
        href.push_str("?p=");
        push_query_value(&mut href, path);
    }
    href
}

/// The file at `path` inside the share link `token`: `what` is
/// `download` or `view`.
pub fn link_file_href(token: &str, path: &str, what: &str) -> String {
    let mut href = format!("/api/v1/links/{token}/{what}?path=");
    push_query_value(&mut href, path);
    href
}

/// Where a file called `name` is uploaded through the link `token`: into
/// the folder `path` inside it (D-060), or its own folder when `/`
/// (D-037).
pub fn link_upload_href(token: &str, path: &str, name: &str) -> String {
    let mut href = format!("/api/v1/links/{token}/upload?name=");
    push_query_value(&mut href, name);
    if path != "/" {
        href.push_str("&path=");
        push_query_value(&mut href, path);
    }
    href
}

/// A zip of the folder at `path` inside the share link `token`.
pub fn link_zip_href(token: &str, path: &str) -> String {
    let mut href = format!("/api/v1/links/{token}/zip?path=");
    push_query_value(&mut href, path);
    href
}

/// Link that downloads the earlier version `version` of the file at `path`.
pub fn version_download_href(library_id: &str, path: &str, version: i64) -> String {
    format!("{}&version={version}", download_href(library_id, path))
}

/// The history page of the file at `path`.
pub fn history_href(library_id: &str, path: &str) -> String {
    let mut href = format!("/library/{library_id}/history?p=");
    push_query_value(&mut href, path);
    href
}

/// The library's list of changes; with `before`, the page of changes before it.
pub fn changes_href(library_id: &str, before: Option<i64>) -> String {
    match before {
        None => format!("/library/{library_id}/changes"),
        Some(seq) => format!("/library/{library_id}/changes?before={seq}"),
    }
}

/// The library's changes up to the day `date` and with entries named like
/// `name` (empty for any), before change `before` (D-061).
pub fn filtered_changes_href(
    library_id: &str,
    before: Option<i64>,
    date: &str,
    name: &str,
) -> String {
    let mut href = changes_href(library_id, before);
    let mut separator = if before.is_some() { '&' } else { '?' };
    for (key, value) in [("date", date), ("q", name)] {
        if !value.is_empty() {
            href.push(separator);
            href.push_str(key);
            href.push('=');
            push_query_value(&mut href, value);
            separator = '&';
        }
    }
    href
}

/// The folder at `path` as it was after change `at`.
pub fn snapshot_href(library_id: &str, at: i64, path: &str) -> String {
    let mut href = format!("/library/{library_id}/snapshot?at={at}&p=");
    push_query_value(&mut href, if path.is_empty() { "/" } else { path });
    href
}

/// Link that downloads the file at `path` as it was after change `at`.
pub fn snapshot_download_href(library_id: &str, path: &str, at: i64) -> String {
    format!("{}&at={at}", download_href(library_id, path))
}

/// Link that downloads the entry `name` of the folder `parent` as a zip.
pub fn zip_href(library_id: &str, parent: &str, name: &str) -> String {
    let mut href = format!("/api/v1/libraries/{library_id}/zip?path=");
    push_query_value(&mut href, parent);
    href.push_str("&names=");
    push_query_value(&mut href, name);
    href
}

/// Percent-encodes everything but unreserved characters and `/`.
pub(crate) fn push_query_value(href: &mut String, value: &str) {
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            href.push(char::from(byte));
        } else {
            write!(href, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
}

/// `parent` with `name` appended (`/` is the root).
pub fn join_path(parent: &str, name: &str) -> String {
    format!("{}/{name}", parent.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {

    #[test]
    fn days_are_named_and_parsed() {
        assert_eq!(utc_day(0), "Thursday, 1 January 1970");
        assert_eq!(utc_day(1_797_860_612), "Monday, 21 December 2026");
        assert_eq!(utc_clock(1_797_860_612), "13:43");
        assert_eq!(day_start("1970-01-01"), Some(0));
        assert_eq!(day_start("2026-12-21"), Some(1_797_811_200));
        assert_eq!(day_start("2024-02-29"), Some(1_709_164_800));
        assert_eq!(day_start("2023-02-29"), None);
        assert_eq!(day_start("2026-13-01"), None);
        assert_eq!(day_start("yesterday"), None);
        assert_eq!(
            filtered_changes_href("L", Some(7), "2026-12-21", "a b"),
            "/library/L/changes?before=7&date=2026-12-21&q=a%20b"
        );
        assert_eq!(
            filtered_changes_href("L", None, "", ""),
            "/library/L/changes"
        );
    }

    #[test]
    fn picture_links_encode_the_path() {
        assert_eq!(
            super::picture_base("L", "/a b&c#d/é.odt", 7),
            "/api/v1/libraries/L/picture?path=/a%20b%26c%23d/%C3%A9.odt&version=7&part="
        );
    }

    #[test]
    fn sizes_parse_in_binary_units() {
        use super::parse_size;
        assert_eq!(parse_size(""), Ok(None));
        assert_eq!(parse_size("512"), Ok(Some(512)));
        assert_eq!(parse_size("10 GiB"), Ok(Some(10 << 30)));
        assert_eq!(parse_size("10gb"), Ok(Some(10 << 30)));
        assert_eq!(parse_size("1.5 MiB"), Ok(Some(3 << 19)));
        assert!(parse_size("ten GiB").is_err());
        assert!(parse_size("10 PB").is_err());
        assert!(parse_size("99999999 TiB").is_err());
    }

    use super::*;

    #[test]
    fn relative_times() {
        let now = 1_000_000_000;
        assert_eq!(relative_time(now, now - 5), "just now");
        assert_eq!(relative_time(now, now + 5), "just now", "clock skew");
        assert_eq!(relative_time(now, now - 60), "1 minute ago");
        assert_eq!(relative_time(now, now - 7_200), "2 hours ago");
        assert_eq!(relative_time(now, now - 86_400 * 3), "3 days ago");
        assert_eq!(relative_time(now, now - 86_400 * 40), "2001-07-31");
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_date_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_date_time(1_798_675_200 + 3_661), "2026-12-31 01:01 UTC");
        assert_eq!(
            utc_date_time(951_782_400),
            "2000-02-29 00:00 UTC",
            "leap day"
        );
    }

    #[test]
    fn download_links() {
        assert_eq!(
            download_href("L", "/a b/c&d.txt"),
            "/api/v1/libraries/L/download?path=/a%20b/c%26d.txt"
        );
        assert_eq!(
            zip_href("L", "/x", "100% done"),
            "/api/v1/libraries/L/zip?path=/x&names=100%25%20done"
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(300_000), "293.0 KiB");
        assert_eq!(format_size(4 * 1024 * 1024), "4.0 MiB");
        assert_eq!(format_size(1_610_612_736), "1.5 GiB");
        // Just under a unit rounds up into it, not to "1024.0".
        assert_eq!(format_size(1_048_575), "1.0 MiB");
        assert_eq!(format_size((1 << 30) - 1), "1.0 GiB");
        assert_eq!(format_size(1_048_524), "1023.9 KiB");
    }

    #[test]
    fn folder_links_escape_names() {
        assert_eq!(folder_href("id", "/"), "/library/id");
        assert_eq!(
            folder_href("id", "/a b/100%/x?#&+"),
            "/library/id?p=/a%20b/100%25/x%3F%23%26%2B"
        );
        assert_eq!(folder_href("id", "/日"), "/library/id?p=/%E6%97%A5");
        assert_eq!(join_path("/", "a"), "/a");
        assert_eq!(join_path("/a", "b"), "/a/b");
    }
}
