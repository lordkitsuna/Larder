//! Full-text search of file contents (D-091): the queue of versions to
//! index, the text indexed per content hash, and the search itself.

use larder_core::LibraryId;
use larder_core::UserId;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::database::Database;
use crate::database::DatabaseError;

/// A file version waiting to be indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedVersion {
    /// Its place in the queue, to take it off with.
    pub ticket: QueueTicket,
    /// Its content, which is indexed once for all its copies.
    pub content_hash: [u8; 32],
    /// Its size in bytes.
    pub size: i64,
    /// The names of live files with this version in libraries that aren't
    /// encrypted or deleted (at most 100); none if there are none any more.
    pub names: Vec<String>,
    /// Its content is already indexed, in the server's language.
    pub indexed: bool,
}

/// A version's place in the queue, as read: taking it off leaves it
/// queued if it was queued again since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueTicket {
    pub file_version_id: i64,
    /// When it was queued, in the queue's order.
    pub seq: i64,
    /// For a version left unread because its content was indexed: that
    /// content, which must still be indexed for the version to be taken
    /// off.
    pub known: Option<[u8; 32]>,
}

/// What became of a text given to [`Database::index_contents`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexOutcome {
    /// Indexed, perhaps shortened.
    Indexed,
    /// Too many words for one index entry, even shortened.
    TooLong,
    /// The database refused it (the message says why).
    Refused(String),
}

/// A file whose contents matched, as the user reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentHit {
    /// The library, or the folder share, it is reached through.
    pub scope: LibraryId,
    /// The library's name, or the shared folder's.
    pub scope_name: String,
    /// Reached through a folder share, not a whole library.
    pub folder_share: bool,
    /// The names from the scope's top folder down to the file.
    pub path: Vec<String>,
    pub size: i64,
    /// When it last changed, in seconds since 1970.
    pub changed_at: i64,
    /// Where the words are, matches between [`MATCH_START`] and
    /// [`MATCH_END`].
    pub snippet: String,
}

/// Starts a match in [`ContentHit::snippet`]. Indexed text has no control
/// characters but tabs and line ends, so these never come from a file.
pub const MATCH_START: char = '\u{1}';
/// Ends a match in [`ContentHit::snippet`].
pub const MATCH_END: char = '\u{2}';

/// A library, or a folder share, a user searches through.
#[derive(Debug, Clone)]
struct SearchScope {
    /// The library's id, or the folder share's.
    scope_id: Uuid,
    library_id: Uuid,
    /// Its top folder: the library's root, or the shared folder.
    top: i64,
    /// The library's name, or the shared folder's.
    name: String,
    /// The whole library, not a folder share.
    whole: bool,
}

/// The text of a content to index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentText {
    /// The version read for it: a failure recorded for it goes once it
    /// is indexed.
    pub file_version_id: i64,
    /// The content it is the text of.
    pub content_hash: [u8; 32],
    /// The text, at most 1 MiB.
    pub body: String,
}

/// Times a text too long for one index entry is halved before it is
/// left out.
const SHORTER_TRIES: usize = 4;

/// Whether `error` is PostgreSQL's "string is too long for tsvector".
fn is_too_long_for_search(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(error) if error.code().as_deref() == Some("54000"))
}

/// Cuts `text` to about half, at a character's start.
fn halve(text: &mut String) {
    text.truncate(text.floor_char_boundary(text.len() / 2));
}

