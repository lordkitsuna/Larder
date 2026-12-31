//! A spreadsheet's view settings in `settings.xml` (D-096): which rows
//! and columns of each sheet are frozen, as LibreOffice keeps them.
//!
//! LibreOffice keeps a sheet's view under its name, in the first view of
//! `ooo:view-settings`: `Views`, then `Tables`, then an entry for the
//! sheet. A frozen split has the mode 2, its position counting rows or
//! columns; a split of another mode (dragged to a width) isn't frozen.

use std::collections::HashSet;
use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::XmlDocument;
use crate::element;
use crate::namespace;
use serde::Deserialize;
use serde::Serialize;

/// `settings.xml` for a file that has none.
pub(crate) const BLANK_SETTINGS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<office:document-settings xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
xmlns:config=\"urn:oasis:names:tc:opendocument:xmlns:config:1.0\" office:version=\"1.3\">\
<office:settings/></office:document-settings>";

/// The split mode of a frozen split.
const FROZEN: &str = "2";

/// How many rows, from the top, and columns, from the left, stay in view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frozen {
    /// Rows from the top.
    pub rows: u32,
    /// Columns from the left.
    pub columns: u32,
}

/// The frozen panes of the sheet `sheet` in `settings`.
pub(crate) fn frozen(settings: &XmlDocument, sheet: &str) -> Frozen {
    let Some(entry) = sheet_entry(&settings.root, sheet) else {
        return Frozen::default();
    };
    let item = |name: &str| {
        entry
            .elements()
            .find(|item| {
                item.is(namespace::CONFIG, "config-item") && config_name(item) == Some(name)
            })
            .map(text_of)
    };
    let position = |mode: &str, position: &str| match item(mode) {
        Some(mode) if mode.trim() == FROZEN => item(position)
            .and_then(|position| position.trim().parse::<u32>().ok())
            .unwrap_or(0),
        _ => 0,
    };
    Frozen {
        rows: position("VerticalSplitMode", "VerticalSplitPosition"),
        columns: position("HorizontalSplitMode", "HorizontalSplitPosition"),
    }
}

/// Freezes `frozen` of the sheet `sheet` in `settings`, adding what is
/// missing on the way; nothing frozen for 0.
pub(crate) fn set_frozen(settings: &mut XmlDocument, sheet: &str, frozen: Frozen) {
    let rebound = declared_inside(&settings.root);
    let config = element::bind_prefix(&mut settings.root, &rebound, namespace::CONFIG, "config");
    let office = element::bind_prefix(&mut settings.root, &rebound, namespace::OFFICE, "office");
    let make = Maker { config: &config };
    let root = &mut settings.root;
    let container = child_mut(
        root,
        |element| element.is(namespace::OFFICE, "settings"),
        || Element {
            name: element::qualified(&office, "settings"),
            namespace: Some(Arc::from(namespace::OFFICE)),
            attributes: Vec::new(),
            children: Vec::new(),
        },
    );
    let view = make.named_child(container, "config-item-set", "ooo:view-settings");
    let views = make.named_child(view, "config-item-map-indexed", "Views");
    let first = child_mut(
        views,
        |element| element.is(namespace::CONFIG, "config-item-map-entry"),
        || make.element("config-item-map-entry", None),
    );
    let tables = make.named_child(first, "config-item-map-named", "Tables");
    let entry = make.named_child(tables, "config-item-map-entry", sheet);
    let mode = |n: u32| if n > 0 { FROZEN } else { "0" };
    let items = [
        (
            "HorizontalSplitMode",
            "short",
            mode(frozen.columns).to_owned(),
        ),
        ("VerticalSplitMode", "short", mode(frozen.rows).to_owned()),
        ("HorizontalSplitPosition", "int", frozen.columns.to_string()),
        ("VerticalSplitPosition", "int", frozen.rows.to_string()),
        // The first row and column shown past the split.
        ("PositionRight", "int", frozen.columns.to_string()),
        ("PositionBottom", "int", frozen.rows.to_string()),
    ];
    for (name, kind, value) in items {
        let item = make.named_child(entry, "config-item", name);
        item.attributes
            .retain(|attribute| !attribute.is(namespace::CONFIG, "type"));
        item.attributes.push(make.attribute("type", kind));
        item.children = vec![Node::Text(value)];
    }
}

