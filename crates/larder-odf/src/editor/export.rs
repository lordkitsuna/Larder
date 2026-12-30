//! Documents saved as Markdown or as a web page (D-084). Each carries what
//! its format can hold of the model, and no more: see the decision for
//! what each leaves out.

use std::fmt::Write;
use std::sync::Arc;

use super::Editor;
use super::Position;
use super::Selection;
use super::span_properties;
use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::ListKind;
use crate::Paragraph;
use crate::ParagraphKind;
use crate::Run;
use crate::Wrapper;
use crate::html;
use crate::namespace;

/// The largest Markdown export: as large as the page Larder shows.
pub const MAX_MARKDOWN: usize = crate::MAX_HTML;

/// The largest web-page export, its pictures written in.
pub const MAX_WEB_PAGE: usize = 64 << 20;

/// The style sheet of an exported web page: the page's look, without the
/// app around it.
const PAGE_CSS: &str = include_str!("export.css");

/// How a picture's address starts while the page is drawn. Document text
/// can't hold it: the renderer escapes every `"` it writes from one.
const STAND_IN: &str = "src=\"data:image/larder-";

/// Lists nested deeper than this are written at this depth: Markdown
/// readers show no more, and each level indents every line.
const MAX_INDENT: usize = 48;

impl Editor {
    /// The document as Markdown (CommonMark, with GitHub's tables and
    /// strikethrough): headings, paragraphs, quotations, code, lists,
    /// tables, links, bold, italic and strikethrough. `None` past
    /// [`MAX_MARKDOWN`].
    #[must_use]
    pub fn to_markdown(&self) -> Option<String> {
        let mut markdown = Markdown::default();
        self.markdown_blocks(&self.blocks, &mut markdown, "", &ListContext::default());
        markdown.end_code();
        if markdown.full {
            return None;
        }
        let mut out = markdown.out;
        let kept = out.trim_end().len();
        out.truncate(kept);
        out.push('\n');
        Some(out)
    }

    /// The document as a web page of its own, titled `title`: the page as
    /// Larder shows it, its pictures written in. `None` if the page
    /// before its pictures would be larger than Larder shows
    /// ([`crate::MAX_HTML`]), or with them larger than [`MAX_WEB_PAGE`].
    #[must_use]
    pub fn to_web_page(&self, title: &str) -> Option<String> {
        // The page is drawn with short stand-ins for the pictures, then
        // written out with each in its place.
        let mut links = crate::PictureLinks::default();
        let mut pictures = Vec::new();
        for entry in self.document.package().entries() {
            if !crate::is_picture_part(&entry.path) {
                continue;
            }
            let Some(media_type) = crate::picture_type(&entry.data) else {
                continue;
            };
            let stand_in = format!("data:image/larder-{}", pictures.len());
            links.local.insert(entry.path.clone(), stand_in);
            pictures.push(InlinePicture {
                media_type,
                data: &entry.data,
                encoded: None,
            });
        }
        let body = crate::render_html_with(&self.document, &self.blocks, &links)?;
        let mut page = String::from(
            "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>",
        );
        html::escape(&mut page, title);
        page.push_str("</title>\n<style>\n");
        page.push_str(PAGE_CSS);
        page.push_str("</style>\n</head>\n<body>\n");
        write_pictures(&mut page, &body, &mut pictures, MAX_WEB_PAGE)?;
        page.push_str("\n</body>\n</html>\n");
        (page.len() <= MAX_WEB_PAGE).then_some(page)
    }

