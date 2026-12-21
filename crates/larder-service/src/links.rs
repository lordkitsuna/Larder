//! Share links (D-035): anyone with the link reaches one file or folder,
//! as the link's maker would. Opening a link resolves it to the maker, the
//! scope they made it through and the item's path inside that scope; the
//! ordinary service functions then run as the maker, so every access rule
//! (and the maker losing access) applies unchanged.

use crate::attempts::Attempts;
use crate::attempts::ClientAddress;
use std::time::Duration;
use std::time::SystemTime;

use http::HeaderMap;
use http::HeaderValue;
use http::header;
use larder_core::Access;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::LinkKind;
use larder_db::LinkRecord;
use larder_db::NewLink;
use larder_db::UserRecord;

use crate::libraries::FilesError;
use crate::libraries::path_in;
use crate::libraries::scope;
use crate::password::MAX_PASSWORD_LENGTH;
use crate::password::MIN_PASSWORD_LENGTH;
use crate::password::hash_password;
use crate::password::verify_password;
use crate::session_cookie::CookieScheme;

/// The longest a link may be set to last.
pub const MAX_LINK_DAYS: u32 = 3650;

/// How long a link stays unlocked in a browser after its password.
const UNLOCKED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// Unknown, deleted, its item deleted, or its maker lost access: the
    /// visitor isn't told which.
    #[error("this link doesn't exist or was removed")]
    NotFound,
    #[error("this link has expired")]
    Expired,
    #[error("this link needs its password")]
    PasswordNeeded,
    #[error("wrong password")]
    WrongPassword,
    #[error(transparent)]
    TooManyAttempts(#[from] crate::attempts::TooManyAttempts),
    #[error("a link password needs {MIN_PASSWORD_LENGTH} to {MAX_PASSWORD_LENGTH} characters")]
    BadPassword,
    #[error("a link lasts 1 to {MAX_LINK_DAYS} days")]
    BadExpiry,
    #[error("this item already has a link; delete it to make a new one")]
    Exists,
    #[error(transparent)]
    Files(#[from] FilesError),
}

impl From<DatabaseError> for LinkError {
    fn from(error: DatabaseError) -> Self {
        Self::Files(error.into())
    }
}

/// How to make a link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkOptions {
    /// Visitors must type it first.
    pub password: Option<String>,
    /// The link stops working after this many days.
    pub expire_days: Option<u32>,
    /// A download link to a folder: visitors may add files too (D-060).
    pub allow_upload: bool,
}

/// What to change in a link (D-060); `None` keeps a setting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkEdit {
    /// A new password, or `Some(None)` for none.
    pub password: Option<Option<String>>,
    /// Days from now until it expires, or `Some(None)` for never.
    pub expire_days: Option<Option<u32>>,
    /// Whether a folder's download link takes uploads.
    pub allow_upload: Option<bool>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// 128 random bits as 32 hex digits.
fn new_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random number generator must work");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_token(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Makes a download link to the file or folder at `path` of the library
/// (or folder share) `id`; the user needs write access there.
pub async fn create_download_link(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    options: LinkOptions,
) -> Result<LinkRecord, LinkError> {
    create_link(database, user, id, path, options, LinkKind::Download).await
}

/// Makes an upload link to the folder at `path` (D-037): visitors add
/// files to it and see nothing of it.
pub async fn create_upload_link(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    options: LinkOptions,
) -> Result<LinkRecord, LinkError> {
    create_link(database, user, id, path, options, LinkKind::Upload).await
}

async fn create_link(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    options: LinkOptions,
    kind: LinkKind,
) -> Result<LinkRecord, LinkError> {
    let scope = scope(database, user, id, Access::ReadWrite).await?;
    // The server can't serve what it can't read (D-039).
    scope.plain()?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    if (kind == LinkKind::Upload || options.allow_upload) && !entry.is_folder {
        return Err(FilesError::NotAFolder.into());
    }
    if database
        .link_of_node(user.id, scope.id(), entry.node_id, kind)
        .await?
        .is_some()
    {
        return Err(LinkError::Exists);
    }
    let expires_at = expiry(options.expire_days)?;
    let password_hash = match options.password {
        None => None,
        Some(password) => Some(link_password_hash(password).await?),
    };
    let token = new_token();
    Ok(database
        .create_link(&NewLink {
            token: &token,
            library: scope.id(),
            scope: id,
            node: entry.node_id,
            maker: user.id,
            kind,
            allows_upload: options.allow_upload && kind == LinkKind::Download,
            password_hash: password_hash.as_deref(),
            expires_at,
        })
        .await?)
}

