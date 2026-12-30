//! Files of encrypted libraries in the browser (D-042): the sealed bytes
//! are fetched as one stream, split at the chunk boundaries the server
//! lists, opened chunk by chunk, and kept as a `Blob` (or, for large files
//! where the browser can, written straight to a file the user picks).

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;

use crate::format::push_query_value;

/// Files up to this size are decrypted into memory; larger ones are written
/// to a picked file where the browser offers it.
const IN_MEMORY: u64 = 256 << 20;
/// Files larger than this are not previewed.
pub const PREVIEW_LIMIT: i64 = 100 << 20;

/// Why a file couldn't be opened.
fn failed(what: &str) -> String {
    format!("The file could not be {what}. Please try again.")
}

fn api(library: &str, what: &str, path: &str) -> String {
    let mut href = format!("/api/v1/libraries/{library}/{what}?path=");
    push_query_value(&mut href, path);
    href
}

async fn fetch(url: &str) -> Result<web_sys::Response, String> {
    let response = JsFuture::from(window().fetch_with_str(url))
        .await
        .map_err(|_| failed("fetched"))?
        .dyn_into::<web_sys::Response>()
        .map_err(|_| failed("fetched"))?;
    if response.ok() {
        Ok(response)
    } else {
        Err(failed("fetched"))
    }
}

fn field(value: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(value, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

/// Where the opened bytes go.
enum Sink {
    Memory(js_sys::Array),
    /// A `FileSystemWritableFileStream`.
    File(JsValue),
}

impl Sink {
    async fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let array = js_sys::Uint8Array::from(bytes);
        match self {
            Self::Memory(parts) => {
                parts.push(&array);
                Ok(())
            }
            Self::File(stream) => {
                let write = js_sys::Function::from(field(stream, "write"));
                let promise = write.call1(stream, &array).map_err(|_| failed("saved"))?;
                JsFuture::from(js_sys::Promise::from(promise))
                    .await
                    .map(|_| ())
                    .map_err(|_| failed("saved"))
            }
        }
    }
}

/// Which form of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    /// As it is now.
    Current,
    /// This earlier version of it (file history).
    Version(i64),
    /// As it was after this change of the library (snapshots, D-069).
    At(i64),
}

impl Revision {
    /// The query that picks this form, after a `path=` query.
    fn query(self) -> String {
        match self {
            Self::Version(version) => format!("&version={version}"),
            Self::Current | Self::At(_) => self.snapshot_query(),
        }
    }

    /// The query naming the snapshot, for a snapshot; else nothing.
    fn snapshot_query(self) -> String {
        match self {
            Self::At(seq) => format!("&at={seq}"),
            Self::Current | Self::Version(_) => String::new(),
        }
    }
}

