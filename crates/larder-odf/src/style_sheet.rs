//! Named and automatic styles, resolved to the formatting they give.

use std::collections::HashMap;

use crate::Element;
use crate::XmlDocument;
use crate::namespace;
use serde::Deserialize;
use serde::Serialize;

/// How many parents a style chain may have before it is cut off (and how
/// a loop of parents ends).
const MAX_CHAIN: usize = 32;

/// The styles of a document: common styles from `styles.xml`, the
/// automatic styles of `content.xml`, defaults and font faces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyleSheet {
    /// Common styles by family, then name. Parents are always common.
    common: Families,
    /// Automatic styles by family, then name; looked up before common ones.
    automatic: Families,
    /// Default styles by family.
    defaults: HashMap<String, Style>,
    /// Font face names (`style:font-name`) to their families.
    fonts: HashMap<String, String>,
}

/// Styles by family, then name.
type Families = HashMap<String, HashMap<String, Style>>;

/// One style as written, before its parents are applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Style {
    parent: Option<String>,
    text: TextProperties,
    paragraph: ParagraphProperties,
    /// A table style: whether the table fills the width between the
    /// margins (`table:align="margins"`, or `style:rel-width="100%"`).
    fills_width: Option<bool>,
    /// A table cell style's own properties.
    cell: CellProperties,
    /// A column style's `style:column-width`.
    column_width: Option<String>,
    /// A row style's height.
    row_height: RowHeight,
    /// A cell style aligning by the value's type: no alignment of its
    /// own, whatever its parents had.
    aligned_by_value: bool,
}

/// The formatting of a spreadsheet cell (D-096). `None` means "as the
/// parent style has it"; resolved, "as the program showing it likes".
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CellFormat {
    /// Its text's font, size, colour and decoration.
    pub text: TextProperties,
    /// Horizontal alignment; `None` is by the value (numbers right, text
    /// left).
    pub align: Option<Align>,
    /// Everything else a cell style sets.
    pub cell: CellProperties,
}

/// What `style:table-cell-properties` sets, and the number format.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CellProperties {
    /// `#rrggbb` or `transparent`.
    pub background: Option<String>,
    /// The lines round the cell.
    pub borders: Borders,
    /// Vertical alignment.
    pub vertical: Option<VerticalAlign>,
    /// Whether text wraps onto more lines.
    pub wrap: Option<bool>,
    /// The number format, the name of a data style (16.1c reads them).
    pub data_style: Option<String>,
}

/// Lines round a cell, each as OpenDocument writes it: `none`, or a
/// width, a style and a colour (`0.06pt solid #000000`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Borders {
    /// Above.
    pub top: Option<String>,
    /// On the right.
    pub right: Option<String>,
    /// Below.
    pub bottom: Option<String>,
    /// On the left.
    pub left: Option<String>,
}

/// Where a cell's contents sit, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VerticalAlign {
    /// At the top.
    Top,
    /// In the middle.
    Middle,
    /// At the bottom.
    Bottom,
}

/// A row's height: as written, and whether it fits its contents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowHeight {
    /// `style:row-height`, `0.178in`.
    pub height: Option<String>,
    /// `style:use-optimal-row-height`: the program showing it sizes the
    /// row to its contents, the height being what it last found.
    pub fits_contents: Option<bool>,
}

/// Character formatting. `None` means "as the parent style has it".
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextProperties {
    /// Bold (`fo:font-weight` bold, or 600 and up).
    pub bold: Option<bool>,
    /// Italic or oblique.
    pub italic: Option<bool>,
    /// Underlined, in any style.
    pub underline: Option<bool>,
    /// Struck through, in any style.
    pub strikethrough: Option<bool>,
    /// A font family name, `Liberation Serif`.
    pub font_family: Option<String>,
    /// A length (`12pt`), or a percentage where no size it applies to is
    /// known. A percentage over a known length is resolved to points.
    pub font_size: Option<String>,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// The background behind the text, `#rrggbb` or `transparent`.
    pub highlight: Option<String>,
    /// Superscript or subscript.
    pub position: Option<TextPosition>,
}

