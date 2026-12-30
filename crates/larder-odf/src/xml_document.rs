//! A package part as an XML tree that writes back what it read.

use std::collections::HashMap;
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::BytesStart;
use quick_xml::events::Event;

use crate::Attribute;
use crate::Element;
use crate::Limits;
use crate::Node;
use crate::OdfError;
use crate::namespace;

/// One XML part (`content.xml`, `styles.xml`, the manifest).
///
/// Reading keeps every element, attribute, comment, processing instruction
/// and piece of text, whitespace included, so [`XmlDocument::to_xml`]
/// gives back the same tree. What changes is only how it is spelled:
/// `<a></a>` becomes `<a/>`, quotes become double, and CDATA sections
/// become escaped text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlDocument {
    /// Whether the part starts with an XML declaration; it is written back
    /// as version 1.0, UTF-8.
    pub declaration: bool,
    /// Comments, processing instructions and whitespace before the root.
    pub prolog: Vec<Node>,
    /// The document element.
    pub root: Element,
    /// The same after the root.
    pub epilog: Vec<Node>,
}

impl XmlDocument {
    /// Reads `bytes`, the part named `part` (for error messages). The part
    /// must be UTF-8, as OpenDocument requires; a byte order mark is
    /// skipped.
    pub fn from_bytes(bytes: &[u8], part: &str, limits: &Limits) -> Result<Self, OdfError> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let text = std::str::from_utf8(bytes).map_err(|error| OdfError::Xml {
            part: part.to_owned(),
            reason: format!("not UTF-8: {error}"),
        })?;
        Self::parse(text, part, limits)
    }

    /// Reads `text`, the part named `part` (for error messages).
    pub fn parse(text: &str, part: &str, limits: &Limits) -> Result<Self, OdfError> {
        Parser::new(part, limits).run(text)
    }

    /// The part as XML text.
    ///
    /// Refused with [`OdfError::Unwritable`], rather than written as XML no
    /// reader accepts: names that aren't XML names, characters XML forbids,
    /// `--` in a comment, `?>` in a processing instruction, and anything but
    /// whitespace as text outside the root. Code that takes text from users
    /// must drop forbidden characters first ([`is_xml_char`]).
    pub fn to_xml(&self) -> Result<String, OdfError> {
        let mut out = String::new();
        if self.declaration {
            out.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
        }
        for node in self.prolog.iter().chain(&self.epilog) {
            if let Node::Text(text) = node
                && !text.chars().all(is_xml_space)
            {
                return Err(unwritable("text outside the root element"));
            }
        }
        for node in &self.prolog {
            write_node(&mut out, node)?;
        }
        write_element(&mut out, &self.root)?;
        for node in &self.epilog {
            write_node(&mut out, node)?;
        }
        Ok(out)
    }
}

/// The state of one parse.
struct Parser<'p> {
    part: &'p str,
    limits: &'p Limits,
    declaration: bool,
    prolog: Vec<Node>,
    root: Option<Element>,
    epilog: Vec<Node>,
    /// Elements opened and not yet closed, outermost first.
    open: Vec<Element>,
    /// Namespace bindings in force, innermost last.
    bindings: Vec<Binding>,
    /// How many bindings each open element added.
    added: Vec<usize>,
    /// One shared copy of each namespace name.
    interned: HashMap<String, Arc<str>>,
    /// Elements, attributes, text and the like built so far.
    nodes: usize,
    /// Whether any event has been read (a declaration must be first).
    started: bool,
}

/// A prefix bound to a namespace by a declaration.
struct Binding {
    /// `""` for the default namespace.
    prefix: String,
    /// Empty where `xmlns=""` unbinds the default.
    uri: Arc<str>,
}

impl<'p> Parser<'p> {
    fn new(part: &'p str, limits: &'p Limits) -> Self {
        Self {
            part,
            limits,
            declaration: false,
            prolog: Vec::new(),
            root: None,
            epilog: Vec::new(),
            open: Vec::new(),
            bindings: Vec::new(),
            added: Vec::new(),
            interned: HashMap::new(),
            nodes: 0,
            started: false,
        }
    }