/// Fetches the file at `path` (name hashes) of encrypted library `library`
/// in form `revision`, opens it with `keys` and hands each opened chunk to
/// `each`. The version read.
async fn open_each(
    library: &str,
    path: &str,
    revision: Revision,
    keys: &larder_crypto::LibraryKeys,
    mut each: impl AsyncFnMut(&[u8]) -> Result<(), String>,
) -> Result<i64, String> {
    let info = JsFuture::from(
        fetch(&(api(library, "sealed/chunks", path) + &revision.query()))
            .await?
            .json()
            .map_err(|_| failed("read"))?,
    )
    .await
    .map_err(|_| failed("read"))?;
    let version = field(&info, "version")
        .as_f64()
        .and_then(whole_number)
        .ok_or_else(|| failed("read"))?;
    let size = field(&info, "size")
        .as_f64()
        .and_then(whole_number)
        .ok_or_else(|| failed("read"))?;
    let offsets = js_sys::Array::from(&field(&info, "offsets"))
        .iter()
        .map(|offset| offset.as_f64().and_then(whole_number))
        .collect::<Option<Vec<i64>>>()
        .ok_or_else(|| failed("read"))?;
    // Sealed chunk lengths, from the offsets and the total. No chunk is
    // longer than the chunker makes them, sealed: the buffer below stays
    // bounded whatever the listing says.
    let mut lengths = std::collections::VecDeque::new();
    for (start, end) in offsets
        .iter()
        .zip(offsets.iter().skip(1).chain(std::iter::once(&size)))
    {
        let length = end
            .checked_sub(*start)
            .and_then(|length| usize::try_from(length).ok())
            .filter(|length| *length <= MAX_SEALED_CHUNK)
            .ok_or_else(|| failed("read"))?;
        lengths.push_back(length);
    }
    // The version listed; in a snapshot, found again there (the path may
    // be gone from the library now).
    let response = fetch(&format!(
        "{}&version={}{}",
        api(library, "sealed", path),
        version,
        revision.snapshot_query()
    ))
    .await?;
    let reader = response
        .body()
        .ok_or_else(|| failed("read"))?
        .get_reader()
        .unchecked_into::<web_sys::ReadableStreamDefaultReader>();
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        while let Some(&length) = lengths.front()
            && buffer.len() >= length
        {
            let rest = buffer.split_off(length);
            let plain = keys.open_chunk(&buffer).map_err(|_| {
                "The file is damaged or was changed: it doesn't decrypt.".to_owned()
            })?;
            each(&plain).await?;
            buffer = rest;
            lengths.pop_front();
        }
        let step = JsFuture::from(reader.read())
            .await
            .map_err(|_| failed("read"))?;
        if field(&step, "done").as_bool() == Some(true) {
            break;
        }
        if lengths.is_empty() {
            // More than the chunks listed.
            return Err("The file arrived damaged. Please try again.".to_owned());
        }
        let piece = js_sys::Uint8Array::new(&field(&step, "value"));
        let at = buffer.len();
        let length = usize::try_from(piece.length()).map_err(|_| failed("read"))?;
        buffer.resize(at + length, 0);
        piece.copy_to(&mut buffer[at..]);
    }
    if lengths.is_empty() && buffer.is_empty() {
        Ok(version)
    } else {
        Err("The file arrived incomplete. Please try again.".to_owned())
    }
}

/// The longest a sealed chunk can be: the chunker's largest chunk
/// (16 MiB), with its nonce and tag.
const MAX_SEALED_CHUNK: usize = (16 << 20) + larder_crypto::CHUNK_OVERHEAD;

/// `value` as a whole number, if it is one JavaScript holds exactly.
fn whole_number(value: f64) -> Option<i64> {
    // 2^53: past it, not every whole number is a distinct `f64`.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if value.fract() != 0.0 || value.abs() > EXACT {
        return None;
    }
    format!("{value:.0}").parse().ok()
}

/// A file of an encrypted library, decrypted whole.
#[derive(Debug)]
pub struct OpenedFile {
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// The version read: the `base` a save goes over.
    pub version: i64,
}

/// The current file at `path` (name hashes), decrypted whole: a document
/// for the editor (D-086). Refused past `limit` bytes.
pub async fn open_bytes(
    library: &str,
    path: &str,
    keys: &larder_crypto::LibraryKeys,
    limit: usize,
) -> Result<OpenedFile, String> {
    let mut bytes = Vec::new();
    let version = open_each(
        library,
        path,
        Revision::Current,
        keys,
        async |plain: &[u8]| {
            if bytes.len().saturating_add(plain.len()) > limit {
                return Err("This document is larger than Larder edits.".to_owned());
            }
            bytes.extend_from_slice(plain);
            Ok(())
        },
    )
    .await?;
    Ok(OpenedFile { bytes, version })
}

/// Why a save of a sealed file didn't go through.
#[derive(Debug)]
pub enum SealedSave {
    /// The file is at another version than the save's base.
    Conflict,
    /// Anything else: what to tell.
    Failed(String),
}

/// A chunk of a file, sealed, and its id.
struct SealedChunk {
    id: String,
    bytes: Vec<u8>,
}

