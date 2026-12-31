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
    version: i64,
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
                version,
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
    use larder_odf::Clip;
    use larder_odf::Fill;
    use larder_odf::Limits;
    use larder_odf::MAX_COLUMNS;
    use larder_odf::MAX_RANGE_EDIT_CELLS;
    use larder_odf::MAX_ROWS;
    use larder_odf::MAX_WINDOW_COLUMNS;
    use larder_odf::MAX_WINDOW_ROWS;
    use larder_odf::NumberFormat;
    use larder_odf::RangeChange;
    use larder_odf::Sheet;
    use larder_odf::SheetError;
    use larder_odf::SortOrder;
    use larder_odf::Span;
    use larder_odf::Spreadsheet;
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

    /// The rows a window draws.
    const WINDOW_ROWS: u32 = 200;

    /// The columns a window draws.
    const WINDOW_COLUMNS: u32 = 40;

    /// The most changes undo goes back through: each keeps a copy of the
    /// spreadsheet.
    const UNDO_STEPS: usize = 50;

    /// The memory undo's copies may take together, guessed from the
    /// file's size: a file opened is several times its zipped size.
    const UNDO_BYTES: usize = 384 << 20;

    /// How many times its zipped size an open file is guessed to take.
    const OPEN_SIZE_FACTOR: usize = 20;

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
    }

    /// What the page hands over to start editing.
    pub(super) struct Start {
        pub(super) grid: web_sys::HtmlDivElement,
        pub(super) input: web_sys::HtmlTextAreaElement,
        pub(super) library: String,
        pub(super) path: String,
        pub(super) version: i64,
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

    /// The spreadsheet being edited.
    struct Session {
        spreadsheet: Spreadsheet,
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
        clip: Option<(Clip, String)>,
        /// The spreadsheet before each change, the last last; and before
        /// each change undone.
        undo: Vec<Spreadsheet>,
        redo: Vec<Spreadsheet>,
        /// How many changes undo keeps, for the file's size.
        undo_steps: usize,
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
            version,
            sealed,
            signals,
        } = start;
        leptos::task::spawn_local(async move {
            let sealed = match sealed {
                Some(place) => {
                    // The editor closed a moment ago may still be saving
                    // this file.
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
                    Some(sealed)
                }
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
                None => document_editor::fetch_version(&library, &path, version)
                    .await
                    .map(|bytes| (bytes, version)),
            };
            let (bytes, version) = match opened {
                Ok(opened) => opened,
                Err(message) => {
                    signals.state.set(SaveState::Unavailable(message));
                    return;
                }
            };
            if generation() != started {
                return;
            }
            let Ok(spreadsheet) = Spreadsheet::open(&bytes, &Limits::default()) else {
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
            SESSION.with(|session| {
                *session.borrow_mut() = Some(Session {
                    spreadsheet,
                    grid,
                    input,
                    library,
                    path,
                    sealed,
                    at: Place {
                        sheet: 0,
                        row: 0,
                        column: 0,
                    },
                    anchor: Place {
                        sheet: 0,
                        row: 0,
                        column: 0,
                    },
                    dragging: false,
                    clip: None,
                    undo: Vec::new(),
                    redo: Vec::new(),
                    undo_steps: undo_steps_for(bytes.len()),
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
        });
    }

    /// The page is going: changes not yet saved are saved now.
    pub(super) fn stop() {
        let last = with_session(|session| {
            clear(&mut session.save_timer);
            if session.edits == session.saved_edits || session.copying {
                return None;
            }
            let bytes = session.spreadsheet.to_bytes().ok()?;
            if let Some(saving) = session.saving {
                if saving != session.edits {
                    *session.after_save.borrow_mut() = Some(bytes);
                }
                return None;
            }
            let target = if session.signals.state.get_untracked() == SaveState::Conflict {
                Target::Copy
            } else {
                Target::Over(session.base)
            };
            Some(LastSave {
                bytes,
                library: session.library.clone(),
                path: session.path.clone(),
                sealed: session.sealed.clone(),
                target,
            })
        })
        .flatten();
        next_generation();
        SESSION.with(|session| session.borrow_mut().take());
        if let Some(last) = last {
            leptos::task::spawn_local(save_on_leaving(last));
        }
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
            .spreadsheet
            .grid_html(session.at.sheet, rows, columns)
            .unwrap_or_default();
        session.grid.set_inner_html(&html);
        mark(session, session.at, Mark::Selected);
        mark_range(session);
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
            .spreadsheet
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
            .set(merge_at(&session.spreadsheet, at).is_some());
        session
            .signals
            .format
            .set(session.spreadsheet.cell_format(at.sheet, at.row, at.column));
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
            let current = session.spreadsheet.cell_format(sheet, at.row, at.column);
            let merged = merge_at(&session.spreadsheet, at);
            reshape(session, |spreadsheet, now| {
                let mut format = CellFormat::default();
                let flip = |on: Option<bool>| Some(!on.unwrap_or(false));
                match change {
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
                    FormatChange::Vertical(vertical) => format.cell.vertical = Some(vertical),
                    FormatChange::Size(size) => format.text.font_size = Some(size),
                    FormatChange::Color(color) => format.text.color = Some(color),
                    FormatChange::Background(color) => format.cell.background = Some(color),
                    FormatChange::Borders(BorderChoice::Outline) => {
                        return outline(spreadsheet, sheet, range);
                    }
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
                    FormatChange::Number(choice) => {
                        return spreadsheet
                            .number_format_range(sheet, range, &choice.format(), now)
                            .map(|_| ());
                    }
                    FormatChange::Merge => {
                        let grid = spreadsheet
                            .sheet_mut(sheet)
                            .ok_or(SheetError::NoSuchSheet)?;
                        // A merge is split when it or one of its cells is
                        // selected; a larger selection is merged.
                        if let Some(merge) =
                            merged.filter(|merge| range.span == Span::ONE || *merge == range)
                        {
                            grid.unmerge(merge.row, merge.column);
                            return Ok(());
                        }
                        return grid.merge(range);
                    }
                }
                spreadsheet.format_range(sheet, range, &format)
            });
            // Back to the grid from a list or colour picker; focusing it
            // can't fail.
            let _ = session.grid.focus();
        });
    }

    /// Draws lines round the outside of `range`.
    fn outline(
        spreadsheet: &mut Spreadsheet,
        sheet: usize,
        range: CellRange,
    ) -> Result<(), SheetError> {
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
        spreadsheet.format_range(sheet, row_of(range.row), &top)?;
        spreadsheet.format_range(sheet, row_of(last_row), &bottom)?;
        spreadsheet.format_range(sheet, column_of(range.column), &left)?;
        spreadsheet.format_range(sheet, column_of(last_column), &right)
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
            .spreadsheet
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
        let before = session.spreadsheet.clone();
        match session
            .spreadsheet
            .enter(at.sheet, at.row, at.column, &text, now())
        {
            Ok(_) => {
                session.bar = Bar::AsCell;
                kept_for_undo(session, before);
                draw(session);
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

    /// How many changes undo keeps for a file of `bytes` bytes: within
    /// [`UNDO_BYTES`], at least one, at most [`UNDO_STEPS`].
    fn undo_steps_for(bytes: usize) -> usize {
        let each = bytes.saturating_mul(OPEN_SIZE_FACTOR).max(1 << 20);
        (UNDO_BYTES / each).clamp(1, UNDO_STEPS)
    }

    /// Keeps `before`, the spreadsheet before a change, to undo it.
    fn kept_for_undo(session: &mut Session, before: Spreadsheet) {
        while session.undo.len() >= session.undo_steps {
            session.undo.remove(0);
        }
        session.undo.push(before);
        session.redo.clear();
        session.signals.can_undo.set(true);
        session.signals.can_redo.set(false);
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

    /// Whether a change selects the range it covered.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Select {
        /// The range pasted over.
        Covered,
        /// The selection as it was.
        Kept,
    }

    /// Makes `change` to the spreadsheet, once the formula bar's change
    /// is in, as one step to undo; with [`Select::Covered`], the range it
    /// covered is selected. A change writing no cell is no step. False if
    /// it can't be made: the formula bar says why.
    fn apply(
        session: &mut Session,
        select_after: Select,
        change: impl FnOnce(&mut Spreadsheet, f64) -> Result<RangeChange, SheetError>,
    ) -> bool {
        if !commit(session) {
            return false;
        }
        if !editable(session) {
            return false;
        }
        let before = session.spreadsheet.clone();
        match change(&mut session.spreadsheet, now()) {
            Ok(done) if done.cells == 0 => true,
            Ok(done) => {
                kept_for_undo(session, before);
                let range = done.range;
                if select_after == Select::Covered && range.span.rows > 0 && range.span.columns > 0
                {
                    session.anchor = Place {
                        sheet: session.at.sheet,
                        row: range.row,
                        column: range.column,
                    };
                    session.at = Place {
                        sheet: session.at.sheet,
                        row: range.row + range.span.rows - 1,
                        column: range.column + range.span.columns - 1,
                    };
                }
                draw(session);
                select(session, session.at, Reach::Extend);
                changed(session);
                true
            }
            Err(error) => {
                session.signals.cell_problem.set(Some(problem_text(&error)));
                false
            }
        }
    }

    /// Goes back to the spreadsheet before the last change.
    pub(super) fn undo() {
        with_session(|session| step_back(session, Back::Undo));
    }

    /// Makes the last change undone again.
    pub(super) fn redo() {
        with_session(|session| step_back(session, Back::Redo));
    }

    /// Which way through the changes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Back {
        Undo,
        Redo,
    }

    /// Undoes or redoes a change.
    fn step_back(session: &mut Session, back: Back) {
        if !editable(session) {
            return;
        }
        // A change in the formula bar is dropped, as LibreOffice drops it.
        session.bar = Bar::AsCell;
        let (from, to) = match back {
            Back::Undo => (&mut session.undo, &mut session.redo),
            Back::Redo => (&mut session.redo, &mut session.undo),
        };
        let Some(spreadsheet) = from.pop() else {
            return;
        };
        to.push(std::mem::replace(&mut session.spreadsheet, spreadsheet));
        session.signals.can_undo.set(!session.undo.is_empty());
        session.signals.can_redo.set(!session.redo.is_empty());
        let names: Vec<String> = session
            .spreadsheet
            .sheets()
            .map(|sheet| sheet.name().to_owned())
            .collect();
        if session.at.sheet >= names.len() {
            session.at = Place {
                sheet: 0,
                row: 0,
                column: 0,
            };
        }
        session.signals.sheets.set(names);
        session.signals.shown_sheet.set(session.at.sheet);
        draw(session);
        select(session, session.at, Reach::Extend);
        changed(session);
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
            apply(session, Select::Kept, |spreadsheet, now| {
                spreadsheet.fill(sheet, range, fill, now)
            });
        });
    }

    /// Empties the selected range.
    fn clear_selected(session: &mut Session) {
        let range = range(session);
        let sheet = session.at.sheet;
        apply(session, Select::Kept, |spreadsheet, now| {
            spreadsheet.clear_range(sheet, range, now)
        });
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
        let clip = match session
            .spreadsheet
            .copy_range(session.at.sheet, range(session))
        {
            Ok(clip) => clip,
            Err(error) => {
                session.signals.cell_problem.set(Some(problem_text(&error)));
                return false;
            }
        };
        let text = clip.text();
        // A clipboard being written in its own event takes both.
        let _ = data.set_data("text/plain", &text);
        let _ = data.set_data("text/html", &clip.html());
        session.clip = Some((clip, text));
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
                apply(session, Select::Covered, |spreadsheet, now| {
                    spreadsheet.paste(sheet, start.row, start.column, &clip, now)
                });
                return;
            }
            let rows = html_table(&html).unwrap_or_else(|| larder_odf::read_tsv(&text));
            if rows.is_empty() {
                // Nothing to paste: a picture, files, or nothing at all.
                return;
            }
            apply(session, Select::Covered, |spreadsheet, now| {
                spreadsheet.paste_text(sheet, start.row, start.column, &rows, now)
            });
        });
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
        if !commit(session) || session.spreadsheet.sheets().nth(index).is_none() {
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
            reshape(session, |spreadsheet, now| match how {
                BandChange::Insert => spreadsheet
                    .insert_bands(sheet, bands, at, count, now)
                    .map(|_| ()),
                BandChange::Delete => spreadsheet
                    .delete_bands(sheet, bands, at, count, now)
                    .map(|_| ()),
            });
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
                let Some(shown) = session.spreadsheet.sheets().nth(sheet) else {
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
            apply(session, Select::Kept, |spreadsheet, now| {
                spreadsheet.sort_range(sheet, range, key, order, now)
            });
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
                .spreadsheet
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
            if reshape(session, |spreadsheet, _| {
                spreadsheet.add_sheet(count, &name).map(|_| ())
            }) {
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
                .spreadsheet
                .sheets()
                .nth(index)
                .is_some_and(|sheet| sheet.name() == name);
            same || reshape(session, |spreadsheet, _| {
                spreadsheet.rename_sheet(index, name)
            })
        })
        .unwrap_or(false)
    }

    /// Moves the sheet at `index` one place left or right.
    pub(super) fn move_sheet(index: usize, to: usize) {
        with_session(|session| {
            if reshape(session, |spreadsheet, _| {
                if spreadsheet.move_sheet(index, to) {
                    Ok(())
                } else {
                    Err(SheetError::NoSuchSheet)
                }
            }) {
                show(session, to);
            }
        });
    }

    /// Deletes the sheet at `index`, unless it is the only one; undo
    /// brings it back.
    pub(super) fn delete_sheet(index: usize) {
        with_session(|session| {
            if reshape(session, |spreadsheet, now| {
                spreadsheet.delete_sheet(index, now).map(|_| ())
            }) {
                let last = session.spreadsheet.sheets().count().saturating_sub(1);
                show(session, index.min(last));
            }
        });
    }

    /// Makes `change` to the spreadsheet's rows, columns or sheets, once
    /// the formula bar's change is in, as one step to undo, and draws it
    /// again. False if it can't be made: the page says why.
    fn reshape(
        session: &mut Session,
        change: impl FnOnce(&mut Spreadsheet, f64) -> Result<(), SheetError>,
    ) -> bool {
        if !commit(session) || !editable(session) {
            return false;
        }
        let before = session.spreadsheet.clone();
        match change(&mut session.spreadsheet, now()) {
            Ok(()) => {
                kept_for_undo(session, before);
                let names: Vec<String> = session
                    .spreadsheet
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
                session.signals.sheets.set(names);
                session.signals.shown_sheet.set(session.at.sheet);
                session.signals.cell_problem.set(None);
                draw(session);
                select(session, session.at, Reach::Extend);
                changed(session);
                true
            }
            Err(error) => {
                // Whatever the change did before it failed is undone.
                session.spreadsheet = before;
                session.signals.cell_problem.set(Some(problem_text(&error)));
                false
            }
        }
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
            if session.saving.is_some()
                || session.copying
                || session.edits == session.saved_edits
                || session.signals.state.get_untracked() == SaveState::Conflict
            {
                return None;
            }
            let Ok(bytes) = session.spreadsheet.to_bytes() else {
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
            let bytes = session.spreadsheet.to_bytes().ok()?;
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