/// The entry of the sheet `sheet` in the first view, if any.
fn sheet_entry<'r>(root: &'r Element, sheet: &str) -> Option<&'r Element> {
    let named = |element: &'r Element, local: &str, name: &str| {
        element
            .elements()
            .find(|child| child.is(namespace::CONFIG, local) && config_name(child) == Some(name))
    };
    let settings = root.child(namespace::OFFICE, "settings")?;
    let view = named(settings, "config-item-set", "ooo:view-settings")?;
    let views = named(view, "config-item-map-indexed", "Views")?;
    let first = views.child(namespace::CONFIG, "config-item-map-entry")?;
    let tables = named(first, "config-item-map-named", "Tables")?;
    named(tables, "config-item-map-entry", sheet)
}

/// Renames the views' entries of the sheet `from` to `to`, an old entry
/// of that name dropped, and the active sheet if it was `from`.
pub(crate) fn rename_sheet(settings: &mut XmlDocument, from: &str, to: &str) {
    let mut stack: Vec<&mut Element> = vec![&mut settings.root];
    while let Some(element) = stack.pop() {
        if element.is(namespace::CONFIG, "config-item-map-named")
            && config_name(element) == Some("Tables")
        {
            let entry = |node: &Node, name: &str| {
                matches!(node, Node::Element(child)
                    if child.is(namespace::CONFIG, "config-item-map-entry")
                        && config_name(child) == Some(name))
            };
            if from != to && element.children.iter().any(|node| entry(node, from)) {
                element.children.retain(|node| !entry(node, to));
            }
            for child in element.elements_mut() {
                if child.is(namespace::CONFIG, "config-item-map-entry")
                    && config_name(child) == Some(from)
                {
                    for attribute in &mut child.attributes {
                        if attribute.is(namespace::CONFIG, "name") {
                            to.clone_into(&mut attribute.value);
                        }
                    }
                }
            }
            continue;
        }
        if element.is(namespace::CONFIG, "config-item")
            && config_name(element) == Some("ActiveTable")
            && text_of(element) == from
        {
            element.children = vec![Node::Text(to.to_owned())];
            continue;
        }
        stack.extend(element.elements_mut());
    }
}

/// `config:name` of `element`.
fn config_name(element: &Element) -> Option<&str> {
    element.attribute(namespace::CONFIG, "name")
}

/// The text inside `element`.
fn text_of(element: &Element) -> String {
    element
        .children
        .iter()
        .filter_map(|node| match node {
            Node::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The first child of `parent` that `matches`, added at its end by `new`
/// if none does.
fn child_mut(
    parent: &mut Element,
    matches: impl Fn(&Element) -> bool,
    new: impl FnOnce() -> Element,
) -> &mut Element {
    let index = match parent
        .children
        .iter()
        .position(|node| matches!(node, Node::Element(element) if matches(element)))
    {
        Some(index) => index,
        None => {
            parent.children.push(Node::Element(new()));
            parent.children.len() - 1
        }
    };
    match parent.children.get_mut(index) {
        Some(Node::Element(element)) => element,
        // Just found or added.
        _ => unreachable!("a settings element at {index}"),
    }
}

/// Every prefix declared below `root`: those can't be used for what is
/// added, as they may mean something else where it goes.
fn declared_inside(root: &Element) -> HashSet<String> {
    let mut prefixes = HashSet::new();
    let mut stack: Vec<&Element> = root.elements().collect();
    while let Some(element) = stack.pop() {
        for attribute in &element.attributes {
            if let Some(prefix) = attribute.declared_prefix() {
                prefixes.insert(prefix.to_owned());
            }
        }
        stack.extend(element.elements());
    }
    prefixes
}

/// Makes settings elements under the config prefix.
struct Maker<'p> {
    config: &'p str,
}

impl Maker<'_> {
    fn attribute(&self, local: &str, value: &str) -> Attribute {
        Attribute {
            name: element::qualified(self.config, local),
            namespace: Some(Arc::from(namespace::CONFIG)),
            value: value.to_owned(),
        }
    }

    fn element(&self, local: &str, name: Option<&str>) -> Element {
        Element {
            name: element::qualified(self.config, local),
            namespace: Some(Arc::from(namespace::CONFIG)),
            attributes: name
                .map(|name| vec![self.attribute("name", name)])
                .unwrap_or_default(),
            children: Vec::new(),
        }
    }

    /// The child `config:local` of `parent` named `name`, added if none.
    fn named_child<'e>(&self, parent: &'e mut Element, local: &str, name: &str) -> &'e mut Element {
        child_mut(
            parent,
            |element| element.is(namespace::CONFIG, local) && config_name(element) == Some(name),
            || self.element(local, Some(name)),
        )
    }
}
