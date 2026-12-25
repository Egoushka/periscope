//! Naming an element so that a replay finds it again: role and accessible name, which survive a restyle, plus
//! hints that only narrow. A match is one element or none; nothing is guessed.

use periscope_driver::{Node, Snapshot};
use serde::{Deserialize, Serialize};

fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero(v: &usize) -> bool {
    *v == 0
}
fn one() -> usize {
    1
}
fn is_one(v: &usize) -> bool {
    *v == 1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    /// The `name` attribute of a form control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub frame: bool,
    /// Its place, from 0, among the `of` elements with this role and name.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub nth: usize,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub of: usize,
}

impl Default for Target {
    fn default() -> Self {
        Target {
            role: String::new(),
            name: String::new(),
            tag: None,
            input_type: None,
            field: None,
            id: None,
            placeholder: None,
            href: None,
            frame: false,
            nth: 0,
            of: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Miss {
    Missing,
    /// So many elements answer to the target that none can be chosen.
    Ambiguous(usize),
}

struct Hint<'a> {
    want: &'a Option<String>,
    of: fn(&Node) -> Option<&str>,
    /// Whether it can tell two elements of the same kind apart on its own.
    strong: bool,
}

fn hints(t: &Target) -> [Hint<'_>; 6] {
    let hint = |want, of, strong| Hint { want, of, strong };
    [
        hint(
            &t.field,
            (|n| n.field_name.as_deref()) as fn(&Node) -> Option<&str>,
            true,
        ),
        hint(&t.id, |n| n.id.as_deref(), true),
        hint(&t.placeholder, |n| n.placeholder.as_deref(), true),
        hint(&t.href, |n| n.href.as_deref(), true),
        hint(&t.input_type, |n| n.input_type.as_deref(), false),
        hint(&t.tag, |n| Some(n.tag.as_str()), false),
    ]
}

fn named<'a>(snap: &'a Snapshot, role: &str, name: &str, frame: bool) -> Vec<&'a Node> {
    snap.nodes
        .iter()
        .filter(|n| {
            n.reference.is_some() && n.role == role && n.name == name && n.in_frame == frame
        })
        .collect()
}

/// How to find the element with this ref again. The snapshot must be masked and tidied.
pub fn describe(snap: &Snapshot, reference: &str) -> Option<Target> {
    let n = snap.find(reference)?;
    let same = named(snap, &n.role, &n.name, n.in_frame);
    Some(Target {
        role: n.role.clone(),
        name: n.name.clone(),
        tag: Some(n.tag.clone()).filter(|t| !t.is_empty()),
        input_type: n.input_type.clone(),
        field: n.field_name.clone(),
        id: n.id.clone(),
        placeholder: n.placeholder.clone(),
        href: n.href.clone(),
        frame: n.in_frame,
        nth: same
            .iter()
            .position(|m| m.reference.as_deref() == Some(reference))
            .unwrap_or(0),
        of: same.len(),
    })
}

/// The one element the target names, on a masked and tidied snapshot.
pub fn find<'a>(snap: &'a Snapshot, t: &Target) -> Result<&'a Node, Miss> {
    let mut all = named(snap, &t.role, &t.name, t.frame);
    // Without a name there is little to go on, so every recorded hint has to hold.
    if t.name.is_empty() {
        let recorded = hints(t);
        if !recorded.iter().any(|h| h.strong && h.want.is_some()) {
            return Err(Miss::Missing);
        }
        all.retain(|n| {
            recorded
                .iter()
                .all(|h| h.want.is_none() || (h.of)(n) == h.want.as_deref())
        });
    }
    if all.is_empty() {
        return Err(Miss::Missing);
    }
    let mut left = all.clone();
    let mut told_apart = false;
    for h in hints(t) {
        let Some(want) = h.want.as_deref() else {
            continue;
        };
        let narrowed: Vec<&Node> = left
            .iter()
            .copied()
            .filter(|n| (h.of)(n) == Some(want))
            .collect();
        if !narrowed.is_empty() {
            told_apart |= h.strong;
            left = narrowed;
        }
    }
    if all.len() == t.of {
        if let Some(at_place) = all.get(t.nth) {
            if left.iter().any(|n| std::ptr::eq(*n, *at_place)) {
                return Ok(at_place);
            }
        }
    } else if left.len() == 1 && told_apart {
        return Ok(left[0]);
    }
    Err(Miss::Ambiguous(all.len()))
}
