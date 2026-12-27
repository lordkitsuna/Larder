//! The upload queue (D-018): files picked or dropped on a folder go to the
//! upload worker (`public/upload-worker.js`), and a panel in the corner of
//! every signed-in page shows their progress. The queue belongs to the frame,
//! so uploads continue while the user moves between folders and libraries.
//!
//! The browser objects (worker, files) are only touched from event handlers,
//! which never run on the server.

use std::collections::HashMap;
use std::collections::HashSet;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;

use crate::format::format_size;
use crate::format::join_path;

/// Where one upload stands.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JobState {
    Waiting,
    Sending,
    Done,
    Failed(String),
    Cancelled,
}

/// One file (or empty folder) in the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadJob {
    pub id: u32,
    /// Path below the folder it was dropped on, e.g. `trip/day 1.jpg`.
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    /// Bytes hashed and either found on the server or sent.
    pub done: u64,
    /// Bytes actually sent, once done; less than `size` when the server
    /// already had some of the chunks.
    pub sent: u64,
    pub state: JobState,
}

impl UploadJob {
    fn is_active(&self) -> bool {
        matches!(self.state, JobState::Waiting | JobState::Sending)
    }
}

/// Something picked or dropped: a file, or a folder with nothing in it.
pub struct UploadItem {
    /// Path below the target folder, `/`-separated.
    pub relative: String,
    /// `None` for an empty folder.
    pub file: Option<web_sys::File>,
    /// Why the item can't be uploaded (it could not be read).
    pub problem: Option<String>,
}

/// The queue, provided as context by the frame.
#[derive(Clone, Copy)]
pub struct Uploads {
    pub jobs: RwSignal<Vec<UploadJob>>,
    /// Goes up as files arrive (at most once a second, and when the queue
    /// empties), so folder views can refresh.
    pub landed: RwSignal<u64>,
    /// An upload failed for want of space (D-059).
    pub out_of_space: RwSignal<bool>,
}

thread_local! {
    /// The browser side of the queue. A page has one queue and WASM one
    /// thread; the server never touches it.
    static BROWSER: std::cell::RefCell<Browser> = std::cell::RefCell::default();
}

fn browser<T>(use_it: impl FnOnce(&mut Browser) -> T) -> T {
    BROWSER.with(|cell| use_it(&mut cell.borrow_mut()))
}

type MessageHandler = Closure<dyn FnMut(web_sys::MessageEvent)>;
type ErrorHandler = Closure<dyn FnMut(web_sys::Event)>;

/// The running worker and its event handlers (kept alive with it).
struct Worker {
    worker: web_sys::Worker,
    _on_message: MessageHandler,
    _on_error: ErrorHandler,
}

#[derive(Default)]
struct Browser {
    worker: Option<Worker>,
    /// The last ended worker: its handlers may be running when it ends, so
    /// they are only dropped when the next one ends.
    retired: Option<Worker>,
    /// Messages of unfinished jobs, kept to send again on retry.
    messages: HashMap<u32, JsValue>,
    next_id: u32,
    /// `Date.now()` of the last `landed` bump.
    last_landed: f64,
}

impl Uploads {
    pub fn new() -> Self {
        Self {
            jobs: RwSignal::new(Vec::new()),
            landed: RwSignal::new(0),
            out_of_space: RwSignal::new(false),
        }
    }

    /// Whether anything is waiting or being sent.
    pub fn is_busy(&self) -> bool {
        self.jobs
            .try_with(|jobs| jobs.iter().any(UploadJob::is_active))
            .unwrap_or(false)
    }

    /// Queues `items` for the folder `folder` of `library`. Missing folders
    /// on the way are created by the first job that needs them.
    pub fn add(&self, library: &str, folder: &str, items: Vec<UploadItem>) {
        let items = items
            .into_iter()
            .map(|item| {
                let relative = item.relative.clone();
                (item, relative)
            })
            .collect();
        self.enqueue(library, folder, items, None);
    }

