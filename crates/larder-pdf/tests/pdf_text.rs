//! Reading the text of PDF files written here by hand.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use larder_pdf::PdfError;
use larder_pdf::PdfLimits;
use larder_pdf::pdf_text;

/// A PDF file of `objects`, numbered from 1, the first the catalog.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    pdf_with_trailer(objects, "")
}

/// A PDF file of `objects` with `entries` in its trailer.
fn pdf_with_trailer(objects: &[Vec<u8>], entries: &str) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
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
        "trailer\n<< /Size {} /Root 1 0 R {entries} >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )
    .expect("writes to memory work");
    file
}

/// A stream object of `data`, with `entries` in its dictionary.
fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< /Length {} {entries} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

/// `data` compressed with zlib.
fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("writes to memory work");
    encoder.finish().expect("writes to memory work")
}

/// Helvetica in WinAnsiEncoding.
const HELVETICA: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

/// A file of pages with the content streams `pages`, objects 3 and up;
/// each page's resources are `resources`, and `extra` objects follow the
/// pages, numbered from `3 + 2 * pages.len()`.
fn document(pages: &[Vec<u8>], resources: &str, extra: &[Vec<u8>]) -> Vec<u8> {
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
    for (at, content) in pages.iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                 /Resources {resources} /Contents {} 0 R >>",
                4 + 2 * at
            )
            .into_bytes(),
        );
        objects.push(content.clone());
    }
    objects.extend_from_slice(extra);
    pdf(&objects)
}

/// A one-page file showing `content` with Helvetica as `/F1`.
fn page(content: &str) -> Vec<u8> {
    document(
        &[stream("", content.as_bytes())],
        &format!("<< /Font << /F1 {HELVETICA} >> >>"),
        &[],
    )
}

fn text(file: Vec<u8>) -> String {
    pdf_text(file, &PdfLimits::default()).expect("the file reads")
}

#[test]
fn lines_and_pages() {
    let file = document(
        &[
            stream(
                "",
                b"BT /F1 12 Tf 72 700 Td (Hello world) Tj 0 -14 Td (Second line) Tj \
                  T* (still) ' ET",
            ),
            stream("", b"BT /F1 12 Tf 72 700 Td (Page two) Tj ET"),
        ],
        &format!("<< /Font << /F1 {HELVETICA} >> >>"),
        &[],
    );
    assert_eq!(text(file), "Hello world\nSecond line still\n\nPage two");
}

#[test]
fn gaps_come_from_where_the_pen_goes() {
    // Kerning is not a space; a wide shift is. Letters placed one by one
    // stay a word; a word placed apart is one.
    let file = page(
        "BT /F1 10 Tf 72 700 Td [(Ker) 30 (ning) -400 (apart)] TJ ET \
         BT /F1 10 Tf 72 600 Td (O) Tj 5 0 Td (ne) Tj 60 0 Td (two) Tj ET \
         BT /F1 10 Tf 3 Tr 72 500 Td (hidden) Tj ET",
    );
    assert_eq!(text(file), "Kerning apart\nOne two\nhidden");
}

#[test]
fn text_placed_by_the_transformation_matrix() {
    // Each piece at its text origin, moved there by `cm`.
    let file = page(
        "q 1 0 0 1 72 700 cm BT /F1 10 Tf (H) Tj ET Q \
         q 1 0 0 1 77 700 cm BT /F1 10 Tf (ello) Tj ET Q \
         q 1 0 0 1 120 700 cm BT /F1 10 Tf (world) Tj ET Q \
         q 2 0 0 2 72 600 cm BT /F1 5 Tf (next) Tj ET Q",
    );
    assert_eq!(text(file), "Hello world\nnext");
}

#[test]
fn rotated_lines() {
    // Text up the page: along its own line, the gaps are the same.
    let file = page(
        "BT /F1 10 Tf 0 1 -1 0 100 100 Tm (up) Tj 30 0 Td (the) Tj \
         0 -12 Td (side) Tj ET",
    );
    assert_eq!(text(file), "up the\nside");
}

#[test]
fn compressed_content() {
    let content = deflated(b"BT /F1 12 Tf 72 700 Td (Squeezed words) Tj ET");
    let file = document(
        &[stream("/Filter /FlateDecode", &content)],
        &format!("<< /Font << /F1 {HELVETICA} >> >>"),
        &[],
    );
    assert_eq!(text(file), "Squeezed words");
}

#[test]
fn encodings_and_glyph_names() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding \
                << /Type /Encoding /BaseEncoding /WinAnsiEncoding \
                /Differences [65 /eacute /f_i 200 /uni263A] >> >>";
    let file = document(
        &[stream(
            "",
            b"BT /F1 12 Tf 72 700 Td (caf\\351 A B \\310 \\223q\\224) Tj ET",
        )],
        &format!("<< /Font << /F1 {font} >> >>"),
        &[],
    );
    assert_eq!(text(file), "café é fi ☺ “q”");
}

#[test]
fn symbol_fonts_without_a_map_give_no_text() {
    let file = document(
        &[stream(
            "",
            b"BT /F1 12 Tf 72 700 Td (abc) Tj /F2 12 Tf (ok) Tj ET",
        )],
        &format!(
            "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Symbol >> \
             /F2 {HELVETICA} >> >>"
        ),
        &[],
    );
    assert_eq!(text(file), "ok");
}

