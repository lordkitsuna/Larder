//! Administration of users against a real database (D-047). Run with
//! `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::path::PathBuf;

use larder_core::Permission;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
use larder_service::AdminError;
use larder_service::ChunkWriter;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;

/// A chunk store in a fresh temp folder, removed on drop.
struct TempStore {
    root: PathBuf,
    writer: ChunkWriter,
}

impl TempStore {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("larder-admin-{}-{tag}", std::process::id()));
        let store = ChunkStore::open(&root, StoreOptions::default()).expect("the temp store opens");
        Self {
            root,
            writer: ChunkWriter::start(store),
        }
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn user(database: &Database, name: &str, role: Role) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", role)
        .await
        .expect("creating a test user works");
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the test user can log in")
        .1
}

async fn upload(
    database: &Database,
    store: &TempStore,
    user: &UserRecord,
    id: larder_core::LibraryId,
    name: &str,
    data: &[u8],
) {
    let data = data.to_vec();
    larder_service::upload_stream(
        database,
        &store.writer,
        user,
        id,
        &name.parse().expect("test paths are valid"),
        futures::stream::iter(vec![Ok::<_, String>(data)]),
    )
    .await
    .expect("uploaded");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn admins_manage_users(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("users");
    let alice = user(&database, "alice", Role::Admin).await;
    let bob = user(&database, "bob", Role::Member).await;
    let carol = user(&database, "carol", Role::Member).await;

    // Members can't administer.
    assert!(matches!(
        larder_service::admin_users(&database, &bob).await,
        Err(AdminError::NotAdmin)
    ));

    // Usage counts current files of owned libraries; quotas are set and
    // removed.
    let files = larder_service::create_library(&database, &bob, "Files")
        .await
        .expect("made")
        .id;
    let photos = larder_service::create_library(&database, &bob, "Photos")
        .await
        .expect("made")
        .id;
    upload(&database, &store, &bob, files, "/a.txt", &[1; 1000]).await;
    upload(&database, &store, &bob, photos, "/b.jpg", &[2; 500]).await;
    upload(&database, &store, &bob, photos, "/b.jpg", &[2; 300]).await;
    larder_service::create_library(&database, &carol, "Files")
        .await
        .expect("made");
    larder_service::admin_set_quota(&database, &alice, bob.id, Some(10_000))
        .await
        .expect("set");
    let users = larder_service::admin_users(&database, &alice)
        .await
        .expect("listed");
    let shown: Vec<(&str, Option<i64>, i64)> = users
        .iter()
        .map(|user| (user.user.username.as_str(), user.quota, user.usage))
        .collect();
    assert_eq!(
        shown,
        [
            ("alice", None, 0),
            ("bob", Some(10_000), 1300),
            ("carol", None, 0)
        ],
        "old versions don't count"
    );
    larder_service::admin_set_quota(&database, &alice, bob.id, None)
        .await
        .expect("removed");
    assert!(matches!(
        larder_service::admin_set_quota(&database, &alice, bob.id, Some(-1)).await,
        Err(AdminError::BadQuota)
    ));

    // Roles: the last administrator stays one.
    assert!(matches!(
        larder_service::admin_set_role(&database, &alice, alice.id, Role::Member).await,
        Err(AdminError::LastAdmin)
    ));
    larder_service::admin_set_role(&database, &alice, carol.id, Role::Admin)
        .await
        .expect("promoted");
    larder_service::admin_set_role(&database, &alice, carol.id, Role::Member)
        .await
        .expect("demoted");

    // A reset password works, and ends the user's sessions.
    let (token, _) = larder_service::log_in(&database, "bob", "long enough")
        .await
        .expect("logged in");
    larder_service::admin_reset_password(&database, &alice, bob.id, "a new password")
        .await
        .expect("reset");
    assert!(
        larder_service::session_user(&database, &token)
            .await
            .expect("checked")
            .is_none()
    );
    larder_service::log_in(&database, "bob", "a new password")
        .await
        .expect("the new password works");

    // Bob goes; Carol gets his libraries, a taken name marked, and no
    // share with herself.
    larder_service::share_library(&database, &bob, photos, "carol", Permission::ReadWrite)
        .await
        .expect("shared");
    assert!(matches!(
        larder_service::admin_delete_user(&database, &alice, bob.id, Some(bob.id)).await,
        Err(AdminError::SameHeir)
    ));
    larder_service::admin_delete_user(&database, &alice, bob.id, Some(carol.id))
        .await
        .expect("deleted");
    let mut names: Vec<String> = larder_service::list_libraries(&database, &carol)
        .await
        .expect("listed")
        .into_iter()
        .map(|library| library.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["Files", "Files (from bob)", "Photos"]);
    assert!(
        larder_service::shared_with_me(&database, &carol)
            .await
            .expect("listed")
            .is_empty(),
        "her own library isn't shared with her"
    );
    assert!(
        larder_service::log_in(&database, "bob", "a new password")
            .await
            .is_err()
    );

    // Carol goes with her libraries; Alice can't delete herself.
    larder_service::admin_delete_user(&database, &alice, carol.id, None)
        .await
        .expect("deleted");
    assert!(
        larder_service::list_libraries(&database, &carol)
            .await
            .expect("listed")
            .is_empty()
    );
    let users = larder_service::admin_users(&database, &alice)
        .await
        .expect("listed");
    assert_eq!(users.len(), 1);
    assert!(matches!(
        larder_service::admin_delete_user(&database, &alice, alice.id, None).await,
        Err(AdminError::Yourself)
    ));
}
