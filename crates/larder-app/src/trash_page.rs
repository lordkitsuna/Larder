//! A library's trash: what was deleted, and putting it back (D-022).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;

use crate::auth::error_message;
use crate::files_api::RestoreTrashItem;
use crate::files_api::TrashInfo;
use crate::files_api::TrashListing;
use crate::files_api::list_trash;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;

/// The trash page.
#[component]
pub fn TrashPage() -> impl IntoView {
    let params = use_params_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let restore = ServerAction::<RestoreTrashItem>::new();
    let listing = Resource::new(
        move || (library_id(), restore.version().get()),
        |(id, _)| list_trash(id),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || listing.get().map(|result| match result {
                Ok(trash) => view! { <TrashView trash restore/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

/// Title bar, the last restore's outcome and the table.
#[component]
fn TrashView(trash: TrashListing, restore: ServerAction<RestoreTrashItem>) -> impl IntoView {
    let TrashListing {
        now,
        library,
        items,
    } = trash;
    let library_id = StoredValue::new(library.id.clone());
    let encrypted = library.encrypted;
    let keep_all = library.history_days.is_none();
    let can_write = library.can_write();
    let outcome = move || {
        restore.value().get().map(|result| match result {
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
        })
    };
    view! {
        <Title text=format!("Trash · {} · Larder", library.name)/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">
                <a class="crumb" href=folder_href(&library.id, "/")>{library.name.clone()}</a>
                <span class="crumb-separator">"/"</span>
                <span class="crumb current">"Trash"</span>
            </nav>
        </div>
        {outcome}
        <p class="muted trash-note">
            {if keep_all {
                "This library keeps deleted items until it is deleted."
            } else {
                "Deleted items can be restored for 30 days."
            }}
        </p>
        {if items.is_empty() {
            view! {
                <div class="empty-state">
                    <p>"The trash is empty."</p>
                </div>
            }
            .into_any()
        } else {
            view! {
                <table class="item-table trash-table">
                    <thead>
                        <tr>
                            <th class="icon-cell"></th>
                            <th>"Name"</th>
                            <th>"Original folder"</th>
                            <th class="size-cell">"Size"</th>
                            <th class="time-cell">"Deleted"</th>
                            <th class="actions-cell"></th>
                        </tr>
                    </thead>
                    <tbody>
                        {items.into_iter().map(|item| view! {
                            <TrashRow item now library_id=library_id.get_value() encrypted can_write restore/>
                        }).collect_view()}
                    </tbody>
                </table>
            }
            .into_any()
        }}
    }
}

/// One deleted entry.
#[component]
fn TrashRow(
    item: TrashInfo,
    now: i64,
    library_id: String,
    /// Names are hashes, opened here (D-046).
    encrypted: bool,
    /// Read-only users see no Restore button (D-031).
    can_write: bool,
    restore: ServerAction<RestoreTrashItem>,
) -> impl IntoView {
    let by = item
        .deleted_by
        .clone()
        .map(|who| view! { <span class="deleted-by">"by " {who}</span> });
    let request = RestoreTrashItem {
        library_id: library_id.clone(),
        node_id: item.node_id,
        deleted_seq: item.deleted_seq,
    };
    view! {
        <tr>
            <td class="icon-cell">
                {if item.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon/> }.into_any() }}
            </td>
            <td><span class="item-name">{crate::encrypted_library::shown_text(&library_id, encrypted, item.name.clone())}</span></td>
            <td>
                <a class="trash-folder" href=folder_href(&library_id, &item.folder)>
                    {crate::encrypted_library::shown_text(&library_id, encrypted, item.folder.clone())}
                </a>
            </td>
            <td class="size-cell">{item.size.map(format_size)}</td>
            <td class="time-cell" title=utc_date_time(item.deleted_at)>
                {relative_time(now, item.deleted_at)}
                {by}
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
