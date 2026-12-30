//! Domain types and rules shared by the server and the browser: ids, names,
//! permissions. No I/O.

mod access;
mod entry_name;
mod entry_path;
mod group_role;
mod library_id;
mod node_id;
mod preview;
mod role;
mod security_key_id;
mod user_id;
mod username;

pub use access::Access;
pub use access::Permission;
pub use entry_name::EntryName;
pub use entry_name::InvalidName;
pub use entry_name::MAX_NAME_BYTES;
pub use entry_path::EntryPath;
pub use group_role::GroupRole;
pub use library_id::LibraryId;
pub use node_id::NodeId;
pub use preview::IndexedText;
pub use preview::OfficeText;
pub use preview::PreviewKind;
pub use preview::has_thumbnail;
pub use preview::indexed_text;
pub use preview::inline_type;
pub use preview::preview_kind;
pub use role::Role;
pub use security_key_id::SecurityKeyId;
pub use user_id::UserId;
pub use username::InvalidUsername;
pub use username::Username;
