//! The words of a PDF file, page by page, for content search (D-094).
//!
//! hayro-syntax reads the file's objects; this module reads the pages'
//! content streams, and the forms they draw, for the text-showing
//! operators, turning each font's codes into text and leaving a space or
//! a line end where the pen jumps. Content streams are decoded here, not
//! by hayro, so their size is limited; the file's own structure is read by
//! hayro, which is why the server runs this in a process of its own with a
//! memory limit.

use std::collections::HashMap;
use std::io::Read;
use std::rc::Rc;

use flate2::read::DeflateDecoder;
use flate2::read::ZlibDecoder;
use hayro_syntax::DecryptionError;
use hayro_syntax::Filter;
use hayro_syntax::LoadPdfError;
use hayro_syntax::Pdf;
use hayro_syntax::content::Instruction;
use hayro_syntax::content::UntypedIter;
use hayro_syntax::object::Array;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::object::Number;
use hayro_syntax::object::Object;
use hayro_syntax::object::ObjectIdentifier;
use hayro_syntax::object::Stream;
use hayro_syntax::page::Resources;

use crate::font::Code;
use crate::font::Font;
use crate::pdf_error::PdfError;

/// How much reading one PDF may do. Past a limit the text read so far is
/// kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfLimits {
    /// The most text kept, in bytes.
    pub max_text: usize,
    /// The most bytes of content streams, fonts' maps and forms decoded,
    /// all together.
    pub max_decoded: usize,
    /// The most operators and characters read, all together.
    pub max_operations: usize,
    /// How deep forms drawn in forms are followed.
    pub max_depth: usize,
}

impl Default for PdfLimits {
    fn default() -> Self {
        Self {
            max_text: 1 << 20,
            max_decoded: 256 << 20,
            max_operations: 20_000_000,
            max_depth: 16,
        }
    }
}

/// The text of the PDF file `bytes`: its pages in order, a blank line
/// between them, at most `limits.max_text` bytes.
///
/// # Errors
/// The file isn't a PDF, is too damaged to read, or needs a password.
pub fn pdf_text(bytes: Vec<u8>, limits: &PdfLimits) -> Result<String, PdfError> {
    let pdf = Pdf::new(bytes).map_err(|error| match error {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => PdfError::Password,
        LoadPdfError::Decryption(DecryptionError::UnsupportedAlgorithm) => PdfError::Encryption,
        LoadPdfError::Decryption(DecryptionError::InvalidEncryption) | LoadPdfError::Invalid => {
            PdfError::Invalid
        }
    })?;
    let mut reader = Reader {
        limits,
        text: String::new(),
        pending: None,
        decoded: 0,
        operations: 0,
        full: false,
        fonts: HashMap::new(),
        fallback: Rc::new(Font::fallback()),
    };
    for page in pdf.pages().iter() {
        if reader.full {
            break;
        }
        let content = reader.page_content(page.raw());
        reader.read_content(
            &content,
            page.resources(),
            Matrix::IDENTITY,
            0,
            &mut Vec::new(),
        );
        reader.gap(Gap::Page);
    }
    Ok(reader.text)
}

/// What separates two pieces of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    Space,
    Line,
    Page,
}

/// Reading one file.
struct Reader<'l> {
    limits: &'l PdfLimits,
    text: String,
    /// The gap to leave before the next text.
    pending: Option<Gap>,
    decoded: usize,
    operations: usize,
    /// A limit was reached: nothing more is read.
    full: bool,
    /// Fonts read, by their dictionaries' bytes.
    fonts: HashMap<Vec<u8>, Rc<Font>>,
    fallback: Rc<Font>,
}

/// The parts of the graphics state the reader uses, which `q` and `Q`
/// keep.
#[derive(Clone)]
struct TextParameters {
    /// The current transformation matrix, from `cm` and forms' own.
    ctm: Matrix,
    font: Rc<Font>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    /// `Tz`, as a fraction.
    scaling: f64,
    leading: f64,
}

/// Where the text of one content stream is.
struct TextState {
    parameters: TextParameters,
    /// The text matrix.
    matrix: Matrix,
    /// The text line matrix.
    line: Matrix,
    /// Where the last character shown ended, on the page.
    end: Option<Point>,
}

/// A point in the content stream's space.
#[derive(Debug, Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

/// A PDF matrix `[a b c d e f]`.
#[derive(Debug, Clone, Copy)]
struct Matrix([f64; 6]);

impl Matrix {
    const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// The matrix of `six` numbers, if they are.
    fn of(six: &Array<'_>) -> Option<Self> {
        let numbers: Vec<f64> = six.iter::<Number>().map(|n| n.as_f64()).collect();
        <[f64; 6]>::try_from(numbers).ok().map(Self)
    }

