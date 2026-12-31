//! Formatted paste (D-083): HTML from other programs, as the browser parsed
//! it, cleaned into paragraphs and formatting the editor knows.
//!
//! The browser parses (its `DOMParser`, which runs no script and loads
//! nothing); the page copies the result into [`PasteNode`]s, and this
//! module decides what is kept. Only what the toolbar can make is: kinds
//! of paragraph, lists, alignment, bold, italic, underline, strikethrough,
//! superscript and subscript, font, size, colours, and links that pass
//! [`crate::is_safe_link`]. Everything else goes, its text kept.

use serde::Deserialize;
use serde::Serialize;

use crate::Align;
use crate::ListKind;
use crate::ParagraphKind;
use crate::TextPosition;
use crate::TextProperties;

/// The most paragraphs, or lines, a paste makes; the rest is left out.
pub const MAX_PASTED_PARAGRAPHS: usize = 10_000;

/// The most text a paste takes, in bytes; the rest is left out.
pub const MAX_PASTED_BYTES: usize = 1 << 20;

/// The deepest nesting followed; anything deeper is left out.
pub const MAX_PASTE_DEPTH: usize = 256;

/// A node of pasted HTML: an element with the attributes that matter, or
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteNode {
    /// An element.
    Element {
        /// Its local name, in lower case: `p`, `span`.
        name: String,
        /// Name (lower case) and value.
        attributes: Vec<(String, String)>,
        children: Vec<PasteNode>,
    },
    /// Text, as the document holds it (not yet collapsed).
    Text(String),
}

/// A pasted paragraph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastedParagraph {
    /// A heading, quotation, preformatted text or body text.
    pub kind: ParagraphKind,
    /// Its alignment, if it says.
    pub align: Option<Align>,
    /// The list it is in, if any.
    pub list: Option<PastedList>,
    /// Its text.
    pub runs: Vec<PastedRun>,
}

/// Where a pasted paragraph is in lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastedList {
    pub kind: ListKind,
    /// 1 for the outermost list.
    pub level: usize,
}

/// Text of one formatting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastedRun {
    /// Line breaks as `'\n'`.
    pub text: String,
    /// Its formatting, over that where it goes.
    pub format: TextProperties,
    /// The link it is, if any.
    pub link: Option<String>,
}

/// The paragraphs `root` holds (an HTML document's `body`, or any
/// element).
#[must_use]
pub fn pasted_paragraphs(root: &PasteNode) -> Vec<PastedParagraph> {
    let mut walk = Walk::default();
    walk.node(root, &Context::default(), 0);
    walk.finish_paragraph();
    walk.paragraphs
}

/// What applies where the walk is.
#[derive(Debug, Clone, Default)]
struct Context {
    format: TextProperties,
    link: Option<String>,
    kind: Option<ParagraphKind>,
    align: Option<Align>,
    /// The lists around, outermost first.
    lists: Vec<ListKind>,
    /// A list Word marks with `mso-list` on a paragraph: its level.
    word_list: Option<usize>,
    preformatted: bool,
}

#[derive(Debug, Default)]
struct Walk {
    paragraphs: Vec<PastedParagraph>,
    /// The paragraph being made, if any text has come since the last
    /// block began or ended.
    open: Option<PastedParagraph>,
    /// Text taken so far, in bytes, and line breaks.
    bytes: usize,
    lines: usize,
}

