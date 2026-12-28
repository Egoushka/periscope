//! Flows: a sequence of steps recorded once and replayed without a model.
//! The design is `docs/specs/2026-12-25-flows.md`. This module is the file format; `target` names an element,
//! `record` turns what was done into steps, `replay` does them again.

pub mod capture;
pub mod record;
pub mod replay;
pub mod store;
pub mod target;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use periscope_driver::Snapshot;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::handoff::origin_path;
use crate::safety::{URL_MARK, redact_url};

pub use target::Target;

pub const FORMAT: &str = "periscope-flow";
pub const VERSION: u64 = 1;
/// derive: a hand-written flow of a few hundred steps is past what one can check by reading it.
pub const MAX_STEPS: usize = 500;
/// derive: `MAX_STEPS` steps at about 500 bytes each.
pub const MAX_BYTES: usize = 256 * 1024;

/// Who started the recording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    Person,
    #[default]
    Agent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Var {
    /// Absent: every run has to pass it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Header {
    pub name: String,
    #[serde(default)]
    pub recorded_by: By,
    /// The sites the steps act on, as `host` or `host:port`.
    pub hosts: Vec<String>,
    /// The network rules of the recording session, for a run that opens its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Var>,
}

/// The names Periscope Test's traces give the same actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    #[serde(rename = "page.goto")]
    Goto,
    #[serde(rename = "page.goBack")]
    GoBack,
    #[serde(rename = "locator.click")]
    Click,
    #[serde(rename = "locator.check")]
    Check,
    #[serde(rename = "locator.uncheck")]
    Uncheck,
    #[serde(rename = "locator.fill")]
    Fill,
    #[serde(rename = "locator.selectOption")]
    SelectOption,
    #[serde(rename = "locator.press")]
    Press,
    #[serde(rename = "person")]
    Person,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Goto => "page.goto",
            Method::GoBack => "page.goBack",
            Method::Click => "locator.click",
            Method::Check => "locator.check",
            Method::Uncheck => "locator.uncheck",
            Method::Fill => "locator.fill",
            Method::SelectOption => "locator.selectOption",
            Method::Press => "locator.press",
            Method::Person => "person",
        }
    }

    pub fn has_target(self) -> bool {
        !matches!(self, Method::Goto | Method::GoBack | Method::Person)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The name of what only the person may type. Never its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

impl Params {
    fn is_empty(&self) -> bool {
        *self == Params::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// Origin and path after the step; `*` matches anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A heading that appeared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    pub method: Method,
    /// Where the step was recorded, scheme and host: a replay takes it nowhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(default, skip_serializing_if = "Params::is_empty")]
    pub params: Params,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

impl Step {
    pub fn new(method: Method) -> Step {
        Step {
            method,
            origin: None,
            target: None,
            params: Params::default(),
            expect: None,
            timeout_ms: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flow {
    pub head: Header,
    pub steps: Vec<Step>,
}

/// A name a flow file or a variable may have.
pub fn valid_name(name: &str) -> bool {
    name.len() <= 64 && crate::profiles::valid_name(name)
}

/// `host` or `host:port` of an address, the way `hosts` lists it.
pub fn host_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}

/// The origin of a web address, `https://host` or `http://host:port`; a step is recorded on one.
pub fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin().ascii_serialization())
}

pub(crate) use crate::risk::readings;

/// A snapshot as the recorder and the replay compare it: the address as origin and path, and no secrets in links.
pub fn tidy(mut snap: Snapshot) -> Snapshot {
    snap.url = origin_path(&snap.url);
    for n in &mut snap.nodes {
        n.href = n.href.as_deref().map(redact_url);
    }
    snap
}

/// `pattern` where `*` stands for any run of characters.
pub fn matches_pattern(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// The `{{name}}`s of a text.
fn placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        out.push(&after[..end]);
        rest = &after[end + 2..];
    }
    out
}

/// Replaces each `{{name}}` once; what a value holds is never read again.
fn fill_in(text: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        out.push_str(&rest[..start]);
        match values.get(&after[..end]) {
            Some(v) => out.push_str(v),
            None => out.push_str(&rest[start..start + end + 4]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

impl Step {
    fn templates(&mut self) -> impl Iterator<Item = &mut String> {
        let p = &mut self.params;
        let (url, text) = match &mut self.expect {
            Some(e) => (e.url.as_mut(), e.text.as_mut()),
            None => (None, None),
        };
        [p.url.as_mut(), p.text.as_mut(), p.value.as_mut(), url, text]
            .into_iter()
            .flatten()
    }

    fn check(&self, head: &Header) -> Result<(), String> {
        let need = |ok: bool, what: &str| {
            if ok {
                Ok(())
            } else {
                Err(format!("{} needs {what}", self.method.name()))
            }
        };
        need(
            !self.method.has_target() || self.target.is_some(),
            "a target",
        )?;
        need(
            self.origin.as_ref().is_none_or(|o| {
                origin_of(o).as_ref() == Some(o)
                    && host_of(o).is_some_and(|h| head.hosts.contains(&h))
            }),
            "an origin on one of the flow's hosts",
        )?;
        match self.method {
            Method::Goto => {
                let url = self.params.url.as_deref().unwrap_or("");
                need(!url.is_empty(), "params.url")?;
                // An address with a variable is judged when the values are known.
                if placeholders(url).is_empty() {
                    let host = host_of(url).unwrap_or_default();
                    need(
                        head.hosts.contains(&host),
                        "a url on one of the flow's hosts",
                    )?;
                }
            }
            Method::Fill => need(self.params.text.is_some(), "params.text")?,
            Method::SelectOption => need(self.params.value.is_some(), "params.value")?,
            Method::Press => need(
                self.params.key.as_deref() == Some("Enter"),
                "params.key Enter",
            )?,
            Method::Person => need(
                self.params.reason.as_deref().is_some_and(|r| !r.is_empty()),
                "params.reason",
            )?,
            _ => {}
        }
        for t in self.clone().templates() {
            for name in placeholders(t) {
                if !head.vars.contains_key(name) {
                    return Err(format!("the variable {name} is not declared in vars"));
                }
            }
        }
        Ok(())
    }
}

impl Flow {
    pub fn parse(text: &str) -> Result<Flow, String> {
        if text.len() > MAX_BYTES {
            return Err(format!("a flow file is at most {MAX_BYTES} bytes"));
        }
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty());
        let object = |n: usize, l: &str, kind: &str| -> Result<Value, String> {
            let mut v: Value =
                serde_json::from_str(l).map_err(|e| format!("line {}: {e}", n + 1))?;
            match v.as_object_mut().and_then(|o| o.remove("type")) {
                Some(t) if t == kind => Ok(v),
                _ => Err(format!("line {}: type must be \"{kind}\"", n + 1)),
            }
        };
        let (n, first) = lines.next().ok_or("the file is empty")?;
        let mut head = object(n, first, "flow")?;
        let o = head.as_object_mut().ok_or("the header is not an object")?;
        if o.remove("format") != Some(json!(FORMAT)) || o.remove("version") != Some(json!(VERSION))
        {
            return Err(format!("not a {FORMAT} version {VERSION} file"));
        }
        let head: Header =
            serde_json::from_value(head).map_err(|e| format!("line {}: {e}", n + 1))?;
        let mut steps = Vec::new();
        for (n, line) in lines {
            let step: Step = serde_json::from_value(object(n, line, "step")?)
                .map_err(|e| format!("line {}: {e}", n + 1))?;
            step.check(&head)
                .map_err(|e| format!("line {}: {e}", n + 1))?;
            steps.push(step);
        }
        let flow = Flow { head, steps };
        flow.check_head()?;
        Ok(flow)
    }

    fn check_head(&self) -> Result<(), String> {
        if !valid_name(&self.head.name) {
            return Err("name must be letters, digits, '.', '_' or '-'".into());
        }
        if let Some(bad) = self.head.vars.keys().find(|k| !valid_name(k)) {
            return Err(format!("{bad:?} is not a variable name"));
        }
        if self.steps.len() > MAX_STEPS {
            return Err(format!("a flow has at most {MAX_STEPS} steps"));
        }
        Ok(())
    }

    pub fn to_jsonl(&self) -> String {
        let line = |kind: &str, v: Value| {
            let mut o = serde_json::Map::new();
            o.insert("type".into(), json!(kind));
            if kind == "flow" {
                o.insert("format".into(), json!(FORMAT));
                o.insert("version".into(), json!(VERSION));
            }
            if let Value::Object(rest) = v {
                o.extend(rest);
            }
            format!("{}\n", Value::Object(o))
        };
        let mut out = line("flow", serde_json::to_value(&self.head).unwrap_or_default());
        for s in &self.steps {
            out.push_str(&line("step", serde_json::to_value(s).unwrap_or_default()));
        }
        out
    }

    /// The names of the variables the steps use.
    pub fn used_vars(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for s in &self.steps {
            for t in s.clone().templates() {
                out.extend(placeholders(t).into_iter().map(String::from));
            }
        }
        out
    }

    /// The steps with the variables filled in: `values` over the defaults. An unknown name or a missing value
    /// is an error before anything is done.
    pub fn bind(&self, values: &BTreeMap<String, String>) -> Result<Vec<Step>, String> {
        if let Some(unknown) = values.keys().find(|k| !self.head.vars.contains_key(*k)) {
            return Err(format!("this flow has no variable {unknown}"));
        }
        let mut all = BTreeMap::new();
        for name in self.used_vars() {
            let v = values
                .get(&name)
                .cloned()
                .or_else(|| self.head.vars.get(&name).and_then(|v| v.default.clone()))
                .ok_or_else(|| format!("the variable {name} needs a value"))?;
            all.insert(name, v);
        }
        let mut steps = self.steps.clone();
        for s in &mut steps {
            for t in s.templates() {
                *t = fill_in(t, &all);
            }
        }
        for (i, s) in steps.iter().enumerate() {
            if s.method == Method::Goto {
                let host = s
                    .params
                    .url
                    .as_deref()
                    .and_then(host_of)
                    .unwrap_or_default();
                if !self.head.hosts.contains(&host) {
                    return Err(format!(
                        "step {}: the address is not on the flow's hosts",
                        i + 1
                    ));
                }
            }
        }
        Ok(steps)
    }
}

/// An address without what `redact_url` hides, each hidden part a `{{name}}` the run has to fill.
pub(crate) fn address_template(url: &str, vars: &mut BTreeMap<String, Var>) -> String {
    let shown = redact_url(url);
    let plain = url::Url::parse(url)
        .map(|mut u| {
            u.set_fragment(None);
            u.to_string()
        })
        .unwrap_or_else(|_| url.to_string());
    if shown == plain {
        return plain;
    }
    let mut pieces = shown.split(URL_MARK);
    let mut out = pieces.next().unwrap_or("").to_string();
    for piece in pieces {
        let name = (1..)
            .map(|i| format!("url_secret_{i}"))
            .find(|n| !vars.contains_key(n))
            .unwrap_or_default();
        vars.insert(name.clone(), Var { default: None });
        out.push_str(&format!("{{{{{name}}}}}{piece}"));
    }
    out
}
