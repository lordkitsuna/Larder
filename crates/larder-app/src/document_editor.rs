//! The text document editor in the browser (14.2, D-078).
//!
//! The server renders the document (D-076), so it shows at once. In the
//! browser, WASM then fetches the version shown, opens it in
//! [`larder_odf::Editor`] and makes the page editable. Every edit goes
//! through the model: `beforeinput` is cancelled and replayed as an
//! operation, then the paragraph (or, after a change of structure, the
//! page) is drawn again from the model and the caret put back. Text an
//! input method composes is left to the browser, then read back from the
//! page and replayed. Saves go a few seconds after the last edit, over the
//! version opened (D-075).

use larder_odf::Align;
use larder_odf::History;
use larder_odf::ListKind;
use larder_odf::ParagraphKind;
use larder_odf::TableChange;
use larder_odf::TextProperties;
use leptos::prelude::*;

/// How long after the last edit a save starts, in milliseconds.
pub(crate) const SAVE_DELAY: i32 = 2_000;

/// How long after a failed save the next try starts.
pub(crate) const RETRY_DELAY: i32 = 15_000;

/// How long a save may take before it counts as failed, in milliseconds.
const SAVE_TIMEOUT: u32 = 60_000;

/// The most text a paste takes, in bytes.
const MAX_PASTE: usize = larder_odf::MAX_PASTED_BYTES;

/// The most lines a paste takes: each is a paragraph, and adding one costs
/// a pass over the document.
const MAX_PASTE_LINES: usize = larder_odf::MAX_PASTED_PARAGRAPHS;

/// Where the document stands against the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveState {
    /// Opening it for editing.
    Loading,
    /// Every edit is saved.
    Saved,
    /// Edits wait for the next save.
    Unsaved,
    /// A save is on its way.
    Saving,
    /// Every edit is with the live session, which saves it shortly
    /// (D-111): leaving loses nothing.
    Kept,
    /// Someone saved a newer version: this one won't save over it.
    Conflict,
    /// The last save failed; it is tried again.
    Failed(String),
    /// The document can be read but not edited here.
    Unavailable(String),
}

impl SaveState {
    /// Whether leaving now would lose edits.
    pub(crate) fn loses_edits(&self) -> bool {
        matches!(
            self,
            Self::Unsaved | Self::Saving | Self::Conflict | Self::Failed(_)
        )
    }

    /// What the status line says.
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Loading => "Opening for editing…".to_owned(),
            Self::Saved => "All changes saved".to_owned(),
            Self::Unsaved => "Unsaved changes".to_owned(),
            Self::Saving | Self::Kept => "Saving…".to_owned(),
            Self::Conflict => "Not saved: someone else saved a newer version".to_owned(),
            Self::Failed(message) | Self::Unavailable(message) => message.clone(),
        }
    }
}

/// What the toolbar shows for the selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tools {
    /// The formatting there.
    format: TextProperties,
    kind: Option<ParagraphKind>,
    align: Option<Align>,
    list: Option<ListKind>,
    link: bool,
    /// Whether the selection is in a table.
    table: bool,
    history: History,
}

/// What a toolbar button or shortcut does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Undo,
    Redo,
    Bold,
    Italic,
    Underline,
    Strikethrough,
    Kind(ParagraphKind),
    Align(Align),
    List(ListKind),
    Indent,
    Outdent,
    Link,
    ClearFormat,
    Font(String),
    Size(String),
    Color(String),
    Highlight(Option<String>),
    /// A new table of this size; `None` asks.
    InsertTable(Option<TableSize>),
    Table(TableChange),
    /// A picture chosen from the computer (D-082).
    Picture,
    Save,
}

/// A table's rows and columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TableSize {
    rows: usize,
    columns: usize,
}

/// The table menu's entries: label, and what it does.
const TABLE_ACTIONS: [(&str, Command); 12] = [
    (
        "Insert 2 × 2",
        Command::InsertTable(Some(TableSize {
            rows: 2,
            columns: 2,
        })),
    ),
    (
        "Insert 3 × 3",
        Command::InsertTable(Some(TableSize {
            rows: 3,
            columns: 3,
        })),
    ),
    (
        "Insert 4 × 4",
        Command::InsertTable(Some(TableSize {
            rows: 4,
            columns: 4,
        })),
    ),
    (
        "Insert 5 × 5",
        Command::InsertTable(Some(TableSize {
            rows: 5,
            columns: 5,
        })),
    ),
    ("Insert table…", Command::InsertTable(None)),
    ("Insert row above", Command::Table(TableChange::RowAbove)),
    ("Insert row below", Command::Table(TableChange::RowBelow)),
    (
        "Insert column left",
        Command::Table(TableChange::ColumnLeft),
    ),
    (
        "Insert column right",
        Command::Table(TableChange::ColumnRight),
    ),
    ("Delete row", Command::Table(TableChange::RemoveRow)),
    ("Delete column", Command::Table(TableChange::RemoveColumn)),
    ("Delete table", Command::Table(TableChange::RemoveTable)),
];

/// The paragraph styles the menu offers, with their labels.
const KINDS: [(&str, &str, ParagraphKind); 11] = [
    ("normal", "Normal text", ParagraphKind::Normal),
    ("title", "Title", ParagraphKind::Title),
    ("subtitle", "Subtitle", ParagraphKind::Subtitle),
    ("h1", "Heading 1", ParagraphKind::Heading(1)),
    ("h2", "Heading 2", ParagraphKind::Heading(2)),
    ("h3", "Heading 3", ParagraphKind::Heading(3)),
    ("h4", "Heading 4", ParagraphKind::Heading(4)),
    ("h5", "Heading 5", ParagraphKind::Heading(5)),
    ("h6", "Heading 6", ParagraphKind::Heading(6)),
    ("quote", "Quote", ParagraphKind::Quote),
    ("code", "Code", ParagraphKind::Code),
];

/// The fonts the menu offers: those a LibreOffice document uses by default,
/// and common ones.
const FONTS: [&str; 7] = [
    "Liberation Serif",
    "Liberation Sans",
    "Liberation Mono",
    "Arial",
    "Times New Roman",
    "Courier New",
    "Georgia",
];

/// The sizes the menu offers, in points.
const SIZES: [&str; 13] = [
    "8", "9", "10", "11", "12", "14", "16", "18", "20", "24", "28", "36", "48",
];

/// A document of an encrypted library: the folder it is in and its name,
/// both as the folder view knows them (D-086). Its path is in name
/// hashes; its name is the plain one, for copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedPlace {
    /// The folder's path, in name hashes.
    pub folder: String,
    /// The document's own name.
    pub name: String,
}

/// The document `html` (the server's rendering of `version` of the file at
/// `path` in library `library_id`), editable. A `sealed` one (D-086) is
/// read, drawn and saved here instead: `html` and `version` aren't used.
#[component]
pub fn DocumentEditor(
    library_id: String,
    path: String,
    html: String,
    version: i64,
    #[prop(optional)] sealed: Option<SealedPlace>,
) -> impl IntoView {
    let state = RwSignal::new(SaveState::Loading);
    let tools = RwSignal::new(Tools::default());
    let page = NodeRef::<leptos::html::Article>::new();
    // A browser's spelling service may send the text away: not the text
    // of an encrypted library (D-086).
    let spellcheck = if sealed.is_some() { "false" } else { "true" };
    let place = StoredValue::new((library_id, path, sealed));
    Effect::new(move |_| {
        if let Some(article) = page.get() {
            let (library, path, sealed) = place.get_value();
            client::start(article, library, path, version, sealed, state, tools);
        }
    });
    on_cleanup(client::stop);
    let leave = window_event_listener(leptos::ev::beforeunload, move |event| {
        if state.get_untracked().loses_edits() {
            event.prevent_default();
            event.set_return_value("");
        }
    });
    on_cleanup(move || leave.remove());
    let ready = move || !matches!(state.get(), SaveState::Loading | SaveState::Unavailable(_));
    view! {
        <div class="editor-bar" role="toolbar" aria-label="Formatting" class:disabled=move || !ready()>
            <EditorTools tools/>
        </div>
        <p class="editor-status muted" role="status" class:problem=move || {
            matches!(state.get(), SaveState::Conflict | SaveState::Failed(_))
        }>
            {move || state.get().label()}
        </p>
        {move || (state.get() == SaveState::Conflict).then(|| view! {
            <div class="editor-conflict">
                <p>
                    "Someone else saved this document while you were editing it. Your changes "
                    "are still here. Save them as a copy, or reload to see the newer version "
                    "(your changes are then lost)."
                </p>
                <button type="button" class="button" on:click=move |_| client::keep_copy(client::Opening::Copy)>"Save my copy"</button>
                <button type="button" class="button subtle" on:click=move |_| client::reload()>"Reload"</button>
            </div>
        })}
        <div class="odt-desk">
            <article class="odt-document odt-editable" node_ref=page inner_html=html spellcheck=spellcheck
                on:beforeinput=client::before_input
                on:input=client::input
                on:keydown=client::key_down
                on:paste=client::paste
                on:compositionstart=client::composition_start
                on:compositionend=client::composition_end>
            </article>
        </div>
    }
}