/// When a link made now for `days` expires.
fn expiry(days: Option<u32>) -> Result<Option<i64>, LinkError> {
    match days {
        None => Ok(None),
        Some(days @ 1..=MAX_LINK_DAYS) => Ok(Some(now() + i64::from(days) * 86_400)),
        Some(_) => Err(LinkError::BadExpiry),
    }
}

/// The stored hash of a link's new `password`, if it is long enough.
async fn link_password_hash(password: String) -> Result<String, LinkError> {
    let length = password.chars().count();
    if length < MIN_PASSWORD_LENGTH || password.len() > MAX_PASSWORD_LENGTH {
        return Err(LinkError::BadPassword);
    }
    Ok(
        tokio::task::spawn_blocking(move || hash_password(&password))
            .await
            .map_err(|_| FilesError::Storage("hashing the password failed".to_owned()))?,
    )
}

/// Changes a link the user made (D-060). A new password (or none) ends
/// the unlocking of browsers that gave the old one. Uploads can be
/// allowed only on a folder's download link.
pub async fn edit_link(
    database: &Database,
    user: &UserRecord,
    token: &str,
    edit: LinkEdit,
) -> Result<LinkRecord, LinkError> {
    if !is_token(token) {
        return Err(LinkError::NotFound);
    }
    let link = database
        .link(token)
        .await?
        .filter(|link| link.maker == user.id)
        .ok_or(LinkError::NotFound)?;
    if edit.allow_upload == Some(true) && !link.allows_upload {
        if link.kind != LinkKind::Download {
            return Err(LinkError::NotFound);
        }
        // Uploading needs write access, as making the link did.
        scope(database, user, link.scope, Access::ReadWrite).await?;
        let real = path_in(database, link.library, link.node).await?;
        let entry = database
            .resolve_path(link.library, real.names())
            .await?
            .ok_or(FilesError::NotFound)?;
        if !entry.is_folder {
            return Err(FilesError::NotAFolder.into());
        }
    }
    let expires_at = match edit.expire_days {
        None => None,
        Some(days) => Some(expiry(days)?),
    };
    let password_hash = match edit.password {
        None => None,
        Some(None) => Some(None),
        Some(Some(password)) => Some(Some(link_password_hash(password).await?)),
    };
    database
        .update_link(
            user.id,
            token,
            &larder_db::LinkChange {
                password_hash: password_hash.as_ref().map(Option::as_deref),
                expires_at,
                allows_upload: edit
                    .allow_upload
                    .map(|allow| allow && link.kind == LinkKind::Download),
            },
        )
        .await?
        .ok_or(LinkError::NotFound)
}

