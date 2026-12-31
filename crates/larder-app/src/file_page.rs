//! A file's page: its details and a preview (D-028), with what can be done
//! to it there: star, share, rename, delete (D-062). The path is the `p`
//! query parameter, as for folders.

use leptos::prelude::*;
use leptos_meta::Title;
use leptos_router::hooks::use_navigate;
use leptos_router::hooks::use_params_map;
use leptos_router::hooks::use_query_map;

use crate::auth::error_message;
use crate::files_api::DeleteEntry;
use crate::files_api::FileShown;
use crate::files_api::OpenExcelFile;
use crate::files_api::OpenWordFile;
use crate::files_api::RenameEntry;
use crate::files_api::Viewer;
use crate::files_api::file_preview;
use crate::format::download_href;
use crate::format::export_href;
use crate::format::file_href;
use crate::format::folder_href;
use crate::format::format_size;
use crate::format::history_href;
use crate::format::join_path;
use crate::format::relative_time;
use crate::format::utc_date_time;
use crate::format::view_href;
use crate::libraries_page::ActionError;
use crate::libraries_page::DialogButtons;
use crate::library_page::breadcrumbs;
use crate::link_dialog::LinkDialog;
use crate::modal::Modal;

/// The dialog open on the file page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileDialog {
    Link,
    Rename,
    Delete,
}

/// The file page.
#[component]
pub fn FilePage() -> impl IntoView {
    let params = use_params_map();
    let query = use_query_map();
    let library_id = move || params.read().get("id").unwrap_or_default();
    let path = move || query.read().get("p").unwrap_or_default();
    // A text file being edited (D-087): read again on the way in and out.
    let edit = move || query.read().get("edit").as_deref() == Some("1");
    let preview = Resource::new(
        move || (library_id(), path(), edit()),
        |(id, path, edit)| file_preview(id, path, edit),
    );
    view! {
        <Transition fallback=|| view! { <p class="empty">"Loading…"</p> }>
            {move || preview.get().map(|result| match result {
                Ok(preview) => view! { <FileView preview/> }.into_any(),
                Err(error) => view! { <p class="form-error">{error_message(&error)}</p> }.into_any(),
            })}
        </Transition>
    }
}