impl Database {
    /// The `limit` versions queued last, the newest first: new files are
    /// indexed before older ones still waiting.
    ///
    /// # Panics
    /// Never: content hashes are 32 bytes (a `CHECK`).
    pub async fn search_queue(&self, limit: i64) -> Result<Vec<QueuedVersion>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT q.file_version_id, q.seq, v.content_hash, v.size,
                      ARRAY(SELECT e.name FROM entries e
                            JOIN libraries l ON l.id = e.library_id
                                 AND NOT l.encrypted AND l.deleted_at IS NULL
                            WHERE e.file_version_id = q.file_version_id
                            LIMIT 100) AS "names!",
                      EXISTS (SELECT 1 FROM content_text t, search_settings s
                              WHERE t.content_hash = v.content_hash
                                AND t.language = s.language
                                AND t.read_at >= s.rebuilt_at) AS "indexed!"
               FROM search_queue q
               JOIN file_versions v ON v.id = q.file_version_id
               ORDER BY q.seq DESC
               LIMIT $1"#,
            limit,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let content_hash: [u8; 32] = row
                    .content_hash
                    .try_into()
                    .expect("the content_hash column is 32 bytes (CHECK)");
                QueuedVersion {
                    ticket: QueueTicket {
                        file_version_id: row.file_version_id,
                        seq: row.seq,
                        known: None,
                    },
                    content_hash,
                    size: row.size,
                    names: row.names,
                    indexed: row.indexed,
                }
            })
            .collect())
    }

    /// Indexes `texts`, in the server's language, replacing what was
    /// indexed for them before, and takes `tickets` off the queue: one
    /// transaction. A text with too many words for one index entry is
    /// halved until it fits, at most a few times; what became of each is
    /// returned in order. A ticket left unread for its known content stays
    /// queued if maintenance has since deleted that content's text.
    ///
    /// # Errors
    /// The database failing other than by refusing one text.
    pub async fn index_contents(
        &self,
        texts: Vec<ContentText>,
        tickets: &[QueueTicket],
        failures: &[IndexFailure],
    ) -> Result<Vec<IndexOutcome>, DatabaseError> {
        use sqlx::Acquire;

        let mut transaction = self.pool().begin().await?;
        // Waits for maintenance deleting texts, which holds a stronger
        // lock (`delete_unused_content_text`), so the check below sees
        // what it deleted.
        sqlx::query!("LOCK TABLE search_queue IN ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        let mut outcomes = Vec::with_capacity(texts.len());
        let mut indexed = Vec::new();
        let versions: Vec<i64> = texts.iter().map(|text| text.file_version_id).collect();
        for mut text in texts {
            let mut outcome = IndexOutcome::TooLong;
            for _ in 0..=SHORTER_TRIES {
                // Its own savepoint, so a refusal doesn't end the rest.
                let mut savepoint = (&mut transaction).begin().await?;
                let result = sqlx::query!(
                    "INSERT INTO content_text (content_hash, body, language, document)
                     SELECT $1, $2, s.language, to_tsvector(s.language, $2) FROM search_settings s
                     ON CONFLICT (content_hash) DO UPDATE
                     SET body = excluded.body, language = excluded.language,
                         document = excluded.document, read_at = clock_timestamp()",
                    text.content_hash.as_slice(),
                    text.body,
                )
                .execute(&mut *savepoint)
                .await;
                match result {
                    Ok(_) => {
                        savepoint.commit().await?;
                        outcome = IndexOutcome::Indexed;
                        indexed.push(text.file_version_id);
                        break;
                    }
                    Err(error) if is_too_long_for_search(&error) => {
                        savepoint.rollback().await?;
                        halve(&mut text.body);
                    }
                    // This text refused (an encoding the database can't
                    // hold, say): the others go on.
                    Err(sqlx::Error::Database(error)) => {
                        savepoint.rollback().await?;
                        outcome = IndexOutcome::Refused(error.to_string());
                        break;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            outcomes.push(outcome);
        }
        let known: Vec<Vec<u8>> = tickets
            .iter()
            .filter_map(|ticket| ticket.known.map(|hash| hash.to_vec()))
            .collect();
        let present: Vec<Vec<u8>> = sqlx::query_scalar!(
            "SELECT content_hash FROM content_text WHERE content_hash = ANY($1)",
            &known,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let (ids, seqs): (Vec<i64>, Vec<i64>) = tickets
            .iter()
            .filter(|ticket| {
                ticket
                    .known
                    .is_none_or(|hash| present.iter().any(|found| found.as_slice() == hash))
            })
            .map(|ticket| (ticket.file_version_id, ticket.seq))
            .unzip();
        // What was recorded for a version taken off goes: it was read
        // again, or needn't be (indexed, or no longer a text format).
        let mut taken: Vec<i64> = tickets
            .iter()
            .map(|ticket| ticket.file_version_id)
            .collect();
        taken.extend(indexed);
        sqlx::query!(
            "DELETE FROM search_failures WHERE file_version_id = ANY($1)",
            &taken,
        )
        .execute(&mut *transaction)
        .await?;
        let mut failed: Vec<i64> = Vec::new();
        let mut reasons: Vec<String> = Vec::new();
        for failure in failures {
            failed.push(failure.file_version_id);
            reasons.push(failure.reason.clone());
        }
        for (outcome, text) in outcomes.iter().zip(&versions) {
            let reason = match outcome {
                IndexOutcome::Indexed => continue,
                IndexOutcome::TooLong => "too many words for the index, even shortened".to_owned(),
                IndexOutcome::Refused(why) => why.clone(),
            };
            failed.push(*text);
            reasons.push(reason);
        }
        sqlx::query!(
            "INSERT INTO search_failures (file_version_id, reason)
             SELECT * FROM unnest($1::bigint[], $2::text[])
             ON CONFLICT (file_version_id) DO UPDATE
             SET reason = excluded.reason, failed_at = clock_timestamp()",
            &failed,
            &reasons,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM search_queue q
             USING unnest($1::bigint[], $2::bigint[]) AS d (id, seq)
             WHERE q.file_version_id = d.id AND q.seq = d.seq",
            &ids,
            &seqs,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(outcomes)
    }

    /// Deletes the text of contents no live file of a library that isn't
    /// encrypted or deleted has, failures of versions no such file has,
    /// and queue rows whose version is gone.
    /// Holds off new queue rows meanwhile: a file made live again while
    /// this runs is queued after it, so its text is indexed again.
    pub async fn delete_unused_content_text(&self) -> Result<u64, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        sqlx::query!("LOCK TABLE search_queue IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *transaction)
            .await?;
        let deleted = sqlx::query!(
            "DELETE FROM content_text t
             WHERE NOT EXISTS (
                 SELECT 1 FROM file_versions v
                 JOIN entries e ON e.file_version_id = v.id
                 JOIN libraries l ON l.id = e.library_id
                      AND NOT l.encrypted AND l.deleted_at IS NULL
                 WHERE v.content_hash = t.content_hash)"
        )
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        sqlx::query!(
            "DELETE FROM search_failures f
             WHERE NOT EXISTS (
                 SELECT 1 FROM entries e
                 JOIN libraries l ON l.id = e.library_id
                      AND NOT l.encrypted AND l.deleted_at IS NULL
                 WHERE e.file_version_id = f.file_version_id)"
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM search_queue q
             WHERE NOT EXISTS (SELECT 1 FROM file_versions v WHERE v.id = q.file_version_id)"
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(deleted)
    }

    /// The libraries and folder shares `user` searches through, as name
    /// search finds them ([`Database::search_names`]).
    async fn content_scopes(
        transaction: &mut PgConnection,
        user: UserId,
    ) -> Result<Vec<SearchScope>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT l.id AS "scope_id!", l.id AS "library_id!", l.root_node_id AS "top!",
                      l.name AS "scope_name!", true AS "whole!"
               FROM libraries l
               WHERE l.deleted_at IS NULL AND NOT l.encrypted
                 AND (l.owner_id = $1
                      OR EXISTS (SELECT 1 FROM library_shares s
                                 WHERE s.library_id = l.id AND s.user_id = $1)
                      OR EXISTS (SELECT 1 FROM group_library_shares g
                                 JOIN group_members m ON m.group_id = g.group_id AND m.user_id = $1
                                 WHERE g.library_id = l.id)
                      OR EXISTS (SELECT 1 FROM library_public_shares a WHERE a.library_id = l.id))
               UNION ALL
               SELECT s.id, s.library_id, s.node_id, f.name, false
               FROM folder_shares s
               JOIN libraries l ON l.id = s.library_id AND l.deleted_at IS NULL AND NOT l.encrypted
               JOIN entries f ON f.library_id = s.library_id AND f.node_id = s.node_id
               WHERE s.user_id = $1
                  OR s.group_id IN (SELECT m.group_id FROM group_members m WHERE m.user_id = $1)"#,
            user.get(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SearchScope {
                scope_id: row.scope_id,
                library_id: row.library_id,
                top: row.top,
                name: row.scope_name,
                whole: row.whole,
            })
            .collect())
    }

    /// Files `user` can open whose contents match `query` (web search
    /// syntax: words, "phrases", `or`, `-word`), at most `limit`, the
    /// newest contents first, each with a snippet. Reached as name search
    /// reaches them ([`Database::search_names`]): libraries the user opens
    /// whole, and below folders shared with them; encrypted libraries are
    /// never indexed.
    pub async fn search_contents(
        &self,
        user: UserId,
        query: &str,
        limit: i64,
    ) -> Result<Vec<ContentHit>, DatabaseError> {
        // Each search is planned for its own words and libraries: how
        // common the words are, and how many files the libraries hold,
        // decide whether the newest contents, the index of words or the
        // user's files are read first. A plan made for any values would
        // guess.
        let mut transaction = self.pool().begin().await?;
        // The scopes and the files are read at one moment, so a share
        // taken back between them doesn't show.
        sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *transaction)
            .await?;
        sqlx::query!("SET LOCAL plan_cache_mode = force_custom_plan")
            .execute(&mut *transaction)
            .await?;
        // The language is passed as a value too, so the planner sees the
        // words it gives. A query with no word to look up (only `-word`s,
        // or no words) would read every text: it finds nothing.
        let search = sqlx::query!(
            r#"SELECT language::text AS "language!", enabled,
                      querytree(websearch_to_tsquery(language, $1)) AS "tree!"
               FROM search_settings"#,
            query,
        )
        .fetch_one(&mut *transaction)
        .await?;
        // Content search turned off: nothing is found by contents.
        if !search.enabled || search.tree == "T" {
            return Ok(Vec::new());
        }
        let language = search.language;
        let scopes = Self::content_scopes(&mut transaction, user).await?;
        if scopes.is_empty() {
            return Ok(Vec::new());
        }
        let whole: Vec<Uuid> = scopes
            .iter()
            .filter(|scope| scope.whole)
            .map(|scope| scope.library_id)
            .collect();
        let shared: Vec<Uuid> = scopes
            .iter()
            .filter(|scope| !scope.whole && !whole.contains(&scope.library_id))
            .map(|scope| scope.library_id)
            .collect();
        let rows = sqlx::query!(
            r#"WITH RECURSIVE scopes AS (
                   SELECT * FROM unnest($4::uuid[], $5::uuid[], $6::bigint[], $7::text[], $8::boolean[])
                       AS s (scope_id, library_id, top, scope_name, whole)
               ), whole_hits AS (
                   -- Live files with matching contents in libraries the
                   -- user opens whole, the newest contents first.
                   SELECT e.library_id, e.node_id, e.parent_node_id, e.name, e.valid_from,
                          v.size, t.content_hash, t.indexed_at
                   FROM content_text t
                   JOIN file_versions v ON v.content_hash = t.content_hash
                   JOIN entries e ON e.file_version_id = v.id
                   WHERE t.document @@ websearch_to_tsquery($3::text::regconfig, $1)
                     AND t.language = $3::text::regconfig
                     AND e.library_id = ANY($9::uuid[])
                     AND cardinality($9::uuid[]) > 0
                   ORDER BY t.indexed_at DESC, e.library_id, e.node_id
                   LIMIT $2
               ), share_hits AS (
                   -- In libraries reached only through folder shares:
                   -- those below a shared folder.
                   SELECT e.library_id, e.node_id, e.parent_node_id, e.name, e.valid_from,
                          v.size, t.content_hash, t.indexed_at
                   FROM content_text t
                   JOIN file_versions v ON v.content_hash = t.content_hash
                   JOIN entries e ON e.file_version_id = v.id
                   WHERE t.document @@ websearch_to_tsquery($3::text::regconfig, $1)
                     AND t.language = $3::text::regconfig
                     AND e.library_id = ANY($10::uuid[])
                     AND cardinality($10::uuid[]) > 0
                     AND EXISTS (
                         WITH RECURSIVE above AS (
                             SELECT e.parent_node_id AS at
                             UNION ALL
                             SELECT p.parent_node_id
                             FROM above a
                             JOIN entries p ON p.library_id = e.library_id AND p.node_id = a.at
                             WHERE p.parent_node_id IS NOT NULL
                         )
                         SELECT 1 FROM above a
                         JOIN scopes s ON s.library_id = e.library_id AND s.top = a.at
                     )
                   ORDER BY t.indexed_at DESC, e.library_id, e.node_id
                   LIMIT $2
               ), first AS (
                   SELECT * FROM (SELECT * FROM whole_hits UNION ALL SELECT * FROM share_hits) h
                   ORDER BY indexed_at DESC, library_id, node_id
                   LIMIT $2
               ), up AS (
                   -- Each hit's ancestors: `at` is the folder above `names`.
                   SELECT h.library_id, h.node_id AS hit, h.parent_node_id AS at, ARRAY[h.name] AS names
                   FROM first h
                   UNION ALL
                   SELECT u.library_id, u.hit, p.parent_node_id, p.name || u.names
                   FROM up u
                   JOIN entries p ON p.library_id = u.library_id AND p.node_id = u.at
                   WHERE p.parent_node_id IS NOT NULL
               ), found AS (
                   SELECT DISTINCT ON (u.library_id, u.hit)
                          s.scope_id, s.scope_name, s.whole, u.library_id, u.hit, u.names
                   FROM up u
                   JOIN scopes s ON s.library_id = u.library_id AND s.top = u.at
                   ORDER BY u.library_id, u.hit, s.whole DESC
               )
               SELECT f.scope_id AS "scope_id!", f.scope_name AS "scope_name!", f.whole AS "whole!",
                      f.names AS "names!", h.size AS "size!",
                      extract(epoch FROM c.created_at)::bigint AS "changed_at!",
                      ts_headline($3::text::regconfig, left(t.body, 20000),
                                  websearch_to_tsquery($3::text::regconfig, $1),
                                  E'StartSel=\x01, StopSel=\x02, MaxWords=30, MinWords=12, MaxFragments=2, FragmentDelimiter=" … "')
                          AS "snippet!"
               FROM found f
               JOIN first h ON h.library_id = f.library_id AND h.node_id = f.hit
               JOIN content_text t ON t.content_hash = h.content_hash
               JOIN library_changes c ON c.library_id = h.library_id AND c.seq = h.valid_from
               ORDER BY h.indexed_at DESC, h.library_id, h.node_id"#,
            query,
            limit,
            language,
            &scopes.iter().map(|scope| scope.scope_id).collect::<Vec<_>>(),
            &scopes.iter().map(|scope| scope.library_id).collect::<Vec<_>>(),
            &scopes.iter().map(|scope| scope.top).collect::<Vec<_>>(),
            &scopes.iter().map(|scope| scope.name.clone()).collect::<Vec<_>>(),
            &scopes.iter().map(|scope| scope.whole).collect::<Vec<_>>(),
            &whole,
            &shared,
        )
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(rows
            .into_iter()
            .map(|row| ContentHit {
                scope: LibraryId::new(row.scope_id),
                scope_name: row.scope_name,
                folder_share: !row.whole,
                path: row.names,
                size: row.size,
                changed_at: row.changed_at,
                snippet: row.snippet,
            })
            .collect())
    }
}

/// A version whose words couldn't be indexed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexFailure {
    /// The version read.
    pub file_version_id: i64,
    /// Why, for administrators.
    pub reason: String,
}

/// Whether content search is on (D-093).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSwitch {
    /// File contents are indexed and searched.
    On,
    /// Only names are searched; changes wait in the queue.
    Off,
}