/// The toolbar's buttons and menus.
#[component]
fn EditorTools(tools: RwSignal<Tools>) -> impl IntoView {
    // Buttons mustn't take the focus, or the selection, from the page.
    let keep = |event: leptos::ev::MouseEvent| event.prevent_default();
    // `on`: for a toggle, whether it is on.
    let button = move |label: &'static str,
                       title: &'static str,
                       command: Command,
                       on: Option<fn(&Tools) -> bool>| {
        let command = StoredValue::new(command);
        view! {
            <button type="button" class="tool" title=title aria-label=title
                aria-pressed=move || on.map(|on| on(&tools.get()).to_string())
                on:mousedown=keep
                on:click=move |_| client::run(command.get_value())>
                {label}
            </button>
        }
    };
    let kind_value = move || {
        let kind = tools.get().kind;
        KINDS
            .iter()
            .find(|(_, _, each)| Some(*each) == kind)
            .map_or("", |(value, _, _)| value)
    };
    view! {
        <button type="button" class="tool" title="Undo (Ctrl+Z)" aria-label="Undo"
            disabled=move || !tools.get().history.undo on:mousedown=keep on:click=move |_| client::run(Command::Undo)>"↶"</button>
        <button type="button" class="tool" title="Redo (Ctrl+Y)" aria-label="Redo"
            disabled=move || !tools.get().history.redo on:mousedown=keep on:click=move |_| client::run(Command::Redo)>"↷"</button>
        <span class="tool-gap"></span>
        <select class="tool-select" title="Paragraph style" aria-label="Paragraph style"
            prop:value=kind_value
            on:change=move |event| {
                let value = event_target_value(&event);
                if let Some((_, _, kind)) = KINDS.iter().find(|(each, _, _)| *each == value) {
                    client::run(Command::Kind(*kind));
                }
            }>
            <option value="" disabled>"Style"</option>
            {KINDS.iter().map(|(value, label, _)| view! { <option value=*value>{*label}</option> }).collect_view()}
        </select>
        <select class="tool-select" title="Font" aria-label="Font"
            prop:value=move || tools.get().format.font_family.unwrap_or_default()
            on:change=move |event| client::run(Command::Font(event_target_value(&event)))>
            <option value="" disabled>"Font"</option>
            {FONTS.iter().map(|font| view! { <option value=*font>{*font}</option> }).collect_view()}
        </select>
        <select class="tool-select tool-size" title="Size" aria-label="Size"
            prop:value=move || tools.get().format.font_size.map(|size| size.trim_end_matches("pt").to_owned()).unwrap_or_default()
            on:change=move |event| client::run(Command::Size(format!("{}pt", event_target_value(&event))))>
            <option value="" disabled>"Size"</option>
            {SIZES.iter().map(|size| view! { <option value=*size>{*size}</option> }).collect_view()}
        </select>
        <span class="tool-gap"></span>
        {button("B", "Bold (Ctrl+B)", Command::Bold, Some(|tools| tools.format.bold == Some(true)))}
        {button("I", "Italic (Ctrl+I)", Command::Italic, Some(|tools| tools.format.italic == Some(true)))}
        {button("U", "Underline (Ctrl+U)", Command::Underline, Some(|tools| tools.format.underline == Some(true)))}
        {button("S", "Strikethrough (Alt+Shift+5)", Command::Strikethrough, Some(|tools| tools.format.strikethrough == Some(true)))}
        <label class="tool tool-color" title="Text colour">
            <span aria-hidden="true">"A"</span>
            <input type="color" aria-label="Text colour"
                prop:value=move || tools.get().format.color.unwrap_or_else(|| "#000000".to_owned())
                on:change=move |event| client::run(Command::Color(event_target_value(&event)))/>
        </label>
        <label class="tool tool-color tool-highlight" title="Highlight colour">
            <span aria-hidden="true">"▮"</span>
            <input type="color" aria-label="Highlight colour" value="#ffff00"
                on:change=move |event| client::run(Command::Highlight(Some(event_target_value(&event))))/>
        </label>
        {button("⌫▮", "No highlight", Command::Highlight(None), None)}
        <span class="tool-gap"></span>
        {button("🔗", "Link (Ctrl+K)", Command::Link, Some(|tools| tools.link))}
        <span class="tool-gap"></span>
        {button("⇤", "Align left (Ctrl+Shift+L)", Command::Align(Align::Left), Some(|tools| {
            matches!(tools.align, None | Some(Align::Left | Align::Start))
        }))}
        {button("↔", "Centre (Ctrl+Shift+E)", Command::Align(Align::Center), Some(|tools| tools.align == Some(Align::Center)))}
        {button("⇥", "Align right (Ctrl+Shift+R)", Command::Align(Align::Right), Some(|tools| {
            matches!(tools.align, Some(Align::Right | Align::End))
        }))}
        {button("☰", "Justify (Ctrl+Shift+J)", Command::Align(Align::Justify), Some(|tools| tools.align == Some(Align::Justify)))}
        <span class="tool-gap"></span>
        {button("•", "Bulleted list (Ctrl+Shift+8)", Command::List(ListKind::Bulleted), Some(|tools| {
            tools.list == Some(ListKind::Bulleted)
        }))}
        {button("1.", "Numbered list (Ctrl+Shift+7)", Command::List(ListKind::Numbered), Some(|tools| {
            tools.list == Some(ListKind::Numbered)
        }))}
        {button("⇠", "Decrease indent (Shift+Tab)", Command::Outdent, None)}
        {button("⇢", "Increase indent (Tab)", Command::Indent, None)}
        <span class="tool-gap"></span>
        <TableMenu tools/>
        {button("🖼", "Insert picture", Command::Picture, None)}
        <span class="tool-gap"></span>
        {button("T̸", "Clear formatting (Ctrl+\\)", Command::ClearFormat, None)}
    }
}

/// The table menu: a button and the actions it opens. An action runs only
/// when chosen (a click, or Enter on it), never as focus passes over it.
#[component]
fn TableMenu(tools: RwSignal<Tools>) -> impl IntoView {
    use wasm_bindgen::JsCast;

    let open = RwSignal::new(false);
    let menu = NodeRef::<leptos::html::Div>::new();
    // Buttons mustn't take the focus, or the selection, from the page.
    let keep = |event: leptos::ev::MouseEvent| event.prevent_default();
    // A press outside the menu closes it.
    let outside = window_event_listener(leptos::ev::mousedown, move |event| {
        let inside = menu.get_untracked().is_some_and(|menu| {
            event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
                .is_some_and(|target| menu.contains(Some(&target)))
        });
        if !inside {
            open.set(false);
        }
    });
    on_cleanup(move || outside.remove());
    view! {
        <div class="tool-menu" node_ref=menu
            on:keydown=move |event| {
                if event.key() == "Escape" {
                    open.set(false);
                }
            }>
            <button type="button" class="tool" title="Table" aria-label="Table" aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:mousedown=keep on:click=move |_| open.update(|open| *open = !*open)>
                "Table ▾"
            </button>
            {move || open.get().then(|| view! {
                <div class="tool-menu-items" role="menu">
                    {TABLE_ACTIONS.iter().map(|(label, command)| {
                        let changes = matches!(command, Command::Table(_));
                        let command = StoredValue::new(command.clone());
                        view! {
                            <button type="button" role="menuitem" class="tool-menu-item"
                                disabled=move || changes && !tools.get().table
                                on:mousedown=keep
                                on:click=move |_| {
                                    open.set(false);
                                    client::run(command.get_value());
                                }>
                                {*label}
                            </button>
                        }
                    }).collect_view()}
                </div>
            })}
        </div>
    }
}

/// A format a document of an encrypted library downloads as, converted
/// here (D-086): the server can't read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealedExport {
    /// Markdown, `.md`.
    Markdown,
    /// A web page, `.html`.
    WebPage,
    /// A Word file, `.docx`.
    Word,
    /// A spreadsheet as an Excel workbook, `.xlsx`.
    Excel,
    /// A spreadsheet's sheet, from 0, as CSV.
    Csv(usize),
}

impl SealedExport {
    /// What the button says.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::WebPage => "Web page",
            Self::Word => "Word",
            Self::Excel => "Excel",
            Self::Csv(_) => "CSV",
        }
    }

    /// The button's title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Markdown => "Download as Markdown",
            Self::WebPage => "Download as a web page",
            Self::Word => "Download as a Word file",
            Self::Excel => "Download as an Excel workbook",
            Self::Csv(_) => "Download the sheet as CSV",
        }
    }
}

/// Downloads the document at `path` (name hashes) of encrypted library
/// `library`, named `name`, as `format`: decrypted and converted here.
pub async fn download_sealed(
    library: &str,
    path: &str,
    name: &str,
    format: SealedExport,
) -> Result<(), String> {
    let keys = crate::encryption::library_keys(library)
        .ok_or_else(|| "The library is locked.".to_owned())?;
    let file =
        crate::sealed_files::open_bytes(library, path, &keys, larder_odf::MAX_DOCUMENT_BYTES)
            .await?;
    let limits = larder_odf::Limits::default();
    let unconverted = || "This document can't be converted.".to_owned();
    let text = || larder_odf::Editor::open(&file.bytes, &limits).map_err(|_| unconverted());
    let spreadsheet =
        || larder_odf::Spreadsheet::open(&file.bytes, &limits).map_err(|_| unconverted());
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let mut download_name = None;
    let (bytes, media_type, extension) = match format {
        SealedExport::Markdown => (
            text()?.to_markdown().map(String::into_bytes),
            "text/markdown",
            "md",
        ),
        SealedExport::WebPage => (
            text()?.to_web_page(stem).map(String::into_bytes),
            "text/html",
            "html",
        ),
        SealedExport::Word => (
            text()?.to_docx(),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
        ),
        SealedExport::Excel => (
            spreadsheet()?.to_xlsx(),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsx",
        ),
        SealedExport::Csv(sheet) => {
            let spreadsheet = spreadsheet()?;
            download_name = spreadsheet.csv_name(stem, sheet);
            (
                spreadsheet.to_csv(sheet).map(String::into_bytes),
                "text/csv;charset=utf-8",
                "csv",
            )
        }
    };
    let bytes = bytes.ok_or_else(|| "This document is too large to convert.".to_owned())?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes.as_slice()));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
        .map_err(|_| "The download could not be made.".to_owned())?;
    let download_name = download_name.unwrap_or_else(|| format!("{stem}.{extension}"));
    crate::sealed_files::hand_over(&blob, &download_name)
}

/// Decrypts the spreadsheet at `path` of encrypted library `library`
/// and draws it as tables to read, as the server draws others (D-089).
pub async fn read_sealed_sheets(library: &str, path: &str) -> Result<String, String> {
    let keys = crate::encryption::library_keys(library)
        .ok_or_else(|| "The library is locked.".to_owned())?;
    let file =
        crate::sealed_files::open_bytes(library, path, &keys, larder_odf::MAX_DOCUMENT_BYTES)
            .await?;
    larder_odf::spreadsheet_html(
        &file.bytes,
        larder_odf::SheetFormat::OpenDocument,
        &larder_odf::Limits::default(),
    )
    .map_err(|_| {
        "This spreadsheet can't be shown here. Download it to open it elsewhere.".to_owned()
    })
}

/// A document of an encrypted library, drawn here to read: its page's
/// HTML, and the `blob:` URLs of its pictures, to give back when it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedReading {
    /// The page.
    pub html: String,
    /// The pictures' URLs.
    pub picture_urls: Vec<String>,
}

/// Decrypts and draws the document at `path` of encrypted library
/// `library`, for reading only.
pub async fn read_sealed(library: &str, path: &str) -> Result<SealedReading, String> {
    let keys = crate::encryption::library_keys(library)
        .ok_or_else(|| "The library is locked.".to_owned())?;
    let file =
        crate::sealed_files::open_bytes(library, path, &keys, larder_odf::MAX_DOCUMENT_BYTES)
            .await?;
    let mut editor = larder_odf::Editor::open(&file.bytes, &larder_odf::Limits::default())
        .map_err(|_| "This document can't be shown.".to_owned())?;
    let picture_urls = client::show_pictures_here(&mut editor);
    match editor.html() {
        Some(html) => Ok(SealedReading { html, picture_urls }),
        None => {
            client::revoke(&picture_urls);
            Err("This document is too large to show.".to_owned())
        }
    }
}