    /// Queues `items` for a folder of an encrypted library (D-041): each
    /// name on their paths is replaced by its hash, the sealed names are
    /// stored first, and the worker seals the chunks with `key`.
    pub async fn add_sealed(
        &self,
        library: &str,
        folder: &str,
        items: Vec<UploadItem>,
        key: &larder_crypto::Key,
    ) {
        let keys = larder_crypto::LibraryKeys::new(key);
        let mut known = HashSet::new();
        let mut names = String::new();
        let items: Vec<(UploadItem, String)> = items
            .into_iter()
            .map(|item| {
                let hashed = item
                    .relative
                    .split('/')
                    .filter(|name| !name.is_empty())
                    .map(|name| {
                        let (hash, sealed) = crate::encryption::seal_new_name(&keys, name);
                        if known.insert(hash.clone()) {
                            names.push_str(&format!("{hash}:{sealed}\n"));
                        }
                        hash
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                (item, hashed)
            })
            .collect();
        if let Err(error) = crate::encryption::keep_sealed_names(library.to_owned(), names).await {
            let problem = crate::auth::error_message(&error);
            let items = items.into_iter().map(|(item, _)| item).collect();
            self.add_sealed_failed(library, folder, items, &problem);
            return;
        }
        let key = crate::encryption::to_hex(&key.to_bytes());
        self.enqueue(library, folder, items, Some(&key));
    }

    /// Lists `items` as failed with `problem`, sending nothing.
    pub fn add_sealed_failed(
        &self,
        library: &str,
        folder: &str,
        items: Vec<UploadItem>,
        problem: &str,
    ) {
        let items = items
            .into_iter()
            .map(|mut item| {
                item.problem = Some(problem.to_owned());
                let relative = item.relative.clone();
                (item, relative)
            })
            .collect();
        self.enqueue(library, folder, items, None);
    }

    /// Queues items, each with its path below `folder` as the server names
    /// it; `key` seals the chunks (encrypted libraries).
    fn enqueue(
        &self,
        library: &str,
        folder: &str,
        items: Vec<(UploadItem, String)>,
        key: Option<&str>,
    ) {
        let mut jobs = Vec::new();
        for (item, relative) in items {
            let path = join_path(folder, &relative);
            let id = browser(|browser| browser.next_id);
            browser(|browser| browser.next_id += 1);
            let size = item.file.as_ref().map_or(0, |file| file.size() as u64);
            let mut job = UploadJob {
                id,
                name: item.relative.clone(),
                is_folder: item.file.is_none(),
                size,
                done: 0,
                sent: 0,
                state: JobState::Waiting,
            };
            if let Some(problem) = item.problem {
                job.state = JobState::Failed(problem);
                jobs.push(job);
                continue;
            }
            // Every job names the folder it needs: the worker runs several
            // at once and asks for each folder once, and a job retried on
            // its own must not depend on another having made it.
            let make_folder = match &item.file {
                None => Some(path.clone()),
                Some(_) => parent_of(&path).filter(|parent| parent != folder),
            };
            let message = message(
                id,
                library,
                make_folder.as_deref(),
                item.file.as_ref().map(|_| path.as_str()),
                item.file.as_ref(),
                key,
            );
            browser(|browser| _ = browser.messages.insert(id, message));
            jobs.push(job);
        }
        let ids: Vec<u32> = jobs
            .iter()
            .filter(|job| job.state == JobState::Waiting)
            .map(|job| job.id)
            .collect();
        self.jobs.update(|list| list.extend(jobs));
        for id in ids {
            self.send(id);
        }
    }

    /// Sends a failed or cancelled job again; chunks the server already has
    /// are skipped, so it resumes where it stopped.
    pub fn retry(&self, id: u32) {
        self.jobs.update(|jobs| {
            if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
                job.state = JobState::Waiting;
                job.done = 0;
            }
        });
        self.send(id);
    }

    /// Stops everything: the worker is ended, which aborts its requests.
    pub fn cancel_all(&self) {
        self.end_worker(&JobState::Cancelled);
    }

    fn stop_worker(&self, problem: &str) {
        self.end_worker(&JobState::Failed(problem.trim().to_owned()));
    }

    /// Ends the worker; its unfinished jobs get `state`.
    fn end_worker(&self, state: &JobState) {
        browser(|browser| {
            if let Some(worker) = browser.worker.take() {
                worker.worker.terminate();
                browser.retired = Some(worker);
            }
        });
        self.jobs.update(|jobs| {
            for job in jobs.iter_mut().filter(|job| job.is_active()) {
                job.state = state.clone();
            }
        });
        // The queue is empty now: files that landed since the last
        // (throttled) bump are shown too.
        self.landed.update(|count| *count += 1);
    }

    /// Empties the list; only when nothing is active.
    pub fn clear(&self) {
        if !self.is_busy() {
            self.jobs.set(Vec::new());
            self.out_of_space.set(false);
            browser(|browser| browser.messages.clear());
        }
    }

    fn send(&self, id: u32) {
        let Some(message) = browser(|browser| browser.messages.get(&id).cloned()) else {
            return;
        };
        let worker = self.worker();
        if let Some(worker) = worker
            && worker.post_message(&message).is_ok()
        {
            return;
        }
        self.update(id, |job| {
            job.state = JobState::Failed("The upload worker could not be started.".to_owned());
        });
    }

    /// The worker, started on first use.
    fn worker(&self) -> Option<web_sys::Worker> {
        if let Some(worker) =
            browser(|browser| browser.worker.as_ref().map(|worker| worker.worker.clone()))
        {
            return Some(worker);
        }
        let options = web_sys::WorkerOptions::new();
        options.set_type(web_sys::WorkerType::Module);
        let worker = web_sys::Worker::new_with_options("/upload-worker.js", &options).ok()?;
        let uploads = *self;
        let on_message: MessageHandler = Closure::new(move |event: web_sys::MessageEvent| {
            uploads.receive(&event.data());
        });
        // The worker failed to load or threw outside a job: everything it had
        // fails, and the next upload or retry starts a new worker.
        let on_error: ErrorHandler = Closure::new(move |event: web_sys::Event| {
            let detail = js_sys::Reflect::get(&event, &JsValue::from_str("message"))
                .ok()
                .and_then(|message| message.as_string())
                .unwrap_or_default();
            uploads.stop_worker(&format!("The upload worker failed. {detail}"));
        });
        worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        browser(|browser| {
            browser.worker = Some(Worker {
                worker: worker.clone(),
                _on_message: on_message,
                _on_error: on_error,
            });
        });
        Some(worker)
    }

    fn receive(&self, data: &JsValue) {
        let field = |name: &str| js_sys::Reflect::get(data, &JsValue::from_str(name)).ok();
        let number = |name: &str| field(name).and_then(|value| value.as_f64());
        let Some(id) = number("id").map(|id| id as u32) else {
            return;
        };
        match field("kind").and_then(|kind| kind.as_string()).as_deref() {
            Some("progress") => self.update(id, |job| {
                job.state = JobState::Sending;
                job.done = number("done").unwrap_or_default() as u64;
            }),
            Some("done") => {
                self.update(id, |job| {
                    job.done = job.size;
                    job.sent = number("sent").unwrap_or_default() as u64;
                    job.state = JobState::Done;
                });
                browser(|browser| _ = browser.messages.remove(&id));
                let now = js_sys::Date::now();
                let due = browser(|browser| now - browser.last_landed >= 1000.0);
                if due || !self.is_busy() {
                    browser(|browser| browser.last_landed = now);
                    self.landed.update(|count| *count += 1);
                }
            }
            Some("error") => {
                let message = field("message")
                    .and_then(|message| message.as_string())
                    .unwrap_or_else(|| "The upload failed.".to_owned());
                if field("space").and_then(|space| space.as_bool()) == Some(true) {
                    self.out_of_space.set(true);
                }
                self.update(id, |job| job.state = JobState::Failed(message));
                if !self.is_busy() {
                    self.landed.update(|count| *count += 1);
                }
            }
            _ => {}
        }
    }

    fn update(&self, id: u32, change: impl FnOnce(&mut UploadJob)) {
        self.jobs.update(|jobs| {
            if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
                change(job);
            }
        });
    }
}

