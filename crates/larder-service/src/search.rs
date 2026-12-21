//! Searching names across everything a user can open (D-058).

use larder_db::Database;
use larder_db::SearchHit;
use larder_db::UserRecord;

use crate::libraries::FilesError;

/// The most hits one search returns.
pub const SEARCH_LIMIT: usize = 100;
/// Terms shorter than this (in characters) find nothing: they would match
/// nearly everything.
pub const MIN_SEARCH_LENGTH: usize = 2;

/// Entries `user` can open whose names contain `term` (ignoring case), at
/// most [`SEARCH_LIMIT`]: exact names first, then shorter names. Names in
/// encrypted libraries are sealed and not searched.
pub async fn search(
    database: &Database,
    user: &UserRecord,
    term: &str,
) -> Result<Vec<SearchHit>, FilesError> {
    let term = term.trim();
    if term.chars().count() < MIN_SEARCH_LENGTH {
        return Ok(Vec::new());
    }
    let pattern = format!("%{}%", escape_like(term));
    let limit = i64::try_from(SEARCH_LIMIT).unwrap_or(i64::MAX);
    Ok(database
        .search_names(user.id, &pattern, term, limit)
        .await?)
}

/// `text` with the `LIKE` wildcards and the escape character escaped.
pub(crate) fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_are_taken_literally() {
        assert_eq!(escape_like("100%_done\\"), "100\\%\\_done\\\\");
        assert_eq!(escape_like("plain"), "plain");
    }
}
