//! Domain types and rules shared by the server and the browser: ids, names,
//! permissions. No I/O.

mod role;
mod user_id;
mod username;

pub use role::Role;
pub use user_id::UserId;
pub use username::InvalidUsername;
pub use username::Username;
