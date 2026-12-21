//! Share links (D-035).

use larder_core::LibraryId;
use larder_core::NodeId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::users::UserRecord;
use crate::users::user_record;

/// What a link lets its visitors do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Download,
    Upload,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Download => "download",
            Self::Upload => "upload",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "upload" => Self::Upload,
            _ => Self::Download,
        }
    }
}

/// A share link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRecord {
    pub token: String,
    pub library: LibraryId,
    /// What the maker reached the item through: the library's id or a
    /// folder share's.
    pub scope: LibraryId,
    pub node: NodeId,
    pub maker: UserId,
    pub kind: LinkKind,
    /// A download link to a folder that takes uploads too (D-060).
    pub allows_upload: bool,
    pub password_hash: Option<String>,
    /// Seconds since 1970.
    pub expires_at: Option<i64>,
    pub views: i64,
    pub downloads: i64,
    /// Seconds since 1970.
    pub created_at: i64,
}

/// What a new link is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLink<'a> {
    pub token: &'a str,
    pub library: LibraryId,
    pub scope: LibraryId,
    pub node: NodeId,
    pub maker: UserId,
    pub kind: LinkKind,
    pub allows_upload: bool,
    pub password_hash: Option<&'a str>,
    /// Seconds since 1970.
    pub expires_at: Option<i64>,
}

/// What changes in a link; `None` keeps a setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkChange<'a> {
    /// The new password's hash, or `Some(None)` for no password.
    pub password_hash: Option<Option<&'a str>>,
    /// When it expires, in seconds since 1970, or `Some(None)` for never.
    pub expires_at: Option<Option<i64>>,
    pub allows_upload: Option<bool>,
}

macro_rules! link_record {
    ($row:expr) => {{
        let row = $row;
        LinkRecord {
            token: row.token,
            library: LibraryId::new(row.library_id),
            scope: LibraryId::new(row.scope_id),
            node: NodeId::new(row.node_id),
            maker: UserId::new(row.maker_id),
            kind: LinkKind::parse(&row.kind),
            allows_upload: row.allows_upload,
            password_hash: row.password_hash,
            expires_at: row.expires_at,
            views: row.views,
            downloads: row.downloads,
            created_at: row.created_at,
        }
    }};
}

impl Database {
    /// Stores a new link.
    pub async fn create_link(&self, link: &NewLink<'_>) -> Result<LinkRecord, DatabaseError> {
        let row = sqlx::query!(
            r#"INSERT INTO share_links
                   (token, library_id, scope_id, node_id, maker_id, kind, allows_upload, password_hash, expires_at)
               VALUES ($1, $2, $3, $4, $5, $6, $9, $7, to_timestamp($8::bigint))
               RETURNING token, library_id, scope_id, node_id, maker_id, kind, allows_upload, password_hash,
                         extract(epoch FROM expires_at)::bigint AS expires_at,
                         views, downloads,
                         extract(epoch FROM created_at)::bigint AS "created_at!""#,
            link.token,
            link.library.get(),
            link.scope.get(),
            link.node.get(),
            link.maker.get(),
            link.kind.as_str(),
            link.password_hash,
            link.expires_at,
            link.allows_upload,
        )
        .fetch_one(self.pool())
        .await?;
        Ok(link_record!(row))
    }

    /// The link `token`, if there is one.
    pub async fn link(&self, token: &str) -> Result<Option<LinkRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT token, library_id, scope_id, node_id, maker_id, kind, allows_upload, password_hash,
                      extract(epoch FROM expires_at)::bigint AS expires_at,
                      views, downloads,
                      extract(epoch FROM created_at)::bigint AS "created_at!"
               FROM share_links WHERE token = $1"#,
            token,
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| link_record!(row)))
    }

    /// `maker`'s newest link of `kind` to the node, if any.
    pub async fn link_of_node(
        &self,
        maker: UserId,
        library: LibraryId,
        node: NodeId,
        kind: LinkKind,
    ) -> Result<Option<LinkRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT token, library_id, scope_id, node_id, maker_id, kind, allows_upload, password_hash,
                      extract(epoch FROM expires_at)::bigint AS expires_at,
                      views, downloads,
                      extract(epoch FROM created_at)::bigint AS "created_at!"
               FROM share_links
               WHERE maker_id = $1 AND library_id = $2 AND node_id = $3 AND kind = $4
               ORDER BY created_at DESC LIMIT 1"#,
            maker.get(),
            library.get(),
            node.get(),
            kind.as_str(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| link_record!(row)))
    }

    /// All of `maker`'s links, newest first.
    pub async fn links_of_maker(&self, maker: UserId) -> Result<Vec<LinkRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT token, library_id, scope_id, node_id, maker_id, kind, allows_upload, password_hash,
                      extract(epoch FROM expires_at)::bigint AS expires_at,
                      views, downloads,
                      extract(epoch FROM created_at)::bigint AS "created_at!"
               FROM share_links
               WHERE maker_id = $1
               ORDER BY created_at DESC, token"#,
            maker.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(|row| link_record!(row)).collect())
    }

    /// Changes `maker`'s link `token` (D-060): each `Some` replaces that
    /// setting (`Some(None)` clears it). `None` if there is no such link.
    pub async fn update_link(
        &self,
        maker: UserId,
        token: &str,
        change: &LinkChange<'_>,
    ) -> Result<Option<LinkRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"UPDATE share_links SET
                   password_hash = CASE WHEN $3 THEN $4 ELSE password_hash END,
                   expires_at = CASE WHEN $5 THEN to_timestamp($6::bigint) ELSE expires_at END,
                   allows_upload = coalesce($7, allows_upload)
               WHERE token = $1 AND maker_id = $2
               RETURNING token, library_id, scope_id, node_id, maker_id, kind, allows_upload,
                         password_hash,
                         extract(epoch FROM expires_at)::bigint AS expires_at,
                         views, downloads,
                         extract(epoch FROM created_at)::bigint AS "created_at!""#,
            token,
            maker.get(),
            change.password_hash.is_some(),
            change.password_hash.flatten(),
            change.expires_at.is_some(),
            change.expires_at.flatten(),
            change.allows_upload,
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| link_record!(row)))
    }

    /// Deletes `maker`'s link `token`; whether there was one.
    pub async fn delete_link(&self, maker: UserId, token: &str) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "DELETE FROM share_links WHERE token = $1 AND maker_id = $2",
            token,
            maker.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Counts a visit to the link's page.
    pub async fn count_link_view(&self, token: &str) -> Result<(), DatabaseError> {
        sqlx::query!(
            "UPDATE share_links SET views = views + 1 WHERE token = $1",
            token
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Counts a download through the link.
    pub async fn count_link_download(&self, token: &str) -> Result<(), DatabaseError> {
        sqlx::query!(
            "UPDATE share_links SET downloads = downloads + 1 WHERE token = $1",
            token
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The user `id`, if they exist.
    pub async fn user_by_id(&self, id: UserId) -> Result<Option<UserRecord>, DatabaseError> {
        let row = sqlx::query!(
            "SELECT id, username, display_name, is_admin FROM users WHERE id = $1",
            id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| user_record(row.id, &row.username, row.display_name, row.is_admin)))
    }
}
