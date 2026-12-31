//! The search indexer's PDF reader (D-094): `larder read-pdf-text`, run
//! as a child process with its limits.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use flate2::Compress;
use flate2::Compression;
use flate2::FlushCompress;
use flate2::Status;
use larder_service::ChildPdfReader;
use larder_service::PdfFailure;
use larder_service::ReadPdf;

/// The `larder` executable cargo built for these tests.
fn larder() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_larder"))
}

/// A one-page PDF whose content stream is `content`, with `entries` in
/// its dictionary, showing text in Helvetica as `/F1`.
fn pdf(entries: &str, content: &[u8]) -> Vec<u8> {
    pdf_pages(&[(entries, content)])
}

/// A PDF of a page per content stream, with the entries given.
fn pdf_pages(pages: &[(&str, &[u8])]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|at| format!("{} 0 R", 3 + 2 * at))
        .collect();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    ];
    for (at, (entries, content)) in pages.iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
                 /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 \
                 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >>",
                4 + 2 * at
            )
            .into_bytes(),
        );
        let mut stream =
            format!("<< /Length {} {entries} >>\nstream\n", content.len()).into_bytes();
        stream.extend_from_slice(content);
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
    }
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        writeln!(file, "{} 0 obj", at + 1).expect("writes to memory work");
        file.extend_from_slice(object);
        file.extend_from_slice(b"\nendobj\n");
    }
    let xref = file.len();
    writeln!(file, "xref\n0 {}\n0000000000 65535 f ", objects.len() + 1)
        .expect("writes to memory work");
    for offset in offsets {
        writeln!(file, "{offset:010} 00000 n ").expect("writes to memory work");
    }
    writeln!(
        file,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )
    .expect("writes to memory work");
    file
}

/// A zlib stream of `mebibytes` MiB of zeros in a few kilobytes: one
/// MiB compressed and flushed, so its bytes can be repeated.
fn zeros(mebibytes: u32) -> Vec<u8> {
    let mut compress = Compress::new(Compression::best(), false);
    let mut block = Vec::with_capacity(64 << 10);
    compress
        .compress_vec(&vec![0; 1 << 20], &mut block, FlushCompress::Full)
        .expect("compressing in memory works");
    let mut stream = vec![0x78, 0x9c];
    for _ in 0..mebibytes {
        stream.extend_from_slice(&block);
    }
    // The last block, empty, then Adler-32 of the zeros.
    stream.extend_from_slice(&[0x03, 0x00]);
    let sum = (u64::from(mebibytes) << 20) % 65521;
    let adler = (u32::try_from(sum).expect("below 65521") << 16) | 1;
    stream.extend_from_slice(&adler.to_be_bytes());
    stream
}

#[tokio::test]
async fn reads_the_text_of_a_pdf() {
    let file = pdf("", b"BT /F1 12 Tf 72 700 Td (Read by a child) Tj ET");
    let text = ChildPdfReader::new(larder()).read(file).await;
    assert_eq!(text, Ok("Read by a child".to_owned()));
}

#[tokio::test]
async fn says_why_a_file_has_no_text() {
    let text = ChildPdfReader::new(larder())
        .read(b"just words".to_vec())
        .await;
    assert_eq!(
        text,
        Err(PdfFailure::File(
            "not a PDF file, or too damaged to read".to_owned()
        ))
    );
}

#[tokio::test]
async fn the_memory_limit_stops_a_decompression_bomb() {
    // 2 GiB of zeros, through hayro's own decoder (a predictor sends it
    // there), against the standard limit of 1 GiB.
    let bomb = zeros(2048);
    assert!(bomb.len() < 4 << 20, "{} bytes", bomb.len());
    let file = pdf(
        "/Filter /FlateDecode /DecodeParms << /Predictor 1 >>",
        &bomb,
    );
    let text = ChildPdfReader::new(larder()).read(file).await;
    let Err(PdfFailure::File(error)) = text else {
        panic!("the bomb is stopped as the file's failure: {text:?}");
    };
    assert!(error.contains("memory allocation"), "{error}");
}

#[tokio::test]
async fn large_files_read_within_the_limits() {
    // A file of 56 MiB, nearly the largest read, and a page of 100 MiB
    // once inflated fit in the standard limit.
    let mut content = b"BT /F1 12 Tf (start) Tj ET".to_vec();
    content.resize(56 << 20, b' ');
    content.extend_from_slice(b"BT /F1 12 Tf (middle) Tj ET");
    let mut inflated = b"BT /F1 12 Tf (end) Tj ET ".to_vec();
    inflated.resize(100 << 20, b' ');
    let mut compress = Compress::new(Compression::fast(), true);
    let mut squeezed = Vec::with_capacity(4 << 20);
    let status = compress
        .compress_vec(&inflated, &mut squeezed, FlushCompress::Finish)
        .expect("compressing in memory works");
    assert_eq!(status, Status::StreamEnd, "all of it compressed");
    let file = pdf_pages(&[("", &content), ("/Filter /FlateDecode", &squeezed)]);
    assert!(file.len() < 60 << 20, "{} bytes", file.len());
    let text = ChildPdfReader::new(larder()).read(file).await;
    assert_eq!(text, Ok("start middle\n\nend".to_owned()));
}

#[tokio::test]
async fn a_reader_that_cannot_start_is_not_the_files_fault() {
    let text = ChildPdfReader::new(PathBuf::from("/nonexistent/larder"))
        .read(pdf("", b""))
        .await;
    assert!(matches!(text, Err(PdfFailure::Unavailable(_))), "{text:?}");
}

#[tokio::test]
async fn the_time_limit_kills_the_reader() {
    let file = pdf("", b"BT /F1 12 Tf (slow) Tj ET");
    let text = ChildPdfReader::new(larder())
        .with_limits(Duration::from_millis(1), ChildPdfReader::MEMORY_LIMIT)
        .read(file)
        .await;
    assert_eq!(
        text,
        Err(PdfFailure::File(
            "the PDF reader took longer than 0.001 s".to_owned()
        ))
    );
}
