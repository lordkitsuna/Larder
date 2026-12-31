//! The views of encrypted libraries (D-039): unlocking one, making one, and
//! changing its password. All the cryptography runs in the browser.

use leptos::html::Input;
use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::encryption::ChangeLibraryPassword;
use crate::encryption::CreateEncryptedLibrary;
use crate::encryption::CreateSealedFolder;
use crate::encryption::RenameSealed;
use crate::encryption::SealedEntry;
use crate::encryption::forget_key;
use crate::encryption::library_key;
use crate::encryption::library_keys;
use crate::encryption::new_library_key;
use crate::encryption::open_library_key;
use crate::encryption::open_names;
use crate::encryption::rewrap_library_key;
use crate::encryption::seal_new_name;
use crate::encryption::sealed_folder;
use crate::encryption::store_key;
use crate::encryption::stored_key;
use crate::encryption::yield_to_browser;
use crate::files_api::CreateLibrary;
use crate::files_api::DeleteEntry;
use crate::files_api::LibraryInfo;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::icons::FileIcon;
use crate::icons::FolderIcon;
use crate::icons::LockIcon;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::modal::Modal;
use crate::sealed_files::Revision;

/// Shortest library password accepted.
const MIN_PASSWORD: usize = 8;

/// An encrypted library's page: a form to unlock it, or (once unlocked) its
/// contents.
#[component]
pub fn EncryptedLibrary(library: LibraryInfo) -> impl IntoView {
    let id = StoredValue::new(library.id.clone());
    // Known only in the browser: `None` until checked there.
    let unlocked = RwSignal::new(None::<bool>);
    Effect::new(move |_| unlocked.set(Some(stored_key(&id.get_value()).is_some())));
    let name = library.name;
    let title = if crate::encryption::is_name_hash(&name) {
        LOCKED_NAME.to_owned()
    } else {
        name.clone()
    };
    view! {
        <Title text=format!("{title} · Larder")/>
        // Locked, the library's name heads the page; unlocked, the folder's
        // breadcrumbs do (D-057).
        {move || (unlocked.get() != Some(true)).then(|| view! {
            <div class="pane-title">
                <h1 class="encrypted-title">
                    <LockIcon/>
                    <SealedText library_id=id.get_value() text=name.clone() locked=LOCKED_NAME/>
                </h1>
            </div>
        })}
        {move || match unlocked.get() {
            None => view! { <p class="empty">"Loading…"</p> }.into_any(),
            Some(false) => view! { <UnlockForm id=id.get_value() name=title.clone() unlocked/> }.into_any(),
            Some(true) => view! { <EncryptedFolder id=id.get_value() unlocked/> }.into_any(),
        }}
    }
}

/// What a name hash shows as when its sealed name is missing or damaged.
const UNREADABLE: &str = "(unreadable name)";
/// What a name hash shows as while the library is locked here.
pub const LOCKED_NAME: &str = "Encrypted folder";

/// `text` with each name hash in it (a path, a change's description)
/// replaced by its name, opened here if this browser has the library's key,
/// else `locked` ("(encrypted name)" by default) (D-044, D-046). Other text
/// shows as it is. Every `SealedText` of a library shares one name cache,
/// filled with one request for the names a page shows.
#[component]
pub fn SealedText(
    library_id: String,
    text: String,
    #[prop(optional)] locked: Option<&'static str>,
) -> impl IntoView {
    use crate::encryption::NameBook;
    let locked = locked.unwrap_or("(encrypted name)");
    let version = NameBook::version(&library_id);
    let hashes = crate::encryption::name_hashes_in(&text);
    if !hashes.is_empty() {
        let library_id = library_id.clone();
        Effect::new(move |_| NameBook::ask(&library_id, &hashes));
    }
    move || {
        version.track();
        NameBook::shown(&library_id, &text, locked)
    }
}

/// `text` as shown for library `library_id`: names in it opened if the
/// library is `encrypted`.
pub fn shown_text(library_id: &str, encrypted: bool, text: String) -> AnyView {
    if encrypted {
        view! { <SealedText library_id=library_id.to_owned() text/> }.into_any()
    } else {
        text.into_any()
    }
}

/// A library's name in a list of libraries. A shared folder of an
/// encrypted library is named by its name hash, opened here if this browser
/// has the key, else shown as [`LOCKED_NAME`].
pub fn library_name(library_id: &str, encrypted: bool, name: String) -> AnyView {
    if encrypted {
        view! { <SealedText library_id=library_id.to_owned() text=name locked=LOCKED_NAME/> }
            .into_any()
    } else {
        name.into_any()
    }
}

