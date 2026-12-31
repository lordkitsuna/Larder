//! Reading the text of PDF files for search (D-094) in a process of its
//! own: the parser decodes some streams without a size limit, so the
//! child runs with a memory and CPU limit, and is killed if it takes too
//! long. A crash, a limit or bad input costs only that one file.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use futures::future::BoxFuture;

use crate::search_index::MAX_INDEXED_TEXT;

/// The largest PDF file whose text is read.
pub const MAX_PDF_BYTES: u64 = 64 << 20;

/// The `larder` subcommand that reads a PDF on standard input and writes
/// its text to standard output.
pub const PDF_TEXT_COMMAND: &str = "read-pdf-text";

/// Its option for the memory limit, in bytes.
pub const MEMORY_LIMIT_OPTION: &str = "--memory-limit";

/// The most of an error message read from the child.
const MAX_ERROR: u64 = 1024;

/// Why a PDF's text wasn't read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfFailure {
    /// The file: it can't be read, or reading it hit a limit. Not tried
    /// again.
    #[error("{0}")]
    File(String),
    /// The reader couldn't run, whatever the file; tried again later.
    #[error("{0}")]
    Unavailable(String),
}

/// Reads the text of a PDF file.
pub trait ReadPdf: Send + Sync {
    /// The text of the PDF file `bytes`, at most [`MAX_INDEXED_TEXT`]
    /// bytes, or why it wasn't read.
    fn read(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<String, PdfFailure>>;
}

/// Reads PDFs by running `larder read-pdf-text`.
#[derive(Debug, Clone)]
pub struct ChildPdfReader {
    program: PathBuf,
    time_limit: Duration,
    memory_limit: u64,
}

impl ChildPdfReader {
    /// The time one file may take: the indexer reads files one at a
    /// time, so a slow one holds up the rest.
    pub const TIME_LIMIT: Duration = Duration::from_secs(20);

    /// The memory one child may write to, file included.
    pub const MEMORY_LIMIT: u64 = 1 << 30;

    /// Runs `program`, the `larder` executable, with the standard limits.
    /// The server passes `/proc/self/exe`: the executable that is running,
    /// even after an upgrade has replaced its file.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            time_limit: Self::TIME_LIMIT,
            memory_limit: Self::MEMORY_LIMIT,
        }
    }

    /// The same, with other limits.
    #[must_use]
    pub fn with_limits(self, time_limit: Duration, memory_limit: u64) -> Self {
        Self {
            time_limit,
            memory_limit,
            ..self
        }
    }

    /// Runs the child on `bytes`.
    async fn run(&self, bytes: Vec<u8>) -> Result<String, PdfFailure> {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;

        let mut child = tokio::process::Command::new(&self.program)
            .arg(PDF_TEXT_COMMAND)
            .arg(MEMORY_LIMIT_OPTION)
            .arg(self.memory_limit.to_string())
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                PdfFailure::Unavailable(format!("the PDF reader didn't start: {error}"))
            })?;
        let (Some(mut input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(PdfFailure::Unavailable(
                "the PDF reader has no pipes".to_owned(),
            ));
        };
        let limit = u64::try_from(MAX_INDEXED_TEXT).unwrap_or(u64::MAX) + 1;
        let mut output = output.take(limit);
        let mut errors = errors.take(MAX_ERROR);
        let mut text = Vec::new();
        let mut message = Vec::new();
        let finished = tokio::time::timeout(self.time_limit, async {
            let write = async {
                // A child that stops reading has failed; its status says
                // why.
                let _ = input.write_all(&bytes).await;
                drop(input);
            };
            let (_, read, _) = tokio::join!(
                write,
                output.read_to_end(&mut text),
                errors.read_to_end(&mut message),
            );
            read.map_err(|error| {
                PdfFailure::Unavailable(format!("reading the PDF reader's text failed: {error}"))
            })?;
            child.wait().await.map_err(|error| {
                PdfFailure::Unavailable(format!("the PDF reader was lost: {error}"))
            })
        })
        .await;
        let status = match finished {
            Ok(status) => status?,
            Err(_) => {
                // Dropping the child kills it too; this waits for it.
                let _ = child.kill().await;
                return Err(PdfFailure::File(format!(
                    "the PDF reader took longer than {} s",
                    self.time_limit.as_secs_f64()
                )));
            }
        };
        if status.success() {
            let mut text = String::from_utf8_lossy(&text).into_owned();
            text.truncate(text.floor_char_boundary(MAX_INDEXED_TEXT));
            return Ok(text);
        }
        let message = String::from_utf8_lossy(&message);
        let message = message.trim();
        // 1: the reader read the file and says why it has no text.
        // 2: something else went wrong, not the file.
        Err(match status.code() {
            Some(1) if !message.is_empty() => PdfFailure::File(message.to_owned()),
            Some(2) => PdfFailure::Unavailable(format!("the PDF reader failed: {message}")),
            // A signal: a limit, or the memory running out.
            _ if message.is_empty() => {
                PdfFailure::File(format!("the PDF reader stopped: {status}"))
            }
            _ => PdfFailure::File(format!("the PDF reader stopped ({status}): {message}")),
        })
    }
}

impl ReadPdf for ChildPdfReader {
    fn read(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<String, PdfFailure>> {
        Box::pin(self.run(bytes))
    }
}