/// Superscript and subscript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextPosition {
    /// On the line.
    Normal,
    /// Raised.
    Super,
    /// Lowered.
    Sub,
}

/// Paragraph formatting. `None` means "as the parent style has it".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParagraphProperties {
    /// How lines are aligned.
    pub align: Option<Align>,
    /// Lengths as written (`0.5in`, `1cm`).
    pub margin_left: Option<String>,
    pub margin_right: Option<String>,
    pub margin_top: Option<String>,
    pub margin_bottom: Option<String>,
    pub text_indent: Option<String>,
    /// Whether the paragraph starts a new page (`fo:break-before`).
    pub page_break_before: Option<bool>,
}

/// Paragraph alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Align {
    /// The start of the line in the writing direction.
    Start,
    /// The end of the line in the writing direction.
    End,
    /// Left, whatever the direction.
    Left,
    /// Right, whatever the direction.
    Right,
    /// Centred.
    Center,
    /// Justified to both sides.
    Justify,
}

impl StyleSheet {
    /// The formatting a cell styled `style` (its own, its row's or its
    /// column's) has, the table cell default included.
    pub fn cell_format(&self, style: Option<&str>) -> CellFormat {
        let mut format = CellFormat::default();
        let chain = self.chain("table-cell", style);
        for style in self
            .defaults
            .get("table-cell")
            .into_iter()
            .chain(chain.into_iter().rev())
        {
            format.text.apply(&style.text);
            if style.aligned_by_value {
                format.align = None;
            } else {
                set(&mut format.align, style.paragraph.align.as_ref());
            }
            format.cell.apply(&style.cell);
        }
        format
    }

    /// The width of a column styled `style`.
    pub fn column_width(&self, style: Option<&str>) -> Option<String> {
        self.chain("table-column", style)
            .into_iter()
            .find_map(|style| style.column_width.clone())
    }

    /// The height of a row styled `style`.
    pub fn row_height(&self, style: Option<&str>) -> RowHeight {
        let mut height = RowHeight::default();
        for style in self.chain("table-row", style).into_iter().rev() {
            set(&mut height.height, style.row_height.height.as_ref());
            set(
                &mut height.fits_contents,
                style.row_height.fits_contents.as_ref(),
            );
        }
        height
    }

    /// The styles of a document whose `styles.xml` is `styles` (if it has
    /// one) and whose `content.xml` is `content`. The automatic styles of
    /// `styles.xml` belong to headers, footers and page layouts, not the
    /// body, and are left out.
    pub fn new(styles: Option<&XmlDocument>, content: &XmlDocument) -> Self {
        let mut sheet = Self::default();
        for document in styles.into_iter().chain([content]) {
            if let Some(fonts) = document.root.child(namespace::OFFICE, "font-face-decls") {
                sheet.read_fonts(fonts);
            }
        }
        if let Some(styles) = styles
            && let Some(common) = styles.root.child(namespace::OFFICE, "styles")
        {
            sheet.common = sheet.read_styles(common);
        }
        if let Some(automatic) = content.root.child(namespace::OFFICE, "automatic-styles") {
            sheet.automatic = sheet.read_styles(automatic);
        }
        sheet
    }

    /// The character formatting of a paragraph styled `style`, including
    /// the paragraph default.
    pub fn paragraph_text(&self, style: Option<&str>) -> TextProperties {
        let mut properties = TextProperties::default();
        if let Some(default) = self.defaults.get("paragraph") {
            properties.apply(&default.text);
        }
        for ancestor in self.chain("paragraph", style).iter().rev() {
            properties.apply(&ancestor.text);
        }
        properties
    }

    /// `base` with the text style `style` (and its parents) applied over it.
    pub fn text(&self, base: &TextProperties, style: &str) -> TextProperties {
        let mut properties = base.clone();
        for ancestor in self.chain("text", Some(style)).iter().rev() {
            properties.apply(&ancestor.text);
        }
        properties
    }