/// Saves `bytes` as the file at `path` (name hashes) of encrypted library
/// `library`: chunked and sealed here with `keys`, the chunks the server
/// lacks sent, then committed, over version `base` if given (D-086). The
/// new version.
pub async fn save_bytes(
    library: &str,
    path: &str,
    bytes: &[u8],
    keys: &larder_crypto::LibraryKeys,
    base: Option<i64>,
) -> Result<i64, SealedSave> {
    use larder_chunk::ChunkId;
    use larder_chunk::ChunkParams;
    use larder_chunk::Chunker;

    let failed =
        || SealedSave::Failed("Not saved: Larder could not be reached. Trying again…".to_owned());
    let refused = |response: &web_sys::Response| {
        SealedSave::Failed(format!(
            "Not saved: the server answered {}. Trying again…",
            response.status()
        ))
    };
    let mut chunks = Vec::new();
    let mut seal = |data: &[u8]| {
        let sealed = keys.seal_chunk(data);
        chunks.push(SealedChunk {
            id: ChunkId::for_data(&sealed).to_string(),
            bytes: sealed,
        });
        Ok::<(), std::convert::Infallible>(())
    };
    let mut chunker = Chunker::new(ChunkParams::default());
    let Ok(()) = chunker.push(bytes, |chunk| seal(chunk.data));
    let Ok(()) = chunker.finish(|chunk| seal(chunk.data));
    let ids = js_sys::Array::new();
    for chunk in &chunks {
        ids.push(&JsValue::from_str(&chunk.id));
    }
    let base_url = format!("/api/v1/libraries/{library}");
    let ids = json(&ids);
    let answer = send(
        "POST",
        &format!("{base_url}/chunks/needed"),
        &JsValue::from_str(&format!("{{\"chunks\":{ids}}}")),
    )
    .await
    .map_err(|_| failed())?;
    if !answer.ok() {
        return Err(refused(&answer));
    }
    let needed: std::collections::HashSet<String> = js_sys::Array::from(&field(
        &JsFuture::from(answer.json().map_err(|_| failed())?)
            .await
            .map_err(|_| failed())?,
        "needed",
    ))
    .iter()
    .filter_map(|id| id.as_string())
    .collect();
    let mut sent = std::collections::HashSet::new();
    for chunk in &chunks {
        if !needed.contains(&chunk.id) || !sent.insert(chunk.id.as_str()) {
            continue;
        }
        let body = js_sys::Uint8Array::from(chunk.bytes.as_slice());
        let response = send("PUT", &format!("{base_url}/chunks/{}", chunk.id), &body)
            .await
            .map_err(|_| failed())?;
        if !response.ok() {
            return Err(refused(&response));
        }
    }
    // Written as text: the base is a JSON number, which an `i64` can't
    // become in JavaScript without a cast.
    let mut commit = format!(
        "{{\"path\":{},\"chunks\":{ids}",
        json(&JsValue::from_str(path))
    );
    if let Some(base) = base {
        commit.push_str(&format!(",\"base\":{base}"));
    }
    commit.push('}');
    let response = send(
        "POST",
        &format!("{base_url}/files"),
        &JsValue::from_str(&commit),
    )
    .await
    .map_err(|_| failed())?;
    if response.status() == 412 {
        return Err(SealedSave::Conflict);
    }
    if !response.ok() {
        return Err(refused(&response));
    }
    let answer = JsFuture::from(response.json().map_err(|_| failed())?)
        .await
        .map_err(|_| failed())?;
    field(&answer, "version")
        .as_f64()
        .and_then(whole_number)
        .ok_or_else(failed)
}

/// `value` (a string or an array of strings) as JSON text.
fn json(value: &JsValue) -> String {
    // Strings and arrays of them always stringify.
    js_sys::JSON::stringify(value)
        .ok()
        .and_then(|text| text.as_string())
        .unwrap_or_default()
}

