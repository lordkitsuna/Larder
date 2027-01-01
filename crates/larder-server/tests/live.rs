//! Live editing sessions over a WebSocket (D-110), against a real
//! database and a server on a local port. Run with `--features db-tests`
//! and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::sync::Arc;
use std::time::Duration;

use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::LiveChange;
use larder_odf::LiveEnd;
use larder_odf::LiveOps;
use larder_odf::LiveRefusal;
use larder_odf::PlacedOp;
use larder_odf::Position;
use larder_odf::Selection;
use larder_odf::TextOp;
use larder_odf::ToClient;
use larder_odf::ToServer;
use larder_server::Config;
use larder_service::ChunkWriter;
use larder_service::CookieScheme;
use larder_service::OfficeKind;
use larder_service::Services;
use larder_service::Thumbnails;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

/// A server on a local port with Alice, her library and `notes.odt`.
struct Site {
    address: std::net::SocketAddr,
    database: Database,
    store: Arc<ChunkStore>,
    alice: UserRecord,
    cookie: String,
    library: LibraryId,
    chunks: ChunkWriter,
    _dir: tempfile::TempDir,
}

async fn site(pool: PgPool) -> Site {
    let database = Database::from_pool(pool);
    let username: larder_core::Username = "alice".parse().expect("test username is valid");
    larder_service::create_user(&database, &username, "Alice", "correct horse", Role::Member)
        .await
        .expect("creating the test user works");
    let (token, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("signed in")
        .into_session()
        .expect("no second step");
    let cookie =
        larder_service::session_cookie(&token, Duration::from_secs(600), CookieScheme::Http)
            .to_str()
            .expect("ascii")
            .split(';')
            .next()
            .expect("a value")
            .to_owned();
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    let chunks = ChunkWriter::start(store);
    let library = larder_service::create_library(&database, &alice, "Notes")
        .await
        .expect("made")
        .id;
    let name: EntryName = "notes.odt".parse().expect("a name");
    larder_service::create_document(
        &database,
        &chunks,
        &alice,
        library,
        &EntryPath::root(),
        &name,
        OfficeKind::Text,
    )
    .await
    .expect("made");
    let store = Arc::clone(chunks.store());
    let services = Services {
        database: database.clone(),
        cookie_scheme: CookieScheme::Http,
        chunks: chunks.clone(),
        thumbnails: Thumbnails::open(dir.path()).expect("the thumbnail cache opens"),
        attempts: larder_service::Attempts::default(),
    };
    let router = larder_server::router(&Config::default(), services);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(async move {
        // Serves until the test ends.
        let _ = axum::serve(listener, router).await;
    });
    Site {
        address,
        database,
        store,
        alice,
        cookie,
        library,
        chunks,
        _dir: dir,
    }
}

impl Site {
    /// The site's own origin.
    fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The text of `notes.odt` as saved.
    async fn saved_text(&self) -> String {
        let path: EntryPath = "/notes.odt".parse().expect("a path");
        let (bytes, _) = larder_service::live_document(
            &self.database,
            Arc::clone(&self.store),
            &self.alice,
            self.library,
            &path,
        )
        .await
        .expect("read")
        .expect("small");
        Editor::open(&bytes, &Limits::default())
            .expect("opens")
            .paragraph_text(0)
    }
}

/// A WebSocket client, just enough for the tests.
struct Socket {
    stream: TcpStream,
}

impl Socket {
    /// Opens the live session of Alice's `notes.odt`, from `origin`: the
    /// socket, or the status the server answered with.
    async fn open(site: &Site, origin: &str) -> Result<Self, String> {
        Self::open_as(site, origin, &site.cookie, "/notes.odt").await
    }

    /// Opens the live session of `path` with `cookie`, from `origin`.
    async fn open_as(site: &Site, origin: &str, cookie: &str, path: &str) -> Result<Self, String> {
        let mut stream = TcpStream::connect(site.address).await.expect("connects");
        let request = format!(
            "GET /api/v1/libraries/{}/live?path={path} HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nCookie: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            site.library, site.address, cookie
        );
        stream.write_all(request.as_bytes()).await.expect("sent");
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0_u8; 1];
            stream.read_exact(&mut byte).await.expect("an answer");
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let status = head.lines().next().unwrap_or_default().to_owned();
        if status.contains(" 101 ") {
            Ok(Self { stream })
        } else {
            Err(status)
        }
    }

    /// Sends `message`, a masked binary frame.
    async fn send(&mut self, message: &ToServer) {
        let payload = larder_odf::encode_live(message).expect("written");
        let mut frame = vec![0x82_u8];
        let length = payload.len();
        if length < 126 {
            frame.push(0x80 | u8::try_from(length).expect("small"));
        } else if let Ok(length) = u16::try_from(length) {
            frame.push(0x80 | 126);
            frame.extend(length.to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend(u64::try_from(length).expect("fits").to_be_bytes());
        }
        let mask = [1_u8, 2, 3, 4];
        frame.extend(mask);
        frame.extend(
            payload
                .iter()
                .zip(mask.iter().cycle())
                .map(|(byte, key)| byte ^ key),
        );
        self.stream.write_all(&frame).await.expect("sent");
    }

    /// The next message, skipping who is in the session; `None` once the
    /// server closes.
    async fn next(&mut self) -> Option<ToClient> {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), self.frame())
                .await
                .expect("the server answers in time")?;
            if !matches!(message, ToClient::People { .. }) {
                return Some(message);
            }
        }
    }

    /// The next binary frame's message.
    async fn frame(&mut self) -> Option<ToClient> {
        loop {
            let mut head = [0_u8; 2];
            self.stream.read_exact(&mut head).await.ok()?;
            let length = match head[1] & 0x7f {
                126 => {
                    let mut bytes = [0_u8; 2];
                    self.stream.read_exact(&mut bytes).await.ok()?;
                    usize::from(u16::from_be_bytes(bytes))
                }
                127 => {
                    let mut bytes = [0_u8; 8];
                    self.stream.read_exact(&mut bytes).await.ok()?;
                    usize::try_from(u64::from_be_bytes(bytes)).ok()?
                }
                short => usize::from(short),
            };
            let mut payload = vec![0_u8; length];
            self.stream.read_exact(&mut payload).await.ok()?;
            match head[0] & 0x0f {
                0x2 => return Some(larder_odf::decode_live(&payload).expect("a message")),
                0x8 => return None,
                _ => {}
            }
        }
    }

    /// Closes the connection.
    async fn close(mut self) {
        let mask = [1_u8, 2, 3, 4];
        // Gone either way.
        let _ = self
            .stream
            .write_all(&[0x88, 0x80, mask[0], mask[1], mask[2], mask[3]])
            .await;
        let _ = self.stream.shutdown().await;
    }
}