    /// `blocks` with their text at `indent`, inside the lists `lists`.
    fn markdown_blocks(
        &self,
        blocks: &[Block],
        markdown: &mut Markdown,
        indent: &str,
        lists: &ListContext,
    ) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => {
                    let index = markdown.next_paragraph();
                    self.markdown_paragraph(paragraph, index, markdown, indent);
                }
                Block::Container(container) => match container.kind {
                    ContainerKind::List => self.markdown_list(container, markdown, indent, lists),
                    ContainerKind::Table => self.markdown_table(container, markdown, indent),
                    _ => self.markdown_blocks(&container.children, markdown, indent, lists),
                },
                Block::Other(node) => {
                    if let Some(text) = html::other_text(node) {
                        let mut escaped = String::new();
                        escape_markdown(&mut escaped, text.trim());
                        markdown.block(indent, &lines(&escaped));
                    }
                }
            }
        }
    }

    /// A list whose bullets or numbers sit at `indent`: each item's
    /// content one marker's width in from it.
    fn markdown_list(
        &self,
        list: &Container,
        markdown: &mut Markdown,
        indent: &str,
        outer: &ListContext,
    ) {
        let lists = ListContext {
            style: list
                .wrapper
                .attribute(namespace::TEXT, "style-name")
                .map(str::to_owned)
                .or_else(|| outer.style.clone()),
            level: outer.level.saturating_add(1),
        };
        let kind = lists
            .style
            .as_deref()
            .and_then(|style| self.document.list_marker(style, lists.level))
            .unwrap_or(ListKind::Bulleted);
        let mut number: u64 = 0;
        for child in &list.children {
            let Block::Container(item) = child else {
                self.markdown_blocks(std::slice::from_ref(child), markdown, indent, &lists);
                continue;
            };
            if item.kind != ContainerKind::ListItem {
                // A list header: its text without a marker.
                markdown.end_item();
                self.markdown_blocks(&item.children, markdown, indent, &lists);
                continue;
            }
            let marker = if kind == ListKind::Numbered {
                number = number.saturating_add(1);
                format!("{number}. ")
            } else {
                "- ".to_owned()
            };
            let content = if indent.len() < MAX_INDENT {
                format!("{indent}{}", " ".repeat(marker.len()))
            } else {
                indent.to_owned()
            };
            // The marker goes before the item's first line, whatever it
            // holds: a paragraph, a list, a table, code.
            markdown.start_item(format!("{indent}{marker}"));
            self.markdown_blocks(&item.children, markdown, &content, &lists);
        }
        markdown.end_item();
    }

    /// One paragraph, its lines at `indent`.
    fn markdown_paragraph(
        &self,
        paragraph: &Paragraph,
        index: usize,
        markdown: &mut Markdown,
        indent: &str,
    ) {
        let kind = self
            .paragraph_kind(Selection::caret(Position::new(index, 0)))
            .unwrap_or(ParagraphKind::Normal);
        if kind == ParagraphKind::Code {
            markdown.code_line(indent, &plain_runs(paragraph.runs()));
            return;
        }
        let text = self.markdown_runs(paragraph.runs());
        if text.trim().is_empty() {
            return;
        }
        let one_line = || text.replace("\\\n", " ").trim().to_owned();
        let shown = match kind {
            ParagraphKind::Heading(level) => vec![format!(
                "{} {}",
                "#".repeat(usize::from(level.clamp(1, 6))),
                one_line()
            )],
            ParagraphKind::Title => vec![format!("# {}", one_line())],
            ParagraphKind::Subtitle => vec![format!("## {}", one_line())],
            ParagraphKind::Quote => lines(&text)
                .into_iter()
                .map(|line| format!("> {line}"))
                .collect(),
            ParagraphKind::Normal | ParagraphKind::Code => lines(&text),
        };
        markdown.block(indent, &shown);
    }

    /// The runs as Markdown text: emphasis and links around what they
    /// cover, line breaks as backslash breaks.
    fn markdown_runs(&self, runs: &[Run]) -> String {
        let mut pieces: Vec<Piece> = Vec::new();
        for run in runs {
            let (text, wrappers) = match run {
                Run::Text { text, wrappers } => (text.clone(), wrappers),
                Run::Object { node, wrappers } => match html::object_text(node) {
                    Some(text) => (text, wrappers),
                    None => continue,
                },
            };
            let format = span_properties(self, wrappers);
            let piece = Piece {
                text,
                bold: format.bold == Some(true),
                italic: format.italic == Some(true),
                struck: format.strikethrough == Some(true),
                link: link_of(wrappers),
            };
            match pieces.last_mut() {
                Some(last) if last.same_marks(&piece) => last.text.push_str(&piece.text),
                _ => pieces.push(piece),
            }
        }
        let texts: Vec<String> = pieces
            .iter()
            .map(|piece| {
                let mut escaped = String::new();
                escape_markdown(&mut escaped, &piece.text);
                escaped.replace('\n', "\\\n")
            })
            .collect();
        let mut out = String::new();
        for (index, (piece, escaped)) in pieces.iter().zip(&texts).enumerate() {
            // Emphasis must hug its text: spaces go outside the marks.
            let core = escaped.trim_matches(' ');
            if core.is_empty() || !piece.has_marks() {
                push_text(&mut out, escaped);
                continue;
            }
            let before = &escaped[..escaped.len() - escaped.trim_start_matches(' ').len()];
            let after = &escaped[escaped.trim_end_matches(' ').len()..];
            push_text(&mut out, before);
            let previous = out.chars().next_back();
            let next = if after.is_empty() {
                texts.get(index + 1).and_then(|text| text.chars().next())
            } else {
                Some(' ')
            };
            let shown = emphasised(piece, core, previous, next);
            if piece.link.is_some() && out.ends_with('!') && !out.ends_with("\\!") {
                // `![` would start a picture.
                out.pop();
                out.push_str("\\!");
            }
            out.push_str(&shown);
            out.push_str(after);
        }
        out
    }

    /// A table at `indent`, as GitHub's pipe table with its first row the
    /// header; or, if a cell holds more than a line, its cells as
    /// paragraphs.
    fn markdown_table(&self, table: &Container, markdown: &mut Markdown, indent: &str) {
        let mut rows = Vec::new();
        collect_rows(&table.children, &mut rows);
        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut plain = true;
        for row in &rows {
            let mut cells = Vec::new();
            for cell in &row.children {
                let Block::Container(cell) = cell else {
                    continue;
                };
                let mut paragraphs = Vec::new();
                self.cell_paragraphs(&cell.children, markdown, &mut paragraphs);
                plain &=
                    paragraphs.len() <= 1 && !paragraphs.iter().any(|text| text.contains('\n'));
                cells.push(paragraphs);
            }
            grid.push(cells.into_iter().map(|cell| cell.join(" ")).collect());
        }
        if grid.is_empty() {
            return;
        }
        if !plain {
            for cell in grid.iter().flatten() {
                if !cell.trim().is_empty() {
                    markdown.block(indent, &lines(cell));
                }
            }
            return;
        }
        let columns = grid.iter().map(Vec::len).max().unwrap_or(0).max(1);
        let mut shown = Vec::new();
        for (index, row) in grid.iter().enumerate() {
            let mut line = String::from("|");
            for column in 0..columns {
                // A cell's text has its `|` escaped already.
                let cell = row.get(column).map_or("", String::as_str);
                write!(line, " {cell} |").expect("writing to a String cannot fail");
            }
            shown.push(line);
            if index == 0 {
                shown.push(format!("|{}", " --- |".repeat(columns)));
            }
        }
        markdown.block(indent, &shown);
    }

    /// The Markdown text of each paragraph in a table cell, in order.
    fn cell_paragraphs(&self, blocks: &[Block], markdown: &mut Markdown, out: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => {
                    markdown.next_paragraph();
                    let text = self.markdown_runs(paragraph.runs());
                    if !text.trim().is_empty() {
                        out.push(text.trim().to_owned());
                    }
                }
                Block::Container(container) => {
                    self.cell_paragraphs(&container.children, markdown, out);
                }
                Block::Other(_) => {}
            }
        }
    }
}

