//! The spreadsheet editor (16.3a, D-099).
//!
//! The page first shows the server's preview; the browser then opens the
//! file itself (`larder-odf` in WASM) and draws a window of the sheet in
//! its place, moving the window as it scrolls. A cell is changed in the
//! formula bar: typed text is read as LibreOffice reads it, and formulas
//! are worked out again here. Saves go a few seconds after the last
//! change, over the version read (D-075), as the other editors' do.

use leptos::prelude::*;

use crate::document_editor::SaveState;

/// The spreadsheet at `path` of library `library_id`, editable: `html`
/// is the server's preview of `version`, shown until the file is open.
#[component]
pub fn SpreadsheetEditor(
    library_id: String,
    path: String,
    html: String,
    version: i64,
) -> impl IntoView {
    let state = RwSignal::new(SaveState::Loading);
    let copy_problem = RwSignal::new(None::<String>);
    let cell_problem = RwSignal::new(None::<String>);
    let cell_name = RwSignal::new("A1".to_owned());
    let sheets = RwSignal::new(Vec::<String>::new());
    let shown_sheet = RwSignal::new(0_usize);
    let grid = NodeRef::<leptos::html::Div>::new();
    let input = NodeRef::<leptos::html::Textarea>::new();
    let place = StoredValue::new((library_id, path));
    Effect::new(move |_| {
        if let (Some(grid), Some(input)) = (grid.get(), input.get()) {
            let (library, path) = place.get_value();
            client::start(client::Start {
                grid,
                input,
                library,
                path,
                version,
                signals: client::Signals {
                    state,
                    copy_problem,
                    cell_problem,
                    cell_name,
                    sheets,
                    shown_sheet,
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
                on:mousedown=client::grid_mouse_down on:keydown=client::grid_key
                on:dblclick=move |_| client::edit_cell() on:scroll=move |_| client::scrolled()
                inner_html=html></div>
            <nav class="sheet-tabs" aria-label="Sheets">
                <For each=move || sheets.get().into_iter().enumerate() key=|(at, name)| (*at, name.clone())
                    let:((at, name))>
                    <button type="button" class="sheet-tab" class:shown=move || shown_sheet.get() == at
                        on:click=move |_| client::show_sheet(at)>{name}</button>
                </For>
            </nav>
        </div>
    }
}

/// The page's side, in the browser.
mod client {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use larder_odf::Limits;
    use larder_odf::MAX_COLUMNS;
    use larder_odf::MAX_ROWS;
    use larder_odf::MAX_WINDOW_COLUMNS;
    use larder_odf::MAX_WINDOW_ROWS;
    use larder_odf::Spreadsheet;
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
    use crate::format;

    /// The rows a window draws.
    const WINDOW_ROWS: u32 = 200;

    /// The columns a window draws.
    const WINDOW_COLUMNS: u32 = 40;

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
    }

    /// What the page hands over to start editing.
    pub(super) struct Start {
        pub(super) grid: web_sys::HtmlDivElement,
        pub(super) input: web_sys::HtmlTextAreaElement,
        pub(super) library: String,
        pub(super) path: String,
        pub(super) version: i64,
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
        /// The selected cell.
        at: Place,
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
        /// The version it goes over; `None` for a new file.
        base: Option<i64>,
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

    /// Where a copy of the file at `path` goes, named for now.
    fn copy_of(path: &str) -> String {
        document_editor::copy_name(path, &document_editor::stamp(&js_sys::Date::new_0()))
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
            signals,
        } = start;
        leptos::task::spawn_local(async move {
            let bytes = match document_editor::fetch_version(&library, &path, version).await {
                Ok(bytes) => bytes,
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
                    at: Place {
                        sheet: 0,
                        row: 0,
                        column: 0,
                    },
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
                select(session, session.at);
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
            if session.signals.state.get_untracked() == SaveState::Conflict {
                return Some(LastSave {
                    bytes,
                    library: session.library.clone(),
                    path: copy_of(&session.path),
                    base: None,
                });
            }
            Some(LastSave {
                bytes,
                library: session.library.clone(),
                path: session.path.clone(),
                base: Some(session.base),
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
            mut path,
            mut base,
        } = last;
        for _ in 0..2 {
            match document_editor::put_file(&library, &path, &bytes, base).await {
                Ok(_) => return,
                // A copy's name is taken only if it was just saved.
                Err(Put::Conflict) if base.is_none() => return,
                Err(Put::Conflict) => {
                    path = copy_of(&path);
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

    /// Selects the cell at `at`: the window moves to show it, and the
    /// formula bar shows what it holds.
    fn select(session: &mut Session, at: Place) {
        mark(session, session.at, Mark::Plain);
        session.at = at;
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
        session.signals.cell_name.set(format!(
            "{}{}",
            larder_odf::column_letters(at.column),
            u64::from(at.row) + 1
        ));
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
        match session
            .spreadsheet
            .enter(at.sheet, at.row, at.column, &text, now())
        {
            Ok(_) => {
                session.bar = Bar::AsCell;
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
                select(session, at);
            } else {
                // The formula bar keeps the change, to be put right.
                event.prevent_default();
            }
        });
    }

    /// Moves the selection by `rows` and `columns`, within the sheet.
    fn step(session: &mut Session, rows: i64, columns: i64) {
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
        select(session, at);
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
        with_session(|session| {
            let handled = match key.as_str() {
                "ArrowUp" => {
                    step(session, -1, 0);
                    true
                }
                "ArrowDown" | "Enter" => {
                    step(session, if event.shift_key() { -1 } else { 1 }, 0);
                    true
                }
                "ArrowLeft" => {
                    step(session, 0, -1);
                    true
                }
                "ArrowRight" => {
                    step(session, 0, 1);
                    true
                }
                "Tab" => {
                    step(session, 0, if event.shift_key() { -1 } else { 1 });
                    true
                }
                "Delete" | "Backspace" if editable(session) => {
                    session.input.set_value("");
                    session.bar = Bar::Changed;
                    commit(session);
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
                    select(session, session.at);
                    // The grid takes keys again; focusing it can't fail.
                    let _ = session.grid.focus();
                    return;
                }
                _ => return,
            };
            event.prevent_default();
            if commit(session) {
                step(session, rows, columns);
                // The grid takes keys again; focusing it can't fail.
                let _ = session.grid.focus();
            }
        });
    }

    /// Shows the sheet `index`.
    pub(super) fn show_sheet(index: usize) {
        with_session(|session| {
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
            select(session, session.at);
            session.signals.shown_sheet.set(index);
            // The grid takes keys; focusing it can't fail.
            let _ = session.grid.focus();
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
                base: session.base,
                edits: session.edits,
                after_save: Rc::clone(&session.after_save),
            })
        })
        .flatten() else {
            return;
        };
        leptos::task::spawn_local(async move {
            let outcome =
                document_editor::put_file(&job.library, &job.path, &job.bytes, Some(job.base))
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
                        base: Some(version),
                    }),
                    Err(Put::Conflict) => Some(LastSave {
                        bytes: later.unwrap_or(job.bytes),
                        path: copy_of(&job.path),
                        library: job.library,
                        base: None,
                    }),
                    Err(Put::Failed(_)) => Some(LastSave {
                        bytes: later.unwrap_or(job.bytes),
                        library: job.library,
                        path: job.path,
                        base: Some(job.base),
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
    /// copy.
    pub(super) fn keep_copy() {
        let Some((bytes, library, copy)) = with_session(|session| {
            if session.copying {
                return None;
            }
            let bytes = session.spreadsheet.to_bytes().ok()?;
            session.copying = true;
            session.signals.copy_problem.set(None);
            Some((bytes, session.library.clone(), copy_of(&session.path)))
        })
        .flatten() else {
            return;
        };
        let started = generation();
        leptos::task::spawn_local(async move {
            let saved = document_editor::put_file(&library, &copy, &bytes, None)
                .await
                .is_ok();
            if generation() != started {
                // The page went while the copy was saving: tried again,
                // where nobody can be told.
                if !saved {
                    save_on_leaving(LastSave {
                        bytes,
                        library,
                        path: copy,
                        base: None,
                    })
                    .await;
                }
                return;
            }
            with_session(|session| {
                session.copying = false;
                if saved {
                    session.saved_edits = session.edits;
                    session.signals.state.set(SaveState::Saved);
                } else {
                    // Still in conflict: the buttons stay, to try again.
                    session.signals.copy_problem.set(Some(
                        "The copy could not be saved. Please try again.".to_owned(),
                    ));
                }
            });
            if saved {
                // If the browser refuses, the page stays.
                let _ = prelude::window()
                    .location()
                    .assign(&format::file_href(&library, &copy));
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