    /// This matrix, then `other`: `self × other`.
    fn then(self, other: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = other.0;
        Self([
            a * a2 + b * c2,
            a * b2 + b * d2,
            c * a2 + d * c2,
            c * b2 + d * d2,
            e * a2 + f * c2 + e2,
            e * b2 + f * d2 + f2,
        ])
    }

    /// This matrix moved by `(tx, ty)` in its own space.
    fn translated(self, tx: f64, ty: f64) -> Self {
        let [a, b, c, d, e, f] = self.0;
        Self([a, b, c, d, tx * a + ty * c + e, tx * b + ty * d + f])
    }

    /// Where its origin is.
    fn origin(self) -> Point {
        Point {
            x: self.0[4],
            y: self.0[5],
        }
    }
}

/// The most `q` levels kept; deeper ones are ignored, their `Q` too.
const MAX_SAVED: usize = 256;

impl Reader<'_> {
    /// The decoded content streams of the page `page`.
    fn page_content(&mut self, page: &Dict<'_>) -> Vec<u8> {
        if let Some(stream) = page.get::<Stream<'_>>(b"Contents") {
            return self.decode(&stream).unwrap_or_default();
        }
        let mut content = Vec::new();
        if let Some(streams) = page.get::<Array<'_>>(b"Contents") {
            for stream in streams.iter::<Stream<'_>>() {
                if let Some(data) = self.decode(&stream) {
                    content.extend(data);
                    // The streams are one, with white space between.
                    content.push(b'\n');
                }
            }
        }
        content
    }

    /// The decoded data of `stream`, within what is left of
    /// `max_decoded`.
    fn decode(&mut self, stream: &Stream<'_>) -> Option<Vec<u8>> {
        let left = self.limits.max_decoded.saturating_sub(self.decoded);
        if left == 0 {
            self.full = true;
            return None;
        }
        let filters = stream.filters();
        let mut data = match filters.as_slice() {
            [] => stream.raw_data().into_owned(),
            [Filter::FlateDecode] if !stream.dict().contains_key(b"DecodeParms") => {
                inflate(&stream.raw_data(), left)
            }
            // hayro's decoders, unlimited but rare here: the process's
            // memory limit stops them.
            _ => stream.decoded_data().ok()?.into_owned(),
        };
        data.truncate(left);
        self.decoded += data.len();
        Some(data)
    }

    /// Reads the content stream `data`, drawn with `resources` through
    /// `ctm`, `depth` forms deep, inside the forms `forms`.
    fn read_content(
        &mut self,
        data: &[u8],
        resources: &Resources<'_>,
        ctm: Matrix,
        depth: usize,
        forms: &mut Vec<ObjectIdentifier>,
    ) {
        let mut state = TextState {
            parameters: TextParameters {
                ctm,
                font: Rc::clone(&self.fallback),
                size: 1.0,
                char_spacing: 0.0,
                word_spacing: 0.0,
                scaling: 1.0,
                leading: 0.0,
            },
            matrix: Matrix::IDENTITY,
            line: Matrix::IDENTITY,
            end: None,
        };
        let mut saved = Vec::new();
        let mut instructions = UntypedIter::new(data);
        while let Some(instruction) = instructions.next() {
            if !self.count(1) {
                return;
            }
            let number = |at| operand_number(&instruction, at);
            let parameters = &mut state.parameters;
            match &**instruction.operator {
                b"BT" => {
                    state.matrix = Matrix::IDENTITY;
                    state.line = Matrix::IDENTITY;
                }
                b"q" if saved.len() < MAX_SAVED => saved.push(parameters.clone()),
                b"Q" => {
                    if let Some(restored) = saved.pop() {
                        *parameters = restored;
                    }
                }
                b"cm" => {
                    let matrix = Matrix([
                        number(0),
                        number(1),
                        number(2),
                        number(3),
                        number(4),
                        number(5),
                    ]);
                    parameters.ctm = matrix.then(parameters.ctm);
                }
                b"Tc" => parameters.char_spacing = number(0),
                b"Tw" => parameters.word_spacing = number(0),
                b"Tz" => parameters.scaling = number(0) / 100.0,
                b"TL" => parameters.leading = number(0),
                b"Tf" => {
                    parameters.size = number(1);
                    parameters.font = match instruction.operands().next() {
                        Some(Object::Name(name)) => self.font(resources, name),
                        _ => Rc::clone(&self.fallback),
                    };
                }
                b"Td" => state.next_line(number(0), number(1)),
                b"TD" => {
                    parameters.leading = -number(1);
                    state.next_line(number(0), number(1));
                }
                b"Tm" => {
                    let matrix = Matrix([
                        number(0),
                        number(1),
                        number(2),
                        number(3),
                        number(4),
                        number(5),
                    ]);
                    state.matrix = matrix;
                    state.line = matrix;
                }
                b"T*" => {
                    let leading = parameters.leading;
                    state.next_line(0.0, -leading);
                }
                b"Tj" => {
                    if let Some(Object::String(text)) = instruction.operands().next() {
                        self.show(&mut state, text);
                    }
                }
                b"'" => {
                    let leading = parameters.leading;
                    state.next_line(0.0, -leading);
                    if let Some(Object::String(text)) = instruction.operands().next() {
                        self.show(&mut state, text);
                    }
                }
                b"\"" => {
                    parameters.word_spacing = number(0);
                    parameters.char_spacing = number(1);
                    state.next_line(0.0, -state.parameters.leading);
                    if let Some(Object::String(text)) = instruction.operands().nth(2) {
                        self.show(&mut state, text);
                    }
                }
                b"TJ" => {
                    if let Some(Object::Array(items)) = instruction.operands().next() {
                        for item in items.iter::<Object<'_>>() {
                            match item {
                                Object::String(text) => self.show(&mut state, &text),
                                Object::Number(shift) => {
                                    let parameters = &state.parameters;
                                    let tx = -shift.as_f64() / 1000.0
                                        * parameters.size
                                        * parameters.scaling;
                                    state.matrix = state.matrix.translated(tx, 0.0);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                b"Do" if depth < self.limits.max_depth => {
                    if let Some(Object::Name(name)) = instruction.operands().next() {
                        let ctm = state.parameters.ctm;
                        self.read_form(resources, name, ctm, depth, forms);
                        state.end = None;
                    }
                }
                _ => {}
            }
            if self.full {
                return;
            }
        }
    }

    /// Reads the form `name` of `resources`, drawn through `ctm`, unless
    /// it is one of `forms`, which draw it.
    fn read_form(
        &mut self,
        resources: &Resources<'_>,
        name: &Name<'_>,
        ctm: Matrix,
        depth: usize,
        forms: &mut Vec<ObjectIdentifier>,
    ) {
        let Some(form) = resources.get_x_object(name) else {
            return;
        };
        if form.dict().get::<Name<'_>>(b"Subtype").as_deref() != Some(b"Form")
            || forms.contains(&form.obj_id())
        {
            return;
        }
        let own;
        let resources = match form.dict().get::<Dict<'_>>(b"Resources") {
            Some(dict) => {
                own = Resources::new(dict);
                &own
            }
            None => resources,
        };
        let ctm = form
            .dict()
            .get::<Array<'_>>(b"Matrix")
            .and_then(|matrix| Matrix::of(&matrix))
            .map_or(ctm, |matrix| matrix.then(ctm));
        if let Some(data) = self.decode(&form) {
            self.gap(Gap::Space);
            forms.push(form.obj_id());
            self.read_content(&data, resources, ctm, depth + 1, forms);
            forms.pop();
            self.gap(Gap::Space);
        }
    }

    /// The font `name` of `resources`.
    fn font(&mut self, resources: &Resources<'_>, name: &Name<'_>) -> Rc<Font> {
        let Some(dict) = resources.get_font(name) else {
            return Rc::clone(&self.fallback);
        };
        // By its bytes: hayro gives a dictionary inside another object
        // that object's number, and the same bytes in one file are the
        // same font.
        if let Some(font) = self.fonts.get(dict.data()) {
            return Rc::clone(font);
        }
        let font = Rc::new(Font::read(&dict, &mut |stream: &Stream<'_>| {
            self.decode(stream)
        }));
        self.fonts.insert(dict.data().to_vec(), Rc::clone(&font));
        font
    }

    /// Shows the string `bytes`: its text added, the pen moved past it.
    fn show(&mut self, state: &mut TextState, bytes: &[u8]) {
        let font = Rc::clone(&state.parameters.font);
        let mut glyph = String::new();
        for code in font.codes(bytes) {
            if !self.count(1) {
                return;
            }
            self.place(state);
            glyph.clear();
            font.text(code, &mut glyph);
            self.push(&glyph);
            let parameters = &state.parameters;
            let mut tx = font.width(code) * parameters.size + parameters.char_spacing;
            if code
                == (Code {
                    value: 32,
                    length: 1,
                })
            {
                tx += parameters.word_spacing;
            }
            state.matrix = state.matrix.translated(tx * parameters.scaling, 0.0);
            state.end = Some(state.device().origin());
            if self.full {
                return;
            }
        }
    }

    /// Leaves a gap if the pen moved since the last character: a line end
    /// if it moved across the line, a space if along it by more than a
    /// letter's spacing, or back.
    fn place(&mut self, state: &TextState) {
        let Some(end) = state.end else {
            return;
        };
        let device = state.device();
        let [a, b, c, d, _, _] = device.0;
        let along = a.hypot(b);
        let (ux, uy) = if along > 0.0 {
            (a / along, b / along)
        } else {
            (1.0, 0.0)
        };
        let size = state.parameters.size.abs() * along.max(c.hypot(d));
        let here = device.origin();
        let (x, y) = (here.x - end.x, here.y - end.y);
        let forward = x * ux + y * uy;
        let across = y * ux - x * uy;
        if across.abs() > size * 0.5 {
            self.gap(Gap::Line);
        } else if forward > size * 0.15 || forward < -size * 0.5 {
            self.gap(Gap::Space);
        }
    }

    /// Asks for at least `gap` before the next text.
    fn gap(&mut self, gap: Gap) {
        self.pending = self.pending.max(Some(gap));
    }

    /// Adds `text`, after the gap asked for, as far as `max_text` allows.
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(gap) = self.pending.take()
            && !self.text.is_empty()
            && !self.text.ends_with(char::is_whitespace)
        {
            let gap = match gap {
                Gap::Space => " ",
                Gap::Line => "\n",
                Gap::Page => "\n\n",
            };
            if !self.fits(gap) {
                return;
            }
            self.text.push_str(gap);
        }
        if self.fits(text) {
            self.text.push_str(text);
        } else {
            let room = self.limits.max_text.saturating_sub(self.text.len());
            self.text.push_str(&text[..text.floor_char_boundary(room)]);
        }
    }

    /// Whether `text` fits in `max_text`; if not, the reader is full.
    fn fits(&mut self, text: &str) -> bool {
        let fits = self.text.len() + text.len() <= self.limits.max_text;
        self.full |= !fits;
        fits
    }

    /// Counts `operations` more; whether they are within the limit.
    fn count(&mut self, operations: usize) -> bool {
        self.operations += operations;
        if self.operations > self.limits.max_operations {
            self.full = true;
        }
        !self.full
    }
}