/// A picture to write into an exported page.
#[derive(Debug)]
struct InlinePicture<'d> {
    media_type: &'static str,
    data: &'d [u8],
    /// Its base64, once a place shows it.
    encoded: Option<String>,
}

/// The lists a block is in: the style that names their markers, and how
/// deep it is (1 the outermost).
#[derive(Debug, Default)]
struct ListContext {
    style: Option<String>,
    level: usize,
}

/// Text of one set of Markdown marks.
#[derive(Debug)]
struct Piece {
    text: String,
    bold: bool,
    italic: bool,
    struck: bool,
    link: Option<String>,
}

impl Piece {
    fn same_marks(&self, other: &Self) -> bool {
        (self.bold, self.italic, self.struck, &self.link)
            == (other.bold, other.italic, other.struck, &other.link)
    }

    fn has_marks(&self) -> bool {
        self.bold || self.italic || self.struck || self.link.is_some()
    }
}

/// Lines of preformatted text waiting for their fence.
#[derive(Debug)]
struct PendingCode {
    indent: String,
    lines: Vec<String>,
}

/// Markdown being written.
#[derive(Debug, Default)]
struct Markdown {
    out: String,
    /// Paragraphs met so far, in reading order.
    paragraphs: usize,
    code: Option<PendingCode>,
    /// A list item's indent and marker, for the item's first line.
    marker: Option<String>,
    /// Past [`MAX_MARKDOWN`]: nothing more is written.
    full: bool,
}

