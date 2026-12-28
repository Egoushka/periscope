use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// One element (or text run) from the JS walker. `reference` is `None` only for text runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub role: String,
    pub name: String,
    /// Current value of inputs, textareas and selects. `None` for password, card and one-time-code fields: the walker never reads them.
    pub value: Option<String>,
    pub tag: String,
    /// The `type` attribute of an input or button (lower case), `text` when absent on an input.
    pub input_type: Option<String>,
    pub autocomplete: Option<String>,
    /// The `name` attribute of a form control.
    pub field_name: Option<String>,
    pub id: Option<String>,
    pub placeholder: Option<String>,
    /// True for contenteditable elements, which accept typing without being form controls.
    pub editable: bool,
    /// The `inputmode` and `pattern` attributes, kept as hints for the credential check.
    pub input_mode: Option<String>,
    pub pattern: Option<String>,
    pub title: Option<String>,
    pub href: Option<String>,
    pub depth: u32,
    pub disabled: bool,
    pub readonly: bool,
    pub required: bool,
    pub focused: bool,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub level: Option<u32>,
    /// True when the element lives inside a same-origin iframe.
    pub in_frame: bool,
    /// True when the walker withheld `value` because the field is sensitive.
    pub redacted: bool,
    /// True when a redacted field holds a value; never the value or its length.
    pub filled: bool,
    /// The buttons and links around the element, or behind its label, that a press on it uses too. Not shown.
    #[serde(skip_serializing)]
    pub within: Vec<Control>,
    /// For a button or a link, the words in it that its name may leave out: its text, and the alt, aria-label and
    /// title of everything inside. Not shown.
    #[serde(skip_serializing)]
    pub says: Vec<String>,
    /// For an element of a form, the button that Enter presses from it, wherever that button stands.
    #[serde(skip_serializing)]
    pub enter: Option<Control>,
    /// What this element was when the snapshot was taken, for [`crate::Page::click_sealed`] and its like. Not shown.
    #[serde(skip_serializing)]
    pub seal: Seal,
}

/// A button or a link, as far as a press is judged by it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Control {
    pub role: String,
    pub name: String,
    pub tag: String,
    /// Where a link leads, resolved against its document.
    pub href: Option<String>,
    /// As [`Node::says`].
    pub says: Vec<String>,
}

/// Where an element lies in the picture of the page: CSS pixels of the visible area, which `view_width` by
/// `view_height` of them fill. For a person's screen only: the page can make it say anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementBox {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub view_width: i32,
    pub view_height: i32,
}

/// The document, identity and target of one element as the walker read them. Opaque: an act gives it back and is
/// refused if any of them differs. It holds addresses of the page, so `Debug` does not print it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seal(pub String);

impl std::fmt::Debug for Seal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Seal(..)")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub nodes: Vec<Node>,
}

impl Snapshot {
    pub(crate) fn from_walker(v: Value) -> Result<Snapshot> {
        serde_json::from_value(v).map_err(|e| Error::protocol(format!("bad walker output: {e}")))
    }