impl TextState {
    /// Text space to the page's: the text matrix through the CTM.
    fn device(&self) -> Matrix {
        self.matrix.then(self.parameters.ctm)
    }

    /// `Td`: the next line, `(tx, ty)` from the start of this one.
    fn next_line(&mut self, tx: f64, ty: f64) {
        self.line = self.line.translated(tx, ty);
        self.matrix = self.line;
    }
}

/// Operand `at` of `instruction` as a number, or zero.
fn operand_number(instruction: &Instruction<'_, '_>, at: usize) -> f64 {
    match instruction.operands().nth(at) {
        Some(Object::Number(number)) => number.as_f64(),
        _ => 0.0,
    }
}

/// `data` inflated, at most `limit` bytes: zlib, or raw deflate as some
/// writers leave it; what a damaged stream gives before its error.
fn inflate(data: &[u8], limit: usize) -> Vec<u8> {
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let mut out = Vec::new();
    // A failed read keeps what it read, which is what is wanted.
    let zlib = ZlibDecoder::new(data).take(limit).read_to_end(&mut out);
    if zlib.is_err() && out.is_empty() {
        // Not zlib either: nothing to read.
        let _ = DeflateDecoder::new(data).take(limit).read_to_end(&mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflate_stops_at_the_limit() {
        use std::io::Write;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&vec![b'a'; 10 << 20])
            .expect("writes to memory work");
        let bomb = encoder.finish().expect("writes to memory work");
        assert!(bomb.len() < 64 << 10, "{} bytes compressed", bomb.len());
        assert_eq!(inflate(&bomb, 1000).len(), 1000, "cut at the limit");
        assert_eq!(inflate(b"not deflate", 1000), b"", "nothing from garbage");
    }

    #[test]
    fn matrices_multiply_in_order() {
        let scale = Matrix([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        let shift = Matrix([1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
        let origin = scale.translated(1.0, 1.0).then(shift).origin();
        assert!(
            (origin.x - 12.0).abs() < 1e-9 && (origin.y - 22.0).abs() < 1e-9,
            "scaled, then shifted: {origin:?}"
        );
        let origin = shift.then(scale).origin();
        assert!(
            (origin.x - 20.0).abs() < 1e-9 && (origin.y - 40.0).abs() < 1e-9,
            "shifted, then scaled: {origin:?}"
        );
    }

    #[test]
    fn matrices_move_in_their_own_space() {
        let moved = Matrix([0.0, 2.0, -2.0, 0.0, 10.0, 10.0]).translated(3.0, 1.0);
        let origin = moved.origin();
        assert!(
            (origin.x - 8.0).abs() < 1e-9 && (origin.y - 16.0).abs() < 1e-9,
            "rotated and scaled: {origin:?}"
        );
    }
}
