//! The upload API over HTTP against a real database. Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use larder_chunk::ChunkId;
use larder_core::Role;
use larder_db::Database;
use larder_server::Config;
use larder_service::ChunkWriter;
use larder_service::CookieScheme;
use larder_service::Services;
use larder_service::Thumbnails;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;
use tower::ServiceExt;

/// The app with user alice and her library "Files"; returns the router, a
/// session cookie, the library id and the temp store (keep it alive).
async fn setup(pool: PgPool) -> (Router, String, String, tempfile::TempDir) {
    let database = Database::from_pool(pool);
    let username = "alice".parse().expect("valid username");
    larder_service::create_user(&database, &username, "", "correct horse", Role::Member)
        .await
        .expect("the user can be created");
    let (token, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    let library = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created");
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    let services = Services {
        database,
        cookie_scheme: CookieScheme::Http,
        chunks: ChunkWriter::start(store),
        thumbnails: Thumbnails::open(dir.path()).expect("the thumbnail cache opens"),
        attempts: larder_service::Attempts::default(),
    };
    let cookie = format!("larder_session={}", token.to_cookie_value());
    (
        larder_server::router(&Config::default(), services),
        cookie,
        library.id.to_string(),
        dir,
    )
}

/// Sends a same-origin request; returns the status and the body as text.
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .expect("the request is valid");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("the router is infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body can be read");
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// Sends a same-origin request with extra headers; returns the status, the
/// response headers and the body.
async fn fetch(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    extra: &[(header::HeaderName, &str)],
) -> (StatusCode, header::HeaderMap, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::COOKIE, cookie);
    for (name, value) in extra {
        request = request.header(name, *value);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).expect("the request is valid"))
        .await
        .expect("the router is infallible");
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX)
        .await
        .expect("the body can be read");
    (parts.status, parts.headers, body.to_vec())
}