/// Sends `body` to `url` with `method`, as JSON unless it is bytes.
async fn send(method: &str, url: &str, body: &JsValue) -> Result<web_sys::Response, JsValue> {
    let init = web_sys::RequestInit::new();
    init.set_method(method);
    init.set_body(body);
    let headers = web_sys::Headers::new()?;
    let kind = if body.is_string() {
        "application/json"
    } else {
        "application/octet-stream"
    };
    headers.set("Content-Type", kind)?;
    init.set_headers(&headers);
    // A save that hangs fails, and is tried again. A minute, and a second
    // for each 16 KiB: a 16 MiB chunk gets 17 minutes, 16 KiB/s.
    let length = if body.is_string() {
        0
    } else {
        js_sys::Uint8Array::new(body).length()
    };
    let timeout = 60_000_u32.saturating_add(length / 16_384 * 1_000);
    init.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(timeout)));
    JsFuture::from(window().fetch_with_str_and_init(url, &init))
        .await?
        .dyn_into::<web_sys::Response>()
}

/// The file decrypted into a `Blob` of type `media_type`.
pub async fn open_blob(
    library: &str,
    path: &str,
    keys: &larder_crypto::LibraryKeys,
    media_type: &str,
) -> Result<web_sys::Blob, String> {
    let parts = js_sys::Array::new();
    open_each(
        library,
        path,
        Revision::Current,
        keys,
        async |plain: &[u8]| {
            parts.push(&js_sys::Uint8Array::from(plain));
            Ok(())
        },
    )
    .await?;
    blob(&parts, media_type)
}

fn blob(parts: &js_sys::Array, media_type: &str) -> Result<web_sys::Blob, String> {
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    web_sys::Blob::new_with_u8_array_sequence_and_options(parts, &options)
        .map_err(|_| failed("opened"))
}

/// Where a download goes, for `size` bytes saved as `name`: a file picked
/// in the browser's save dialog for large downloads where it has one, else
/// memory. `Err("")`: the user cancelled.
async fn sink_for(name: &str, size: i64) -> Result<Sink, String> {
    let picker = field(&window(), "showSaveFilePicker");
    if u64::try_from(size).unwrap_or_default() <= IN_MEMORY || !picker.is_function() {
        return Ok(Sink::Memory(js_sys::Array::new()));
    }
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"suggestedName".into(), &name.into());
    let handle = JsFuture::from(js_sys::Promise::from(
        js_sys::Function::from(picker)
            .call1(&window(), &options)
            .map_err(|_| failed("saved"))?,
    ))
    .await
    .map_err(|_| String::new())?;
    let writable = JsFuture::from(js_sys::Promise::from(
        js_sys::Function::from(field(&handle, "createWritable"))
            .call0(&handle)
            .map_err(|_| failed("saved"))?,
    ))
    .await
    .map_err(|_| failed("saved"))?;
    Ok(Sink::File(writable))
}

/// Ends a download into `sink` that came to `result`: closes (or, after a
/// failure, abandons) the picked file, or hands the bytes in memory to the
/// browser as a download named `name`.
async fn finish(sink: Sink, result: Result<(), String>, name: &str) -> Result<(), String> {
    match sink {
        Sink::File(stream) => {
            let method = if result.is_ok() { "close" } else { "abort" };
            if let Ok(promise) = js_sys::Function::from(field(&stream, method)).call0(&stream) {
                let _ = JsFuture::from(js_sys::Promise::from(promise)).await;
            }
            result
        }
        Sink::Memory(parts) => {
            result?;
            let blob = blob(&parts, "application/octet-stream")?;
            hand_over(&blob, name)
        }
    }
}

/// Starts the browser's download of `blob` as `name`.
pub fn hand_over(blob: &web_sys::Blob, name: &str) -> Result<(), String> {
    let url = web_sys::Url::create_object_url_with_blob(blob).map_err(|_| failed("saved"))?;
    let link = document()
        .create_element("a")
        .map_err(|_| failed("saved"))?
        .unchecked_into::<web_sys::HtmlAnchorElement>();
    link.set_href(&url);
    link.set_download(name);
    link.click();
    // Let the download start before the URL goes.
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    let _ = window()
        .set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 60_000);
    Ok(())
}