    fn run(mut self, text: &str) -> Result<XmlDocument, OdfError> {
        let mut reader = Reader::from_str(text);
        let config = reader.config_mut();
        config.check_end_names = true;
        config.check_comments = true;
        config.expand_empty_elements = false;
        config.trim_text_start = false;
        config.trim_text_end = false;
        loop {
            let event = reader.read_event().map_err(|error| {
                self.malformed(format!("{error} (near byte {})", reader.error_position()))
            })?;
            let first = !self.started;
            self.started = true;
            match event {
                Event::Start(start) => self.start(&start, false)?,
                Event::Empty(start) => self.start(&start, true)?,
                Event::End(_) => self.end()?,
                Event::Text(text) => self.text(&text.xml10_content())?,
                Event::CData(data) => self.text(&data.xml10_content())?,
                Event::GeneralRef(reference) => {
                    if self.open.is_empty() {
                        return Err(self.malformed("a reference outside the root".to_owned()));
                    }
                    let resolved = if reference.is_char_ref() {
                        reference
                            .resolve_char_ref()
                            .map_err(|error| self.malformed(error.to_string()))?
                            .map(String::from)
                    } else {
                        quick_xml::escape::resolve_predefined_entity(&reference.xml10_content())
                            .map(str::to_owned)
                    };
                    let Some(resolved) = resolved else {
                        return Err(self
                            .malformed(format!("unknown entity &{};", reference.xml10_content())));
                    };
                    self.text(&resolved)?;
                }
                Event::Comment(comment) => {
                    self.misc(Node::Comment(comment.xml10_content().into_owned()))?;
                }
                Event::PI(instruction) => {
                    self.misc(Node::ProcessingInstruction(
                        instruction.into_inner().into_owned(),
                    ))?;
                }
                Event::Decl(declaration) => {
                    if !first {
                        return Err(
                            self.malformed("an XML declaration that isn't first".to_owned())
                        );
                    }
                    let version = declaration
                        .version()
                        .map_err(|error| self.malformed(error.to_string()))?;
                    if version != "1.0" {
                        return Err(self.malformed(format!("XML version {version}, not 1.0")));
                    }
                    if let Some(encoding) = declaration.encoding() {
                        let encoding =
                            encoding.map_err(|error| self.malformed(error.to_string()))?;
                        if !encoding.eq_ignore_ascii_case("utf-8") {
                            return Err(self.malformed(format!("encoding {encoding}, not UTF-8")));
                        }
                    }
                    self.declaration = true;
                }
                Event::DocType(_) => {
                    return Err(self.malformed("a document type declaration".to_owned()));
                }
                Event::Eof => break,
            }
        }
        if !self.open.is_empty() {
            return Err(self.malformed("the document ends inside an element".to_owned()));
        }
        let Some(root) = self.root else {
            return Err(self.malformed("no root element".to_owned()));
        };
        Ok(XmlDocument {
            declaration: self.declaration,
            prolog: self.prolog,
            root,
            epilog: self.epilog,
        })
    }