    /// The paragraph formatting of a paragraph styled `style`.
    pub fn paragraph(&self, style: Option<&str>) -> ParagraphProperties {
        let mut properties = ParagraphProperties::default();
        if let Some(default) = self.defaults.get("paragraph") {
            properties.apply(&default.paragraph);
        }
        for ancestor in self.chain("paragraph", style).iter().rev() {
            properties.apply(&ancestor.paragraph);
        }
        properties
    }

    /// Whether a style named `name` of `family` exists.
    pub fn has(&self, family: &str, name: &str) -> bool {
        find(&self.automatic, family, name)
            .or_else(|| find(&self.common, family, name))
            .is_some()
    }

    /// What the automatic paragraph style `name` itself sets, over its
    /// parent. `None` for a common style.
    pub fn own_paragraph(&self, name: &str) -> Option<&ParagraphProperties> {
        Some(&find(&self.automatic, "paragraph", name)?.paragraph)
    }

    /// The common parent of the automatic paragraph style `name`: the
    /// named style it stands for. `None` for a common style.
    pub fn parent(&self, name: &str) -> Option<&str> {
        find(&self.automatic, "paragraph", name)?.parent.as_deref()
    }

    /// Whether a table of style `name` fills the width between the
    /// margins, as its style or a parent says.
    #[must_use]
    pub fn table_fills_width(&self, name: &str) -> bool {
        self.chain("table", Some(name))
            .iter()
            .find_map(|style| style.fills_width)
            .unwrap_or(false)
    }

    /// `style` and its parents, the style first: an automatic style of
    /// that name if there is one, else the common one, and then common
    /// parents.
    fn chain(&self, family: &str, style: Option<&str>) -> Vec<&Style> {
        let mut chain = Vec::new();
        let mut next = style.and_then(|name| {
            find(&self.automatic, family, name).or_else(|| find(&self.common, family, name))
        });
        while let Some(style) = next {
            if chain.len() >= MAX_CHAIN {
                break;
            }
            chain.push(style);
            next = style
                .parent
                .as_deref()
                .and_then(|parent| find(&self.common, family, parent));
        }
        chain
    }

    fn read_fonts(&mut self, declarations: &Element) {
        for face in declarations.elements() {
            if !face.is(namespace::STYLE, "font-face") {
                continue;
            }
            if let (Some(name), Some(family)) = (
                face.attribute(namespace::STYLE, "name"),
                face.attribute(namespace::SVG, "font-family"),
            ) {
                self.fonts.insert(name.to_owned(), unquote(family));
            }
        }
    }

    /// The styles in `container`; default styles go straight into the
    /// sheet.
    fn read_styles(&mut self, container: &Element) -> Families {
        let mut families = Families::new();
        for element in container.elements() {
            let default = element.is(namespace::STYLE, "default-style");
            if !default && !element.is(namespace::STYLE, "style") {
                continue;
            }
            let Some(family) = element.attribute(namespace::STYLE, "family") else {
                continue;
            };
            let style = self.read_style(element);
            if default {
                self.defaults.insert(family.to_owned(), style);
            } else if let Some(name) = element.attribute(namespace::STYLE, "name") {
                families
                    .entry(family.to_owned())
                    .or_default()
                    .insert(name.to_owned(), style);
            }
        }
        families
    }

    /// Adds `element`, a `style:style` just written into `content.xml`'s
    /// automatic styles.
    pub(crate) fn add_automatic(&mut self, element: &Element) {
        if let (Some(family), Some(name)) = (
            element.attribute(namespace::STYLE, "family"),
            element.attribute(namespace::STYLE, "name"),
        ) {
            let style = self.read_style(element);
            self.automatic
                .entry(family.to_owned())
                .or_default()
                .insert(name.to_owned(), style);
        }
    }

