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
}
