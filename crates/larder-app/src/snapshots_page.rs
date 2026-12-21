//! A library's changes, and the library as it was after any of them: browse
//! it, download from it, restore an entry or the whole library (D-025).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::ChangeInfo;
use crate::files_api::EntryInfo;
use crate::files_api::LibraryChanges;
use crate::files_api::RestoreLibrary;
use crate::files_api::RestoreSnapshotEntry;
use crate::files_api::SnapshotListing;
use crate::files_api::list_changes;
use crate::files_api::list_snapshot;
use crate::format::changes_href;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::snapshot_download_href;
use crate::format::snapshot_href;
use crate::format::utc_date_time;
use crate::format::zip_href;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;

/// The library's list of changes, a page at a time (`before` in the query).
#[component]
pub fn ChangesPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let before = move || query.read().get("before").and_then(|seq| seq.parse().ok());
    let listing = Resource::new(
        move || (library_id(), before()),
        |(id, before)| list_changes(id, before),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || listing.get().map(|result| match result {
                Ok(changes) => view! { <ChangesView changes/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

#[component]
fn ChangesView(changes: LibraryChanges) -> impl IntoView {
    let LibraryChanges {
        now,
        library,
        changes,
        more,
    } = changes;
    let older = more
        .then(|| changes.last().map(|change| changes_href(&library.id, Some(change.seq))))
        .flatten()
        .map(|href| view! { <p class="more-changes"><a class="button subtle" href=href>"Older changes"</a></p> });
    let rows = changes
        .into_iter()
        .map(|change| {
            let href = snapshot_href(&library.id, change.seq, "/");
            view! {
                <tr>
                    <td class="time-cell" title=utc_date_time(change.created_at)>
                        {relative_time(now, change.created_at)}
                    </td>
                    <td>{change.author.unwrap_or_default()}</td>
                    <td class="change-description">
                        {crate::encrypted_library::shown_text(&library.id, library.encrypted, change.description)}
                    </td>
                    <td class="actions-cell">
                        <a class="button subtle" href=href>"View snapshot"</a>
                    </td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <Title text=format!("History · {} · Larder", library.name)/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">
                <a class="crumb" href=folder_href(&library.id, "/")>{library.name.clone()}</a>
                <span class="crumb-separator">"/"</span>
                <span class="crumb current">"History"</span>
            </nav>
        </div>
        <p class="muted trash-note">
            "Every change to the library. View a snapshot to see the library as it was after it, "
            "and to restore files, folders or the whole library from it. "
            {if library.history_days.is_none() {
                "This library keeps all of its history."
            } else {
                "Snapshots go back a year; files deleted more than 30 days ago are not in them."
            }}
        </p>
        <table class="item-table changes-table">
            <thead>
                <tr>
                    <th class="time-cell">"Time"</th>
                    <th>"Modifier"</th>
                    <th>"Change"</th>
                    <th class="actions-cell"></th>
                </tr>
            </thead>
            <tbody>{rows}</tbody>
        </table>
        {older}
    }
}

/// One folder of a snapshot: `at` (the change) and `p` (the folder) in the
/// query.
#[component]
pub fn SnapshotPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let at = move || {
        query
            .read()
            .get("at")
            .and_then(|seq| seq.parse::<i64>().ok())
            .unwrap_or_default()
    };
    let path = move || query.read().get("p").unwrap_or_else(|| "/".to_owned());
    let restore = ServerAction::<RestoreSnapshotEntry>::new();
    let restore_all = ServerAction::<RestoreLibrary>::new();
    let listing = Resource::new(
        move || (library_id(), at(), path()),
        |(id, at, path)| list_snapshot(id, at, path),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || listing.get().map(|result| match result {
                Ok(snapshot) => view! { <SnapshotView snapshot restore restore_all/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

#[component]
fn SnapshotView(
    snapshot: SnapshotListing,
    restore: ServerAction<RestoreSnapshotEntry>,
    restore_all: ServerAction<RestoreLibrary>,
) -> impl IntoView {
    let SnapshotListing {
        now,
        library,
        change,
        path,
        entries,
    } = snapshot;
    let library_id = StoredValue::new(library.id.clone());
    let confirming = RwSignal::new(false);
    let encrypted = library.encrypted;
    let crumbs = snapshot_crumbs(&library.id, &library.name, change.seq, &path, encrypted);
    let outcome = move || {
        let entry = restore.value().get().map(|result| match result {
            Ok(path) => {
                let folder = match path.rsplit_once('/') {
                    Some(("", _)) | None => "/".to_owned(),
                    Some((folder, _)) => folder.to_owned(),
                };
                view! {
                    <p class="notice">
                        "Restored to "
                        <a href=folder_href(&library_id.get_value(), &folder)>
                            {crate::encrypted_library::shown_text(&library_id.get_value(), encrypted, path)}
                        </a>
                    </p>
                }
                .into_any()
            }
            Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
        });
        let all = restore_all.value().get().map(|result| match result {
            Ok(true) => view! {
                <p class="notice">
                    "The library was restored. "
                    <a href=folder_href(&library_id.get_value(), "/")>"Open it"</a>
                </p>
            }
            .into_any(),
            Ok(false) => {
                view! { <p class="notice">"The library is already as it was then."</p> }.into_any()
            }
            Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
        });
        (entry, all)
    };
    // Closes the dialog once the library restore has an answer.
    Effect::new(move |_| {
        if restore_all.value().get().is_some() {
            confirming.set(false);
        }
    });
    // Folders first, as in a folder's own list (D-057).
    let mut entries = entries;
    entries.sort_by(|a, b| {
        b.is_folder
            .cmp(&a.is_folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let empty = entries.is_empty();
    let zip = zip_href(&library.id, &path, "") + &format!("&at={}", change.seq);
    let rows = entries
        .into_iter()
        .map(|entry| {
            view! {
                <SnapshotRow entry now library_id=library.id.clone() at=change.seq folder=path.clone()
                    encrypted can_write=library.can_write() restore/>
            }
        })
        .collect_view();
    let at = change.seq;
    let is_owner = library.is_owner();
    view! {
        <Title text=format!("Snapshot · {} · Larder", library.name)/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
            <div class="toolbar">
                // Encrypted snapshots are restored, not downloaded, for now (D-046).
                {(!encrypted).then(|| view! {
                    <a class="button subtle" href=zip.clone() download rel="external">"Download all"</a>
                })}
                {is_owner.then(|| view! {
                    <button type="button" class="button subtle" on:click=move |_| confirming.set(true)>
                        "Restore library"
                    </button>
                })}
            </div>
        </div>
        <SnapshotNote change now library_id=library.id.clone() encrypted/>
        {outcome}
        {empty.then(|| view! { <div class="empty-state"><p>"This folder was empty."</p></div> })}
        <table class="item-table snapshot-table">
            <thead>
                <tr>
                    <th class="icon-cell"></th>
                    <th>"Name"</th>
                    <th class="size-cell">"Size"</th>
                    <th class="time-cell">"Last update"</th>
                    <th class="actions-cell"></th>
                </tr>
            </thead>
            <tbody>{rows}</tbody>
        </table>
        {move || confirming.get().then(|| {
            let close = Callback::new(move |()| confirming.set(false));
            view! {
                <Modal title="Restore library".to_owned() on_close=close>
                    <ActionForm action=restore_all>
                        <input type="hidden" name="library_id" value=library_id.get_value()/>
                        <input type="hidden" name="at" value=at.to_string()/>
                        <p>
                            "Make the whole library as it was in this snapshot? Files and folders "
                            "added since go to the trash, and the restore itself can be undone "
                            "from the library's history."
                        </p>
                        <ActionError value=restore_all.value()/>
                        <DialogButtons submit="Restore" on_cancel=close pending=restore_all.pending()/>
                    </ActionForm>
                </Modal>
            }
        })}
    }
}

/// Which change the snapshot is of.
#[component]
fn SnapshotNote(
    change: ChangeInfo,
    now: i64,
    library_id: String,
    encrypted: bool,
) -> impl IntoView {
    let by = change
        .author
        .map(|who| format!(" by {who}"))
        .unwrap_or_default();
    view! {
        <p class="muted trash-note snapshot-note">
            "The library as it was after "
            <strong>{crate::encrypted_library::shown_text(&library_id, encrypted, change.description)}</strong>
            {by} ", "
            <span title=utc_date_time(change.created_at)>{relative_time(now, change.created_at)}</span>
            "."
        </p>
    }
}

/// Breadcrumbs whose links stay in the snapshot.
fn snapshot_crumbs(
    library_id: &str,
    library_name: &str,
    at: i64,
    path: &str,
    encrypted: bool,
) -> Vec<AnyView> {
    let show =
        |name: &str| crate::encrypted_library::shown_text(library_id, encrypted, name.to_owned());
    let names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
    let mut items = vec![
        view! { <a class="crumb" href=folder_href(library_id, "/")>{library_name.to_owned()}</a> }
            .into_any(),
        view! { <span class="crumb-separator">"/"</span> }.into_any(),
        view! { <a class="crumb" href=changes_href(library_id, None)>"History"</a> }.into_any(),
        view! { <span class="crumb-separator">"/"</span> }.into_any(),
    ];
    if names.is_empty() {
        items.push(view! { <span class="crumb current">"Snapshot"</span> }.into_any());
    } else {
        items.push(
            view! { <a class="crumb" href=snapshot_href(library_id, at, "/")>"Snapshot"</a> }
                .into_any(),
        );
    }
    let mut walked = String::new();
    for (index, name) in names.iter().enumerate() {
        walked = join_path(&walked, name);
        items.push(view! { <span class="crumb-separator">"/"</span> }.into_any());
        let item = if index + 1 == names.len() {
            view! { <span class="crumb current">{show(name)}</span> }.into_any()
        } else {
            view! { <a class="crumb" href=snapshot_href(library_id, at, &walked)>{show(name)}</a> }
                .into_any()
        };
        items.push(item);
    }
    items
}

/// One entry of a snapshot folder.
#[component]
fn SnapshotRow(
    entry: EntryInfo,
    now: i64,
    library_id: String,
    at: i64,
    folder: String,
    /// Names are hashes, opened here; files aren't downloaded (D-046).
    encrypted: bool,
    /// Read-only users see no Restore button (D-031).
    can_write: bool,
    restore: ServerAction<RestoreSnapshotEntry>,
) -> impl IntoView {
    let path = join_path(&folder, &entry.name);
    let shown = crate::encrypted_library::shown_text(&library_id, encrypted, entry.name.clone());
    let (icon, name) = if entry.is_folder {
        (
            view! { <FolderIcon/> }.into_any(),
            view! { <a class="item-name" href=snapshot_href(&library_id, at, &path)>{shown}</a> }
                .into_any(),
        )
    } else if encrypted {
        (
            view! { <FileIcon/> }.into_any(),
            view! { <span class="item-name">{shown}</span> }.into_any(),
        )
    } else {
        (
            view! { <FileIcon name=entry.name.clone()/> }.into_any(),
            view! {
                <a class="item-name" href=snapshot_download_href(&library_id, &path, at) download rel="external">
                    {entry.name.clone()}
                </a>
            }
            .into_any(),
        )
    };
    let request = RestoreSnapshotEntry {
        library_id,
        at,
        path,
    };
    view! {
        <tr>
            <td class="icon-cell">{icon}</td>
            <td>{name}</td>
            <td class="size-cell">{entry.size.map(format_size)}</td>
            <td class="time-cell" title=utc_date_time(entry.changed_at)>
                {relative_time(now, entry.changed_at)}
            </td>
            <td class="actions-cell">
                {can_write.then(|| view! {
                    <button type="button" class="button subtle" disabled=move || restore.pending().get()
                        on:click=move |_| { restore.dispatch(request.clone()); }>
                        "Restore"
                    </button>
                })}
            </td>
        </tr>
    }
}
