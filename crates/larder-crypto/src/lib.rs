//! Keys, sealing and keyed hashes for encrypted libraries (D-007, D-039).
//!
//! - The library password goes through Argon2id to a key-encryption key,
//!   which wraps a random 32-byte library key with XChaCha20-Poly1305. The
//!   server stores the salt, the parameters and the wrapped key only.
//! - Separate subkeys are derived from the library key with BLAKE3's key
//!   derivation, one per use.
//! - Chunks are sealed deterministically: the nonce is a keyed hash of the
//!   plaintext, so equal chunks in one library seal to equal bytes and still
//!   deduplicate by the plain BLAKE3 of what is stored, while nothing about
//!   the plaintext leaks and other libraries can't match them.
//! - Names are sealed with a random nonce, padded to a multiple of 16 bytes,
//!   and looked up by a keyed hash.

use chacha20poly1305::KeyInit;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::XNonce;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::aead::Payload;

/// Bytes in a key.
pub const KEY_LEN: usize = 32;
/// Bytes in an Argon2id salt.
pub const SALT_LEN: usize = 16;
/// Bytes in an XChaCha20 nonce.
pub const NONCE_LEN: usize = 24;
/// Bytes of the Poly1305 tag.
pub const TAG_LEN: usize = 16;
/// Bytes of a wrapped library key: nonce, key, tag.
pub const WRAPPED_KEY_LEN: usize = NONCE_LEN + KEY_LEN + TAG_LEN;
/// Bytes a sealed chunk adds to its plaintext.
pub const CHUNK_OVERHEAD: usize = NONCE_LEN + TAG_LEN;
/// Names are padded to a multiple of this many bytes before sealing.
pub const NAME_BLOCK: usize = 16;

/// Associated data of a wrapped library key.
const WRAP_CONTEXT: &[u8] = b"larder library key v1";
/// Associated data of a sealed name.
const NAME_CONTEXT: &[u8] = b"larder entry name v1";

/// What went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// The password doesn't open the library key.
    #[error("wrong password")]
    WrongPassword,
    /// Sealed data didn't open: it is damaged, or under another key.
    #[error("the data is damaged or under another key")]
    Damaged,
    /// Key derivation parameters out of range.
    #[error("unusable key derivation parameters")]
    BadParams,
}

/// A 32-byte secret key.
#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; KEY_LEN]);

impl Key {
    /// A key from its bytes (such as 32 random bytes for a new library).
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// The key's bytes, to keep it unlocked in the browser.
    pub fn to_bytes(&self) -> [u8; KEY_LEN] {
        self.0
    }

    fn aead(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&self.0.into())
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Key(..)")
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // Best effort: copies made by moves are out of reach.
        self.0 = [0; KEY_LEN];
    }
}

/// Argon2id costs, stored with the library so they can grow later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl Default for KdfParams {
    /// 64 MiB and 3 passes: about a second in a browser.
    fn default() -> Self {
        Self {
            memory_kib: 64 * 1024,
            iterations: 3,
            parallelism: 1,
        }
    }
}

/// The key-encryption key for `password`.
///
/// # Errors
/// [`CryptoError::BadParams`] for parameters Argon2 refuses.
pub fn password_key(
    password: &str,
    salt: &[u8; SALT_LEN],
    params: KdfParams,
) -> Result<Key, CryptoError> {
    let params = argon2::Params::new(
        params.memory_kib,
        params.iterations,
        params.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|_| CryptoError::BadParams)?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key = [0; KEY_LEN];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|_| CryptoError::BadParams)?;
    Ok(Key(key))
}

/// Wraps the library key under the key-encryption key.
pub fn wrap_key(kek: &Key, key: &Key, nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
    seal_with(kek, nonce, &key.0, WRAP_CONTEXT)
}

/// Unwraps a library key.
///
/// # Errors
/// [`CryptoError::WrongPassword`] when `kek` came from another password (or
/// the wrapped key is damaged: the two can't be told apart).
pub fn unwrap_key(kek: &Key, wrapped: &[u8]) -> Result<Key, CryptoError> {
    let opened = open_with(kek, wrapped, WRAP_CONTEXT).map_err(|_| CryptoError::WrongPassword)?;
    let bytes =
        <[u8; KEY_LEN]>::try_from(opened.as_slice()).map_err(|_| CryptoError::WrongPassword)?;
    Ok(Key(bytes))
}

/// A one-way fingerprint of a library key, stored by the server so a
/// password change can be checked to wrap the same key.
pub fn key_check(key: &Key) -> [u8; 32] {
    blake3::derive_key("larder 2026-12 key check", &key.0)
}

/// The subkeys of one library.
#[derive(Debug, Clone)]
pub struct LibraryKeys {
    chunk_nonce: Key,
    chunk_seal: Key,
    name_seal: Key,
    name_hash: Key,
}

