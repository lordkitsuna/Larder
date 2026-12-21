//! A library's trash: what was deleted, and putting it back (D-022).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;

use crate::auth::error_message;
use crate::files_api::EmptyTrash;
use crate::files_api::RestoreTrashItem;
use crate::files_api::RestoreTrashItems;
use crate::files_api::TrashInfo;
use crate::files_api::TrashListing;
use crate::files_api::list_trash;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;

/// The trash page.
#[component]
pub fn TrashPage() -> impl IntoView {
    let params = use_params_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let restore = ServerAction::<RestoreTrashItem>::new();
    let restore_many = ServerAction::<RestoreTrashItems>::new();
    let empty = ServerAction::<EmptyTrash>::new();
    let listing = Resource::new(
        move || {
            (
                library_id(),
                restore.version().get(),
                restore_many.version().get(),
                empty.version().get(),
            )
        },
        |(id, ..)| list_trash(id),
    );
    let actions = TrashActions {
        restore,
        restore_many,
        empty,
    };
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || listing.get().map(|result| match result {
                Ok(trash) => view! { <TrashView trash actions/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

/// What the trash page does.
#[derive(Clone, Copy)]
struct TrashActions {
    restore: ServerAction<RestoreTrashItem>,
    /// The checked items (D-057).
    restore_many: ServerAction<RestoreTrashItems>,
    empty: ServerAction<EmptyTrash>,
}

/// Title bar, the last action's outcome and the table.
#[component]
fn TrashView(trash: TrashListing, actions: TrashActions) -> impl IntoView {
    let TrashActions {
        restore,
        restore_many,
        empty,
    } = actions;
    let TrashListing {
        now,
        library,
        items,
    } = trash;
    let library_id = StoredValue::new(library.id.clone());
    let encrypted = library.encrypted;
    let keep_all = library.history_days.is_none();
    let can_write = library.can_write();
    let can_empty = library.is_owner() && !items.is_empty();
    let count = items.len();
    // Checked items as `node_id:deleted_seq`.
    let checked = RwSignal::new(Vec::<String>::new());
    let all_keys: Vec<String> = items
        .iter()
        .map(|item| format!("{}:{}", item.node_id, item.deleted_seq))
        .collect();
    let all_checked = {
        let total = all_keys.len();
        move || total > 0 && checked.with(|keys| keys.len() == total)
    };
    let confirming = RwSignal::new(false);
    let root_name = StoredValue::new(library.name.clone());
    let many_outcome = move || {
        let restored = restore_many.value().get().map(|result| match result {
            Ok(1) => view! { <p class="notice">"1 item restored."</p> }.into_any(),
            Ok(count) => view! { <p class="notice">{count} " items restored."</p> }.into_any(),
            Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
        });
        let emptied = empty.value().get().map(|result| match result {
            Ok(_) => view! { <p class="notice">"The trash was emptied."</p> }.into_any(),
            Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
        });
        (restored, emptied)
    };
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
            <div class="toolbar">
                {move || {
                    let keys = checked.get();
                    (can_write && !keys.is_empty()).then(|| {
                        let count = keys.len();
                        view! {
                            <button type="button" class="button" disabled=move || restore_many.pending().get()
                                on:click=move |_| {
                                    restore_many.dispatch(RestoreTrashItems {
                                        library_id: library_id.get_value(),
                                        items: keys.join(","),
                                    });
                                }>
                                {format!("Restore {count}")}
                            </button>
                        }
                    })
                }}
                {can_empty.then(|| view! {
                    <button type="button" class="button subtle" on:click=move |_| {
                        empty.value().set(None);
                        confirming.set(true);
                    }>"Empty trash"</button>
                })}
            </div>
        </div>
        {outcome}
        {many_outcome}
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
                            {can_write.then(|| view! {
                                <th class="check-cell">
                                    <input type="checkbox" aria-label="Select all"
                                        prop:checked=all_checked
                                        on:change=move |_| {
                                            if all_checked() {
                                                checked.set(Vec::new());
                                            } else {
                                                checked.set(all_keys.clone());
                                            }
                                        }/>
                                </th>
                            })}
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
                            <TrashRow item now library_id=library_id.get_value() root_name=root_name.get_value()
                                encrypted can_write restore checked/>
                        }).collect_view()}
                    </tbody>
                </table>
            }
            .into_any()
        }}
        {move || confirming.get().then(|| {
            let close = Callback::new(move |()| confirming.set(false));
            // Closes once the trash is emptied.
            Effect::new(move |_| {
                if matches!(empty.value().get(), Some(Ok(_))) {
                    confirming.set(false);
                }
            });
            view! {
                <Modal title="Empty trash".to_owned() on_close=close>
                    <ActionForm action=empty>
                        <input type="hidden" name="library_id" value=library_id.get_value()/>
                        <p>
                            "Delete the " {if count == 1 { "item".to_owned() } else { format!("{count} items") }}
                            " in the trash for good?"
                        </p>
                        <p class="muted">"They also leave the library's history, and can't be restored."</p>
                        <ActionError value=empty.value()/>
                        <DialogButtons submit="Empty trash" danger=true on_cancel=close pending=empty.pending()/>
                    </ActionForm>
                </Modal>
            }
        })}
    }
}

/// One deleted entry.
#[component]
fn TrashRow(
    item: TrashInfo,
    now: i64,
    library_id: String,
    /// What the library's top folder is called here.
    root_name: String,
    /// Names are hashes, opened here (D-046).
    encrypted: bool,
    /// Read-only users see no Restore button (D-031).
    can_write: bool,
    restore: ServerAction<RestoreTrashItem>,
    checked: RwSignal<Vec<String>>,
) -> impl IntoView {
    let key = format!("{}:{}", item.node_id, item.deleted_seq);
    let by = item
        .deleted_by
        .clone()
        .map(|who| view! { <span class="deleted-by">"by " {who}</span> });
    let request = RestoreTrashItem {
        library_id: library_id.clone(),
        node_id: item.node_id,
        deleted_seq: item.deleted_seq,
    };
    let folder = if item.folder == "/" {
        root_name.into_any()
    } else {
        crate::encrypted_library::shown_text(&library_id, encrypted, item.folder.clone())
    };
    view! {
        <tr>
            {can_write.then(|| {
                let (key, toggled) = (key.clone(), key.clone());
                view! {
                    <td class="check-cell">
                        <input type="checkbox" aria-label="Select"
                            prop:checked=move || checked.with(|keys| keys.contains(&key))
                            on:change=move |_| checked.update(|keys| {
                                if let Some(at) = keys.iter().position(|other| *other == toggled) {
                                    keys.remove(at);
                                } else {
                                    keys.push(toggled.clone());
                                }
                            })/>
                    </td>
                }
            })}
            <td class="icon-cell">
                {if item.is_folder {
                    view! { <FolderIcon/> }.into_any()
                } else {
                    // Names in encrypted libraries are sealed: no kind to show.
                    let name = if encrypted { String::new() } else { item.name.clone() };
                    view! { <FileIcon name/> }.into_any()
                }}
            </td>
            <td><span class="item-name">{crate::encrypted_library::shown_text(&library_id, encrypted, item.name.clone())}</span></td>
            <td>
                <a class="trash-folder" href=folder_href(&library_id, &item.folder)>{folder}</a>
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