/// The user's download link to the item at `path`, if they made one.
pub async fn download_link_of(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<LinkRecord>, LinkError> {
    link_of(database, user, id, path, LinkKind::Download).await
}

/// The user's upload link to the folder at `path`, if they made one.
pub async fn upload_link_of(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<LinkRecord>, LinkError> {
    link_of(database, user, id, path, LinkKind::Upload).await
}

async fn link_of(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    kind: LinkKind,
) -> Result<Option<LinkRecord>, LinkError> {
    let scope = scope(database, user, id, Access::Read).await?;
    let entry = database
        .resolve_path(scope.id(), scope.real(path)?.names())
        .await?
        .ok_or(FilesError::NotFound)?;
    Ok(database
        .link_of_node(user.id, scope.id(), entry.node_id, kind)
        .await?)
}

/// Deletes a link the user made.
pub async fn delete_link(
    database: &Database,
    user: &UserRecord,
    token: &str,
) -> Result<(), LinkError> {
    if is_token(token) && database.delete_link(user.id, token).await? {
        Ok(())
    } else {
        Err(LinkError::NotFound)
    }
}

/// A working link: whom to act as, and where.
#[derive(Debug, Clone)]
pub struct OpenLink {
    pub link: LinkRecord,
    /// The link's maker: what the link reaches, it reaches as them.
    pub maker: UserRecord,
    /// The library or folder share the maker made it through.
    pub scope: LibraryId,
    /// The item's path inside that scope.
    pub path: EntryPath,
    /// The item's name.
    pub name: String,
    pub is_folder: bool,
}

/// Opens the link `token`, if it works: it exists, hasn't expired, its item
/// exists and its maker can still read it. The password is checked
/// separately ([`is_unlocked`]).
pub async fn open_link(database: &Database, token: &str) -> Result<OpenLink, LinkError> {
    if !is_token(token) {
        return Err(LinkError::NotFound);
    }
    let link = database.link(token).await?.ok_or(LinkError::NotFound)?;
    if link
        .expires_at
        .is_some_and(|expires_at| expires_at <= now())
    {
        return Err(LinkError::Expired);
    }
    let maker = database
        .user_by_id(link.maker)
        .await?
        .ok_or(LinkError::NotFound)?;
    let gone = |error: FilesError| match error {
        FilesError::Database(_) | FilesError::Storage(_) => LinkError::Files(error),
        _ => LinkError::NotFound,
    };
    let scope = scope(database, &maker, link.scope, Access::Read)
        .await
        .map_err(gone)?;
    let real = path_in(database, link.library, link.node)
        .await
        .map_err(gone)?;
    let path = scope.inside(&real).ok_or(LinkError::NotFound)?;
    let entry = database
        .resolve_path(link.library, real.names())
        .await?
        .ok_or(LinkError::NotFound)?;
    let name = match real.names().last() {
        Some(name) => name.to_string(),
        None => scope.library.name.to_string(),
    };
    Ok(OpenLink {
        scope: link.scope,
        is_folder: entry.is_folder,
        link,
        maker,
        path,
        name,
    })
}

/// One of the user's links, for the Links list in Share Admin (D-038).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeLink {
    pub link: LinkRecord,
    /// Where its item is as the maker sees it; `None` while the item is
    /// deleted or the maker can no longer read it (the link doesn't work).
    pub place: Option<LinkPlace>,
}

/// Where a link's item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlace {
    /// The library or folder share the link was made through.
    pub scope: LibraryId,
    /// The library's name, or the shared folder's.
    pub scope_name: String,
    /// The item's path inside the scope.
    pub path: EntryPath,
    pub is_folder: bool,
}

/// All links `user` has made, newest first.
pub async fn my_links(database: &Database, user: &UserRecord) -> Result<Vec<MadeLink>, LinkError> {
    let links = database.links_of_maker(user.id).await?;
    let mut made = Vec::with_capacity(links.len());
    for link in links {
        let place = link_place(database, user, &link).await?;
        made.push(MadeLink { link, place });
    }
    Ok(made)
}

async fn link_place(
    database: &Database,
    user: &UserRecord,
    link: &LinkRecord,
) -> Result<Option<LinkPlace>, LinkError> {
    let found = async {
        let scope = scope(database, user, link.scope, Access::Read).await?;
        let real = path_in(database, link.library, link.node).await?;
        Ok::<_, FilesError>((scope, real))
    };
    let (scope, real) = match found.await {
        Ok(found) => found,
        Err(error @ (FilesError::Database(_) | FilesError::Storage(_))) => {
            return Err(LinkError::Files(error));
        }
        Err(_) => return Ok(None),
    };
    let Some(path) = scope.inside(&real) else {
        return Ok(None);
    };
    let Some(entry) = database.resolve_path(link.library, real.names()).await? else {
        return Ok(None);
    };
    let scope_name = match scope.folder_name() {
        Some(name) => name.to_string(),
        None => scope.library.name.to_string(),
    };
    Ok(Some(LinkPlace {
        scope: link.scope,
        scope_name,
        path,
        is_folder: entry.is_folder,
    }))
}

/// Whether visitors may add files through the link: an upload link, or a
/// folder's download link that allows it (D-060).
pub fn takes_uploads(link: &OpenLink) -> bool {
    link.is_folder && (link.link.kind == LinkKind::Upload || link.link.allows_upload)
}