    pub fn find(&self, reference: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.reference.as_deref() == Some(reference))
    }

    /// Index range of the node with this ref and all its descendants. Nodes are a pre-order list,
    /// so descendants are the following nodes that sit deeper.
    pub fn subtree_range(&self, reference: &str) -> Option<std::ops::Range<usize>> {
        let start = self.nodes.iter().position(|n| n.reference.as_deref() == Some(reference))?;
        let d = self.nodes[start].depth;
        let len = self.nodes[start + 1..].iter().take_while(|n| n.depth > d).count();
        Some(start..start + 1 + len)
    }

    /// Only the subtree under `reference`, at most `depth` levels below it (`None` = all), with
    /// the root at depth 0. Refs are unchanged. `None` when the ref is not in the snapshot.
    pub fn subtree(&self, reference: &str, depth: Option<u32>) -> Option<Snapshot> {
        let r = self.subtree_range(reference)?;
        let base = self.nodes[r.start].depth;
        let nodes = self.nodes[r]
            .iter()
            .filter(|n| depth.is_none_or(|d| n.depth - base <= d))
            .map(|n| Node { depth: n.depth - base, ..n.clone() })
            .collect();
        Some(Snapshot { url: self.url.clone(), title: self.title.clone(), nodes })
    }

    /// Compact tree: `- role "name" [ref=e1] [type=email] ...`, two spaces per depth level.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for n in &self.nodes {
            for _ in 0..n.depth {
                out.push_str("  ");
            }
            out.push_str("- ");
            out.push_str(&n.role);
            if !n.name.is_empty() {
                out.push_str(&format!(" {}", json_str(&n.name)));
            }
            if let Some(r) = &n.reference {
                out.push_str(&format!(" [ref={r}]"));
            }
            if let Some(l) = n.level {
                out.push_str(&format!(" [level={l}]"));
            }
            if let Some(t) = &n.input_type {
                out.push_str(&format!(" [type={t}]"));
            }
            if let Some(a) = &n.autocomplete {
                out.push_str(&format!(" [autocomplete={a}]"));
            }
            if let Some(f) = &n.field_name {
                out.push_str(&format!(" [field={f}]"));
            }
            if let Some(c) = n.checked {
                out.push_str(if c { " [checked]" } else { " [unchecked]" });
            }
            if n.selected == Some(true) {
                out.push_str(" [selected]");
            }
            if let Some(e) = n.expanded {
                out.push_str(if e { " [expanded]" } else { " [collapsed]" });
            }
            if n.disabled {
                out.push_str(" [disabled]");
            }
            if n.readonly {
                out.push_str(" [readonly]");
            }
            if n.required {
                out.push_str(" [required]");
            }
            if n.focused {
                out.push_str(" [focused]");
            }
            if n.redacted {
                out.push_str(" [value-hidden]");
            }
            if n.filled {
                out.push_str(" [filled]");
            }
            if let Some(v) = &n.value {
                if !v.is_empty() {
                    out.push_str(&format!(" value={}", json_str(v)));
                }
            }
            if let Some(h) = &n.href {
                out.push_str(&format!(" href={}", json_str(h)));
            }
            out.push('\n');
        }
        out
    }
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

impl Snapshot {
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Size of `text()` in bytes; the control plane uses it to decide between full snapshot and diff.
    pub fn text_len(&self) -> usize {
        self.text().len()
    }

    /// Shorthand for `snapshot_diff(prev, self)`.
    pub fn diff_from(&self, prev: &Snapshot) -> String {
        snapshot_diff(prev, self)
    }
}

fn node_line(n: &Node) -> String {
    let one = Snapshot { nodes: vec![Node { depth: 0, ..n.clone() }], ..Default::default() };
    one.text().trim_end().trim_start_matches("- ").to_string()
}

/// Compact diff of two snapshots of the same page. Refs are stable across snapshots, so nodes
/// pair by ref: `+` added, `-` removed, `~` changed (old -> new). Text runs (no ref) pair by content.
/// Returns `no changes` when identical.
pub fn snapshot_diff(prev: &Snapshot, next: &Snapshot) -> String {
    use std::collections::{HashMap, HashSet};
    let mut out = String::new();
    if prev.url != next.url {
        out.push_str(&format!("~ url {} -> {}\n", json_str(&prev.url), json_str(&next.url)));
    }
    if prev.title != next.title {
        out.push_str(&format!("~ title {} -> {}\n", json_str(&prev.title), json_str(&next.title)));
    }
    let old: HashMap<&str, &Node> =
        prev.nodes.iter().filter_map(|n| n.reference.as_deref().map(|r| (r, n))).collect();
    let new_refs: HashSet<&str> = next.nodes.iter().filter_map(|n| n.reference.as_deref()).collect();
    let old_text: HashSet<String> =
        prev.nodes.iter().filter(|n| n.reference.is_none()).map(node_line).collect();
    let new_text: HashSet<String> =
        next.nodes.iter().filter(|n| n.reference.is_none()).map(node_line).collect();
    for n in &next.nodes {
        match n.reference.as_deref() {
            Some(r) => match old.get(r) {
                None => out.push_str(&format!("+ {}\n", node_line(n))),
                Some(o) => {
                    let (a, b) = (node_line(o), node_line(n));
                    if a != b {
                        out.push_str(&format!("~ {a} -> {b}\n"));
                    }
                }
            },
            None => {
                let l = node_line(n);
                if !old_text.contains(&l) {
                    out.push_str(&format!("+ {l}\n"));
                }
            }
        }
    }
    for n in &prev.nodes {
        match n.reference.as_deref() {
            Some(r) if !new_refs.contains(r) => out.push_str(&format!("- {}\n", node_line(n))),
            None => {
                let l = node_line(n);
                if !new_text.contains(&l) {
                    out.push_str(&format!("- {l}\n"));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push_str("no changes\n");
    }
    out
}