/// How content search is set up (D-093).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSettings {
    /// Content search is on.
    pub enabled: bool,
    /// The text search configuration words are read with.
    pub language: String,
}

/// What the index holds and waits for (D-093).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchStatus {
    /// Contents indexed in the current language since the last rebuild.
    pub texts: i64,
    /// Bytes the index takes on disk, texts and word index together.
    pub bytes: i64,
    /// Versions waiting to be indexed.
    pub queued: i64,
    /// Versions that couldn't be indexed.
    pub failed: i64,
}

/// A failure as administrators see it: where, not which file, as
/// administrators see no file names (D-047).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedFile {
    /// The library of a live file with the version.
    pub library: String,
    /// Why its words couldn't be indexed.
    pub reason: String,
    /// Seconds since 1970.
    pub failed_at: i64,
}

impl Database {
    /// How content search is set up.
    pub async fn search_settings(&self) -> Result<SearchSettings, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT s.enabled, c.cfgname::text AS "language!"
               FROM search_settings s JOIN pg_ts_config c ON c.oid = s.language"#
        )
        .fetch_one(self.pool())
        .await?;
        Ok(SearchSettings {
            enabled: row.enabled,
            language: row.language,
        })
    }

    /// Turns content search on or off and reads words in `language`, in
    /// one transaction; a new language rebuilds the index in it. `false`
    /// if PostgreSQL has no such built-in configuration: nothing changes.
    pub async fn set_search(
        &self,
        switch: SearchSwitch,
        language: &str,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let current = sqlx::query_scalar!(
            r#"SELECT c.cfgname::text AS "name!" FROM search_settings s
               JOIN pg_ts_config c ON c.oid = s.language FOR UPDATE OF s"#
        )
        .fetch_one(&mut *transaction)
        .await?;
        if current != language {
            let changed = sqlx::query!(
                "UPDATE search_settings SET language = c.oid::regconfig
                 FROM pg_ts_config c
                 WHERE c.cfgname = $1 AND c.cfgnamespace = 'pg_catalog'::regnamespace",
                language,
            )
            .execute(&mut *transaction)
            .await?
            .rows_affected()
                > 0;
            if !changed {
                return Ok(false);
            }
            Self::queue_everything(&mut transaction).await?;
        }
        sqlx::query!(
            "UPDATE search_settings SET enabled = $1",
            switch == SearchSwitch::On
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// The text search configurations PostgreSQL has built in, by name.
    pub async fn search_languages(&self) -> Result<Vec<String>, DatabaseError> {
        Ok(sqlx::query_scalar!(
            "SELECT cfgname::text AS \"name!\" FROM pg_ts_config
             WHERE cfgnamespace = 'pg_catalog'::regnamespace ORDER BY cfgname"
        )
        .fetch_all(self.pool())
        .await?)
    }

    /// Reads every live file again: texts indexed until now count as not
    /// indexed, but are searched until their file's turn comes.
    pub async fn rebuild_search_index(&self) -> Result<(), DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        Self::queue_everything(&mut transaction).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Queues every live file of a library that isn't encrypted or
    /// deleted, counts what was indexed before as stale, and forgets
    /// failures: they are tried again.
    async fn queue_everything(transaction: &mut PgConnection) -> Result<(), DatabaseError> {
        sqlx::query!("UPDATE search_settings SET rebuilt_at = clock_timestamp()")
            .execute(&mut *transaction)
            .await?;
        sqlx::query!("DELETE FROM search_failures")
            .execute(&mut *transaction)
            .await?;
        // In version order: rows are locked in one order (no deadlock with
        // the triggers), and newer versions get later numbers, so they are
        // read first.
        sqlx::query!(
            "INSERT INTO search_queue (file_version_id)
             SELECT DISTINCT e.file_version_id FROM entries e
             JOIN libraries l ON l.id = e.library_id AND NOT l.encrypted AND l.deleted_at IS NULL
             WHERE e.file_version_id IS NOT NULL
             ORDER BY e.file_version_id
             ON CONFLICT (file_version_id) DO UPDATE SET seq = nextval('search_queue_seq')"
        )
        .execute(&mut *transaction)
        .await?;
        Ok(())
    }

    /// What the index holds and waits for.
    pub async fn search_status(&self) -> Result<SearchStatus, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT (SELECT count(*) FROM content_text t, search_settings s
                       WHERE t.language = s.language AND t.read_at >= s.rebuilt_at) AS "texts!",
                      pg_total_relation_size('content_text') AS "bytes!",
                      (SELECT count(*) FROM search_queue) AS "queued!",
                      (SELECT count(*) FROM search_failures) AS "failed!""#
        )
        .fetch_one(self.pool())
        .await?;
        Ok(SearchStatus {
            texts: row.texts,
            bytes: row.bytes,
            queued: row.queued,
            failed: row.failed,
        })
    }

    /// The `limit` latest failures of versions a live file still has,
    /// with the library of one such file.
    pub async fn failed_files(&self, limit: i64) -> Result<Vec<FailedFile>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT n.library AS "library!", f.reason,
                      extract(epoch FROM f.failed_at)::bigint AS "failed_at!"
               FROM search_failures f
               JOIN LATERAL (
                   SELECT l.name AS library FROM entries e
                   JOIN libraries l ON l.id = e.library_id
                        AND NOT l.encrypted AND l.deleted_at IS NULL
                   WHERE e.file_version_id = f.file_version_id
                   ORDER BY l.name LIMIT 1
               ) n ON true
               ORDER BY f.failed_at DESC, f.file_version_id
               LIMIT $1"#,
            limit,
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| FailedFile {
                library: row.library,
                reason: row.reason,
                failed_at: row.failed_at,
            })
            .collect())
    }
}
