//! `larder read-pdf-text` (D-094): the search indexer's PDF reader, run
//! as a process of its own. It limits its own memory and CPU time before
//! reading anything, reads a PDF on standard input and writes its text to
//! standard output. A file it can't read exits with 1 and the reason on
//! standard error; anything else going wrong exits with 2.

use std::io;
use std::io::Read;
use std::io::Write;
use std::process::ExitCode;

use larder_pdf::PdfLimits;
use larder_service::MAX_INDEXED_TEXT;
use larder_service::MAX_PDF_BYTES;
use rustix::process::Resource;
use rustix::process::Rlimit;

/// The CPU time the reader may use, a backstop to the indexer's own time
/// limit.
const CPU_SECONDS: u64 = 20;

/// Reads the PDF on standard input, mapping at most `memory_limit` bytes.
pub fn read_pdf_text(memory_limit: u64) -> ExitCode {
    if let Err(error) = limit_self(memory_limit) {
        // Never read without the limits.
        eprintln!("setting the PDF reader's limits failed: {error}");
        return ExitCode::from(2);
    }
    let mut bytes = Vec::new();
    if let Err(error) = io::stdin()
        .lock()
        .take(MAX_PDF_BYTES + 1)
        .read_to_end(&mut bytes)
    {
        eprintln!("reading the PDF failed: {error}");
        return ExitCode::from(2);
    }
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PDF_BYTES {
        eprintln!("more than {MAX_PDF_BYTES} bytes");
        return ExitCode::from(1);
    }
    let limits = PdfLimits {
        max_text: MAX_INDEXED_TEXT,
        ..PdfLimits::default()
    };
    match larder_pdf::pdf_text(bytes, &limits) {
        Ok(text) => {
            let mut output = io::stdout().lock();
            if let Err(error) = output
                .write_all(text.as_bytes())
                .and_then(|()| output.flush())
            {
                eprintln!("writing the text failed: {error}");
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

/// Limits this process: `memory` bytes of data (writable memory mapped:
/// the heap, not address space merely reserved, which allocators reserve
/// in large pieces), [`CPU_SECONDS`] of CPU time, no files written and no
/// core dumps. A hard limit already lower stays.
fn limit_self(memory: u64) -> io::Result<()> {
    for (resource, value) in [
        (Resource::Data, memory),
        (Resource::Cpu, CPU_SECONDS),
        (Resource::Fsize, 0),
        (Resource::Core, 0),
    ] {
        let value = rustix::process::getrlimit(resource)
            .maximum
            .map_or(value, |maximum| value.min(maximum));
        rustix::process::setrlimit(
            resource,
            Rlimit {
                current: Some(value),
                maximum: Some(value),
            },
        )?;
    }
    Ok(())
}