impl LibraryKeys {
    pub fn new(key: &Key) -> Self {
        let derive = |context: &str| Key(blake3::derive_key(context, &key.0));
        Self {
            chunk_nonce: derive("larder 2026-12 chunk nonce"),
            chunk_seal: derive("larder 2026-12 chunk seal"),
            name_seal: derive("larder 2026-12 name seal"),
            name_hash: derive("larder 2026-12 name hash"),
        }
    }

    /// Seals a chunk: nonce, then ciphertext and tag. Equal plaintexts give
    /// equal results within the library.
    pub fn seal_chunk(&self, plaintext: &[u8]) -> Vec<u8> {
        let hash = blake3::keyed_hash(&self.chunk_nonce.0, plaintext);
        let mut nonce = [0; NONCE_LEN];
        nonce.copy_from_slice(&hash.as_bytes()[..NONCE_LEN]);
        seal_with(&self.chunk_seal, &nonce, plaintext, &[])
    }

    /// Opens a sealed chunk.
    ///
    /// # Errors
    /// [`CryptoError::Damaged`] if it doesn't open, or its nonce doesn't
    /// match its plaintext.
    pub fn open_chunk(&self, sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let plaintext = open_with(&self.chunk_seal, sealed, &[])?;
        let hash = blake3::keyed_hash(&self.chunk_nonce.0, &plaintext);
        if sealed.get(..NONCE_LEN) == Some(&hash.as_bytes()[..NONCE_LEN]) {
            Ok(plaintext)
        } else {
            Err(CryptoError::Damaged)
        }
    }

    /// Seals an entry name, padded so only its length in 16-byte blocks
    /// shows.
    pub fn seal_name(&self, name: &str, nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
        // ISO/IEC 7816-4 padding: 0x80, then zeros to the block's end.
        let mut padded = Vec::with_capacity(name.len() + NAME_BLOCK);
        padded.extend_from_slice(name.as_bytes());
        padded.push(0x80);
        padded.resize(padded.len().next_multiple_of(NAME_BLOCK), 0);
        seal_with(&self.name_seal, nonce, &padded, NAME_CONTEXT)
    }

    /// Opens a sealed name.
    ///
    /// # Errors
    /// [`CryptoError::Damaged`] if it doesn't open or isn't padded text.
    pub fn open_name(&self, sealed: &[u8]) -> Result<String, CryptoError> {
        let mut padded = open_with(&self.name_seal, sealed, NAME_CONTEXT)?;
        let end = padded
            .iter()
            .rposition(|&byte| byte != 0)
            .filter(|&end| padded[end] == 0x80)
            .ok_or(CryptoError::Damaged)?;
        padded.truncate(end);
        String::from_utf8(padded).map_err(|_| CryptoError::Damaged)
    }

    /// The keyed hash a name is looked up by: equal names, equal hashes.
    pub fn name_hash(&self, name: &str) -> [u8; 32] {
        *blake3::keyed_hash(&self.name_hash.0, name.as_bytes()).as_bytes()
    }
}

fn seal_with(key: &Key, nonce: &[u8; NONCE_LEN], plaintext: &[u8], context: &[u8]) -> Vec<u8> {
    let mut sealed = Vec::with_capacity(NONCE_LEN + plaintext.len() + TAG_LEN);
    sealed.extend_from_slice(nonce);
    let Ok(ciphertext) = key.aead().encrypt(
        &XNonce::from(*nonce),
        Payload {
            msg: plaintext,
            aad: context,
        },
    ) else {
        unreachable!("XChaCha20-Poly1305 seals any length that fits in memory")
    };
    sealed.extend_from_slice(&ciphertext);
    sealed
}