impl Default for Uploads {
    fn default() -> Self {
        Self::new()
    }
}

/// The message for the worker (see the top of `upload-worker.js`).
fn message(
    id: u32,
    library: &str,
    folder: Option<&str>,
    path: Option<&str>,
    file: Option<&web_sys::File>,
    key: Option<&str>,
) -> JsValue {
    let object = js_sys::Object::new();
    let set = |name: &str, value: JsValue| {
        // Setting a property of a fresh plain object cannot fail.
        let _ = js_sys::Reflect::set(&object, &JsValue::from_str(name), &value);
    };
    let text = |value: Option<&str>| value.map_or(JsValue::NULL, JsValue::from_str);
    set("id", JsValue::from(id));
    set("library", JsValue::from_str(library));
    set("folder", text(folder));
    set("path", text(path));
    set(
        "file",
        file.map_or(JsValue::NULL, |file| file.clone().into()),
    );
    set("key", text(key));
    object.into()
}

/// `/a/b/c` → `/a/b`; `/a` → `/`; `/` → none.
fn parent_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    let (parent, _) = trimmed.rsplit_once('/')?;
    Some(if parent.is_empty() {
        "/".to_owned()
    } else {
        parent.to_owned()
    })
}

/// The files picked in an `<input type="file">`; with `webkitdirectory`, their
/// paths keep the chosen folder's name and structure.
pub fn picked_items(input: &web_sys::HtmlInputElement) -> Vec<UploadItem> {
    let Some(files) = input.files() else {
        return Vec::new();
    };
    (0..files.length())
        .filter_map(|index| files.get(index))
        .map(|file| {
            // Not in web-sys: set by `webkitdirectory` inputs, else empty.
            let relative = js_sys::Reflect::get(&file, &JsValue::from_str("webkitRelativePath"))
                .ok()
                .and_then(|value| value.as_string())
                .unwrap_or_default();
            UploadItem {
                relative: if relative.is_empty() {
                    file.name()
                } else {
                    relative
                },
                file: Some(file),
                problem: None,
            }
        })
        .collect()
}