    fn start(&mut self, start: &BytesStart<'_>, empty: bool) -> Result<(), OdfError> {
        if self.root.is_some() && self.open.is_empty() {
            return Err(self.malformed("a second root element".to_owned()));
        }
        if self.open.len() >= self.limits.max_depth {
            return Err(OdfError::TooLarge("elements nested too deeply"));
        }
        self.count()?;
        let name = start.name().as_ref().to_owned();
        check_name(&name).map_err(|reason| self.malformed(reason))?;
        let mut raw = Vec::new();
        for attribute in start.attributes() {
            self.count()?;
            let attribute = attribute.map_err(|error| self.malformed(error.to_string()))?;
            let value = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|error| self.malformed(error.to_string()))?
                .into_owned();
            let key = attribute.key.as_ref().to_owned();
            check_name(&key).map_err(|reason| self.malformed(reason))?;
            raw.push((key, value));
        }
        // Declarations first: they apply to the element's own name and
        // attributes.
        let mut added = 0;
        for (key, value) in &raw {
            let prefix = match key.split_once(':') {
                None if key == "xmlns" => "",
                Some(("xmlns", prefix)) => prefix,
                _ => continue,
            };
            // Namespaces in XML 1.0: only the default may be unbound, and
            // `xml` and `xmlns` keep their meaning.
            let refused = (!prefix.is_empty() && value.is_empty())
                || prefix == "xmlns"
                || (prefix == "xml") != (value == namespace::XML)
                || value == namespace::XMLNS;
            if refused {
                return Err(self.malformed(format!("the declaration {key}=\"{value}\"")));
            }
            let uri = self.intern(value);
            self.bindings.push(Binding {
                prefix: prefix.to_owned(),
                uri,
            });
            added += 1;
        }
        self.added.push(added);
        let namespace = match name.split_once(':') {
            Some((prefix, _)) => Some(self.resolve(prefix)?),
            None => self.lookup(""),
        };
        let mut attributes = Vec::with_capacity(raw.len());
        for (key, value) in raw {
            let namespace = match key.split_once(':') {
                None if key == "xmlns" => Some(self.intern(namespace::XMLNS)),
                None => None,
                Some(("xmlns", _)) => Some(self.intern(namespace::XMLNS)),
                Some((prefix, _)) => Some(self.resolve(prefix)?),
            };
            let local = key.split_once(':').map_or(key.as_str(), |(_, local)| local);
            let duplicate = namespace.is_some()
                && attributes.iter().any(|other: &Attribute| {
                    other.namespace == namespace && other.local_name() == local
                });
            if duplicate {
                return Err(self.malformed(format!("the attribute {key} twice")));
            }
            attributes.push(Attribute {
                name: key,
                namespace,
                value,
            });
        }
        self.open.push(Element {
            name,
            namespace,
            attributes,
            children: Vec::new(),
        });
        if empty {
            self.end()?;
        }
        Ok(())
    }

    fn end(&mut self) -> Result<(), OdfError> {
        let Some(element) = self.open.pop() else {
            return Err(self.malformed("an end tag with no start tag".to_owned()));
        };
        let added = self.added.pop().unwrap_or_default();
        self.bindings
            .truncate(self.bindings.len().saturating_sub(added));
        match self.open.last_mut() {
            Some(parent) => parent.children.push(Node::Element(element)),
            None => self.root = Some(element),
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), OdfError> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(element) = self.open.last_mut() {
            // References split text into several events: they join here.
            if let Some(Node::Text(last)) = element.children.last_mut() {
                last.push_str(text);
                return Ok(());
            }
            self.count()?;
            if let Some(element) = self.open.last_mut() {
                element.children.push(Node::Text(text.to_owned()));
            }
            return Ok(());
        }
        if !text.chars().all(is_xml_space) {
            return Err(self.malformed("text outside the root element".to_owned()));
        }
        self.misc(Node::Text(text.to_owned()))
    }

    /// A comment, processing instruction or whitespace, wherever it stands.
    fn misc(&mut self, node: Node) -> Result<(), OdfError> {
        self.count()?;
        match self.open.last_mut() {
            Some(element) => element.children.push(node),
            None if self.root.is_none() => self.prolog.push(node),
            None => self.epilog.push(node),
        }
        Ok(())
    }

    fn count(&mut self) -> Result<(), OdfError> {
        self.nodes += 1;
        if self.nodes > self.limits.max_nodes {
            return Err(OdfError::TooLarge("too many XML nodes"));
        }
        Ok(())
    }

    fn intern(&mut self, uri: &str) -> Arc<str> {
        if let Some(shared) = self.interned.get(uri) {
            return Arc::clone(shared);
        }
        let shared: Arc<str> = Arc::from(uri);
        self.interned.insert(uri.to_owned(), Arc::clone(&shared));
        shared
    }

    fn lookup(&self, prefix: &str) -> Option<Arc<str>> {
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.prefix == prefix)
            .map(|binding| Arc::clone(&binding.uri))
            // An empty default declaration (`xmlns=""`) unbinds it.
            .filter(|uri| !(prefix.is_empty() && uri.is_empty()))
    }

    fn resolve(&mut self, prefix: &str) -> Result<Arc<str>, OdfError> {
        if prefix == "xml" {
            return Ok(self.intern(namespace::XML));
        }
        self.lookup(prefix)
            .ok_or_else(|| self.malformed(format!("the prefix {prefix}: is not declared")))
    }

    fn malformed(&self, reason: String) -> OdfError {
        OdfError::Xml {
            part: self.part.to_owned(),
            reason,
        }
    }
}

