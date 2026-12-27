//! Benchmarks against the performance targets (ARCHITECTURE.md, D-051):
//! the release binary over loopback HTTP, on a throwaway database. Ignored
//! by default; run with (AGENTS.md):
//!
//! ```text
//! DATABASE_URL=... cargo test -p larder-e2e --features e2e --release \
//!     --test bench -- --ignored --nocapture
//! ```
//!
//! The store goes to `LARDER_BENCH_DIR`, else `target/bench-work`: on the
//! disk being measured, not on a memory-backed /tmp.
#![cfg(feature = "e2e")]

mod support;

use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use futures::StreamExt;
use reqwest::Client;
use reqwest::header;

use support::ThrowawayDatabase;
use support::create_user;
use support::start_server;

const BIG: usize = 1 << 30;
const SMALL: usize = 16 << 10;
const SMALL_FILES: usize = 10_000;
const IN_FLIGHT: usize = 16;

/// The work directory, removed when dropped.
struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A signed-in client of the server at `base`.
struct Session {
    client: Client,
    base: String,
    cookie: String,
}

impl Session {
    async fn log_in(base: &str) -> Self {
        let client = Client::new();
        let response = client
            .post(format!("{base}api/login"))
            .header(header::ORIGIN, base.trim_end_matches('/'))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body("username=alice&password=correct+horse")
            .send()
            .await
            .expect("the login request is answered");
        assert!(
            response.status().is_success(),
            "login: {}",
            response.status()
        );
        let cookie = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("larder_session="))
            .and_then(|value| value.split(';').next())
            .expect("the login sets a session cookie")
            .to_owned();
        Self {
            client,
            base: base.to_owned(),
            cookie,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base))
            .header(header::COOKIE, &self.cookie)
            .header(header::ORIGIN, self.base.trim_end_matches('/'))
    }

    /// Calls the server function `name` with form `fields`; the body.
    async fn call(&self, name: &str, fields: &[(&str, &str)]) -> String {
        let body = fields
            .iter()
            .map(|(key, value)| format!("{key}={}", form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let response = self
            .request(reqwest::Method::POST, &format!("api/{name}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .expect("the server function answers");
        let status = response.status();
        let text = response.text().await.expect("the answer can be read");
        assert!(status.is_success(), "{name}: {status} {text}");
        text
    }

    async fn upload(&self, library: &str, path: &str, data: reqwest::Body) {
        let response = self
            .request(
                reqwest::Method::PUT,
                &format!(
                    "api/v1/libraries/{library}/upload?path={}",
                    form_encode(path)
                ),
            )
            .body(data)
            .send()
            .await
            .expect("the upload is answered");
        assert!(
            response.status().is_success(),
            "upload {path}: {}",
            response.status()
        );
    }
}

/// `text` for a form or query value.
fn form_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// `size` bytes that don't compress or deduplicate (xorshift).
fn noise(size: usize, mut seed: u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(size);
    while data.len() < size {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        data.extend_from_slice(&seed.to_le_bytes());
    }
    data.truncate(size);
    data
}

fn mib_per_second(bytes: usize, elapsed: Duration) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "a rate to print")]
    let bytes = bytes as f64;
    bytes / f64::from(1 << 20) / elapsed.as_secs_f64()
}

/// The median of `samples`.
fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