/// What was dropped, taken while the drop event is handled (the data is gone
/// afterwards): file-system entries where the browser offers them, so folders
/// can be walked, else plain files.
pub enum Dropped {
    Entry(web_sys::FileSystemEntry),
    File(web_sys::File),
}

/// Takes the dropped things out of the event's data; [`dropped_items`] then
/// reads them.
pub fn dropped_entries(transfer: &web_sys::DataTransfer) -> Vec<Dropped> {
    let items = transfer.items();
    (0..items.length())
        .filter_map(|index| items.get(index))
        .filter(|item| item.kind() == "file")
        .filter_map(|item| match item.webkit_get_as_entry() {
            Ok(Some(entry)) => Some(Dropped::Entry(entry)),
            _ => item.get_as_file().ok().flatten().map(Dropped::File),
        })
        .collect()
}

/// Walks dropped files and folders. Folders with nothing inside become items
/// of their own so they are created too.
pub async fn dropped_items(dropped: Vec<Dropped>) -> Vec<UploadItem> {
    let mut items = Vec::new();
    let mut stack: Vec<(web_sys::FileSystemEntry, String)> = Vec::new();
    for thing in dropped.into_iter().rev() {
        match thing {
            Dropped::Entry(entry) => {
                let name = entry.name();
                stack.push((entry, name));
            }
            Dropped::File(file) => items.push(UploadItem {
                relative: file.name(),
                file: Some(file),
                problem: None,
            }),
        }
    }
    items.reverse();
    while let Some((entry, relative)) = stack.pop() {
        if entry.is_directory() {
            let reader = entry
                .unchecked_into::<web_sys::FileSystemDirectoryEntry>()
                .create_reader();
            let mut children = Vec::new();
            loop {
                match read_entries(&reader).await {
                    Ok(batch) if batch.is_empty() => break,
                    Ok(batch) => children.extend(batch),
                    Err(()) => {
                        items.push(UploadItem {
                            relative: relative.clone(),
                            file: None,
                            problem: Some("The folder could not be read.".to_owned()),
                        });
                        break;
                    }
                }
            }
            if children.is_empty() {
                items.push(UploadItem {
                    relative,
                    file: None,
                    problem: None,
                });
                continue;
            }
            for child in children.into_iter().rev() {
                let path = format!("{relative}/{}", child.name());
                stack.push((child, path));
            }
        } else {
            let file = read_file(entry.unchecked_ref()).await;
            items.push(UploadItem {
                relative,
                problem: file
                    .is_none()
                    .then(|| "The file could not be read.".to_owned()),
                file,
            });
        }
    }
    items
}