/// An open dialog of the encrypted folder view.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FolderDialog {
    NewFolder,
    /// The entry's path and shown name.
    Rename(String, String),
    Delete(String, String),
    /// A file's path, shown name and plaintext size.
    Preview(String, String, i64),
    /// A text document (D-086): its path, shown name, plaintext size and
    /// whether it may be changed.
    Document(String, String, i64, bool),
    /// Sharing a folder: the library, the folder's path and shown name.
    Share(LibraryInfo, String, String),
    /// Moving or copying an entry: its path and shown name.
    Move(String, String),
    Copy(String, String),
}

/// An unlocked encrypted library's folder: names decrypted and checked
/// here, sorted folders first (D-040).
#[component]
fn EncryptedFolder(
    id: String,
    /// Set to `false` when the Lock button forgets the key.
    unlocked: RwSignal<Option<bool>>,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let query = use_query_map();
    let path = move || query.read().get("p").unwrap_or_else(|| "/".to_owned());
    let create = ServerAction::<CreateSealedFolder>::new();
    let rename = ServerAction::<RenameSealed>::new();
    let delete = ServerAction::<DeleteEntry>::new();
    let transfer = ServerAction::<crate::files_api::TransferEntries>::new();
    let uploads = expect_context::<crate::uploads::Uploads>();
    // Bumped when a document closes: its row's size and time may change.
    let documents_closed = RwSignal::new(0_u32);
    let folder = Resource::new(
        move || {
            (
                path(),
                create.version().get(),
                rename.version().get(),
                delete.version().get(),
                transfer.version().get(),
                uploads.landed.get(),
                documents_closed.get(),
            )
        },
        move |(path, ..)| sealed_folder(id.get_value(), path),
    );
    let dialog = RwSignal::new(None::<FolderDialog>);
    // A download that failed, shown above the listing.
    let problem = RwSignal::new(None::<String>);
    // `size`: a file's; `None` for a folder, which comes as a zip.
    let download = move |path: String, name: String, size: Option<i64>| {
        problem.set(None);
        leptos::task::spawn_local(async move {
            let Some(keys) = library_keys(&id.get_value()) else {
                problem.set(Some("The library is locked.".to_owned()));
                return;
            };
            let library = id.get_value();
            let result = match size {
                Some(size) => {
                    crate::sealed_files::save(
                        &library,
                        &path,
                        Revision::Current,
                        &name,
                        size,
                        &keys,
                    )
                    .await
                }
                None => crate::sealed_files::save_zip(&library, &path, None, &name, &keys).await,
            };
            if let Err(message) = result
                && !message.is_empty()
            {
                problem.set(Some(message));
            }
        });
    };
    Effect::new(move |_| {
        let done = create.value().with(|value| matches!(value, Some(Ok(()))))
            || rename.value().with(|value| matches!(value, Some(Ok(()))))
            || delete.value().with(|value| matches!(value, Some(Ok(()))))
            || transfer.value().with(|value| matches!(value, Some(Ok(_))));
        if done {
            dialog.set(None);
        }
    });
    let open = move |next: FolderDialog| {
        create.value().set(None);
        rename.value().set(None);
        delete.value().set(None);
        transfer.value().set(None);
        dialog.set(Some(next));
    };
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || folder.get().map(|result| match result {
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
                Ok(listing) => {
                    let Some(keys) = library_keys(&id.get_value()) else {
                        return view! { <p class="form-error">"The library is locked."</p> }.into_any();
                    };
                    let names = open_names(&keys, &listing.names);
                    let shown = move |hash: &str| names.get(hash).cloned().unwrap_or_else(|| UNREADABLE.to_owned());
                    let root = if crate::encryption::is_name_hash(&listing.library.name) {
                        shown(&listing.library.name)
                    } else {
                        listing.library.name.clone()
                    };
                    let crumbs = sealed_crumbs(&id.get_value(), &root, &listing.path, &shown);
                    let mut entries: Vec<(String, SealedEntry)> = listing
                        .entries
                        .into_iter()
                        .map(|entry| (shown(&entry.hash), entry))
                        .collect();
                    entries.sort_by(|(a_name, a), (b_name, b)| {
                        b.is_folder.cmp(&a.is_folder).then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase()))
                    });
                    let (now, here, writable) = (listing.now, listing.path.clone(), listing.library.can_write());
                    let whole = !listing.library.folder;
                    // Owners share folders, as in plain libraries.
                    let sharing = (listing.library.is_owner() && !listing.library.folder).then(|| listing.library.clone());
                    let rows = entries
                        .into_iter()
                        .map(|(name, entry)| {
                            let entry_path = join_path(&here, &entry.hash);
                            let sharing = sharing.clone().filter(|_| entry.is_folder);
                            view! { <SealedRow name entry entry_path now id=id.get_value() writable sharing open download/> }
                        })
                        .collect_view();
                    let empty = rows.is_empty();
                    view! {
                        <div class="encrypted-bar">
                            <nav class="breadcrumbs" aria-label="Path">
                                <span class="crumb-icon" title="Encrypted"><LockIcon/></span>
                                {crumbs}
                            </nav>
                            <div class="toolbar">
                                {writable.then(|| view! {
                                    <crate::library_page::UploadMenu library_id=id.get_value() path=here.clone() sealed=true/>
                                    <button type="button" class="button subtle" on:click=move |_| open(FolderDialog::NewFolder)>
                                        "+ New Folder"
                                    </button>
                                })}
                                // The library's own, not a shared folder's (D-033).
                                {whole.then(|| view! {
                                    <a class="button subtle" href=crate::format::changes_href(&id.get_value(), None)
                                        title="The library's changes and snapshots">"History"</a>
                                    <a class="button subtle" href=format!("/library/{}/trash", id.get_value())
                                        title="Deleted files and folders">"Trash"</a>
                                })}
                                <button type="button" class="button subtle" title="Forget the key in this browser"
                                    on:click=move |_| {
                                        forget_key(&id.get_value());
                                        unlocked.set(Some(false));
                                    }>"Lock"</button>
                            </div>
                        </div>
                        {move || problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
                        {if empty {
                            view! {
                                <div class="empty-state">
                                    <LockIcon/>
                                    <p>"This folder is empty."</p>
                                    <p class="muted">"Names are encrypted in this browser; the server only sees them sealed."</p>
                                </div>
                            }
                            .into_any()
                        } else {
                            view! {
                                <table class="item-table sealed-table">
                                    <thead>
                                        <tr>
                                            <th class="icon-cell"></th>
                                            <th>"Name"</th>
                                            <th class="actions-cell"></th>
                                            <th class="size-cell">"Size"</th>
                                            <th class="time-cell">"Modified"</th>
                                        </tr>
                                    </thead>
                                    <tbody>{rows}</tbody>
                                </table>
                            }
                            .into_any()
                        }}
                    }
                    .into_any()
                }
            })}
        </Transition>
        {move || dialog.get().map(|current| {
            let close = Callback::new(move |()| dialog.set(None));
            let is_move = matches!(current, FolderDialog::Move(..));
            match current {
                FolderDialog::NewFolder => view! {
                    <NameDialog title="New Folder".to_owned() submit="Create" initial=String::new()
                        pending=create.pending()
                        error=Signal::derive(move || create.value().get())
                        on_close=close
                        on_name=Callback::new(move |name: String| {
                            if let Some(keys) = library_keys(&id.get_value()) {
                                let (hash, sealed) = seal_new_name(&keys, &name);
                                create.dispatch(CreateSealedFolder {
                                    library_id: id.get_value(),
                                    parent: path(),
                                    hash,
                                    sealed,
                                });
                            }
                        })/>
                }
                .into_any(),
                FolderDialog::Rename(target, name) => view! {
                    <NameDialog title=format!("Rename {name}") submit="Rename" initial=name
                        pending=rename.pending()
                        error=Signal::derive(move || rename.value().get())
                        on_close=close
                        on_name=Callback::new(move |name: String| {
                            if let Some(keys) = library_keys(&id.get_value()) {
                                let (hash, sealed) = seal_new_name(&keys, &name);
                                rename.dispatch(RenameSealed {
                                    library_id: id.get_value(),
                                    path: target.clone(),
                                    hash,
                                    sealed,
                                });
                            }
                        })/>
                }
                .into_any(),
                FolderDialog::Preview(target, name, size) => view! {
                    <SealedPreview id=id.get_value() path=target name size on_close=close download/>
                }
                .into_any(),
                FolderDialog::Document(target, name, size, writable) => {
                    let on_close = Callback::new(move |()| {
                        dialog.set(None);
                        documents_closed.update(|closed| *closed = closed.wrapping_add(1));
                    });
                    view! {
                        <SealedDocument id=id.get_value() path=target name size writable on_close download problem/>
                    }
                    .into_any()
                }
                FolderDialog::Share(library, target, name) => view! {
                    <crate::share_dialog::ShareDialog library path=target name on_close=close/>
                }
                .into_any(),
                FolderDialog::Move(target, name) | FolderDialog::Copy(target, name) => {
                    let verb = if is_move { "Move" } else { "Copy" };
                    let (folder, hash) = target.rsplit_once('/').map(|(folder, hash)| {
                        (if folder.is_empty() { "/".to_owned() } else { folder.to_owned() }, hash.to_owned())
                    }).unwrap_or_default();
                    view! {
                        <crate::library_page::TransferDialog verb action=transfer library_id=id.get_value()
                            folder names=vec![hash] shown=vec![name] sealed=true on_close=close/>
                    }
                    .into_any()
                }
                FolderDialog::Delete(target, name) => view! {
                    <Modal title="Delete".to_owned() on_close=close>
                        <ActionForm action=delete>
                            <input type="hidden" name="library_id" value=id.get_value()/>
                            <input type="hidden" name="path" value=target/>
                            <p>"Delete " <strong>{name}</strong> "?"</p>
                            <p class="muted">"It stays in the library's trash for 30 days."</p>
                            <ActionError value=delete.value()/>
                            <DialogButtons submit="Delete" danger=true on_cancel=close pending=delete.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
            }
        })}
    }
}

