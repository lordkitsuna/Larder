//! A folder of a library: breadcrumbs, the folder's contents, New Folder and
//! delete. The folder path is the `p` query parameter (D-016).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::CreateFolder;
use crate::files_api::DeleteEntry;
use crate::files_api::EntryInfo;
use crate::files_api::FolderListing;
use crate::files_api::list_folder;
use crate::format::download_href;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::format::zip_href;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;
use crate::uploads::Uploads;
use crate::uploads::dropped_entries;
use crate::uploads::dropped_items;
use crate::uploads::picked_items;

/// Column the listing is sorted by; folders always come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Modified,
}

/// Which dialog is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Dialog {
    NewFolder,
    Delete(EntryInfo),
}

/// The folder view.
#[component]
pub fn LibraryPage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let path = move || query.read().get("p").unwrap_or_else(|| "/".to_owned());

    let create = ServerAction::<CreateFolder>::new();
    let delete = ServerAction::<DeleteEntry>::new();
    let uploads = expect_context::<Uploads>();
    let listing = Resource::new(
        move || {
            (
                library_id(),
                path(),
                create.version().get(),
                delete.version().get(),
                uploads.landed.get(),
            )
        },
        |(id, path, ..)| list_folder(id, path),
    );
    // Drags over the page that carry files; a counter because entering a child
    // element leaves its parent.
    let drag_depth = RwSignal::new(0_i32);
    let carries_files = |event: &leptos::ev::DragEvent| {
        event
            .data_transfer()
            .is_some_and(|transfer| transfer.types().includes(&"Files".into(), 0))
    };
    let dialog = RwSignal::new(None::<Dialog>);
    let selected = RwSignal::new(None::<String>);
    let sort = RwSignal::new((SortKey::Name, true));

    Effect::new(move |_| {
        let succeeded = create.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))));
        if succeeded {
            dialog.set(None);
        }
    });
    // A new folder or path starts without a selection.
    Effect::new(move |_| {
        path();
        selected.set(None);
    });
    let open = move |next: Dialog| {
        create.value().set(None);
        delete.value().set(None);
        dialog.set(Some(next));
    };

    view! {
        <div class="drop-zone" class:dragging=move || { drag_depth.get() > 0 }
            on:dragenter=move |event: leptos::ev::DragEvent| if carries_files(&event) {
                event.prevent_default();
                drag_depth.update(|depth| *depth += 1);
            }
            on:dragover=move |event: leptos::ev::DragEvent| if carries_files(&event) {
                event.prevent_default();
            }
            on:dragleave=move |_| drag_depth.update(|depth| *depth = (*depth - 1).max(0))
            on:drop=move |event: leptos::ev::DragEvent| {
                drag_depth.set(0);
                let Some(transfer) = event.data_transfer() else { return };
                event.prevent_default();
                let entries = dropped_entries(&transfer);
                let (library, folder) = (library_id(), path());
                leptos::task::spawn_local(async move {
                    uploads.add(&library, &folder, dropped_items(entries).await);
                });
            }>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || {
                listing.get().map(|result| match result {
                    Err(error) => view! {
                        <Title text="Larder"/>
                        <div class="pane-title"><h1>"Library"</h1></div>
                        <p class="form-error">{error_message(&error)}</p>
                    }
                    .into_any(),
                    Ok(folder) => view! {
                        <FolderView folder selected sort open/>
                    }
                    .into_any(),
                })
            }}
        </Transition>
        <div class="drop-hint">"Drop files or folders to upload them here"</div>
        </div>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            let id = library_id();
            match current {
                Dialog::NewFolder => view! {
                    <Modal title="New Folder".to_owned() on_close=close>
                        <ActionForm action=create>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="parent" value=path()/>
                            <label class="field">
                                <span>"Name"</span>
                                <input type="text" name="name" required autofocus/>
                            </label>
                            <ActionError value=create.value()/>
                            <DialogButtons submit="Create" on_cancel=close pending=create.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::Delete(entry) => {
                    let what = if entry.is_folder { "the folder" } else { "the file" };
                    let extra = if entry.is_folder { " and everything in it" } else { "" };
                    view! {
                        <Modal title="Delete".to_owned() on_close=close>
                            <ActionForm action=delete>
                                <input type="hidden" name="library_id" value=id/>
                                <input type="hidden" name="path" value=join_path(&path(), &entry.name)/>
                                <p>"Delete " {what} " " <strong>{entry.name.clone()}</strong> {extra} "?"</p>
                                <ActionError value=delete.value()/>
                                <DialogButtons submit="Delete" on_cancel=close pending=delete.pending()/>
                            </ActionForm>
                        </Modal>
                    }
                    .into_any()
                }
            }
        })}
    }
}