    fn read_style(&self, element: &Element) -> Style {
        Style {
            parent: element
                .attribute(namespace::STYLE, "parent-style-name")
                .map(str::to_owned),
            text: element
                .child(namespace::STYLE, "text-properties")
                .map(|properties| self.read_text(properties))
                .unwrap_or_default(),
            paragraph: element
                .child(namespace::STYLE, "paragraph-properties")
                .map(read_paragraph)
                .unwrap_or_default(),
            fills_width: element
                .child(namespace::STYLE, "table-properties")
                .and_then(|properties| {
                    // Only what the style says itself: the rest comes from
                    // its parent.
                    let align = properties.attribute(namespace::TABLE, "align");
                    let width = properties.attribute(namespace::STYLE, "rel-width");
                    (align.is_some() || width.is_some())
                        .then(|| align == Some("margins") || width == Some("100%"))
                }),
            cell: read_cell(element),
            aligned_by_value: element
                .child(namespace::STYLE, "table-cell-properties")
                .and_then(|properties| properties.attribute(namespace::STYLE, "text-align-source"))
                == Some("value-type"),
            column_width: element
                .child(namespace::STYLE, "table-column-properties")
                .and_then(|properties| properties.attribute(namespace::STYLE, "column-width"))
                .map(str::to_owned),
            row_height: element
                .child(namespace::STYLE, "table-row-properties")
                .map(|properties| RowHeight {
                    height: properties
                        .attribute(namespace::STYLE, "row-height")
                        .map(str::to_owned),
                    fits_contents: properties
                        .attribute(namespace::STYLE, "use-optimal-row-height")
                        .map(|value| value == "true"),
                })
                .unwrap_or_default(),
        }
    }

    fn read_text(&self, properties: &Element) -> TextProperties {
        let fo = |local| properties.attribute(namespace::FO, local);
        let style = |local| properties.attribute(namespace::STYLE, local);
        let line = |local| style(local).map(|value| value != "none");
        TextProperties {
            bold: fo("font-weight").map(is_bold),
            italic: fo("font-style").map(|value| value == "italic" || value == "oblique"),
            underline: line("text-underline-style"),
            strikethrough: line("text-line-through-style"),
            font_family: style("font-name")
                .and_then(|name| self.fonts.get(name).cloned())
                .or_else(|| fo("font-family").map(unquote)),
            font_size: fo("font-size").map(str::to_owned),
            color: fo("color").map(str::to_owned),
            highlight: fo("background-color").map(str::to_owned),
            position: style("text-position").map(read_position),
        }
    }
}

impl TextProperties {
    /// Applies what `over` sets on top of `self`. A percentage size is
    /// taken of the size it replaces, where that is in points.
    pub fn apply(&mut self, over: &TextProperties) {
        set(&mut self.bold, over.bold.as_ref());
        set(&mut self.italic, over.italic.as_ref());
        set(&mut self.underline, over.underline.as_ref());
        set(&mut self.strikethrough, over.strikethrough.as_ref());
        set(&mut self.font_family, over.font_family.as_ref());
        set(&mut self.color, over.color.as_ref());
        set(&mut self.highlight, over.highlight.as_ref());
        set(&mut self.position, over.position.as_ref());
        if let Some(size) = &over.font_size
            && let Some(size) = scaled_size(self.font_size.as_deref(), size)
        {
            self.font_size = Some(size);
        }
    }
}

impl ParagraphProperties {
    /// Applies what `over` sets on top of `self`.
    pub fn apply(&mut self, over: &ParagraphProperties) {
        set(&mut self.align, over.align.as_ref());
        set(&mut self.margin_left, over.margin_left.as_ref());
        set(&mut self.margin_right, over.margin_right.as_ref());
        set(&mut self.margin_top, over.margin_top.as_ref());
        set(&mut self.margin_bottom, over.margin_bottom.as_ref());
        set(&mut self.text_indent, over.text_indent.as_ref());
        set(&mut self.page_break_before, over.page_break_before.as_ref());
    }
}

