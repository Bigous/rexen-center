//! Writing and reading the little XML that vim25 needs.
//!
//! Parsing is bounded: documents have a limited number of nodes, document
//! type declarations (and with them custom entities) are refused, and
//! elements are matched by local name, as servers choose their own prefixes.

use roxmltree::{Document, Node, ParsingOptions};

use crate::error::{Error, Result};

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
/// Most nodes in one document. A page of the inventory has some ten thousand.
const MAX_NODES: u32 = 1_000_000;

/// A managed object reference: `<obj type="VirtualMachine">vm-42</obj>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MoRef {
    pub kind: String,
    pub id: String,
}

impl MoRef {
    pub(crate) fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            id: id.to_owned(),
        }
    }

    /// The reference as an element called `name`.
    pub(crate) fn element(&self, name: &str) -> String {
        format!(
            "<{name} type=\"{}\">{}</{name}>",
            escape(&self.kind),
            escape(&self.id)
        )
    }

    /// Reads a reference element.
    pub(crate) fn from_node(node: Node<'_, '_>) -> Self {
        Self {
            kind: node.attribute("type").unwrap_or_default().to_owned(),
            id: node.text().unwrap_or_default().trim().to_owned(),
        }
    }
}

/// Escapes text for an element or an attribute. Characters XML 1.0 cannot
/// hold at all are replaced by U+FFFD.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push_str(&format!("&#{};", c as u32)),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            _ => out.push(c),
        }
    }
    out
}

/// Parses an answer. The error does not quote the document.
pub(crate) fn parse(text: &str) -> Result<Document<'_>> {
    let options = ParsingOptions {
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options)
        .map_err(|_| Error::Protocol("the answer is not valid XML".to_owned()))
}

/// The first child element called `name`.
pub(crate) fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    children(node, name).next()
}

/// Every child element called `name`.
pub(crate) fn children<'a, 'i>(
    node: Node<'a, 'i>,
    name: &str,
) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

/// The text of a node (nothing if empty).
pub(crate) fn text<'a>(node: Node<'a, '_>) -> &'a str {
    node.text().unwrap_or_default()
}

/// The text of the child `name`, if there is such a child.
pub(crate) fn child_text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(node, name).map(text)
}

/// The child `name` as a number.
pub(crate) fn child_number<T: std::str::FromStr>(node: Node<'_, '_>, name: &str) -> Option<T> {
    child_text(node, name)?.trim().parse().ok()
}

/// Whether the text is an XML Schema `true`.
pub(crate) fn is_true(text: &str) -> bool {
    matches!(text.trim(), "true" | "1")
}

/// The child `name` as a boolean.
pub(crate) fn child_flag(node: Node<'_, '_>, name: &str) -> Option<bool> {
    child_text(node, name).map(is_true)
}

/// The type an element declares (`xsi:type`), without its prefix.
pub(crate) fn xsi_type<'a>(node: Node<'a, '_>) -> &'a str {
    let name = node.attribute((XSI, "type")).unwrap_or_default();
    name.rsplit(':').next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_text_reads_back() {
        let odd = "a<b>&\"'\r\n\tç 漢 ]]>";
        let doc = format!("<x a=\"{0}\">{0}</x>", escape(odd));
        let doc = parse(&doc).unwrap();
        assert_eq!(text(doc.root_element()), odd);
        assert_eq!(doc.root_element().attribute("a"), Some(odd));
        assert_eq!(escape("a\u{1}b"), "a\u{fffd}b");
    }

    #[test]
    fn hostile_documents_are_errors() {
        let bomb = "<!DOCTYPE x [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;\">]><x>&b;</x>";
        assert!(parse(bomb).is_err());
        assert!(parse("").is_err());
        assert!(parse("<a><b></a>").is_err());
        let many = format!("<a>{}</a>", "<b/>".repeat(MAX_NODES as usize + 1));
        assert!(parse(&many).is_err());
        // Deep nesting neither overflows the stack nor fails.
        let n = 200_000;
        let deep = format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
        assert!(parse(&deep).is_ok());
    }
}
