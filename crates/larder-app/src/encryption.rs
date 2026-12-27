//! Encrypted libraries in the browser (D-007, D-039): making a library key
//! and wrapping it under a password, unlocking, changing the password, and
//! keeping unlocked keys for the tab (`sessionStorage`) or, with "Remember
//! this device", until logout (`localStorage`). The server only ever sees
//! the wrapped key, its salt and costs, and the key's fingerprint.

use larder_crypto::CryptoError;
use larder_crypto::KdfParams;
use larder_crypto::Key;
use leptos::prelude::*;
use serde::Deserialize;
use serde::Serialize;

/// Where stored keys are named: this, then the library's id.
const STORAGE_PREFIX: &str = "larder-library-key-";

/// What turns a library's password into its key, as the server keeps it;
/// byte strings in hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryKeyInfo {
    pub salt: String,
    pub memory_kib: i32,
    pub iterations: i32,
    pub parallelism: i32,
    pub wrapped_key: String,
    pub key_check: String,
}

#[cfg(feature = "ssr")]
mod server {
    use leptos::prelude::ServerFnError;

    use super::LibraryKeyInfo;

    pub fn record(info: LibraryKeyInfo) -> Result<larder_service::LibraryKeyRecord, ServerFnError> {
        let bytes = |hex: &str| {
            super::from_hex(hex)
                .ok_or_else(|| ServerFnError::new("The library's key data is not valid."))
        };
        Ok(larder_service::LibraryKeyRecord {
            salt: bytes(&info.salt)?,
            kdf_memory_kib: info.memory_kib,
            kdf_iterations: info.iterations,
            kdf_parallelism: info.parallelism,
            wrapped_key: bytes(&info.wrapped_key)?,
            key_check: bytes(&info.key_check)?,
        })
    }

    /// Stores the sealed name of `hash` before an entry takes the name.
    pub async fn keep_name(
        services: &larder_service::Services,
        user: &larder_service::UserRecord,
        id: larder_core::LibraryId,
        hash: String,
        sealed: &str,
    ) -> Result<(), ServerFnError> {
        let sealed =
            super::from_hex(sealed).ok_or_else(|| ServerFnError::new("The name is not valid."))?;
        larder_service::add_sealed_names(&services.database, user, id, vec![(hash, sealed)])
            .await
            .map_err(crate::files_api::server::files_error)
    }

    pub fn info(record: larder_service::LibraryKeyRecord) -> LibraryKeyInfo {
        LibraryKeyInfo {
            salt: super::to_hex(&record.salt),
            memory_kib: record.kdf_memory_kib,
            iterations: record.kdf_iterations,
            parallelism: record.kdf_parallelism,
            wrapped_key: super::to_hex(&record.wrapped_key),
            key_check: super::to_hex(&record.key_check),
        }
    }
}

/// Creates an encrypted library from key data the browser made.
#[server(endpoint = "create_encrypted_library")]
pub async fn create_encrypted_library(
    name: String,
    key: LibraryKeyInfo,
) -> Result<crate::files_api::LibraryInfo, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let library = larder_service::create_encrypted_library(
        &services.database,
        &user,
        &name,
        server::record(key)?,
    )
    .await
    .map_err(files::files_error)?;
    Ok(files::library_info(&library, larder_core::Access::Owner))
}

/// The key data of an encrypted library the user can read.
#[server(endpoint = "library_key")]
pub async fn library_key(library_id: String) -> Result<LibraryKeyInfo, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let record =
        larder_service::library_key(&services.database, &user, files::library_id(&library_id)?)
            .await
            .map_err(files::files_error)?;
    Ok(server::info(record))
}

/// Stores the library key wrapped under a new password.
#[server(endpoint = "change_library_password")]
pub async fn change_library_password(
    library_id: String,
    key: LibraryKeyInfo,
) -> Result<(), ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    larder_service::change_library_password(
        &services.database,
        &user,
        files::library_id(&library_id)?,
        server::record(key)?,
    )
    .await
    .map_err(files::files_error)
}

/// An entry of an encrypted folder: named by its name hash (D-040).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedEntry {
    pub hash: String,
    pub is_folder: bool,
    pub size: Option<i64>,
    /// Seconds since 1970.
    pub changed_at: i64,
    /// Starred by the user (D-050).
    pub starred: bool,
}

/// An encrypted folder as the server sees it, with the sealed names of its
/// entries and of the folders on its path (hash, sealed name in hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedListing {
    pub now: i64,
    pub library: crate::files_api::LibraryInfo,
    pub path: String,
    pub entries: Vec<SealedEntry>,
    pub names: Vec<(String, String)>,
}