/// Title bar with breadcrumbs, the table and the details panel of one folder.
#[component]
fn FolderView(
    folder: FolderListing,
    selected: RwSignal<Option<String>>,
    sort: RwSignal<(SortKey, bool)>,
    open: impl Fn(Dialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let FolderListing {
        now,
        library,
        path,
        entries,
    } = folder;
    let title = if path == "/" {
        format!("{} · Larder", library.name)
    } else {
        format!(
            "{} · {} · Larder",
            path.rsplit('/').next().unwrap_or_default(),
            library.name
        )
    };
    let crumbs = breadcrumbs(&library.id, &library.name, &path);
    let is_empty = entries.is_empty();
    let entries = StoredValue::new(entries);
    let sorted = move || {
        let (key, ascending) = sort.get();
        let mut list = entries.get_value();
        list.sort_by(|a, b| {
            let order = match key {
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Modified => a.changed_at.cmp(&b.changed_at),
            };
            b.is_folder
                .cmp(&a.is_folder)
                .then(if ascending { order } else { order.reverse() })
        });
        list
    };
    let header = move |key: SortKey, label: &'static str| {
        let marker = move || match sort.get() {
            (current, true) if current == key => " ▲",
            (current, false) if current == key => " ▼",
            _ => "",
        };
        view! {
            <button type="button" class="sort-button"
                on:click=move |_| sort.update(|(current, ascending)| {
                    if *current == key {
                        *ascending = !*ascending;
                    } else {
                        (*current, *ascending) = (key, true);
                    }
                })>
                {label}{marker}
            </button>
        }
    };
    let library_id = library.id;
    let row_path = path;
    let (panel_library, panel_path) = (library_id.clone(), row_path.clone());

    view! {
        <Title text=title/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
            <div class="toolbar">
                <UploadMenu library_id=library_id.clone() path=row_path.clone()/>
                <button type="button" class="button subtle" on:click=move |_| open(Dialog::NewFolder)>"+ New Folder"</button>
            </div>
        </div>
        {if is_empty {
            view! {
                <div class="empty-state">
                    <FolderIcon/>
                    <p>"This folder is empty."</p>
                </div>
            }
            .into_any()
        } else {
            view! {
                <div class="with-details">
                    <table class="item-table">
                        <thead>
                            <tr>
                                <th class="icon-cell"></th>
                                <th>{header(SortKey::Name, "Name")}</th>
                                <th class="actions-cell"></th>
                                <th class="size-cell">{header(SortKey::Size, "Size")}</th>
                                <th class="time-cell">{header(SortKey::Modified, "Modified")}</th>
                            </tr>
                        </thead>
                        <tbody>
                            <For
                                each=sorted
                                key=|entry| entry.name.clone()
                                children=move |entry| {
                                    let name = entry.name.clone();
                                    let is_selected = {
                                        let name = name.clone();
                                        move || selected.get().as_deref() == Some(name.as_str())
                                    };
                                    let target = entry.clone();
                                    let entry_path = join_path(&row_path, &entry.name);
                                    let href = entry.is_folder.then(|| folder_href(&library_id, &entry_path));
                                    let download = download_link(&library_id, &row_path, &entry);
                                    let file_link = (!entry.is_folder).then(|| download.clone());
                                    view! {
                                        <tr class:selected=is_selected on:click=move |_| selected.set(Some(name.clone()))>
                                            <td class="icon-cell">
                                                {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon/> }.into_any() }}
                                            </td>
                                            <td>
                                                {match (href, file_link) {
                                                    (Some(href), _) => view! { <a class="item-name" href=href>{entry.name.clone()}</a> }.into_any(),
                                                    (None, Some(link)) => view! {
                                                        <a class="item-name" href=link download rel="external"
                                                            on:click=|event| event.stop_propagation()>
                                                            {entry.name.clone()}
                                                        </a>
                                                    }.into_any(),
                                                    (None, None) => view! { <span class="item-name">{entry.name.clone()}</span> }.into_any(),
                                                }}
                                            </td>
                                            <td class="actions-cell">
                                                <a class="row-action" href=download download rel="external"
                                                    title=if entry.is_folder { "Download as zip" } else { "Download" }
                                                    on:click=|event| event.stop_propagation()>
                                                    "Download"
                                                </a>
                                                <button type="button" class="row-action" title="Delete"
                                                    on:click=move |event| {
                                                        event.stop_propagation();
                                                        open(Dialog::Delete(target.clone()));
                                                    }>
                                                    "Delete"
                                                </button>
                                            </td>
                                            <td class="size-cell">{entry.size.map(format_size)}</td>
                                            <td class="time-cell" title=utc_date_time(entry.changed_at)>
                                                {relative_time(now, entry.changed_at)}
                                            </td>
                                        </tr>
                                    }
                                }
                            />
                        </tbody>
                    </table>
                    {move || {
                        let name = selected.get()?;
                        let entry = entries.with_value(|list| list.iter().find(|entry| entry.name == name).cloned())?;
                        let download = download_link(&panel_library, &panel_path, &entry);
                        Some(view! {
                            <aside class="details-panel" aria-label="Details">
                                <div class="details-header">
                                    {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon/> }.into_any() }}
                                    <h2>{entry.name.clone()}</h2>
                                    <button type="button" class="modal-close" aria-label="Close details"
                                        on:click=move |_| selected.set(None)>"×"</button>
                                </div>
                                <dl>
                                    <dt>"Type"</dt>
                                    <dd>{if entry.is_folder { "Folder" } else { "File" }}</dd>
                                    {entry.size.map(|size| view! {
                                        <dt>"Size"</dt>
                                        <dd title=format!("{size} bytes")>{format_size(size)}</dd>
                                    })}
                                    <dt>"Modified"</dt>
                                    <dd>{utc_date_time(entry.changed_at)}</dd>
                                </dl>
                                <div class="details-actions">
                                    <a class="button subtle" href=download download rel="external">"Download"</a>
                                    <button type="button" class="button subtle"
                                        on:click=move |_| open(Dialog::Delete(entry.clone()))>
                                        "Delete"
                                    </button>
                                </div>
                            </aside>
                        })
                    }}
                </div>
            }
            .into_any()
        }}
    }
}