/// Uploads a file called `name` through a link, as the link's maker, into
/// the folder `inside` the linked folder (`/` for the folder itself; an
/// upload link takes files there only); a taken name gets a number, so
/// nothing is ever replaced. Returns the name it got.
pub async fn upload_through_link<S, B, E>(
    database: &Database,
    writer: &crate::ChunkWriter,
    link: &OpenLink,
    inside: &EntryPath,
    name: &larder_core::EntryName,
    body: S,
) -> Result<larder_core::EntryName, LinkError>
where
    S: futures::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    if !takes_uploads(link) || (link.link.kind == LinkKind::Upload && !inside.is_root()) {
        return Err(LinkError::NotFound);
    }
    let committed = crate::uploads::upload_stream_as(
        database,
        writer,
        &link.maker,
        link.scope,
        &link.path.concat(inside).join(name.clone()),
        body,
        larder_db::SaveAs::NewFile,
    )
    .await?;
    Ok(committed.name)
}

/// Counts a visit to the link's page.
pub async fn count_link_view(database: &Database, link: &OpenLink) -> Result<(), LinkError> {
    Ok(database.count_link_view(&link.link.token).await?)
}

/// Counts a download through the link.
pub async fn count_link_download(database: &Database, link: &OpenLink) -> Result<(), LinkError> {
    Ok(database.count_link_download(&link.link.token).await?)
}

/// The cookie value that shows a browser typed the link's password: a
/// keyed hash of the token under a key derived from the password's hash,
/// so it can't be made without the database and changes with the
/// password.
fn unlock_value(link: &LinkRecord) -> Option<blake3::Hash> {
    let hash = link.password_hash.as_ref()?;
    let key = blake3::derive_key("larder share link unlock 2026-12", hash.as_bytes());
    Some(blake3::keyed_hash(&key, link.token.as_bytes()))
}

fn cookie_name(token: &str) -> String {
    format!("larder_link_{token}")
}

/// Whether the request may use the link: it has no password, or the
/// request carries the cookie [`unlock`] set.
pub fn is_unlocked(link: &OpenLink, headers: &HeaderMap) -> bool {
    let Some(expected) = unlock_value(&link.link) else {
        return true;
    };
    let name = cookie_name(&link.link.token);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(cookie, _)| *cookie == name)
        .filter_map(|(_, value)| blake3::Hash::from_hex(value).ok())
        // `blake3::Hash` compares in constant time.
        .any(|value| value == expected)
}

/// Checks the link's password; on success, the `Set-Cookie` value that
/// unlocks the link in this browser for a day. Refused after too many
/// wrong passwords from `from` (D-038).
///
/// # Panics
/// Never: the cookie is hex digits and fixed attributes.
pub async fn unlock(
    link: &OpenLink,
    password: String,
    scheme: CookieScheme,
    attempts: &Attempts,
    from: Option<ClientAddress>,
) -> Result<HeaderValue, LinkError> {
    let (Some(hash), Some(value)) = (link.link.password_hash.clone(), unlock_value(&link.link))
    else {
        return Err(LinkError::NotFound);
    };
    let target = format!("link:{}", link.link.token);
    attempts.check(&target, from)?;
    let matches = password.len() <= MAX_PASSWORD_LENGTH
        && tokio::task::spawn_blocking(move || verify_password(&password, &hash))
            .await
            .map_err(|_| FilesError::Storage("checking the password failed".to_owned()))?;
    if !matches {
        attempts.failed(&target, from);
        return Err(LinkError::WrongPassword);
    }
    attempts.succeeded(&target, from);
    let cookie = format!(
        "{}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{}",
        cookie_name(&link.link.token),
        value.to_hex(),
        UNLOCKED_FOR.as_secs(),
        scheme.attribute(),
    );
    Ok(
        HeaderValue::from_str(&cookie)
            .expect("hex digits and fixed attributes form a valid header"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_32_hex_digits() {
        let token = new_token();
        assert!(is_token(&token), "{token}");
        assert_ne!(token, new_token());
        for bad in [
            "",
            "0123",
            &"g".repeat(32),
            &"A".repeat(32),
            &"a".repeat(33),
        ] {
            assert!(!is_token(bad), "{bad}");
        }
    }
}