impl CellProperties {
    /// Applies what `over` sets on top of `self`.
    pub fn apply(&mut self, over: &CellProperties) {
        set(&mut self.background, over.background.as_ref());
        set(&mut self.borders.top, over.borders.top.as_ref());
        set(&mut self.borders.right, over.borders.right.as_ref());
        set(&mut self.borders.bottom, over.borders.bottom.as_ref());
        set(&mut self.borders.left, over.borders.left.as_ref());
        set(&mut self.vertical, over.vertical.as_ref());
        set(&mut self.wrap, over.wrap.as_ref());
        set(&mut self.data_style, over.data_style.as_ref());
    }
}

/// The cell properties and number format of the style `element`.
fn read_cell(element: &Element) -> CellProperties {
    let mut cell = CellProperties {
        data_style: element
            .attribute(namespace::STYLE, "data-style-name")
            .map(str::to_owned),
        ..CellProperties::default()
    };
    let Some(properties) = element.child(namespace::STYLE, "table-cell-properties") else {
        return cell;
    };
    let fo = |local| {
        properties
            .attribute(namespace::FO, local)
            .map(str::to_owned)
    };
    cell.background = fo("background-color");
    let all = fo("border");
    cell.borders = Borders {
        top: fo("border-top").or_else(|| all.clone()),
        right: fo("border-right").or_else(|| all.clone()),
        bottom: fo("border-bottom").or_else(|| all.clone()),
        left: fo("border-left").or(all),
    };
    cell.vertical = match properties.attribute(namespace::STYLE, "vertical-align") {
        Some("top") => Some(VerticalAlign::Top),
        Some("middle") => Some(VerticalAlign::Middle),
        Some("bottom") => Some(VerticalAlign::Bottom),
        // `automatic` and the unknown: as the parent has it.
        _ => None,
    };
    cell.wrap = properties
        .attribute(namespace::FO, "wrap-option")
        .map(|value| value == "wrap");
    cell
}

fn read_paragraph(properties: &Element) -> ParagraphProperties {
    let fo = |local| {
        properties
            .attribute(namespace::FO, local)
            .map(str::to_owned)
    };
    ParagraphProperties {
        align: properties
            .attribute(namespace::FO, "text-align")
            .and_then(|value| match value {
                "start" => Some(Align::Start),
                "end" => Some(Align::End),
                "left" => Some(Align::Left),
                "right" => Some(Align::Right),
                "center" => Some(Align::Center),
                "justify" => Some(Align::Justify),
                _ => None,
            }),
        margin_left: fo("margin-left"),
        margin_right: fo("margin-right"),
        margin_top: fo("margin-top"),
        margin_bottom: fo("margin-bottom"),
        text_indent: fo("text-indent"),
        // `column` and the like aren't understood: left unset, so a style
        // written over this one keeps them.
        page_break_before: match properties.attribute(namespace::FO, "break-before") {
            Some("page") => Some(true),
            Some("auto") => Some(false),
            _ => None,
        },
    }
}

/// `fo:font-weight`: `bold`, or a number from 600.
fn is_bold(value: &str) -> bool {
    value == "bold" || value.parse::<u16>().is_ok_and(|weight| weight >= 600)
}

/// `style:text-position`: `super`, `sub`, or a signed percentage first.
fn read_position(value: &str) -> TextPosition {
    let first = value.split_whitespace().next().unwrap_or_default();
    match first {
        "super" => TextPosition::Super,
        "sub" => TextPosition::Sub,
        _ => match first.trim_end_matches('%').parse::<f64>() {
            Ok(raise) if raise > 0.0 => TextPosition::Super,
            Ok(raise) if raise < 0.0 => TextPosition::Sub,
            _ => TextPosition::Normal,
        },
    }
}