/// Where an entry of the folder `parent` downloads from: the file itself, or
/// a zip of the folder.
fn download_link(library_id: &str, parent: &str, entry: &EntryInfo) -> String {
    if entry.is_folder {
        zip_href(library_id, parent, &entry.name)
    } else {
        download_href(library_id, &join_path(parent, &entry.name))
    }
}

/// The Upload button: a menu with "Upload Files" and "Upload Folder", each a
/// label around a hidden file input.
#[component]
fn UploadMenu(library_id: String, path: String) -> impl IntoView {
    let uploads = expect_context::<Uploads>();
    let menu = NodeRef::<leptos::html::Details>::new();
    let target = StoredValue::new((library_id, path));
    let picked = move |event: leptos::ev::Event| {
        let input = event_target::<leptos::web_sys::HtmlInputElement>(&event);
        let items = picked_items(&input);
        // Picking the same files again must fire `change` again.
        input.set_value("");
        if let Some(menu) = menu.get() {
            menu.set_open(false);
        }
        target.with_value(|(library, folder)| uploads.add(library, folder, items));
    };
    view! {
        <details class="upload-menu" node_ref=menu>
            <summary class="button">"Upload"</summary>
            <div class="menu" role="menu">
                <label class="menu-item" role="menuitem">
                    "Upload Files"
                    <input type="file" multiple hidden on:change=picked/>
                </label>
                <label class="menu-item" role="menuitem">
                    "Upload Folder"
                    <input type="file" prop:webkitdirectory=true hidden on:change=picked/>
                </label>
            </div>
        </details>
    }
}

/// Links for the library root and each folder on the way to `path`; the last
/// item is plain text.
fn breadcrumbs(library_id: &str, library_name: &str, path: &str) -> Vec<AnyView> {
    let names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
    let mut items = Vec::with_capacity(names.len() + 1);
    let root = if names.is_empty() {
        view! { <span class="crumb current">{library_name.to_owned()}</span> }.into_any()
    } else {
        view! { <a class="crumb" href=folder_href(library_id, "/")>{library_name.to_owned()}</a> }
            .into_any()
    };
    items.push(root);
    let mut walked = String::new();
    for (index, name) in names.iter().enumerate() {
        walked = join_path(&walked, name);
        items.push(view! { <span class="crumb-separator">"/"</span> }.into_any());
        let item = if index + 1 == names.len() {
            view! { <span class="crumb current">{(*name).to_owned()}</span> }.into_any()
        } else {
            view! { <a class="crumb" href=folder_href(library_id, &walked)>{(*name).to_owned()}</a> }.into_any()
        };
        items.push(item);
    }
    items
}
