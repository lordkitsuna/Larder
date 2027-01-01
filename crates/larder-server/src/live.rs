//! Live editing sessions over a WebSocket (D-110): one session per file,
//! its document held here, changes ordered and sent to everyone, and
//! saved as versions.
//!
//! `GET /api/v1/libraries/{library}/live?path=/a/b.ods` upgrades to a
//! WebSocket of CBOR messages ([`larder_odf::ToServer`],
//! [`larder_odf::ToClient`]). The first message is the document as it
//! stands. A session saves [`SAVE_AFTER`] the last change, at least every
//! [`SAVE_EVERY`] while changes go on, and when the last person leaves.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use axum::body::Bytes;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::Response;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::UserId;
use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::LiveAccess;
use larder_odf::LiveChange;
use larder_odf::LiveCursor;
use larder_odf::LiveEnd;
use larder_odf::LiveOps;
use larder_odf::LivePerson;
use larder_odf::LiveRefusal;
use larder_odf::Refusal;
use larder_odf::SheetAuthority;
use larder_odf::Spreadsheet;
use larder_odf::TextAuthority;
use larder_odf::TextRefusal;
use larder_odf::ToClient;
use larder_odf::ToServer;
use larder_service::FilesError;
use larder_service::LiveFile;
use larder_service::LiveKey;
use larder_service::LiveKind;
use larder_service::SessionToken;
use larder_service::UserRecord;
use serde::Deserialize;
use tokio::sync::broadcast;

use crate::api::ApiError;
use crate::api::SignedIn;
use crate::app_state::AppState;

/// How long after the last change a session saves, as the browser
/// editors did.
pub const SAVE_AFTER: Duration = Duration::from_secs(2);

/// The longest a session that keeps changing goes unsaved; also how
/// often its people's sign-ins and access are checked again.
pub const SAVE_EVERY: Duration = Duration::from_secs(30);

/// How long after a failed save the next is tried.
const RETRY_AFTER: Duration = Duration::from_secs(15);

/// How often a session looks whether to save.
const TICK: Duration = Duration::from_secs(1);

/// The most connections in one session.
pub const MAX_LIVE_PEOPLE: usize = 50;

/// The most connections one person has in one session.
pub const MAX_LIVE_TABS: usize = 4;

/// The largest message a browser sends, in bytes: a change
/// ([`larder_odf::MAX_CHANGE_BYTES`] of text, or a spreadsheet paste by
/// value) with room to spare.
pub const MAX_TO_SERVER: usize = 8 << 20;

/// How long a browser has to take a message before it is let go.
const SEND_TIMEOUT: Duration = Duration::from_secs(20);

/// The largest message a watcher sends: where their selection is.
const MAX_CURSOR_MESSAGE: usize = 1024;

/// How many messages a slow browser may fall behind before it is let go.
const BACKLOG: usize = 64;

/// A spreadsheet date's day 0, 1899-12-30, before 1970-01-01.
const DAYS_BEFORE_1970: f64 = 25_569.0;

/// The widest time zones are this far from UTC, in days.
const TIME_ZONE_DAYS: f64 = 14.0 / 24.0;

/// The sessions open now, by file.
#[derive(Debug, Default)]
pub struct LiveHub {
    /// The sessions; the lock is never held while a session's is taken.
    sessions: tokio::sync::Mutex<HashMap<LiveKey, Arc<Session>>>,
    /// The next connection's number.
    next: AtomicU64,
}

/// One file's session.
#[derive(Debug)]
struct Session {
    /// Its file.
    key: LiveKey,
    /// `None` until the first person has loaded the document.
    state: tokio::sync::Mutex<Option<SessionState>>,
    /// What goes to everyone in it.
    events: broadcast::Sender<Event>,
}

/// A message for a session's browsers.
#[derive(Debug, Clone)]
struct Event {
    /// Who it is for.
    to: To,
    /// The CBOR message.
    frame: Bytes,
    /// Whether the connection ends after it.
    ends: Ends,
}

/// Who an [`Event`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    /// Everyone.
    All,
    /// One connection.
    One(u64),
    /// Everyone but one connection.
    Others(u64),
}

impl To {
    /// Whether connection `id` takes it.
    #[must_use]
    fn takes(self, id: u64) -> bool {
        match self {
            Self::All => true,
            Self::One(one) => one == id,
            Self::Others(other) => other != id,
        }
    }
}