fn write_node(out: &mut String, node: &Node) -> Result<(), OdfError> {
    match node {
        Node::Element(element) => write_element(out, element)?,
        Node::Text(text) => escape_text(out, text)?,
        Node::Comment(comment) => {
            if comment.contains("--") || comment.ends_with('-') {
                return Err(unwritable("a comment containing --"));
            }
            check_chars(comment)?;
            out.push_str("<!--");
            out.push_str(comment);
            out.push_str("-->");
        }
        Node::ProcessingInstruction(instruction) => {
            if instruction.contains("?>") {
                return Err(unwritable("a processing instruction containing ?>"));
            }
            check_chars(instruction)?;
            out.push_str("<?");
            out.push_str(instruction);
            out.push_str("?>");
        }
    }
    Ok(())
}

fn write_element(out: &mut String, element: &Element) -> Result<(), OdfError> {
    check_name(&element.name).map_err(OdfError::Unwritable)?;
    out.push('<');
    out.push_str(&element.name);
    for attribute in &element.attributes {
        check_name(&attribute.name).map_err(OdfError::Unwritable)?;
        out.push(' ');
        out.push_str(&attribute.name);
        out.push_str("=\"");
        escape_attribute(out, &attribute.value)?;
        out.push('"');
    }
    if element.children.is_empty() {
        out.push_str("/>");
        return Ok(());
    }
    out.push('>');
    for child in &element.children {
        write_node(out, child)?;
    }
    out.push_str("</");
    out.push_str(&element.name);
    out.push('>');
    Ok(())
}

fn escape_text(out: &mut String, text: &str) -> Result<(), OdfError> {
    check_chars(text)?;
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // A literal carriage return would be read back as a newline.
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
    Ok(())
}

fn escape_attribute(out: &mut String, value: &str) -> Result<(), OdfError> {
    check_chars(value)?;
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Literal whitespace in a value is read back as a space.
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
    Ok(())
}

/// Whether XML 1.0 allows `c` in a document (its `Char` production).
pub fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

/// Whether `c` is XML whitespace.
fn is_xml_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn check_chars(text: &str) -> Result<(), OdfError> {
    match text.chars().find(|&c| !is_xml_char(c)) {
        Some(c) => Err(OdfError::Unwritable(format!(
            "the character U+{:04X}, which XML forbids",
            u32::from(c)
        ))),
        None => Ok(()),
    }
}

/// Checks a qualified name: at most one colon, with something on each side,
/// and none of the characters that end a name. Looser than XML's `Name`
/// production, but enough that what is written reads back the same.
fn check_name(name: &str) -> Result<(), String> {
    let mut parts = name.split(':');
    let well_formed = match (parts.next(), parts.next(), parts.next()) {
        (Some(local), None, _) => !local.is_empty(),
        (Some(prefix), Some(local), None) => !prefix.is_empty() && !local.is_empty(),
        _ => false,
    };
    let bad_char = name.chars().any(|c| {
        is_xml_space(c)
            || !is_xml_char(c)
            || matches!(c, '<' | '>' | '&' | '"' | '\'' | '=' | '/' | '?' | '!')
    });
    let bad_start = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '-' | '.'));
    if well_formed && !bad_char && !bad_start {
        Ok(())
    } else {
        Err(format!("{name:?} is not an XML name"))
    }
}