impl Walk {
    fn node(&mut self, node: &PasteNode, outer: &Context, depth: usize) {
        if depth > MAX_PASTE_DEPTH || self.full() {
            return;
        }
        let (name, attributes, children) = match node {
            PasteNode::Text(text) => {
                self.text(text, outer);
                return;
            }
            PasteNode::Element {
                name,
                attributes,
                children,
            } => (name.as_str(), attributes, children),
        };
        let attribute = |wanted: &str| {
            attributes
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value.as_str())
        };
        if is_skipped(name) {
            return;
        }
        let style = attribute("style").map(declarations).unwrap_or_default();
        // Word's list bullets and numbers, written out as text.
        if style
            .iter()
            .any(|(property, value)| property == "mso-list" && value == "ignore")
        {
            return;
        }
        if name == "br" {
            // The page's own filler in an empty paragraph shows nothing.
            if attribute("class")
                .is_some_and(|class| class.split_whitespace().any(|c| c == "odt-fill"))
            {
                self.open.get_or_insert_with(|| new_paragraph(outer));
                return;
            }
            // A break that starts a paragraph is its first line: one that
            // ends it shows nothing (taken off when it finishes).
            match &self.open {
                None => self.open = Some(new_paragraph(outer)),
                Some(_) => self.text_raw("\n", outer),
            }
            return;
        }
        let mut context = outer.clone();
        let block = is_block(name);
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name[1..].parse().unwrap_or(1);
                context.kind = Some(ParagraphKind::Heading(level));
            }
            "blockquote" => context.kind = Some(ParagraphKind::Quote),
            "pre" => {
                context.kind = Some(ParagraphKind::Code);
                context.preformatted = true;
            }
            "ul" => context.lists.push(ListKind::Bulleted),
            "ol" => context.lists.push(ListKind::Numbered),
            "b" | "strong" => context.format.bold = Some(true),
            "i" | "em" | "cite" | "var" | "dfn" => context.format.italic = Some(true),
            "u" | "ins" => context.format.underline = Some(true),
            "s" | "strike" | "del" => context.format.strikethrough = Some(true),
            "sup" => context.format.position = Some(TextPosition::Super),
            "sub" => context.format.position = Some(TextPosition::Sub),
            "code" | "kbd" | "samp" | "tt" => {
                context.format.font_family = Some("Liberation Mono".to_owned());
            }
            "a" => {
                if let Some(href) = attribute("href").map(str::trim)
                    && crate::is_safe_link(href)
                {
                    context.link = Some(href.to_owned());
                }
            }
            "font" => {
                if let Some(color) = attribute("color").and_then(color) {
                    context.format.color = Some(color);
                }
                if let Some(face) = attribute("face").and_then(font_family) {
                    context.format.font_family = Some(face);
                }
            }
            _ => {}
        }
        if block && let Some(align) = attribute("align").and_then(align) {
            context.align = Some(align);
        }
        for (property, value) in &style {
            apply(&mut context, property, value, block);
        }
        if block {
            self.finish_paragraph();
            if name == "p" || name == "div" {
                // A Word list paragraph says its level in its style.
                context.word_list = style.iter().find_map(|(property, value)| {
                    (property == "mso-list")
                        .then(|| word_list_level(value))
                        .flatten()
                });
            }
        }
        for child in children {
            self.node(child, &context, depth + 1);
        }
        if block {
            // An empty paragraph of its own still counts: a blank line.
            if self.open.is_none() && matches!(name, "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
            {
                self.open = Some(new_paragraph(&context));
            }
            self.finish_paragraph();
        }
    }

    /// Text as HTML shows it: runs of white space as one space, outside
    /// preformatted text.
    fn text(&mut self, text: &str, context: &Context) {
        if context.preformatted {
            self.text_raw(&text.replace("\r\n", "\n").replace('\r', "\n"), context);
            return;
        }
        let mut collapsed = String::with_capacity(text.len());
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                if !collapsed.ends_with(' ') {
                    collapsed.push(' ');
                }
            } else {
                collapsed.push(c);
            }
        }
        // White space at the start of a paragraph, or after a space or a
        // line break, shows nothing.
        let after_space = self.open.as_ref().is_none_or(|open| {
            open.runs
                .last()
                .is_none_or(|run| run.text.ends_with(' ') || run.text.ends_with('\n'))
        });
        let text = if after_space {
            collapsed.trim_start_matches(' ')
        } else {
            &collapsed
        };
        if !text.is_empty() {
            self.text_raw(text, context);
        }
    }

    fn text_raw(&mut self, text: &str, context: &Context) {
        if self.full() {
            return;
        }
        // What fits of the byte and line budgets, cut at a character.
        let room = MAX_PASTED_BYTES.saturating_sub(self.bytes);
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut text = &text[..end];
        let lines_left = MAX_PASTED_PARAGRAPHS.saturating_sub(self.lines);
        if let Some((cut, _)) = text.match_indices('\n').nth(lines_left) {
            text = &text[..cut];
        }
        self.bytes = self.bytes.saturating_add(text.len());
        self.lines = self.lines.saturating_add(text.matches('\n').count());
        let paragraph = self.open.get_or_insert_with(|| new_paragraph(context));
        match paragraph.runs.last_mut() {
            Some(run) if run.format == context.format && run.link == context.link => {
                run.text.push_str(text);
            }
            _ => paragraph.runs.push(PastedRun {
                text: text.to_owned(),
                format: context.format.clone(),
                link: context.link.clone(),
            }),
        }
    }

    fn finish_paragraph(&mut self) {
        let Some(mut paragraph) = self.open.take() else {
            return;
        };
        // Trailing white space shows nothing, nor does one last line
        // break (`<p>text<br></p>`, or preformatted text's last newline).
        let mut break_dropped = false;
        while let Some(run) = paragraph.runs.last_mut() {
            let mut kept = run.text.trim_end_matches(' ').len();
            if !break_dropped && run.text[..kept].ends_with('\n') {
                kept -= 1;
                break_dropped = true;
            }
            run.text.truncate(kept);
            if !run.text.is_empty() {
                break;
            }
            paragraph.runs.pop();
        }
        // Text past the budgets was cut as it came; only the paragraph
        // count is left to keep.
        if self.paragraphs.len() < MAX_PASTED_PARAGRAPHS {
            self.paragraphs.push(paragraph);
            self.lines = self.lines.saturating_add(1);
        }
    }

    /// Whether the paste has taken all it may.
    fn full(&self) -> bool {
        self.paragraphs.len() >= MAX_PASTED_PARAGRAPHS
            || self.lines >= MAX_PASTED_PARAGRAPHS
            || self.bytes >= MAX_PASTED_BYTES
    }
}