/// Whether a connection ends after an [`Event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    /// It goes on.
    No,
    /// It ends.
    Yes,
}

/// Whether a session goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    /// It does.
    No,
    /// It is over; anyone arriving starts a new one.
    Yes,
}

/// A session's document and people.
#[derive(Debug)]
struct SessionState {
    /// The document as it stands.
    document: LiveDocument,
    /// The file's version the document was last saved as, or opened at.
    version: i64,
    /// The revision saved.
    saved: u64,
    /// Who is in it, by connection.
    people: Vec<Member>,
    /// Who made the last change: the new version is saved as theirs.
    last_editor: Option<Place>,
    /// When the last change was made.
    changed_at: Instant,
    /// When it was last saved, or opened.
    saved_at: Instant,
    /// When its people were last checked.
    checked_at: Instant,
    /// Whether it is over.
    over: Over,
}

/// Someone in a session.
#[derive(Debug)]
struct Member {
    /// As the others see them.
    person: LivePerson,
    /// Their session cookie's token, checked again at each save.
    token: SessionToken,
    /// Who they are and how they reach the file.
    place: Place,
}

/// A person, and the file as they reach it.
#[derive(Debug, Clone)]
struct Place {
    /// The person.
    user: UserRecord,
    /// The library or folder share they reach it through.
    library: LibraryId,
    /// Its path there.
    path: EntryPath,
}

/// The document of a session.
#[derive(Debug, Clone)]
enum LiveDocument {
    /// A spreadsheet.
    Sheet(Box<SheetAuthority>),
    /// A text document.
    Text(Box<TextAuthority>),
}

impl LiveDocument {
    /// Opens `bytes` as `kind`.
    fn open(kind: LiveKind, bytes: &[u8]) -> Result<Self, String> {
        let limits = Limits::default();
        Ok(match kind {
            LiveKind::Sheet => Self::Sheet(Box::new(SheetAuthority::new(
                Spreadsheet::open(bytes, &limits).map_err(|error| error.to_string())?,
            ))),
            LiveKind::Text => Self::Text(Box::new(TextAuthority::new(
                Editor::open(bytes, &limits).map_err(|error| error.to_string())?,
            ))),
        })
    }

    /// The last revision made.
    #[must_use]
    fn revision(&self) -> u64 {
        match self {
            Self::Sheet(sheet) => sheet.revision(),
            Self::Text(text) => text.revision(),
        }
    }

    /// The document's file as it stands.
    fn to_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Sheet(sheet) => sheet.spreadsheet().to_bytes(),
            Self::Text(text) => text.editor().to_bytes(),
        }
        .map_err(|error| error.to_string())
    }

    /// Makes a change sent on `revision`.
    fn receive(
        &mut self,
        revision: u64,
        ops: LiveOps,
        now: f64,
    ) -> Result<LiveChange, LiveRefusal> {
        match (self, ops) {
            (Self::Sheet(sheet), LiveOps::Sheet(ops)) => sheet
                .receive(revision, ops, now)
                .map(LiveChange::Sheet)
                .map_err(|refusal| match refusal {
                    Refusal::Behind => LiveRefusal::Behind,
                    Refusal::BadChange | Refusal::Failed(_) => LiveRefusal::Bad,
                }),
            (Self::Text(text), LiveOps::Text(ops)) => text
                .receive(revision, ops)
                .map(LiveChange::Text)
                .map_err(|refusal| match refusal {
                    TextRefusal::Behind => LiveRefusal::Behind,
                    TextRefusal::BadChange | TextRefusal::Failed(_) => LiveRefusal::Bad,
                }),
            _ => Err(LiveRefusal::Bad),
        }
    }
}

/// The document's file as it stands, written away from the async
/// threads.
async fn document_bytes(document: &LiveDocument) -> Result<Vec<u8>, String> {
    let document = document.clone();
    tokio::task::spawn_blocking(move || document.to_bytes())
        .await
        .map_err(|error| error.to_string())?
}

/// Now as a spreadsheet counts days, in UTC.
#[must_use]
fn server_now() -> f64 {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    seconds / 86_400.0 + DAYS_BEFORE_1970
}

/// The `now` a browser sends, kept within a time zone of the server's.
#[must_use]
fn browser_now(now: f64) -> f64 {
    let server = server_now();
    if now.is_finite() {
        now.clamp(server - TIME_ZONE_DAYS, server + TIME_ZONE_DAYS)
    } else {
        server
    }
}