fn unwritable(reason: &str) -> OdfError {
    OdfError::Unwritable(reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<XmlDocument, OdfError> {
        XmlDocument::parse(text, "test.xml", &Limits::default())
    }

    #[test]
    fn writes_back_what_it_read() {
        let text = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            "\n<!-- before -->\n",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">"#,
            r#"<office:body><office:text><text:p text:style-name="P1">Fish &amp; chips &lt;3 "#,
            r#"<text:span>caf&#233;</text:span><text:s text:c="2"/><?app data?></text:p>"#,
            r#"<x:unknown xmlns:x="urn:example" x:attr="tab&#9;here"><!-- kept --></x:unknown>"#,
            "</office:text></office:body></office:document-content>\n",
        );
        let document = parse(text).expect("the part reads");
        let written = document.to_xml().expect("the tree writes");
        let again = parse(&written).expect("what was written reads");
        assert_eq!(again, document, "the tree survives a round trip");
        assert_eq!(
            again.to_xml().expect("it writes again"),
            written,
            "writing is stable"
        );
        assert!(
            written.contains("Fish &amp; chips &lt;3 "),
            "text is escaped: {written}"
        );
        assert!(
            written.contains("café"),
            "character references are read: {written}"
        );
        assert!(
            written.contains(r#"x:attr="tab&#9;here""#),
            "attribute tabs survive: {written}"
        );
        assert!(
            written.contains("<?app data?>"),
            "instructions are kept: {written}"
        );
        assert!(
            written.contains("<!-- kept -->"),
            "comments are kept: {written}"
        );
    }

    #[test]
    fn names_resolve_to_namespaces() {
        let document = parse(concat!(
            r#"<a:root xmlns:a="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns="urn:default">"#,
            r#"<a:body a:version="1" plain="x"><child/><inner xmlns=""/></a:body></a:root>"#,
        ))
        .expect("the part reads");
        let root = &document.root;
        assert!(
            root.is(namespace::OFFICE, "root"),
            "any prefix may name a namespace"
        );
        let body = root
            .child(namespace::OFFICE, "body")
            .expect("the body is found");
        assert_eq!(
            body.attribute(namespace::OFFICE, "version"),
            Some("1"),
            "prefixed attribute"
        );
        assert_eq!(
            body.attributes
                .get(1)
                .map(|attribute| attribute.namespace.is_none()),
            Some(true),
            "unprefixed attributes have no namespace"
        );
        let children: Vec<_> = body.elements().collect();
        assert_eq!(
            children
                .first()
                .and_then(|child| child.namespace.as_deref()),
            Some("urn:default"),
            "the default namespace applies to unprefixed elements"
        );
        assert_eq!(
            children.get(1).map(|child| child.namespace.is_none()),
            Some(true),
            "xmlns=\"\" unbinds the default"
        );
        assert_eq!(
            root.declared_namespace("a"),
            Some(namespace::OFFICE),
            "declarations are found"
        );
    }

    #[test]
    fn refuses_what_opendocument_does_not_allow() {
        let refused = [
            (
                "<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>",
                "document type",
            ),
            ("<a>&nbsp;</a>", "unknown entity"),
            ("<p:a/>", "undeclared prefix"),
            ("<a><b></a>", "mismatched end"),
            ("<a/><b/>", "two roots"),
            ("text<a/>", "text outside the root"),
            ("<a>", "unclosed"),
            (
                "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a/>",
                "not UTF-8",
            ),
            ("<?xml version=\"1.1\"?><a/>", "XML 1.1"),
            ("<a><?xml version=\"1.0\"?></a>", "a declaration inside"),
            (
                " <?xml version=\"1.0\"?><a/>",
                "a declaration after whitespace",
            ),
            ("<a xmlns:p=\"\"/>", "an unbound prefix"),
            ("<a xmlns:xml=\"urn:other\"/>", "xml rebound"),
            (
                "<a xmlns:x=\"http://www.w3.org/XML/1998/namespace\"/>",
                "the xml namespace bound",
            ),
            ("<a xmlns:xmlns=\"urn:x\"/>", "xmlns bound"),
            (
                "<a xmlns:p=\"urn:x\" xmlns:q=\"urn:x\" p:b=\"1\" q:b=\"2\"/>",
                "one attribute twice",
            ),
            ("<:a/>", "an empty prefix"),
            ("<p:/>", "an empty local name"),
            ("&#32;<a/>", "a reference outside the root"),
        ];
        for (text, why) in refused {
            assert!(
                matches!(parse(text), Err(OdfError::Xml { .. })),
                "{why} is refused: {text}"
            );
        }
        assert!(
            matches!(
                XmlDocument::from_bytes(b"<a>\xff</a>", "test.xml", &Limits::default()),
                Err(OdfError::Xml { .. })
            ),
            "bytes that aren't UTF-8 are refused"
        );
    }

    #[test]
    fn refuses_to_write_what_no_reader_accepts() {
        let base = parse("<a/>").expect("the part reads");
        let with_child = |node: Node| {
            let mut document = base.clone();
            document.root.children.push(node);
            document
        };
        let element = |name: &str| {
            Node::Element(Element {
                name: name.to_owned(),
                namespace: None,
                attributes: Vec::new(),
                children: Vec::new(),
            })
        };
        let refused = [
            (
                with_child(Node::Comment("a -- b".to_owned())),
                "-- in a comment",
            ),
            (
                with_child(Node::Comment("ends-".to_owned())),
                "a comment ending in -",
            ),
            (
                with_child(Node::ProcessingInstruction("x ?> y".to_owned())),
                "?> in an instruction",
            ),
            (
                with_child(Node::Text("bell \u{7}".to_owned())),
                "a forbidden character",
            ),
            (with_child(element("two words")), "a name with a space"),
            (with_child(element("a:b:c")), "a name with two colons"),
            (with_child(element("1st")), "a name starting with a digit"),
        ];
        for (document, why) in refused {
            assert!(
                matches!(document.to_xml(), Err(OdfError::Unwritable(_))),
                "{why} is refused"
            );
        }
        let mut stray = base.clone();
        stray.epilog.push(Node::Text("words".to_owned()));
        assert!(
            matches!(stray.to_xml(), Err(OdfError::Unwritable(_))),
            "text after the root is refused"
        );
        assert!(
            !is_xml_char('\u{FFFE}') && is_xml_char('é'),
            "XML's Char production"
        );
    }

    #[test]
    fn limits_hold() {
        let limits = Limits {
            max_depth: 3,
            max_nodes: 5,
            ..Limits::default()
        };
        let deep = "<a><a><a><a/></a></a></a>";
        assert_eq!(
            XmlDocument::parse(deep, "test.xml", &limits),
            Err(OdfError::TooLarge("elements nested too deeply")),
            "nesting is capped"
        );
        assert_eq!(
            XmlDocument::parse(r#"<a b="" c="" d="" e="" f=""/>"#, "test.xml", &limits),
            Err(OdfError::TooLarge("too many XML nodes")),
            "attributes count as nodes"
        );
        let wide = "<a><b/><b/><b/><b/><b/></a>";
        assert_eq!(
            XmlDocument::parse(wide, "test.xml", &limits),
            Err(OdfError::TooLarge("too many XML nodes")),
            "nodes are capped"
        );
        assert!(
            XmlDocument::parse("<a><a><a/></a></a>", "test.xml", &limits).is_ok(),
            "up to the limits is fine"
        );
    }
}
