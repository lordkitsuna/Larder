//! HTTP details of downloads (D-019): `Range` (RFC 9110 §14), conditional
//! requests and `Content-Disposition` names (RFC 6266, RFC 8187).

use std::ops::Range;

/// What a `Range` header asks of a representation of `size` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeRequest {
    /// No range, or one we answer with the whole file (several ranges,
    /// malformed ranges, units other than bytes).
    Full,
    /// One satisfiable range, end exclusive.
    Partial(Range<u64>),
    /// Starts at or past the end: 416.
    Unsatisfiable,
}

/// Reads a `Range` header. Only single byte ranges are served partially;
/// RFC 9110 lets a server ignore the rest and send everything.
pub fn parse_range(header: Option<&str>, size: u64) -> RangeRequest {
    let Some(specs) = header.and_then(|value| value.trim().strip_prefix("bytes=")) else {
        return RangeRequest::Full;
    };
    if specs.contains(',') {
        return RangeRequest::Full;
    }
    let Some((first, last)) = specs.trim().split_once('-') else {
        return RangeRequest::Full;
    };
    let number = |text: &str| -> Option<u64> {
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    match (first.is_empty(), number(first), number(last)) {
        // `-n`: the last n bytes.
        (true, _, Some(suffix)) => {
            if suffix == 0 || size == 0 {
                RangeRequest::Unsatisfiable
            } else {
                RangeRequest::Partial(size.saturating_sub(suffix)..size)
            }
        }
        // `a-` and `a-b`.
        (false, Some(start), end) if last.is_empty() || end.is_some() => {
            if end.is_some_and(|end| end < start) {
                return RangeRequest::Full;
            }
            if start >= size {
                return RangeRequest::Unsatisfiable;
            }
            let end = end.map_or(size, |end| end.saturating_add(1).min(size));
            RangeRequest::Partial(start..end)
        }
        _ => RangeRequest::Full,
    }
}

/// Whether an `If-None-Match` header matches `etag` (weak comparison).
pub fn none_match(header: Option<&str>, etag: &str) -> bool {
    header.is_some_and(|value| {
        value.split(',').map(str::trim).any(|tag| {
            tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag.trim_start_matches("W/")
        })
    })
}

/// Whether a `Range` may be honoured given `If-Range`: only if it is absent or
/// names the current strong `etag`. Dates are not accepted: a file can change
/// twice within a second.
pub fn range_allowed(if_range: Option<&str>, etag: &str) -> bool {
    if_range.is_none_or(|value| value.trim() == etag)
}

/// `attachment` with the name for every browser: an ASCII fallback in
/// `filename` and the exact UTF-8 name in `filename*`.
pub fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|character| match character {
            ' '..='~' if character != '"' && character != '\\' => character,
            _ => '_',
        })
        .collect();
    let mut encoded = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        let parse = |header: &str| parse_range(Some(header), 1000);
        assert_eq!(parse_range(None, 1000), RangeRequest::Full);
        assert_eq!(parse("bytes=0-99"), RangeRequest::Partial(0..100));
        assert_eq!(parse("bytes=500-"), RangeRequest::Partial(500..1000));
        assert_eq!(
            parse("bytes=900-5000"),
            RangeRequest::Partial(900..1000),
            "end clamped"
        );
        assert_eq!(parse("bytes=-100"), RangeRequest::Partial(900..1000));
        assert_eq!(
            parse("bytes=-5000"),
            RangeRequest::Partial(0..1000),
            "suffix longer than the file"
        );
        assert_eq!(parse("bytes=999-999"), RangeRequest::Partial(999..1000));
        assert_eq!(parse("bytes=1000-"), RangeRequest::Unsatisfiable);
        assert_eq!(parse("bytes=-0"), RangeRequest::Unsatisfiable);
        assert_eq!(parse("bytes=0-1,5-6"), RangeRequest::Full, "several ranges");
        assert_eq!(parse("bytes=5-1"), RangeRequest::Full, "invalid: ignored");
        assert_eq!(parse("bytes=a-1"), RangeRequest::Full);
        assert_eq!(parse("bytes=+1-2"), RangeRequest::Full);
        assert_eq!(parse("items=0-1"), RangeRequest::Full);
        assert_eq!(
            parse_range(Some("bytes=0-"), 0),
            RangeRequest::Unsatisfiable
        );
    }

    #[test]
    fn conditions() {
        let etag = "\"abc\"";
        assert!(none_match(Some("\"abc\""), etag));
        assert!(none_match(Some("W/\"abc\", \"x\""), etag));
        assert!(none_match(Some("*"), etag));
        assert!(!none_match(Some("\"abd\""), etag));
        assert!(!none_match(None, etag));
        assert!(range_allowed(None, etag));
        assert!(range_allowed(Some("\"abc\""), etag));
        assert!(
            !range_allowed(Some("W/\"abc\""), etag),
            "If-Range needs a strong match"
        );
        assert!(!range_allowed(Some("Sat, 20 Dec 2025 00:00:00 GMT"), etag));
    }

    #[test]
    fn dispositions() {
        assert_eq!(
            content_disposition("report.pdf"),
            "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf"
        );
        assert_eq!(
            content_disposition("Grüße \"1\".txt"),
            "attachment; filename=\"Gr__e _1_.txt\"; filename*=UTF-8''Gr%C3%BC%C3%9Fe%20%221%22.txt"
        );
    }
}