/// A message as CBOR, for sending.
#[must_use]
fn frame(message: &ToClient) -> Bytes {
    // Writing to memory doesn't fail.
    Bytes::from(larder_odf::encode_live(message).unwrap_or_default())
}

impl LiveHub {
    /// The session of `key`, made if there is none.
    async fn session(&self, key: LiveKey) -> Arc<Session> {
        let mut sessions = self.sessions.lock().await;
        Arc::clone(sessions.entry(key).or_insert_with(|| {
            Arc::new(Session {
                key,
                state: tokio::sync::Mutex::new(None),
                events: broadcast::channel(BACKLOG).0,
            })
        }))
    }

    /// Forgets `session`, if it is still the one of its file.
    async fn forget(&self, session: &Arc<Session>) {
        let mut sessions = self.sessions.lock().await;
        if sessions
            .get(&session.key)
            .is_some_and(|open| Arc::ptr_eq(open, session))
        {
            sessions.remove(&session.key);
        }
    }

    /// How many sessions are open.
    #[must_use]
    pub async fn open_sessions(&self) -> usize {
        self.sessions.lock().await.len()
    }
}

/// The query of a live session's address.
#[derive(Debug, Deserialize)]
pub struct LiveQuery {
    /// The file's path in the library or folder share.
    path: String,
}

/// `GET /libraries/{library}/live?path=/a/b.ods`: the WebSocket of the
/// file's live session. Only from Larder's own pages: browsers send
/// cookies with WebSockets from any site, so the origin must be ours.
pub async fn live(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<LiveQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    if !crate::origin_check::is_own_origin(&headers, state.public_origin.as_deref()) {
        return Ok((StatusCode::FORBIDDEN, "cross-origin request rejected").into_response());
    }
    let library = crate::api::library_id(&library)?;
    let path = crate::api::entry_path(&query.path)?;
    let token = larder_service::session_token_from_headers(&headers)
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "not logged in".to_owned()))?;
    let file = larder_service::live_file(&state.services.database, &user, library, &path)
        .await?
        .ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "only .ods and .odt files are edited together".to_owned(),
            )
        })?;
    let place = Place {
        user,
        library,
        path,
    };
    Ok(upgrade
        .max_message_size(MAX_TO_SERVER)
        .max_frame_size(MAX_TO_SERVER)
        .on_upgrade(move |socket| connection(socket, state, place, token, file)))
}

/// Sends `frame`, unless the browser takes too long: whether it went.
async fn send(socket: &mut WebSocket, frame: Bytes) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, socket.send(Message::Binary(frame))).await,
        Ok(Ok(()))
    )
}

/// One browser's connection, from the welcome to leaving.
async fn connection(
    mut socket: WebSocket,
    state: AppState,
    place: Place,
    token: SessionToken,
    file: LiveFile,
) {
    let joined = match join(&state, place, token, file).await {
        Ok(joined) => joined,
        Err(message) => {
            // Leaving anyway.
            let _ = send(&mut socket, message).await;
            return;
        }
    };
    let Joined {
        session,
        id,
        access,
        mut events,
        welcome,
    } = joined;
    let mut open = send(&mut socket, welcome).await;
    while open {
        tokio::select! {
            // What the session sent first: a refusal must not overtake
            // the confirmations of changes made before it.
            biased;
            event = events.recv() => {
                open = match event {
                    Ok(event) if event.to.takes(id) => {
                        send(&mut socket, event.frame).await && event.ends == Ends::No
                    }
                    Ok(_) => true,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Leaving anyway.
                        let _ = send(&mut socket, frame(&ToClient::End { reason: LiveEnd::Behind })).await;
                        false
                    }
                    Err(broadcast::error::RecvError::Closed) => false,
                };
            }
            message = socket.recv() => {
                open = match message {
                    Some(Ok(Message::Binary(bytes))) => match changed(&session, id, access, bytes).await {
                        Some(reply) => send(&mut socket, reply).await,
                        None => true,
                    },
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => true,
                    // Text, a close, an error or the end.
                    _ => false,
                };
            }
        }
    }
    leave(&state, &session, id).await;
}

