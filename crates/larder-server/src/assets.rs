//! Site assets (WASM bundle, JS glue, CSS, public files) embedded in the binary.
//!
//! `cargo leptos build` writes them to `target/site` before compiling this
//! crate, and `rust-embed` includes that folder in release builds. Debug builds
//! read the folder from disk at runtime, so `cargo leptos watch` picks up
//! changes without a rebuild.

use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use rust_embed::Embed;

/// Base name of the WASM bundle, its JS glue and the stylesheet under `/pkg`.
/// Must match `output-name` in the workspace `Cargo.toml` and
/// `LEPTOS_OUTPUT_NAME` in `.cargo/config.toml`.
pub const OUTPUT_NAME: &str = "larder";

#[derive(Embed)]
#[folder = "../../target/site"]
struct SiteAssets;

/// Whether the WASM bundle is present. A plain `cargo build` embeds an empty
/// site; only `cargo leptos build` produces a binary whose pages hydrate.
pub fn has_bundle() -> bool {
    SiteAssets::get(&format!("pkg/{OUTPUT_NAME}.wasm")).is_some()
}

/// Serves an embedded asset by URL path.
///
/// Release builds also embed the `.br` and `.gz` copies that cargo-leptos
/// precompresses; the smallest one the browser accepts is sent. Each answer
/// carries an `ETag` so browsers revalidate instead of downloading again. File
/// names carry no content hash, so `Cache-Control: no-cache` keeps a new
/// release from being masked by a cached old bundle.
pub async fn serve_asset(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.split('/').any(|segment| segment == "..") || path.contains('\\') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(original) = SiteAssets::get(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let content_type = HeaderValue::from_str(original.metadata.mimetype())
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));

    let accept_encoding = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let (file, encoding) = PRECOMPRESSED
        .iter()
        .filter(|(_, encoding)| accepts_encoding(accept_encoding, encoding))
        .find_map(|(suffix, encoding)| {
            SiteAssets::get(&format!("{path}{suffix}")).map(|file| (file, Some(*encoding)))
        })
        .unwrap_or((original, None));

    let etag = etag(&file.metadata.sha256_hash());
    let etag = HeaderValue::from_str(&etag).expect("hex digits in quotes are a valid header value");
    let mut response = if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|value| value == etag)
    {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut response = file.data.into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
        if let Some(encoding) = encoding {
            response
                .headers_mut()
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
        }
        response
    };
    let response_headers = response.headers_mut();
    response_headers.insert(header::ETAG, etag);
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response_headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    response
}

/// Precompressed variants, best first: file suffix and `Content-Encoding`.
const PRECOMPRESSED: [(&str, &str); 2] = [(".br", "br"), (".gz", "gzip")];

/// Whether an `Accept-Encoding` header value allows `encoding` (listed and not
/// `q=0`).
fn accepts_encoding(header: &str, encoding: &str) -> bool {
    header.split(',').any(|item| {
        let mut parts = item.split(';').map(str::trim);
        parts.next() == Some(encoding) && !parts.any(is_zero_quality)
    })
}

/// Whether a parameter is a zero quality (`q=0`, `q=0.000`), which means "not
/// acceptable".
fn is_zero_quality(param: &str) -> bool {
    param
        .strip_prefix("q=")
        .and_then(|q| q.parse::<f32>().ok())
        .is_some_and(|q| q <= 0.0)
}

/// Strong `ETag` value: the file's SHA-256 in hex, quoted.
fn etag(hash: &[u8; 32]) -> String {
    use std::fmt::Write;

    let mut tag = String::with_capacity(66);
    tag.push('"');
    for byte in hash {
        write!(tag, "{byte:02x}").expect("writing to a String cannot fail");
    }
    tag.push('"');
    tag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_encoding_is_parsed() {
        assert!(
            accepts_encoding("gzip, deflate, br, zstd", "br"),
            "br is listed"
        );
        assert!(
            accepts_encoding("br;q=0.5", "br"),
            "a non-zero quality allows it"
        );
        assert!(!accepts_encoding("gzip, br;q=0", "br"), "q=0 forbids br");
        assert!(
            !accepts_encoding("gzip, br;q=0.000", "br"),
            "q=0.000 forbids br"
        );
        assert!(!accepts_encoding("brotli", "br"), "only exact tokens count");
        assert!(
            !accepts_encoding("", "gzip"),
            "an empty header allows nothing"
        );
    }

    #[test]
    fn etag_is_quoted_hex() {
        let mut hash = [0_u8; 32];
        hash[0] = 0xab;
        let tag = etag(&hash);
        assert_eq!(tag.len(), 66, "two quotes and 64 hex digits: {tag}");
        assert!(tag.starts_with("\"ab00"), "unexpected tag {tag}");
    }
}
