//! A folder of a library: breadcrumbs, the folder's contents and what can be
//! done with them, one entry or a checked selection at a time. The folder
//! path is the `p` query parameter (D-016).

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_navigate;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::CreateDocument;
use crate::files_api::CreateFile;
use crate::files_api::CreateFolder;
use crate::files_api::DeleteEntries;
use crate::files_api::DeleteEntry;
use crate::files_api::EntryInfo;
use crate::files_api::LibraryInfo;
use crate::files_api::RenameEntry;
use crate::files_api::TransferEntries;
use crate::files_api::list_folder;
use crate::format::changes_href;
use crate::format::download_href;
use crate::format::file_href;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::history_href;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::thumbnail_href;
use crate::format::utc_date_time;
use crate::format::zip_href;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::link_dialog::LinkDialog;
use crate::modal::Modal;
use crate::share_dialog::ShareDialog;
use crate::uploads::UploadItem;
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
    NewFile,
    NewDocument,
    NewSpreadsheet,
    Rename(EntryInfo),
    /// Names of the folder's entries to move.
    Move(Vec<String>),
    Copy(Vec<String>),
    Delete(EntryInfo),
    DeleteMany(Vec<String>),
    /// The path of a folder to share (D-033).
    Share(String),
    /// The path and name of a file or folder to make links to, and
    /// whether it is a folder (D-035, D-037).
    Link(String, String, bool),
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
    let rename = ServerAction::<RenameEntry>::new();
    let transfer = ServerAction::<TransferEntries>::new();
    let delete_many = ServerAction::<DeleteEntries>::new();
    let create_file = ServerAction::<CreateFile>::new();
    let create_document = ServerAction::<CreateDocument>::new();
    let uploads = expect_context::<Uploads>();
    // The id of the library shown, once known to be encrypted: its view
    // follows the path itself, so this listing mustn't reload (and rebuild
    // that view, open dialogs and all) on every folder change (D-040).
    let encrypted_library = RwSignal::new(None::<String>);
    let listing = Resource::new(
        move || {
            let id = library_id();
            let encrypted = encrypted_library.get().as_ref() == Some(&id);
            let path = if encrypted { "/".to_owned() } else { path() };
            // The encrypted view refetches its own folder as uploads land.
            let landed = if encrypted { 0 } else { uploads.landed.get() };
            (
                id,
                path,
                [
                    create.version().get(),
                    delete.version().get(),
                    rename.version().get(),
                    transfer.version().get(),
                    delete_many.version().get(),
                    create_file.version().get(),
                    create_document.version().get(),
                ],
                landed,
            )
        },
        |(id, path, ..)| list_folder(id, path),
    );
    Effect::new(move |_| {
        listing.with(|result| {
            if let Some(Ok(folder)) = result
                && folder.library.encrypted
            {
                encrypted_library.set(Some(folder.library.id.clone()));
            }
        });
    });
    // Drags over the page that carry files; a counter because entering a child
    // element leaves its parent.
    let drag_depth = RwSignal::new(0_i32);
    let carries_files = |event: &leptos::ev::DragEvent| {
        event
            .data_transfer()
            .is_some_and(|transfer| transfer.types().includes(&"Files".into(), 0))
    };
    // Whether files may be dropped here: not into read-only libraries, nor
    // while the listing still shows the library opened before this one (a
    // resource keeps its last value while it loads the next).
    let writable = move || {
        listing.with_untracked(|result| {
            matches!(result, Some(Ok(folder))
                if folder.library.id == library_id() && folder.library.can_write())
        })
    };
    let dialog = RwSignal::new(None::<Dialog>);
    let selected = RwSignal::new(None::<String>);
    // Names of the checked entries, in the order they were checked.
    let checked = RwSignal::new(Vec::<String>::new());
    let sort = RwSignal::new((SortKey::Name, true));
    // The folder's name filter (D-058); cleared on going elsewhere.
    let filter = RwSignal::new(String::new());
    let grid = RwSignal::new(crate::view_mode::grid_chosen());

    Effect::new(move |_| {
        let succeeded = create.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))))
            || rename.value().with(|value| matches!(value, Some(Ok(()))))
            || transfer.value().with(|value| matches!(value, Some(Ok(_))))
            || delete_many
                .value()
                .with(|value| matches!(value, Some(Ok(()))))
            || create_file
                .value()
                .with(|value| matches!(value, Some(Ok(()))));
        if succeeded {
            dialog.set(None);
            checked.set(Vec::new());
        }
    });
    // A new document opens at once, for editing (D-079): if its dialog is
    // still open, so not after a cancel or on another page. The link names
    // the library the request went to.
    let navigate = use_navigate();
    Effect::new(move |_| {
        if let Some(Ok(document)) = create_document.value().get()
            && matches!(
                dialog.get_untracked(),
                Some(Dialog::NewDocument | Dialog::NewSpreadsheet)
            )
        {
            dialog.set(None);
            navigate(
                &file_href(&document.library_id, &document.path),
                Default::default(),
            );
        }
    });
    // A new folder or path starts without a selection.
    Effect::new(move |_| {
        path();
        selected.set(None);
        checked.set(Vec::new());
        filter.set(String::new());
    });
    let open = move |next: Dialog| {
        create.value().set(None);
        delete.value().set(None);
        rename.value().set(None);
        transfer.value().set(None);
        delete_many.value().set(None);
        create_file.value().set(None);
        create_document.value().set(None);
        dialog.set(Some(next));
    };

    view! {
        <div class="drop-zone" class:dragging=move || { drag_depth.get() > 0 }
            on:dragenter=move |event: leptos::ev::DragEvent| if writable() && carries_files(&event) {
                event.prevent_default();
                drag_depth.update(|depth| *depth += 1);
            }
            on:dragover=move |event: leptos::ev::DragEvent| if carries_files(&event) {
                // Always taken, so the browser never opens a dropped file
                // instead; a read-only library shows "not allowed".
                event.prevent_default();
                if !writable()
                    && let Some(transfer) = event.data_transfer()
                {
                    transfer.set_drop_effect("none");
                }
            }
            on:dragleave=move |_| drag_depth.update(|depth| *depth = (*depth - 1).max(0))
            on:drop=move |event: leptos::ev::DragEvent| {
                drag_depth.set(0);
                let Some(transfer) = event.data_transfer() else { return };
                event.prevent_default();
                if !writable() {
                    return;
                }
                let entries = dropped_entries(&transfer);
                let (library, folder) = (library_id(), path());
                // An encrypted library takes only sealed files, as from its
                // Upload menu: plain chunks must never reach the server. The
                // listing is this library's, as `writable` checked.
                let sealed = listing.with_untracked(
                    |result| matches!(result, Some(Ok(shown)) if shown.library.encrypted),
                );
                leptos::task::spawn_local(async move {
                    let items = dropped_items(entries).await;
                    queue_upload(uploads, &library, &folder, items, sealed).await;
                });
            }>
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {
                // Built again only for another folder or library: reloading
                // the same one (as uploads land) updates the view in place,
                // so typing in its filter keeps focus. The library's time of
                // change goes up with every upload, so it is left out (as 0):
                // neither view below may show it.
                let shown = Memo::new(move |_| {
                    listing.with(|result| {
                        result.as_ref().map(|result| {
                            result
                                .as_ref()
                                .map(|folder| {
                                    let library = LibraryInfo {
                                        updated_at: 0,
                                        ..folder.library.clone()
                                    };
                                    (library, folder.path.clone())
                                })
                                .map_err(Clone::clone)
                        })
                    })
                });
                let contents = Memo::new(move |_| {
                    listing.with(|result| match result {
                        Some(Ok(folder)) => FolderContents {
                            now: folder.now,
                            entries: folder.entries.clone(),
                        },
                        _ => FolderContents::default(),
                    })
                });
                move || shown.get().map(|result| match result {
                    Err(error) => view! {
                        <Title text="Larder"/>
                        <div class="pane-title"><h1>"Library"</h1></div>
                        <p class="form-error">{error_message(&error)}</p>
                    }
                    .into_any(),
                    Ok((library, _)) if library.encrypted => view! {
                        <crate::encrypted_library::EncryptedLibrary library/>
                    }
                    .into_any(),
                    Ok((library, path)) => view! {
                        <FolderView library path contents selected checked sort filter grid open/>
                    }
                    .into_any(),
                })
            }
        </Transition>
        <div class="drop-hint">"Drop files or folders to upload them here"</div>
        </div>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            let id = library_id();
            let library_name = listing.with_untracked(|result| {
                result.as_ref().and_then(|result| result.as_ref().ok()).map(|folder| folder.library.name.clone())
            });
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
                Dialog::NewDocument => view! {
                    <Modal title="New Document".to_owned() on_close=close>
                        <ActionForm action=create_document>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="parent" value=path()/>
                            <label class="field">
                                <span>"Name"</span>
                                <input type="text" name="name" placeholder="Untitled document" autofocus/>
                            </label>
                            <ActionError value=create_document.value()/>
                            <DialogButtons submit="Create" on_cancel=close pending=create_document.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::NewSpreadsheet => view! {
                    <Modal title="New Spreadsheet".to_owned() on_close=close>
                        <ActionForm action=create_document>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="parent" value=path()/>
                            <input type="hidden" name="kind" value="spreadsheet"/>
                            <label class="field">
                                <span>"Name"</span>
                                <input type="text" name="name" placeholder="Untitled spreadsheet" autofocus/>
                            </label>
                            <ActionError value=create_document.value()/>
                            <DialogButtons submit="Create" on_cancel=close pending=create_document.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::NewFile => view! {
                    <Modal title="New File".to_owned() on_close=close>
                        <ActionForm action=create_file>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="parent" value=path()/>
                            <label class="field">
                                <span>"Name"</span>
                                <input type="text" name="name" required autofocus/>
                            </label>
                            <ActionError value=create_file.value()/>
                            <DialogButtons submit="Create" on_cancel=close pending=create_file.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::Rename(entry) => view! {
                    <Modal title="Rename".to_owned() on_close=close>
                        <ActionForm action=rename>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="path" value=join_path(&path(), &entry.name)/>
                            <label class="field">
                                <span>"New name"</span>
                                <input type="text" name="name" required autofocus value=entry.name.clone()/>
                            </label>
                            <ActionError value=rename.value()/>
                            <DialogButtons submit="Rename" on_cancel=close pending=rename.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                Dialog::Move(names) => view! {
                    <TransferDialog verb="Move" action=transfer library_id=id folder=path() names root_name=library_name.unwrap_or_else(|| "Library root".to_owned()) on_close=close/>
                }
                .into_any(),
                Dialog::Copy(names) => view! {
                    <TransferDialog verb="Copy" action=transfer library_id=id folder=path() names root_name=library_name.unwrap_or_else(|| "Library root".to_owned()) on_close=close/>
                }
                .into_any(),
                Dialog::DeleteMany(names) => {
                    let count = names.len();
                    view! {
                        <Modal title="Delete".to_owned() on_close=close>
                            <ActionForm action=delete_many>
                                <input type="hidden" name="library_id" value=id/>
                                <input type="hidden" name="folder" value=path()/>
                                <input type="hidden" name="names" value=names.join("/")/>
                                <p>"Delete " <strong>{count} " items"</strong> " and everything in them?"</p>
                                <p class="muted">"They stay in the library's trash for 30 days."</p>
                                <ActionError value=delete_many.value()/>
                                <DialogButtons submit="Delete" danger=true on_cancel=close pending=delete_many.pending()/>
                            </ActionForm>
                        </Modal>
                    }
                    .into_any()
                }
                Dialog::Share(folder) => {
                    let library = listing
                        .get_untracked()
                        .and_then(Result::ok)
                        .map(|listing| listing.library);
                    library
                        .map(|library| view! { <ShareDialog library path=folder on_close=close/> })
                        .into_any()
                }
                Dialog::Link(target, name, is_folder) => view! {
                    <LinkDialog library_id=id path=target name is_folder on_close=close/>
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
                                <p class="muted">"It stays in the library's trash for 30 days."</p>
                                <ActionError value=delete.value()/>
                                <DialogButtons submit="Delete" danger=true on_cancel=close pending=delete.pending()/>
                            </ActionForm>
                        </Modal>
                    }
                    .into_any()
                }
            }
        })}
    }
}