/// What joining a session gives a connection.
struct Joined {
    /// The session.
    session: Arc<Session>,
    /// The connection's number in it.
    id: u64,
    /// What the person may do.
    access: LiveAccess,
    /// What the session sends.
    events: broadcast::Receiver<Event>,
    /// The first message.
    welcome: Bytes,
}

/// Joins the file's session, starting it if there is none: the welcome,
/// or a message saying why not.
async fn join(
    state: &AppState,
    place: Place,
    token: SessionToken,
    file: LiveFile,
) -> Result<Joined, Bytes> {
    let gone = || {
        frame(&ToClient::End {
            reason: LiveEnd::Gone,
        })
    };
    let services = &state.services;
    loop {
        let session = state.live.session(file.key).await;
        let mut guard = session.state.lock().await;
        if guard.as_ref().is_some_and(|open| open.over == Over::Yes) {
            drop(guard);
            state.live.forget(&session).await;
            continue;
        }
        // The file as it is now, under the session's lock: no save
        // runs meanwhile.
        let now = match larder_service::live_file(
            &services.database,
            &place.user,
            place.library,
            &place.path,
        )
        .await
        {
            Ok(Some(now)) if now.key == file.key => now,
            _ => {
                let empty = guard.as_ref().is_none_or(|open| open.people.is_empty());
                drop(guard);
                if empty {
                    state.live.forget(&session).await;
                }
                return Err(gone());
            }
        };
        if let Some(open) = guard.as_mut()
            && open.version != now.version
        {
            // Saved from elsewhere: the session's changes since lose.
            end(&session, open, LiveEnd::Replaced);
            drop(guard);
            state.live.forget(&session).await;
            continue;
        }
        if guard.is_none() {
            match load(state, &place, file.kind).await {
                Some((document, version)) => {
                    *guard = Some(SessionState {
                        document,
                        version,
                        saved: 0,
                        people: Vec::new(),
                        last_editor: None,
                        changed_at: Instant::now(),
                        saved_at: Instant::now(),
                        checked_at: Instant::now(),
                        over: Over::No,
                    });
                }
                None => {
                    drop(guard);
                    state.live.forget(&session).await;
                    return Err(gone());
                }
            }
        }
        let Some(open) = guard.as_mut() else {
            continue;
        };
        let tabs = open
            .people
            .iter()
            .filter(|member| member.place.user.id == place.user.id)
            .count();
        if open.people.len() >= MAX_LIVE_PEOPLE || tabs >= MAX_LIVE_TABS {
            return Err(frame(&ToClient::End {
                reason: LiveEnd::Gone,
            }));
        }
        let Ok(document) = document_bytes(&open.document).await else {
            let empty = open.people.is_empty();
            drop(guard);
            if empty {
                state.live.forget(&session).await;
            }
            return Err(gone());
        };
        let id = state.live.next.fetch_add(1, Ordering::Relaxed);
        let events = session.events.subscribe();
        let first = open.people.is_empty();
        open.people.push(Member {
            person: LivePerson {
                id,
                name: place.user.display_name.clone(),
                access: now.access,
            },
            token,
            place,
        });
        let revision = open.document.revision();
        let version = open.version;
        let welcome = tokio::task::spawn_blocking(move || {
            frame(&ToClient::Welcome {
                you: id,
                revision,
                version,
                document: larder_odf::Bytes(document),
            })
        })
        .await
        .unwrap_or_else(|_| gone());
        tell_people(&session, open);
        drop(guard);
        if first {
            let saver = Arc::clone(&session);
            let saving = state.clone();
            tokio::spawn(async move { keep_saving(saving, saver).await });
        }
        return Ok(Joined {
            session,
            id,
            access: now.access,
            events,
            welcome,
        });
    }
}

/// The document of the file `place` names, opened, with its version.
async fn load(state: &AppState, place: &Place, kind: LiveKind) -> Option<(LiveDocument, i64)> {
    let services = &state.services;
    let store = Arc::clone(services.chunks.store());
    let (bytes, version) = larder_service::live_document(
        &services.database,
        store,
        &place.user,
        place.library,
        &place.path,
    )
    .await
    .ok()??;
    let document = tokio::task::spawn_blocking(move || LiveDocument::open(kind, &bytes))
        .await
        .ok()?
        .ok()?;
    Some((document, version))
}