fn open_with(key: &Key, sealed: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::Damaged);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce = XNonce::try_from(nonce).map_err(|_| CryptoError::Damaged)?;
    key.aead()
        .decrypt(
            &nonce,
            Payload {
                msg: ciphertext,
                aad: context,
            },
        )
        .map_err(|_| CryptoError::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cheap parameters: the tests check behaviour, not cost.
    const CHEAP: KdfParams = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn the_password_unwraps_the_library_key() {
        let salt = [7; SALT_LEN];
        let key = Key::from_bytes([42; KEY_LEN]);
        let kek = password_key("correct horse", &salt, CHEAP).expect("cheap params work");
        let wrapped = wrap_key(&kek, &key, &[1; NONCE_LEN]);
        assert_eq!(wrapped.len(), WRAPPED_KEY_LEN, "fixed size");
        let opened = unwrap_key(&kek, &wrapped).expect("the right password");
        assert_eq!(opened, key, "the same key comes back");

        let other = password_key("wrong horse", &salt, CHEAP).expect("cheap params work");
        assert_eq!(
            unwrap_key(&other, &wrapped),
            Err(CryptoError::WrongPassword)
        );
        let mut damaged = wrapped;
        damaged[30] ^= 1;
        assert_eq!(unwrap_key(&kek, &damaged), Err(CryptoError::WrongPassword));
        assert_eq!(
            password_key(
                "x",
                &salt,
                KdfParams {
                    memory_kib: 1,
                    ..CHEAP
                }
            ),
            Err(CryptoError::BadParams)
        );
    }

    #[test]
    fn known_answers_stay_stable() {
        // Fixed inputs to fixed outputs: the browser (WASM) and the server's
        // tests must agree forever, so a change here breaks stored data.
        let kek = password_key("correct horse", &[7; SALT_LEN], CHEAP).expect("cheap params work");
        let wrapped = wrap_key(&kek, &Key::from_bytes([42; KEY_LEN]), &[1; NONCE_LEN]);
        let keys = LibraryKeys::new(&Key::from_bytes([42; KEY_LEN]));
        let answers = [
            hex(&kek.to_bytes()),
            hex(&wrapped),
            hex(&keys.seal_chunk(b"hello larder")),
            hex(&keys.seal_name("Notes", &[2; NONCE_LEN])),
            hex(&keys.name_hash("Notes")),
        ];
        assert_eq!(answers, KNOWN_ANSWERS, "{answers:#?}");
    }

    const KNOWN_ANSWERS: [&str; 5] = [
        "0aa8d76217ab242c6d14433d5ff105dd539f1ce4be07f1103bc3f7ed6aee0efb",
        "010101010101010101010101010101010101010101010101afbeb1f416597da7541a08d819824a32\
         a8e52698574be259c7666343804a4303f146b1757fd3c1a9d5db0c083e281010",
        "e679a421bd912e2666290aca889c8fb370c0a8d90264ef4bf221c4bd7ff7b8823267ae18316fcf16\
         0378f7d025bcb7e9ff29c69f",
        "0202020202020202020202020202020202020202020202021ec7ccd756218c3ca994a865786dc596\
         f4846783ad485f9174a8ce64dbcd49dc",
        "d912591f6e9b0a6e3404627bc9530b086fa3920201c7dfcc2deed7865cbcad59",
    ];

    #[test]
    fn chunks_seal_deterministically_per_library() {
        let keys = LibraryKeys::new(&Key::from_bytes([1; KEY_LEN]));
        let other = LibraryKeys::new(&Key::from_bytes([2; KEY_LEN]));
        let sealed = keys.seal_chunk(b"some file content");
        assert_eq!(sealed.len(), 17 + CHUNK_OVERHEAD, "nonce and tag added");
        assert_eq!(
            keys.seal_chunk(b"some file content"),
            sealed,
            "deduplicates"
        );
        assert_ne!(
            other.seal_chunk(b"some file content"),
            sealed,
            "not across libraries"
        );
        assert_eq!(
            keys.open_chunk(&sealed).expect("opens"),
            b"some file content"
        );
        assert_eq!(other.open_chunk(&sealed), Err(CryptoError::Damaged));
        let mut damaged = sealed.clone();
        damaged[NONCE_LEN] ^= 1;
        assert_eq!(keys.open_chunk(&damaged), Err(CryptoError::Damaged));
        assert_eq!(keys.open_chunk(&sealed[..10]), Err(CryptoError::Damaged));
        assert_eq!(keys.open_chunk(&keys.seal_chunk(b"")).expect("opens"), b"");
    }

    #[test]
    fn names_are_padded_and_hashed() {
        let keys = LibraryKeys::new(&Key::from_bytes([1; KEY_LEN]));
        for (name, blocks) in [
            ("a", 1),
            ("fifteen bytes!!", 1),
            ("sixteen bytes!!!", 2),
            ("Ünïcode ✓.txt", 2),
        ] {
            let sealed = keys.seal_name(name, &[3; NONCE_LEN]);
            assert_eq!(
                sealed.len(),
                NONCE_LEN + blocks * NAME_BLOCK + TAG_LEN,
                "{name}"
            );
            assert_eq!(keys.open_name(&sealed).expect("opens"), name);
        }
        assert_ne!(
            keys.seal_name("a", &[3; NONCE_LEN]),
            keys.seal_name("a", &[4; NONCE_LEN]),
            "a random nonce hides equal names"
        );
        assert_eq!(keys.name_hash("a"), keys.name_hash("a"));
        assert_ne!(keys.name_hash("a"), keys.name_hash("A"));
        let other = LibraryKeys::new(&Key::from_bytes([2; KEY_LEN]));
        assert_ne!(other.name_hash("a"), keys.name_hash("a"), "keyed");
        assert_eq!(
            other.open_name(&keys.seal_name("a", &[3; NONCE_LEN])),
            Err(CryptoError::Damaged)
        );
    }
}