#[component]
fn SealedRow(
    name: String,
    entry: SealedEntry,
    entry_path: String,
    now: i64,
    id: String,
    writable: bool,
    /// The library, if this row's folder can be shared.
    sharing: Option<LibraryInfo>,
    open: impl Fn(FolderDialog) + Copy + Send + Sync + 'static,
    download: impl Fn(String, String, Option<i64>) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let target = StoredValue::new((entry_path.clone(), name.clone()));
    let link = entry.is_folder.then(|| folder_href(&id, &entry_path));
    let size = entry.size.unwrap_or_default();
    let is_folder = entry.is_folder;
    let history = (!is_folder).then(|| crate::format::history_href(&id, &entry_path));
    // The rest of the row's actions, in its menu.
    let menu_items: Vec<(&'static str, FolderDialog)> = sharing
        .map(|library| {
            (
                "Share",
                FolderDialog::Share(library, entry_path.clone(), name.clone()),
            )
        })
        .into_iter()
        .chain(
            writable
                .then(|| {
                    [
                        ("Move", FolderDialog::Move(entry_path.clone(), name.clone())),
                        ("Copy", FolderDialog::Copy(entry_path.clone(), name.clone())),
                        (
                            "Rename",
                            FolderDialog::Rename(entry_path.clone(), name.clone()),
                        ),
                        (
                            "Delete",
                            FolderDialog::Delete(entry_path.clone(), name.clone()),
                        ),
                    ]
                })
                .into_iter()
                .flatten(),
        )
        .collect();
    let previewable = !entry.is_folder
        && size <= crate::sealed_files::PREVIEW_LIMIT
        && crate::sealed_files::preview_kind(&name).is_some();
    // Text documents (D-086) and spreadsheets (D-107) open in their
    // editors, decrypted here.
    let document = !entry.is_folder
        && office_kind(&name).is_some()
        && u64::try_from(size).is_ok_and(|size| {
            size <= u64::try_from(larder_odf::MAX_DOCUMENT_BYTES).unwrap_or(u64::MAX)
        });
    view! {
        <tr>
            <td class="icon-cell">
                {if entry.is_folder { view! { <FolderIcon/> }.into_any() } else { view! { <FileIcon name=name.clone()/> }.into_any() }}
            </td>
            <td>
                {match link {
                    Some(href) => view! { <a class="item-name" href=href>{name}</a> }.into_any(),
                    None if document => view! {
                        <button type="button" class="item-name link-button" on:click=move |_| {
                            let (path, name) = target.get_value();
                            open(FolderDialog::Document(path, name, size, writable));
                        }>{name}</button>
                    }
                    .into_any(),
                    None if previewable => view! {
                        <button type="button" class="item-name link-button" on:click=move |_| {
                            let (path, name) = target.get_value();
                            open(FolderDialog::Preview(path, name, size));
                        }>{name}</button>
                    }
                    .into_any(),
                    None => view! { <span class="item-name">{name}</span> }.into_any(),
                }}
                <crate::favorites::Star library_id=id path=entry_path.clone() starred=entry.starred/>
            </td>
            <td class="actions-cell">
                <button type="button" class="row-action" on:click=move |_| {
                    let (path, name) = target.get_value();
                    download(path, name, (!is_folder).then_some(size));
                }>"Download"</button>
                <SealedRowMenu items=menu_items history open/>
            </td>
            <td class="size-cell">{entry.size.map(format_size).unwrap_or_default()}</td>
            <td class="time-cell" title=utc_date_time(entry.changed_at)>{relative_time(now, entry.changed_at)}</td>
        </tr>
    }
}

/// A row's "More" menu.
#[component]
fn SealedRowMenu(
    items: Vec<(&'static str, FolderDialog)>,
    /// A file's history page.
    history: Option<String>,
    open: impl Fn(FolderDialog) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let menu = NodeRef::<leptos::html::Details>::new();
    if items.is_empty() && history.is_none() {
        return ().into_any();
    }
    view! {
        <details class="row-menu" node_ref=menu on:click=|event| event.stop_propagation()>
            <summary class="row-action" title="More">"More"</summary>
            <div class="menu" role="menu">
                {items
                    .into_iter()
                    .map(|(label, next)| view! {
                        <button type="button" class="menu-item" role="menuitem" on:click=move |_| {
                            if let Some(menu) = menu.get() {
                                menu.set_open(false);
                            }
                            open(next.clone());
                        }>{label}</button>
                    })
                    .collect_view()}
                {history.map(|href| view! {
                    <a class="menu-item" role="menuitem" href=href>"History"</a>
                })}
            </div>
        </details>
    }
    .into_any()
}

/// A file of an encrypted library shown here, decrypted in the browser
/// (D-042).
#[component]
fn SealedPreview(
    id: String,
    path: String,
    name: String,
    size: i64,
    on_close: Callback<()>,
    download: impl Fn(String, String, Option<i64>) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    use crate::sealed_files::PreviewKind;

    let (media_type, kind) =
        crate::sealed_files::preview_kind(&name).unwrap_or(("text/plain", PreviewKind::Text));
    // The object URL (or, for text, the text), once opened.
    let opened = RwSignal::new(None::<Result<String, String>>);
    let url = StoredValue::new(None::<String>);
    let target = StoredValue::new((id, path, name.clone()));
    leptos::task::spawn_local(async move {
        let (id, path, _) = target.get_value();
        let Some(keys) = library_keys(&id) else {
            opened.set(Some(Err("The library is locked.".to_owned())));
            return;
        };
        let result = match crate::sealed_files::open_blob(&id, &path, &keys, media_type).await {
            Err(message) => Err(message),
            Ok(blob) if kind == PreviewKind::Text => {
                match wasm_bindgen_futures::JsFuture::from(blob.text()).await {
                    Ok(text) => Ok(text.as_string().unwrap_or_default()),
                    Err(_) => Err("The file could not be read.".to_owned()),
                }
            }
            Ok(blob) => web_sys::Url::create_object_url_with_blob(&blob)
                .inspect(|created| url.set_value(Some(created.clone())))
                .map_err(|_| "The file could not be shown.".to_owned()),
        };
        opened.set(Some(result));
    });
    on_cleanup(move || {
        if let Some(created) = url.try_get_value().flatten() {
            let _ = web_sys::Url::revoke_object_url(&created);
        }
    });
    view! {
        <Modal title=name on_close>
            <div class="sealed-preview">
                {move || match opened.get() {
                    None => view! { <p class="muted">"Decrypting…"</p> }.into_any(),
                    Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
                    Some(Ok(source)) => match kind {
                        PreviewKind::Image => view! { <img class="preview-image" src=source alt=""/> }.into_any(),
                        PreviewKind::Video => view! { <video class="preview-media" src=source controls></video> }.into_any(),
                        PreviewKind::Audio => view! { <audio src=source controls></audio> }.into_any(),
                        PreviewKind::Pdf => view! { <iframe class="preview-pdf" src=source title="PDF"></iframe> }.into_any(),
                        PreviewKind::Text => view! { <pre class="preview-text">{source}</pre> }.into_any(),
                    },
                }}
            </div>
            <div class="dialog-buttons">
                <button type="button" class="button subtle" on:click=move |_| {
                    let (_, path, name) = target.get_value();
                    download(path, name, Some(size));
                }>"Download"</button>
                <button type="button" class="button" on:click=move |_| on_close.run(())>"Close"</button>
            </div>
        </Modal>
    }
}

/// An OpenDocument file Larder edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfficeKind {
    /// A text document.
    Text,
    /// A spreadsheet.
    Spreadsheet,
}

/// The kind of OpenDocument file `name` is, if Larder edits it: texts as
/// `larder_core::preview_kind` says for plain libraries (that crate is
/// the server's), spreadsheets as the file page opens them.
fn office_kind(name: &str) -> Option<OfficeKind> {
    let (_, extension) = name.rsplit_once('.')?;
    let is = |known: &str| extension.eq_ignore_ascii_case(known);
    if is("odt") || is("ott") {
        Some(OfficeKind::Text)
    } else if is("ods") {
        Some(OfficeKind::Spreadsheet)
    } else {
        None
    }
}

/// A text document (D-086) or spreadsheet (D-107) of the encrypted
/// library, over the folder: in its editor for those who may change it,
/// drawn to read for the others, with its downloads. All of it is
/// decrypted and converted here.
#[component]
fn SealedDocument(
    id: String,
    path: String,
    name: String,
    size: i64,
    writable: bool,
    on_close: Callback<()>,
    download: impl Fn(String, String, Option<i64>) + Copy + Send + Sync + 'static,
    /// The folder's download problem: shown here, over the folder.
    problem: RwSignal<Option<String>>,
) -> impl IntoView {
    use crate::document_editor::SealedExport;

    let target = StoredValue::new((id.clone(), path.clone(), name.clone()));
    let export = move |format: SealedExport| {
        view! {
            <button type="button" class="button subtle" title=format.title() on:click=move |_| {
                let (id, path, name) = target.get_value();
                problem.set(None);
                leptos::task::spawn_local(async move {
                    let outcome = crate::document_editor::download_sealed(&id, &path, &name, format).await;
                    problem.set(outcome.err());
                });
            }>{format.label()}</button>
        }
    };
    let label = name.clone();
    let folder = path
        .rsplit_once('/')
        .map_or(String::new(), |(folder, _)| folder.to_owned());
    let kind = office_kind(&name).unwrap_or(OfficeKind::Text);
    let sealed = crate::document_editor::SealedPlace {
        folder,
        name: name.clone(),
    };
    let body = match (kind, writable) {
        (OfficeKind::Text, true) => view! {
            <crate::document_editor::DocumentEditor library_id=id path html=String::new() version=0 sealed/>
        }
        .into_any(),
        (OfficeKind::Text, false) => view! { <SealedReader id path/> }.into_any(),
        (OfficeKind::Spreadsheet, true) => view! {
            <crate::spreadsheet_editor::SpreadsheetEditor library_id=id path html=String::new() version=0 sealed/>
        }
        .into_any(),
        (OfficeKind::Spreadsheet, false) => view! { <SealedSheets id path/> }.into_any(),
    };
    let exports = match kind {
        OfficeKind::Text => vec![
            SealedExport::Markdown,
            SealedExport::WebPage,
            SealedExport::Word,
        ],
        OfficeKind::Spreadsheet => vec![SealedExport::Excel],
    };
    view! {
        <div class="sealed-document" role="dialog" aria-label=label>
            <div class="pane-title">
                <h2 class="file-title">{name}</h2>
                <div class="toolbar">
                    {exports.into_iter().map(export).collect_view()}
                    <button type="button" class="button subtle" on:click=move |_| {
                        let (_, path, name) = target.get_value();
                        download(path, name, Some(size));
                    }>"Download"</button>
                    <button type="button" class="button" on:click=move |_| on_close.run(())>"Close"</button>
                </div>
            </div>
            {move || problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
            {body}
        </div>
    }
}

/// A spreadsheet of an encrypted library, decrypted and drawn here as
/// tables to read.
#[component]
fn SealedSheets(id: String, path: String) -> impl IntoView {
    let shown = RwSignal::new(None::<Result<String, String>>);
    leptos::task::spawn_local(async move {
        let result = crate::document_editor::read_sealed_sheets(&id, &path).await;
        // Nothing to show if closed.
        let _ = shown.try_set(Some(result));
    });
    move || match shown.get() {
        None => view! { <p class="muted">"Decrypting…"</p> }.into_any(),
        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
        Some(Ok(html)) => view! { <div class="sheet-view" inner_html=html></div> }.into_any(),
    }
}

/// A text document of an encrypted library, decrypted and drawn here to
/// read.
#[component]
fn SealedReader(id: String, path: String) -> impl IntoView {
    let shown = RwSignal::new(None::<Result<String, String>>);
    let urls = StoredValue::new(Vec::<String>::new());
    leptos::task::spawn_local(async move {
        let result = crate::document_editor::read_sealed(&id, &path)
            .await
            .map(|reading| {
                // Closed while decrypting: the URLs go back at once.
                if let Some(unshown) = urls.try_set_value(reading.picture_urls) {
                    crate::document_editor::revoke_urls(&unshown);
                }
                reading.html
            });
        // Nothing to show if closed.
        let _ = shown.try_set(Some(result));
    });
    on_cleanup(move || {
        crate::document_editor::revoke_urls(&urls.try_get_value().unwrap_or_default());
    });
    move || match shown.get() {
        None => view! { <p class="muted">"Decrypting…"</p> }.into_any(),
        Some(Err(message)) => view! { <p class="form-error">{message}</p> }.into_any(),
        Some(Ok(html)) => view! {
            <div class="odt-desk">
                <article class="odt-document" inner_html=html></article>
            </div>
        }
        .into_any(),
    }
}

/// A dialog asking for one name; the name goes to `on_name`.
#[component]
fn NameDialog(
    title: String,
    submit: &'static str,
    initial: String,
    #[prop(into)] pending: Signal<bool>,
    #[prop(into)] error: Signal<Option<Result<(), ServerFnError>>>,
    on_close: Callback<()>,
    on_name: Callback<String>,
) -> impl IntoView {
    let field = NodeRef::<Input>::new();
    let problem = RwSignal::new(None::<String>);
    view! {
        <Modal title on_close>
            <form on:submit=move |event: leptos::ev::SubmitEvent| {
                event.prevent_default();
                let Some(name) = field.get().map(|input| input.value()) else { return };
                match name.parse::<NameCheck>() {
                    Ok(_) => {
                        problem.set(None);
                        on_name.run(name);
                    }
                    Err(message) => problem.set(Some(message)),
                }
            }>
                <label class="field">
                    <span>"Name"</span>
                    <input type="text" name="name" node_ref=field required autofocus value=initial/>
                </label>
                {move || problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <ActionError value=error/>
                <DialogButtons submit on_cancel=on_close pending/>
            </form>
        </Modal>
    }
}

/// The rules of entry names, checked in the browser for encrypted
/// libraries since the server only sees hashes (same as `EntryName`).
struct NameCheck;

impl std::str::FromStr for NameCheck {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.is_empty() || name == "." || name == ".." {
            Err("Please enter a name.".to_owned())
        } else if name.contains('/') || name.chars().any(char::is_control) {
            Err("A name can't contain \"/\" or control characters.".to_owned())
        } else if name.len() > 255 {
            Err("A name can be at most 255 bytes long.".to_owned())
        } else {
            Ok(Self)
        }
    }
}

/// Breadcrumbs of an encrypted folder, names shown decrypted.
fn sealed_crumbs(
    id: &str,
    root: &str,
    path: &str,
    shown: &impl Fn(&str) -> String,
) -> Vec<AnyView> {
    let hashes: Vec<&str> = path.split('/').filter(|hash| !hash.is_empty()).collect();
    let mut items = Vec::with_capacity(hashes.len() * 2 + 1);
    items.push(if hashes.is_empty() {
        view! { <span class="crumb current">{root.to_owned()}</span> }.into_any()
    } else {
        view! { <a class="crumb" href=folder_href(id, "/")>{root.to_owned()}</a> }.into_any()
    });
    let mut walked = String::new();
    for (index, hash) in hashes.iter().enumerate() {
        walked = join_path(&walked, hash);
        items.push(view! { <span class="crumb-separator">"/"</span> }.into_any());
        items.push(if index + 1 == hashes.len() {
            view! { <span class="crumb current">{shown(hash)}</span> }.into_any()
        } else {
            view! { <a class="crumb" href=folder_href(id, &walked)>{shown(hash)}</a> }.into_any()
        });
    }
    items
}

#[component]
fn UnlockForm(id: String, name: String, unlocked: RwSignal<Option<bool>>) -> impl IntoView {
    let id = StoredValue::new(id);
    let password = NodeRef::<Input>::new();
    let remember = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let (Some(password), Some(remember)) = (password.get(), remember.get()) else {
            return;
        };
        let (typed, keep) = (password.value(), remember.checked());
        working.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            let result = match library_key(id.get_value()).await {
                Err(failure) => Err(error_message(&failure)),
                Ok(info) => {
                    yield_to_browser().await;
                    open_library_key(&info, &typed).map_err(|_| "Wrong password.".to_owned())
                }
            };
            working.set(false);
            match result {
                Ok(key) => {
                    store_key(&id.get_value(), &key, keep);
                    unlocked.set(Some(true));
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    view! {
        <form class="unlock-form" on:submit=submit>
            <p>{format!("{name} is encrypted. Enter its password to open it.")}</p>
            <label class="field">
                <span>"Password"</span>
                <input type="password" node_ref=password required autofocus autocomplete="current-password"/>
            </label>
            <label class="check">
                <input type="checkbox" node_ref=remember/>
                " Remember this device until I log out"
            </label>
            {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
            <button type="submit" class="button" disabled=move || working.get()>
                {move || if working.get() { "Unlocking…" } else { "Unlock" }}
            </button>
        </form>
    }
}

/// "New Library", plain or encrypted.
#[component]
pub fn CreateLibraryDialog(
    create: ServerAction<CreateLibrary>,
    create_encrypted: ServerAction<CreateEncryptedLibrary>,
    on_close: Callback<()>,
) -> impl IntoView {
    let encrypt = RwSignal::new(false);
    let name = NodeRef::<Input>::new();
    let password = NodeRef::<Input>::new();
    let confirm = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    // The new library's key, kept for this tab once the library exists.
    let made_key = StoredValue::new(None::<larder_crypto::Key>);
    Effect::new(move |_| {
        if let Some(Ok(library)) = create_encrypted.value().get()
            && let Some(key) = made_key.get_value()
        {
            store_key(&library.id, &key, false);
            made_key.set_value(None);
        }
    });
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let Some(name) = name.get().map(|input| input.value()) else {
            return;
        };
        error.set(None);
        if !encrypt.get_untracked() {
            create.dispatch(CreateLibrary { name });
            return;
        }
        let (Some(password), Some(confirm)) = (password.get(), confirm.get()) else {
            return;
        };
        let typed = password.value();
        if typed.chars().count() < MIN_PASSWORD {
            error.set(Some(format!(
                "The password needs at least {MIN_PASSWORD} characters."
            )));
            return;
        }
        if typed != confirm.value() {
            error.set(Some("The passwords don't match.".to_owned()));
            return;
        }
        working.set(true);
        leptos::task::spawn_local(async move {
            yield_to_browser().await;
            let (key, info) = new_library_key(&typed);
            made_key.set_value(Some(key));
            working.set(false);
            create_encrypted.dispatch(CreateEncryptedLibrary { name, key: info });
        });
    };
    let pending = Signal::derive(move || {
        working.get() || create.pending().get() || create_encrypted.pending().get()
    });
    // Without JavaScript the form posts a plain library to the server
    // function; with it, `submit` takes over.
    let plain_url = <CreateLibrary as leptos::server_fn::ServerFn>::url();
    view! {
        <Modal title="New Library".to_owned() on_close>
            <form method="post" action=plain_url on:submit=submit>
                <label class="field">
                    <span>"Name"</span>
                    <input type="text" name="name" node_ref=name required autofocus/>
                </label>
                <label class="check">
                    <input type="checkbox" prop:checked=move || encrypt.get()
                        on:change=move |event| encrypt.set(event_target_checked(&event))/>
                    " Encrypt"
                </label>
                <Show when=move || encrypt.get()>
                    <p class="muted encrypt-note">
                        "Files and names are encrypted in your browser with this password. "
                        <strong>"If it is forgotten, nobody can recover the library."</strong>
                    </p>
                    <label class="field">
                        <span>"Password"</span>
                        <input type="password" node_ref=password required autocomplete="new-password"/>
                    </label>
                    <label class="field">
                        <span>"Password again"</span>
                        <input type="password" node_ref=confirm required autocomplete="new-password"/>
                    </label>
                </Show>
                {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <ActionError value=Signal::derive(move || create.value().get().map(|result| result.map(|_| ())))/>
                <ActionError value=Signal::derive(move || create_encrypted.value().get().map(|result| result.map(|_| ())))/>
                <DialogButtons submit="Create" on_cancel=on_close pending/>
            </form>
        </Modal>
    }
}

/// The owner sets a new password: the same key, wrapped anew.
#[component]
pub fn ChangePasswordDialog(
    library: LibraryInfo,
    action: ServerAction<ChangeLibraryPassword>,
    on_close: Callback<()>,
) -> impl IntoView {
    let id = StoredValue::new(library.id.clone());
    let current = NodeRef::<Input>::new();
    let password = NodeRef::<Input>::new();
    let confirm = NodeRef::<Input>::new();
    let working = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let submit = move |event: leptos::ev::SubmitEvent| {
        event.prevent_default();
        let (Some(current), Some(password), Some(confirm)) =
            (current.get(), password.get(), confirm.get())
        else {
            return;
        };
        let (old, new) = (current.value(), password.value());
        error.set(None);
        if new.chars().count() < MIN_PASSWORD {
            error.set(Some(format!(
                "The password needs at least {MIN_PASSWORD} characters."
            )));
            return;
        }
        if new != confirm.value() {
            error.set(Some("The new passwords don't match.".to_owned()));
            return;
        }
        working.set(true);
        leptos::task::spawn_local(async move {
            let rewrapped = match library_key(id.get_value()).await {
                Err(failure) => Err(error_message(&failure)),
                Ok(info) => {
                    yield_to_browser().await;
                    match open_library_key(&info, &old) {
                        Err(_) => Err("The current password is wrong.".to_owned()),
                        Ok(key) => {
                            yield_to_browser().await;
                            Ok(rewrap_library_key(&key, &new))
                        }
                    }
                }
            };
            working.set(false);
            match rewrapped {
                Ok(key) => {
                    action.dispatch(ChangeLibraryPassword {
                        library_id: id.get_value(),
                        key,
                    });
                }
                Err(message) => error.set(Some(message)),
            }
        });
    };
    let pending = Signal::derive(move || working.get() || action.pending().get());
    view! {
        <Modal title=format!("Change Password of {}", library.name) on_close>
            <form on:submit=submit>
                <label class="field">
                    <span>"Current password"</span>
                    <input type="password" node_ref=current required autofocus autocomplete="current-password"/>
                </label>
                <label class="field">
                    <span>"New password"</span>
                    <input type="password" node_ref=password required autocomplete="new-password"/>
                </label>
                <label class="field">
                    <span>"New password again"</span>
                    <input type="password" node_ref=confirm required autocomplete="new-password"/>
                </label>
                {move || error.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <ActionError value=action.value()/>
                <DialogButtons submit="Change" on_cancel=on_close pending/>
            </form>
        </Modal>
    }
}