/// Makes a change connection `id` sent: the reply for it alone, if any.
async fn changed(session: &Session, id: u64, access: LiveAccess, bytes: Bytes) -> Option<Bytes> {
    let refused = |reason| Some(frame(&ToClient::Refused { reason }));
    // A watcher sends where they are, and nothing larger.
    if access == LiveAccess::Watch && bytes.len() > MAX_CURSOR_MESSAGE {
        return refused(LiveRefusal::ReadOnly);
    }
    let decoded =
        tokio::task::spawn_blocking(move || larder_odf::decode_live::<ToServer>(&bytes)).await;
    let (revision, ops, now) = match decoded {
        Ok(Ok(ToServer::Change { revision, ops, now })) => (revision, ops, now),
        Ok(Ok(ToServer::Cursor { at })) => {
            moved(session, id, at).await;
            return None;
        }
        _ => return refused(LiveRefusal::Bad),
    };
    if access == LiveAccess::Watch {
        return refused(LiveRefusal::ReadOnly);
    }
    let mut guard = session.state.lock().await;
    let open = guard.as_mut()?;
    // Someone let go may still have changes on their way.
    let place = open
        .people
        .iter()
        .find(|member| member.person.id == id)?
        .place
        .clone();
    if open.over == Over::Yes {
        return None;
    }
    match open.document.receive(revision, ops, browser_now(now)) {
        Ok(change) => {
            open.last_editor = Some(place);
            open.changed_at = Instant::now();
            // Nobody listening is no one to tell.
            let _ = session.events.send(Event {
                to: To::All,
                frame: frame(&ToClient::Confirmed { change, author: id }),
                ends: Ends::No,
            });
            None
        }
        Err(reason) => refused(reason),
    }
}

/// Tells the others in the session where connection `id`'s selection is.
async fn moved(session: &Session, id: u64, at: LiveCursor) {
    let guard = session.state.lock().await;
    // Someone let go is no longer anywhere.
    if guard.as_ref().is_some_and(|open| {
        open.over == Over::No && open.people.iter().any(|member| member.person.id == id)
    }) {
        // Nobody listening is no one to tell.
        let _ = session.events.send(Event {
            to: To::Others(id),
            frame: frame(&ToClient::Cursor { id, at }),
            ends: Ends::No,
        });
    }
}

/// Tells everyone in the session who is in it.
fn tell_people(session: &Session, open: &SessionState) {
    let people = open
        .people
        .iter()
        .map(|member| member.person.clone())
        .collect();
    // Nobody listening is no one to tell.
    let _ = session.events.send(Event {
        to: To::All,
        frame: frame(&ToClient::People { people }),
        ends: Ends::No,
    });
}

/// Ends the session for everyone, `reason` said.
fn end(session: &Session, open: &mut SessionState, reason: LiveEnd) {
    open.over = Over::Yes;
    // Nobody listening is no one to tell.
    let _ = session.events.send(Event {
        to: To::All,
        frame: frame(&ToClient::End { reason }),
        ends: Ends::Yes,
    });
}

/// Connection `id` left: the session saves and ends if it was the last.
async fn leave(state: &AppState, session: &Arc<Session>, id: u64) {
    let mut guard = session.state.lock().await;
    let Some(open) = guard.as_mut() else {
        drop(guard);
        state.live.forget(session).await;
        return;
    };
    open.people.retain(|member| member.person.id != id);
    if !open.people.is_empty() {
        tell_people(session, open);
        return;
    }
    if open.over == Over::No {
        if save(state, session, open).await == Saved::Failed {
            tracing::error!("the last changes of a live document were lost: the last save failed");
        }
        open.over = Over::Yes;
    }
    drop(guard);
    state.live.forget(session).await;
}

/// Saves the session [`SAVE_AFTER`] its last change, or every
/// [`SAVE_EVERY`] while changes go on, and checks every [`SAVE_EVERY`]
/// that its people may still be in it, until it ends.
async fn keep_saving(state: AppState, session: Arc<Session>) {
    let mut ticks = tokio::time::interval(TICK);
    // The first tick is at once.
    ticks.tick().await;
    loop {
        ticks.tick().await;
        let mut guard = session.state.lock().await;
        let Some(open) = guard.as_mut() else {
            return;
        };
        if open.over == Over::Yes {
            return;
        }
        if open.checked_at.elapsed() >= SAVE_EVERY {
            check_people(&state, &session, open).await;
            open.checked_at = Instant::now();
        }
        let due = open.changed_at.elapsed() >= SAVE_AFTER || open.saved_at.elapsed() >= SAVE_EVERY;
        if due && open.over == Over::No && save(&state, &session, open).await == Saved::Failed {
            // Told in the log; tried again a while later, not every tick.
            open.changed_at = Instant::now() + RETRY_AFTER;
            open.saved_at = Instant::now();
        }
    }
}

