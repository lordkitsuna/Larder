//! Who is making the current request.

use larder_db::UserRecord;

/// The signed-in user of a request, or `None`. The HTTP layer puts one into
/// every request's extensions; server functions read it from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentUser(pub Option<UserRecord>);