fn new_paragraph(context: &Context) -> PastedParagraph {
    let list = match (context.lists.last(), context.word_list) {
        (Some(kind), _) => Some(PastedList {
            kind: *kind,
            level: context.lists.len(),
        }),
        (None, Some(level)) => Some(PastedList {
            kind: ListKind::Bulleted,
            level,
        }),
        (None, None) => None,
    };
    PastedParagraph {
        kind: context.kind.unwrap_or(ParagraphKind::Normal),
        align: context.align,
        list,
        runs: Vec::new(),
    }
}

/// Elements whose content is never text of the document.
fn is_skipped(name: &str) -> bool {
    matches!(
        name,
        "head"
            | "script"
            | "style"
            | "title"
            | "meta"
            | "link"
            | "template"
            | "noscript"
            | "svg"
            | "math"
            | "object"
            | "embed"
            | "iframe"
            | "img"
            | "picture"
            | "video"
            | "audio"
            | "canvas"
            | "input"
            | "button"
            | "select"
            | "textarea"
    )
}

/// Elements that make a paragraph of their own.
fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "blockquote"
            | "pre"
            | "td"
            | "th"
            | "tr"
            | "dt"
            | "dd"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "aside"
            | "nav"
            | "address"
            | "figure"
            | "figcaption"
            | "hr"
            | "table"
            | "ul"
            | "ol"
            | "dl"
            | "main"
            | "body"
    )
}

/// A style attribute's declarations: property (lower case) and value
/// (trimmed, lower case unless it names a font), `!important` dropped.
fn declarations(style: &str) -> Vec<(String, String)> {
    style
        .split(';')
        .filter_map(|declaration| {
            let (property, value) = declaration.split_once(':')?;
            let property = property.trim().to_ascii_lowercase();
            let value = value.trim();
            let value = value
                .strip_suffix("!important")
                .map_or(value, str::trim_end);
            let value = if property == "font-family" {
                value.to_owned()
            } else {
                value.to_ascii_lowercase()
            };
            Some((property, value))
        })
        .collect()
}

/// Applies a style declaration to `context`.
fn apply(context: &mut Context, property: &str, value: &str, block: bool) {
    let format = &mut context.format;
    match property {
        "font-weight" => {
            format.bold = match value {
                "bold" | "bolder" => Some(true),
                "normal" | "lighter" => Some(false),
                number => number.parse::<u32>().ok().map(|weight| weight >= 600),
            }
            .or(format.bold);
        }
        "font-style" => match value {
            "italic" | "oblique" => format.italic = Some(true),
            "normal" => format.italic = Some(false),
            _ => {}
        },
        "text-decoration" | "text-decoration-line" => {
            if value.contains("underline") {
                format.underline = Some(true);
            }
            if value.contains("line-through") {
                format.strikethrough = Some(true);
            }
            if value == "none" {
                format.underline = Some(false);
                format.strikethrough = Some(false);
            }
        }
        "vertical-align" => match value {
            "super" => format.position = Some(TextPosition::Super),
            "sub" => format.position = Some(TextPosition::Sub),
            "baseline" => format.position = Some(TextPosition::Normal),
            _ => {}
        },
        "color" => {
            if let Some(color) = color(value) {
                format.color = Some(color);
            }
        }
        // A block's background is the page's, not the text's (a code
        // block's grey, a dark editor's black).
        "background-color" | "background" if !block => {
            if let Some(color) = color(value) {
                // White behind text on a white page is no highlight.
                format.highlight = (color != "#ffffff").then_some(color);
            }
        }
        "font-size" => {
            if let Some(size) = font_size(value) {
                format.font_size = Some(size);
            }
        }
        "font-family" => {
            if let Some(family) = font_family(value) {
                format.font_family = Some(family);
            }
        }
        "white-space" => match value {
            "pre" | "pre-wrap" | "break-spaces" => context.preformatted = true,
            "normal" | "nowrap" | "pre-line" => context.preformatted = false,
            _ => {}
        },
        "text-align" if block => {
            if let Some(align) = align(value) {
                context.align = Some(align);
            }
        }
        _ => {}
    }
}