impl Markdown {
    /// The index of the next paragraph.
    fn next_paragraph(&mut self) -> usize {
        self.paragraphs += 1;
        self.paragraphs - 1
    }

    /// Starts a list item: `marker` (with its indent) goes before its
    /// first line.
    fn start_item(&mut self, marker: String) {
        self.end_code();
        // An item that starts with a list: both markers on its first line
        // (`- - a`). The inner marker's indent is the outer item's width.
        let marker = match self.marker.take() {
            Some(outer) => match marker.get(outer.len()..) {
                Some(inner) => format!("{outer}{inner}"),
                None => marker,
            },
            None => marker,
        };
        self.marker = Some(marker);
    }

    /// Ends a list item; one with nothing in it is left out.
    fn end_item(&mut self) {
        self.end_code();
        self.marker = None;
    }

    /// A block of its own: `lines` at `indent`, the first after a waiting
    /// list marker instead if there is one.
    fn block(&mut self, indent: &str, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        self.end_code();
        self.write(indent, lines);
    }

    fn write(&mut self, indent: &str, lines: &[String]) {
        let first = self.marker.take().unwrap_or_else(|| indent.to_owned());
        let size = lines
            .iter()
            .map(|line| line.len().saturating_add(indent.len()).saturating_add(1))
            .fold(first.len().saturating_add(2), usize::saturating_add);
        if self.full || self.out.len().saturating_add(size) > MAX_MARKDOWN {
            self.full = true;
            return;
        }
        if !self.out.is_empty() {
            self.out.push_str("\n\n");
        }
        for (index, line) in lines.iter().enumerate() {
            if index == 0 {
                self.out.push_str(&first);
            } else {
                self.out.push('\n');
                if !line.is_empty() {
                    self.out.push_str(indent);
                }
            }
            self.out.push_str(line);
        }
    }

    /// A line of preformatted text at `indent`.
    fn code_line(&mut self, indent: &str, line: &str) {
        if self.code.as_ref().is_some_and(|code| code.indent != indent) {
            self.end_code();
        }
        match &mut self.code {
            Some(code) => code.lines.push(line.to_owned()),
            None => {
                self.code = Some(PendingCode {
                    indent: indent.to_owned(),
                    lines: vec![line.to_owned()],
                });
            }
        }
    }

