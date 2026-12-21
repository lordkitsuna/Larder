//! Encrypted libraries (D-007, D-039): the server keeps what turns the
//! password into the library key (salt, Argon2id costs, the wrapped key and
//! the key's fingerprint) and hands it to readers; the browser does the rest.

use larder_core::Access;
use larder_core::LibraryId;
use larder_db::Database;
use larder_db::LibraryKeyRecord;
use larder_db::LibraryRecord;
use larder_db::UserRecord;

use crate::libraries::FilesError;
use crate::libraries::owned;
use crate::libraries::scope;

/// Argon2id memory accepted, in KiB: at least OWASP's 19 MiB, at most
/// 1 GiB so unlocking stays possible in a browser.
const MEMORY_KIB: std::ops::RangeInclusive<i32> = 19 * 1024..=1024 * 1024;
/// Argon2id passes accepted.
const ITERATIONS: std::ops::RangeInclusive<i32> = 2..=16;
/// Argon2id lanes accepted.
const PARALLELISM: std::ops::RangeInclusive<i32> = 1..=8;

/// Creates an encrypted library whose key the browser made and wrapped.
pub async fn create_encrypted_library(
    database: &Database,
    user: &UserRecord,
    name: &str,
    key: LibraryKeyRecord,
) -> Result<LibraryRecord, FilesError> {
    check(&key)?;
    let name = name.parse()?;
    Ok(database
        .create_library_with(user.id, &name, Some(&key))
        .await?)
}

/// What the browser needs to unlock the library: anyone who can read it
/// gets it (the password is the lock).
pub async fn library_key(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
) -> Result<LibraryKeyRecord, FilesError> {
    let scope = scope(database, user, id, Access::Read).await?;
    database
        .library_key(scope.id())
        .await?
        .ok_or(FilesError::NotFound)
}

/// Sets a new password: the same library key, wrapped anew. Only the owner;
/// refused unless the key's fingerprint is unchanged.
pub async fn change_library_password(
    database: &Database,
    user: &UserRecord,
    id: LibraryId,
    key: LibraryKeyRecord,
) -> Result<(), FilesError> {
    check(&key)?;
    let library = owned(database, user, id).await?;
    if !library.encrypted {
        return Err(FilesError::NotFound);
    }
    if database.set_library_key(library.id, &key).await? {
        Ok(())
    } else {
        Err(FilesError::BadLibraryKey)
    }
}

fn check(key: &LibraryKeyRecord) -> Result<(), FilesError> {
    let sizes = key.salt.len() == 16 && key.wrapped_key.len() == 72 && key.key_check.len() == 32;
    let costs = MEMORY_KIB.contains(&key.kdf_memory_kib)
        && ITERATIONS.contains(&key.kdf_iterations)
        && PARALLELISM.contains(&key.kdf_parallelism);
    if sizes && costs {
        Ok(())
    } else {
        Err(FilesError::BadLibraryKey)
    }
}