fn align(value: &str) -> Option<Align> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" => Some(Align::Left),
        "right" => Some(Align::Right),
        "center" | "middle" => Some(Align::Center),
        "justify" => Some(Align::Justify),
        "start" => Some(Align::Start),
        "end" => Some(Align::End),
        _ => None,
    }
}

/// A colour as `#rrggbb`: `#rgb`, `#rrggbb`, `rgb()` or `rgba()` that
/// isn't see-through, or a few names. `None` for anything else, such as
/// `transparent`, `inherit` or Word's `windowtext`.
fn color(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let hex = |text: &str| text.chars().all(|c| c.is_ascii_hexdigit());
    if let Some(digits) = value.strip_prefix('#') {
        return match digits.len() {
            6 if hex(digits) => Some(format!("#{digits}")),
            3 if hex(digits) => Some(digits.chars().fold(String::from("#"), |mut out, c| {
                out.push(c);
                out.push(c);
                out
            })),
            _ => None,
        };
    }
    if let Some(inner) = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|part| !part.is_empty())
            .collect();
        // Whole channels from 0 to 255 (fractions are dropped); a
        // percentage is left out.
        let channel = |part: &str| {
            let whole = part.split('.').next()?.parse::<u32>().ok()?;
            u8::try_from(whole.min(255)).ok()
        };
        if let [red, green, blue, rest @ ..] = parts.as_slice() {
            // Fully see-through (`0`, `0.0`, `0%`): no colour.
            if let Some(alpha) = rest.first()
                && alpha
                    .trim_end_matches('%')
                    .parse::<f64>()
                    .is_ok_and(|alpha| alpha == 0.0)
            {
                return None;
            }
            let [red, green, blue] = [channel(red)?, channel(green)?, channel(blue)?];
            return Some(format!("#{red:02x}{green:02x}{blue:02x}"));
        }
        return None;
    }
    let named = match value.as_str() {
        "black" => "#000000",
        "white" => "#ffffff",
        "red" => "#ff0000",
        "green" => "#008000",
        "blue" => "#0000ff",
        "yellow" => "#ffff00",
        "gray" | "grey" => "#808080",
        "orange" => "#ffa500",
        "purple" => "#800080",
        _ => return None,
    };
    Some(named.to_owned())
}

/// A font size in points, from points, pixels or ems (of 12 points),
/// between 1 and 400.
fn font_size(value: &str) -> Option<String> {
    let value = value.trim();
    let (number, factor) = [("pt", 1.0), ("px", 0.75), ("em", 12.0)]
        .into_iter()
        .find_map(|(unit, factor)| Some((value.strip_suffix(unit)?, factor)))?;
    let points = number.trim().parse::<f64>().ok()? * factor;
    (1.0..=400.0)
        .contains(&points)
        .then(|| format!("{}pt", (points * 10.0).round() / 10.0))
}

/// The first family of a `font-family` list, if it is a font name the
/// page shows ([`crate::html`]'s rule). Generic families (`serif`) are
/// left to the document.
fn font_family(value: &str) -> Option<String> {
    let first = value.split(',').next()?.trim();
    let name = first.trim_matches(['"', '\'']).trim();
    let generic = matches!(
        name.to_ascii_lowercase().as_str(),
        "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "inherit"
    );
    (crate::html::is_font_name(name) && !generic).then(|| name.to_owned())
}

/// The level in Word's `mso-list: l0 level2 lfo1`.
fn word_list_level(value: &str) -> Option<usize> {
    value
        .split_whitespace()
        .find_map(|part| part.strip_prefix("level")?.parse().ok())
        .map(|level: usize| level.clamp(1, 10))
}