/// `size` over `base`. A percentage of a length becomes points, and a
/// percentage of a percentage one percentage; one that isn't a positive
/// number is ignored (`None`).
fn scaled_size(base: Option<&str>, size: &str) -> Option<String> {
    let Some(percent) = size.strip_suffix('%') else {
        return Some(size.to_owned());
    };
    let percent = positive(percent.parse::<f64>().ok())?;
    let Some(base) = base else {
        return Some(size.to_owned());
    };
    if let Some(points) = points(base) {
        return positive(Some(points * percent / 100.0))
            .map(|points| format!("{}pt", number(points)));
    }
    if let Some(outer) = positive(base.strip_suffix('%').and_then(|value| value.parse().ok())) {
        return positive(Some(outer * percent / 100.0))
            .map(|percent| format!("{}%", number(percent)));
    }
    Some(size.to_owned())
}

/// A length in points, above zero: `pt`, `pc`, `in`, `cm`, `mm` and CSS
/// `px`.
pub(crate) fn points(length: &str) -> Option<f64> {
    positive(signed_points(length))
}

/// A length in points, zero and below included: `None` if it isn't a
/// finite length in a known unit.
pub(crate) fn signed_points(length: &str) -> Option<f64> {
    let units = [
        ("pt", 1.0),
        ("pc", 12.0),
        ("in", 72.0),
        ("cm", 72.0 / 2.54),
        ("mm", 72.0 / 25.4),
        ("px", 0.75),
    ];
    units.iter().find_map(|(unit, scale)| {
        let value = length.strip_suffix(unit)?.parse::<f64>().ok()? * scale;
        value.is_finite().then_some(value)
    })
}

/// `value` if it is a finite number above zero.
fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

/// `value` rounded to hundredths, without trailing zeros.
fn number(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Sets `field` to `over` where `over` is set.
fn set<T: Clone>(field: &mut Option<T>, over: Option<&T>) {
    if let Some(value) = over {
        *field = Some(value.clone());
    }
}

/// The style `name` of `family` in `families`.
fn find<'s>(families: &'s Families, family: &str, name: &str) -> Option<&'s Style> {
    families.get(family)?.get(name)
}