fn typed(offset: usize, text: &str) -> LiveOps {
    LiveOps::Text(vec![PlacedOp::from(TextOp::Insert {
        at: Selection::caret(Position::new(0, offset)),
        text: text.to_owned(),
        format: None,
    })])
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn two_browsers_edit_one_document_and_it_is_saved(pool: PgPool) {
    let site = site(pool).await;
    let mut first = Socket::open(&site, &site.origin()).await.expect("opened");
    let Some(ToClient::Welcome {
        you: me,
        revision: 0,
        document,
        ..
    }) = first.next().await
    else {
        panic!("a welcome first");
    };
    let opened = Editor::open(&document.0, &Limits::default()).expect("the document opens");
    assert_eq!(opened.paragraph_text(0), "");
    let mut second = Socket::open(&site, &site.origin()).await.expect("opened");
    let Some(ToClient::Welcome { you: other, .. }) = second.next().await else {
        panic!("a welcome first");
    };
    assert_ne!(me, other);
    first
        .send(&ToServer::Change {
            revision: 0,
            ops: typed(0, "Hello"),
            now: 46_000.0,
        })
        .await;
    for socket in [&mut first, &mut second] {
        let Some(ToClient::Confirmed {
            change: LiveChange::Text(change),
            author,
        }) = socket.next().await
        else {
            panic!("the change goes to everyone");
        };
        assert_eq!((change.revision, author), (1, me));
    }
    // Made on revision 0, after "Hello" arrived: moved past it.
    second
        .send(&ToServer::Change {
            revision: 0,
            ops: typed(0, "Oh. "),
            now: 46_000.0,
        })
        .await;
    let Some(ToClient::Confirmed {
        change: LiveChange::Text(change),
        author,
    }) = first.next().await
    else {
        panic!("the change goes to everyone");
    };
    assert_eq!((change.revision, author), (2, other));
    // A spreadsheet's change to a text document is refused.
    second
        .send(&ToServer::Change {
            revision: 2,
            ops: LiveOps::Sheet(Vec::new()),
            now: 46_000.0,
        })
        .await;
    assert_eq!(
        second.next().await,
        Some(ToClient::Confirmed {
            change: LiveChange::Text(change),
            author: other
        })
    );
    assert_eq!(
        second.next().await,
        Some(ToClient::Refused {
            reason: LiveRefusal::Bad
        })
    );
    first.close().await;
    second.close().await;
    // The last to leave saves.
    let mut text = String::new();
    for _ in 0..400 {
        text = site.saved_text().await;
        if !text.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(text, "Oh. Hello");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn other_sites_get_no_session(pool: PgPool) {
    let site = site(pool).await;
    let refused = Socket::open(&site, "http://evil.example").await.err();
    assert!(
        refused.is_some_and(|status| status.contains(" 403 ")),
        "cross-site refused"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_save_from_elsewhere_ends_the_session(pool: PgPool) {
    let site = site(pool).await;
    let mut socket = Socket::open(&site, &site.origin()).await.expect("opened");
    assert!(matches!(
        socket.next().await,
        Some(ToClient::Welcome { .. })
    ));
    // Someone saves the file outside the session.
    let path: EntryPath = "/notes.odt".parse().expect("a path");
    let (bytes, version) = larder_service::live_document(
        &site.database,
        Arc::clone(&site.store),
        &site.alice,
        site.library,
        &path,
    )
    .await
    .expect("read")
    .expect("small");
    larder_service::save_live(
        &site.database,
        &site.chunks,
        &site.alice,
        site.library,
        &path,
        bytes,
        version,
    )
    .await
    .expect("saved");
    // Someone else arriving finds the session out of date: it ends.
    let mut late = Socket::open(&site, &site.origin()).await.expect("opened");
    assert_eq!(
        socket.next().await,
        Some(ToClient::End {
            reason: LiveEnd::Replaced
        })
    );
    assert!(matches!(
        late.next().await,
        Some(ToClient::Welcome { revision: 0, .. })
    ));
    late.close().await;
}

/// The cookie of a new signed-in user `name`.
async fn signed_in(site: &Site, name: &str) -> (UserRecord, String) {
    let username: larder_core::Username = name.parse().expect("test username is valid");
    larder_service::create_user(
        &site.database,
        &username,
        name,
        "correct horse",
        Role::Member,
    )
    .await
    .expect("creating the test user works");
    let (token, user) = larder_service::log_in(&site.database, name, "correct horse")
        .await
        .expect("signed in")
        .into_session()
        .expect("no second step");
    let cookie =
        larder_service::session_cookie(&token, Duration::from_secs(600), CookieScheme::Http)
            .to_str()
            .expect("ascii")
            .split(';')
            .next()
            .expect("a value")
            .to_owned();
    (user, cookie)
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn people_who_may_only_read_watch(pool: PgPool) {
    let site = site(pool).await;
    let (_, cookie) = signed_in(&site, "bob").await;
    larder_service::share_library(
        &site.database,
        &site.alice,
        site.library,
        "bob",
        larder_core::Permission::Read,
    )
    .await
    .expect("shared");
    let mut bob = Socket::open_as(&site, &site.origin(), &cookie, "/notes.odt")
        .await
        .expect("opened");
    assert!(matches!(bob.next().await, Some(ToClient::Welcome { .. })));
    let mut alice = Socket::open(&site, &site.origin()).await.expect("opened");
    assert!(matches!(alice.next().await, Some(ToClient::Welcome { .. })));
    bob.send(&ToServer::Change {
        revision: 0,
        ops: typed(0, "Mine"),
        now: 46_000.0,
    })
    .await;
    assert_eq!(
        bob.next().await,
        Some(ToClient::Refused {
            reason: LiveRefusal::ReadOnly
        })
    );
    alice
        .send(&ToServer::Change {
            revision: 0,
            ops: typed(0, "Hers"),
            now: 46_000.0,
        })
        .await;
    assert!(
        matches!(bob.next().await, Some(ToClient::Confirmed { .. })),
        "watchers see changes"
    );
    // Nobody signed in, nobody's library: no session at all.
    let stranger = Socket::open_as(&site, &site.origin(), "larder_session=00", "/notes.odt").await;
    assert!(stranger.is_err(), "strangers get no session");
    bob.close().await;
    alice.close().await;
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_document_that_does_not_open_has_no_session(pool: PgPool) {
    let site = site(pool).await;
    let path: EntryPath = "/broken.odt".parse().expect("a path");
    let body = futures::stream::iter([Ok::<_, std::convert::Infallible>(b"not a zip".to_vec())]);
    larder_service::upload_stream(
        &site.database,
        &site.chunks,
        &site.alice,
        site.library,
        &path,
        body,
    )
    .await
    .expect("uploaded");
    for _ in 0..2 {
        let mut socket = Socket::open_as(&site, &site.origin(), &site.cookie, "/broken.odt")
            .await
            .expect("opened");
        assert_eq!(
            socket.next().await,
            Some(ToClient::End {
                reason: LiveEnd::Gone
            })
        );
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn where_someone_is_goes_to_the_others(pool: PgPool) {
    let site = site(pool).await;
    let mut first = Socket::open(&site, &site.origin()).await.expect("opened");
    let Some(ToClient::Welcome { you: me, .. }) = first.next().await else {
        panic!("a welcome first");
    };
    let mut second = Socket::open(&site, &site.origin()).await.expect("opened");
    assert!(matches!(
        second.next().await,
        Some(ToClient::Welcome { .. })
    ));
    let caret = Position {
        paragraph: 0,
        offset: 0,
    };
    let at = larder_odf::LiveCursor::Text {
        selection: Selection {
            anchor: caret,
            focus: caret,
        },
    };
    first.send(&ToServer::Cursor { at }).await;
    assert_eq!(second.next().await, Some(ToClient::Cursor { id: me, at }));
    // Not back to its sender: the next message it gets is its change.
    first
        .send(&ToServer::Change {
            revision: 0,
            ops: typed(0, "Hi"),
            now: 46_000.0,
        })
        .await;
    assert!(matches!(
        first.next().await,
        Some(ToClient::Confirmed { .. })
    ));
    first.close().await;
    second.close().await;
}
