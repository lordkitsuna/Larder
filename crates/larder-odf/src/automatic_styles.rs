//! The automatic styles of `content.xml`: finding one that says what is
//! wanted, or adding it under a name no style has. Shared by text
//! documents and spreadsheets.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use crate::Element;
use crate::Node;
use crate::XmlDocument;
use crate::namespace;
use crate::style_writer;

/// The name of the automatic style `build` makes: an equal one `root`
/// (`content.xml`'s root) has, else a new one named `letter` and the
/// first number no style has, in `content.xml` or `styles`. A new
/// style is returned too, to be read into the style sheet. `office` is
/// the prefix of the office namespace, for the container if missing.
pub(crate) fn find_or_add(
    root: &mut Element,
    styles: Option<&XmlDocument>,
    office: &str,
    letter: &str,
    build: impl Fn(&str) -> Element,
) -> (String, Option<Element>) {
    Adder::new(root, styles).add(root, office, letter, build)
}

/// Adds many automatic styles: the names taken and what each existing
/// style says are read once, so each one added costs only its own size.
pub(crate) struct Adder {
    taken: HashSet<String>,
    /// [`style_writer::style_key`] of each automatic style, to its name.
    keys: HashMap<String, String>,
    /// The next number to try, by letter.
    next: HashMap<String, u64>,
}

impl Adder {
    /// An adder to `root`, `content.xml`'s root, whose common styles are
    /// in `styles`.
    pub(crate) fn new(root: &Element, styles: Option<&XmlDocument>) -> Self {
        let mut keys = HashMap::new();
        if let Some(container) = root.child(namespace::OFFICE, "automatic-styles") {
            for style in container.elements() {
                if let (Some(key), Some(name)) = (
                    style_writer::style_key(style),
                    style.attribute(namespace::STYLE, "name"),
                ) {
                    // The first of equal styles, as a search would find.
                    keys.entry(key).or_insert_with(|| name.to_owned());
                }
            }
        }
        Self {
            taken: style_names(root, styles),
            keys,
            next: HashMap::new(),
        }
    }

    /// As [`find_or_add`], into `root`, the root this adder was made for.
    pub(crate) fn add(
        &mut self,
        root: &mut Element,
        office: &str,
        letter: &str,
        build: impl Fn(&str) -> Element,
    ) -> (String, Option<Element>) {
        let key = style_writer::style_key(&build(""));
        if let Some(name) = key.as_ref().and_then(|key| self.keys.get(key)) {
            return (name.clone(), None);
        }
        let next = self.next.entry(letter.to_owned()).or_insert(1);
        while self.taken.contains(&format!("{letter}{next}")) {
            *next += 1;
        }
        let name = format!("{letter}{next}");
        let style = build(&name);
        self.taken.insert(name.clone());
        if let Some(key) = key {
            self.keys.insert(key, name.clone());
        }
        automatic_styles_mut(root, office)
            .children
            .push(Node::Element(style.clone()));
        (name, Some(style))
    }
}

/// The common style `name` of `family` in `styles`.
pub(crate) fn common_style<'s>(
    styles: &'s XmlDocument,
    family: &str,
    name: &str,
) -> Option<&'s Element> {
    styles
        .root
        .child(namespace::OFFICE, "styles")?
        .elements()
        .find(|style| {
            style.is(namespace::STYLE, "style")
                && style.attribute(namespace::STYLE, "family") == Some(family)
                && style.attribute(namespace::STYLE, "name") == Some(name)
        })
}

/// The automatic style `name` of `family` in `content.xml`'s `root`.
pub(crate) fn automatic_style<'r>(
    root: &'r Element,
    family: &str,
    name: &str,
) -> Option<&'r Element> {
    root.child(namespace::OFFICE, "automatic-styles")?
        .elements()
        .find(|style| {
            style.is(namespace::STYLE, "style")
                && style.attribute(namespace::STYLE, "family") == Some(family)
                && style.attribute(namespace::STYLE, "name") == Some(name)
        })
}

/// Every style name in `content.xml`'s automatic styles and `styles`'
/// common and automatic ones, whatever the family.
fn style_names(root: &Element, styles: Option<&XmlDocument>) -> HashSet<String> {
    let mut containers = vec![root.child(namespace::OFFICE, "automatic-styles")];
    if let Some(styles) = styles {
        containers.push(styles.root.child(namespace::OFFICE, "styles"));
        containers.push(styles.root.child(namespace::OFFICE, "automatic-styles"));
    }
    let mut names = HashSet::new();
    for container in containers.into_iter().flatten() {
        for style in container.elements() {
            if let Some(name) = style.attribute(namespace::STYLE, "name") {
                names.insert(name.to_owned());
            }
        }
    }
    names
}

/// `office:automatic-styles` of `root`, added before the body if missing.
pub(crate) fn automatic_styles_mut<'r>(root: &'r mut Element, office: &str) -> &'r mut Element {
    let position = root.children.iter().position(|child| {
        matches!(child, Node::Element(element) if element.is(namespace::OFFICE, "automatic-styles"))
    });
    let index = match position {
        Some(index) => index,
        None => {
            let body = root
                .children
                .iter()
                .position(|child| matches!(child, Node::Element(element) if element.is(namespace::OFFICE, "body")))
                .unwrap_or(root.children.len());
            root.children.insert(
                body,
                Node::Element(Element {
                    name: format!("{office}:automatic-styles"),
                    namespace: Some(Arc::from(namespace::OFFICE)),
                    attributes: Vec::new(),
                    children: Vec::new(),
                }),
            );
            body
        }
    };
    match root.children.get_mut(index) {
        Some(Node::Element(element)) => element,
        // The index was just found or made for an element.
        _ => unreachable!("automatic styles at {index}"),
    }
}