pub(crate) use client::Put;
pub(crate) use client::Saving;
pub(crate) use client::Sealed;
pub(crate) use client::copy_name;
pub(crate) use client::copy_path;
pub(crate) use client::put;
pub(crate) use client::put_file;
pub(crate) use client::saves_under_way;
pub(crate) use client::stamp;

/// Gives back `blob:` URLs no longer shown.
pub fn revoke_urls(urls: &[String]) {
    client::revoke(urls);
}

/// The page's side, in the browser.
mod client {
    use std::cell::RefCell;
    use std::rc::Rc;

    use larder_odf::Align;
    use larder_odf::ChangeKind;
    use larder_odf::Editor;
    use larder_odf::Limits;
    use larder_odf::ListKind;
    use larder_odf::ParagraphKind;
    use larder_odf::Position;
    use larder_odf::Selection;
    use larder_odf::TextProperties;
    use leptos::prelude;
    use leptos::prelude::GetUntracked;
    use leptos::prelude::RwSignal;
    use leptos::prelude::Set;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::closure::Closure;

    use super::Command;
    use super::MAX_PASTE;
    use super::MAX_PASTE_LINES;
    use super::RETRY_DELAY;
    use super::SAVE_DELAY;
    use super::SAVE_TIMEOUT;
    use super::SaveState;
    use super::TableSize;
    use super::Tools;
    use crate::format;