    /// Closes preformatted text with a fence longer than any run of
    /// backticks in it.
    fn end_code(&mut self) {
        let Some(code) = self.code.take() else {
            return;
        };
        let longest = code
            .lines
            .iter()
            .flat_map(|line| line.split(|c| c != '`'))
            .map(str::len)
            .max()
            .unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        let mut shown = Vec::with_capacity(code.lines.len() + 2);
        shown.push(fence.clone());
        shown.extend(
            code.lines
                .iter()
                .flat_map(|line| line.split('\n'))
                .map(str::to_owned),
        );
        shown.push(fence);
        self.write(&code.indent, &shown);
    }
}

/// Puts `body` on the end of `page` with each picture's stand-in replaced
/// by its data URL. `None` if `page` would pass `max` bytes.
fn write_pictures(
    page: &mut String,
    body: &str,
    pictures: &mut [InlinePicture<'_>],
    max: usize,
) -> Option<()> {
    let mut rest = body;
    while let Some(at) = rest.find(STAND_IN) {
        page.push_str(&rest[..at]);
        let after = &rest[at + STAND_IN.len()..];
        let end = after.find('"')?;
        let picture = pictures.get_mut(after[..end].parse::<usize>().ok()?)?;
        // Each picture is encoded once, however often it is shown, and
        // only if it fits.
        let encoded_len = picture.data.len().div_ceil(3).saturating_mul(4);
        if page.len().saturating_add(encoded_len).saturating_add(64) > max {
            return None;
        }
        let encoded = picture.encoded.get_or_insert_with(|| base64(picture.data));
        write!(page, "src=\"data:{};base64,{encoded}", picture.media_type)
            .expect("writing to a String cannot fail");
        // The closing quote stays in `rest`.
        rest = &after[end..];
    }
    if page.len().saturating_add(rest.len()) > max {
        return None;
    }
    page.push_str(rest);
    Some(())
}

/// The lines of paragraph text, each safe at the start of a line.
fn lines(text: &str) -> Vec<String> {
    text.split('\n').map(line_start).collect()
}

/// `line` safe at the start of a line: not read as code (by its
/// indent), a list, a heading's underline or a rule.
fn line_start(line: &str) -> String {
    // Markdown has no leading spaces outside code: they go.
    let line = line.trim_start_matches([' ', '\t']);
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && line[digits..].starts_with(['.', ')']) {
        return format!("{}\\{}", &line[..digits], &line[digits..]);
    }
    if line.starts_with(['-', '+', '=']) {
        return format!("\\{line}");
    }
    line.to_owned()
}

/// Puts `text` on the end of `out`, escaping a `&` that would start a
/// character reference with what came before.
fn push_text(out: &mut String, text: &str) {
    if out.ends_with('&')
        && !out.ends_with("\\&")
        && text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '#')
    {
        out.pop();
        out.push_str("\\&");
    }
    out.push_str(text);
}

/// `core` with its marks: Markdown's where they read as such between
/// `previous` and `next`, HTML's otherwise. Then its link.
fn emphasised(piece: &Piece, core: &str, previous: Option<char>, next: Option<char>) -> String {
    let first = core.chars().next();
    let last = core.chars().next_back();
    let punctuation =
        |c: Option<char>| c.is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace());
    let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    // CommonMark's flanking rules, and no run of marks running into
    // another.
    let opens = !punctuation(first) || space(previous) || punctuation(previous);
    let closes = !punctuation(last) || space(next) || punctuation(next);
    let touching = previous.is_some_and(|c| matches!(c, '*' | '~' | '_'))
        || next.is_some_and(|c| matches!(c, '*' | '~' | '_'));
    let html = !opens || !closes || touching || core.contains('\n');
    let mut open = String::new();
    let mut close = String::new();
    for (on, mark, tag) in [
        (piece.struck, "~~", "del"),
        (piece.bold, "**", "strong"),
        (piece.italic, "*", "em"),
    ] {
        if !on {
            continue;
        }
        if html {
            open.push_str(&format!("<{tag}>"));
            close.insert_str(0, &format!("</{tag}>"));
        } else {
            open.push_str(mark);
            close.insert_str(0, mark);
        }
    }
    let shown = format!("{open}{core}{close}");
    match &piece.link {
        Some(link) => format!("[{shown}]({})", link_target(link)),
        None => shown,
    }
}