/// A font family as written in `svg:font-family`, without its quotes.
fn unquote(family: &str) -> String {
    family.trim().trim_matches(['\'', '"']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;

    const STYLES: &str = concat!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" "#,
        r#"xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" "#,
        r#"xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0">"#,
        r#"<office:font-face-decls><style:font-face style:name="Serif" svg:font-family="'Liberation Serif'"/>"#,
        r#"<style:font-face style:name="Sans" svg:font-family="'Liberation Sans'"/></office:font-face-decls>"#,
        r#"<office:styles>"#,
        r#"<style:default-style style:family="paragraph"><style:text-properties style:font-name="Serif" fo:font-size="12pt"/></style:default-style>"#,
        r#"<style:style style:name="Heading" style:family="paragraph"><style:paragraph-properties fo:margin-top="0.2in"/>"#,
        r#"<style:text-properties style:font-name="Sans" fo:font-size="14pt"/></style:style>"#,
        r#"<style:style style:name="Heading_20_1" style:family="paragraph" style:parent-style-name="Heading">"#,
        r#"<style:text-properties fo:font-size="130%" fo:font-weight="bold"/></style:style>"#,
        r#"<style:style style:name="Loop" style:family="paragraph" style:parent-style-name="Loop"/>"#,
        r#"</office:styles></office:document-styles>"#,
    );
    const CONTENT: &str = concat!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" "#,
        r#"xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">"#,
        r#"<office:automatic-styles>"#,
        r#"<style:style style:name="P1" style:family="paragraph" style:parent-style-name="Heading_20_1">"#,
        r#"<style:paragraph-properties fo:text-align="center"/></style:style>"#,
        r##"<style:style style:name="Heading" style:family="paragraph" style:parent-style-name="Heading">"##,
        r##"<style:text-properties fo:color="#0000ff"/></style:style>"##,
        r#"<style:style style:name="T1" style:family="text"><style:text-properties fo:font-style="italic" "#,
        r##"style:text-underline-style="solid" fo:color="#c00000" style:text-position="super 58%"/></style:style>"##,
        r#"</office:automatic-styles></office:document-content>"#,
    );

    fn sheet() -> StyleSheet {
        let limits = Limits::default();
        let styles = XmlDocument::parse(STYLES, "styles.xml", &limits).expect("styles read");
        let content = XmlDocument::parse(CONTENT, "content.xml", &limits).expect("content reads");
        StyleSheet::new(Some(&styles), &content)
    }

    #[test]
    fn paragraph_styles_inherit_down_their_chain() {
        let sheet = sheet();
        let text = sheet.paragraph_text(Some("P1"));
        assert_eq!(text.bold, Some(true), "bold from Heading 1");
        assert_eq!(
            text.font_family.as_deref(),
            Some("Liberation Sans"),
            "font from Heading"
        );
        assert_eq!(
            text.font_size.as_deref(),
            Some("18.2pt"),
            "130% of Heading's 14pt"
        );
        let paragraph = sheet.paragraph(Some("P1"));
        assert_eq!(
            paragraph.align,
            Some(Align::Center),
            "alignment from the automatic style"
        );
        assert_eq!(
            paragraph.margin_top.as_deref(),
            Some("0.2in"),
            "margin from Heading"
        );
        let plain = sheet.paragraph_text(None);
        assert_eq!(
            (
                plain.font_family.as_deref(),
                plain.font_size.as_deref(),
                plain.bold
            ),
            (Some("Liberation Serif"), Some("12pt"), None),
            "an unstyled paragraph has the default"
        );
    }

    #[test]
    fn text_styles_apply_over_the_paragraph() {
        let sheet = sheet();
        let base = sheet.paragraph_text(Some("Heading"));
        let text = sheet.text(&base, "T1");
        assert_eq!(
            (
                text.italic,
                text.underline,
                text.color.as_deref(),
                text.position
            ),
            (
                Some(true),
                Some(true),
                Some("#c00000"),
                Some(TextPosition::Super)
            ),
            "the span's properties"
        );
        assert_eq!(
            text.font_size.as_deref(),
            Some("14pt"),
            "the paragraph's size stays"
        );
        assert_eq!(
            sheet.text(&base, "Missing"),
            base,
            "an unknown style changes nothing"
        );
    }

    #[test]
    fn loops_and_missing_parents_end() {
        let sheet = sheet();
        assert_eq!(
            sheet.paragraph_text(Some("Loop")).font_size.as_deref(),
            Some("12pt"),
            "a style that is its own parent still resolves"
        );
        assert!(
            sheet.has("paragraph", "P1") && !sheet.has("text", "P1"),
            "families are separate"
        );
    }

    #[test]
    fn automatic_styles_dont_replace_common_ones() {
        let sheet = sheet();
        // content.xml's automatic "Heading" has the common "Heading" as
        // parent: its own colour over the common one's font.
        let text = sheet.paragraph_text(Some("Heading"));
        assert_eq!(
            (text.color.as_deref(), text.font_family.as_deref()),
            (Some("#0000ff"), Some("Liberation Sans")),
            "the automatic style, then its common parent"
        );
        assert_eq!(
            sheet.paragraph_text(Some("Heading_20_1")).color,
            None,
            "a child of the common style doesn't see the automatic one"
        );
    }

    #[test]
    fn percentage_sizes_resolve_or_are_ignored() {
        let cases = [
            (Some("12pt"), "150%", Some("18pt")),
            (Some("0.5in"), "50%", Some("18pt")),
            (Some("16px"), "100%", Some("12pt")),
            (Some("80%"), "50%", Some("40%")),
            (None, "130%", Some("130%")),
            (Some("12pt"), "NaN%", None),
            (Some("12pt"), "-50%", None),
            (Some("12pt"), "1e400%", None),
            (Some("12pt"), "10pt", Some("10pt")),
        ];
        for (base, size, resolved) in cases {
            assert_eq!(
                scaled_size(base, size).as_deref(),
                resolved,
                "{size} over {base:?}"
            );
        }
    }
}
