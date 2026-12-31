//! The plain editor for text, Markdown, CSV and code files (14.3, D-087).
//!
//! A text area holding the whole file, as the server read it. Saves go a
//! few seconds after the last edit, over the version read (D-075), as the
//! document editor's do; a save over a newer version stops, and the edits
//! can go to a copy. Markdown has its page drawn beside it, with the
//! viewer's renderer (D-028), here in the browser.

use std::time::Duration;

use leptos::prelude::*;

use crate::document_editor::SaveState;

/// How long after the last keystroke the Markdown preview is drawn again.
const PREVIEW_DELAY: Duration = Duration::from_millis(300);

/// What the editor starts from, kept for when its text area is there.
#[derive(Debug, Clone)]
struct Opened {
    library: String,
    path: String,
    /// The text, with "\n" line ends.
    text: String,
}

/// The text file at `path` of library `library_id`, editable: `source` is
/// all of it, at `version`, with one kind of line end (the server checks).
/// `markdown` puts its page beside it.
#[component]
pub fn TextEditor(
    library_id: String,
    path: String,
    source: String,
    version: i64,
    markdown: bool,
) -> impl IntoView {
    let state = RwSignal::new(SaveState::Loading);
    let copy_problem = RwSignal::new(None::<String>);
    let area = NodeRef::<leptos::html::Textarea>::new();
    // A text area gives back its text with "\n" line ends; a file written
    // with "\r\n" is saved with them again.
    let crlf = source.contains("\r\n");
    let shown = source.replace("\r\n", "\n");
    let preview = RwSignal::new(markdown.then(|| crate::markdown::render(&shown)));
    // The page's HTML drops a first line end in a text area: one more goes
    // before the text, which `start` then sets exactly.
    let first_drawn = if shown.is_empty() {
        String::new()
    } else {
        format!("\n{shown}")
    };
    let opened = StoredValue::new(Opened {
        library: library_id,
        path,
        text: shown,
    });
    Effect::new(move |_| {
        if let Some(element) = area.get() {
            let Opened {
                library,
                path,
                text,
            } = opened.get_value();
            client::start(client::Start {
                area: element,
                library,
                path,
                text,
                version,
                crlf,
                state,
                preview,
                copy_problem,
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
    let preview_pane = markdown.then(|| {
        view! {
            <article class="preview-markdown text-preview" aria-label="Preview"
                inner_html=move || preview.get().unwrap_or_default()></article>
        }
    });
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
        <div class="text-editor" class:with-preview=markdown>
            <textarea class="text-area" node_ref=area spellcheck="false" aria-label="Text"
                readonly=move || matches!(state.get(), SaveState::Loading | SaveState::Conflict)
                on:input=move |_| client::edited()
                on:keydown=client::key_down>
                {first_drawn}
            </textarea>
            {preview_pane}
        </div>
    }
}

/// Leaves the editor for `href` once the edits are saved; if they can't
/// be, the editor stays and says why.
pub fn finish(href: String) {
    client::finish(href);
}

/// The page's side, in the browser.
mod client {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use leptos::prelude;
    use leptos::prelude::GetUntracked;
    use leptos::prelude::RwSignal;
    use leptos::prelude::Set;
    use leptos::prelude::TimeoutHandle;

    use super::PREVIEW_DELAY;
    use crate::document_editor::Put;
    use crate::document_editor::RETRY_DELAY;
    use crate::document_editor::SAVE_DELAY;
    use crate::document_editor::SaveState;
    use crate::document_editor::put_file;
    use crate::files_api::EDIT_TEXT_BYTES;
    use crate::format;

    thread_local! {
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
        /// Counts starts and stops, so a timer or save that ends after its
        /// page has gone is dropped.
        static GENERATION: RefCell<u64> = const { RefCell::new(0) };
    }

    /// The file being edited.
    struct Session {
        area: web_sys::HtmlTextAreaElement,
        library: String,
        path: String,
        /// Whether lines end with "\r\n" in the file.
        crlf: bool,
        /// The version saves go over.
        base: i64,
        /// Edits made, and how many of them are saved.
        edits: u64,
        saved_edits: u64,
        /// The edits the save on its way holds.
        saving: Option<u64>,
        /// A copy is being saved.
        copying: bool,
        /// Bytes to save over what the save on its way makes: the page
        /// went while it was saving.
        after_save: Rc<RefCell<Option<Vec<u8>>>>,
        /// Where to go once every edit is saved ("Done").
        then_go: Option<String>,
        state: RwSignal<SaveState>,
        preview: RwSignal<Option<String>>,
        copy_problem: RwSignal<Option<String>>,
        save_timer: Option<TimeoutHandle>,
        preview_timer: Option<TimeoutHandle>,
    }

    /// What the page hands over to start editing.
    pub(super) struct Start {
        pub(super) area: web_sys::HtmlTextAreaElement,
        pub(super) library: String,
        pub(super) path: String,
        /// The text, with "\n" line ends.
        pub(super) text: String,
        pub(super) version: i64,
        pub(super) crlf: bool,
        pub(super) state: RwSignal<SaveState>,
        pub(super) preview: RwSignal<Option<String>>,
        pub(super) copy_problem: RwSignal<Option<String>>,
    }

    /// A save handed to the browser's background.
    struct Job {
        bytes: Vec<u8>,
        library: String,
        path: String,
        base: i64,
        /// The edits it holds.
        edits: u64,
        after_save: Rc<RefCell<Option<Vec<u8>>>>,
    }

    /// A copy of the text, saved beside the file.
    struct CopyJob {
        bytes: Vec<u8>,
        library: String,
        copy: String,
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

    /// The text as the file holds it.
    fn bytes_of(session: &Session) -> Vec<u8> {
        let text = session.area.value();
        if session.crlf {
            text.replace('\n', "\r\n").into_bytes()
        } else {
            text.into_bytes()
        }
    }

    /// Where a copy of the file at `path` goes, named for now.
    fn copy_of(path: &str) -> String {
        crate::document_editor::copy_name(
            path,
            &crate::document_editor::stamp(&js_sys::Date::new_0()),
        )
    }

    /// Starts editing in the page's text area.
    pub(super) fn start(start: Start) {
        next_generation();
        // Exactly the file: the page's HTML may not hold it exactly.
        start.area.set_value(&start.text);
        SESSION.with(|session| {
            *session.borrow_mut() = Some(Session {
                area: start.area,
                library: start.library,
                path: start.path,
                crlf: start.crlf,
                base: start.version,
                edits: 0,
                saved_edits: 0,
                saving: None,
                copying: false,
                after_save: Rc::default(),
                then_go: None,
                state: start.state,
                preview: start.preview,
                copy_problem: start.copy_problem,
                save_timer: None,
                preview_timer: None,
            });
        });
        start.state.set(SaveState::Saved);
    }

    /// The page is going: edits not yet saved are saved now.
    pub(super) fn stop() {
        let last = with_session(|session| {
            clear(&mut session.save_timer);
            clear(&mut session.preview_timer);
            if session.edits == session.saved_edits || session.copying {
                return None;
            }
            if let Some(saving) = session.saving {
                // Saved over what the save on its way makes, or with it if
                // that fails.
                if saving != session.edits {
                    *session.after_save.borrow_mut() = Some(bytes_of(session));
                }
                return None;
            }
            if session.state.get_untracked() == SaveState::Conflict {
                // Someone else's version is newer: the edits go to a copy.
                return Some(LastSave {
                    bytes: bytes_of(session),
                    library: session.library.clone(),
                    path: copy_of(&session.path),
                    base: None,
                });
            }
            Some(LastSave {
                bytes: bytes_of(session),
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

    /// Saves the edits of a page that has gone, where nobody can be told:
    /// tried twice, and into a copy if the file changed meanwhile or the
    /// text is now larger than the editor takes.
    async fn save_on_leaving(last: LastSave) {
        let LastSave {
            bytes,
            library,
            mut path,
            mut base,
        } = last;
        if bytes.len() > EDIT_TEXT_BYTES {
            path = copy_of(&path);
            base = None;
        }
        for _ in 0..2 {
            match put_file(&library, &path, &bytes, base).await {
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

    /// The text changed.
    pub(super) fn edited() {
        let started = generation();
        with_session(|session| {
            session.edits += 1;
            session.then_go = None;
            if session.saving.is_none()
                && !matches!(
                    session.state.get_untracked(),
                    SaveState::Conflict | SaveState::Failed(_)
                )
            {
                session.state.set(SaveState::Unsaved);
            }
            clear(&mut session.save_timer);
            session.save_timer = later(started, SAVE_DELAY, save);
            if session.preview.get_untracked().is_some() {
                clear(&mut session.preview_timer);
                session.preview_timer = after(started, PREVIEW_DELAY, draw_preview);
            }
        });
    }

    /// Runs `then` after `delay` milliseconds, if the page is still the
    /// one of `started`.
    fn later(started: u64, delay: i32, then: fn()) -> Option<TimeoutHandle> {
        let delay = Duration::from_millis(u64::try_from(delay).unwrap_or_default());
        after(started, delay, then)
    }

    /// Runs `then` after `delay`, if the page is still the one of
    /// `started`.
    fn after(started: u64, delay: Duration, then: fn()) -> Option<TimeoutHandle> {
        prelude::set_timeout_with_handle(
            move || {
                if generation() == started {
                    then();
                }
            },
            delay,
        )
        // A browser that can't set a timer: the edits are saved by Ctrl+S,
        // "Done" or leaving the page.
        .ok()
    }

    /// Draws the Markdown again from the text.
    fn draw_preview() {
        with_session(|session| {
            session.preview_timer = None;
            let html = crate::markdown::render(&session.area.value());
            session.preview.set(Some(html));
        });
    }

    /// Ctrl+S (⌘S) saves now, not the page.
    pub(super) fn key_down(event: web_sys::KeyboardEvent) {
        if (event.ctrl_key() || event.meta_key()) && event.key().eq_ignore_ascii_case("s") {
            event.prevent_default();
            save();
        }
    }

    /// Goes to `href` once every edit is saved.
    pub(super) fn finish(href: String) {
        let now = with_session(|session| {
            if session.edits == session.saved_edits && session.saving.is_none() {
                return true;
            }
            session.then_go = Some(href.clone());
            false
        });
        match now {
            Some(false) => save(),
            // Saved, or no editor: go.
            Some(true) | None => go(&href),
        }
    }

    /// Goes to `href`, a page of the app, without loading the page again.
    fn go(href: &str) {
        crate::navigation::go(href);
    }

    /// Saves the text over the version read, unless a save is on its way
    /// or someone else's is newer.
    fn save() {
        let started = generation();
        let Some(job) = with_session(|session| {
            clear(&mut session.save_timer);
            if session.saving.is_some()
                || session.copying
                || session.edits == session.saved_edits
                || session.state.get_untracked() == SaveState::Conflict
            {
                return None;
            }
            let bytes = bytes_of(session);
            if bytes.len() > EDIT_TEXT_BYTES {
                session.then_go = None;
                session.state.set(SaveState::Failed(
                    "Not saved: the file is larger than Larder edits here (1 MiB).".to_owned(),
                ));
                return None;
            }
            session.saving = Some(session.edits);
            session.state.set(SaveState::Saving);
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
            let outcome = put_file(&job.library, &job.path, &job.bytes, Some(job.base)).await;
            if generation() != started {
                // The page went while saving: its last edits are saved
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
            let go_to = with_session(|session| {
                session.saving = None;
                match outcome {
                    Ok(version) => {
                        session.base = version;
                        session.saved_edits = job.edits;
                        if session.edits == job.edits {
                            session.state.set(SaveState::Saved);
                            return session.then_go.take();
                        }
                        session.state.set(SaveState::Unsaved);
                        session.save_timer = later(started, SAVE_DELAY, save);
                    }
                    Err(Put::Conflict) => {
                        session.then_go = None;
                        session.state.set(SaveState::Conflict);
                    }
                    Err(Put::Failed(message)) => {
                        session.then_go = None;
                        session.state.set(SaveState::Failed(message));
                        session.save_timer = later(started, RETRY_DELAY, save);
                    }
                }
                None
            })
            .flatten();
            if let Some(href) = go_to {
                go(&href);
            }
        });
    }

    /// Saves the text as a copy beside the file, then opens the copy.
    pub(super) fn keep_copy() {
        let Some(job) = with_session(|session| {
            if session.copying {
                return None;
            }
            session.copying = true;
            session.copy_problem.set(None);
            Some(CopyJob {
                bytes: bytes_of(session),
                library: session.library.clone(),
                copy: copy_of(&session.path),
            })
        })
        .flatten() else {
            return;
        };
        let started = generation();
        leptos::task::spawn_local(async move {
            let saved = put_file(&job.library, &job.copy, &job.bytes, None)
                .await
                .is_ok();
            if generation() != started {
                return;
            }
            with_session(|session| {
                session.copying = false;
                if saved {
                    session.saved_edits = session.edits;
                    // The copy opens next: this page takes no more
                    // changes, which would go to the file left behind.
                    session.state.set(SaveState::Loading);
                } else {
                    // Still in conflict: the buttons stay, to try again.
                    session.copy_problem.set(Some(
                        "The copy could not be saved. Please try again.".to_owned(),
                    ));
                }
            });
            if saved {
                go(&format::file_href(&job.library, &job.copy));
            }
        });
    }

    /// Drops the edits and shows the file as it is now.
    pub(super) fn reload() {
        with_session(|session| {
            session.saved_edits = session.edits;
            session.state.set(SaveState::Saved);
        });
        // If the browser refuses, the page stays as it is.
        let _ = prelude::window().location().reload();
    }
}