/// What a reload of the same folder may change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FolderContents {
    /// The server's clock, for relative times.
    now: i64,
    entries: Vec<EntryInfo>,
}

/// Title bar with breadcrumbs, the table and the details panel of one folder.
#[component]
#[expect(clippy::too_many_arguments, reason = "a component's props")]
fn FolderView(
    library: LibraryInfo,
    path: String,
    contents: Memo<FolderContents>,
    selected: RwSignal<Option<String>>,
    checked: RwSignal<Vec<String>>,
    sort: RwSignal<(SortKey, bool)>,
    filter: RwSignal<String>,
    grid: RwSignal<bool>,
    open: impl Fn(Dialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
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
    // Read-only users see no actions that change the library (D-031).
    let can_write = library.can_write();
    // Folders are shared by the library's owner, from the library (D-033);
    // trash and history belong to the whole library.
    let can_share = library.is_owner() && !library.folder;
    let whole = !library.folder;
    let now = Signal::derive(move || contents.with(|contents| contents.now));
    // The details panel is built again only when its entry changes, not on
    // every reload.
    let selected_entry = Memo::new(move |_| {
        let name = selected.get()?;
        contents.with(|contents| {
            contents
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .cloned()
        })
    });
    // A memo, so the views that depend on it are built again only when the
    // folder becomes empty or stops being so.
    let is_empty = Memo::new(move |_| contents.with(|contents| contents.entries.is_empty()));
    let sorted = Memo::new(move |_| {
        let (key, ascending) = sort.get();
        let wanted = filter.with(|text| text.trim().to_lowercase());
        let mut list = contents.with(|contents| contents.entries.clone());
        if !wanted.is_empty() {
            list.retain(|entry| entry.name.to_lowercase().contains(&wanted));
        }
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
    });
    let place = StoredValue::new((library.id, path));
    // "Select all" takes what the filter shows.
    let all_names = move || {
        sorted.with(|list| {
            list.iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>()
        })
    };
    let all_checked = move || {
        let count = sorted.with(Vec::len);
        count > 0 && checked.with(Vec::len) == count
    };
    let checked_size = move || {
        checked.with(|names| {
            contents.with(|contents| {
                contents
                    .entries
                    .iter()
                    .filter(|entry| names.contains(&entry.name))
                    .filter_map(|entry| entry.size)
                    .sum::<i64>()
            })
        })
    };

    view! {
        <Title text=title/>
        <div class="pane-title">
            <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
            {move || {
                let (library_id, folder) = place.get_value();
                let names = checked.get();
                if names.is_empty() {
                    let trash = format!("/library/{library_id}/trash");
                    let changes = changes_href(&library_id, None);
                    view! {
                        <div class="toolbar">
                            {can_write.then(|| view! {
                                <UploadMenu library_id path=folder/>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::NewFolder)>"+ New Folder"</button>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::NewFile)>"+ New File"</button>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::NewDocument)>"+ New Document"</button>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::NewSpreadsheet)>"+ New Spreadsheet"</button>
                            })}
                            {whole.then(|| view! {
                                <a class="button subtle" href=changes title="The library's changes and snapshots">"History"</a>
                                <a class="button subtle" href=trash title="Deleted files and folders">"Trash"</a>
                            })}
                            {(!is_empty.get()).then(|| view! {
                                <input type="search" class="filter-input" placeholder="Filter"
                                    aria-label="Filter this folder by name"
                                    prop:value=move || filter.get()
                                    on:input=move |event| filter.set(event_target_value(&event))/>
                            })}
                            <ViewToggle grid/>
                        </div>
                    }
                    .into_any()
                } else {
                    let zip = zip_href(&library_id, &folder, &names.join("/"));
                    let (for_move, for_copy, for_delete) = (names.clone(), names.clone(), names.clone());
                    view! {
                        <div class="toolbar selection-toolbar">
                            <span class="selection-count">
                                {names.len()} " selected"
                                {move || match checked_size() { 0 => String::new(), size => format!(" · {}", format_size(size)) }}
                            </span>
                            <a class="button subtle" href=zip download rel="external">"Download"</a>
                            {can_write.then(|| view! {
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::Move(for_move.clone()))>"Move"</button>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::Copy(for_copy.clone()))>"Copy"</button>
                                <button type="button" class="button subtle" on:click=move |_| open(Dialog::DeleteMany(for_delete.clone()))>"Delete"</button>
                            })}
                            <button type="button" class="upload-header-button" aria-label="Clear the selection"
                                on:click=move |_| checked.set(Vec::new())>"×"</button>
                        </div>
                    }
                    .into_any()
                }
            }}
        </div>
        {move || if is_empty.get() {
            view! {
                <div class="empty-state">
                    <FolderIcon/>
                    <p>"This folder is empty."</p>
                    {can_write.then(|| view! {
                        <p class="muted drop-hint">"Drop files or folders here, or use Upload."</p>
                    })}
                </div>
            }
            .into_any()
        } else {
            view! {
                {move || sorted.with(Vec::is_empty).then(|| view! {
                    <p class="empty filter-empty">"No names in this folder contain “" {filter.get().trim().to_owned()} "”."</p>
                })}
                <div class="with-details">
                    {move || {
                        let (library_id, row_path) = place.get_value();
                        if grid.get() {
                            view! { <ItemGrid entries=sorted library_id row_path selected checked/> }.into_any()
                        } else {
                            view! { <ItemTable entries=sorted library_id row_path now selected checked sort all_checked all_names can_write can_share open/> }.into_any()
                        }
                    }}
                    {move || {
                        let entry = selected_entry.get()?;
                        let (panel_library, panel_path) = place.get_value();
                        let download = download_link(&panel_library, &panel_path, &entry);
                        Some(view! {
                            <aside class="details-panel" aria-label="Details">
                                <div class="details-header">
                                    {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon name=entry.name.clone()/> }.into_any() }}
                                    <h2>{entry.name.clone()}</h2>
                                    <button type="button" class="modal-close" aria-label="Close details"
                                        on:click=move |_| selected.set(None)>"×"</button>
                                </div>
                                {entry.thumbnail.then(|| view! {
                                    <img class="details-thumb" alt=""
                                        src=thumbnail_href(&panel_library, &join_path(&panel_path, &entry.name), 256, entry.changed_at)/>
                                })}
                                <dl>
                                    <dt>"Type"</dt>
                                    <dd>{if entry.is_folder { "Folder" } else { "File" }}</dd>
                                    {entry.size.map(|size| view! {
                                        <dt>"Size"</dt>
                                        <dd title=format!("{size} bytes")>{format_size(size)}</dd>
                                    })}
                                    {entry.is_folder.then(|| view! {
                                        <FolderContentsRows library_id=panel_library.clone() path=join_path(&panel_path, &entry.name)/>
                                    })}
                                    <dt>"Modified"</dt>
                                    <dd>{utc_date_time(entry.changed_at)}</dd>
                                </dl>
                                <div class="details-actions">
                                    <a class="button subtle" href=download download rel="external">"Download"</a>
                                    {(!entry.is_folder).then(|| view! {
                                        <a class="button subtle" href=history_href(&panel_library, &join_path(&panel_path, &entry.name))>"History"</a>
                                    })}
                                    {can_write
                                        .then(|| [
                                            ("Rename", Dialog::Rename(entry.clone())),
                                            ("Move", Dialog::Move(vec![entry.name.clone()])),
                                            ("Copy", Dialog::Copy(vec![entry.name.clone()])),
                                            ("Delete", Dialog::Delete(entry)),
                                        ])
                                    .into_iter()
                                    .flatten()
                                    .map(|(label, next)| view! {
                                        <button type="button" class="button subtle"
                                            on:click=move |_| open(next.clone())>
                                            {label}
                                        </button>
                                    })
                                    .collect_view()}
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

/// The folder's entries as a table, sortable by its column headers.
#[component]
#[allow(clippy::too_many_arguments)]
fn ItemTable(
    entries: Memo<Vec<EntryInfo>>,
    library_id: String,
    row_path: String,
    now: Signal<i64>,
    selected: RwSignal<Option<String>>,
    checked: RwSignal<Vec<String>>,
    sort: RwSignal<(SortKey, bool)>,
    all_checked: impl Fn() -> bool + Copy + Send + Sync + 'static,
    all_names: impl Fn() -> Vec<String> + Copy + Send + Sync + 'static,
    can_write: bool,
    can_share: bool,
    open: impl Fn(Dialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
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
    view! {
        <table class="item-table">
            <thead>
                <tr>
                    <th class="check-cell">
                        <input type="checkbox" aria-label="Select all"
                            prop:checked=all_checked
                            on:change=move |_| {
                                if all_checked() {
                                    checked.set(Vec::new());
                                } else {
                                    checked.set(all_names());
                                }
                            }/>
                    </th>
                    <th class="icon-cell"></th>
                    <th>{header(SortKey::Name, "Name")}</th>
                    <th class="actions-cell"></th>
                    <th class="size-cell">{header(SortKey::Size, "Size")}</th>
                    <th class="time-cell">{header(SortKey::Modified, "Modified")}</th>
                </tr>
            </thead>
            <tbody>
                <For
                    each=move || entries.get()
                    key=|entry| entry.clone()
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
                        let file_link = (!entry.is_folder).then(|| file_href(&library_id, &entry_path));
                        view! {
                            <tr class:selected=is_selected class:checked={
                                    let name = entry.name;
                                    move || checked.with(|names| names.contains(&name))
                                }
                                on:click=move |_| selected.set(Some(name.clone()))>
                                <td class="check-cell" on:click=|event| event.stop_propagation()>
                                    <input type="checkbox" aria-label=format!("Select {}", entry.name)
                                        prop:checked={
                                            let name = entry.name.clone();
                                            move || checked.with(|names| names.contains(&name))
                                        }
                                        on:change={
                                            let name = entry.name.clone();
                                            move |_| checked.update(|names| {
                                                if let Some(index) = names.iter().position(|checked| *checked == name) {
                                                    names.remove(index);
                                                } else {
                                                    names.push(name.clone());
                                                }
                                            })
                                        }/>
                                </td>
                                <td class="icon-cell">
                                    {if entry.is_folder {
                                        view! { <FolderIcon/> }.into_any()
                                    } else if entry.thumbnail {
                                        view! {
                                            <img class="thumb" alt="" loading="lazy" decoding="async"
                                                src=thumbnail_href(&library_id, &entry_path, 64, entry.changed_at)/>
                                        }
                                        .into_any()
                                    } else {
                                        view! { <FileIcon name=entry.name.clone()/> }.into_any()
                                    }}
                                </td>
                                <td>
                                    {match (href, file_link) {
                                        (Some(href), _) => view! { <a class="item-name" href=href>{entry.name.clone()}</a> }.into_any(),
                                        (None, Some(link)) => view! {
                                            <a class="item-name" href=link>
                                                {entry.name.clone()}
                                            </a>
                                        }.into_any(),
                                        (None, None) => view! { <span class="item-name">{entry.name.clone()}</span> }.into_any(),
                                    }}
                                    <crate::favorites::Star library_id=library_id.clone() path=entry_path.clone() starred=entry.starred/>
                                </td>
                                <td class="actions-cell">
                                    <a class="row-action" href=download download rel="external"
                                        title=if entry.is_folder { "Download as zip" } else { "Download" }
                                        on:click=|event| event.stop_propagation()>
                                        "Download"
                                    </a>
                                    {can_write.then(|| view! {
                                        <button type="button" class="row-action" title="Delete"
                                            on:click={
                                                let target = target.clone();
                                                move |event| {
                                                    event.stop_propagation();
                                                    open(Dialog::Delete(target.clone()));
                                                }
                                            }>
                                            "Delete"
                                        </button>
                                    })}
                                    <RowMenu entry=target
                                        history=(!entry.is_folder).then(|| history_href(&library_id, &entry_path))
                                        share=(entry.is_folder && can_share).then(|| entry_path.clone())
                                        link=can_write.then(|| entry_path.clone())
                                        can_write open/>
                                </td>
                                <td class="size-cell">{entry.size.map(format_size)}</td>
                                <td class="time-cell" title=utc_date_time(entry.changed_at)>
                                    {move || relative_time(now.get(), entry.changed_at)}
                                </td>
                            </tr>
                        }
                        .into_any()
                    }
                />
            </tbody>
        </table>
    }
}

/// The folder's entries as a grid of thumbnails and icons (D-030). A tile's
/// picture and name open it; its checkbox checks it; elsewhere on the tile
/// selects it for the details panel.
#[component]
fn ItemGrid(
    entries: Memo<Vec<EntryInfo>>,
    library_id: String,
    row_path: String,
    selected: RwSignal<Option<String>>,
    checked: RwSignal<Vec<String>>,
) -> impl IntoView {
    view! {
        <ul class="item-grid">
            <For
                each=move || entries.get()
                key=|entry| entry.clone()
                children=move |entry| {
                    let name = entry.name.clone();
                    let entry_path = join_path(&row_path, &entry.name);
                    let href = if entry.is_folder {
                        folder_href(&library_id, &entry_path)
                    } else {
                        file_href(&library_id, &entry_path)
                    };
                    let picture = if entry.is_folder {
                        view! { <FolderIcon/> }.into_any()
                    } else if entry.thumbnail {
                        view! {
                            <img class="tile-thumb" alt="" loading="lazy" decoding="async"
                                src=thumbnail_href(&library_id, &entry_path, 256, entry.changed_at)/>
                        }
                        .into_any()
                    } else {
                        view! { <FileIcon name=entry.name.clone()/> }.into_any()
                    };
                    let is_checked = {
                        let name = name.clone();
                        move || checked.with(|names| names.contains(&name))
                    };
                    let tile_checked = is_checked.clone();
                    let is_selected = {
                        let name = name.clone();
                        move || selected.get().as_deref() == Some(name.as_str())
                    };
                    view! {
                        <li class="tile" class:selected=is_selected class:checked=tile_checked
                            title=entry.name
                            on:click=move |_| selected.set(Some(name.clone()))>
                            <input type="checkbox" class="tile-check" aria-label=format!("Select {}", entry.name)
                                prop:checked=is_checked
                                on:click=|event| event.stop_propagation()
                                on:change={
                                    let name = name.clone();
                                    move |_| checked.update(|names| {
                                        if let Some(index) = names.iter().position(|checked| *checked == name) {
                                            names.remove(index);
                                        } else {
                                            names.push(name.clone());
                                        }
                                    })
                                }/>
                            <a class="tile-picture" href=href.clone() tabindex="-1" aria-hidden="true">{picture}</a>
                            <a class="item-name tile-name" href=href>{entry.name.clone()}</a>
                        </li>
                    }
                }
            />
        </ul>
    }
}

/// Buttons that switch between the table and the grid.
#[component]
fn ViewToggle(grid: RwSignal<bool>) -> impl IntoView {
    let choose = move |chosen: bool| {
        grid.set(chosen);
        crate::view_mode::remember(chosen);
    };
    view! {
        <div class="view-toggle" role="group" aria-label="View">
            <button type="button" class="button subtle" title="List view" aria-label="List view"
                aria-pressed=move || (!grid.get()).to_string()
                on:click=move |_| choose(false)>
                <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
                    <path d="M4 6h16M4 12h16M4 18h16" stroke="currentColor" stroke-width="2" fill="none"/>
                </svg>
            </button>
            <button type="button" class="button subtle" title="Grid view" aria-label="Grid view"
                aria-pressed=move || grid.get().to_string()
                on:click=move |_| choose(true)>
                <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
                    <path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z" fill="currentColor"/>
                </svg>
            </button>
        </div>
    }
}

/// The "More" menu of a row: Rename, Move and Copy.
#[component]
fn RowMenu(
    entry: EntryInfo,
    /// Files only: the link to the file's history.
    history: Option<String>,
    /// Folders the user may share: the folder's path (D-033).
    share: Option<String>,
    /// What the user may make a link to: the item's path (D-035).
    link: Option<String>,
    /// Without it, only History is offered (D-031).
    can_write: bool,
    open: impl Fn(Dialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let menu = NodeRef::<leptos::html::Details>::new();
    let items = share
        .map(|path| ("Share", Dialog::Share(path)))
        .into_iter()
        .chain(link.map(|path| {
            (
                "Share link",
                Dialog::Link(path, entry.name.clone(), entry.is_folder),
            )
        }))
        .chain(
            can_write
                .then(|| {
                    [
                        ("Rename", Dialog::Rename(entry.clone())),
                        ("Move", Dialog::Move(vec![entry.name.clone()])),
                        ("Copy", Dialog::Copy(vec![entry.name])),
                    ]
                })
                .into_iter()
                .flatten(),
        );
    view! {
        <details class="row-menu" node_ref=menu on:click=|event| event.stop_propagation()>
            <summary class="row-action" title="More">"More"</summary>
            <div class="menu" role="menu">
                {items
                    .map(|(label, next)| view! {
                        <button type="button" class="menu-item" role="menuitem"
                            on:click=move |_| {
                                if let Some(menu) = menu.get() {
                                    menu.set_open(false);
                                }
                                open(next.clone());
                            }>
                            {label}
                        </button>
                    })
                    .collect_view()}
                {history.map(|href| view! {
                    <a class="menu-item" role="menuitem" href=href>"History"</a>
                })}
            </div>
        </details>
    }
}

/// The Move and Copy dialog: pick a folder of the library. In encrypted
/// libraries (`sealed`) `names` are name hashes and `shown` their names.
#[component]
pub(crate) fn TransferDialog(
    verb: &'static str,
    action: ServerAction<TransferEntries>,
    library_id: String,
    folder: String,
    names: Vec<String>,
    #[prop(optional)] shown: Option<Vec<String>>,
    #[prop(optional)] sealed: bool,
    /// What the tree's top shows: the library's name (D-057).
    #[prop(optional)]
    root_name: Option<String>,
    on_close: Callback<()>,
) -> impl IntoView {
    let target = RwSignal::new(folder.clone());
    let title = match shown.as_deref().unwrap_or(&names) {
        [one] => format!("{verb} \"{one}\""),
        many => format!("{verb} {} items", many.len()),
    };
    view! {
        <Modal title on_close>
            <ActionForm action>
                <input type="hidden" name="library_id" value=library_id.clone()/>
                <input type="hidden" name="folder" value=folder/>
                <input type="hidden" name="names" value=names.join("/")/>
                <input type="hidden" name="target" prop:value=move || target.get()/>
                <input type="hidden" name="mode" value=verb.to_lowercase()/>
                <p class="muted">"Choose the folder to " {verb.to_lowercase()} " to:"</p>
                <FolderPicker library_id selected=target sealed root_name=root_name.unwrap_or_else(|| "Library root".to_owned())/>
                <ActionError value=action.value()/>
                <DialogButtons submit=verb on_cancel=on_close pending=action.pending()/>
            </ActionForm>
        </Modal>
    }
}

/// A library's folders as a tree that loads each level when it is opened;
/// clicking a folder selects it. `sealed`: an encrypted library, whose
/// names are opened here (D-045).
#[component]
fn FolderPicker(
    library_id: String,
    selected: RwSignal<String>,
    sealed: bool,
    root_name: String,
) -> impl IntoView {
    view! {
        <ul class="folder-tree" role="tree">
            <FolderNode library_id name=root_name path="/".to_owned() selected sealed open=true/>
        </ul>
    }
}

/// The folders in `path`: each one's shown name and its name in the path.
async fn child_folders(
    library_id: String,
    path: String,
    sealed: bool,
) -> Option<Vec<(String, String)>> {
    if !sealed {
        return list_folder(library_id, path).await.ok().map(|listing| {
            listing
                .entries
                .into_iter()
                .filter(|entry| entry.is_folder)
                .map(|entry| (entry.name.clone(), entry.name))
                .collect()
        });
    }
    let keys = crate::encryption::library_keys(&library_id)?;
    let listing = crate::encryption::sealed_folder(library_id, path)
        .await
        .ok()?;
    let names = crate::encryption::open_names(&keys, &listing.names);
    let mut folders: Vec<(String, String)> = listing
        .entries
        .into_iter()
        .filter(|entry| entry.is_folder)
        .map(|entry| {
            let shown = names
                .get(&entry.hash)
                .cloned()
                .unwrap_or_else(|| "(unreadable name)".to_owned());
            (shown, entry.hash)
        })
        .collect();
    folders.sort_by_key(|(shown, _)| shown.to_lowercase());
    Some(folders)
}

#[component]
fn FolderNode(
    library_id: String,
    name: String,
    path: String,
    selected: RwSignal<String>,
    sealed: bool,
    #[prop(default = false)] open: bool,
) -> AnyView {
    let expanded = RwSignal::new(open);
    let place = StoredValue::new((library_id.clone(), path.clone()));
    let children = {
        let (library_id, path) = (library_id, path.clone());
        Resource::new(
            move || expanded.get(),
            move |expanded| {
                let (library_id, path) = (library_id.clone(), path.clone());
                async move {
                    if !expanded {
                        return None;
                    }
                    child_folders(library_id, path, sealed).await
                }
            },
        )
    };
    let is_selected = {
        let path = path.clone();
        move || selected.get() == path
    };
    let choose = { move |_| selected.set(path.clone()) };
    view! {
        <li role="treeitem" aria-expanded=move || expanded.get().to_string()>
            <div class="tree-row" class:selected=is_selected>
                <button type="button" class="tree-toggle" aria-label="Open or close"
                    on:click=move |_| expanded.update(|value| *value = !*value)>
                    {move || if expanded.get() { "▾" } else { "▸" }}
                </button>
                <button type="button" class="tree-name" on:click=choose>
                    <FolderIcon/>
                    {name}
                </button>
            </div>
            <Show when=move || expanded.get()>
                <Transition fallback=|| ()>
                    {move || {
                        let (library_id, path) = place.get_value();
                        children.get().flatten().map(move |names| view! {
                            <ul role="group">
                                {names
                                    .into_iter()
                                    .map(|(child, in_path)| {
                                        let child_path = join_path(&path, &in_path);
                                        view! {
                                            <FolderNode library_id=library_id.clone() name=child
                                                path=child_path selected sealed/>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        })
                    }}
                </Transition>
            </Show>
        </li>
    }
    .into_any()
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
/// label around a hidden file input. `sealed`: an encrypted library, whose
/// files are sealed in the browser with its unlocked key (D-041).
#[component]
pub(crate) fn UploadMenu(
    library_id: String,
    path: String,
    #[prop(optional)] sealed: bool,
) -> impl IntoView {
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
        let (library, folder) = target.get_value();
        if !sealed {
            uploads.add(&library, &folder, items);
            return;
        }
        leptos::task::spawn_local(async move {
            queue_upload(uploads, &library, &folder, items, sealed).await;
        });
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

/// Queues `items` for the folder `folder` of `library`; `sealed`: an
/// encrypted library, whose files are sealed with its unlocked key, or all
/// fail, unsent, while it is locked here (D-041).
async fn queue_upload(
    uploads: Uploads,
    library: &str,
    folder: &str,
    items: Vec<UploadItem>,
    sealed: bool,
) {
    if !sealed {
        uploads.add(library, folder, items);
        return;
    }
    match crate::encryption::stored_key(library) {
        Some(key) => uploads.add_sealed(library, folder, items, &key).await,
        None => uploads.add_sealed_failed(library, folder, items, "The library is locked."),
    }
}

/// Links for the library root and each folder on the way to `path`; the last
/// item is plain text.
pub(crate) fn breadcrumbs(library_id: &str, library_name: &str, path: &str) -> Vec<AnyView> {
    crumbs(library_name, path, |folder| folder_href(library_id, folder))
}

/// Breadcrumbs from `root_name` down to `path`; `href` links a folder path.
pub(crate) fn crumbs(root_name: &str, path: &str, href: impl Fn(&str) -> String) -> Vec<AnyView> {
    crumbs_shown(root_name, path, href, |name| name.into_any())
}

/// Breadcrumbs for `library`, whose names are opened if it is encrypted.
pub(crate) fn library_crumbs(library: &crate::files_api::LibraryInfo, path: &str) -> Vec<AnyView> {
    let id = library.id.clone();
    crumbs_shown(
        &library.name,
        path,
        move |folder| folder_href(&id, folder),
        |name| crate::encrypted_library::shown_text(&library.id, library.encrypted, name),
    )
}

/// `crumbs`, each name shown by `show`.
pub(crate) fn crumbs_shown(
    root_name: &str,
    path: &str,
    href: impl Fn(&str) -> String,
    show: impl Fn(String) -> AnyView,
) -> Vec<AnyView> {
    let names: Vec<&str> = path.split('/').filter(|name| !name.is_empty()).collect();
    let mut items = Vec::with_capacity(names.len() + 1);
    let root = if names.is_empty() {
        view! { <span class="crumb current">{show(root_name.to_owned())}</span> }.into_any()
    } else {
        view! { <a class="crumb" href=href("/")>{show(root_name.to_owned())}</a> }.into_any()
    };
    items.push(root);
    let mut walked = String::new();
    for (index, name) in names.iter().enumerate() {
        walked = join_path(&walked, name);
        items.push(view! { <span class="crumb-separator">"/"</span> }.into_any());
        let item = if index + 1 == names.len() {
            view! { <span class="crumb current">{show((*name).to_owned())}</span> }.into_any()
        } else {
            view! { <a class="crumb" href=href(&walked)>{show((*name).to_owned())}</a> }.into_any()
        };
        items.push(item);
    }
    items
}

/// A folder's size and what it holds, in the details panel (D-059):
/// counted when the folder is selected.
#[component]
fn FolderContentsRows(library_id: String, path: String) -> impl IntoView {
    let contents = Resource::new(
        move || (library_id.clone(), path.clone()),
        |(library_id, path)| crate::files_api::folder_contents(library_id, path),
    );
    view! {
        <Suspense fallback=|| view! { <dt>"Size"</dt><dd class="muted">"Counting…"</dd> }>
            {move || contents.get().map(|result| match result {
                Ok(contents) => view! {
                    <dt>"Size"</dt>
                    <dd class="folder-size" title=format!("{} bytes", contents.size)>{format_size(contents.size)}</dd>
                    <dt>"Contents"</dt>
                    <dd class="folder-contents">{contents_text(contents.files, contents.folders)}</dd>
                }.into_any(),
                Err(_) => ().into_any(),
            })}
        </Suspense>
    }
}

/// "3 files, 1 folder", or "Empty".
fn contents_text(files: i64, folders: i64) -> String {
    let count = |number: i64, one: &str, many: &str| {
        format!("{number} {}", if number == 1 { one } else { many })
    };
    match (files, folders) {
        (0, 0) => "Empty".to_owned(),
        (files, 0) => count(files, "file", "files"),
        (0, folders) => count(folders, "folder", "folders"),
        (files, folders) => format!(
            "{}, {}",
            count(files, "file", "files"),
            count(folders, "folder", "folders")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::contents_text;

    #[test]
    fn contents_are_counted_in_words() {
        assert_eq!(contents_text(0, 0), "Empty");
        assert_eq!(contents_text(1, 0), "1 file");
        assert_eq!(contents_text(0, 2), "2 folders");
        assert_eq!(contents_text(3, 1), "3 files, 1 folder");
    }
}