/// A ToUnicode map from the two-byte codes 1 and 2, and the range 16
/// to 17.
const TO_UNICODE: &[u8] = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CMapName /Test-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
2 beginbfchar
<0001> <65E5>
<0002> <672C>
endbfchar
1 beginbfrange
<0010> <0011> <0066>
endbfrange
endcmap
CMapName currentdict /CMap defineresource pop
end
end";

#[test]
fn composite_fonts_through_to_unicode() {
    // Object 5 is the ToUnicode map; the widths put a gap before code 16.
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H \
                /ToUnicode 5 0 R /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
                /BaseFont /Test /DW 1000 /W [1 [1000 1000] 16 17 500] >>] >>";
    let file = document(
        &[stream(
            "",
            b"BT /F1 10 Tf 72 700 Td <00010002> Tj [<0010> -600 <0011> <0011>] TJ \
              <0003> Tj ET",
        )],
        &format!("<< /Font << /F1 {font} >> >>"),
        &[stream("", TO_UNICODE)],
    );
    assert_eq!(text(file), "日本f gg");
}

#[test]
fn widths_at_the_end_of_the_cids() {
    // A W array starting at the last CID: read without overflowing.
    let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H \
                /ToUnicode 5 0 R /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 \
                /BaseFont /Test /W [4294967295 [500 500 500]] >>] >>";
    let file = document(
        &[stream("", b"BT /F1 10 Tf <00010002> Tj ET")],
        &format!("<< /Font << /F1 {font} >> >>"),
        &[stream("", TO_UNICODE)],
    );
    assert_eq!(text(file), "日本");
}

#[test]
fn simple_fonts_use_to_unicode_first() {
    let map = b"begincmap
1 begincodespacerange
<00> <FF>
endcodespacerange
1 beginbfchar
<41> <0058>
endbfchar
endcmap";
    let font = "<< /Type /Font /Subtype /TrueType /BaseFont /Arial \
                /Encoding /WinAnsiEncoding /ToUnicode 5 0 R >>";
    let file = document(
        &[stream("", b"BT /F1 12 Tf 72 700 Td (AB) Tj ET")],
        &format!("<< /Font << /F1 {font} >> >>"),
        &[stream("", map)],
    );
    assert_eq!(text(file), "XB", "A mapped, B from the encoding");
}

#[test]
fn forms_are_read_once_each_time_drawn() {
    // Object 5 shows text and draws itself, and object 6, which draws 5.
    let resources =
        format!("<< /Font << /F1 {HELVETICA} >> /XObject << /Me 5 0 R /Other 6 0 R >> >>");
    let form = |text: &str| {
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources {resources}"),
            format!("BT /F1 10 Tf ({text}) Tj ET /Me Do /Other Do").as_bytes(),
        )
    };
    let file = document(
        &[stream("", b"BT /F1 10 Tf (page) Tj ET /Me Do")],
        &resources,
        &[form("me"), form("other")],
    );
    assert_eq!(text(file), "page me other");
}

#[test]
fn limits_keep_what_was_read() {
    let words = "BT /F1 10 Tf 72 700 Td (alpha beta gamma) Tj ET";
    let cut = pdf_text(
        page(words),
        &PdfLimits {
            max_text: 8,
            ..PdfLimits::default()
        },
    )
    .expect("the file reads");
    assert_eq!(cut, "alpha be");

    let few = pdf_text(
        page(words),
        &PdfLimits {
            max_operations: 8,
            ..PdfLimits::default()
        },
    )
    .expect("the file reads");
    assert_eq!(few, "alph", "four operators, then four letters");

    // A content stream of 16 MiB in a few kilobytes: cut at the limit.
    let mut bomb = b"BT /F1 10 Tf (start) Tj ET ".to_vec();
    bomb.resize(16 << 20, b' ');
    bomb.extend_from_slice(b"BT /F1 10 Tf (end) Tj ET");
    let file = document(
        &[stream("/Filter /FlateDecode", &deflated(&bomb))],
        &format!("<< /Font << /F1 {HELVETICA} >> >>"),
        &[],
    );
    assert!(file.len() < 256 << 10, "{} bytes", file.len());
    let started = std::time::Instant::now();
    let read = pdf_text(
        file,
        &PdfLimits {
            max_decoded: 1 << 20,
            ..PdfLimits::default()
        },
    )
    .expect("the file reads");
    assert_eq!(read, "start", "the end is past the limit");
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn files_that_are_not_pdfs_or_locked() {
    assert_eq!(
        pdf_text(b"plain words, not a PDF".to_vec(), &PdfLimits::default()),
        Err(PdfError::Invalid)
    );
    assert_eq!(
        pdf_text(Vec::new(), &PdfLimits::default()),
        Err(PdfError::Invalid)
    );
}

#[test]
fn files_locked_with_a_password() {
    // RC4 encryption whose check value no password, the empty one
    // included, matches.
    let hex = "00".repeat(32);
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_vec(),
        format!("<< /Filter /Standard /V 1 /R 2 /O <{hex}> /U <{hex}> /P -4 >>").into_bytes(),
    ];
    let file = pdf_with_trailer(
        &objects,
        &format!(
            "/Encrypt 4 0 R /ID [<{}> <{}>]",
            "11".repeat(16),
            "11".repeat(16)
        ),
    );
    assert_eq!(
        pdf_text(file, &PdfLimits::default()),
        Err(PdfError::Password)
    );
}

#[test]
fn damaged_content_is_read_as_far_as_it_goes() {
    let file = page("BT /F1 10 Tf (before) Tj ET 1 2 m 3 l (( BT /F1 10 Tf (after) Tj ET");
    let read = text(file);
    assert!(read.starts_with("before"), "{read:?}");
}