#[component]
fn FileView(preview: FileShown) -> impl IntoView {
    let FileShown {
        now,
        library,
        path,
        name,
        size,
        changed_at,
        viewer,
        text,
        html,
        truncated,
        previous,
        next,
        starred,
        text_editable,
        version,
        source,
    } = preview;
    let can_write = library.access != "r";
    let dialog = RwSignal::new(None::<FileDialog>);
    let close = Callback::new(move |()| dialog.set(None));
    let rename = ServerAction::<RenameEntry>::new();
    let delete = ServerAction::<DeleteEntry>::new();
    // Renamed or deleted: go to the file's new address, or its folder.
    let new_name = RwSignal::new(name.clone());
    let navigate = use_navigate();
    let place = StoredValue::new((library.id.clone(), path.clone()));
    {
        let navigate = navigate.clone();
        Effect::new(move |_| {
            if matches!(rename.value().get(), Some(Ok(()))) {
                let (id, path) = place.get_value();
                let folder = parent_of(&path);
                dialog.set(None);
                navigate(
                    &file_href(&id, &join_path(&folder, &new_name.get_untracked())),
                    Default::default(),
                );
            }
        });
    }
    Effect::new(move |_| {
        if matches!(delete.value().get(), Some(Ok(()))) {
            let (id, path) = place.get_value();
            dialog.set(None);
            navigate(&folder_href(&id, &parent_of(&path)), Default::default());
        }
    });
    // A dialog opens as new: the name as it is, no earlier outcome.
    let original = StoredValue::new(name.clone());
    let open = move |next: FileDialog| {
        new_name.set(original.get_value());
        rename.value().set(None);
        delete.value().set(None);
        dialog.set(Some(next));
    };
    let folder = parent_of(&path);
    let crumbs = breadcrumbs(&library.id, &library.name, &path);
    let sibling = |name: Option<String>, label: &'static str, title: &'static str| {
        match name {
            Some(name) => view! {
                <a class="button subtle" href=file_href(&library.id, &join_path(&folder, &name)) title=format!("{title}: {name}")>
                    {label}
                </a>
            }
            .into_any(),
            None => view! { <span class="button subtle disabled" aria-disabled="true">{label}</span> }.into_any(),
        }
    };
    // A Word file is shown as a document, but edited as an `.odt` copy
    // (D-088).
    let word = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("docx"));
    let open_word = ServerAction::<OpenWordFile>::new();
    // An Excel workbook likewise, as an `.ods` copy (D-106).
    let excel = name
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("xlsx"));
    let open_excel = ServerAction::<OpenExcelFile>::new();
    {
        let navigate = use_navigate();
        Effect::new(move |_| {
            // Both read, so both are followed.
            let word_made = open_word.value().get();
            let excel_made = open_excel.value().get();
            let made = word_made.or(excel_made);
            if let Some(Ok(made)) = made {
                navigate(&file_href(&made.library_id, &made.path), Default::default());
            }
        });
    }
    let word_button = (word && can_write && viewer == Viewer::Document && html.is_some()).then(|| {
        let (id, path) = place.get_value();
        view! {
            <ActionForm action=open_word attr:class="inline-form">
                <input type="hidden" name="library_id" value=id/>
                <input type="hidden" name="path" value=path/>
                <button type="submit" class="button subtle" disabled=move || open_word.pending().get()
                    title="Make an editable copy beside it: the Word file stays as it is">
                    "Open in editor"
                </button>
            </ActionForm>
        }
    });
    let excel_button = (excel && can_write && viewer == Viewer::Spreadsheet && html.is_some()).then(|| {
        let (id, path) = place.get_value();
        view! {
            <ActionForm action=open_excel attr:class="inline-form">
                <input type="hidden" name="library_id" value=id/>
                <input type="hidden" name="path" value=path/>
                <button type="submit" class="button subtle" disabled=move || open_excel.pending().get()
                    title="Make an editable copy beside it: the workbook stays as it is">
                    "Open in editor"
                </button>
            </ActionForm>
        }
    });
    // A document Larder reads also downloads as Markdown, a web page
    // (D-084) or a Word file (D-085): what was last saved.
    let exports = (viewer == Viewer::Document && !word && html.is_some()).then(|| {
        let href = |format: &str| format!("{}&format={format}", export_href(&library.id, &path));
        view! {
            <a class="button subtle" href=href("md") download rel="external" title="Download as Markdown">"Markdown"</a>
            <a class="button subtle" href=href("html") download rel="external" title="Download as a web page">"Web page"</a>
            <a class="button subtle" href=href("docx") download rel="external" title="Download as a Word file">"Word"</a>
        }
    });
    // An OpenDocument spreadsheet also downloads as an Excel workbook,
    // and its first sheet as CSV (D-105): what was last saved.
    let sheet_exports = (viewer == Viewer::Spreadsheet && is_ods(&name) && html.is_some()).then(|| {
        let href = |format: &str| format!("{}&format={format}", export_href(&library.id, &path));
        view! {
            <a class="button subtle" href=href("xlsx") download rel="external" title="Download as an Excel workbook">"Excel"</a>
            <a class="button subtle" href=href("csv") download rel="external" title="Download the first sheet as CSV">"CSV"</a>
        }
    });
    // Documents open for editing for those who may change them (D-078).
    let editable = (viewer == Viewer::Document && !word && can_write)
        .then(|| html.clone().zip(version))
        .flatten();
    // OpenDocument spreadsheets open for editing for those who may
    // change them (D-099).
    let sheet_editable = (viewer == Viewer::Spreadsheet && can_write && is_ods(&name))
        .then(|| html.clone().zip(version))
        .flatten();
    // Text and Markdown up to 1 MiB open in the plain editor, asked for
    // (D-087).
    let editing = source.is_some();
    let edit_button = text_editable.then(|| {
        let href = file_href(&library.id, &path);
        if editing {
            // Saves the last edits first, so the page shows them.
            view! {
                <button type="button" class="button subtle" title="Stop editing"
                    on:click=move |_| crate::text_editor::finish(href.clone())>"Done"</button>
            }
            .into_any()
        } else {
            view! { <a class="button subtle" href=format!("{href}&edit=1")>"Edit"</a> }.into_any()
        }
    });
    // Not while editing: the last edits would be saved where the file was.
    let renamable = can_write && !editing;
    // Writers learn why a text file has no "Edit".
    let not_editable = (can_write
        && matches!(viewer, Viewer::Text | Viewer::Markdown)
        && !text_editable)
        .then(|| {
            view! {
                <p class="muted file-facts">
                    "Larder edits text files of up to 1 MiB, in UTF-8, whose lines all end the same way."
                </p>
            }
        });
    let body = match (editable, source.zip(version)) {
        _ if let Some((html, version)) = sheet_editable => view! {
            <crate::spreadsheet_editor::SpreadsheetEditor library_id=library.id.clone() path=path.clone() html version/>
        }
        .into_any(),
        (Some((html, version)), _) => view! {
            <crate::document_editor::DocumentEditor library_id=library.id.clone() path=path.clone() html version/>
        }
        .into_any(),
        (None, Some((source, version))) => view! {
            <crate::text_editor::TextEditor library_id=library.id.clone() path=path.clone() source version
                markdown={viewer == Viewer::Markdown}/>
        }
        .into_any(),
        (None, None) => preview_body(
        viewer,
        &name,
        view_href(&library.id, &path),
        download_href(&library.id, &path),
        text,
        html,
        truncated,
        ),
    };
    let more = truncated.then(|| {
        view! {
            <p class="muted preview-truncated">
                "Showing the first 1 MiB. Download the file to see all of it."
            </p>
        }
    });
    view! {
        <Title text=format!("{name} · Larder")/>
        <div class="pane-title">
            <div class="file-title">
                <nav class="breadcrumbs" aria-label="Path">{crumbs}</nav>
                <crate::favorites::Star library_id=library.id.clone() path=path.clone() starred/>
            </div>
            <div class="toolbar">
                {edit_button}
                {word_button}
                {excel_button}
                {sibling(previous, "‹", "Previous file")}
                {sibling(next, "›", "Next file")}
                <a class="button subtle" href=history_href(&library.id, &path)>"History"</a>
                {can_write.then(|| view! {
                    <button type="button" class="button subtle" on:click=move |_| open(FileDialog::Link)>"Share"</button>
                })}
                {renamable.then(|| view! {
                    <button type="button" class="button subtle" on:click=move |_| open(FileDialog::Rename)>"Rename"</button>
                    <button type="button" class="button subtle" on:click=move |_| open(FileDialog::Delete)>"Delete"</button>
                })}
                {exports}
                {sheet_exports}
                <a class="button" href=download_href(&library.id, &path) download rel="external">"Download"</a>
            </div>
        </div>
        <p class="muted file-facts">
            {format_size(size)} " · modified "
            <span title=utc_date_time(changed_at)>{relative_time(now, changed_at)}</span>
        </p>
        <ActionError value=open_word.value()/>
        <ActionError value=open_excel.value()/>
        {not_editable}
        {body}
        {more}
        {move || dialog.get().map(|which| {
            let (id, path) = place.get_value();
            let name = path.rsplit('/').next().unwrap_or_default().to_owned();
            match which {
                FileDialog::Link => view! {
                    <LinkDialog library_id=id path name is_folder=false on_close=close/>
                }
                .into_any(),
                FileDialog::Rename => view! {
                    <Modal title="Rename".to_owned() on_close=close>
                        <ActionForm action=rename>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="path" value=path/>
                            <label class="field">
                                <span>"New name"</span>
                                <input type="text" name="name" required autofocus value=name
                                    on:input=move |event| new_name.set(event_target_value(&event))/>
                            </label>
                            <ActionError value=rename.value()/>
                            <DialogButtons submit="Rename" on_cancel=close pending=rename.pending()/>
                        </ActionForm>
                    </Modal>
                }
                .into_any(),
                FileDialog::Delete => view! {
                    <Modal title="Delete".to_owned() on_close=close>
                        <ActionForm action=delete>
                            <input type="hidden" name="library_id" value=id/>
                            <input type="hidden" name="path" value=path/>
                            <p>"Delete the file " <strong>{name}</strong> "?"</p>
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

/// The folder `path` is in (`/` for the root).
fn parent_of(path: &str) -> String {
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((folder, _)) => folder.to_owned(),
    }
}

/// The viewer of a file: `source` serves it inline, `download` as a
/// download; `text` and `html` are the content of text and Markdown files,
/// `truncated` if they stop early. Tables (CSV, TSV) show as tables
/// (D-062).
pub(crate) fn preview_body(
    viewer: Viewer,
    name: &str,
    source: String,
    download: String,
    text: Option<String>,
    html: Option<String>,
    truncated: bool,
) -> AnyView {
    if matches!(viewer, Viewer::Text)
        && let Some(delimiter) = crate::csv_table::delimiter_of(name)
    {
        return view! { <crate::csv_table::CsvTable text=text.unwrap_or_default() delimiter truncated/> }
            .into_any();
    }
    match viewer {
        Viewer::Image => view! { <ImageView source name=name.to_owned()/> }.into_any(),
        Viewer::Audio => view! {
            <div class="preview-media"><audio controls preload="metadata" src=source></audio></div>
        }
        .into_any(),
        Viewer::Video => view! {
            <div class="preview-media"><video class="preview-video" controls preload="metadata" src=source></video></div>
        }
        .into_any(),
        Viewer::Pdf => view! { <iframe class="preview-pdf" src=source title=name.to_owned()></iframe> }.into_any(),
        Viewer::Text => view! { <pre class="preview-text">{text.unwrap_or_default()}</pre> }.into_any(),
        Viewer::Markdown => view! {
            <article class="preview-markdown" inner_html=html.unwrap_or_default()></article>
        }
        .into_any(),
        Viewer::Slides => view! {
            <div class="slides-view" inner_html=html.unwrap_or_default()></div>
        }
        .into_any(),
        Viewer::Spreadsheet => view! {
            <div class="sheet-view" inner_html=html.unwrap_or_default()></div>
        }
        .into_any(),
        Viewer::Document => view! {
            <div class="odt-desk">
                <article class="odt-document" inner_html=html.unwrap_or_default()></article>
            </div>
        }
        .into_any(),
        Viewer::None => view! {
            <div class="empty-state">
                <p>"There is no preview for this file."</p>
                <a class="button" href=download download rel="external">"Download"</a>
            </div>
        }
        .into_any(),
    }
}

/// An image fitted to the page; a click (or "Actual size") shows it at
/// its own size, scrolling, and "Full screen" fills the screen (D-062).
#[component]
fn ImageView(source: String, name: String) -> impl IntoView {
    let zoomed = RwSignal::new(false);
    let frame = NodeRef::<leptos::html::Div>::new();
    let toggle = move |_| zoomed.update(|value| *value = !*value);
    view! {
        <div class="preview-image-tools">
            <button type="button" class="button subtle zoom-button" aria-pressed=move || zoomed.get().to_string()
                on:click=toggle>
                {move || if zoomed.get() { "Fit" } else { "Actual size" }}
            </button>
            <button type="button" class="button subtle" on:click=move |_| {
                if let Some(frame) = frame.get() {
                    // Refused (not allowed, or no full-screen support): the
                    // image just stays in the page.
                    let _ = frame.request_fullscreen();
                }
            }>"Full screen"</button>
        </div>
        <div class="preview-media preview-image-frame" class:zoomed=move || zoomed.get() node_ref=frame>
            <img class="preview-image" src=source alt=name on:click=toggle/>
        </div>
    }
}

/// Whether `name` is an OpenDocument spreadsheet's, which the
/// spreadsheet editor opens (D-099).
fn is_ods(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("ods"))
}