/// Lets go of anyone whose sign-in ended, or who may no longer see the
/// file as they joined it.
async fn check_people(state: &AppState, session: &Session, open: &mut SessionState) {
    let database = &state.services.database;
    let mut gone = Vec::new();
    for member in &open.people {
        let signed_in = larder_service::session_user(database, &member.token)
            .await
            .ok()
            .flatten()
            .is_some_and(|user| user.id == member.place.user.id);
        let may_see = signed_in
            && matches!(
                larder_service::live_file(database, &member.place.user, member.place.library, &member.place.path).await,
                Ok(Some(file)) if file.key == session.key && file.access == member.person.access
            );
        if !may_see {
            gone.push(member.person.id);
        }
    }
    if gone.is_empty() {
        return;
    }
    open.people
        .retain(|member| !gone.contains(&member.person.id));
    for id in gone {
        // Nobody listening is no one to tell.
        let _ = session.events.send(Event {
            to: To::One(id),
            frame: frame(&ToClient::End {
                reason: LiveEnd::Gone,
            }),
            ends: Ends::Yes,
        });
    }
    tell_people(session, open);
}

/// What a save did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Saved {
    /// Saved, or nothing to save.
    Done,
    /// Not saved; the session goes on, or ended.
    Failed,
}

/// Saves the document as a new version if it changed since the last
/// save: as the person who made the last change, or if they may no
/// longer, as someone in the session who may.
async fn save(state: &AppState, session: &Session, open: &mut SessionState) -> Saved {
    let revision = open.document.revision();
    if revision == open.saved {
        return Saved::Done;
    }
    let bytes = match document_bytes(&open.document).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::error!("a live document can't be written: {error}");
            return Saved::Failed;
        }
    };
    let editors: Vec<Place> = open
        .people
        .iter()
        .filter(|member| member.person.access == LiveAccess::Edit)
        .map(|member| member.place.clone())
        .collect();
    let mut tried: Vec<UserId> = Vec::new();
    for place in open.last_editor.iter().cloned().chain(editors) {
        if tried.contains(&place.user.id) {
            continue;
        }
        tried.push(place.user.id);
        let saved = larder_service::save_live(
            &state.services.database,
            &state.services.chunks,
            &place.user,
            place.library,
            &place.path,
            bytes.clone(),
            open.version,
        )
        .await;
        match saved {
            Ok(committed) => {
                open.version = committed.file_version_id;
                open.saved = revision;
                open.saved_at = Instant::now();
                // Nobody listening is no one to tell.
                let _ = session.events.send(Event {
                    to: To::All,
                    frame: frame(&ToClient::Saved {
                        version: open.version,
                        revision,
                    }),
                    ends: Ends::No,
                });
                return Saved::Done;
            }
            Err(FilesError::Changed | FilesError::NotFound) => {
                end(session, open, LiveEnd::Replaced);
                return Saved::Failed;
            }
            // This person may no longer write it: someone else may.
            Err(FilesError::ReadOnly | FilesError::LibraryNotFound | FilesError::Encrypted) => {}
            Err(error) => {
                tracing::error!("a live document wasn't saved: {error}");
                return Saved::Failed;
            }
        }
    }
    // Nobody here may write it any more.
    end(session, open, LiveEnd::Gone);
    Saved::Failed
}

#[cfg(test)]
mod tests {
    use super::TIME_ZONE_DAYS;
    use super::browser_now;
    use super::server_now;

    #[test]
    fn a_browsers_now_stays_within_a_time_zone() {
        let server = server_now();
        let near = server + 0.25;
        assert!(
            (browser_now(near) - near).abs() < 0.01,
            "a time zone away is kept"
        );
        assert!(
            browser_now(server + 30.0) <= server + TIME_ZONE_DAYS + 0.01,
            "the future is cut"
        );
        assert!(
            browser_now(0.0) >= server - TIME_ZONE_DAYS - 0.01,
            "the past is cut"
        );
        assert!(
            (browser_now(f64::NAN) - server).abs() < 0.01,
            "not a number is now"
        );
    }
}