/// Escapes the characters Markdown reads as marks.
fn escape_markdown(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let reference = c == '&'
            && chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphanumeric() || *next == '#');
        let picture = c == '!' && chars.peek() == Some(&'[');
        if reference
            || picture
            || matches!(
                c,
                '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '~'
            )
        {
            out.push('\\');
        }
        out.push(c);
    }
}

/// A link's target, with what would end it early, or end a table cell,
/// percent-encoded.
pub(super) fn link_target(href: &str) -> String {
    let mut out = String::with_capacity(href.len());
    for c in href.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '|' => out.push_str("%7C"),
            '\\' => out.push_str("%5C"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The link around a run, if it is one the page would follow.
pub(super) fn link_of(wrappers: &[Arc<Wrapper>]) -> Option<String> {
    wrappers
        .iter()
        .rev()
        .filter(|wrapper| wrapper.is(namespace::TEXT, "a"))
        .find_map(|wrapper| wrapper.attribute(namespace::XLINK, "href"))
        .filter(|href| crate::is_safe_link(href))
        .map(|href| href.trim().to_owned())
}

/// The runs' text, objects as what they show.
fn plain_runs(runs: &[Run]) -> String {
    let mut out = String::new();
    for run in runs {
        match run {
            Run::Text { text, .. } => out.push_str(text),
            Run::Object { node, .. } => {
                if let Some(text) = html::object_text(node) {
                    out.push_str(&text);
                }
            }
        }
    }
    out
}

/// The rows of a table, in order, through its row groups.
fn collect_rows<'b>(blocks: &'b [Block], rows: &mut Vec<&'b Container>) {
    for block in blocks {
        if let Block::Container(container) = block {
            match container.kind {
                ContainerKind::TableRow => rows.push(container),
                ContainerKind::TableHeaderRows
                | ContainerKind::TableRows
                | ContainerKind::TableRowGroup => collect_rows(&container.children, rows),
                _ => {}
            }
        }
    }
}

/// Standard base64, padded.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3).saturating_mul(4));
    for chunk in data.chunks(3) {
        let bytes = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let group = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
        for (position, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if position <= chunk.len() {
                // Six bits: always within the alphabet.
                let index = usize::try_from((group >> shift) & 63).unwrap_or(0);
                out.push(char::from(ALPHABET[index]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::InlinePicture;
    use super::base64;
    use super::write_pictures;

    #[test]
    fn a_picture_shown_many_times_is_encoded_once_and_bounded() {
        let data = vec![0_u8; 3000];
        let mut pictures = [InlinePicture {
            media_type: "image/png",
            data: &data,
            encoded: None,
        }];
        let body = "<img src=\"data:image/larder-0\">".repeat(1000);
        let mut page = String::new();
        assert_eq!(
            write_pictures(&mut page, &body, &mut pictures, 1 << 20),
            None,
            "a thousand copies of 4,000 bytes pass 1 MiB"
        );
        let mut page = String::new();
        let two = "<img src=\"data:image/larder-0\">".repeat(2);
        assert_eq!(
            write_pictures(&mut page, &two, &mut pictures, 1 << 20),
            Some(())
        );
        assert_eq!(
            page.matches("data:image/png;base64,AAAA").count(),
            2,
            "{page}"
        );
        assert!(page.ends_with("\">"), "{page}");
        let mut page = String::new();
        assert_eq!(
            write_pictures(
                &mut page,
                "<img src=\"data:image/larder-7\">",
                &mut pictures,
                1 << 20
            ),
            None,
            "no such picture"
        );
    }

    #[test]
    fn base64_pads_as_the_standard_says() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd, 0xfc]), "//79/A==");
    }
}