/// A commit's response, `{"size":…,"replaced":…,"version":…}`: the part
/// before the version, and the version.
fn committed(body: &str) -> (&str, i64) {
    let (fields, version) = body
        .split_once(r#","version":"#)
        .unwrap_or_else(|| panic!("a version in {body}"));
    let version = version
        .trim_end_matches('}')
        .parse::<i64>()
        .unwrap_or_else(|_| panic!("a numeric version in {body}"));
    (fields, version)
}

fn text(headers: &header::HeaderMap, name: header::HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

fn bytes(seed: &str, length: usize) -> Vec<u8> {
    let mut data = vec![0; length];
    blake3::Hasher::new()
        .update(seed.as_bytes())
        .finalize_xof()
        .fill(&mut data);
    data
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn chunks_are_negotiated_uploaded_and_committed(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let data = bytes("file", 300_000);
    let id = ChunkId::for_data(&data).to_string();
    let json = "application/json";
    let base = format!("/api/v1/libraries/{library}");

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/chunks/needed"),
        &cookie,
        json,
        format!(r#"{{"chunks":["{id}","{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, format!(r#"{{"needed":["{id}"]}}"#));

    let chunk_url = format!("{base}/chunks/{id}");
    let octets = "application/octet-stream";
    let (status, body) = send(
        &app,
        Method::PUT,
        &chunk_url,
        &cookie,
        octets,
        bytes("other", 300_000),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "wrong bytes for the id: {body}"
    );
    let (status, _) = send(
        &app,
        Method::PUT,
        &chunk_url,
        &cookie,
        octets,
        vec![0; 16 * 1024 * 1024 + 1],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "larger than any chunk"
    );
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("{base}/chunks/NOT-HEX"),
        &cookie,
        octets,
        data.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "malformed id");

    let commit = format!(r#"{{"path":"/report.pdf","chunks":["{id}"]}}"#).into_bytes();
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "not uploaded yet: {body}");

    let (status, body) = send(&app, Method::PUT, &chunk_url, &cookie, octets, data.clone()).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, body) = send(
        &app,
        Method::POST,
        &format!("{base}/chunks/needed"),
        &cookie,
        json,
        format!(r#"{{"chunks":["{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(
        body, r#"{"needed":[]}"#,
        "uploaded chunks are not needed again"
    );

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(committed(&body).0, r#"{"size":300000,"replaced":false"#);
    let (_, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit,
    )
    .await;
    assert_eq!(
        committed(&body).0,
        r#"{"size":300000,"replaced":true"#,
        "the same path again is a new version"
    );

    let (status, html) = send(
        &app,
        Method::GET,
        &format!("/library/{library}"),
        &cookie,
        "text/plain",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("report.pdf"), "the file is listed: {html}");
    assert!(html.contains("293.0 KiB"), "with its size: {html}");

    let folders = format!("{base}/folders");
    for _ in 0..2 {
        let (status, body) = send(
            &app,
            Method::POST,
            &folders,
            &cookie,
            json,
            br#"{"path":"/Photos/2026/May"}"#.to_vec(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "missing folders are created, existing ones kept: {body}"
        );
    }
    let (status, html) = send(
        &app,
        Method::GET,
        &format!("/library/{library}?p=/Photos/2026"),
        &cookie,
        "text/plain",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(">May<"), "the nested folder exists: {html}");
    let (status, body) = send(
        &app,
        Method::POST,
        &folders,
        &cookie,
        json,
        br#"{"path":"/report.pdf/inside"}"#.to_vec(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a file is in the way: {body}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn whole_files_can_be_streamed(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let data = bytes("stream", 9 * 1024 * 1024);
    let url = format!("/api/v1/libraries/{library}/upload?path=/big%20one.bin");
    let (status, body) = send(
        &app,
        Method::PUT,
        &url,
        &cookie,
        "application/octet-stream",
        data,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(committed(&body).0, r#"{"size":9437184,"replaced":false"#);

    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/"),
        &cookie,
        "application/octet-stream",
        vec![1, 2, 3],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "the root is a folder: {body}");
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/v1/libraries/00000000-0000-0000-0000-000000000000/upload?path=/x",
        &cookie,
        "application/octet-stream",
        vec![1],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown library");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn files_download_whole_in_ranges_and_as_zips(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let base = format!("/api/v1/libraries/{library}");
    let data = bytes("download", 20 * 1024 * 1024);
    let size = data.len();
    let octets = "application/octet-stream";
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("{base}/upload?path=/Docs/big%20file.bin"),
        &cookie,
        octets,
        data.clone(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "the folder does not exist yet: {body}"
    );
    send(
        &app,
        Method::POST,
        &format!("{base}/folders"),
        &cookie,
        "application/json",
        br#"{"path":"/Docs/Empty"}"#.to_vec(),
    )
    .await;
    for (path, content) in [
        ("/Docs/big%20file.bin", data.clone()),
        ("/Docs/a.txt", b"hello".to_vec()),
        ("/top.txt", Vec::new()),
    ] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &format!("{base}/upload?path={path}"),
            &cookie,
            octets,
            content,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }

    let url = format!("{base}/download?path=/Docs/big%20file.bin");
    let (status, headers, body) = fetch(&app, Method::GET, &url, &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body == data, "the whole file comes back");
    assert_eq!(text(&headers, header::CONTENT_LENGTH), size.to_string());
    assert_eq!(text(&headers, header::ACCEPT_RANGES), "bytes");
    assert_eq!(
        text(&headers, header::CONTENT_DISPOSITION),
        "attachment; filename=\"big file.bin\"; filename*=UTF-8''big%20file.bin"
    );
    let etag = text(&headers, header::ETAG).to_owned();
    assert_eq!(etag.len(), 66, "a quoted BLAKE3 hash: {etag}");

    let mib = 1024 * 1024;
    for (range, expected) in [
        ("bytes=1000-5000", 1000..5001),
        // Across several chunk boundaries.
        (
            &*format!("bytes={}-{}", 3 * mib + 7, 17 * mib),
            3 * mib + 7..17 * mib + 1,
        ),
        ("bytes=-10", size - 10..size),
        (&*format!("bytes={}-", size - 1), size - 1..size),
    ] {
        let (status, headers, body) =
            fetch(&app, Method::GET, &url, &cookie, &[(header::RANGE, range)]).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{range}");
        assert!(
            body == data[expected.clone()],
            "{range}: the requested bytes"
        );
        assert_eq!(
            text(&headers, header::CONTENT_RANGE),
            format!("bytes {}-{}/{size}", expected.start, expected.end - 1)
        );
        assert_eq!(
            text(&headers, header::CONTENT_LENGTH),
            expected.len().to_string()
        );
    }
    let (status, headers, _) = fetch(
        &app,
        Method::GET,
        &url,
        &cookie,
        &[(header::RANGE, &format!("bytes={size}-"))],
    )
    .await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        text(&headers, header::CONTENT_RANGE),
        format!("bytes */{size}")
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &url,
        &cookie,
        &[(header::RANGE, "bytes=0-1,5-6")],
    )
    .await;
    assert_eq!(
        (status, body.len()),
        (StatusCode::OK, size),
        "several ranges: the whole file"
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &url,
        &cookie,
        &[
            (header::RANGE, "bytes=0-1"),
            (header::IF_RANGE, "\"stale\""),
        ],
    )
    .await;
    assert_eq!(
        (status, body.len()),
        (StatusCode::OK, size),
        "changed since: the whole file"
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &url,
        &cookie,
        &[(header::RANGE, "bytes=0-1"), (header::IF_RANGE, &etag)],
    )
    .await;
    assert_eq!(
        (status, body.len()),
        (StatusCode::PARTIAL_CONTENT, 2),
        "unchanged: the range"
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &url,
        &cookie,
        &[(header::IF_NONE_MATCH, &etag)],
    )
    .await;
    assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
    let (status, headers, body) = fetch(&app, Method::HEAD, &url, &cookie, &[]).await;
    assert_eq!(
        (status, body.len()),
        (StatusCode::OK, 0),
        "HEAD has no body"
    );
    assert_eq!(text(&headers, header::CONTENT_LENGTH), size.to_string());

    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/top.txt"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!((status, body.len()), (StatusCode::OK, 0), "an empty file");
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/Docs"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a folder is downloaded as a zip"
    );
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/missing"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = fetch(&app, Method::GET, &url, "larder_session=forged", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The whole library, then one folder of it.
    let (status, headers, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}/zip?path=/"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&headers, header::CONTENT_TYPE), "application/zip");
    assert!(text(&headers, header::CONTENT_DISPOSITION).contains("filename=\"Files.zip\""));
    let entries = unzip(&body);
    assert_eq!(
        entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "Docs/",
            "Docs/Empty/",
            "Docs/a.txt",
            "Docs/big file.bin",
            "top.txt"
        ]
    );
    assert!(entries[3].1 == data, "the big file is intact");
    assert_eq!(entries[2].1, b"hello");
    let (status, headers, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}/zip?path=/Docs&names=a.txt/Empty"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&headers, header::CONTENT_DISPOSITION).contains("filename=\"Docs.zip\""));
    let names: Vec<String> = unzip(&body).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["Empty/", "a.txt"]);
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/zip?path=/Docs&names=nope"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The names and contents of a zip's entries, in order.
fn unzip(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("a valid zip");
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).expect("the entry can be read");
            let mut content = Vec::new();
            entry
                .read_to_end(&mut content)
                .expect("the entry's CRC matches");
            let name = entry.name().expect("the entry name is UTF-8").into_owned();
            (name, content)
        })
        .collect()
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn previews_are_served_inline_and_sandboxed(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    for name in ["photo.png", "page.html", "archive.zip", "paper.pdf"] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &format!("/api/v1/libraries/{library}/upload?path=/{name}"),
            &cookie,
            "application/octet-stream",
            b"<script>alert(1)</script>".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
    }
    let base = format!("/api/v1/libraries/{library}");
    for (name, media_type) in [
        ("photo.png", "image/png"),
        ("page.html", "text/plain; charset=utf-8"),
    ] {
        let (status, headers, body) = fetch(
            &app,
            Method::GET,
            &format!("{base}/view?path=/{name}"),
            &cookie,
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(body, b"<script>alert(1)</script>");
        assert_eq!(text(&headers, header::CONTENT_TYPE), media_type, "{name}");
        assert!(
            text(&headers, header::CONTENT_DISPOSITION).starts_with("inline; "),
            "{name}"
        );
        assert!(
            text(&headers, header::CONTENT_SECURITY_POLICY)
                .starts_with("sandbox; default-src 'none'"),
            "{name}"
        );
        assert_eq!(text(&headers, header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    }
    // PDFs go to the browser's own viewer, which any CSP blocks (D-029).
    let (status, headers, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/view?path=/paper.pdf"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&headers, header::CONTENT_TYPE), "application/pdf");
    assert!(text(&headers, header::CONTENT_DISPOSITION).starts_with("inline; "));
    assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_none());
    assert_eq!(text(&headers, header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/view?path=/archive.zip"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "only a download"
    );
    let (status, headers, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/page.html"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        text(&headers, header::CONTENT_TYPE),
        "application/octet-stream"
    );
}

/// A `width` x `height` PNG of one colour.
fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([30, 120, 200]));
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("the PNG encodes");
    out
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn images_have_cached_thumbnails(pool: PgPool) {
    let (app, cookie, library, store) = setup(pool).await;
    for (name, data) in [
        ("wide.png", png(600, 300)),
        ("broken.png", b"not a png".to_vec()),
        ("notes.txt", b"text".to_vec()),
    ] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &format!("/api/v1/libraries/{library}/upload?path=/{name}"),
            &cookie,
            "application/octet-stream",
            data,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
    }
    let base = format!("/api/v1/libraries/{library}/thumbnail");
    let (status, headers, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}?path=/wide.png&size=64"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&headers, header::CONTENT_TYPE), "image/jpeg");
    assert_eq!(text(&headers, header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    let thumb = image::load_from_memory(&body).expect("the thumbnail decodes");
    assert_eq!((thumb.width(), thumb.height()), (64, 32));
    let etag = text(&headers, header::ETAG).to_owned();
    let cached: Vec<_> = walk(&store.path().join("thumbnails/64"));
    assert_eq!(cached.len(), 1, "made once and cached");

    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}?path=/wide.png&size=64"),
        &cookie,
        &[(header::IF_NONE_MATCH, etag.as_str())],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}?path=/wide.png&size=256"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let thumb = image::load_from_memory(&body).expect("the thumbnail decodes");
    assert_eq!((thumb.width(), thumb.height()), (256, 128));

    for (query, expected) in [
        ("path=/wide.png&size=100", StatusCode::BAD_REQUEST),
        ("path=/notes.txt&size=64", StatusCode::NOT_FOUND),
        ("path=/missing.png&size=64", StatusCode::NOT_FOUND),
    ] {
        let (status, _, _) =
            fetch(&app, Method::GET, &format!("{base}?{query}"), &cookie, &[]).await;
        assert_eq!(status, expected, "{query}");
    }
    // An image that can't be decoded gets a grey square, twice from one
    // failed attempt.
    for _ in 0..2 {
        let (status, headers, body) = fetch(
            &app,
            Method::GET,
            &format!("{base}?path=/broken.png&size=64"),
            &cookie,
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            text(
                &headers,
                header::HeaderName::from_static("x-larder-thumbnail")
            ),
            "none"
        );
        let blank = image::load_from_memory(&body).expect("the blank decodes");
        assert_eq!((blank.width(), blank.height()), (64, 64));
    }
    let cached = walk(&store.path().join("thumbnails/64"));
    assert_eq!(
        cached.len(),
        2,
        "the broken image is remembered as having none"
    );
}

/// Files under `dir`, at any depth.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("the folder reads") {
        let path = entry.expect("the entry reads").path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn read_only_shares_refuse_writes_with_403(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, alice_cookie, library, _store) = setup(pool).await;
    let username = "bob".parse().expect("valid username");
    larder_service::create_user(&database, &username, "", "battery staple", Role::Member)
        .await
        .expect("bob can be created");
    let (token, _) = larder_service::log_in(&database, "bob", "battery staple")
        .await
        .expect("bob can log in")
        .into_session()
        .expect("no second step");
    let bob_cookie = format!("larder_session={}", token.to_cookie_value());
    let upload = format!("/api/v1/libraries/{library}/upload?path=/a.txt");
    let (status, _) = send(
        &app,
        Method::PUT,
        &upload,
        &alice_cookie,
        "application/octet-stream",
        b"hello".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let download = format!("/api/v1/libraries/{library}/download?path=/a.txt");
    let (status, _, _) = fetch(&app, Method::GET, &download, &bob_cookie, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not shared yet");

    let owner = database
        .user_by_username(&"alice".parse().expect("valid username"))
        .await
        .expect("the lookup works")
        .expect("alice exists");
    larder_service::share_library(
        &database,
        &owner,
        library.parse().expect("a library id"),
        "bob",
        larder_core::Permission::Read,
    )
    .await
    .expect("the library can be shared");
    let (status, _, body) = fetch(&app, Method::GET, &download, &bob_cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello");
    let (status, body) = send(
        &app,
        Method::PUT,
        &upload,
        &bob_cookie,
        "application/octet-stream",
        b"changed".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("you can only read this library"), "{body}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn share_links_serve_files_without_a_session(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, cookie, library, _store) = setup(pool.clone()).await;
    for (path, content) in [("/a.txt", "link me"), ("/b.png", "not really")] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &format!("/api/v1/libraries/{library}/upload?path={path}"),
            &cookie,
            "application/octet-stream",
            content.as_bytes().to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (_, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    let id = library.parse().expect("a library id");
    let open = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &"/a.txt".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let locked = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &"/b.png".parse().expect("valid"),
        larder_service::LinkOptions {
            password: Some("link password".to_owned()),
            expire_days: None,
            allow_upload: false,
        },
    )
    .await
    .expect("the link can be made");

    // No session needed; downloads are counted, continued ranges aren't.
    let url = format!("/api/v1/links/{}/download", open.token);
    let (status, headers, body) = fetch(&app, Method::GET, &url, "", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"link me");
    assert!(text(&headers, header::CONTENT_DISPOSITION).starts_with("attachment"));
    let (status, _, body) =
        fetch(&app, Method::GET, &url, "", &[(header::RANGE, "bytes=5-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"me");
    // axum answers HEAD with the GET handler; a HEAD downloads nothing.
    let (status, _, _) = fetch(&app, Method::HEAD, &url, "", &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{url}?path=/other.txt"),
        "",
        &[],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a file link has nothing below it"
    );
    let downloads: i64 = sqlx::query_scalar("SELECT downloads FROM share_links WHERE token = $1")
        .bind(&open.token)
        .fetch_one(&pool)
        .await
        .expect("counted");
    assert_eq!(downloads, 1);
    let (status, headers, _) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/links/{}/view", open.token),
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&headers, header::CONTENT_SECURITY_POLICY).contains("sandbox"));

    // A password: refused without the cookie its page sets.
    let url = format!("/api/v1/links/{}/download", locked.token);
    let (status, _, _) = fetch(&app, Method::GET, &url, "", &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let link = larder_service::open_link(&database, &locked.token)
        .await
        .expect("opens");
    let unlocked = larder_service::unlock(
        &link,
        "link password".to_owned(),
        larder_service::CookieScheme::Http,
        &larder_service::Attempts::default(),
        None,
    )
    .await
    .expect("unlocks");
    let pair = unlocked
        .to_str()
        .expect("ASCII")
        .split(';')
        .next()
        .expect("a pair")
        .to_owned();
    let (status, _, body) = fetch(&app, Method::GET, &url, &pair, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"not really");

    // Expired and unknown links.
    sqlx::query("UPDATE share_links SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .expect("aged");
    let (status, _, _) = fetch(&app, Method::GET, &url, &pair, &[]).await;
    assert_eq!(status, StatusCode::GONE);
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        "/api/v1/links/0123456789abcdef0123456789abcdef/download",
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// How many downloads the share link `token` has counted.
async fn link_downloads(pool: &PgPool, token: &str) -> i64 {
    sqlx::query_scalar("SELECT downloads FROM share_links WHERE token = $1")
        .bind(token)
        .fetch_one(pool)
        .await
        .expect("the count can be read")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn folder_links_reach_only_their_folder(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, cookie, library, _store) = setup(pool.clone()).await;
    let (_, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    larder_service::ensure_folder(
        &database,
        &alice,
        library.parse().expect("a library id"),
        &"/Docs/sub".parse().expect("valid"),
    )
    .await
    .expect("the folders can be made");
    for (path, content) in [
        ("/Docs/a.txt", "inside"),
        ("/Docs/sub/b.txt", "deeper"),
        ("/secret.txt", "outside"),
    ] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &format!("/api/v1/libraries/{library}/upload?path={path}"),
            &cookie,
            "application/octet-stream",
            content.as_bytes().to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let link = larder_service::create_download_link(
        &database,
        &alice,
        library.parse().expect("a library id"),
        &"/Docs".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let base = format!("/api/v1/links/{}", link.token);

    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/sub/b.txt"),
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"deeper");
    for escape in ["/../secret.txt", "/..%2Fsecret.txt", "/%2E%2E/secret.txt"] {
        let (status, _, body) = fetch(
            &app,
            Method::GET,
            &format!("{base}/download?path={escape}"),
            "",
            &[],
        )
        .await;
        assert_ne!(
            status,
            StatusCode::OK,
            "{escape} must not escape the folder"
        );
        assert_ne!(body, b"outside");
    }
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}/download?path=/secret.txt"),
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "paths start at the folder");

    // axum answers HEAD with the GET handler; a HEAD downloads nothing.
    let before = link_downloads(&pool, &link.token).await;
    let (status, _, _) = fetch(&app, Method::HEAD, &format!("{base}/zip"), "", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        link_downloads(&pool, &link.token).await,
        before,
        "a HEAD of a zip is not counted"
    );
    let (status, headers, body) = fetch(&app, Method::GET, &format!("{base}/zip"), "", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&headers, header::CONTENT_DISPOSITION).contains("Docs.zip"));
    let mut names: Vec<String> = unzip(&body).into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["a.txt", "sub/", "sub/b.txt"]);
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}/zip?path=/sub&names=b.txt"),
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unzip(&body), [("b.txt".to_owned(), b"deeper".to_vec())]);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn upload_links_add_files_and_replace_nothing(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, cookie, library, _store) = setup(pool).await;
    let (_, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    let id = library.parse().expect("a library id");
    larder_service::ensure_folder(&database, &alice, id, &"/Inbox".parse().expect("valid"))
        .await
        .expect("the folder can be made");
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/Inbox/report.txt"),
        &cookie,
        "application/octet-stream",
        b"alice's".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    refused_upload_link_on_a_file(&database, &alice, id).await;
    let link = larder_service::create_upload_link(
        &database,
        &alice,
        id,
        &"/Inbox".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let upload = |name: &str| format!("/api/v1/links/{}/upload?name={name}", link.token);

    // No session needed; a taken name gets a number.
    for expected in ["report (1).txt", "report (2).txt"] {
        let (status, body) = send(
            &app,
            Method::PUT,
            &upload("report.txt"),
            "",
            "application/octet-stream",
            b"from a visitor".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, format!(r#"{{"name":"{expected}"}}"#));
    }
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{library}/download?path=/Inbox/report.txt"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"alice's", "the existing file is untouched");

    // Names, not paths; an upload link shows nothing.
    for bad in ["..", "a%2Fb.txt", ""] {
        let (status, _) = send(
            &app,
            Method::PUT,
            &upload(bad),
            "",
            "application/octet-stream",
            b"x".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    for what in ["download?path=/report.txt", "zip", "view?path=/report.txt"] {
        let (status, _, _) = fetch(
            &app,
            Method::GET,
            &format!("/api/v1/links/{}/{what}", link.token),
            "",
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{what}");
    }

    // A download link can't take uploads.
    let download = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &"/Inbox".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/links/{}/upload?name=x.txt", download.token),
        "",
        "application/octet-stream",
        b"x".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn download_links_can_take_uploads_into_their_folders(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, cookie, library, _store) = setup(pool).await;
    let (_, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    let id: larder_core::LibraryId = library.parse().expect("an id");
    for folder in ["/Inbox", "/Inbox/Sub"] {
        larder_service::create_folder(&database, &alice, id, &folder.parse().expect("valid"))
            .await
            .expect("the folder can be made");
    }
    let link = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &"/Inbox".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let token = link.token.clone();
    let put = |query: String| {
        let app = app.clone();
        let url = format!("/api/v1/links/{token}/upload?{query}");
        async move {
            send(
                &app,
                Method::PUT,
                &url,
                "",
                "application/octet-stream",
                b"from a visitor".to_vec(),
            )
            .await
        }
    };

    // Not until its maker allows it (D-060).
    assert_eq!(put("name=a.txt".to_owned()).await.0, StatusCode::NOT_FOUND);
    let edited = larder_service::edit_link(
        &database,
        &alice,
        &link.token,
        larder_service::LinkEdit {
            allow_upload: Some(true),
            ..Default::default()
        },
    )
    .await
    .expect("the link can be changed");
    assert!(edited.allows_upload);

    // Into the folder itself or one inside it; nowhere else.
    let (status, body) = put("name=a.txt".to_owned()).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"name":"a.txt"}"#)
    );
    let (status, body) = put("name=a.txt&path=/Sub".to_owned()).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"name":"a.txt"}"#)
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{library}/download?path=/Inbox/Sub/a.txt"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(
        (status, body.as_slice()),
        (StatusCode::OK, &b"from a visitor"[..])
    );
    assert_eq!(
        put("name=b.txt&path=/..".to_owned()).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_ne!(
        put("name=b.txt&path=/Missing".to_owned()).await.0,
        StatusCode::OK
    );

    // An upload link takes files into its own folder only.
    let upload = larder_service::create_upload_link(
        &database,
        &alice,
        id,
        &"/Inbox".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/links/{}/upload?name=c.txt&path=/Sub", upload.token),
        "",
        "application/octet-stream",
        b"x".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Taken back, the link stops taking files.
    larder_service::edit_link(
        &database,
        &alice,
        &link.token,
        larder_service::LinkEdit {
            allow_upload: Some(false),
            ..Default::default()
        },
    )
    .await
    .expect("the link can be changed");
    assert_eq!(put("name=d.txt".to_owned()).await.0, StatusCode::NOT_FOUND);
}

async fn refused_upload_link_on_a_file(
    database: &Database,
    alice: &larder_service::UserRecord,
    id: larder_core::LibraryId,
) {
    let result = larder_service::create_upload_link(
        database,
        alice,
        id,
        &"/Inbox/report.txt".parse().expect("valid"),
        larder_service::LinkOptions::default(),
    )
    .await;
    assert!(
        matches!(
            result,
            Err(larder_service::LinkError::Files(
                larder_service::FilesError::NotAFolder
            ))
        ),
        "upload links are for folders: {result:?}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn encrypted_libraries_take_sealed_chunks_only(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, cookie, files, _store) = setup(pool).await;
    let (_, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step");
    let key = larder_crypto::Key::from_bytes([5; 32]);
    let keys = larder_crypto::LibraryKeys::new(&key);
    let kek = larder_crypto::Key::from_bytes([6; 32]);
    let record = larder_service::LibraryKeyRecord {
        salt: vec![1; 16],
        kdf_memory_kib: 65536,
        kdf_iterations: 3,
        kdf_parallelism: 1,
        wrapped_key: larder_crypto::wrap_key(&kek, &key, &[2; 24]),
        key_check: larder_crypto::key_check(&key).to_vec(),
    };
    let vault = larder_service::create_encrypted_library(&database, &alice, "Vault", record)
        .await
        .expect("created")
        .id;
    let hex = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let name = hex(&keys.name_hash("secret.txt"));

    // A sealed chunk goes in by the hash of its sealed bytes, and commits
    // to a hash path.
    let sealed = keys.seal_chunk(b"the plans");
    let id = blake3::hash(&sealed).to_hex();
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{vault}/chunks/{id}"),
        &cookie,
        "application/octet-stream",
        sealed.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("/api/v1/libraries/{vault}/files"),
        &cookie,
        "application/json",
        format!(r#"{{"path":"/{name}","chunks":["{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = larder_service::list_folder(&database, &alice, vault, &"/".parse().expect("root"))
        .await
        .expect("listed");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, name);

    // The browser gets the chunk boundaries and the sealed bytes, which
    // open to the plaintext; listings can show the plaintext size.
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{vault}/sealed/chunks?path=/{name}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let version = listed[0].file_version_id.expect("a file");
    assert_eq!(
        String::from_utf8(body).expect("JSON"),
        format!(
            r#"{{"version":{version},"size":{},"offsets":[0]}}"#,
            sealed.len()
        ),
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{vault}/sealed?path=/{name}&version={version}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, sealed);
    assert_eq!(keys.open_chunk(&body).expect("it opens"), b"the plans");
    let stored = i64::try_from(sealed.len()).expect("small");
    let sizes = larder_service::plain_sizes(&database, &[(version, stored)])
        .await
        .expect("sizes");
    assert_eq!(sizes.get(&version), Some(&9));
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{files}/sealed?path=/{name}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "plain libraries have no sealed files"
    );

    // Plaintext names, server-side chunking and plain downloads are refused.
    let (status, _) = send(
        &app,
        Method::POST,
        &format!("/api/v1/libraries/{vault}/files"),
        &cookie,
        "application/json",
        format!(r#"{{"path":"/secret.txt","chunks":["{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let other = hex(&keys.name_hash("other.txt"));
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{vault}/upload?path=/{other}"),
        &cookie,
        "application/octet-stream",
        b"plaintext".to_vec(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the server never chunks plaintext here"
    );
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{vault}/download?path=/{name}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A chunk of the chunker's maximum still fits once sealed, but only in
    // an encrypted library.
    let full = keys.seal_chunk(&vec![0; 16 * 1024 * 1024]);
    let id = blake3::hash(&full).to_hex();
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{vault}/chunks/{id}"),
        &cookie,
        "application/octet-stream",
        full.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{files}/chunks/{id}"),
        &cookie,
        "application/octet-stream",
        full,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "plain libraries take no sealing overhead"
    );

    assert!(
        matches!(
            larder_service::sealed_subtree(
                &database,
                &alice,
                vault,
                &format!("/{name}").parse().expect("a path"),
                None
            )
            .await,
            Err(larder_service::FilesError::NotAFolder)
        ),
        "files aren't zipped"
    );

    // Once the file is deleted, the snapshot from before still has it.
    let snapshot = larder_service::list_changes(&database, &alice, vault, None, 1)
        .await
        .expect("listed")[0]
        .seq;
    larder_service::delete_path(
        &database,
        &alice,
        vault,
        &format!("/{name}").parse().expect("a path"),
    )
    .await
    .expect("deleted");
    let chunks = format!("/api/v1/libraries/{vault}/sealed/chunks?path=/{name}");
    let (status, _, _) = fetch(&app, Method::GET, &chunks, &cookie, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "gone from the library");
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("{chunks}&at={snapshot}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        String::from_utf8(body).expect("JSON"),
        format!(
            r#"{{"version":{version},"size":{},"offsets":[0]}}"#,
            sealed.len()
        ),
    );
    let (status, _, body) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{vault}/sealed?path=/{name}&version={version}&at={snapshot}"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, sealed);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn editor_saves_name_the_version_they_opened(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let octets = "application/octet-stream";
    let url = format!("/api/v1/libraries/{library}/upload?path=/plan.odt");
    let (status, body) = send(&app, Method::PUT, &url, &cookie, octets, b"one".to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let opened = committed(&body).1;

    let save = format!("{url}&base={opened}");
    let (status, body) = send(&app, Method::PUT, &save, &cookie, octets, b"two".to_vec()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a save over the version opened: {body}"
    );
    let (fields, saved) = committed(&body);
    assert_eq!(fields, r#"{"size":3,"replaced":true"#, "{body}");
    assert_ne!(saved, opened, "the save is a new version");

    let (status, body) = send(&app, Method::PUT, &save, &cookie, octets, b"old".to_vec()).await;
    assert_eq!(
        status,
        StatusCode::PRECONDITION_FAILED,
        "a save over a version that isn't current: {body}"
    );
    assert!(body.contains("changed since it was opened"), "{body}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn pictures_in_documents_are_served_safely(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let fixture = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.odt");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/picture.odt"),
        &cookie,
        "application/octet-stream",
        fixture.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, version) = committed(&body);
    let base =
        format!("/api/v1/libraries/{library}/picture?path=/picture.odt&version={version}&part=");
    let (status, headers, body) = fetch(
        &app,
        Method::GET,
        &format!("{base}Pictures/100000000000002800000014E8C38C47.png"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text(&headers, header::CONTENT_TYPE), "image/png");
    assert_eq!(text(&headers, header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert!(text(&headers, header::CONTENT_SECURITY_POLICY).starts_with("sandbox"));
    assert!(text(&headers, header::CACHE_CONTROL).contains("immutable"));
    assert!(body.starts_with(b"\x89PNG"));
    for part in ["content.xml", "Pictures/none.png", "..%2Fpicture.png"] {
        let (status, _, _) = fetch(&app, Method::GET, &format!("{base}{part}"), &cookie, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{part}");
    }
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}Pictures/100000000000002800000014E8C38C47.png"),
        "",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "signed in only");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn documents_download_as_markdown_and_web_pages(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let fixture = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.odt");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/Notes.odt"),
        &cookie,
        "application/octet-stream",
        fixture.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let base = format!("/api/v1/libraries/{library}/export?path=/Notes.odt&format=");
    let (status, headers, body) =
        fetch(&app, Method::GET, &format!("{base}md"), &cookie, &[]).await;
    let markdown = String::from_utf8_lossy(&body).into_owned();
    assert_eq!(status, StatusCode::OK, "{markdown}");
    let media_type = text(&headers, header::CONTENT_TYPE);
    assert!(media_type.starts_with("text/markdown"), "{media_type}");
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.contains("Notes.md"), "{disposition}");
    assert!(markdown.starts_with("Before the picture."), "{markdown}");

    let (status, headers, body) =
        fetch(&app, Method::GET, &format!("{base}html"), &cookie, &[]).await;
    let page = String::from_utf8(body).expect("UTF-8");
    assert_eq!(status, StatusCode::OK, "{page}");
    let media_type = text(&headers, header::CONTENT_TYPE);
    assert!(media_type.starts_with("text/html"), "{media_type}");
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.starts_with("attachment"), "{disposition}");
    assert!(disposition.contains("Notes.html"), "{disposition}");
    let policy = text(&headers, header::CONTENT_SECURITY_POLICY);
    assert!(policy.starts_with("sandbox"), "{policy}");
    assert!(page.contains("<title>Notes</title>"), "{page}");
    assert!(page.contains("data:image/png;base64,"), "{page}");

    let (status, headers, body) =
        fetch(&app, Method::GET, &format!("{base}docx"), &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let media_type = text(&headers, header::CONTENT_TYPE);
    assert!(
        media_type.ends_with("wordprocessingml.document"),
        "{media_type}"
    );
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.contains("Notes.docx"), "{disposition}");
    assert!(body.starts_with(b"PK"), "a zip");
    let (status, _, _) = fetch(&app, Method::GET, &format!("{base}pdf"), &cookie, &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "not a format offered");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/plain.odt"),
        &cookie,
        "application/octet-stream",
        b"not a zip".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{library}/export?path=/plain.odt&format=md"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not a document");
    let (status, _, _) = fetch(&app, Method::GET, &format!("{base}md"), "", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "signed in only");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn spreadsheets_download_as_excel_workbooks_and_csv(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let fixture = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/Budget.ods"),
        &cookie,
        "application/octet-stream",
        fixture.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let base = format!("/api/v1/libraries/{library}/export?path=/Budget.ods&format=");
    let (status, headers, body) =
        fetch(&app, Method::GET, &format!("{base}xlsx"), &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let media_type = text(&headers, header::CONTENT_TYPE);
    assert!(media_type.ends_with("spreadsheetml.sheet"), "{media_type}");
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.contains("Budget.xlsx"), "{disposition}");
    assert!(body.starts_with(b"PK"), "a zip");

    // The first sheet unless another is named; of several, its name in
    // the file's.
    let (status, headers, body) =
        fetch(&app, Method::GET, &format!("{base}csv"), &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let media_type = text(&headers, header::CONTENT_TYPE);
    assert!(media_type.starts_with("text/csv"), "{media_type}");
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.contains("Budget - Budget.csv"), "{disposition}");
    let csv = String::from_utf8(body).expect("UTF-8");
    assert!(csv.starts_with("Item,Cost,Date,Share\r\n"), "{csv}");
    let (status, headers, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}csv&sheet=1"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let disposition = text(&headers, header::CONTENT_DISPOSITION);
    assert!(disposition.contains("Budget - Notes.csv"), "{disposition}");
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("{base}csv&sheet=2"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no third sheet");

    // A text document isn't a spreadsheet, nor the other way round.
    let document = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-text.odt");
    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/Notes.odt"),
        &cookie,
        "application/octet-stream",
        document.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, _) = fetch(
        &app,
        Method::GET,
        &format!("/api/v1/libraries/{library}/export?path=/Notes.odt&format=xlsx"),
        &cookie,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not a spreadsheet");
    let (status, _, _) = fetch(&app, Method::GET, &format!("{base}docx"), &cookie, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not a text document");
    let (status, _, _) = fetch(&app, Method::GET, &format!("{base}xlsx"), "", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "signed in only");
}