/// The folder at `path` (of name hashes) in an encrypted library.
#[server(endpoint = "sealed_folder")]
pub async fn sealed_folder(
    library_id: String,
    path: String,
) -> Result<SealedListing, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let id = files::library_id(&library_id)?;
    let path = files::entry_path(&path)?;
    let scope = larder_service::library_access(&services.database, &user, id)
        .await
        .map_err(files::files_error)?;
    let entries = larder_service::list_folder(&services.database, &user, id, &path)
        .await
        .map_err(files::files_error)?;
    let hashes = entries
        .iter()
        .map(|entry| entry.name.to_string())
        .chain(path.names().iter().map(ToString::to_string))
        // A shared folder's own name, shown as the root.
        .chain(scope.folder_name().map(ToString::to_string))
        .collect();
    let names = larder_service::sealed_names(&services.database, &user, id, hashes)
        .await
        .map_err(files::files_error)?;
    let files: Vec<(i64, i64)> = entries
        .iter()
        .filter_map(|entry| Some((entry.file_version_id?, entry.size?)))
        .collect();
    let sizes = larder_service::plain_sizes(&services.database, &files)
        .await
        .map_err(files::files_error)?;
    let starred = larder_service::favorite_nodes(&services.database, &user, id)
        .await
        .map_err(files::files_error)?;
    Ok(SealedListing {
        now: files::now(),
        library: files::scope_info(id, &scope),
        path: path.to_string(),
        entries: entries
            .into_iter()
            .map(|entry| SealedEntry {
                size: entry
                    .file_version_id
                    .and_then(|version| sizes.get(&version).copied()),
                starred: starred.contains(&entry.node_id),
                hash: entry.name,
                is_folder: entry.is_folder,
                changed_at: entry.changed_at,
            })
            .collect(),
        names: names
            .into_iter()
            .map(|(hash, sealed)| (hash, to_hex(&sealed)))
            .collect(),
    })
}

/// Makes a folder named by `hash` in the folder `parent`, keeping its
/// sealed name.
#[server(endpoint = "create_sealed_folder")]
pub async fn create_sealed_folder(
    library_id: String,
    parent: String,
    hash: String,
    sealed: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let id = files::library_id(&library_id)?;
    let path = files::entry_path(&crate::format::join_path(&parent, &hash))?;
    server::keep_name(&services, &user, id, hash, &sealed).await?;
    larder_service::create_folder(&services.database, &user, id, &path)
        .await
        .map_err(files::files_error)
}

/// Renames the entry at `path` to the name `hash`, keeping its sealed name.
#[server(endpoint = "rename_sealed")]
pub async fn rename_sealed(
    library_id: String,
    path: String,
    hash: String,
    sealed: String,
) -> Result<(), ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let id = files::library_id(&library_id)?;
    let name: larder_core::EntryName = hash
        .parse()
        .map_err(|_| ServerFnError::new("The name is not valid."))?;
    server::keep_name(&services, &user, id, hash, &sealed).await?;
    larder_service::rename_path(
        &services.database,
        &user,
        id,
        &files::entry_path(&path)?,
        &name,
    )
    .await
    .map_err(files::files_error)
}

/// A folder of an encrypted library and everything in it (D-043).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedTreeListing {
    /// Paths start with the folder's name hash (for the root, with the
    /// names of what is in it).
    pub entries: Vec<SealedTreeEntry>,
    /// Sealed names (hex) by name hash.
    pub names: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedTreeEntry {
    /// Name hashes joined with `/`.
    pub path: String,
    pub is_folder: bool,
    /// Plaintext size, files only.
    pub size: Option<i64>,
    pub changed_at: i64,
}

