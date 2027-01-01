//! The spreadsheet editor (16.3a, D-099).
//!
//! The page first shows the server's preview; the browser then opens the
//! file itself (`larder-odf` in WASM) and draws a window of the sheet in
//! its place, moving the window as it scrolls. A cell is changed in the
//! formula bar: typed text is read as LibreOffice reads it, and formulas
//! are worked out again here. Saves go a few seconds after the last
//! change, over the version read (D-075), as the other editors' do.

use larder_odf::Align;
use larder_odf::Bands;
use larder_odf::SortOrder;
use larder_odf::VerticalAlign;
use leptos::prelude::*;

use crate::document_editor::SaveState;
use crate::document_editor::SealedExport;
use crate::document_editor::SealedPlace;
use crate::format::export_href;

/// The spreadsheet at `path` of library `library_id`, editable: `html`
/// is the server's preview of `version`, shown until the file is open.
/// A `sealed` one, of an encrypted library, is read and saved here
/// instead (D-107): `html` and `version` aren't used.
#[component]
pub fn SpreadsheetEditor(
    library_id: String,
    path: String,
    html: String,
    #[prop(optional)] sealed: Option<SealedPlace>,
) -> impl IntoView {
    let state = RwSignal::new(SaveState::Loading);
    let copy_problem = RwSignal::new(None::<String>);
    let cell_problem = RwSignal::new(None::<String>);
    let cell_name = RwSignal::new("A1".to_owned());
    let sheets = RwSignal::new(Vec::<String>::new());
    let shown_sheet = RwSignal::new(0_usize);
    let can_undo = RwSignal::new(false);
    let can_redo = RwSignal::new(false);
    let format = RwSignal::new(larder_odf::CellFormat::default());
    let merged = RwSignal::new(false);
    let others = RwSignal::new(Vec::<(larder_odf::LivePerson, usize)>::new());
    // The sheet whose tab is being renamed.
    let renaming = RwSignal::new(None::<usize>);
    let rename_input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(field) = rename_input.get() {
            // Focusing a field just drawn can't fail.
            let _ = field.focus();
            field.select();
        }
    });
    let sheet_menu = NodeRef::<leptos::html::Details>::new();
    let close_menu = move || {
        if let Some(menu) = sheet_menu.get_untracked() {
            menu.set_open(false);
        }
    };
    let finish_rename = move |at: usize, name: String| {
        if client::rename_sheet(at, &name) {
            renaming.set(None);
        }
    };
    let grid = NodeRef::<leptos::html::Div>::new();
    let input = NodeRef::<leptos::html::Textarea>::new();
    let place = StoredValue::new((library_id, path, sealed));
    Effect::new(move |_| {
        if let (Some(grid), Some(input)) = (grid.get(), input.get()) {
            let (library, path, sealed) = place.get_value();
            client::start(client::Start {
                grid,
                input,
                library,
                path,
                sealed,
                signals: client::Signals {
                    state,
                    copy_problem,
                    cell_problem,
                    cell_name,
                    sheets,
                    shown_sheet,
                    can_undo,
                    can_redo,
                    format,
                    merged,
                    others,
                },
            });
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
    // Copying, cutting and pasting while the grid has the keys.
    let copy = window_event_listener(leptos::ev::copy, client::copy);
    let cut = window_event_listener(leptos::ev::cut, client::cut);
    let paste = window_event_listener(leptos::ev::paste, client::paste);
    let dropped = window_event_listener(leptos::ev::mouseup, move |_| client::mouse_up());
    on_cleanup(move || {
        copy.remove();
        cut.remove();
        paste.remove();
        dropped.remove();
    });
    // Toolbar buttons leave the keys with the grid.
    let keep_focus = |event: web_sys::MouseEvent| event.prevent_default();
    // The saved file is what is shown: no edits wait to be saved.
    let saved_shown = move || {
        matches!(
            state.get(),
            SaveState::Saved | SaveState::Loading | SaveState::Unavailable(_)
        )
    };
    let locked = move || {
        matches!(
            state.get(),
            SaveState::Loading | SaveState::Conflict | SaveState::Unavailable(_)
        )
    };
    view! {
        <p class="editor-status muted" role="status" class:problem=move || {
            matches!(state.get(), SaveState::Conflict | SaveState::Failed(_))
        }>
            {move || state.get().label()}
        </p>
        {move || {
            let others = others.get();
            (!others.is_empty()).then(|| view! {
                <p class="editor-people muted">
                    "Also here: "
                    {others.into_iter().map(|(person, colour)| {
                        let watching = person.access == larder_odf::LiveAccess::Watch;
                        view! {
                            <span class=format!("peer-name peer-{colour}")>
                                {person.name}{watching.then_some(" (viewing)")}
                            </span>
                        }
                    }).collect_view()}
                </p>
            })
        }}
        {move || (state.get() == SaveState::Conflict).then(|| view! {
            <div class="editor-conflict">
                <p>
                    "Someone else saved this file while you were editing it. Your changes "
                    "are still here. Save them as a copy, or reload to see the newer version "
                    "(your changes are then lost)."
                </p>
                {move || copy_problem.get().map(|message| view! { <p class="form-error">{message}</p> })}
                <button type="button" class="button" on:click=move |_| client::keep_copy()>"Save my copy"</button>
                <button type="button" class="button subtle" on:click=move |_| client::reload()>"Reload"</button>
            </div>
        })}
        <div class="sheet-editor">
            <div class="sheet-tools" role="toolbar" aria-label="Spreadsheet">
                <button type="button" class="button subtle" title="Undo (Ctrl+Z)" aria-label="Undo"
                    disabled=move || !can_undo.get() on:mousedown=keep_focus
                    on:click=move |_| client::undo()>"Undo"</button>
                <button type="button" class="button subtle" title="Redo (Ctrl+Y)" aria-label="Redo"
                    disabled=move || !can_redo.get() on:mousedown=keep_focus
                    on:click=move |_| client::redo()>"Redo"</button>
                <button type="button" class="button subtle" title="Fill down (Ctrl+D)" aria-label="Fill down"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::fill(larder_odf::Fill::Down)>"Fill down"</button>
                <button type="button" class="button subtle" title="Fill right (Ctrl+R)" aria-label="Fill right"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::fill(larder_odf::Fill::Right)>"Fill right"</button>
                <span class="tool-gap" aria-hidden="true"></span>
                <button type="button" class="button subtle" title="Insert rows above the selection"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::change_bands(Bands::Rows, client::BandChange::Insert)>"Insert rows"</button>
                <button type="button" class="button subtle" title="Delete the selected rows"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::change_bands(Bands::Rows, client::BandChange::Delete)>"Delete rows"</button>
                <button type="button" class="button subtle" title="Insert columns left of the selection"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::change_bands(Bands::Columns, client::BandChange::Insert)>"Insert columns"</button>
                <button type="button" class="button subtle" title="Delete the selected columns"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::change_bands(Bands::Columns, client::BandChange::Delete)>"Delete columns"</button>
                <span class="tool-gap" aria-hidden="true"></span>
                <button type="button" class="button subtle" title="Sort by the selected column, smallest first"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::sort(SortOrder::Ascending)>"Sort A–Z"</button>
                <button type="button" class="button subtle" title="Sort by the selected column, largest first"
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::sort(SortOrder::Descending)>"Sort Z–A"</button>
            </div>
            <div class="sheet-tools sheet-format" role="toolbar" aria-label="Format">
                <button type="button" class="button subtle format-toggle bold" title="Bold (Ctrl+B)" aria-label="Bold"
                    aria-pressed=move || on(format.get().text.bold).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Bold)>"B"</button>
                <button type="button" class="button subtle format-toggle italic" title="Italic (Ctrl+I)" aria-label="Italic"
                    aria-pressed=move || on(format.get().text.italic).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Italic)>"I"</button>
                <button type="button" class="button subtle format-toggle underline" title="Underline (Ctrl+U)" aria-label="Underline"
                    aria-pressed=move || on(format.get().text.underline).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Underline)>"U"</button>
                <button type="button" class="button subtle format-toggle strike" title="Strikethrough" aria-label="Strikethrough"
                    aria-pressed=move || on(format.get().text.strikethrough).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Strikethrough)>"S"</button>
                <select class="format-size" aria-label="Font size" title="Font size" disabled=locked
                    on:change=move |event| {
                        let size = event_target_value(&event);
                        if !size.is_empty() {
                            client::format(client::FormatChange::Size(size));
                        }
                    }
                    prop:value=move || format.get().text.font_size.unwrap_or_default()>
                    <option value="">"Size"</option>
                    {["8pt", "9pt", "10pt", "11pt", "12pt", "14pt", "16pt", "18pt", "24pt", "36pt"]
                        .into_iter()
                        .map(|size| view! { <option value=size>{size.trim_end_matches("pt")}</option> })
                        .collect_view()}
                </select>
                <label class="format-color" title="Text colour">
                    <span aria-hidden="true">"A"</span>
                    <input type="color" aria-label="Text colour" disabled=locked
                        prop:value=move || format.get().text.color.unwrap_or_else(|| "#000000".to_owned())
                        on:change=move |event| client::format(client::FormatChange::Color(event_target_value(&event)))/>
                </label>
                <label class="format-color" title="Background colour">
                    <span aria-hidden="true">"▦"</span>
                    <input type="color" aria-label="Background colour" disabled=locked
                        prop:value=move || format.get().cell.background
                            .filter(|color| color.starts_with('#'))
                            .unwrap_or_else(|| "#ffffff".to_owned())
                        on:change=move |event| client::format(client::FormatChange::Background(event_target_value(&event)))/>
                </label>
                <span class="tool-gap" aria-hidden="true"></span>
                <button type="button" class="button subtle format-toggle" title="Align left" aria-label="Align left"
                    aria-pressed=move || matches!(format.get().align, Some(Align::Left | Align::Start)).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Align(Align::Left))>"Left"</button>
                <button type="button" class="button subtle format-toggle" title="Centre" aria-label="Centre"
                    aria-pressed=move || (format.get().align == Some(Align::Center)).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Align(Align::Center))>"Centre"</button>
                <button type="button" class="button subtle format-toggle" title="Align right" aria-label="Align right"
                    aria-pressed=move || matches!(format.get().align, Some(Align::Right | Align::End)).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Align(Align::Right))>"Right"</button>
                <select aria-label="Vertical alignment" title="Vertical alignment" disabled=locked
                    on:change=move |event| {
                        let vertical = match event_target_value(&event).as_str() {
                            "top" => Some(VerticalAlign::Top),
                            "middle" => Some(VerticalAlign::Middle),
                            "bottom" => Some(VerticalAlign::Bottom),
                            _ => None,
                        };
                        if let Some(vertical) = vertical {
                            client::format(client::FormatChange::Vertical(vertical));
                        }
                    }
                    prop:value=move || match format.get().cell.vertical {
                        Some(VerticalAlign::Top) => "top",
                        Some(VerticalAlign::Middle) => "middle",
                        Some(VerticalAlign::Bottom) => "bottom",
                        None => "",
                    }>
                    <option value="">"Vertical"</option>
                    <option value="top">"Top"</option>
                    <option value="middle">"Middle"</option>
                    <option value="bottom">"Bottom"</option>
                </select>
                <button type="button" class="button subtle format-toggle" title="Wrap text" aria-label="Wrap text"
                    aria-pressed=move || on(format.get().cell.wrap).to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Wrap)>"Wrap"</button>
                <button type="button" class="button subtle format-toggle" title="Merge the selected cells, or split the selected merge"
                    aria-label="Merge cells" aria-pressed=move || merged.get().to_string()
                    disabled=locked on:mousedown=keep_focus
                    on:click=move |_| client::format(client::FormatChange::Merge)>"Merge"</button>
                <span class="tool-gap" aria-hidden="true"></span>
                <select aria-label="Borders" title="Borders" disabled=locked
                    on:change=move |event| {
                        let choice = match event_target_value(&event).as_str() {
                            "all" => Some(client::BorderChoice::All),
                            "outline" => Some(client::BorderChoice::Outline),
                            "none" => Some(client::BorderChoice::Clear),
                            _ => None,
                        };
                        set_select(&event, "");
                        if let Some(choice) = choice {
                            client::format(client::FormatChange::Borders(choice));
                        }
                    }>
                    <option value="">"Borders"</option>
                    <option value="all">"All borders"</option>
                    <option value="outline">"Outline"</option>
                    <option value="none">"No borders"</option>
                </select>
                <select aria-label="Number format" title="Number format" disabled=locked
                    on:change=move |event| {
                        let choice = client::NumberChoice::named(&event_target_value(&event));
                        set_select(&event, "");
                        if let Some(choice) = choice {
                            client::format(client::FormatChange::Number(choice));
                        }
                    }>
                    <option value="">"Number format"</option>
                    <option value="general">"General"</option>
                    <option value="number">"Number: 1234.50"</option>
                    <option value="thousands">"Number: 1,234.50"</option>
                    <option value="percent">"Percent: 12.50%"</option>
                    <option value="scientific">"Scientific: 1.23E+03"</option>
                    <option value="date">"Date: 2024-03-01"</option>
                    <option value="time">"Time: 14:30:00"</option>
                </select>
            </div>
            <div class="formula-bar">
                <span class="cell-name" aria-label="Selected cell">{move || cell_name.get()}</span>
                // A text area, so a cell's line breaks are kept; Alt+Enter
                // adds one.
                <textarea class="formula-input" node_ref=input rows="1" spellcheck="false"
                    aria-label="Cell contents" autocomplete="off" readonly=locked
                    on:keydown=client::input_key on:input=move |_| client::bar_edited()></textarea>
            </div>
            {move || cell_problem.get().map(|message| view! {
                <p class="form-error cell-problem" role="alert">{message}</p>
            })}
            <div class="sheet-scroll sheet-edit" node_ref=grid tabindex="0" aria-label="Cells"
                on:mousedown=client::grid_mouse_down on:mouseover=client::grid_mouse_over
                on:keydown=client::grid_key
                on:dblclick=move |_| client::edit_cell() on:scroll=move |_| client::scrolled()
                inner_html=html></div>
            <nav class="sheet-tabs" aria-label="Sheets">
                <For each=move || sheets.get().into_iter().enumerate() key=|(at, name)| (*at, name.clone())
                    let:((at, name))>
                    {
                        let shown_name = name.clone();
                        move || if renaming.get() == Some(at) {
                            view! {
                                <input class="sheet-tab renaming" node_ref=rename_input aria-label="Sheet name"
                                    maxlength="255" prop:value=name.clone()
                                    on:keydown=move |event| match event.key().as_str() {
                                        "Enter" => {
                                            event.prevent_default();
                                            finish_rename(at, event_target_value(&event));
                                        }
                                        "Escape" => renaming.set(None),
                                        _ => {}
                                    }
                                    on:blur=move |event| {
                                        // Leaving the field keeps the name if it can
                                        // be one; if not, the page says why.
                                        if renaming.get_untracked() == Some(at) {
                                            client::rename_sheet(at, &event_target_value(&event));
                                            renaming.set(None);
                                        }
                                    }/>
                            }.into_any()
                        } else {
                            view! {
                                <button type="button" class="sheet-tab" class:shown=move || shown_sheet.get() == at
                                    title="Double-click to rename"
                                    on:click=move |_| client::show_sheet(at)
                                    on:dblclick=move |_| {
                                        if !locked() {
                                            renaming.set(Some(at));
                                        }
                                    }>{shown_name.clone()}</button>
                            }.into_any()
                        }
                    }
                </For>
                <button type="button" class="sheet-tab add-sheet" title="Add a sheet" aria-label="Add a sheet"
                    disabled=locked on:click=move |_| client::add_sheet()>"+"</button>
                <details class="sheet-menu" node_ref=sheet_menu>
                    <summary class="sheet-tab" aria-label="Sheet actions">"Sheet ▾"</summary>
                    <div class="sheet-menu-items" role="menu">
                        <button type="button" role="menuitem" disabled=locked
                            on:click=move |_| {
                                close_menu();
                                renaming.set(Some(shown_sheet.get_untracked()));
                            }>"Rename"</button>
                        <button type="button" role="menuitem"
                            disabled=move || locked() || shown_sheet.get() == 0
                            on:click=move |_| {
                                close_menu();
                                let at = shown_sheet.get_untracked();
                                client::move_sheet(at, at.saturating_sub(1));
                            }>"Move left"</button>
                        <button type="button" role="menuitem"
                            disabled=move || { locked() || shown_sheet.get() + 1 >= sheets.get().len() }
                            on:click=move |_| {
                                close_menu();
                                let at = shown_sheet.get_untracked();
                                client::move_sheet(at, at + 1);
                            }>"Move right"</button>
                        <button type="button" role="menuitem"
                            disabled=move || locked() || sheets.get().len() <= 1
                            on:click=move |_| {
                                close_menu();
                                client::delete_sheet(shown_sheet.get_untracked());
                            }>"Delete"</button>
                        // The sheet as last saved, as CSV (D-105): offered
                        // only while that is what is shown, so the sheet's
                        // place is the saved one. An encrypted library's is
                        // converted here (D-107).
                        {move || if place.with_value(|(_, _, sealed)| sealed.is_some()) {
                            view! {
                                <button type="button" role="menuitem"
                                    disabled=move || !saved_shown()
                                    title=move || (!saved_shown()).then_some("Once the last edits are saved")
                                    on:click=move |_| {
                                        close_menu();
                                        let (library, path, sealed) = place.get_value();
                                        let name = sealed.map(|sealed| sealed.name).unwrap_or_default();
                                        let sheet = shown_sheet.get_untracked();
                                        cell_problem.set(None);
                                        leptos::task::spawn_local(async move {
                                            let outcome = crate::document_editor::download_sealed(
                                                &library,
                                                &path,
                                                &name,
                                                SealedExport::Csv(sheet),
                                            )
                                            .await;
                                            // Nothing to tell if the editor closed.
                                            let _ = cell_problem.try_set(outcome.err());
                                        });
                                    }>"Download as CSV"</button>
                            }
                            .into_any()
                        } else {
                            view! {
                                <a role="menuitem" download rel="external"
                                    aria-disabled=move || (!saved_shown()).then_some("true")
                                    title=move || (!saved_shown()).then_some("Once the last edits are saved")
                                    href=move || saved_shown().then(|| {
                                        let (library, path, _) = place.get_value();
                                        format!(
                                            "{}&format=csv&sheet={}",
                                            export_href(&library, &path),
                                            shown_sheet.get()
                                        )
                                    })
                                    on:click=move |_| close_menu()>"Download as CSV"</a>
                            }
                            .into_any()
                        }}
                    </div>
                </details>
            </nav>
        </div>
    }
}