    thread_local! {
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
        /// Counts starts and stops, so a load that finishes after its page
        /// has gone is dropped.
        static GENERATION: RefCell<u64> = const { RefCell::new(0) };
        /// Saves under way, of any document: one starting waits for
        /// them, so it opens what they save, not the version before.
        static SAVES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Counts a save while it lasts: a document opening waits for it.
    pub(crate) struct Saving;

    impl Saving {
        /// Counts a save from now until this is dropped.
        pub(crate) fn start() -> Self {
            SAVES.with(|saves| saves.set(saves.get().saturating_add(1)));
            Self
        }
    }

    impl Drop for Saving {
        fn drop(&mut self) {
            SAVES.with(|saves| saves.set(saves.get().saturating_sub(1)));
        }
    }

    /// One open document.
    struct Session {
        editor: Editor,
        article: web_sys::HtmlElement,
        library: String,
        path: String,
        /// For a document of an encrypted library: how it is sealed.
        sealed: Option<Sealed>,
        /// The version saves go over.
        base: i64,
        /// The selection as last seen, or as the last edit left it.
        selection: Selection,
        /// Formatting chosen at a caret, for what is typed next.
        pending: Option<TextProperties>,
        /// The paragraph an input method is composing in.
        composing: Option<usize>,
        /// Edits made, and how many of them the last good save held.
        edits: u64,
        saved_edits: u64,
        /// While a save is on its way: the edits it holds.
        saving: Option<u64>,
        /// Whether a copy is being saved.
        copying: bool,
        /// Set when the page goes while a save is on its way: what to save
        /// after it.
        after_save: Rc<RefCell<Option<Vec<u8>>>>,
        /// How many paragraphs the page draws, as last drawn: covered table
        /// cells' aren't.
        drawn: u32,
        state: RwSignal<SaveState>,
        tools: RwSignal<Tools>,
        timer: Option<Timer>,
        on_selection: Closure<dyn FnMut()>,
        /// The `blob:` URLs of pictures added, given back when the session
        /// ends.
        picture_urls: Vec<String>,
    }

    /// A save waiting to start.
    struct Timer {
        handle: i32,
        /// Kept alive until the timer fires or is cleared.
        _callback: Closure<dyn FnMut()>,
    }

    /// What the page draws again after an edit.
    enum Redraw {
        /// These paragraphs; their number didn't change.
        Paragraphs(std::ops::RangeInclusive<usize>),
        /// The whole page.
        Page,
    }

    /// Which way a deletion goes from a caret.
    #[derive(Clone, Copy)]
    enum Direction {
        Backward,
        Forward,
    }

    /// How a document of an encrypted library is sealed (D-086).
    #[derive(Clone)]
    pub(crate) struct Sealed {
        /// The library's keys.
        pub(crate) keys: Rc<larder_crypto::LibraryKeys>,
        /// Where the document is, for naming copies.
        pub(crate) place: super::SealedPlace,
    }

    impl Sealed {
        /// The sealing of a document at `place` of `library`; `None` if
        /// the library is locked in this browser.
        pub(crate) fn of(library: &str, place: super::SealedPlace) -> Option<Self> {
            crate::encryption::library_keys(library).map(|keys| Self {
                keys: Rc::new(keys),
                place,
            })
        }
    }

    /// Whether a save of any document is under way: one opening waits,
    /// so it opens what is being saved.
    pub(crate) fn saves_under_way() -> bool {
        SAVES.with(std::cell::Cell::get) > 0
    }

    /// Shows the document's pictures from `blob:` URLs of their bytes,
    /// which the editor has decrypted: the URLs, to give back.
    pub(super) fn show_pictures_here(editor: &mut Editor) -> Vec<String> {
        let document = editor.document();
        let mut urls = Vec::new();
        for entry in document.package().entries() {
            if !larder_odf::is_picture_part(&entry.path) {
                continue;
            }
            let Some(media_type) = larder_odf::picture_type(&entry.data) else {
                continue;
            };
            let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(entry.data.as_slice()));
            let options = web_sys::BlobPropertyBag::new();
            options.set_type(media_type);
            let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
            else {
                continue;
            };
            if let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) {
                editor.show_local_picture(&entry.path, &url);
                urls.push(url);
            }
        }
        urls
    }

    /// Gives back `blob:` URLs no longer shown.
    pub(super) fn revoke(urls: &[String]) {
        for url in urls {
            // A URL that was made can be given back; nothing to do if not.
            let _ = web_sys::Url::revoke_object_url(url);
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // Removing a listener that was added can't fail; if adding it
            // failed, there is nothing to remove.
            let _ = prelude::document().remove_event_listener_with_callback(
                "selectionchange",
                self.on_selection.as_ref().unchecked_ref(),
            );
            self.clear_timer();
            for url in &self.picture_urls {
                // A URL that was made can be given back; nothing to do if
                // not.
                let _ = web_sys::Url::revoke_object_url(url);
            }
        }
    }

    /// Runs `change` on the open session. Not re-entrant: a call from
    /// inside another (an event the browser fires while one is handled)
    /// does nothing.
    fn with_session<R>(change: impl FnOnce(&mut Session) -> R) -> Option<R> {
        SESSION.with(|session| {
            let mut session = session.try_borrow_mut().ok()?;
            session.as_mut().map(change)
        })
    }

    /// Like [`with_session`], if the session is still the one of
    /// generation `started`.
    fn with_session_of<R>(started: u64, change: impl FnOnce(&mut Session) -> R) -> Option<R> {
        if generation() != started {
            return None;
        }
        with_session(change)
    }

    fn generation() -> u64 {
        GENERATION.with(|generation| *generation.borrow())
    }

    fn next_generation() -> u64 {
        GENERATION.with(|generation| {
            let mut generation = generation.borrow_mut();
            *generation += 1;
            *generation
        })
    }

    /// Opens the document for editing in `article`.
    pub(super) fn start(
        article: web_sys::HtmlElement,
        library: String,
        path: String,
        version: i64,
        sealed: Option<super::SealedPlace>,
        state: RwSignal<SaveState>,
        tools: RwSignal<Tools>,
    ) {
        let started = next_generation();
        leptos::task::spawn_local(async move {
            // The page closed a moment ago may still be saving this
            // document.
            while saves_under_way() {
                crate::encryption::yield_to_browser().await;
                if generation() != started {
                    return;
                }
            }
            let unshown = if sealed.is_some() {
                "This document can't be shown here. Download it to open it elsewhere."
            } else {
                "This document can be read here, but not edited."
            };
            let sealed = match sealed {
                Some(place) => match Sealed::of(&library, place) {
                    Some(sealed) => Some(sealed),
                    None => {
                        state.set(SaveState::Unavailable("The library is locked.".to_owned()));
                        return;
                    }
                },
                None => None,
            };
            let opened = match &sealed {
                Some(sealed) => crate::sealed_files::open_bytes(
                    &library,
                    &path,
                    &sealed.keys,
                    larder_odf::MAX_DOCUMENT_BYTES,
                )
                .await
                .map(|file| (file.bytes, file.version)),
                None => fetch_version(&library, &path, version)
                    .await
                    .map(|bytes| (bytes, version)),
            };
            let (bytes, version) = match opened {
                Ok(opened) => opened,
                Err(message) => {
                    state.set(SaveState::Unavailable(message));
                    return;
                }
            };
            let mut picture_urls = Vec::new();
            let editor = match Editor::open(&bytes, &Limits::default()) {
                Ok(mut editor) => {
                    if sealed.is_some() {
                        // The server can't read them: they show from
                        // here, decrypted with the document.
                        picture_urls = show_pictures_here(&mut editor);
                    } else {
                        // Pictures load from the version opened: those
                        // it keeps are the same in every later one
                        // (D-081).
                        editor.set_picture_links(larder_odf::PictureLinks {
                            base: Some(format::picture_base(&library, &path, version)),
                            local: std::collections::HashMap::new(),
                        });
                    }
                    if editor.html().is_none() {
                        revoke(&picture_urls);
                        state.set(SaveState::Unavailable(unshown.to_owned()));
                        return;
                    }
                    editor
                }
                Err(_) => {
                    state.set(SaveState::Unavailable(unshown.to_owned()));
                    return;
                }
            };
            if generation() != started {
                revoke(&picture_urls);
                return;
            }
            let on_selection: Closure<dyn FnMut()> = Closure::new(selection_changed);
            if prelude::document()
                .add_event_listener_with_callback(
                    "selectionchange",
                    on_selection.as_ref().unchecked_ref(),
                )
                .is_err()
            {
                state.set(SaveState::Unavailable(
                    "This document can't be edited in this browser.".to_owned(),
                ));
                revoke(&picture_urls);
                return;
            }
            // The page as the model draws it, so offsets match exactly.
            if let Some(html) = editor.html() {
                article.set_inner_html(&html);
            }
            article.set_content_editable("true");
            let drawn = drawn_paragraphs(&article);
            SESSION.with(|session| {
                *session.borrow_mut() = Some(Session {
                    editor,
                    article,
                    library,
                    path,
                    sealed,
                    base: version,
                    selection: Selection::default(),
                    pending: None,
                    composing: None,
                    edits: 0,
                    saved_edits: 0,
                    saving: None,
                    copying: false,
                    after_save: Rc::default(),
                    drawn,
                    state,
                    tools,
                    timer: None,
                    on_selection,
                    picture_urls,
                });
            });
            state.set(SaveState::Saved);
            with_session(Session::refresh_tools);
        });
    }

    /// Closes the document: the page is going. Edits not yet saved are
    /// saved now.
    pub(super) fn stop() {
        let leaving = with_session(|session| {
            if session.edits == session.saved_edits {
                return Leaving::Saved;
            }
            if session.state.get_untracked() == SaveState::Conflict {
                return if session.copying {
                    Leaving::Saved
                } else {
                    Leaving::Conflict
                };
            }
            if let Some(saving) = session.saving {
                // Edits made since: saved after the save on its way, over
                // what it makes.
                if saving != session.edits
                    && let Ok(bytes) = session.editor.to_bytes()
                {
                    *session.after_save.borrow_mut() = Some(bytes);
                }
                return Leaving::Saved;
            }
            Leaving::Unsaved
        });
        match leaving {
            // Someone else's version is newer: the edits go to a copy.
            Some(Leaving::Conflict) => keep_copy(Opening::Stay),
            Some(Leaving::Unsaved) => save(),
            Some(Leaving::Saved) | None => {}
        }
        next_generation();
        // The saves hold what they need; the session can go.
        SESSION.with(|session| session.borrow_mut().take());
    }

    /// What leaving the page does with the edits.
    enum Leaving {
        Saved,
        Unsaved,
        Conflict,
    }

    /// Where the browser goes once a copy is saved.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Opening {
        /// To the copy.
        Copy,
        /// Nowhere: the page is going anyway.
        Stay,
    }

    pub(super) fn run(command: Command) {
        with_session(|session| {
            // Drawing from the model now would drop what an input method
            // is composing.
            if session.composing.is_none() {
                session.command(command);
            }
        });
    }

    pub(super) fn before_input(event: web_sys::InputEvent) {
        let kind = event.input_type();
        // An input method's text is the browser's until it is done
        // (`composition_end`); those events can't be cancelled anyway.
        if event.is_composing() || kind.contains("Composition") {
            return;
        }
        // Some input (an Android keyboard's) can't be stopped: the browser
        // makes it, and `input` reads it back.
        if !event.cancelable() {
            return;
        }
        event.prevent_default();
        with_session(|session| {
            session.end_lost_composition();
            session.input(&event, &kind);
        });
    }

    /// Input the editor didn't cancel: an input method's, or a kind it
    /// doesn't know. The page is read back into the model.
    pub(super) fn input(event: web_sys::Event) {
        let composing = event
            .dyn_ref::<web_sys::InputEvent>()
            .is_some_and(web_sys::InputEvent::is_composing);
        if composing {
            return;
        }
        with_session(|session| {
            if session.composing.is_none() {
                let at = session.dom_selection().unwrap_or(session.selection);
                session.read_back(at.focus.paragraph);
            }
        });
    }

    pub(super) fn composition_start(_: web_sys::CompositionEvent) {
        with_session(|session| {
            let mut selection = session.dom_selection().unwrap_or(session.selection);
            let (start, end) = selection.ordered();
            if start.paragraph != end.paragraph {
                // Composing over paragraphs: the model takes the selection
                // out first, so the browser only changes one paragraph.
                let at = session.editor.delete(selection, ChangeKind::Other);
                selection = Selection::caret(at);
                session.edited(Redraw::Page, selection);
            }
            session.composing = Some(selection.focus.paragraph);
        });
    }

    pub(super) fn composition_end(_: web_sys::CompositionEvent) {
        with_session(|session| {
            if let Some(paragraph) = session.composing.take() {
                session.read_back(paragraph);
            }
        });
    }

    pub(super) fn key_down(event: web_sys::KeyboardEvent) {
        if event.is_composing() {
            return;
        }
        with_session(Session::end_lost_composition);
        let control = event.ctrl_key() || event.meta_key();
        let shift = event.shift_key();
        let key = event.key();
        let command = match (control, shift, event.alt_key(), key.as_str()) {
            (true, false, false, "b" | "B") => Some(Command::Bold),
            (true, false, false, "i" | "I") => Some(Command::Italic),
            (true, false, false, "u" | "U") => Some(Command::Underline),
            (false, true, true, "%" | "5") => Some(Command::Strikethrough),
            (true, false, false, "z" | "Z") => Some(Command::Undo),
            (true, true, false, "z" | "Z") | (true, false, false, "y" | "Y") => Some(Command::Redo),
            (true, false, false, "k" | "K") => Some(Command::Link),
            (true, false, false, "s" | "S") => Some(Command::Save),
            (true, false, false, "\\") => Some(Command::ClearFormat),
            (true, true, false, "&" | "7") => Some(Command::List(ListKind::Numbered)),
            (true, true, false, "*" | "8") => Some(Command::List(ListKind::Bulleted)),
            (true, true, false, "l" | "L") => Some(Command::Align(Align::Left)),
            (true, true, false, "e" | "E") => Some(Command::Align(Align::Center)),
            (true, true, false, "r" | "R") => Some(Command::Align(Align::Right)),
            (true, true, false, "j" | "J") => Some(Command::Align(Align::Justify)),
            (true, false, true, digit @ ("0" | "1" | "2" | "3" | "4" | "5" | "6")) => Some(
                Command::Kind(match digit.parse::<u8>().unwrap_or_default() {
                    0 => ParagraphKind::Normal,
                    level => ParagraphKind::Heading(level),
                }),
            ),
            (false, _, false, "Tab") => {
                // Only while editing: a read-only page lets Tab move on.
                if with_session(|session| session.tab(shift)).is_some() {
                    event.prevent_default();
                }
                return;
            }
            _ => None,
        };
        if let Some(command) = command {
            event.prevent_default();
            run(command);
        }
    }

    /// Pastes what the clipboard holds (D-083): formatted text from its
    /// HTML, or else its plain text, lines as paragraphs; a picture file
    /// alone (a screenshot) as a picture.
    pub(super) fn paste(event: web_sys::ClipboardEvent) {
        event.prevent_default();
        let Some(data) = event.clipboard_data() else {
            return;
        };
        // An absent kind reads as empty.
        let text = data.get_data("text/plain").unwrap_or_default();
        let html = data.get_data("text/html").unwrap_or_default();
        // A clipboard of only a picture (a screenshot, or an image copied
        // from a page, whose HTML holds nothing else) pastes the picture.
        let picture = || data.files().and_then(|files| files.get(0));
        if text.len() > MAX_PASTE || text.lines().count() > MAX_PASTE_LINES {
            // An alert can't fail in a way worth handling.
            let _ = prelude::window().alert_with_message(
                "That is too much text to paste at once (at most 1 MiB, or 10,000 lines).",
            );
            return;
        }
        // HTML much larger than its text (pictures written into it, Word's
        // style sheets) is left for the plain text.
        let parsed = (!html.is_empty() && html.len() <= MAX_PASTE.saturating_mul(4))
            .then(|| parse_html(&html))
            .flatten();
        let cut_short = parsed.as_ref().is_some_and(|(_, complete)| !complete);
        let pasted = parsed
            .map(|(body, _)| larder_odf::pasted_paragraphs(&body))
            .filter(|paragraphs| {
                paragraphs
                    .iter()
                    .any(|paragraph| !paragraph.runs.is_empty())
            });
        match pasted {
            Some(paragraphs) => {
                with_session(|session| session.paste_formatted(&paragraphs));
            }
            None if !text.is_empty() => {
                with_session(|session| session.paste_text(&text));
            }
            None => {
                if let Some(file) = picture() {
                    leptos::task::spawn_local(insert_picture(generation(), file));
                }
                return;
            }
        }
        if cut_short {
            // An alert can't fail in a way worth handling.
            let _ = prelude::window()
                .alert_with_message("Only the start of that was pasted: it was too large.");
        }
    }

    /// The body of `html`, parsed by the browser (no script runs, nothing
    /// loads), as nodes the paste cleaner reads; and whether all of it fit
    /// in [`MAX_PASTE_NODES`].
    fn parse_html(html: &str) -> Option<(larder_odf::PasteNode, bool)> {
        let parser = web_sys::DomParser::new().ok()?;
        let document = parser
            .parse_from_string(html, web_sys::SupportedType::TextHtml)
            .ok()?;
        let body = document.body()?;
        let mut budget = MAX_PASTE_NODES;
        let node = paste_node(&body, 0, &mut budget)?;
        Some((node, budget > 0))
    }

    /// The most nodes of pasted HTML read.
    const MAX_PASTE_NODES: usize = 200_000;

    /// `node` and what it holds, within `budget` nodes and
    /// [`larder_odf::MAX_PASTE_DEPTH`] levels. Comments and the like are
    /// left out.
    fn paste_node(
        node: &web_sys::Node,
        depth: usize,
        budget: &mut usize,
    ) -> Option<larder_odf::PasteNode> {
        if depth > larder_odf::MAX_PASTE_DEPTH || *budget == 0 {
            return None;
        }
        *budget -= 1;
        match node.node_type() {
            web_sys::Node::TEXT_NODE => Some(larder_odf::PasteNode::Text(
                node.text_content().unwrap_or_default(),
            )),
            web_sys::Node::ELEMENT_NODE => {
                let element: &web_sys::Element = node.unchecked_ref();
                // Only what the cleaner reads.
                let attributes = ["href", "style", "align", "color", "face", "class"]
                    .into_iter()
                    .filter_map(|name| Some((name.to_owned(), element.get_attribute(name)?)))
                    .collect();
                let list = node.child_nodes();
                let children = (0..list.length())
                    .filter_map(|index| list.item(index))
                    .filter_map(|child| paste_node(&child, depth + 1, budget))
                    .collect();
                Some(larder_odf::PasteNode::Element {
                    name: element.local_name().to_ascii_lowercase(),
                    attributes,
                    children,
                })
            }
            _ => None,
        }
    }

    fn selection_changed() {
        with_session(|session| {
            if session.composing.is_some() {
                return;
            }
            if let Some(selection) = session.dom_selection()
                && selection != session.selection
            {
                // The caret moved by itself: typing starts a new undo step,
                // and a format chosen at the old caret is forgotten.
                session.selection = selection;
                session.editor.break_undo();
                session.pending = None;
                session.refresh_tools();
            }
        });
    }

    /// Saves now, over the version opened.
    pub(super) fn save() {
        let started = generation();
        let Some((bytes, library, path, sealed, base, edits, after_save)) =
            with_session(|session| {
                if session.saving.is_some() || session.state.get_untracked() == SaveState::Conflict
                {
                    return None;
                }
                session.clear_timer();
                let Ok(bytes) = session.editor.to_bytes() else {
                    session.state.set(SaveState::Failed(
                        "This document could not be saved: it has grown past what Larder opens, \
                     or could not be written back. Undo the last change."
                            .to_owned(),
                    ));
                    return None;
                };
                session.saving = Some(session.edits);
                session.state.set(SaveState::Saving);
                Some((
                    bytes,
                    session.library.clone(),
                    session.path.clone(),
                    session.sealed.clone(),
                    session.base,
                    session.edits,
                    Rc::clone(&session.after_save),
                ))
            })
            .flatten()
        else {
            return;
        };
        leptos::task::spawn_local(async move {
            // Counted throughout, retries and copies after the page went
            // included.
            let _saving = Saving::start();
            let sealed = sealed.as_ref();
            let outcome = put(&library, &path, sealed, &bytes, Some(base)).await;
            if generation() != started {
                // The page went meanwhile, perhaps with edits made since:
                // they are saved now. Nobody is left to tell of a failure.
                let later = after_save.borrow_mut().take();
                match outcome {
                    Ok(version) => {
                        if let Some(later) = later {
                            let _ = put(&library, &path, sealed, &later, Some(version)).await;
                        }
                    }
                    // Someone else's version is newer: the edits go to a
                    // copy.
                    Err(Put::Conflict) => {
                        let last = later.as_deref().unwrap_or(&bytes);
                        if let Some(copy) = copy_path(&library, &path, sealed).await {
                            let _ = put(&library, &copy, sealed, last, None).await;
                        }
                    }
                    // One more try.
                    Err(Put::Failed(_)) => {
                        let last = later.as_deref().unwrap_or(&bytes);
                        let _ = put(&library, &path, sealed, last, Some(base)).await;
                    }
                }
                return;
            }
            with_session_of(started, |session| {
                session.saving = None;
                match outcome {
                    Ok(version) => {
                        session.base = version;
                        session.saved_edits = edits;
                        if session.edits == edits {
                            session.editor.mark_saved();
                            session.state.set(SaveState::Saved);
                        } else {
                            session.state.set(SaveState::Unsaved);
                            session.schedule(SAVE_DELAY);
                        }
                    }
                    Err(Put::Conflict) => session.state.set(SaveState::Conflict),
                    Err(Put::Failed(message)) => {
                        session.state.set(SaveState::Failed(message));
                        session.schedule(RETRY_DELAY);
                    }
                }
            });
        });
    }

    /// Saves the document as a copy beside it, and opens the copy (or,
    /// for [`Opening::Stay`], stays).
    pub(super) fn keep_copy(opening: Opening) {
        let started = generation();
        let Some((bytes, library, path, sealed)) = with_session(|session| {
            if session.copying {
                return None;
            }
            let bytes = session.editor.to_bytes().ok()?;
            session.copying = true;
            Some((
                bytes,
                session.library.clone(),
                session.path.clone(),
                session.sealed.clone(),
            ))
        })
        .flatten() else {
            return;
        };
        leptos::task::spawn_local(async move {
            // Counted while the copy is named and saved.
            let _saving = Saving::start();
            let sealed = sealed.as_ref();
            let copy = copy_path(&library, &path, sealed).await;
            let saved = match &copy {
                Some(copy) => put(&library, copy, sealed, &bytes, None).await.is_ok(),
                None => false,
            };
            if opening == Opening::Stay {
                return;
            }
            if !saved {
                // Still in conflict: the buttons stay to try again.
                if with_session_of(started, |session| session.copying = false).is_some() {
                    // An alert can't fail in a way worth handling.
                    let _ = prelude::window()
                        .alert_with_message("Your copy could not be saved. Please try again.");
                }
                return;
            }
            let opened = with_session_of(started, |session| {
                session.saved_edits = session.edits;
                // The copy opens next: this page takes no more changes,
                // which would go to the document left behind.
                session.article.set_content_editable("false");
                session.state.set(SaveState::Loading);
            });
            if opened.is_some() {
                match (sealed, copy) {
                    (None, Some(copy)) => {
                        crate::navigation::go(&format::file_href(&library, &copy));
                    }
                    // An encrypted library's folder lists the copy. If the
                    // browser refuses, the copy is saved anyway.
                    _ => {
                        let _ = prelude::window().location().reload();
                    }
                }
            }
        });
    }

    /// Reloads the page, dropping the edits: the newer version shows.
    pub(super) fn reload() {
        with_session(|session| {
            session.saved_edits = session.edits;
            session.state.set(SaveState::Saved);
        });
        // If the browser refuses, the page stays as it is.
        let _ = prelude::window().location().reload();
    }

    impl Session {
        /// Ends a composition whose end the editor missed (it came while
        /// another handler ran): what it typed is read back.
        fn end_lost_composition(&mut self) {
            if let Some(paragraph) = self.composing.take() {
                self.read_back(paragraph);
            }
        }

        /// The selection in the page, as positions, if it is in the page.
        fn dom_selection(&self) -> Option<Selection> {
            let selection = prelude::window().get_selection().ok()??;
            let anchor = self.position_of(&selection.anchor_node()?, selection.anchor_offset())?;
            let focus = self.position_of(&selection.focus_node()?, selection.focus_offset())?;
            Some(Selection { anchor, focus })
        }

        /// The selection an edit acts on: the page's, or the last known.
        fn current(&self) -> Selection {
            self.dom_selection().unwrap_or(self.selection)
        }

        fn position_of(&self, node: &web_sys::Node, offset: u32) -> Option<Position> {
            if !self.article.contains(Some(node)) {
                return None;
            }
            match paragraph_of(node) {
                Some((element, index)) => {
                    let mut count = 0;
                    units_before(element.unchecked_ref(), node, offset, &mut count);
                    let offset = usize::try_from(count).unwrap_or(usize::MAX);
                    Some(self.editor.clamp(Position::new(index, offset)))
                }
                None => Some(self.nearest_paragraph(node, offset)),
            }
        }

        /// For a point between blocks (`offset` children into `node`): the
        /// start of the first paragraph after it, or the end of the last
        /// one before it.
        fn nearest_paragraph(&self, node: &web_sys::Node, offset: u32) -> Position {
            use web_sys::Node;

            let point = node.child_nodes().item(offset);
            let paragraphs = self.article.query_selector_all("[data-p]").ok();
            let count = paragraphs.as_ref().map_or(0, web_sys::NodeList::length);
            let mut before = None;
            for item in 0..count {
                let Some(paragraph) = paragraphs.as_ref().and_then(|list| list.item(item)) else {
                    continue;
                };
                let Some((_, index)) = paragraph_of(&paragraph) else {
                    continue;
                };
                let after = match &point {
                    // At a child: it, and what follows it (its own
                    // paragraphs included), come after the point.
                    Some(point) => {
                        paragraph.is_same_node(Some(point))
                            || point.compare_document_position(&paragraph)
                                & Node::DOCUMENT_POSITION_FOLLOWING
                                != 0
                    }
                    // At the end of `node`: only what follows it, not what
                    // it holds.
                    None => {
                        let relation = node.compare_document_position(&paragraph);
                        relation & Node::DOCUMENT_POSITION_FOLLOWING != 0
                            && relation & Node::DOCUMENT_POSITION_CONTAINED_BY == 0
                    }
                };
                if after {
                    return Position::new(index, 0);
                }
                before = Some(index);
            }
            let last = before.unwrap_or_else(|| self.editor.paragraph_count().saturating_sub(1));
            Position::new(last, self.editor.paragraph_len(last))
        }

        /// Puts the page's selection at `selection`.
        fn show_selection(&self, selection: Selection) {
            let (Some((anchor, anchor_offset)), Some((focus, focus_offset))) = (
                self.point_of(selection.anchor),
                self.point_of(selection.focus),
            ) else {
                return;
            };
            if let Ok(Some(dom)) = prelude::window().get_selection() {
                // The points are in the page, so the browser takes them;
                // if not, the selection stays where it was.
                let _ = dom.set_base_and_extent(&anchor, anchor_offset, &focus, focus_offset);
            }
        }

        fn point_of(&self, position: Position) -> Option<(web_sys::Node, u32)> {
            let paragraph = self
                .article
                .query_selector(&format!("[data-p=\"{}\"]", position.paragraph))
                .ok()??;
            let mut left = u32::try_from(position.offset).unwrap_or(u32::MAX);
            Some(
                point_in(paragraph.unchecked_ref(), &mut left).unwrap_or_else(|| {
                    let node: &web_sys::Node = paragraph.unchecked_ref();
                    (node.clone(), node.child_nodes().length())
                }),
            )
        }

        /// After an edit: draws again what `redraw` says, shows
        /// `selection`, and counts the edit for saving.
        fn edited(&mut self, redraw: Redraw, selection: Selection) {
            match redraw {
                Redraw::Paragraphs(range) => {
                    for index in range {
                        self.draw_paragraph(index);
                    }
                }
                Redraw::Page => self.draw_page(),
            }
            self.selection = selection;
            self.show_selection(selection);
            self.edits += 1;
            if self.state.get_untracked() != SaveState::Conflict {
                self.state.set(SaveState::Unsaved);
                self.schedule(SAVE_DELAY);
            }
            self.refresh_tools();
        }

        fn draw_paragraph(&mut self, index: usize) {
            let (Some(html), Ok(Some(element))) = (
                self.editor.paragraph_html(index),
                self.article
                    .query_selector(&format!("[data-p=\"{index}\"]")),
            ) else {
                self.draw_page();
                return;
            };
            element.set_outer_html(&html);
        }

        fn draw_page(&mut self) {
            match self.editor.html() {
                Some(html) => {
                    self.article.set_inner_html(&html);
                    self.drawn = drawn_paragraphs(&self.article);
                }
                None => self.state.set(SaveState::Failed(
                    "The document is now too large to show. Undo the last change.".to_owned(),
                )),
            }
        }

        fn schedule(&mut self, delay: i32) {
            self.clear_timer();
            let callback: Closure<dyn FnMut()> = Closure::new(save);
            match prelude::window().set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.as_ref().unchecked_ref(),
                delay,
            ) {
                Ok(handle) => {
                    self.timer = Some(Timer {
                        handle,
                        _callback: callback,
                    });
                }
                Err(_) => self.state.set(SaveState::Failed(
                    "Saving could not be started. Copy your changes elsewhere.".to_owned(),
                )),
            }
        }

        fn clear_timer(&mut self) {
            if let Some(timer) = self.timer.take() {
                prelude::window().clear_timeout_with_handle(timer.handle);
            }
        }

        fn refresh_tools(&mut self) {
            let selection = self.selection;
            let mut format = self.editor.format_at(selection);
            if let Some(pending) = &self.pending {
                format.apply(pending);
            }
            let tools = Tools {
                format,
                kind: self.editor.paragraph_kind(selection),
                align: self.editor.align_at(selection),
                list: self.editor.list_at(selection),
                link: self.editor.link_at(selection).is_some(),
                table: self.editor.in_table(selection),
                history: self.editor.history(),
            };
            if self.tools.get_untracked() != tools {
                self.tools.set(tools);
            }
        }

        /// Replays a `beforeinput` the browser was stopped from doing.
        fn input(&mut self, event: &web_sys::InputEvent, kind: &str) {
            let selection = target_range(event)
                .and_then(|range| {
                    Some(Selection {
                        anchor: self.position_of(&range.start.node, range.start.offset)?,
                        focus: self.position_of(&range.end.node, range.end.offset)?,
                    })
                })
                .unwrap_or_else(|| self.current());
            match kind {
                "insertText" | "insertReplacementText" => {
                    let text = event.data().or_else(|| {
                        event
                            .data_transfer()
                            .and_then(|data| data.get_data("text/plain").ok())
                    });
                    if let Some(text) = text {
                        self.type_text(selection, &text);
                    }
                }
                "insertParagraph" => self.enter(selection),
                "insertLineBreak" => self.type_text(selection, "\n"),
                // Dragging text within the page: not done (the drop isn't
                // either), so nothing goes.
                "deleteByDrag" => {}
                kind if kind.starts_with("delete") => {
                    // Characters, words, lines, cuts: the browser's target
                    // range says what.
                    let direction = if kind.contains("Forward") {
                        Direction::Forward
                    } else {
                        Direction::Backward
                    };
                    self.delete(selection, direction);
                }
                "formatBold" => self.command(Command::Bold),
                "formatItalic" => self.command(Command::Italic),
                "formatUnderline" => self.command(Command::Underline),
                "formatStrikeThrough" => self.command(Command::Strikethrough),
                "historyUndo" => self.command(Command::Undo),
                "historyRedo" => self.command(Command::Redo),
                // Drops, pastes (see `paste`) and the rest: not done.
                _ => {}
            }
        }

        fn type_text(&mut self, selection: Selection, text: &str) {
            let (start, end) = selection.ordered();
            let same = start.paragraph == end.paragraph;
            let count = self.editor.paragraph_count();
            let pending = self.pending.take();
            let at = self.editor.insert_text(selection, text, pending.as_ref());
            let redraw = if same && count == self.editor.paragraph_count() {
                Redraw::Paragraphs(at.paragraph..=at.paragraph)
            } else {
                Redraw::Page
            };
            self.edited(redraw, Selection::caret(at));
        }

        fn enter(&mut self, selection: Selection) {
            let at = self.editor.split(selection);
            self.pending = None;
            self.edited(Redraw::Page, Selection::caret(at));
        }

        fn delete(&mut self, selection: Selection, direction: Direction) {
            let selection = match direction {
                _ if !selection.is_caret() => selection,
                Direction::Backward => self.editor.before(selection.focus),
                Direction::Forward => self.editor.after(selection.focus),
            };
            if selection.is_caret() {
                return;
            }
            let (start, end) = selection.ordered();
            let count = self.editor.paragraph_count();
            let kind = if start.paragraph == end.paragraph {
                ChangeKind::Deleting
            } else {
                ChangeKind::Other
            };
            let at = self.editor.delete(selection, kind);
            // Across paragraphs, others may have changed too (emptied
            // table cells).
            let redraw =
                if start.paragraph == end.paragraph && count == self.editor.paragraph_count() {
                    Redraw::Paragraphs(at.paragraph..=at.paragraph)
                } else {
                    Redraw::Page
                };
            self.edited(redraw, Selection::caret(at));
        }

        /// Tab (Shift+Tab with `shift`): indents in a list, else types a
        /// tab.
        fn tab(&mut self, shift: bool) {
            let selection = self.current();
            if self.composing.is_some() {
                return;
            }
            match (self.editor.list_at(selection).is_some(), shift) {
                (true, false) => self.command(Command::Indent),
                (true, true) => self.command(Command::Outdent),
                (false, false) => self.type_text(selection, "\t"),
                (false, true) => {}
            }
        }

        fn paste_formatted(&mut self, paragraphs: &[larder_odf::PastedParagraph]) {
            let selection = self.current();
            let at = self.editor.insert_pasted(selection, paragraphs);
            self.edited(Redraw::Page, Selection::caret(at));
        }

        fn paste_text(&mut self, text: &str) {
            let selection = self.current();
            let normal = text.replace("\r\n", "\n").replace('\r', "\n");
            let at = self.editor.insert_lines(selection, &normal);
            self.edited(Redraw::Page, Selection::caret(at));
        }

        /// Reads paragraph `index` back from the page after the browser
        /// changed it, and replays the change on the model.
        fn read_back(&mut self, index: usize) {
            let element = self
                .article
                .query_selector(&format!("[data-p=\"{index}\"]"))
                .ok()
                .flatten();
            let Some(element) = element.filter(|_| drawn_paragraphs(&self.article) == self.drawn)
            else {
                // The browser joined or split paragraphs, which the model
                // can't follow: its page wins.
                self.draw_page();
                self.show_selection(self.selection);
                return;
            };
            let mut shown = String::new();
            dom_text(element.unchecked_ref(), &mut shown);
            let model = self.editor.paragraph_text(index);
            if shown == model {
                return;
            }
            let caret = self.dom_caret(&element);
            let Some(change) = difference(&model, &shown, caret) else {
                // Objects changed: the model's page wins.
                self.draw_page();
                self.show_selection(self.selection);
                return;
            };
            let pending = self.pending.take();
            let selection = Selection {
                anchor: Position::new(index, change.start),
                focus: Position::new(index, change.end),
            };
            let at = self
                .editor
                .insert_text(selection, &change.text, pending.as_ref());
            self.edited(Redraw::Paragraphs(index..=index), Selection::caret(at));
        }

        /// Where the caret is in `paragraph` as the page now shows it, in
        /// UTF-16 units, if it is there.
        fn dom_caret(&self, paragraph: &web_sys::Element) -> Option<usize> {
            let selection = prelude::window().get_selection().ok()??;
            let node = selection.focus_node()?;
            if !paragraph.contains(Some(&node)) {
                return None;
            }
            let mut count = 0;
            units_before(
                paragraph.unchecked_ref(),
                &node,
                selection.focus_offset(),
                &mut count,
            );
            usize::try_from(count).ok()
        }

        fn command(&mut self, command: Command) {
            let selection = self.current();
            let (start, end) = selection.ordered();
            let touched = || Redraw::Paragraphs(start.paragraph..=end.paragraph);
            match command {
                Command::Undo | Command::Redo => {
                    let restored = if command == Command::Undo {
                        self.editor.undo(selection)
                    } else {
                        self.editor.redo(selection)
                    };
                    if let Some(restored) = restored {
                        self.edited(Redraw::Page, restored);
                    }
                    return;
                }
                Command::Save => {
                    // Not `save()` here: that takes the session this
                    // command holds. The timer runs it straight after.
                    self.schedule(0);
                    return;
                }
                Command::Bold => self.toggle(selection, |p| p.bold, |p, on| p.bold = Some(on)),
                Command::Italic => {
                    self.toggle(selection, |p| p.italic, |p, on| p.italic = Some(on));
                }
                Command::Underline => {
                    self.toggle(selection, |p| p.underline, |p, on| p.underline = Some(on));
                }
                Command::Strikethrough => self.toggle(
                    selection,
                    |p| p.strikethrough,
                    |p, on| p.strikethrough = Some(on),
                ),
                Command::Font(font) => self.set_format(
                    selection,
                    TextProperties {
                        font_family: Some(font),
                        ..TextProperties::default()
                    },
                ),
                Command::Size(size) => self.set_format(
                    selection,
                    TextProperties {
                        font_size: Some(size),
                        ..TextProperties::default()
                    },
                ),
                Command::Color(color) => self.set_format(
                    selection,
                    TextProperties {
                        color: Some(color),
                        ..TextProperties::default()
                    },
                ),
                Command::Highlight(color) => self.set_format(
                    selection,
                    TextProperties {
                        highlight: Some(color.unwrap_or_else(|| "transparent".to_owned())),
                        ..TextProperties::default()
                    },
                ),
                Command::ClearFormat => {
                    self.pending = None;
                    self.editor.clear_format(selection);
                    self.edited(touched(), selection);
                }
                Command::Link => self.link(selection),
                Command::InsertTable(size) => {
                    let Some(size) = size.or_else(ask_table_size) else {
                        return;
                    };
                    let at = self.editor.insert_table(selection, size.rows, size.columns);
                    self.edited(Redraw::Page, Selection::caret(at));
                }
                Command::Table(change) => {
                    if let Some(at) = self.editor.change_table(selection, change) {
                        self.edited(Redraw::Page, Selection::caret(at));
                    }
                }
                Command::Picture => choose_picture(),
                Command::Kind(kind) => {
                    self.editor.set_paragraph_kind(selection, kind);
                    self.edited(touched(), selection);
                }
                Command::Align(align) => {
                    self.editor.set_align(selection, align);
                    self.edited(touched(), selection);
                }
                Command::List(kind) => {
                    self.editor.toggle_list(selection, kind);
                    self.edited(Redraw::Page, selection);
                }
                Command::Indent => {
                    self.editor.indent(selection);
                    self.edited(Redraw::Page, selection);
                }
                Command::Outdent => {
                    self.editor.outdent(selection);
                    self.edited(Redraw::Page, selection);
                }
            }
            // Back to the page after a menu; if it can't take the focus,
            // the next click gives it.
            let _ = self.article.focus();
        }

        fn toggle(
            &mut self,
            selection: Selection,
            get: fn(&TextProperties) -> Option<bool>,
            set: fn(&mut TextProperties, bool),
        ) {
            if selection.is_caret() {
                // For what is typed next.
                let mut format = self.editor.format_at(selection);
                if let Some(pending) = &self.pending {
                    format.apply(pending);
                }
                let mut pending = self.pending.take().unwrap_or_default();
                set(&mut pending, get(&format) != Some(true));
                self.pending = Some(pending);
                self.refresh_tools();
                return;
            }
            let (start, end) = selection.ordered();
            self.editor.toggle(selection, get, set);
            self.edited(
                Redraw::Paragraphs(start.paragraph..=end.paragraph),
                selection,
            );
        }

        fn set_format(&mut self, selection: Selection, change: TextProperties) {
            if selection.is_caret() {
                let mut pending = self.pending.take().unwrap_or_default();
                pending.apply(&change);
                self.pending = Some(pending);
                self.refresh_tools();
                self.show_selection(selection);
                return;
            }
            let (start, end) = selection.ordered();
            self.editor.format(selection, &change);
            self.edited(
                Redraw::Paragraphs(start.paragraph..=end.paragraph),
                selection,
            );
        }

        fn link(&mut self, selection: Selection) {
            if selection.is_caret() {
                return;
            }
            let current = self.editor.link_at(selection).unwrap_or_default();
            let Ok(Some(answer)) = prelude::window().prompt_with_message_and_default(
                "Link to (leave empty for no link):",
                if current.is_empty() {
                    "https://"
                } else {
                    &current
                },
            ) else {
                return;
            };
            let answer = answer.trim();
            let href = (!answer.is_empty() && answer != "https://").then_some(answer);
            if let Some(href) = href
                && !larder_odf::is_safe_link(href)
            {
                // An alert can't fail in a way worth handling.
                let _ = prelude::window()
                    .alert_with_message("Links must start with http://, https:// or mailto:.");
                return;
            }
            let (start, end) = selection.ordered();
            self.editor.set_link(selection, href);
            self.edited(
                Redraw::Paragraphs(start.paragraph..=end.paragraph),
                selection,
            );
        }
    }

    /// The types a picture may be, for the file chooser.
    const PICTURE_TYPES: &str = "image/png,image/jpeg,image/gif,image/webp,image/bmp";

    /// Opens the browser's file chooser for a picture, which goes in at
    /// the selection as it is when the picture has been read.
    fn choose_picture() {
        let Ok(input) = prelude::document().create_element("input") else {
            return;
        };
        let Ok(input) = input.dyn_into::<web_sys::HtmlInputElement>() else {
            return;
        };
        input.set_type("file");
        input.set_accept(PICTURE_TYPES);
        let started = generation();
        let chosen = input.clone();
        // Called once, when a file is chosen; a chooser cancelled never
        // calls it, and the closure is then kept by the page until it
        // goes (a few bytes).
        let on_change = Closure::once_into_js(move || {
            let Some(file) = chosen.files().and_then(|files| files.get(0)) else {
                return;
            };
            leptos::task::spawn_local(insert_picture(started, file));
        });
        input.set_onchange(Some(on_change.unchecked_ref()));
        input.click();
    }

    /// Reads `file` and puts it in the document opened at `started`.
    async fn insert_picture(started: u64, file: web_sys::File) {
        use wasm_bindgen_futures::JsFuture;

        let refused = |message: &str| {
            // An alert can't fail in a way worth handling.
            let _ = prelude::window().alert_with_message(message);
        };
        let too_large = format!(
            "Pictures can be up to {}.",
            format::format_size(i64::try_from(larder_odf::MAX_PICTURE_BYTES).unwrap_or(i64::MAX))
        );
        // Checked before reading: a large file isn't read at all.
        let limit = u32::try_from(larder_odf::MAX_PICTURE_BYTES).unwrap_or(u32::MAX);
        if file.size() > f64::from(limit) {
            refused(&too_large);
            return;
        }
        let Ok(buffer) = JsFuture::from(file.array_buffer()).await else {
            refused("The picture couldn't be read.");
            return;
        };
        let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
        let name = file.name();
        // The file name without its extension, as a title for readers.
        let title = name
            .rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem);
        let outcome = with_session_of(started, |session| {
            let selection = session.current();
            let inserted = session.editor.insert_picture(selection, bytes, title)?;
            // Shown from the chosen file until saved.
            if let Ok(url) = web_sys::Url::create_object_url_with_blob(&file) {
                session.editor.show_local_picture(&inserted.part, &url);
                session.picture_urls.push(url);
            }
            session.edited(Redraw::Page, Selection::caret(inserted.caret));
            Ok(())
        });
        let message = match outcome {
            Some(Err(larder_odf::PictureRefused::TooLarge)) => too_large,
            Some(Err(larder_odf::PictureRefused::NotAPicture)) => {
                "That isn't a PNG, JPEG, GIF, WebP or BMP picture.".to_owned()
            }
            Some(Err(larder_odf::PictureRefused::DocumentFull)) => format!(
                "The document would be larger than {}, the most Larder opens.",
                format::format_size(
                    i64::try_from(larder_odf::MAX_DOCUMENT_BYTES).unwrap_or(i64::MAX)
                )
            ),
            Some(Err(larder_odf::PictureRefused::Unwritable)) => {
                "This document can't take pictures.".to_owned()
            }
            Some(Ok(())) | None => return,
        };
        refused(&message);
    }

    /// Asks for a table's rows and columns ("3 x 4").
    fn ask_table_size() -> Option<TableSize> {
        // A prompt that fails, or is cancelled, inserts nothing.
        let answer = prelude::window()
            .prompt_with_message_and_default("Rows × columns:", "3 x 3")
            .ok()??;
        table_size(&answer)
    }

    /// Rows and columns written as "3 x 4" (or with "×" or ","), each 1 to
    /// [`larder_odf::MAX_TABLE_SIDE`].
    pub(super) fn table_size(text: &str) -> Option<TableSize> {
        let (rows, columns) = text.split_once(['x', 'X', '×', ','])?;
        let side = |text: &str| {
            text.trim()
                .parse::<usize>()
                .ok()
                .filter(|side| (1..=larder_odf::MAX_TABLE_SIDE).contains(side))
        };
        Some(TableSize {
            rows: side(rows)?,
            columns: side(columns)?,
        })
    }

    /// The paragraph element holding `node`, and its index.
    fn paragraph_of(node: &web_sys::Node) -> Option<(web_sys::Element, usize)> {
        let element = match node.dyn_ref::<web_sys::Element>() {
            Some(element) => element.clone(),
            None => node.parent_element()?,
        };
        let paragraph = element.closest("[data-p]").ok()??;
        let index = paragraph.get_attribute("data-p")?.parse::<usize>().ok()?;
        Some((paragraph, index))
    }

    /// How many paragraphs `article` draws.
    fn drawn_paragraphs(article: &web_sys::HtmlElement) -> u32 {
        article
            .query_selector_all("[data-p]")
            .map_or(0, |list| list.length())
    }

    /// Whether `node` counts as a whole, not by what is inside it: an
    /// object (`contenteditable="false"`, one unit) or a line break. These
    /// rules match the model's (`run_len` in `larder_odf::editor`) and its
    /// drawing (`render_paragraph`): change them together.
    fn atom(node: &web_sys::Node) -> Option<u32> {
        let element = node.dyn_ref::<web_sys::Element>()?;
        if element.tag_name().eq_ignore_ascii_case("br") {
            // The model's breaks count one. The filler that keeps an empty
            // line open counts none: the model's own (`odt-fill`), and the
            // one a browser puts last in a paragraph it emptied.
            let filler = element.class_list().contains("odt-fill")
                || (element.next_sibling().is_none()
                    && element
                        .parent_element()
                        .is_some_and(|parent| parent.has_attribute("data-p")));
            return Some(u32::from(!filler));
        }
        (element.get_attribute("contenteditable").as_deref() == Some("false")).then_some(1)
    }

    /// The units `node` takes.
    fn units(node: &web_sys::Node) -> u32 {
        if let Some(text) = node.dyn_ref::<web_sys::CharacterData>() {
            return if node.node_type() == web_sys::Node::TEXT_NODE {
                text.length()
            } else {
                0
            };
        }
        if let Some(units) = atom(node) {
            return units;
        }
        let children = node.child_nodes();
        (0..children.length())
            .filter_map(|index| children.item(index))
            .map(|child| units(&child))
            .sum()
    }

    /// Adds to `count` the units inside `current` before the point
    /// (`target`, `offset`); whether the point was found.
    fn units_before(
        current: &web_sys::Node,
        target: &web_sys::Node,
        offset: u32,
        count: &mut u32,
    ) -> bool {
        if current.is_same_node(Some(target)) {
            if current.node_type() == web_sys::Node::TEXT_NODE {
                *count += offset;
            } else if atom(current).is_none() {
                let children = current.child_nodes();
                for index in 0..offset.min(children.length()) {
                    if let Some(child) = children.item(index) {
                        *count += units(&child);
                    }
                }
            }
            return true;
        }
        if atom(current).is_some() {
            if current.contains(Some(target)) {
                // Inside an object: before it.
                return true;
            }
            *count += units(current);
            return false;
        }
        if current.node_type() == web_sys::Node::TEXT_NODE {
            *count += units(current);
            return false;
        }
        let children = current.child_nodes();
        for index in 0..children.length() {
            if let Some(child) = children.item(index)
                && units_before(&child, target, offset, count)
            {
                return true;
            }
        }
        false
    }

    /// The point `left` units into `current`, taking them off `left` as
    /// it goes. Text keeps a point at its end, so typing there takes its
    /// formatting.
    fn point_in(current: &web_sys::Node, left: &mut u32) -> Option<(web_sys::Node, u32)> {
        let children = current.child_nodes();
        for index in 0..children.length() {
            let Some(child) = children.item(index) else {
                continue;
            };
            if child.node_type() == web_sys::Node::TEXT_NODE {
                let length = units(&child);
                if *left <= length {
                    return Some((child, *left));
                }
                *left -= length;
            } else if let Some(units) = atom(&child) {
                if *left == 0 {
                    return Some((current.clone(), index));
                }
                *left = left.saturating_sub(units);
            } else if let Some(point) = point_in(&child, left) {
                return Some(point);
            }
        }
        (*left == 0).then(|| (current.clone(), children.length()))
    }

    /// The paragraph's text as the page shows it, as
    /// [`Editor::paragraph_text`] gives the model's.
    fn dom_text(node: &web_sys::Node, out: &mut String) {
        let children = node.child_nodes();
        for index in 0..children.length() {
            let Some(child) = children.item(index) else {
                continue;
            };
            if child.node_type() == web_sys::Node::TEXT_NODE {
                out.push_str(&child.text_content().unwrap_or_default());
            } else if let Some(units) = atom(&child) {
                let is_break = child
                    .dyn_ref::<web_sys::Element>()
                    .is_some_and(|element| element.tag_name().eq_ignore_ascii_case("br"));
                match (is_break, units) {
                    (true, 1) => out.push('\n'),
                    (false, _) => out.push('\u{fffc}'),
                    (true, _) => {}
                }
            } else {
                dom_text(&child, out);
            }
        }
    }

    /// A change the browser made to a paragraph: the model's range it
    /// replaced, in UTF-16 units, and the text that replaced it.
    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct Change {
        pub(super) start: usize,
        pub(super) end: usize,
        pub(super) text: String,
    }

    /// Where `shown` differs from `model`. With the page's `caret` (UTF-16
    /// units into `shown`), the change is taken to end there, so a letter
    /// typed beside the same letter lands where it was typed. `None` if an
    /// object was added or taken.
    pub(super) fn difference(model: &str, shown: &str, caret: Option<usize>) -> Option<Change> {
        let model: Vec<char> = model.chars().collect();
        let shown: Vec<char> = shown.chars().collect();
        // The caret in characters.
        let caret = caret.and_then(|caret| {
            let mut units = 0;
            let index = shown.iter().take_while(|c| {
                let before = units;
                units += c.len_utf16();
                before < caret
            });
            let count = index.count();
            (units_of(&shown[..count]) == caret).then_some(count)
        });
        // The smallest change; where it could sit in several places (a
        // letter typed beside the same letter), the one ending at the caret.
        let prefix = model.iter().zip(&shown).take_while(|(a, b)| a == b).count();
        let room = model.len().min(shown.len()) - prefix;
        let suffix = model
            .iter()
            .rev()
            .zip(shown.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        // Moved to end at the caret, if it stays the same size: what is
        // around it must still match.
        let end = shown.len() - suffix;
        let (prefix, suffix) = match caret {
            Some(caret) if caret < end && end - caret <= prefix => {
                let shift = end - caret;
                let moved = suffix + shift;
                if model[model.len() - moved..] == shown[shown.len() - moved..] {
                    (prefix - shift, moved)
                } else {
                    (prefix, suffix)
                }
            }
            _ => (prefix, suffix),
        };
        let removed = &model[prefix..model.len() - suffix];
        let inserted = &shown[prefix..shown.len() - suffix];
        if removed.contains(&'\u{fffc}') || inserted.contains(&'\u{fffc}') {
            return None;
        }
        let start = units_of(&model[..prefix]);
        Some(Change {
            start,
            end: start + units_of(removed),
            text: inserted.iter().collect(),
        })
    }

    fn units_of(chars: &[char]) -> usize {
        chars.iter().map(|c| c.len_utf16()).sum()
    }

    /// A point in the page.
    struct Point {
        node: web_sys::Node,
        offset: u32,
    }

    /// What the browser would change.
    struct Range {
        start: Point,
        end: Point,
    }

    /// The first target range of `event`.
    fn target_range(event: &web_sys::InputEvent) -> Option<Range> {
        let range = event
            .get_target_ranges()
            .get(0)
            .dyn_into::<web_sys::StaticRange>()
            .ok()?;
        Some(Range {
            start: Point {
                node: range.start_container(),
                offset: range.start_offset(),
            },
            end: Point {
                node: range.end_container(),
                offset: range.end_offset(),
            },
        })
    }

    /// Where a copy of the document at `path` goes: beside it, named with
    /// " (my copy <date and time>)" before its extension. In an encrypted
    /// library the name is sealed and kept first. `None` if it can't be.
    pub(crate) async fn copy_path(
        library: &str,
        path: &str,
        sealed: Option<&Sealed>,
    ) -> Option<String> {
        let stamp = stamp(&js_sys::Date::new_0());
        let Some(sealed) = sealed else {
            return Some(copy_name(path, &stamp));
        };
        let name = copy_name(&sealed.place.name, &stamp);
        let (hash, sealed_name) = crate::encryption::seal_new_name(&sealed.keys, &name);
        crate::encryption::keep_sealed_names(library.to_owned(), format!("{hash}:{sealed_name}\n"))
            .await
            .ok()?;
        let folder = sealed.place.folder.trim_end_matches('/');
        Some(format!("{folder}/{hash}"))
    }

    /// The date and time `now` as a copy's name shows it.
    pub(crate) fn stamp(now: &js_sys::Date) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
            now.get_full_year(),
            now.get_month() + 1,
            now.get_date(),
            now.get_hours(),
            now.get_minutes(),
            now.get_seconds()
        )
    }

    pub(crate) fn copy_name(path: &str, stamp: &str) -> String {
        let (stem, extension) = match path.rsplit_once('.') {
            Some((stem, extension)) if !stem.ends_with('/') && !extension.contains('/') => {
                (stem, format!(".{extension}"))
            }
            _ => (path, String::new()),
        };
        format!("{stem} (my copy {stamp}){extension}")
    }

    /// Why a save didn't go through.
    pub(crate) enum Put {
        /// The file is at another version than the save's base.
        Conflict,
        /// Anything else: what to tell.
        Failed(String),
    }

    fn api(library: &str, what: &str, path: &str) -> String {
        let mut href = format!("/api/v1/libraries/{library}/{what}?path=");
        format::push_query_value(&mut href, path);
        href
    }

    /// The bytes of `version` of the file.
    pub(super) async fn fetch_version(
        library: &str,
        path: &str,
        version: i64,
    ) -> Result<Vec<u8>, String> {
        use wasm_bindgen_futures::JsFuture;

        let failed =
            || "The document could not be opened for editing. Reload to try again.".to_owned();
        let href = format!("{}&version={version}", api(library, "download", path));
        let response = JsFuture::from(prelude::window().fetch_with_str(&href))
            .await
            .map_err(|_| failed())?
            .dyn_into::<web_sys::Response>()
            .map_err(|_| failed())?;
        if !response.ok() {
            return Err(failed());
        }
        let buffer = JsFuture::from(response.array_buffer().map_err(|_| failed())?)
            .await
            .map_err(|_| failed())?;
        Ok(js_sys::Uint8Array::new(&buffer).to_vec())
    }

    /// Saves `bytes` as the file at `path`, over `base` if given, sealed
    /// here for an encrypted library; the new version.
    pub(crate) async fn put(
        library: &str,
        path: &str,
        sealed: Option<&Sealed>,
        bytes: &[u8],
        base: Option<i64>,
    ) -> Result<i64, Put> {
        let _saving = Saving::start();
        let Some(sealed) = sealed else {
            return put_file(library, path, bytes, base).await;
        };
        // Locked in another tab, or logged out: no more saves.
        if crate::encryption::library_keys(library).is_none() {
            return Err(Put::Failed("Not saved: the library is locked.".to_owned()));
        }
        crate::sealed_files::save_bytes(library, path, bytes, &sealed.keys, base)
            .await
            .map_err(|problem| match problem {
                crate::sealed_files::SealedSave::Conflict => Put::Conflict,
                crate::sealed_files::SealedSave::Failed(message) => Put::Failed(message),
            })
    }

    /// Saves `bytes` as the file at `path`, over `base` if given; the new
    /// version.
    pub(crate) async fn put_file(
        library: &str,
        path: &str,
        bytes: &[u8],
        base: Option<i64>,
    ) -> Result<i64, Put> {
        use wasm_bindgen_futures::JsFuture;

        let failed =
            || Put::Failed("Not saved: Larder could not be reached. Trying again…".to_owned());
        let mut href = api(library, "upload", path);
        if let Some(base) = base {
            href.push_str(&format!("&base={base}"));
        }
        let init = web_sys::RequestInit::new();
        init.set_method("PUT");
        // A save that hangs fails, and is tried again.
        init.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(SAVE_TIMEOUT)));
        let body = js_sys::Uint8Array::from(bytes);
        init.set_body(&body);
        let response = JsFuture::from(prelude::window().fetch_with_str_and_init(&href, &init))
            .await
            .map_err(|_| failed())?
            .dyn_into::<web_sys::Response>()
            .map_err(|_| failed())?;
        if response.status() == 412 {
            return Err(Put::Conflict);
        }
        if !response.ok() {
            return Err(Put::Failed(format!(
                "Not saved: the server answered {}. Trying again…",
                response.status()
            )));
        }
        let json = JsFuture::from(response.json().map_err(|_| failed())?)
            .await
            .map_err(|_| failed())?;
        js_sys::Reflect::get(&json, &JsValue::from_str("version"))
            .ok()
            .and_then(|version| {
                version
                    .as_string()
                    .or_else(|| version.as_f64().map(|n| n.to_string()))
            })
            .and_then(|version| version.parse::<i64>().ok())
            .ok_or_else(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::TableSize;
    use super::client::Change;
    use super::client::copy_name;
    use super::client::difference;
    use super::client::table_size;

    fn change(start: usize, end: usize, text: &str) -> Option<Change> {
        Some(Change {
            start,
            end,
            text: text.to_owned(),
        })
    }

    #[test]
    fn differences_are_found_in_utf16_units() {
        assert_eq!(difference("hello", "help me", None), change(3, 5, "p me"));
        assert_eq!(difference("a😀b", "a😀xb", None), change(3, 3, "x"));
        assert_eq!(difference("aaa", "aa", None), change(2, 3, ""));
        assert_eq!(
            difference("a\u{fffc}b", "ab", None),
            None,
            "objects aren't replayed"
        );
    }

    #[test]
    fn a_change_ends_at_the_caret() {
        // "l" typed after "he": the caret is at 3, so the new letter is
        // the second one, not the third.
        assert_eq!(difference("helo", "hello", Some(3)), change(2, 2, "l"));
        assert_eq!(difference("helo", "hello", None), change(3, 3, "l"));
        // A caret the change can't end at is ignored.
        assert_eq!(difference("abc", "xbc", Some(3)), change(0, 1, "x"));
        assert_eq!(difference("a😀", "a😀😀", Some(3)), change(1, 1, "😀"));
    }

    #[test]
    fn table_sizes_are_read() {
        assert_eq!(
            table_size("3 x 4"),
            Some(TableSize {
                rows: 3,
                columns: 4
            })
        );
        assert_eq!(
            table_size("2×2"),
            Some(TableSize {
                rows: 2,
                columns: 2
            })
        );
        assert_eq!(table_size("0 x 4"), None);
        assert_eq!(table_size("3 x 400"), None);
        assert_eq!(table_size("three"), None);
    }

    #[test]
    fn copies_are_named_beside_the_file() {
        assert_eq!(copy_name("/a/Plan.odt", "x"), "/a/Plan (my copy x).odt");
        assert_eq!(copy_name("/a.b/Plan", "x"), "/a.b/Plan (my copy x)");
    }
}