/// The folder at `path` (name hashes) and everything in it, for a zip;
/// with `at`, as it was after that change.
#[server(endpoint = "sealed_tree")]
pub async fn sealed_tree(
    library_id: String,
    path: String,
    at: Option<i64>,
) -> Result<SealedTreeListing, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let id = files::library_id(&library_id)?;
    let path = files::entry_path(&path)?;
    let entries = larder_service::sealed_subtree(&services.database, &user, id, &path, at)
        .await
        .map_err(files::files_error)?;
    let hashes: Vec<String> = entries
        .iter()
        .flat_map(|entry| entry.path.split('/').map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // The service takes 10000 names a call.
    let mut names = Vec::new();
    for batch in hashes.chunks(10_000) {
        names.extend(
            larder_service::sealed_names(&services.database, &user, id, batch.to_vec())
                .await
                .map_err(files::files_error)?,
        );
    }
    let files: Vec<(i64, i64)> = entries
        .iter()
        .filter_map(|entry| Some((entry.file_version_id?, entry.size?)))
        .collect();
    let sizes = larder_service::plain_sizes(&services.database, &files)
        .await
        .map_err(files::files_error)?;
    Ok(SealedTreeListing {
        entries: entries
            .into_iter()
            .map(|entry| SealedTreeEntry {
                size: entry
                    .file_version_id
                    .and_then(|version| sizes.get(&version).copied()),
                path: entry.path,
                is_folder: entry.is_folder,
                changed_at: entry.changed_at,
            })
            .collect(),
        names: names
            .into_iter()
            .map(|(hash, sealed)| (hash, to_hex(&sealed)))
            .collect(),
    })
}

/// The sealed names (hex) of `hashes` in an encrypted library, for names
/// shown outside its folder view (D-044).
#[server(endpoint = "sealed_names_of")]
pub async fn sealed_names_of(
    library_id: String,
    hashes: Vec<String>,
) -> Result<Vec<(String, String)>, ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let names = larder_service::sealed_names(
        &services.database,
        &user,
        files::library_id(&library_id)?,
        hashes,
    )
    .await
    .map_err(files::files_error)?;
    Ok(names
        .into_iter()
        .map(|(hash, sealed)| (hash, to_hex(&sealed)))
        .collect())
}

/// Whether `text` is a name hash (64 lowercase hex digits), as entries of
/// encrypted libraries are named.
pub fn is_name_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Stores sealed names before entries take them: `names` has one
/// `hash:sealed` line (both hex) per name.
#[server(endpoint = "keep_sealed_names")]
pub async fn keep_sealed_names(library_id: String, names: String) -> Result<(), ServerFnError> {
    use crate::files_api::server as files;
    let (services, user) = crate::auth::signed_in()?;
    let names = names
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (hash, sealed) = line.split_once(':')?;
            Some((hash.to_owned(), from_hex(sealed)?))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| ServerFnError::new("The names are not valid."))?;
    larder_service::add_sealed_names(
        &services.database,
        &user,
        files::library_id(&library_id)?,
        names,
    )
    .await
    .map_err(files::files_error)
}

/// Lowercase hex of `bytes`.
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The bytes of hex `text`, if it is hex.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

/// `N` random bytes from the browser's cryptographic generator.
fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    let filled = window()
        .crypto()
        .and_then(|crypto| crypto.get_random_values_with_u8_array(&mut bytes));
    assert!(
        filled.is_ok(),
        "the browser provides crypto.getRandomValues"
    );
    bytes
}

/// Lets the page paint (a "Working…" state) before a long computation.
pub async fn yield_to_browser() {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 30);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Key data wrapping `key` under `password`, with a fresh salt.
fn wrap(key: &Key, password: &str) -> LibraryKeyInfo {
    let params = KdfParams::default();
    let salt = random::<{ larder_crypto::SALT_LEN }>();
    let kek = larder_crypto::password_key(password, &salt, params)
        .expect("the default parameters are valid");
    let as_i32 = |value: u32| i32::try_from(value).expect("the default costs are small");
    LibraryKeyInfo {
        salt: to_hex(&salt),
        memory_kib: as_i32(params.memory_kib),
        iterations: as_i32(params.iterations),
        parallelism: as_i32(params.parallelism),
        wrapped_key: to_hex(&larder_crypto::wrap_key(
            &kek,
            key,
            &random::<{ larder_crypto::NONCE_LEN }>(),
        )),
        key_check: to_hex(&larder_crypto::key_check(key)),
    }
}

/// A new random library key and its key data under `password`.
pub fn new_library_key(password: &str) -> (Key, LibraryKeyInfo) {
    let key = Key::from_bytes(random());
    let info = wrap(&key, password);
    (key, info)
}

/// The library key `info` wraps, if `password` opens it.
pub fn open_library_key(info: &LibraryKeyInfo, password: &str) -> Result<Key, CryptoError> {
    let salt = from_hex(&info.salt)
        .and_then(|salt| <[u8; larder_crypto::SALT_LEN]>::try_from(salt).ok())
        .ok_or(CryptoError::Damaged)?;
    let cost = |value: i32| u32::try_from(value).map_err(|_| CryptoError::BadParams);
    let params = KdfParams {
        memory_kib: cost(info.memory_kib)?,
        iterations: cost(info.iterations)?,
        parallelism: cost(info.parallelism)?,
    };
    let kek = larder_crypto::password_key(password, &salt, params)?;
    let wrapped = from_hex(&info.wrapped_key).ok_or(CryptoError::Damaged)?;
    larder_crypto::unwrap_key(&kek, &wrapped)
}

