//! The nodes of a part's XML tree.

use std::collections::HashSet;
use std::sync::Arc;

use crate::namespace;

/// An element, with its name as written and the namespace its prefix was
/// bound to there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// The qualified name as written, `text:p` or `p`.
    pub name: String,
    /// The namespace the name's prefix (or the default namespace) is bound
    /// to where the element stands; `None` for an unbound default.
    pub namespace: Option<Arc<str>>,
    /// Attributes in the order written, namespace declarations included.
    pub attributes: Vec<Attribute>,
    /// What the element holds, in order.
    pub children: Vec<Node>,
}

/// An attribute, its value unescaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    /// The qualified name as written, `text:style-name` or `xmlns:text`.
    pub name: String,
    /// The namespace of a prefixed name, [`namespace::XMLNS`] for
    /// declarations; `None` for unprefixed attributes, which belong to no
    /// namespace.
    pub namespace: Option<Arc<str>>,
    /// The value, references resolved.
    pub value: String,
}

/// What an element can hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A child element.
    Element(Element),
    /// Character data, unescaped; CDATA sections are read as text too.
    Text(String),
    /// A comment's text, without `<!--` and `-->`.
    Comment(String),
    /// A processing instruction's text, without `<?` and `?>`.
    ProcessingInstruction(String),
}

impl Element {
    /// The name without its prefix.
    pub fn local_name(&self) -> &str {
        local_part(&self.name)
    }

    /// Whether this is `local` in `namespace`.
    pub fn is(&self, namespace: &str, local: &str) -> bool {
        self.namespace.as_deref() == Some(namespace) && self.local_name() == local
    }

    /// The value of the attribute `local` in `namespace`.
    pub fn attribute(&self, namespace: &str, local: &str) -> Option<&str> {
        find_attribute(&self.attributes, namespace, local)
    }

    /// The child elements, in order.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    /// The child elements, in order, to change.
    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|child| match child {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    /// The first child element that is `local` in `namespace`.
    pub fn child(&self, namespace: &str, local: &str) -> Option<&Element> {
        self.elements().find(|element| element.is(namespace, local))
    }

    /// The namespace bound to `prefix` by this element's own declarations
    /// (`""` for the default namespace).
    pub fn declared_namespace(&self, prefix: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|attribute| attribute.declared_prefix() == Some(prefix))
            .map(|attribute| attribute.value.as_str())
    }
}

impl Attribute {
    /// The name without its prefix.
    pub fn local_name(&self) -> &str {
        local_part(&self.name)
    }

    /// Whether this is `local` in `namespace`.
    pub fn is(&self, namespace: &str, local: &str) -> bool {
        self.namespace.as_deref() == Some(namespace) && self.local_name() == local
    }

    /// For a namespace declaration, the prefix it binds (`""` for
    /// `xmlns`, the default namespace).
    pub fn declared_prefix(&self) -> Option<&str> {
        if self.namespace.as_deref() != Some(namespace::XMLNS) {
            return None;
        }
        match self.name.split_once(':') {
            Some((_, prefix)) => Some(prefix),
            None => Some(""),
        }
    }
}

/// The value of the attribute `local` in `namespace` among `attributes`.
pub(crate) fn find_attribute<'a>(
    attributes: &'a [Attribute],
    namespace: &str,
    local: &str,
) -> Option<&'a str> {
    attributes
        .iter()
        .find(|attribute| attribute.is(namespace, local))
        .map(|attribute| attribute.value.as_str())
}

/// The prefix of a qualified name, `""` for none.
pub(crate) fn prefix_part(name: &str) -> &str {
    name.split_once(':').map_or("", |(prefix, _)| prefix)
}

/// `prefix:local`, or `local` for no prefix (the default namespace).
pub(crate) fn qualified(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_owned()
    } else {
        format!("{prefix}:{local}")
    }
}

/// The part of a qualified name after its prefix.
pub(crate) fn local_part(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, local)| local)
}

/// The prefix `root` binds to `uri` that none of `rebound` (prefixes
/// declared again inside the parts being edited) shadows; else
/// `preferred`, numbered if taken, declared on `root`.
pub(crate) fn bind_prefix(
    root: &mut Element,
    rebound: &HashSet<String>,
    uri: &str,
    preferred: &str,
) -> String {
    let bound = root.attributes.iter().find_map(|attribute| {
        let prefix = attribute.declared_prefix()?;
        let usable = !prefix.is_empty() && attribute.value == uri && !rebound.contains(prefix);
        usable.then(|| prefix.to_owned())
    });
    if let Some(prefix) = bound {
        return prefix;
    }
    let mut prefix = preferred.to_owned();
    let mut number = 1;
    while root.declared_namespace(&prefix).is_some() || rebound.contains(&prefix) {
        number += 1;
        prefix = format!("{preferred}{number}");
    }
    root.attributes.push(Attribute {
        name: format!("xmlns:{prefix}"),
        namespace: Some(Arc::from(namespace::XMLNS)),
        value: uri.to_owned(),
    });
    prefix
}