/// Whether a format's switch is on.
fn on(setting: Option<bool>) -> bool {
    setting == Some(true)
}

/// Sets the `<select>` an event came from to `value`.
fn set_select(event: &leptos::ev::Event, value: &str) {
    use wasm_bindgen::JsCast;
    if let Some(select) = event
        .target()
        .and_then(|target| target.dyn_into::<web_sys::HtmlSelectElement>().ok())
    {
        select.set_value(value);
    }
}

/// The page's side, in the browser.
mod client {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use larder_odf::Align;
    use larder_odf::Bands;
    use larder_odf::Borders;
    use larder_odf::CellFormat;
    use larder_odf::CellRange;
    use larder_odf::CellValue;
    use larder_odf::Confirmed;
    use larder_odf::Fill;
    use larder_odf::Limits;
    use larder_odf::LiveAccess;
    use larder_odf::LiveChange;
    use larder_odf::LiveCursor;
    use larder_odf::LiveEnd;
    use larder_odf::LiveOps;
    use larder_odf::LivePerson;
    use larder_odf::LiveRefusal;
    use larder_odf::MAX_COLUMNS;
    use larder_odf::MAX_RANGE_EDIT_CELLS;
    use larder_odf::MAX_ROWS;
    use larder_odf::MAX_WINDOW_COLUMNS;
    use larder_odf::MAX_WINDOW_ROWS;
    use larder_odf::NumberFormat;
    use larder_odf::Pasted;
    use larder_odf::Received;
    use larder_odf::SharedClip;
    use larder_odf::Sheet;
    use larder_odf::SheetError;
    use larder_odf::SheetOp;
    use larder_odf::SheetReplica;
    use larder_odf::SortOrder;
    use larder_odf::Span;
    use larder_odf::Spreadsheet;
    use larder_odf::Step;
    use larder_odf::ToClient;
    use larder_odf::ToServer;
    use larder_odf::VerticalAlign;
    use leptos::prelude;
    use leptos::prelude::GetUntracked;
    use leptos::prelude::RwSignal;
    use leptos::prelude::Set;
    use leptos::prelude::TimeoutHandle;
    use wasm_bindgen::JsCast;

    use crate::document_editor;
    use crate::document_editor::Put;
    use crate::document_editor::RETRY_DELAY;
    use crate::document_editor::SAVE_DELAY;
    use crate::document_editor::SaveState;
    use crate::document_editor::Sealed;
    use crate::document_editor::SealedPlace;
    use crate::format;
    use crate::live_link::LiveSocket;

    /// The rows a window draws.
    const WINDOW_ROWS: u32 = 200;

    /// The columns a window draws.
    const WINDOW_COLUMNS: u32 = 40;

    /// How long a page that has gone waits for its last changes to be
    /// confirmed, in milliseconds.
    const LEAVING_WAIT: u64 = 20_000;

    /// The most HTML a paste reads as a table.
    const MAX_PASTED_HTML: usize = 16 << 20;

    /// How near its end, in pixels, scrolling moves the window on.
    const EDGE: i32 = 60;

    const _: () = assert!(
        WINDOW_ROWS <= MAX_WINDOW_ROWS && WINDOW_COLUMNS <= MAX_WINDOW_COLUMNS,
        "a window grid_html draws"
    );

    thread_local! {
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
        /// Counts starts and stops, so a timer or save that ends after its
        /// page has gone is dropped.
        static GENERATION: RefCell<u64> = const { RefCell::new(0) };
        /// A live session's page before its first message, by its start.
        static PENDING: RefCell<Option<(u64, Pending)>> = const { RefCell::new(None) };
        /// Pages gone whose last changes wait to be confirmed, by start.
        static LEAVING: RefCell<Vec<(u64, Leaving)>> = const { RefCell::new(Vec::new()) };
    }

    /// The signals the page shows.
    #[derive(Clone, Copy)]
    pub(super) struct Signals {
        pub(super) state: RwSignal<SaveState>,
        pub(super) copy_problem: RwSignal<Option<String>>,
        pub(super) cell_problem: RwSignal<Option<String>>,
        pub(super) cell_name: RwSignal<String>,
        pub(super) sheets: RwSignal<Vec<String>>,
        pub(super) shown_sheet: RwSignal<usize>,
        pub(super) can_undo: RwSignal<bool>,
        pub(super) can_redo: RwSignal<bool>,
        /// The selected cell's formatting, and whether it is in a merge.
        pub(super) format: RwSignal<CellFormat>,
        pub(super) merged: RwSignal<bool>,
        /// Who else edits it live, with their colours, from 0.
        pub(super) others: RwSignal<Vec<(LivePerson, usize)>>,
    }

    /// What the page hands over to start editing.
    pub(super) struct Start {
        pub(super) grid: web_sys::HtmlDivElement,
        pub(super) input: web_sys::HtmlTextAreaElement,
        pub(super) library: String,
        pub(super) path: String,
        /// For a spreadsheet of an encrypted library: where it is.
        pub(super) sealed: Option<SealedPlace>,
        pub(super) signals: Signals,
    }