/// Key data wrapping `key` under a new password.
pub fn rewrap_library_key(key: &Key, password: &str) -> LibraryKeyInfo {
    wrap(key, password)
}

fn storages() -> impl Iterator<Item = web_sys::Storage> {
    let window = window();
    [window.session_storage(), window.local_storage()]
        .into_iter()
        .filter_map(|storage| storage.ok().flatten())
}

/// The unlocked key of library `id`, if this tab or device keeps one.
pub fn stored_key(id: &str) -> Option<Key> {
    storages().find_map(|storage| {
        let hex = storage.get_item(&format!("{STORAGE_PREFIX}{id}")).ok()??;
        let bytes = <[u8; larder_crypto::KEY_LEN]>::try_from(from_hex(&hex)?).ok()?;
        Some(Key::from_bytes(bytes))
    })
}

/// Keeps library `id` unlocked: for this tab, or until logout when
/// `remember` is set.
pub fn store_key(id: &str, key: &Key, remember: bool) {
    let window = window();
    let storage = if remember {
        window.local_storage()
    } else {
        window.session_storage()
    };
    if let Ok(Some(storage)) = storage {
        let _ = storage.set_item(&format!("{STORAGE_PREFIX}{id}"), &to_hex(&key.to_bytes()));
    }
}

/// Locks library `id` again in this browser.
pub fn forget_key(id: &str) {
    for storage in storages() {
        let _ = storage.remove_item(&format!("{STORAGE_PREFIX}{id}"));
    }
    NameBook::forget(id);
}

/// The name hashes in `text`: runs of exactly 64 lowercase hex digits
/// between characters that are not letters or digits.
pub fn name_hashes_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for_each_token(text, |token, is_hash| {
        if is_hash {
            found.push(token.to_owned());
        }
    });
    found
}

/// Calls `each` with the pieces of `text` in order: alphanumeric runs (with
/// whether each is a name hash) and the text between them.
fn for_each_token(text: &str, mut each: impl FnMut(&str, bool)) {
    let mut start = 0;
    let mut in_word = false;
    for (index, character) in text.char_indices() {
        let word = character.is_alphanumeric();
        if word != in_word {
            let piece = &text[start..index];
            if !piece.is_empty() {
                each(piece, in_word && is_name_hash(piece));
            }
            start = index;
            in_word = word;
        }
    }
    let rest = &text[start..];
    if !rest.is_empty() {
        each(rest, in_word && is_name_hash(rest));
    }
}

/// Names of encrypted libraries opened in this page, by library id, for
/// `SealedText` (D-046): asked for in one request per library and tick,
/// kept until the library is locked.
#[derive(Default)]
pub struct NameBook {
    names: std::collections::HashMap<String, String>,
    pending: std::collections::BTreeSet<String>,
    asking: bool,
    version: ArcRwSignal<u64>,
}

thread_local! {
    static BOOKS: std::cell::RefCell<std::collections::HashMap<String, NameBook>> =
        std::cell::RefCell::default();
}

impl NameBook {
    fn with<T>(library: &str, use_book: impl FnOnce(&mut Self) -> T) -> T {
        BOOKS.with(|books| use_book(books.borrow_mut().entry(library.to_owned()).or_default()))
    }

    /// Changes when names of `library` arrive.
    pub fn version(library: &str) -> ArcRwSignal<u64> {
        Self::with(library, |book| book.version.clone())
    }

    /// `text` with the names known so far; `locked` for the others.
    pub fn shown(library: &str, text: &str, locked: &str) -> String {
        Self::with(library, |book| {
            let mut shown = String::with_capacity(text.len());
            for_each_token(text, |token, is_hash| {
                if is_hash {
                    shown.push_str(book.names.get(token).map_or(locked, String::as_str));
                } else {
                    shown.push_str(token);
                }
            });
            shown
        })
    }

    /// Asks for the names of `hashes` not known yet, if the library is
    /// unlocked here.
    pub fn ask(library: &str, hashes: &[String]) {
        if stored_key(library).is_none() {
            return;
        }
        let start = Self::with(library, |book| {
            for hash in hashes {
                if !book.names.contains_key(hash) {
                    book.pending.insert(hash.clone());
                }
            }
            let start = !book.asking && !book.pending.is_empty();
            book.asking |= start;
            start
        });
        if start {
            let library = library.to_owned();
            leptos::task::spawn_local(async move { Self::fetch(library).await });
        }
    }

