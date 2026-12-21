//! What the browser tests and the benchmark share: the release binary,
//! a throwaway database, a server on a free port, accounts.

use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use sqlx::AssertSqlSafe;
use sqlx::Connection;
use sqlx::PgConnection;
use tokio::process::Child;
use tokio::process::Command;

/// How long the server may take to listen.
const TIMEOUT: Duration = Duration::from_secs(15);

/// Runs `larder admin create-user`, giving the password on standard input.
pub async fn create_user(
    work_dir: &Path,
    database_url: &str,
    username: &str,
    display_name: &str,
    password: &str,
) {
    create_user_with(
        work_dir,
        database_url,
        username,
        display_name,
        password,
        false,
    )
    .await;
}

/// `create_user`, making an administrator if `admin`.
pub async fn create_user_with(
    work_dir: &Path,
    database_url: &str,
    username: &str,
    display_name: &str,
    password: &str,
    admin: bool,
) {
    use tokio::io::AsyncWriteExt;

    let mut args = vec![
        "admin",
        "create-user",
        username,
        "--display-name",
        display_name,
    ];
    if admin {
        args.push("--admin");
    }
    let mut child = Command::new(larder_binary())
        .args(args)
        .env("LARDER_DATABASE_URL", database_url)
        .current_dir(work_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("the larder binary must start");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin
        .write_all(format!("{password}\n").as_bytes())
        .await
        .expect("the password can be written");
    drop(stdin);
    let status = child.wait().await.expect("create-user must finish");
    assert!(
        status.success(),
        "larder admin create-user failed: {status}"
    );
}

/// A database created for one test run and dropped at its end.
pub struct ThrowawayDatabase {
    pub admin_url: String,
    pub name: String,
    pub url: String,
}

impl ThrowawayDatabase {
    pub async fn create(tag: &str) -> Self {
        let admin_url = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL must point at PostgreSQL (scripts/dev-db.sh url)");
        let name = format!("larder_e2e_{}_{tag}", std::process::id());
        let mut connection = PgConnection::connect(&admin_url)
            .await
            .expect("DATABASE_URL must be reachable");
        // The name is built from the process id above, never from input. One
        // statement per call: PostgreSQL runs a multi-statement string as one
        // transaction, and DROP/CREATE DATABASE refuse to run inside one.
        for statement in [
            format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name}"),
        ] {
            sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut connection)
                .await
                .expect("the DATABASE_URL user must be allowed to create databases");
        }
        let url = with_database(&admin_url, &name);
        Self {
            admin_url,
            name,
            url,
        }
    }

    pub async fn drop(self) {
        let mut connection = PgConnection::connect(&self.admin_url)
            .await
            .expect("DATABASE_URL must still be reachable");
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        )))
        .execute(&mut connection)
        .await
        .expect("the throwaway database must be removable");
    }
}

/// `url` with its database name replaced by `name`.
pub fn with_database(url: &str, name: &str) -> String {
    let (base, query) = url
        .split_once('?')
        .map_or((url, None), |(base, query)| (base, Some(query)));
    let (server, _) = base
        .rsplit_once('/')
        .filter(|(server, _)| server.ends_with(|c: char| c != '/'))
        .expect("DATABASE_URL must name a database: postgres://user:pw@host:port/db");
    match query {
        Some(query) => format!("{server}/{name}?{query}"),
        None => format!("{server}/{name}"),
    }
}

/// `LARDER_BIN`, or the release build in `target/`.
pub fn larder_binary() -> PathBuf {
    let binary = std::env::var_os("LARDER_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/larder"),
        PathBuf::from,
    );
    assert!(
        binary.exists(),
        "{} is missing: run `cargo leptos build --release --precompress` first",
        binary.display()
    );
    binary
}

/// Starts the release binary against `database_url` on a free port with `work_dir` as its working
/// directory, and waits until it accepts connections. The server is killed when
/// the returned `Child` is dropped. Its database pool holds at most
/// `max_connections`.
pub async fn start_server(
    work_dir: &Path,
    database_url: &str,
    max_connections: u32,
) -> (Child, String) {
    let binary = larder_binary();
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("the OS must hand out a free port")
        .port();
    let address = format!("127.0.0.1:{port}");
    let child = Command::new(&binary)
        .arg("serve")
        .env("LARDER_LISTEN", &address)
        .env("LARDER_DATABASE_URL", database_url)
        .env(
            "LARDER_DATABASE_MAX_CONNECTIONS",
            max_connections.to_string(),
        )
        .current_dir(work_dir)
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("the larder binary must start");

    let start = Instant::now();
    while TcpStream::connect(&address).is_err() {
        assert!(
            start.elapsed() < TIMEOUT,
            "server did not listen on {address} within {TIMEOUT:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (child, format!("http://{address}/"))
}