/// Saves the file at `path`, in form `revision`, under `name`. `Err("")`:
/// the user cancelled.
pub async fn save(
    library: &str,
    path: &str,
    revision: Revision,
    name: &str,
    size: i64,
    keys: &larder_crypto::LibraryKeys,
) -> Result<(), String> {
    let sink = sink_for(name, size).await?;
    let result = open_each(library, path, revision, keys, async |plain: &[u8]| {
        sink.write(plain).await
    })
    .await
    .map(|_| ());
    finish(sink, result, name).await
}

/// Saves the folder at `path` (name hashes) as `<name>.zip`, built here:
/// names opened, files decrypted one after another (D-043); with `at`, the
/// folder as it was after that change (D-069): a folder has no earlier
/// versions of its own, so no [`Revision::Version`]. The root zips what is
/// in it. `Err("")`: the user cancelled.
pub async fn save_zip(
    library: &str,
    path: &str,
    at: Option<i64>,
    name: &str,
    keys: &larder_crypto::LibraryKeys,
) -> Result<(), String> {
    let tree = crate::encryption::sealed_tree(library.to_owned(), path.to_owned(), at)
        .await
        .map_err(|error| crate::auth::error_message(&error))?;
    let names = crate::encryption::open_names(keys, &tree.names);
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let total: i64 = tree.entries.iter().filter_map(|entry| entry.size).sum();
    let zip_name = format!("{name}.zip");
    let sink = sink_for(&zip_name, total).await?;
    let revision = at.map_or(Revision::Current, Revision::At);
    let result = async {
        let mut zip = crate::zip_stream::ZipStream::new();
        for entry in &tree.entries {
            let inside = zip_path(&entry.path, &names);
            if entry.is_folder {
                sink.write(&zip.folder(&inside, entry.changed_at)).await?;
                continue;
            }
            sink.write(&zip.start_file(&inside, entry.changed_at))
                .await?;
            let full = format!("{parent}/{}", entry.path);
            open_each(library, &full, revision, keys, async |plain: &[u8]| {
                zip.data(plain);
                sink.write(plain).await
            })
            .await?;
            sink.write(&zip.end_file()).await?;
        }
        sink.write(&zip.finish()).await
    }
    .await;
    finish(sink, result, &zip_name).await
}

/// The path in the zip for `hashes`: each name opened, or its hash if it
/// doesn't open; nothing that could climb out of the folder when unpacked.
fn zip_path(hashes: &str, names: &std::collections::HashMap<String, String>) -> String {
    hashes
        .split('/')
        .map(|hash| {
            let name = names.get(hash).map_or(hash, String::as_str);
            match name.replace(['/', '\\'], "_") {
                safe if safe == "." || safe == ".." || safe.is_empty() => "_".to_owned(),
                safe => safe,
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// How a file is previewed, by its name: the media type and the kind of
/// element.
pub fn preview_kind(name: &str) -> Option<(&'static str, PreviewKind)> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "jpg" | "jpeg" => ("image/jpeg", PreviewKind::Image),
        "png" => ("image/png", PreviewKind::Image),
        "gif" => ("image/gif", PreviewKind::Image),
        "webp" => ("image/webp", PreviewKind::Image),
        "bmp" => ("image/bmp", PreviewKind::Image),
        "mp4" | "m4v" => ("video/mp4", PreviewKind::Video),
        "webm" => ("video/webm", PreviewKind::Video),
        "mp3" => ("audio/mpeg", PreviewKind::Audio),
        "ogg" | "oga" => ("audio/ogg", PreviewKind::Audio),
        "wav" => ("audio/wav", PreviewKind::Audio),
        "flac" => ("audio/flac", PreviewKind::Audio),
        "m4a" => ("audio/mp4", PreviewKind::Audio),
        "pdf" => ("application/pdf", PreviewKind::Pdf),
        "txt" | "md" | "markdown" | "csv" | "log" | "json" | "xml" | "yaml" | "yml" | "toml"
        | "ini" | "rs" | "py" | "js" | "ts" | "css" | "html" | "sh" | "c" | "h" | "cpp"
        | "java" | "go" | "sql" => ("text/plain", PreviewKind::Text),
        _ => return None,
    })
}

/// The element a preview uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Image,
    Video,
    Audio,
    Pdf,
    Text,
}