    async fn fetch(library: String) {
        // Let the rest of the page's names join this request.
        yield_to_browser().await;
        let hashes: Vec<String> = Self::with(&library, |book| {
            std::mem::take(&mut book.pending).into_iter().collect()
        });
        let mut opened = std::collections::HashMap::new();
        if let Some(keys) = library_keys(&library) {
            for batch in hashes.chunks(10_000) {
                if let Ok(sealed) = sealed_names_of(library.clone(), batch.to_vec()).await {
                    opened.extend(open_names(&keys, &sealed));
                }
            }
        }
        // Locked while the names were on their way: they stay unknown.
        let still_unlocked = stored_key(&library).is_some();
        let (version, again) = Self::with(&library, |book| {
            if still_unlocked {
                for hash in hashes {
                    let name = opened
                        .remove(&hash)
                        .unwrap_or_else(|| "(unreadable name)".to_owned());
                    book.names.insert(hash, name);
                }
            }
            book.asking = false;
            (book.version.clone(), !book.pending.is_empty())
        });
        version.update(|version| *version += 1);
        if again {
            Self::ask(&library, &[]);
        }
    }

    /// Drops what was opened for `library`: it is locked again.
    fn forget(library: &str) {
        let version = BOOKS.with(|books| {
            books.borrow_mut().get_mut(library).map(|book| {
                book.names.clear();
                book.pending.clear();
                book.version.clone()
            })
        });
        if let Some(version) = version {
            version.update(|version| *version += 1);
        }
    }
}

/// The subkeys of library `id`, if it is unlocked here.
pub fn library_keys(id: &str) -> Option<larder_crypto::LibraryKeys> {
    stored_key(id).map(|key| larder_crypto::LibraryKeys::new(&key))
}

/// The name hash (hex) and sealed name (hex) of a new name.
pub fn seal_new_name(keys: &larder_crypto::LibraryKeys, name: &str) -> (String, String) {
    (
        to_hex(&keys.name_hash(name)),
        to_hex(&keys.seal_name(name, &random::<{ larder_crypto::NONCE_LEN }>())),
    )
}

/// The names behind name hashes, from their sealed forms; a name that
/// doesn't open or doesn't match its hash (damaged, or swapped by the
/// server) is left out.
pub fn open_names(
    keys: &larder_crypto::LibraryKeys,
    names: &[(String, String)],
) -> std::collections::HashMap<String, String> {
    names
        .iter()
        .filter_map(|(hash, sealed)| {
            let name = keys.open_name(&from_hex(sealed)?).ok()?;
            (to_hex(&keys.name_hash(&name)) == *hash).then(|| (hash.clone(), name))
        })
        .collect()
}

/// Locks every library again in this browser: on logging out.
pub fn forget_all_keys() {
    for storage in storages() {
        let names: Vec<String> = (0..storage.length().unwrap_or(0))
            .filter_map(|index| storage.key(index).ok().flatten())
            .filter(|name| name.starts_with(STORAGE_PREFIX))
            .collect();
        for name in names {
            let _ = storage.remove_item(&name);
        }
    }
    let libraries: Vec<String> = BOOKS.with(|books| books.borrow().keys().cloned().collect());
    for library in libraries {
        NameBook::forget(&library);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(to_hex(&[0, 15, 255]), "000fff");
        assert_eq!(from_hex("000fff"), Some(vec![0, 15, 255]));
        assert_eq!(from_hex("0"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex(""), Some(vec![]));
    }

    #[test]
    fn name_hashes_are_found_in_text() {
        let (a, b) = ("a".repeat(64), "0123456789abcdef".repeat(4));
        let text = format!("Moved \"{a}\" to /{b}/{a}");
        assert_eq!(name_hashes_in(&text), [a.clone(), b.clone(), a.clone()]);
        // Not 64 digits, upper case, or part of a longer word: not hashes.
        let other = format!("{} {} x{a}", "a".repeat(63), "A".repeat(64));
        assert!(name_hashes_in(&other).is_empty());
        for text in [
            text,
            format!("Saved \"{b}\""),
            String::new(),
            "x".to_owned(),
        ] {
            let mut pieces = Vec::new();
            for_each_token(&text, |piece, _| pieces.push(piece.to_owned()));
            assert_eq!(pieces.concat(), text, "every piece is passed on");
        }
    }
}
