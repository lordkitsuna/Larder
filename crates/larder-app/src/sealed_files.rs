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

/// Fetches the file at `path` (name hashes) of encrypted library `library`,
/// opens it with `keys` and writes it to `sink`; its plaintext size.
async fn open_into(
    library: &str,
    path: &str,
    keys: &larder_crypto::LibraryKeys,
    sink: &Sink,
) -> Result<u64, String> {
    let info = JsFuture::from(
        fetch(&api(library, "sealed/chunks", path))
            .await?
            .json()
            .map_err(|_| failed("read"))?,
    )
    .await
    .map_err(|_| failed("read"))?;
    let version = field(&info, "version")
        .as_f64()
        .ok_or_else(|| failed("read"))?;
    let size = field(&info, "size")
        .as_f64()
        .ok_or_else(|| failed("read"))?;
    let offsets: Vec<f64> = js_sys::Array::from(&field(&info, "offsets"))
        .iter()
        .filter_map(|offset| offset.as_f64())
        .collect();
    // Sealed chunk lengths, from the offsets and the total.
    let mut lengths: std::collections::VecDeque<usize> = offsets
        .iter()
        .zip(offsets.iter().skip(1).chain(std::iter::once(&size)))
        .map(|(start, end)| (end - start) as usize)
        .collect();
    let response = fetch(&format!(
        "{}&version={}",
        api(library, "sealed", path),
        version as i64
    ))
    .await?;
    let reader = response
        .body()
        .ok_or_else(|| failed("read"))?
        .get_reader()
        .unchecked_into::<web_sys::ReadableStreamDefaultReader>();
    let mut buffer: Vec<u8> = Vec::new();
    let mut written = 0_u64;
    loop {
        while let Some(&length) = lengths.front()
            && buffer.len() >= length
        {
            let rest = buffer.split_off(length);
            let plain = keys.open_chunk(&buffer).map_err(|_| {
                "The file is damaged or was changed: it doesn't decrypt.".to_owned()
            })?;
            sink.write(&plain).await?;
            written += plain.len() as u64;
            buffer = rest;
            lengths.pop_front();
        }
        let step = JsFuture::from(reader.read())
            .await
            .map_err(|_| failed("read"))?;
        if field(&step, "done").as_bool() == Some(true) {
            break;
        }
        let piece = js_sys::Uint8Array::new(&field(&step, "value"));
        let at = buffer.len();
        buffer.resize(at + piece.length() as usize, 0);
        piece.copy_to(&mut buffer[at..]);
    }
    if lengths.is_empty() && buffer.is_empty() {
        Ok(written)
    } else {
        Err("The file arrived incomplete. Please try again.".to_owned())
    }
}

/// The file decrypted into a `Blob` of type `media_type`.
pub async fn open_blob(
    library: &str,
    path: &str,
    keys: &larder_crypto::LibraryKeys,
    media_type: &str,
) -> Result<web_sys::Blob, String> {
    let sink = Sink::Memory(js_sys::Array::new());
    open_into(library, path, keys, &sink).await?;
    let Sink::Memory(parts) = sink else {
        unreachable!("made as memory above")
    };
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options)
        .map_err(|_| failed("opened"))
}

/// Saves the file under `name`: through the browser's save dialog for
/// large files where it has one, else from memory as a download.
pub async fn save(
    library: &str,
    path: &str,
    name: &str,
    size: i64,
    keys: &larder_crypto::LibraryKeys,
) -> Result<(), String> {
    let picker = field(&window(), "showSaveFilePicker");
    if u64::try_from(size).unwrap_or_default() > IN_MEMORY && picker.is_function() {
        let options = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&options, &"suggestedName".into(), &name.into());
        let handle = JsFuture::from(js_sys::Promise::from(
            js_sys::Function::from(picker)
                .call1(&window(), &options)
                .map_err(|_| failed("saved"))?,
        ))
        .await
        // Cancelled by the user: nothing to report.
        .map_err(|_| String::new())?;
        let writable = JsFuture::from(js_sys::Promise::from(
            js_sys::Function::from(field(&handle, "createWritable"))
                .call0(&handle)
                .map_err(|_| failed("saved"))?,
        ))
        .await
        .map_err(|_| failed("saved"))?;
        let sink = Sink::File(writable.clone());
        let result = open_into(library, path, keys, &sink).await;
        let method = if result.is_ok() { "close" } else { "abort" };
        if let Ok(promise) = js_sys::Function::from(field(&writable, method)).call0(&writable) {
            let _ = JsFuture::from(js_sys::Promise::from(promise)).await;
        }
        return result.map(|_| ());
    }
    let blob = open_blob(library, path, keys, "application/octet-stream").await?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| failed("saved"))?;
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