#[tokio::test]
#[ignore = "a benchmark: minutes of disk traffic; run on purpose"]
async fn benchmark() {
    let root = std::env::var_os("LARDER_BENCH_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-work"),
        PathBuf::from,
    );
    let work = WorkDir(root.join(format!("larder-bench-{}", std::process::id())));
    std::fs::create_dir_all(&work.0).expect("the work directory can be created");
    let database = ThrowawayDatabase::create("bench").await;
    let guard = DatabaseGuard {
        admin_url: database.admin_url.clone(),
        name: database.name.clone(),
        armed: true,
    };
    create_user(&work.0, &database.url, "alice", "Alice", "correct horse").await;
    let (server, base) = start_server(&work.0, &database.url, 16).await;
    let session = Session::log_in(&base).await;
    let created = session.call("create_library", &[("name", "Bench")]).await;
    let library = created
        .split("\"id\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the new library has an id")
        .to_owned();
    println!("\nLarder benchmark ({}):", work.0.display());

    // The disk itself: a plain file written with one fsync, then read.
    let data = noise(BIG, 0x9E37_79B9_7F4A_7C15);
    let plain = work.0.join("plain.bin");
    let start = Instant::now();
    let mut file = std::fs::File::create(&plain).expect("the plain file can be made");
    file.write_all(&data)
        .expect("the plain file can be written");
    file.sync_all().expect("the plain file can be flushed");
    let plain_write = mib_per_second(BIG, start.elapsed());
    drop(file);
    let start = Instant::now();
    let mut read_back = Vec::with_capacity(BIG);
    std::fs::File::open(&plain)
        .and_then(|mut file| file.read_to_end(&mut read_back))
        .expect("the plain file can be read");
    let plain_read = mib_per_second(BIG, start.elapsed());
    drop(read_back);
    std::fs::remove_file(&plain).expect("the plain file can be removed");
    say(format!("plain file write + fsync: {plain_write:.0} MiB/s"));
    say(format!("plain file read (cached): {plain_read:.0} MiB/s"));

    // A large file through the streamed upload API, then downloaded.
    let body = reqwest::Body::from(data);
    let start = Instant::now();
    session.upload(&library, "/big.bin", body).await;
    let upload = mib_per_second(BIG, start.elapsed());
    say(format!(
        "1 GiB upload: {upload:.0} MiB/s ({:.0} % of the plain write)",
        upload / plain_write * 100.0
    ));
    let start = Instant::now();
    let mut response = session
        .request(
            reqwest::Method::GET,
            &format!("api/v1/libraries/{library}/download?path=%2Fbig.bin"),
        )
        .send()
        .await
        .expect("the download starts");
    assert!(
        response.status().is_success(),
        "download: {}",
        response.status()
    );
    let mut received = 0;
    while let Some(piece) = response.chunk().await.expect("the download continues") {
        received += piece.len();
    }
    let download = mib_per_second(received, start.elapsed());
    assert_eq!(received, BIG, "the whole file comes back");
    say(format!(
        "1 GiB download (cached chunks): {download:.0} MiB/s ({:.0} % of the plain read)",
        download / plain_read * 100.0
    ));

    // 10,000 small files, IN_FLIGHT at a time.
    let made = session
        .request(
            reqwest::Method::POST,
            &format!("api/v1/libraries/{library}/folders"),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(r#"{"path": "/small"}"#)
        .send()
        .await
        .expect("the folder request is answered");
    assert!(made.status().is_success(), "folder: {}", made.status());
    let start = Instant::now();
    futures::stream::iter(0..SMALL_FILES)
        .map(|index| {
            let session = &session;
            let library = &library;
            async move {
                let data = noise(SMALL, index as u64 + 1);
                session
                    .upload(
                        library,
                        &format!("/small/f{index:05}.bin"),
                        reqwest::Body::from(data),
                    )
                    .await;
            }
        })
        .buffer_unordered(IN_FLIGHT)
        .collect::<()>()
        .await;
    let elapsed = start.elapsed();
    #[expect(clippy::cast_precision_loss, reason = "a rate to print")]
    let files = SMALL_FILES as f64;
    say(format!(
        "10,000 files of 16 KiB, {IN_FLIGHT} at a time: {:.0} files/s",
        files / elapsed.as_secs_f64()
    ));

    // Listing the 10,000-entry folder (the page's server function).
    let mut samples = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        let listing = session
            .call("folder", &[("library_id", &library), ("path", "/small")])
            .await;
        samples.push(start.elapsed());
        assert!(listing.contains("f09999.bin"), "the listing is whole");
    }
    say(format!(
        "listing 10,000 entries (request to last byte): {:.1} ms median",
        median(samples).as_secs_f64() * 1000.0
    ));

    // Searching names among them (D-058): one name, a term in a few, then
    // a term in all 10,000, cut to the limit (D-067).
    for (term, expected) in [
        ("f04242", "f04242.bin"),
        ("0424", "f00424.bin"),
        ("f0", "f00000.bin"),
    ] {
        let mut samples = Vec::new();
        for _ in 0..11 {
            let start = Instant::now();
            let found = session.call("search", &[("term", term)]).await;
            samples.push(start.elapsed());
            assert!(found.contains(expected), "{term} finds {expected}");
        }
        say(format!(
            "searching for \"{term}\" among 10,000 names: {:.1} ms median",
            median(samples).as_secs_f64() * 1000.0
        ));
    }

    // Renaming and moving the folder of 10,000 files.
    let start = Instant::now();
    session
        .call(
            "rename_entry",
            &[
                ("library_id", &library),
                ("path", "/small"),
                ("name", "renamed"),
            ],
        )
        .await;
    say(format!(
        "renaming the 10,000-file folder: {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    ));
    session
        .call(
            "create_folder",
            &[
                ("library_id", &library),
                ("parent", "/"),
                ("name", "target"),
            ],
        )
        .await;
    let start = Instant::now();
    session
        .call(
            "transfer_entries",
            &[
                ("library_id", &library),
                ("folder", "/"),
                ("names", "renamed"),
                ("target", "/target"),
                ("mode", "move"),
            ],
        )
        .await;
    say(format!(
        "moving it into another folder: {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    ));

    drop(server);
    guard.disarm();
    database.drop().await;
}

/// Prints one result.
fn say(line: String) {
    println!("  {line}");
}

/// Drops the throwaway database if the benchmark fails before it does.
struct DatabaseGuard {
    admin_url: String,
    name: String,
    armed: bool,
}

impl DatabaseGuard {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for DatabaseGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
        // A thread of its own: this runs inside the test's runtime.
        let _ = std::thread::spawn(move || {
            use sqlx::Connection;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            runtime.block_on(async {
                let mut connection = sqlx::PgConnection::connect(&admin_url).await.ok()?;
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
                )))
                .execute(&mut connection)
                .await
                .ok()
            })
        })
        .join();
    }
}