/// One batch of a folder's entries; empty when all were read.
async fn read_entries(
    reader: &web_sys::FileSystemDirectoryReader,
) -> Result<Vec<web_sys::FileSystemEntry>, ()> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        if reader
            .read_entries_with_callback_and_callback(&resolve, &reject)
            .is_err()
        {
            let _ = reject.call0(&JsValue::NULL);
        }
    });
    let array = wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(|_| ())?;
    Ok(js_sys::Array::from(&array)
        .iter()
        .map(JsCast::unchecked_into)
        .collect())
}

async fn read_file(entry: &web_sys::FileSystemFileEntry) -> Option<web_sys::File> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        entry.file_with_callback_and_callback(&resolve, &reject);
    });
    wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .ok()
        .map(JsCast::unchecked_into)
}

/// The upload panel in the bottom right corner, while the queue has jobs.
#[component]
pub fn UploadPanel() -> impl IntoView {
    let uploads = expect_context::<Uploads>();
    let collapsed = RwSignal::new(false);
    let summary = move || {
        uploads.jobs.with(|jobs| {
            let total = jobs
                .iter()
                .filter(|job| job.state != JobState::Cancelled)
                .count();
            let done = jobs
                .iter()
                .filter(|job| job.state == JobState::Done)
                .count();
            let failed = jobs
                .iter()
                .filter(|job| matches!(job.state, JobState::Failed(_)))
                .count();
            let bytes: u64 = jobs
                .iter()
                .filter(|job| job.state != JobState::Cancelled)
                .map(|job| job.size)
                .sum();
            let sent: u64 = jobs
                .iter()
                .filter(|job| job.state != JobState::Cancelled)
                .map(|job| job.done)
                .sum();
            let busy = jobs.iter().any(UploadJob::is_active);
            let text = if busy {
                format!("Uploading {} of {total}", (done + failed + 1).min(total))
            } else if failed > 0 {
                format!("{failed} of {total} failed")
            } else if total == 0 {
                "Upload cancelled".to_owned()
            } else {
                format!("{done} uploaded")
            };
            #[expect(clippy::cast_precision_loss, reason = "a percentage")]
            let percent = if bytes == 0 {
                100.0
            } else {
                sent as f64 * 100.0 / bytes as f64
            };
            (text, percent, busy)
        })
    };

    view! {
        <Show when=move || uploads.jobs.with(|jobs| !jobs.is_empty())>
            <section class="upload-panel" aria-label="Uploads">
                <header class="upload-header">
                    <h2>{move || summary().0}</h2>
                    <button type="button" class="upload-header-button"
                        title=move || if collapsed.get() { "Show the files" } else { "Hide the files" }
                        on:click=move |_| collapsed.update(|value| *value = !*value)>
                        {move || if collapsed.get() { "▴" } else { "▾" }}
                    </button>
                    {move || if summary().2 {
                        view! {
                            <button type="button" class="upload-header-button" title="Cancel all uploads"
                                on:click=move |_| uploads.cancel_all()>"Cancel"</button>
                        }.into_any()
                    } else {
                        view! {
                            <button type="button" class="upload-header-button" aria-label="Close"
                                on:click=move |_| uploads.clear()>"×"</button>
                        }.into_any()
                    }}
                </header>
                <progress class="upload-total" max="100" value=move || summary().1></progress>
                <SpaceNote out_of_space=uploads.out_of_space/>
                <Show when=move || !collapsed.get()>
                    <ul class="upload-list">
                        <For each=move || uploads.jobs.get() key=|job| (job.id, job.done, job.state.clone()) let:job>
                            <UploadRow job uploads/>
                        </For>
                    </ul>
                </Show>
            </section>
        </Show>
    }
}

