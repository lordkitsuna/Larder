//! Administration of users against a real database (D-047). Run with
//! `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::path::PathBuf;

use futures::StreamExt;
use larder_core::GroupRole;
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
        .into_session()
        .expect("no second step")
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
        .expect("logged in")
        .into_session()
        .expect("no second step");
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
        .expect("the new password works")
        .into_session()
        .expect("no second step");

    // Bob goes; Carol gets his libraries, a taken name marked, and no
    // share with herself.
    larder_service::share_library(&database, &bob, photos, "carol", Permission::ReadWrite)
        .await
        .expect("shared");
    assert!(matches!(
        larder_service::admin_delete_user(&database, &alice, bob.id, Some(bob.id), None).await,
        Err(AdminError::SameHeir)
    ));
    larder_service::admin_delete_user(&database, &alice, bob.id, Some(carol.id), None)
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
    larder_service::admin_delete_user(&database, &alice, carol.id, None, None)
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
        larder_service::admin_delete_user(&database, &alice, alice.id, None, None).await,
        Err(AdminError::Yourself)
    ));
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn quotas_limit_what_owners_store(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("quotas");
    let alice = user(&database, "alice", Role::Admin).await;
    let bob = user(&database, "bob", Role::Member).await;
    let carol = user(&database, "carol", Role::Member).await;
    let id = larder_service::create_library(&database, &bob, "Files")
        .await
        .expect("made")
        .id;
    larder_service::share_library(&database, &bob, id, "carol", Permission::ReadWrite)
        .await
        .expect("shared");
    let path = |text: &str| -> larder_core::EntryPath { text.parse().expect("valid") };
    let quota_full = |result: Result<_, larder_service::FilesError>| {
        matches!(result, Err(larder_service::FilesError::QuotaExceeded))
    };

    // Without a quota nothing is refused, and nothing is shown.
    upload(&database, &store, &bob, id, "/a.bin", &[1; 600]).await;
    assert_eq!(
        larder_service::my_space(&database, &bob)
            .await
            .expect("read"),
        None
    );

    larder_service::admin_set_quota(&database, &alice, bob.id, Some(1000))
        .await
        .expect("set");
    assert_eq!(
        larder_service::my_space(&database, &bob)
            .await
            .expect("read"),
        Some((600, 1000))
    );
    let over = larder_service::upload_stream(
        &database,
        &store.writer,
        &bob,
        id,
        &path("/b.bin"),
        futures::stream::iter(vec![Ok::<_, String>(vec![2; 600])]),
    )
    .await;
    assert!(quota_full(over.map(|_| ())), "600 + 600 is past 1000");
    // A new version counts what it adds: 900 replaces 600.
    upload(&database, &store, &bob, id, "/a.bin", &[3; 900]).await;
    assert!(quota_full(
        larder_service::copy_path(&database, &bob, id, &path("/a.bin"), &path("/"))
            .await
            .map(|_| ())
    ));
    // Carol's uploads to Bob's library count against Bob's quota.
    let carols = larder_service::upload_stream(
        &database,
        &store.writer,
        &carol,
        id,
        &path("/c.bin"),
        futures::stream::iter(vec![Ok::<_, String>(vec![4; 200])]),
    )
    .await;
    assert!(quota_full(carols.map(|_| ())));

    // A streamed upload past the quota stops at the first piece past it,
    // without reading the rest of the body.
    let read = std::sync::atomic::AtomicUsize::new(0);
    let pieces = futures::stream::iter((0..64).map(|_| Ok::<_, String>(vec![5; 64 * 1024])))
        .inspect(|_| {
            read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
    let stopped = larder_service::upload_stream(
        &database,
        &store.writer,
        &bob,
        id,
        &path("/huge.bin"),
        pieces,
    )
    .await;
    assert!(quota_full(stopped.map(|_| ())), "4 MiB is past the quota");
    assert_eq!(
        read.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "one piece was read"
    );

    // Restores are refused while the quota is used up, allowed below it.
    larder_service::admin_set_quota(&database, &alice, bob.id, Some(900))
        .await
        .expect("set");
    larder_service::create_folder(&database, &bob, id, &path("/Old"))
        .await
        .expect("made");
    larder_service::delete_path(&database, &bob, id, &path("/Old"))
        .await
        .expect("deleted");
    let trashed = larder_service::list_trash(&database, &bob, id)
        .await
        .expect("listed");
    let old = trashed
        .iter()
        .find(|item| item.name == "Old")
        .expect("in the trash");
    assert!(quota_full(
        larder_service::restore_from_trash(&database, &bob, id, old.node_id, old.deleted_seq)
            .await
            .map(|_| ())
    ));
    larder_service::admin_set_quota(&database, &alice, bob.id, Some(1000))
        .await
        .expect("set");
    larder_service::restore_from_trash(&database, &bob, id, old.node_id, old.deleted_seq)
        .await
        .expect("restored below the quota");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn admins_manage_libraries(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("libraries");
    let alice = user(&database, "alice", Role::Admin).await;
    let bob = user(&database, "bob", Role::Member).await;
    let carol = user(&database, "carol", Role::Member).await;
    let path = |text: &str| -> larder_core::EntryPath { text.parse().expect("valid") };
    let id = larder_service::create_library(&database, &bob, "Files")
        .await
        .expect("made")
        .id;
    larder_service::create_library(&database, &carol, "Files")
        .await
        .expect("made");
    upload(&database, &store, &bob, id, "/a.bin", &[1; 600]).await;
    upload(&database, &store, &bob, id, "/b.bin", &[1; 600]).await;
    upload(&database, &store, &bob, id, "/a.bin", &[2; 100]).await;
    larder_service::share_library(&database, &bob, id, "carol", Permission::ReadWrite)
        .await
        .expect("shared");
    let link = larder_service::create_download_link(
        &database,
        &bob,
        id,
        &path("/b.bin"),
        larder_service::LinkOptions {
            password: None,
            expire_days: None,
            allow_upload: false,
        },
    )
    .await
    .expect("made");

    // Members see nothing of it.
    assert!(matches!(
        larder_service::admin_libraries(&database, &bob).await,
        Err(AdminError::NotAdmin)
    ));
    assert!(matches!(
        larder_service::admin_storage(&database, &carol).await,
        Err(AdminError::NotAdmin)
    ));

    let libraries = larder_service::admin_libraries(&database, &alice)
        .await
        .expect("listed");
    let listed: Vec<(&str, &str, i64, i64)> = libraries
        .iter()
        .map(|library| {
            (
                library.name.as_str(),
                library.owner.username.as_str(),
                library.files,
                library.size,
            )
        })
        .collect();
    assert_eq!(listed, [("Files", "bob", 2, 700), ("Files", "carol", 0, 0)]);

    // Three versions (b.bin, and a.bin's two) of 1300 bytes in all; the two
    // equal ones share a chunk, so the chunks hold 700.
    let stats = larder_service::admin_storage(&database, &alice)
        .await
        .expect("read");
    assert_eq!(
        (stats.users, stats.libraries, stats.files, stats.file_bytes),
        (3, 2, 2, 700)
    );
    assert_eq!((stats.versions, stats.version_bytes), (3, 1300));
    assert_eq!((stats.chunks, stats.chunk_bytes), (2, 700));
    assert!(stats.stored_bytes > 0);

    // Carol gets Bob's library: renamed beside hers, her share and Bob's link gone.
    assert!(matches!(
        larder_service::admin_transfer_library(&database, &alice, id, larder_core::UserId::new(-1))
            .await,
        Err(AdminError::NotFound)
    ));
    let name = larder_service::admin_transfer_library(&database, &alice, id, carol.id)
        .await
        .expect("transferred");
    assert_eq!(name, "Files (from bob)");
    let carols: Vec<String> = larder_service::list_libraries(&database, &carol)
        .await
        .expect("listed")
        .into_iter()
        .map(|library| library.name.to_string())
        .collect();
    assert_eq!(carols, ["Files", "Files (from bob)"]);
    assert!(
        larder_service::list_libraries(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );
    assert!(
        larder_service::open_link(&database, &link.token)
            .await
            .is_err()
    );

    larder_service::admin_delete_library(&database, &alice, id)
        .await
        .expect("deleted");
    assert!(matches!(
        larder_service::admin_delete_library(&database, &alice, id).await,
        Err(AdminError::NoLibrary)
    ));
    assert_eq!(
        larder_service::admin_libraries(&database, &alice)
            .await
            .expect("listed")
            .len(),
        1
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn folders_and_libraries_are_measured(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("measured");
    let bob = user(&database, "bob", Role::Member).await;
    let carol = user(&database, "carol", Role::Member).await;
    let path = |text: &str| -> larder_core::EntryPath { text.parse().expect("valid") };
    let id = larder_service::create_library(&database, &bob, "Files")
        .await
        .expect("made")
        .id;
    let empty = larder_service::create_library(&database, &bob, "Empty")
        .await
        .expect("made")
        .id;
    for folder in ["/docs", "/docs/old", "/docs/none"] {
        larder_service::create_folder(&database, &bob, id, &path(folder))
            .await
            .expect("made");
    }
    upload(&database, &store, &bob, id, "/top.bin", &[1; 100]).await;
    upload(&database, &store, &bob, id, "/docs/a.bin", &[2; 200]).await;
    upload(&database, &store, &bob, id, "/docs/old/b.bin", &[3; 300]).await;
    let stats = |at: &'static str| {
        let database = database.clone();
        let bob = bob.clone();
        async move {
            larder_service::folder_stats(&database, &bob, id, &path(at))
                .await
                .expect("counted")
        }
    };
    let counted = |files, folders, size| larder_service::FolderStats {
        files,
        folders,
        size,
    };

    // Everything below the folder, at any depth; the root counts it all.
    assert_eq!(stats("/docs").await, counted(2, 2, 500));
    assert_eq!(stats("/docs/none").await, counted(0, 0, 0));
    assert_eq!(stats("/").await, counted(3, 3, 600));
    assert_eq!(
        larder_service::folder_stats(&database, &bob, empty, &path("/"))
            .await
            .expect("counted"),
        counted(0, 0, 0)
    );
    assert!(matches!(
        larder_service::folder_stats(&database, &bob, id, &path("/top.bin")).await,
        Err(larder_service::FilesError::NotAFolder)
    ));
    // Others can't measure what they can't open.
    assert!(matches!(
        larder_service::folder_stats(&database, &carol, id, &path("/docs")).await,
        Err(larder_service::FilesError::LibraryNotFound)
    ));

    // Libraries: current files only, deleted ones stop counting.
    larder_service::delete_path(&database, &bob, id, &path("/top.bin"))
        .await
        .expect("deleted");
    let sizes = larder_service::library_sizes(&database, &bob)
        .await
        .expect("measured");
    assert_eq!(sizes.get(&id), Some(&500));
    assert_eq!(sizes.get(&empty), None);
    assert!(
        larder_service::library_sizes(&database, &carol)
            .await
            .expect("measured")
            .is_empty()
    );
}

/// (group name, role) of each group `user` is in, by name.
async fn groups_of(database: &Database, user: &UserRecord) -> Vec<(String, GroupRole)> {
    let mut groups: Vec<(String, GroupRole)> = larder_service::my_groups(database, user)
        .await
        .expect("listed")
        .into_iter()
        .map(|summary| (summary.group.name, summary.role))
        .collect();
    groups.sort();
    groups
}

/// A deleted user's groups get the owner the administrator picks, or go
/// (D-068).
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_deleted_owners_groups_go_to_the_chosen_user_or_away(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice", Role::Admin).await;
    let bob = user(&database, "bob", Role::Member).await;
    let carol = user(&database, "carol", Role::Member).await;
    let dave = user(&database, "dave", Role::Member).await;
    for name in ["Team", "Solo"] {
        larder_service::create_group(&database, &bob, name)
            .await
            .expect("created");
    }
    let team = larder_service::my_groups(&database, &bob)
        .await
        .expect("listed")
        .into_iter()
        .find(|summary| summary.group.name == "Team")
        .expect("bob's group")
        .group
        .id;
    larder_service::add_group_member(&database, &bob, team, "carol")
        .await
        .expect("added");
    larder_service::set_group_admin(&database, &bob, team, carol.id, true)
        .await
        .expect("made an admin");
    let owned = larder_service::admin_users(&database, &alice)
        .await
        .expect("listed")
        .into_iter()
        .find(|record| record.user.id == bob.id)
        .expect("bob is listed")
        .groups_owned;
    assert_eq!(owned, 2);

    assert!(matches!(
        larder_service::admin_delete_user(&database, &alice, bob.id, None, Some(bob.id)).await,
        Err(AdminError::SameHeir)
    ));
    let nobody = larder_core::UserId::new(i64::MAX);
    assert!(matches!(
        larder_service::admin_delete_user(&database, &alice, bob.id, None, Some(nobody)).await,
        Err(AdminError::NotFound)
    ));
    // Carol, an admin of one, owns both now.
    larder_service::admin_delete_user(&database, &alice, bob.id, Some(dave.id), Some(carol.id))
        .await
        .expect("deleted");
    assert_eq!(
        groups_of(&database, &carol).await,
        [
            ("Solo".to_owned(), GroupRole::Owner),
            ("Team".to_owned(), GroupRole::Owner),
        ]
    );

    // A user deleted with her libraries still hands her groups on.
    let erin = user(&database, "erin", Role::Member).await;
    larder_service::create_group(&database, &erin, "Erin's")
        .await
        .expect("created");
    larder_service::admin_delete_user(&database, &alice, erin.id, None, Some(carol.id))
        .await
        .expect("deleted");
    assert!(
        groups_of(&database, &carol)
            .await
            .contains(&("Erin's".to_owned(), GroupRole::Owner))
    );

    // Deleting her with no one to take them deletes the groups; Dave, a
    // member, is in none afterwards.
    larder_service::add_group_member(&database, &carol, team, "dave")
        .await
        .expect("added");
    larder_service::admin_delete_user(&database, &alice, carol.id, None, None)
        .await
        .expect("deleted");
    assert!(groups_of(&database, &dave).await.is_empty());
}