    /// Whether the formula bar holds a change.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Bar {
        /// It shows the cell as it is.
        AsCell,
        /// It was typed in.
        Changed,
    }

    /// Whether a selection moves, or reaches out from where it started.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Reach {
        /// One cell, the new one.
        Move,
        /// From the cell it started at to the new one.
        Extend,
    }

    /// How a drawn cell is marked.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Selected,
        Plain,
    }

    /// A cell's place: its sheet, row and column.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Place {
        sheet: usize,
        row: u32,
        column: u32,
    }

    /// How the page reaches the file.
    enum Link {
        /// Alone: an encrypted library's file, saved from here (D-107).
        Alone,
        /// In the file's live session (D-111): the server saves.
        Live {
            /// The connection.
            socket: Rc<LiveSocket>,
            /// The page's number in the session.
            you: u64,
            /// Where its selection was last told to be.
            told: Option<LiveCursor>,
        },
        /// The live session ended: nothing more is sent.
        Ended,
    }

    /// A live session's page waiting for its first message.
    struct Pending {
        grid: web_sys::HtmlDivElement,
        input: web_sys::HtmlTextAreaElement,
        library: String,
        path: String,
        signals: Signals,
        /// The live session's connection, if it is edited in one.
        socket: Option<Rc<LiveSocket>>,
    }

    /// A page gone, its last changes on their way.
    struct Leaving {
        replica: SheetReplica,
        socket: Rc<LiveSocket>,
        you: u64,
    }

    /// Someone else's selection.
    #[derive(Debug, Clone, Copy)]
    struct Peer {
        /// Their number in the session.
        id: u64,
        /// The sheet.
        sheet: usize,
        /// The cells.
        range: CellRange,
    }

    /// How many colours others' selections are drawn in.
    const PEER_COLOURS: usize = 6;

    /// The spreadsheet being edited.
    struct Session {
        /// The spreadsheet, with this page's changes not yet confirmed.
        replica: SheetReplica,
        link: Link,
        /// Where the others' selections are.
        peers: Vec<Peer>,
        grid: web_sys::HtmlDivElement,
        input: web_sys::HtmlTextAreaElement,
        library: String,
        path: String,
        /// For a spreadsheet of an encrypted library: how it is sealed.
        sealed: Option<Sealed>,
        /// The selected cell, where typing goes.
        at: Place,
        /// The selection's other corner: the cell it started from.
        anchor: Place,
        /// A press on the grid is held: moving over cells selects them.
        dragging: bool,
        /// What was last copied here, and the text it was copied as: a
        /// paste of that text pastes it, formulas and all.
        clip: Option<(SharedClip, String)>,
        /// What the formula bar holds was changed there: it is written
        /// to the cell on leaving it.
        bar: Bar,
        /// The window's first row and column.
        top: u32,
        left: u32,
        /// The version saves go over.
        base: i64,
        /// Changes made, and how many of them are saved.
        edits: u64,
        saved_edits: u64,
        /// The changes the save on its way holds.
        saving: Option<u64>,
        /// A copy is being saved.
        copying: bool,
        /// Bytes to save over what the save on its way makes: the page
        /// went while it was saving.
        after_save: Rc<RefCell<Option<Vec<u8>>>>,
        signals: Signals,
        save_timer: Option<TimeoutHandle>,
    }

    /// A save handed to the browser's background.
    struct Job {
        bytes: Vec<u8>,
        library: String,
        path: String,
        sealed: Option<Sealed>,
        base: i64,
        /// The changes it holds.
        edits: u64,
        after_save: Rc<RefCell<Option<Vec<u8>>>>,
    }

    /// The last save, when the page goes.
    struct LastSave {
        bytes: Vec<u8>,
        library: String,
        path: String,
        sealed: Option<Sealed>,
        target: Target,
    }

    /// Where a last save goes.
    enum Target {
        /// Over this version of the file at its path.
        Over(i64),
        /// A new file at its path.
        New,
        /// A copy beside the file at its path.
        Copy,
    }

    fn with_session<T>(each: impl FnOnce(&mut Session) -> T) -> Option<T> {
        SESSION.with(|session| session.borrow_mut().as_mut().map(each))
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

    /// Stops a timer, if one is set.
    fn clear(timer: &mut Option<TimeoutHandle>) {
        if let Some(timer) = timer.take() {
            timer.clear();
        }
    }

    /// Now, as a spreadsheet counts days: from 1899-12-30, in the
    /// browser's time zone.
    fn now() -> f64 {
        let date = js_sys::Date::new_0();
        let minutes = date.get_time() / 60_000.0 - date.get_timezone_offset();
        minutes / 1_440.0 + 25_569.0
    }

    /// Opens the file for editing.
    pub(super) fn start(start: Start) {
        let started = next_generation();
        let Start {
            grid,
            input,
            library,
            path,
            sealed,
            signals,
        } = start;
        let Some(place) = sealed else {
            let socket = LiveSocket::open(
                &library,
                &path,
                move |message| received(started, message),
                move || closed(started),
            );
            let Some(socket) = socket else {
                signals.state.set(SaveState::Unavailable(
                    "This browser can't edit spreadsheets together. Reload to try again."
                        .to_owned(),
                ));
                return;
            };
            PENDING.with(|pending| {
                *pending.borrow_mut() = Some((
                    started,
                    Pending {
                        grid,
                        input,
                        library,
                        path,
                        signals,
                        socket: Some(Rc::new(socket)),
                    },
                ));
            });
            return;
        };
        leptos::task::spawn_local(async move {
            // The editor closed a moment ago may still be saving this
            // file.
            while document_editor::saves_under_way() {
                crate::encryption::yield_to_browser().await;
                if generation() != started {
                    return;
                }
            }
            let Some(sealed) = Sealed::of(&library, place) else {
                signals
                    .state
                    .set(SaveState::Unavailable("The library is locked.".to_owned()));
                return;
            };
            let opened = crate::sealed_files::open_bytes(
                &library,
                &path,
                &sealed.keys,
                larder_odf::MAX_DOCUMENT_BYTES,
            )
            .await;
            let file = match opened {
                Ok(file) => file,
                Err(message) => {
                    signals.state.set(SaveState::Unavailable(message));
                    return;
                }
            };
            if generation() != started {
                return;
            }
            let parts = Pending {
                grid,
                input,
                library,
                path,
                signals,
                // An encrypted library's file is edited alone.
                socket: None,
            };
            begin(
                parts,
                &file.bytes,
                0,
                file.version,
                Link::Alone,
                Some(sealed),
            );
        });
    }

    /// Starts editing `bytes`, at `revision` of its session and
    /// `version` of the file.
    fn begin(
        parts: Pending,
        bytes: &[u8],
        revision: u64,
        version: i64,
        link: Link,
        sealed: Option<Sealed>,
    ) {
        let Pending {
            grid,
            input,
            library,
            path,
            signals,
            socket: _,
        } = parts;
        let Ok(spreadsheet) = Spreadsheet::open(bytes, &Limits::default()) else {
            signals.state.set(SaveState::Unavailable(
                "This spreadsheet can be read here, but not edited.".to_owned(),
            ));
            return;
        };
        signals.sheets.set(
            spreadsheet
                .sheets()
                .map(|sheet| sheet.name().to_owned())
                .collect(),
        );
        let start = Place {
            sheet: 0,
            row: 0,
            column: 0,
        };
        SESSION.with(|session| {
            *session.borrow_mut() = Some(Session {
                replica: SheetReplica::new(spreadsheet, revision),
                link,
                peers: Vec::new(),
                grid,
                input,
                library,
                path,
                sealed,
                at: start,
                anchor: start,
                dragging: false,
                clip: None,
                bar: Bar::AsCell,
                top: 0,
                left: 0,
                base: version,
                edits: 0,
                saved_edits: 0,
                saving: None,
                copying: false,
                after_save: Rc::default(),
                signals,
                save_timer: None,
            });
        });
        with_session(|session| {
            draw(session);
            select(session, session.at, Reach::Move);
            // Scrolled to the start, whatever the preview was at.
            session.grid.set_scroll_top(0);
            session.grid.set_scroll_left(0);
        });
        signals.state.set(SaveState::Saved);
    }

    /// The page is going: changes not yet saved are saved now, or in a
    /// live session sent on their way.
    pub(super) fn stop() {
        let started = generation();
        next_generation();
        // Closes a connection that never got its first message.
        PENDING.with(|pending| pending.borrow_mut().take());
        let Some(mut session) = SESSION.with(|session| session.borrow_mut().take()) else {
            return;
        };
        clear(&mut session.save_timer);
        let conflict = session.signals.state.get_untracked() == SaveState::Conflict;
        if let Link::Live { socket, you, .. } = &session.link {
            if session.replica.unconfirmed() {
                LEAVING.with(|leaving| {
                    leaving.borrow_mut().push((
                        started,
                        Leaving {
                            replica: session.replica,
                            socket: Rc::clone(socket),
                            you: *you,
                        },
                    ));
                });
                // Without a timer the connection stays until its changes
                // are confirmed or it closes.
                let _ = prelude::set_timeout_with_handle(
                    move || forget_leaving(started),
                    Duration::from_millis(LEAVING_WAIT),
                );
            }
            return;
        }
        if session.edits == session.saved_edits || session.copying {
            return;
        }
        let Ok(bytes) = session.replica.view().to_bytes() else {
            return;
        };
        if matches!(session.link, Link::Ended) && !conflict {
            // The session ended for a reason the page told: nowhere to
            // save.
            return;
        }
        if let Some(saving) = session.saving {
            if saving != session.edits {
                *session.after_save.borrow_mut() = Some(bytes);
            }
            return;
        }
        let target = if conflict {
            Target::Copy
        } else {
            Target::Over(session.base)
        };
        leptos::task::spawn_local(save_on_leaving(LastSave {
            bytes,
            library: session.library,
            path: session.path,
            sealed: session.sealed,
            target,
        }));
    }

    /// Lets the page gone at `started` go, its changes confirmed or not.
    fn forget_leaving(started: u64) {
        // Taken out first: the connection closes when it is dropped, not
        // while the list is borrowed.
        let gone = LEAVING.with(|leaving| {
            let mut leaving = leaving.borrow_mut();
            let at = leaving.iter().position(|(start, _)| *start == started)?;
            Some(leaving.remove(at))
        });
        drop(gone);
    }

    /// A message for the page gone at `started`: its changes are sent on
    /// until all are confirmed.
    fn leaving_received(started: u64, message: ToClient) {
        let done = LEAVING.with(|leaving| {
            let mut leaving = leaving.borrow_mut();
            let Some((_, page)) = leaving.iter_mut().find(|(start, _)| *start == started) else {
                return false;
            };
            let followed = match message {
                ToClient::Confirmed {
                    change: LiveChange::Sheet(change),
                    author,
                } => {
                    let whose = if author == page.you {
                        Received::Own
                    } else {
                        Received::Others
                    };
                    page.replica.confirm(&change, whose).is_ok()
                }
                ToClient::Refused { .. } => {
                    page.replica.refused(now());
                    true
                }
                ToClient::End { .. } => false,
                _ => true,
            };
            if followed && let Some((revision, ops)) = page.replica.outgoing() {
                return !page.socket.send(&ToServer::Change {
                    revision,
                    ops: LiveOps::Sheet(ops),
                    now: now(),
                });
            }
            !followed || !page.replica.unconfirmed()
        });
        if done {
            // Not from within the connection's own handler.
            let _ =
                prelude::set_timeout_with_handle(move || forget_leaving(started), Duration::ZERO);
        }
    }

    /// What a page whose connection dropped is told.
    fn lost_connection() -> SaveState {
        SaveState::Unavailable(
            "The connection to the server was lost: changes not yet saved may be lost. \
             Reload the page to go on."
                .to_owned(),
        )
    }

    /// Lets go of a connection once its handler has returned.
    fn drop_later(socket: Rc<LiveSocket>) {
        socket.close();
        // A browser without timers drops it now.
        let _ = prelude::set_timeout_with_handle(move || drop(socket), Duration::ZERO);
    }

    /// A message from the live session of the page started at
    /// `started`.
    fn received(started: u64, message: ToClient) {
        if generation() != started {
            leaving_received(started, message);
            return;
        }
        if let ToClient::Welcome {
            you,
            revision,
            version,
            document,
        } = message
        {
            let parts = PENDING.with(|pending| {
                let mut pending = pending.borrow_mut();
                if pending.as_ref().is_some_and(|(start, _)| *start == started) {
                    pending.take().map(|(_, parts)| parts)
                } else {
                    None
                }
            });
            let Some(parts) = parts else {
                return;
            };
            let Some(socket) = parts.socket.clone() else {
                return;
            };
            let link = Link::Live {
                socket: Rc::clone(&socket),
                you,
                told: None,
            };
            begin(parts, &document.0, revision, version, link, None);
            if with_session(|_| ()).is_none() {
                // It didn't open: nothing is edited.
                drop_later(socket);
            }
            return;
        }
        with_session(|session| follow(session, message));
    }

    /// The connection of the page started at `started` closed.
    fn closed(started: u64) {
        if generation() != started {
            // Not from within the connection's own handler.
            let _ =
                prelude::set_timeout_with_handle(move || forget_leaving(started), Duration::ZERO);
            return;
        }
        let pending = PENDING.with(|pending| pending.borrow_mut().take());
        if let Some((_, parts)) = pending {
            parts.signals.state.set(SaveState::Unavailable(
                "The spreadsheet could not be opened for editing. Reload to try again.".to_owned(),
            ));
            if let Some(socket) = parts.socket {
                drop_later(socket);
            }
            return;
        }
        with_session(|session| end(session, lost_connection()));
    }

    /// The live session ended for this page: `state` says why.
    fn end(session: &mut Session, state: SaveState) {
        if let Link::Live { socket, .. } = std::mem::replace(&mut session.link, Link::Ended) {
            drop_later(socket);
        }
        session.signals.state.set(state);
        session.signals.others.set(Vec::new());
        session.peers.clear();
        mark_peers(session);
    }

    /// Follows a message of the live session.
    fn follow(session: &mut Session, message: ToClient) {
        let Link::Live { you, .. } = session.link else {
            return;
        };
        match message {
            ToClient::Confirmed {
                change: LiveChange::Sheet(change),
                author,
            } => {
                let whose = if author == you {
                    Received::Own
                } else {
                    Received::Others
                };
                if session.replica.confirm(&change, whose).is_err() {
                    end(
                        session,
                        SaveState::Unavailable(
                            "This page no longer matches the spreadsheet. Reload the page to \
                             go on."
                                .to_owned(),
                        ),
                    );
                    return;
                }
                if whose == Received::Others {
                    moved_by(session, &change.ops);
                    shown_again(session);
                }
                undo_shown(session);
                send(session);
                kept(session);
            }
            ToClient::Refused { reason } => {
                session.replica.refused(now());
                let problem = match reason {
                    LiveRefusal::Behind => {
                        end(
                            session,
                            SaveState::Unavailable(
                                "This page fell behind the others editing. Reload the page to \
                                 go on."
                                    .to_owned(),
                            ),
                        );
                        return;
                    }
                    LiveRefusal::ReadOnly => "You can only view this spreadsheet.",
                    LiveRefusal::Bad => {
                        "Someone else changed these cells first: your last change wasn't made."
                    }
                };
                shown_again(session);
                session.signals.cell_problem.set(Some(problem.to_owned()));
                undo_shown(session);
                send(session);
                kept(session);
            }
            ToClient::People { people } => {
                let watching = people
                    .iter()
                    .any(|person| person.id == you && person.access == LiveAccess::Watch);
                let others: Vec<(LivePerson, usize)> = people
                    .into_iter()
                    .filter(|person| person.id != you)
                    .map(|person| {
                        let colour = usize::try_from(person.id).unwrap_or_default() % PEER_COLOURS;
                        (person, colour)
                    })
                    .collect();
                session
                    .peers
                    .retain(|peer| others.iter().any(|(person, _)| person.id == peer.id));
                session.signals.others.set(others);
                if watching {
                    session.signals.state.set(SaveState::Unavailable(
                        "You can view this spreadsheet: others edit it.".to_owned(),
                    ));
                }
                mark_peers(session);
            }
            ToClient::Cursor {
                id,
                at: LiveCursor::Sheet { sheet, range },
            } => {
                session.peers.retain(|peer| peer.id != id);
                session.peers.push(Peer { id, sheet, range });
                mark_peers(session);
            }
            ToClient::Saved { version, revision } => {
                session.base = version;
                if revision == session.replica.revision() && !session.replica.unconfirmed() {
                    session.saved_edits = session.edits;
                    if matches!(
                        session.signals.state.get_untracked(),
                        SaveState::Unsaved | SaveState::Saving | SaveState::Kept
                    ) {
                        session.signals.state.set(SaveState::Saved);
                    }
                }
            }
            ToClient::End { reason } => {
                let state = match reason {
                    LiveEnd::Replaced => SaveState::Conflict,
                    LiveEnd::Gone => SaveState::Unavailable(
                        "You can no longer edit this spreadsheet here. Reload the page to see \
                         it as it is now."
                            .to_owned(),
                    ),
                    LiveEnd::Behind => SaveState::Unavailable(
                        "This page fell behind the others editing. Reload the page to go on."
                            .to_owned(),
                    ),
                };
                end(session, state);
            }
            // A document's change or cursor, or a second welcome: not
            // this editor's.
            ToClient::Welcome { .. } | ToClient::Confirmed { .. } | ToClient::Cursor { .. } => {}
        }
    }

    /// Shows whether the session holds changes not yet saved: this
    /// page's own on their way, or anyone's the server is to save.
    fn kept(session: &Session) {
        let state = session.signals.state.get_untracked();
        if matches!(state, SaveState::Conflict | SaveState::Unavailable(_)) {
            return;
        }
        let now = if session.replica.unconfirmed() {
            SaveState::Unsaved
        } else {
            SaveState::Kept
        };
        if state != now {
            session.signals.state.set(now);
        }
    }

    /// Moves the selection and the others' through a change someone else
    /// made, as its rows, columns and sheets moved.
    fn moved_by(session: &mut Session, ops: &[SheetOp]) {
        let one = |place: Place| CellRange {
            row: place.row,
            column: place.column,
            span: Span::ONE,
        };
        let through = |sheet: usize, range: CellRange| {
            larder_odf::ops_after(vec![SheetOp::Clear { sheet, range }], ops)
                .into_iter()
                .find_map(|op| match op {
                    SheetOp::Clear { sheet, range } => Some((sheet, range)),
                    _ => None,
                })
        };
        let place = |moved: Option<(usize, CellRange)>, was: Place| {
            moved.map_or(
                Place {
                    sheet: was.sheet,
                    row: 0,
                    column: 0,
                },
                |(sheet, range)| Place {
                    sheet,
                    row: range.row,
                    column: range.column,
                },
            )
        };
        let (at, anchor) = (session.at, session.anchor);
        session.at = place(through(at.sheet, one(at)), at);
        session.anchor = place(through(anchor.sheet, one(anchor)), anchor);
        if session.anchor.sheet != session.at.sheet {
            session.anchor = session.at;
        }
        session.peers = session
            .peers
            .iter()
            .filter_map(|peer| {
                let (sheet, range) = through(peer.sheet, peer.range)?;
                Some(Peer {
                    id: peer.id,
                    sheet,
                    range,
                })
            })
            .collect();
    }

    /// Shows the spreadsheet again after someone else's change, without
    /// moving the window or dropping what the formula bar holds.
    fn shown_again(session: &mut Session) {
        sheets_shown(session);
        draw(session);
        let at = session.at;
        if session.bar == Bar::AsCell {
            let text = session
                .replica
                .view()
                .sheets()
                .nth(at.sheet)
                .map(|sheet| larder_odf::cell_input(&sheet.cell(at.row, at.column)))
                .unwrap_or_default();
            session.input.set_value(&text);
        }
        session
            .signals
            .merged
            .set(merge_at(session.replica.view(), at).is_some());
        session.signals.format.set(
            session
                .replica
                .view()
                .cell_format(at.sheet, at.row, at.column),
        );
    }

    /// Saves the changes of a page that has gone, where nobody can be
    /// told: tried twice, and into a copy if the file changed meanwhile.
    async fn save_on_leaving(last: LastSave) {
        let LastSave {
            bytes,
            library,
            path,
            sealed,
            target,
        } = last;
        // Counted throughout, so an editor opening meanwhile waits.
        let _saving = document_editor::Saving::start();
        let sealed = sealed.as_ref();
        let (mut path, mut base) = match target {
            Target::Over(base) => (path, Some(base)),
            Target::New => (path, None),
            // Without a name for the copy there is nowhere to save.
            Target::Copy => match document_editor::copy_path(&library, &path, sealed).await {
                Some(copy) => (copy, None),
                None => return,
            },
        };
        for _ in 0..2 {
            match document_editor::put(&library, &path, sealed, &bytes, base).await {
                Ok(_) => return,
                // A copy's name is taken only if it was just saved.
                Err(Put::Conflict) if base.is_none() => return,
                Err(Put::Conflict) => {
                    let Some(copy) = document_editor::copy_path(&library, &path, sealed).await
                    else {
                        return;
                    };
                    path = copy;
                    base = None;
                }
                // Tried once more; after the second failure nothing is left
                // to do once the page is gone.
                Err(Put::Failed(_)) => {}
            }
        }
    }

    /// Draws the window of the shown sheet at `session.top` and
    /// `session.left`.
    fn draw(session: &Session) {
        let rows = session.top..session.top.saturating_add(WINDOW_ROWS).min(MAX_ROWS);
        let columns = session.left..session.left.saturating_add(WINDOW_COLUMNS).min(MAX_COLUMNS);
        let html = session
            .replica
            .view()
            .grid_html(session.at.sheet, rows, columns)
            .unwrap_or_default();
        session.grid.set_inner_html(&html);
        mark(session, session.at, Mark::Selected);
        mark_range(session);
        mark_peers(session);
    }

    /// Marks the drawn cells others have selected, each person in their
    /// colour, their name on the first cell.
    fn mark_peers(session: &Session) {
        if let Ok(marked) = session.grid.query_selector_all("td.peer") {
            for at in 0..marked.length() {
                if let Some(cell) = marked
                    .item(at)
                    .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
                {
                    // Plain names and attributes can't be refused.
                    let _ = cell.set_attribute("class", &cell_classes(&cell));
                    let _ = cell.remove_attribute("data-peer");
                }
            }
        }
        let others = session.signals.others.get_untracked();
        for peer in session
            .peers
            .iter()
            .filter(|peer| peer.sheet == session.at.sheet)
        {
            let Some((person, colour)) = others.iter().find(|(person, _)| person.id == peer.id)
            else {
                continue;
            };
            let range = peer.range;
            let rows = range.row.max(session.top)
                ..range
                    .row
                    .saturating_add(range.span.rows)
                    .min(session.top.saturating_add(WINDOW_ROWS));
            let columns = range.column.max(session.left)
                ..range
                    .column
                    .saturating_add(range.span.columns)
                    .min(session.left.saturating_add(WINDOW_COLUMNS));
            let mut named = false;
            for row in rows {
                for column in columns.clone() {
                    let place = Place {
                        sheet: peer.sheet,
                        row,
                        column,
                    };
                    let Some(cell) = cell_element(session, place) else {
                        continue;
                    };
                    // Plain names and attributes can't be refused.
                    let _ = cell.class_list().add_2("peer", &format!("peer-{colour}"));
                    if !named {
                        let _ = cell.set_attribute("data-peer", &person.name);
                        named = true;
                    }
                }
            }
        }
    }

    /// A drawn cell's classes without the marks of others' selections.
    fn cell_classes(cell: &web_sys::Element) -> String {
        cell.class_name()
            .split_whitespace()
            .filter(|class| *class != "peer" && !class.starts_with("peer-"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The selected range: from the anchor to the selected cell.
    fn range(session: &Session) -> CellRange {
        let (at, anchor) = (session.at, session.anchor);
        let row = at.row.min(anchor.row);
        let column = at.column.min(anchor.column);
        CellRange {
            row,
            column,
            span: Span {
                rows: at.row.max(anchor.row) - row + 1,
                columns: at.column.max(anchor.column) - column + 1,
            },
        }
    }

    /// Marks the drawn cells of the selected range, if it is more than
    /// one cell.
    fn mark_range(session: &Session) {
        if let Ok(marked) = session.grid.query_selector_all("td.in-range") {
            for at in 0..marked.length() {
                if let Some(cell) = marked
                    .item(at)
                    .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
                {
                    // A cell's class list can't refuse a plain name.
                    let _ = cell.class_list().remove_1("in-range");
                }
            }
        }
        let range = range(session);
        if range.span == Span::ONE {
            return;
        }
        let rows = range.row.max(session.top)
            ..(range.row + range.span.rows).min(session.top.saturating_add(WINDOW_ROWS));
        let columns = range.column.max(session.left)
            ..(range.column + range.span.columns).min(session.left.saturating_add(WINDOW_COLUMNS));
        for row in rows {
            for column in columns.clone() {
                let place = Place {
                    sheet: session.at.sheet,
                    row,
                    column,
                };
                if let Some(cell) = cell_element(session, place) {
                    // A cell's class list can't refuse a plain name.
                    let _ = cell.class_list().add_1("in-range");
                }
            }
        }
    }

    /// The drawn cell at `at`, if the window shows it.
    fn cell_element(session: &Session, at: Place) -> Option<web_sys::Element> {
        session
            .grid
            .query_selector(&format!(
                "tr[data-r=\"{}\"] td[data-c=\"{}\"]",
                at.row, at.column
            ))
            .ok()
            .flatten()
    }

    /// Marks the cell at `at` as `how`.
    fn mark(session: &Session, at: Place, how: Mark) {
        if let Some(cell) = cell_element(session, at) {
            // A cell's class list can't refuse a plain name.
            let _ = match how {
                Mark::Selected => cell.class_list().add_1("selected"),
                Mark::Plain => cell.class_list().remove_1("selected"),
            };
        }
    }

    /// Selects the cell at `at`, alone or as the far corner of a range
    /// (`reach`): the window moves to show it, and the formula bar shows
    /// what it holds.
    fn select(session: &mut Session, at: Place, reach: Reach) {
        mark(session, session.at, Mark::Plain);
        session.at = at;
        if reach == Reach::Move || session.anchor.sheet != at.sheet {
            session.anchor = at;
        }
        let rows_end = session.top.saturating_add(WINDOW_ROWS);
        let columns_end = session.left.saturating_add(WINDOW_COLUMNS);
        if at.row < session.top
            || at.row >= rows_end
            || at.column < session.left
            || at.column >= columns_end
        {
            session.top = at.row.saturating_sub(WINDOW_ROWS / 4);
            session.left = at.column.saturating_sub(WINDOW_COLUMNS / 4);
            draw(session);
        } else {
            mark(session, at, Mark::Selected);
            mark_range(session);
        }
        if let Some(cell) = cell_element(session, at) {
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
            options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
            cell.scroll_into_view_with_scroll_into_view_options(&options);
        }
        let text = session
            .replica
            .view()
            .sheets()
            .nth(at.sheet)
            .map(|sheet| larder_odf::cell_input(&sheet.cell(at.row, at.column)))
            .unwrap_or_default();
        session.input.set_value(&text);
        session.bar = Bar::AsCell;
        session.signals.cell_problem.set(None);
        let name = |place: Place| {
            format!(
                "{}{}",
                larder_odf::column_letters(place.column),
                u64::from(place.row) + 1
            )
        };
        let range = range(session);
        let shown = if range.span == Span::ONE {
            name(at)
        } else {
            let first = Place {
                sheet: at.sheet,
                row: range.row,
                column: range.column,
            };
            let last = Place {
                sheet: at.sheet,
                row: range.row + range.span.rows - 1,
                column: range.column + range.span.columns - 1,
            };
            format!("{}:{}", name(first), name(last))
        };
        session.signals.cell_name.set(shown);
        session
            .signals
            .merged
            .set(merge_at(session.replica.view(), at).is_some());
        session.signals.format.set(
            session
                .replica
                .view()
                .cell_format(at.sheet, at.row, at.column),
        );
        tell_where(session);
    }

    /// Tells the others in the live session where the selection is.
    fn tell_where(session: &mut Session) {
        let at = LiveCursor::Sheet {
            sheet: session.at.sheet,
            range: range(session),
        };
        if let Link::Live { socket, told, .. } = &mut session.link
            && *told != Some(at)
        {
            *told = Some(at);
            // Where someone is matters less than what they change: a
            // connection that failed is found by the next change.
            let _ = socket.send(&ToServer::Cursor { at });
        }
    }

    /// The merge `at` is in, if any: its first cell, or one it covers.
    fn merge_at(spreadsheet: &Spreadsheet, at: Place) -> Option<CellRange> {
        let sheet = spreadsheet.sheets().nth(at.sheet)?;
        let cell = sheet.cell(at.row, at.column);
        if !cell.covered {
            // Its first cell knows how far it spans.
            return (cell.span != Span::ONE).then_some(CellRange {
                row: at.row,
                column: at.column,
                span: cell.span,
            });
        }
        sheet.merges().into_iter().find(|merge| {
            (merge.row..merge.row + merge.span.rows).contains(&at.row)
                && (merge.column..merge.column + merge.span.columns).contains(&at.column)
        })
    }

    /// A change of format from the toolbar.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum FormatChange {
        /// Bold on or off, by the selected cell.
        Bold,
        /// Italic on or off.
        Italic,
        /// Underline on or off.
        Underline,
        /// Strikethrough on or off.
        Strikethrough,
        /// Wrapping text on or off.
        Wrap,
        /// Aligned so.
        Align(Align),
        /// Aligned so, top to bottom.
        Vertical(VerticalAlign),
        /// A font size, `12pt`.
        Size(String),
        /// A text colour, `#rrggbb`.
        Color(String),
        /// A background colour, `#rrggbb`.
        Background(String),
        /// Lines round the cells.
        Borders(BorderChoice),
        /// A number format.
        Number(NumberChoice),
        /// The selection merged, or the selected merge undone.
        Merge,
    }

    /// Which lines a border change draws.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum BorderChoice {
        /// Round every cell.
        All,
        /// Round the selection.
        Outline,
        /// None.
        Clear,
    }

    /// The number formats the toolbar offers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum NumberChoice {
        /// As many decimals as needed.
        General,
        /// Two decimals.
        Number,
        /// Two decimals, thousands grouped.
        Thousands,
        /// A percentage, two decimals.
        Percent,
        /// Scientific notation.
        Scientific,
        /// An ISO date.
        Date,
        /// A time of day.
        Time,
    }

    impl NumberChoice {
        /// The choice a `<select>` value names.
        pub(super) fn named(name: &str) -> Option<Self> {
            Some(match name {
                "general" => Self::General,
                "number" => Self::Number,
                "thousands" => Self::Thousands,
                "percent" => Self::Percent,
                "scientific" => Self::Scientific,
                "date" => Self::Date,
                "time" => Self::Time,
                _ => return None,
            })
        }

        /// Its format.
        fn format(self) -> NumberFormat {
            match self {
                Self::General => NumberFormat::general(),
                Self::Number => NumberFormat::number(2, false),
                Self::Thousands => NumberFormat::number(2, true),
                Self::Percent => NumberFormat::percentage(2),
                Self::Scientific => NumberFormat::scientific(2),
                Self::Date => NumberFormat::iso_date(),
                Self::Time => NumberFormat::time(),
            }
        }
    }

    /// The line a border change draws.
    const LINE: &str = "0.75pt solid #000000";

    /// Changes the format of the selection, as one step to undo.
    pub(super) fn format(change: FormatChange) {
        with_session(|session| {
            let at = session.at;
            let sheet = at.sheet;
            let range = range(session);
            let current = session.replica.view().cell_format(sheet, at.row, at.column);
            let merged = merge_at(session.replica.view(), at);
            let mut format = CellFormat::default();
            let flip = |on: Option<bool>| Some(!on.unwrap_or(false));
            let ops = match change {
                FormatChange::Borders(BorderChoice::Outline) => outline(sheet, range),
                FormatChange::Number(choice) => vec![SheetOp::NumberFormat {
                    sheet,
                    range,
                    format: choice.format(),
                }],
                // A merge is split when it or one of its cells is
                // selected; a larger selection is merged.
                FormatChange::Merge => {
                    match merged.filter(|merge| range.span == Span::ONE || *merge == range) {
                        Some(merge) => vec![SheetOp::Unmerge {
                            sheet,
                            row: merge.row,
                            column: merge.column,
                        }],
                        None => vec![SheetOp::Merge { sheet, range }],
                    }
                }
                other => {
                    match other {
                        FormatChange::Bold => format.text.bold = flip(current.text.bold),
                        FormatChange::Italic => format.text.italic = flip(current.text.italic),
                        FormatChange::Underline => {
                            format.text.underline = flip(current.text.underline);
                        }
                        FormatChange::Strikethrough => {
                            format.text.strikethrough = flip(current.text.strikethrough);
                        }
                        FormatChange::Wrap => format.cell.wrap = flip(current.cell.wrap),
                        FormatChange::Align(align) => format.align = Some(align),
                        FormatChange::Vertical(vertical) => {
                            format.cell.vertical = Some(vertical);
                        }
                        FormatChange::Size(size) => format.text.font_size = Some(size),
                        FormatChange::Color(color) => format.text.color = Some(color),
                        FormatChange::Background(color) => format.cell.background = Some(color),
                        FormatChange::Borders(choice) => {
                            let line = if choice == BorderChoice::All {
                                LINE
                            } else {
                                "none"
                            };
                            let side = Some(line.to_owned());
                            format.cell.borders = Borders {
                                top: side.clone(),
                                right: side.clone(),
                                bottom: side.clone(),
                                left: side,
                            };
                        }
                        // Made above.
                        FormatChange::Number(_) | FormatChange::Merge => {}
                    }
                    vec![SheetOp::Format {
                        sheet,
                        range,
                        format,
                    }]
                }
            };
            edit(session, ops, None);
            // Back to the grid from a list or colour picker; focusing it
            // can't fail.
            let _ = session.grid.focus();
        });
    }

    /// Lines round the outside of `range`.
    fn outline(sheet: usize, range: CellRange) -> Vec<SheetOp> {
        let line = || Some(LINE.to_owned());
        let last_row = range.row + range.span.rows - 1;
        let last_column = range.column + range.span.columns - 1;
        let row_of = |row: u32| CellRange {
            row,
            column: range.column,
            span: Span {
                rows: 1,
                columns: range.span.columns,
            },
        };
        let column_of = |column: u32| CellRange {
            row: range.row,
            column,
            span: Span {
                rows: range.span.rows,
                columns: 1,
            },
        };
        let mut top = CellFormat::default();
        top.cell.borders.top = line();
        let mut bottom = CellFormat::default();
        bottom.cell.borders.bottom = line();
        let mut left = CellFormat::default();
        left.cell.borders.left = line();
        let mut right = CellFormat::default();
        right.cell.borders.right = line();
        [
            (row_of(range.row), top),
            (row_of(last_row), bottom),
            (column_of(range.column), left),
            (column_of(last_column), right),
        ]
        .into_iter()
        .map(|(range, format)| SheetOp::Format {
            sheet,
            range,
            format,
        })
        .collect()
    }

    /// Whether the cells can be changed now.
    fn editable(session: &Session) -> bool {
        !matches!(
            session.signals.state.get_untracked(),
            SaveState::Loading | SaveState::Conflict | SaveState::Unavailable(_)
        )
    }

    /// Writes what the formula bar holds into the selected cell, if it
    /// changed. False if it can't be: the formula bar says why.
    fn commit(session: &mut Session) -> bool {
        let at = session.at;
        let text = session.input.value();
        let before = session
            .replica
            .view()
            .sheets()
            .nth(at.sheet)
            .map(|sheet| larder_odf::cell_input(&sheet.cell(at.row, at.column)));
        if session.bar == Bar::AsCell || before.as_deref() == Some(text.as_str()) {
            return true;
        }
        if !editable(session) {
            // Typed before the save that found someone else's version.
            session.signals.cell_problem.set(Some(
                "Not written: save your copy first, or press Escape to drop this change."
                    .to_owned(),
            ));
            return false;
        }
        let enter = SheetOp::Enter {
            sheet: at.sheet,
            row: at.row,
            column: at.column,
            text,
        };
        match session.replica.edit(vec![enter], now(), Step::New) {
            Ok(()) => {
                session.bar = Bar::AsCell;
                draw(session);
                undo_shown(session);
                send(session);
                changed(session);
                true
            }
            Err(larder_odf::SheetError::BadFormula) => {
                session.signals.cell_problem.set(Some(
                    "Larder can't read this formula. Check its brackets and references.".to_owned(),
                ));
                false
            }
            Err(error) => {
                session
                    .signals
                    .cell_problem
                    .set(Some(format!("The cell can't hold this: {error}.")));
                false
            }
        }
    }

    /// Shows whether there is a change to undo and to redo.
    fn undo_shown(session: &Session) {
        session.signals.can_undo.set(session.replica.can_undo());
        session.signals.can_redo.set(session.replica.can_redo());
    }

    /// What the person is told when a change can't be made.
    fn problem_text(error: &SheetError) -> String {
        match error {
            SheetError::TooLarge => format!(
                "That changes more cells than Larder changes at once ({MAX_RANGE_EDIT_CELLS})."
            ),
            SheetError::TooMuchText => {
                "That is more text than Larder copies at once (32 MiB).".to_owned()
            }
            SheetError::BadFormula => {
                "Larder can't read this formula. Check its brackets and references.".to_owned()
            }
            SheetError::NoRoom => "There is no room: cells at the end of the sheet would be \
                 pushed off it."
                .to_owned(),
            SheetError::Merged => {
                "Merged cells are in the way: sorting can't move them.".to_owned()
            }
            SheetError::BadName => "A sheet can't have that name: it is empty or too long, has \
                 one of [ ] * ? : / \\ in it, starts or ends with ', or another sheet has it."
                .to_owned(),
            other => format!("The cells can't hold this: {other}."),
        }
    }

    /// Makes `ops` as one step to undo, once the formula bar's change is
    /// in; the range `covered`, if any, is selected after. False if it
    /// can't be made: the formula bar says why.
    fn edit(session: &mut Session, ops: Vec<SheetOp>, covered: Option<CellRange>) -> bool {
        if !commit(session) || !editable(session) {
            return false;
        }
        if let Err(error) = session.replica.edit(ops, now(), Step::New) {
            session.signals.cell_problem.set(Some(problem_text(&error)));
            return false;
        }
        if let Some(range) = covered.filter(|range| range.span.rows > 0 && range.span.columns > 0) {
            session.anchor = Place {
                sheet: session.at.sheet,
                row: range.row,
                column: range.column,
            };
            session.at = Place {
                sheet: session.at.sheet,
                row: range.row.saturating_add(range.span.rows - 1),
                column: range.column.saturating_add(range.span.columns - 1),
            };
        }
        made(session);
        true
    }

    /// After a change of this page's own: shown, sent and counted.
    fn made(session: &mut Session) {
        sheets_shown(session);
        draw(session);
        select(session, session.at, Reach::Extend);
        undo_shown(session);
        send(session);
        changed(session);
    }

    /// Shows the sheets' names, and keeps the selection on a sheet that
    /// is still there.
    fn sheets_shown(session: &mut Session) {
        let names: Vec<String> = session
            .replica
            .view()
            .sheets()
            .map(|sheet| sheet.name().to_owned())
            .collect();
        if session.at.sheet >= names.len() {
            let place = Place {
                sheet: names.len().saturating_sub(1),
                row: 0,
                column: 0,
            };
            session.at = place;
            session.anchor = place;
        }
        if session.signals.sheets.get_untracked() != names {
            session.signals.sheets.set(names);
        }
        if session.signals.shown_sheet.get_untracked() != session.at.sheet {
            session.signals.shown_sheet.set(session.at.sheet);
        }
    }

    /// Sends this page's changes on their way: to the live session, or
    /// for a page editing alone, made at once.
    fn send(session: &mut Session) {
        match &session.link {
            Link::Alone => {
                while let Some((revision, ops)) = session.replica.outgoing() {
                    let change = Confirmed {
                        revision: revision + 1,
                        ops,
                        now: now(),
                    };
                    if session.replica.confirm(&change, Received::Own).is_err() {
                        // Made on the view a moment ago, so this doesn't
                        // happen; if it did, the page can't go on.
                        session.signals.state.set(SaveState::Unavailable(
                            "This spreadsheet can't be edited further here. Reload the page."
                                .to_owned(),
                        ));
                        return;
                    }
                }
            }
            Link::Live { socket, .. } => {
                let socket = Rc::clone(socket);
                if let Some((revision, ops)) = session.replica.outgoing() {
                    let message = ToServer::Change {
                        revision,
                        ops: LiveOps::Sheet(ops),
                        now: now(),
                    };
                    if !socket.send(&message) {
                        end(session, lost_connection());
                    }
                }
            }
            Link::Ended => {}
        }
    }

    /// Goes back to the spreadsheet before this page's last change.
    pub(super) fn undo() {
        with_session(|session| step_back(session, Back::Undo));
    }

    /// Makes this page's last change undone again.
    pub(super) fn redo() {
        with_session(|session| step_back(session, Back::Redo));
    }

    /// Which way through the changes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Back {
        Undo,
        Redo,
    }

    /// Undoes or redoes a change of this page's own.
    fn step_back(session: &mut Session, back: Back) {
        if !editable(session) {
            return;
        }
        // A change in the formula bar is dropped, as LibreOffice drops it.
        session.bar = Bar::AsCell;
        let (there, done) = match back {
            Back::Undo => (session.replica.can_undo(), session.replica.undo(now())),
            Back::Redo => (session.replica.can_redo(), session.replica.redo(now())),
        };
        if !there {
            return;
        }
        if !done {
            undo_shown(session);
            session.signals.cell_problem.set(Some(
                "That change can't be undone: someone else changed the same cells since."
                    .to_owned(),
            ));
            return;
        }
        made(session);
    }

    /// Fills the selected range down or right from its first row or
    /// column; a single row (or column) from the cell above (or left).
    pub(super) fn fill(fill: Fill) {
        with_session(|session| {
            let mut range = range(session);
            match fill {
                Fill::Down if range.span.rows == 1 && range.row > 0 => {
                    range.row -= 1;
                    range.span.rows = 2;
                }
                Fill::Right if range.span.columns == 1 && range.column > 0 => {
                    range.column -= 1;
                    range.span.columns = 2;
                }
                Fill::Down | Fill::Right => {}
            }
            let sheet = session.at.sheet;
            edit(session, vec![SheetOp::Fill { sheet, range, fill }], None);
        });
    }

    /// Empties the selected range.
    fn clear_selected(session: &mut Session) {
        let range = range(session);
        let sheet = session.at.sheet;
        edit(session, vec![SheetOp::Clear { sheet, range }], None);
    }

    /// Whether the grid has the keys, so clipboard events are its.
    fn grid_has_focus(session: &Session) -> bool {
        prelude::document()
            .active_element()
            .is_some_and(|active| session.grid.contains(Some(&active)))
    }

    /// Copies the selected range: as text and HTML for other programs,
    /// and whole for pasting here. False if it is too large.
    fn copy_selected(session: &mut Session, data: &web_sys::DataTransfer) -> bool {
        let (sheet, range) = (session.at.sheet, range(session));
        let view = session.replica.view();
        let copied = view
            .copy_range(sheet, range)
            .and_then(|clip| Ok((clip, view.share_range(sheet, range, Pasted::All)?)));
        let (clip, shared) = match copied {
            Ok(copied) => copied,
            Err(error) => {
                session.signals.cell_problem.set(Some(problem_text(&error)));
                return false;
            }
        };
        let text = clip.text();
        // A clipboard being written in its own event takes both.
        let _ = data.set_data("text/plain", &text);
        let _ = data.set_data("text/html", &clip.html());
        session.clip = Some((shared, text));
        true
    }

    /// Ctrl+C on the grid.
    pub(super) fn copy(event: web_sys::ClipboardEvent) {
        with_session(|session| {
            let Some(data) = event.clipboard_data() else {
                return;
            };
            if grid_has_focus(session) {
                event.prevent_default();
                copy_selected(session, &data);
            }
        });
    }

    /// Ctrl+X on the grid: copied, then emptied.
    pub(super) fn cut(event: web_sys::ClipboardEvent) {
        with_session(|session| {
            let Some(data) = event.clipboard_data() else {
                return;
            };
            if grid_has_focus(session) {
                event.prevent_default();
                if editable(session) && copy_selected(session, &data) {
                    clear_selected(session);
                }
            }
        });
    }

    /// Ctrl+V on the grid, at the selected range's first cell: what was
    /// copied here, whole; else a table of HTML or tab-separated text
    /// from another program, each cell read as if typed.
    pub(super) fn paste(event: web_sys::ClipboardEvent) {
        with_session(|session| {
            let Some(data) = event.clipboard_data() else {
                return;
            };
            if !grid_has_focus(session) {
                return;
            }
            event.prevent_default();
            let text = data.get_data("text/plain").unwrap_or_default();
            let html = data.get_data("text/html").unwrap_or_default();
            let start = range(session);
            let sheet = session.at.sheet;
            let ours = session
                .clip
                .as_ref()
                .filter(|(_, copied)| same_lines(copied, &text))
                .map(|(clip, _)| clip.clone());
            if let Some(clip) = ours {
                let covered = covered(start, clip.cells.iter().map(Vec::len));
                let paste = SheetOp::Paste {
                    sheet,
                    row: start.row,
                    column: start.column,
                    clip,
                };
                edit(session, vec![paste], Some(covered));
                return;
            }
            let rows = html_table(&html).unwrap_or_else(|| larder_odf::read_tsv(&text));
            if rows.is_empty() {
                // Nothing to paste: a picture, files, or nothing at all.
                return;
            }
            let covered = covered(start, rows.iter().map(Vec::len));
            let paste = SheetOp::PasteText {
                sheet,
                row: start.row,
                column: start.column,
                rows,
            };
            edit(session, vec![paste], Some(covered));
        });
    }

    /// The range a paste at `start` of rows of these lengths covers.
    fn covered(start: CellRange, rows: impl ExactSizeIterator<Item = usize>) -> CellRange {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let height = count(rows.len());
        let width = count(rows.max().unwrap_or(0));
        CellRange {
            row: start.row,
            column: start.column,
            span: Span {
                rows: height.min(MAX_ROWS.saturating_sub(start.row)),
                columns: width.min(MAX_COLUMNS.saturating_sub(start.column)),
            },
        }
    }

    /// Whether `a` and `b` are the same text, whatever their line ends:
    /// a clipboard may give back "\r\n" for "\n".
    fn same_lines(a: &str, b: &str) -> bool {
        a.replace("\r\n", "\n") == b.replace("\r\n", "\n")
    }

    /// The first table in `html`, as rows of its cells' text (line
    /// breaks kept, other spacing as a browser shows it); `None` if it
    /// has none, or is larger than [`MAX_PASTED_HTML`]. Read by the
    /// browser into a document nothing in runs or loads. Rows and cells
    /// of tables inside it aren't read twice; it stops one cell past the
    /// most a paste takes.
    fn html_table(html: &str) -> Option<Vec<Vec<String>>> {
        if html.len() > MAX_PASTED_HTML || !html.to_ascii_lowercase().contains("<table") {
            return None;
        }
        let parser = web_sys::DomParser::new().ok()?;
        let document = parser
            .parse_from_string(html, web_sys::SupportedType::TextHtml)
            .ok()?;
        let table = document.query_selector("table").ok()??;
        let rows = table
            .query_selector_all(
                ":scope > tr, :scope > thead > tr, :scope > tbody > tr, :scope > tfoot > tr",
            )
            .ok()?;
        let mut out = Vec::new();
        let mut cells_read: u64 = 0;
        for at in 0..rows.length() {
            let Some(row) = rows
                .item(at)
                .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
            else {
                continue;
            };
            let cells = row.query_selector_all(":scope > td, :scope > th").ok()?;
            let mut line = Vec::new();
            for at in 0..cells.length() {
                if let Some(cell) = cells.item(at) {
                    line.push(cell_text(&cell));
                    cells_read += 1;
                }
            }
            out.push(line);
            if cells_read > MAX_RANGE_EDIT_CELLS {
                break;
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// The text of a pasted table's cell: `<br>` and paragraphs as line
    /// breaks, runs of spaces and line breaks in the HTML as one space,
    /// each line trimmed.
    fn cell_text(cell: &web_sys::Node) -> String {
        let mut text = String::new();
        push_text(cell, &mut text);
        let lines: Vec<&str> = text.split('\n').map(str::trim).collect();
        lines.join("\n").trim_matches('\n').to_owned()
    }

    /// Adds the text of `node` and what is in it to `out`.
    fn push_text(node: &web_sys::Node, out: &mut String) {
        if node.node_type() == web_sys::Node::TEXT_NODE {
            let content = node.text_content().unwrap_or_default();
            let mut space = false;
            for c in content.chars() {
                if c.is_whitespace() {
                    space = true;
                } else {
                    if space && !out.is_empty() && !out.ends_with(['\n', ' ']) {
                        out.push(' ');
                    }
                    space = false;
                    out.push(c);
                }
            }
            if space && !out.ends_with(['\n', ' ']) {
                out.push(' ');
            }
            return;
        }
        let name = node.node_name().to_ascii_uppercase();
        match name.as_str() {
            "BR" => {
                out.push('\n');
                return;
            }
            "SCRIPT" | "STYLE" | "TEMPLATE" => return,
            _ => {}
        }
        let block = matches!(name.as_str(), "P" | "DIV" | "LI");
        if block && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let children = node.child_nodes();
        for at in 0..children.length() {
            if let Some(child) = children.item(at) {
                push_text(&child, out);
            }
        }
        if block && !out.ends_with('\n') {
            out.push('\n');
        }
    }

    /// The spreadsheet changed: a save follows.
    fn changed(session: &mut Session) {
        let started = generation();
        session.edits += 1;
        if !matches!(session.link, Link::Alone) {
            // The live session saves.
            if !matches!(
                session.signals.state.get_untracked(),
                SaveState::Conflict | SaveState::Unavailable(_)
            ) {
                session.signals.state.set(SaveState::Unsaved);
            }
            return;
        }
        if session.saving.is_none()
            && !matches!(
                session.signals.state.get_untracked(),
                SaveState::Conflict | SaveState::Failed(_)
            )
        {
            session.signals.state.set(SaveState::Unsaved);
        }
        clear(&mut session.save_timer);
        session.save_timer = later(started, SAVE_DELAY, save);
    }

    /// Runs `then` after `delay` milliseconds, if the page is still the
    /// one of `started`.
    fn later(started: u64, delay: i32, then: fn()) -> Option<TimeoutHandle> {
        let delay = Duration::from_millis(u64::try_from(delay).unwrap_or_default());
        prelude::set_timeout_with_handle(
            move || {
                if generation() == started {
                    then();
                }
            },
            delay,
        )
        // A browser that can't set a timer: the changes are saved by
        // Ctrl+S or leaving the page.
        .ok()
    }

    /// The cell a mouse press is on, from its drawn element.
    fn place_of(target: &web_sys::Element, sheet: usize) -> Option<Place> {
        let cell = target.closest("td[data-c]").ok().flatten()?;
        let row = cell.closest("tr[data-r]").ok().flatten()?;
        Some(Place {
            sheet,
            row: row.get_attribute("data-r")?.parse().ok()?,
            column: cell.get_attribute("data-c")?.parse().ok()?,
        })
    }

    /// The formula bar was typed in.
    pub(super) fn bar_edited() {
        with_session(|session| {
            session.bar = Bar::Changed;
            session.signals.cell_problem.set(None);
        });
    }

    /// A press on a cell selects it, once the formula bar's change is in.
    pub(super) fn grid_mouse_down(event: web_sys::MouseEvent) {
        let Some(target) = event
            .target()
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        with_session(|session| {
            let Some(at) = place_of(&target, session.at.sheet) else {
                return;
            };
            if commit(session) {
                let reach = if event.shift_key() {
                    Reach::Extend
                } else {
                    Reach::Move
                };
                select(session, at, reach);
                session.dragging = true;
            } else {
                // The formula bar keeps the change, to be put right.
                event.prevent_default();
            }
        });
    }

    /// Moving over a cell with the press held selects up to it.
    pub(super) fn grid_mouse_over(event: web_sys::MouseEvent) {
        let Some(target) = event
            .target()
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        with_session(|session| {
            if !session.dragging {
                return;
            }
            if let Some(at) = place_of(&target, session.at.sheet)
                && at != session.at
            {
                select(session, at, Reach::Extend);
            }
        });
    }

    /// The press is let go.
    pub(super) fn mouse_up() {
        with_session(|session| session.dragging = false);
    }

    /// Moves the selection by `rows` and `columns`, within the sheet.
    fn step(session: &mut Session, rows: i64, columns: i64, reach: Reach) {
        let move_by = |at: u32, by: i64, most: u32| {
            let moved = i64::from(at)
                .saturating_add(by)
                .clamp(0, i64::from(most) - 1);
            u32::try_from(moved).unwrap_or(at)
        };
        let at = Place {
            sheet: session.at.sheet,
            row: move_by(session.at.row, rows, MAX_ROWS),
            column: move_by(session.at.column, columns, MAX_COLUMNS),
        };
        select(session, at, reach);
    }

    /// Keys on the grid: arrows, Tab and Enter move; Delete empties the
    /// cell; F2 edits it; a character starts typing over it.
    pub(super) fn grid_key(event: web_sys::KeyboardEvent) {
        let key = event.key();
        let command = event.ctrl_key() || event.meta_key();
        if command && key.eq_ignore_ascii_case("s") {
            event.prevent_default();
            save();
            return;
        }
        if command {
            let done = match key.to_ascii_lowercase().as_str() {
                "z" if event.shift_key() => Some(Back::Redo),
                "z" => Some(Back::Undo),
                "y" => Some(Back::Redo),
                _ => None,
            };
            if let Some(back) = done {
                event.prevent_default();
                with_session(|session| step_back(session, back));
                return;
            }
            let filled = match key.to_ascii_lowercase().as_str() {
                "d" => Some(Fill::Down),
                "r" => Some(Fill::Right),
                _ => None,
            };
            if let Some(filled) = filled {
                event.prevent_default();
                fill(filled);
                return;
            }
            let styled = match key.to_ascii_lowercase().as_str() {
                "b" => Some(FormatChange::Bold),
                "i" => Some(FormatChange::Italic),
                "u" => Some(FormatChange::Underline),
                _ => None,
            };
            if let Some(styled) = styled {
                event.prevent_default();
                format(styled);
                return;
            }
        }
        let reach = if event.shift_key() {
            Reach::Extend
        } else {
            Reach::Move
        };
        with_session(|session| {
            let handled = match key.as_str() {
                "ArrowUp" => {
                    step(session, -1, 0, reach);
                    true
                }
                "ArrowDown" => {
                    step(session, 1, 0, reach);
                    true
                }
                "Enter" => {
                    step(
                        session,
                        if event.shift_key() { -1 } else { 1 },
                        0,
                        Reach::Move,
                    );
                    true
                }
                "ArrowLeft" => {
                    step(session, 0, -1, reach);
                    true
                }
                "ArrowRight" => {
                    step(session, 0, 1, reach);
                    true
                }
                "Tab" => {
                    step(
                        session,
                        0,
                        if event.shift_key() { -1 } else { 1 },
                        Reach::Move,
                    );
                    true
                }
                "Delete" | "Backspace" if editable(session) => {
                    clear_selected(session);
                    true
                }
                "F2" if editable(session) => {
                    focus_input(session, None);
                    true
                }
                _ if !command
                    && !event.alt_key()
                    && key.chars().count() == 1
                    && editable(session) =>
                {
                    focus_input(session, Some(&key));
                    true
                }
                _ => false,
            };
            if handled {
                event.prevent_default();
            }
        });
    }

    /// Puts the caret in the formula bar, at the end of what it holds or
    /// of `typed`, which replaces it.
    fn focus_input(session: &mut Session, typed: Option<&str>) {
        if let Some(typed) = typed {
            session.input.set_value(typed);
            session.bar = Bar::Changed;
        }
        // Focusing a text area on the page, and placing its caret, can't
        // fail.
        let _ = session.input.focus();
        let end = u32::try_from(session.input.value().encode_utf16().count()).unwrap_or(u32::MAX);
        let _ = session.input.set_selection_range(end, end);
    }

    /// A double click edits the cell.
    pub(super) fn edit_cell() {
        with_session(|session| {
            if editable(session) {
                focus_input(session, None);
            }
        });
    }

    /// Keys in the formula bar: Enter and Tab write the cell and move on
    /// (Alt+Enter is a line break in it); Escape puts it back.
    pub(super) fn input_key(event: web_sys::KeyboardEvent) {
        let key = event.key();
        if (event.ctrl_key() || event.meta_key()) && key.eq_ignore_ascii_case("s") {
            event.prevent_default();
            with_session(commit);
            save();
            return;
        }
        with_session(|session| {
            let (rows, columns) = match key.as_str() {
                // The text area's own line break.
                "Enter" if event.alt_key() => return,
                "Enter" => (if event.shift_key() { -1 } else { 1 }, 0),
                "Tab" => (0, if event.shift_key() { -1 } else { 1 }),
                "Escape" => {
                    event.prevent_default();
                    select(session, session.at, Reach::Move);
                    // The grid takes keys again; focusing it can't fail.
                    let _ = session.grid.focus();
                    return;
                }
                _ => return,
            };
            event.prevent_default();
            if commit(session) {
                step(session, rows, columns, Reach::Move);
                // The grid takes keys again; focusing it can't fail.
                let _ = session.grid.focus();
            }
        });
    }

    /// Shows the sheet `index`.
    pub(super) fn show_sheet(index: usize) {
        with_session(|session| show(session, index));
    }

    /// Shows the sheet at `index`, from its first cell.
    fn show(session: &mut Session, index: usize) {
        if !commit(session) || session.replica.view().sheets().nth(index).is_none() {
            return;
        }
        session.top = 0;
        session.left = 0;
        session.at = Place {
            sheet: index,
            row: 0,
            column: 0,
        };
        draw(session);
        session.grid.set_scroll_top(0);
        session.grid.set_scroll_left(0);
        select(session, session.at, Reach::Move);
        session.signals.shown_sheet.set(index);
        // The grid takes keys; focusing it can't fail.
        let _ = session.grid.focus();
    }

    /// Whether rows or columns are inserted or deleted.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum BandChange {
        /// As many as are selected, before the selection.
        Insert,
        /// Those selected.
        Delete,
    }

    /// Inserts or deletes rows or columns where the selection is.
    pub(super) fn change_bands(bands: Bands, how: BandChange) {
        with_session(|session| {
            let range = range(session);
            let (at, count) = match bands {
                Bands::Rows => (range.row, range.span.rows),
                Bands::Columns => (range.column, range.span.columns),
            };
            let sheet = session.at.sheet;
            let op = match how {
                BandChange::Insert => SheetOp::InsertBands {
                    sheet,
                    bands,
                    at,
                    count,
                },
                BandChange::Delete => SheetOp::DeleteBands {
                    sheet,
                    bands,
                    at,
                    count,
                },
            };
            edit(session, vec![op], None);
        });
    }

    /// Sorts the selected rows by the selected cell's column; with one
    /// cell selected, the sheet's rows holding something, a first row of
    /// headings left where it is.
    pub(super) fn sort(order: SortOrder) {
        with_session(|session| {
            let sheet = session.at.sheet;
            let key = session.at.column;
            let mut range = range(session);
            if range.span.rows == 1 && range.span.columns == 1 {
                let Some(shown) = session.replica.view().sheets().nth(sheet) else {
                    return;
                };
                let used = shown.used();
                if used.rows < 2 || key >= used.columns {
                    session.signals.cell_problem.set(Some(
                        "Select a cell in the column to sort by, or the cells to sort.".to_owned(),
                    ));
                    return;
                }
                range = CellRange {
                    row: 0,
                    column: 0,
                    span: used,
                };
                if has_headings(shown, range) {
                    range.row = 1;
                    range.span.rows -= 1;
                }
            }
            let sort = SheetOp::Sort {
                sheet,
                range,
                key,
                order,
            };
            edit(session, vec![sort], None);
        });
    }

    /// Whether the first row of `range` reads as headings: text only, over
    /// a row with something else in a column.
    fn has_headings(sheet: &Sheet, range: CellRange) -> bool {
        let columns = range.column..range.column + range.span.columns;
        let text_only = columns.clone().all(|column| {
            matches!(
                sheet.cell(range.row, column).value,
                CellValue::Text(_) | CellValue::Empty
            )
        });
        let has_text = columns
            .clone()
            .any(|column| matches!(sheet.cell(range.row, column).value, CellValue::Text(_)));
        let other_below = columns.into_iter().any(|column| {
            !matches!(
                sheet.cell(range.row + 1, column).value,
                CellValue::Text(_) | CellValue::Empty
            )
        });
        text_only && has_text && other_below
    }

    /// Adds a sheet after the others, named as LibreOffice names them,
    /// and shows it.
    pub(super) fn add_sheet() {
        with_session(|session| {
            let names: Vec<String> = session
                .replica
                .view()
                .sheets()
                .map(|sheet| sheet.name().to_lowercase())
                .collect();
            let count = names.len();
            let Some(name) = (count + 1..count + 1000)
                .map(|n| format!("Sheet{n}"))
                .find(|name| !names.contains(&name.to_lowercase()))
            else {
                return;
            };
            if edit(
                session,
                vec![SheetOp::AddSheet { index: count, name }],
                None,
            ) {
                show(session, count);
            }
        });
    }

    /// Renames the sheet at `index`. False if it can't be: the page says
    /// why.
    pub(super) fn rename_sheet(index: usize, name: &str) -> bool {
        let name = name.trim();
        with_session(|session| {
            let same = session
                .replica
                .view()
                .sheets()
                .nth(index)
                .is_some_and(|sheet| sheet.name() == name);
            same || {
                let rename = SheetOp::RenameSheet {
                    index,
                    name: name.to_owned(),
                };
                edit(session, vec![rename], None)
            }
        })
        .unwrap_or(false)
    }

    /// Moves the sheet at `index` one place left or right.
    pub(super) fn move_sheet(index: usize, to: usize) {
        with_session(|session| {
            if edit(session, vec![SheetOp::MoveSheet { from: index, to }], None) {
                show(session, to);
            }
        });
    }

    /// Deletes the sheet at `index`, unless it is the only one; undo
    /// brings it back.
    pub(super) fn delete_sheet(index: usize) {
        with_session(|session| {
            if edit(session, vec![SheetOp::DeleteSheet { index }], None) {
                let last = session.replica.view().sheets().count().saturating_sub(1);
                show(session, index.min(last));
            }
        });
    }

    /// Moves the window on when scrolling nears its end, keeping what is
    /// on screen where it is.
    pub(super) fn scrolled() {
        with_session(|session| {
            let grid = &session.grid;
            let near_bottom =
                grid.scroll_top() + grid.client_height() > grid.scroll_height() - EDGE;
            let near_top = grid.scroll_top() < EDGE;
            let near_right = grid.scroll_left() + grid.client_width() > grid.scroll_width() - EDGE;
            let near_left = grid.scroll_left() < EDGE;
            let rows_left = MAX_ROWS.saturating_sub(session.top.saturating_add(WINDOW_ROWS));
            let columns_left =
                MAX_COLUMNS.saturating_sub(session.left.saturating_add(WINDOW_COLUMNS));
            let top = if near_bottom && rows_left > 0 {
                session.top.saturating_add((WINDOW_ROWS / 2).min(rows_left))
            } else if near_top && session.top > 0 {
                session.top.saturating_sub(WINDOW_ROWS / 2)
            } else {
                session.top
            };
            let left = if near_right && columns_left > 0 {
                session
                    .left
                    .saturating_add((WINDOW_COLUMNS / 2).min(columns_left))
            } else if near_left && session.left > 0 {
                session.left.saturating_sub(WINDOW_COLUMNS / 2)
            } else {
                session.left
            };
            if (top, left) == (session.top, session.left) {
                return;
            }
            // A row and a column both windows draw, measured before and
            // after.
            let kept_row = top.max(session.top);
            let kept_column = left.max(session.left);
            let before = offsets(session, kept_row, kept_column);
            session.top = top;
            session.left = left;
            draw(session);
            let after = offsets(session, kept_row, kept_column);
            if let (Some(before), Some(after)) = (before, after) {
                let grid = &session.grid;
                grid.set_scroll_top(grid.scroll_top() + after.0 - before.0);
                grid.set_scroll_left(grid.scroll_left() + after.1 - before.1);
            }
        });
    }

    /// How far down the row `row`'s heading and right the column
    /// `column`'s heading are drawn.
    fn offsets(session: &Session, row: u32, column: u32) -> Option<(i32, i32)> {
        let element = |selector: String| {
            session
                .grid
                .query_selector(&selector)
                .ok()
                .flatten()?
                .dyn_into::<web_sys::HtmlElement>()
                .ok()
        };
        let row = element(format!("tr[data-r=\"{row}\"]"))?;
        let column = element(format!("thead th[data-c=\"{column}\"]"))?;
        Some((row.offset_top(), column.offset_left()))
    }

    /// Saves the spreadsheet over the version read, unless a save is on
    /// its way or someone else's is newer.
    fn save() {
        let started = generation();
        let Some(job) = with_session(|session| {
            clear(&mut session.save_timer);
            if !matches!(session.link, Link::Alone)
                || session.saving.is_some()
                || session.copying
                || session.edits == session.saved_edits
                || session.signals.state.get_untracked() == SaveState::Conflict
            {
                return None;
            }
            let Ok(bytes) = session.replica.view().to_bytes() else {
                session.signals.state.set(SaveState::Failed(
                    "Not saved: the spreadsheet could not be written.".to_owned(),
                ));
                return None;
            };
            session.saving = Some(session.edits);
            session.signals.state.set(SaveState::Saving);
            Some(Job {
                bytes,
                library: session.library.clone(),
                path: session.path.clone(),
                sealed: session.sealed.clone(),
                base: session.base,
                edits: session.edits,
                after_save: Rc::clone(&session.after_save),
            })
        })
        .flatten() else {
            return;
        };
        leptos::task::spawn_local(async move {
            // Counted throughout, retries after the page went included.
            let _saving = document_editor::Saving::start();
            let outcome = document_editor::put(
                &job.library,
                &job.path,
                job.sealed.as_ref(),
                &job.bytes,
                Some(job.base),
            )
            .await;
            if generation() != started {
                // The page went while saving: its last changes are saved
                // over this, or in its place if it failed.
                let later = job.after_save.borrow_mut().take();
                let last = match outcome {
                    Ok(version) => later.map(|bytes| LastSave {
                        bytes,
                        library: job.library,
                        path: job.path,
                        sealed: job.sealed,
                        target: Target::Over(version),
                    }),
                    Err(Put::Conflict) => Some(LastSave {
                        bytes: later.unwrap_or(job.bytes),
                        library: job.library,
                        path: job.path,
                        sealed: job.sealed,
                        target: Target::Copy,
                    }),
                    Err(Put::Failed(_)) => Some(LastSave {
                        bytes: later.unwrap_or(job.bytes),
                        library: job.library,
                        path: job.path,
                        sealed: job.sealed,
                        target: Target::Over(job.base),
                    }),
                };
                if let Some(last) = last {
                    save_on_leaving(last).await;
                }
                return;
            }
            with_session(|session| {
                session.saving = None;
                match outcome {
                    Ok(version) => {
                        session.base = version;
                        session.saved_edits = job.edits;
                        if session.edits == job.edits {
                            session.signals.state.set(SaveState::Saved);
                        } else {
                            session.signals.state.set(SaveState::Unsaved);
                            session.save_timer = later(started, SAVE_DELAY, save);
                        }
                    }
                    Err(Put::Conflict) => session.signals.state.set(SaveState::Conflict),
                    Err(Put::Failed(message)) => {
                        session.signals.state.set(SaveState::Failed(message));
                        session.save_timer = later(started, RETRY_DELAY, save);
                    }
                }
            });
        });
    }

    /// Saves the spreadsheet as a copy beside the file, then opens the
    /// copy: an encrypted library's folder lists it instead.
    pub(super) fn keep_copy() {
        let Some((bytes, library, path, sealed)) = with_session(|session| {
            if session.copying {
                return None;
            }
            let bytes = session.replica.view().to_bytes().ok()?;
            session.copying = true;
            session.signals.copy_problem.set(None);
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
        let started = generation();
        leptos::task::spawn_local(async move {
            // Counted while the copy is named and saved.
            let _saving = document_editor::Saving::start();
            let copy = document_editor::copy_path(&library, &path, sealed.as_ref()).await;
            let saved = match &copy {
                Some(copy) => document_editor::put(&library, copy, sealed.as_ref(), &bytes, None)
                    .await
                    .is_ok(),
                None => false,
            };
            if generation() != started {
                // The page went while the copy was saving: tried again,
                // where nobody can be told.
                if !saved {
                    let (path, target) = match copy {
                        Some(copy) => (copy, Target::New),
                        None => (path, Target::Copy),
                    };
                    save_on_leaving(LastSave {
                        bytes,
                        library,
                        path,
                        sealed,
                        target,
                    })
                    .await;
                }
                return;
            }
            with_session(|session| {
                session.copying = false;
                if saved {
                    session.saved_edits = session.edits;
                    // The copy opens next: this page takes no more
                    // changes, which would go to the file left behind.
                    session.signals.state.set(SaveState::Loading);
                } else {
                    // Still in conflict: the buttons stay, to try again.
                    session.signals.copy_problem.set(Some(
                        "The copy could not be saved. Please try again.".to_owned(),
                    ));
                }
            });
            match (saved, sealed, copy) {
                (true, None, Some(copy)) => {
                    crate::navigation::go(&format::file_href(&library, &copy));
                }
                // An encrypted library's folder lists the copy. If the
                // browser refuses, the copy is saved anyway.
                (true, Some(_), _) => {
                    let _ = prelude::window().location().reload();
                }
                _ => {}
            }
        });
    }

    /// Drops the changes and shows the file as it is now.
    pub(super) fn reload() {
        with_session(|session| {
            session.saved_edits = session.edits;
            session.signals.state.set(SaveState::Saved);
        });
        // If the browser refuses, the page stays as it is.
        let _ = prelude::window().location().reload();
    }
}