#[component]
fn UploadRow(job: UploadJob, uploads: Uploads) -> impl IntoView {
    let id = job.id;
    let size = if job.is_folder {
        "Folder".to_owned()
    } else {
        format_size(i64::try_from(job.size).unwrap_or(i64::MAX))
    };
    #[expect(clippy::cast_precision_loss, reason = "a percentage")]
    let percent = if job.size == 0 {
        0.0
    } else {
        job.done as f64 * 100.0 / job.size as f64
    };
    let status = match &job.state {
        JobState::Waiting => view! { <span class="muted">"Waiting"</span> }.into_any(),
        JobState::Sending => view! { <progress max="100" value=percent></progress> }.into_any(),
        JobState::Done => {
            let sent = format_size(i64::try_from(job.sent).unwrap_or(i64::MAX));
            view! { <span class="upload-done" title=format!("{sent} sent")>"Uploaded"</span> }.into_any()
        }
        JobState::Cancelled => view! {
            <span class="muted">"Cancelled"</span>
            <button type="button" class="link-button" on:click=move |_| uploads.retry(id)>"Retry"</button>
        }
        .into_any(),
        JobState::Failed(message) => {
            let retry = browser(|browser| browser.messages.contains_key(&id));
            view! {
                <span class="form-error" title=message.clone()>{message.clone()}</span>
                {retry.then(|| view! {
                    <button type="button" class="link-button" on:click=move |_| uploads.retry(id)>"Retry"</button>
                })}
            }
            .into_any()
        }
    };
    view! {
        <li class="upload-row" data-state=format!("{:?}", job.state).split('(').next().unwrap_or_default().to_lowercase()>
            <span class="upload-name" title=job.name.clone()>{job.name.clone()}</span>
            <span class="upload-size">{size}</span>
            <span class="upload-status">{status}</span>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents() {
        assert_eq!(parent_of("/a/b/c.txt").as_deref(), Some("/a/b"));
        assert_eq!(parent_of("/a").as_deref(), Some("/"));
        assert_eq!(parent_of("/a/b/").as_deref(), Some("/a"));
        assert_eq!(parent_of("/"), None);
    }
}

/// Above the uploads: why some failed for want of space, or that the
/// user's own space is nearly used up (D-059).
#[component]
fn SpaceNote(out_of_space: RwSignal<bool>) -> impl IntoView {
    let space = crate::user_info::space_level();
    move || {
        if out_of_space.get() {
            Some(
                view! {
                    <p class="upload-note space-full" role="alert">
                        "Out of storage space. Deleted files stop counting at once; \
                         or ask an administrator for a bigger quota."
                    </p>
                }
                .into_any(),
            )
        } else if space.get() == crate::user_info::SpaceLevel::Nearly {
            Some(
                view! {
                    <p class="upload-note space-nearly">"Your storage is nearly full."</p>
                }
                .into_any(),
            )
        } else {
            None
        }
    }
}
