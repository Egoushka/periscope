//! Turns what was done in a session into steps. Snapshots given here are masked (`mask_sensitive`): the value of
//! a secret field is in none of them, and no keystroke is kept, so a secret has no way into the file.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use periscope_driver::{Node, Snapshot};

use super::target::describe;
use super::{
    By, Expect, Flow, Header, MAX_STEPS, Method, Step, Var, address_template, host_of, origin_of,
    readings, tidy,
};
use crate::handoff::origin_path;

const PERSON_DID: &str = "a person did this step when the flow was recorded";

/// A field the person is in, to be written down when they leave it.
struct Dirty {
    reference: String,
    initial: Option<String>,
}

struct Secret {
    url: String,
    reference: String,
}

pub struct Recorder {
    head: Header,
    steps: Vec<Step>,
    /// The page before the last step, until the page after it is seen.
    pending: Option<(String, BTreeSet<String>)>,
    field: Option<Dirty>,
    secret: Option<Secret>,
    /// Refs that were ever secret: a "show password" button must not reveal them to the recording.
    secret_refs: HashSet<String>,
    in_flight: usize,
    person_waiting: bool,
}

fn headings(snap: &Snapshot) -> BTreeSet<String> {
    snap.nodes
        .iter()
        .filter(|n| n.role == "heading" && !n.name.is_empty())
        .map(|n| n.name.clone())
        .collect()
}

fn text_field(n: &Node) -> bool {
    matches!(
        n.role.as_str(),
        "textbox" | "searchbox" | "spinbutton" | "slider" | "combobox" | "listbox"
    )
}

fn tick_box(n: &Node) -> bool {
    n.tag == "input" && matches!(n.input_type.as_deref(), Some("checkbox" | "radio"))
}

/// A name under which a code, a card or a key is typed, on a field the page does not mark as secret. Wider than
/// the rule for writing (`safety::sensitive_reason`): a wrong guess costs a person step, a miss leaves the value
/// in the file.
fn names_a_secret(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "key",
        "apikey",
        "secretkey",
        "privatekey",
        "accesskey",
        "secret",
        "passphrase",
        "phrase",
        "mnemonic",
        "seed",
        "pin",
        "otp",
        "totp",
        "mfa",
        "2fa",
        "sms",
        "cvv",
        "cvv2",
        "cvc",
        "cvc2",
        "iban",
        "recovery",
        "voucher",
        "ключ",
        "ключа",
        "ключем",
        "ключом",
        "пін",
        "пин",
        "смс",
        "ваучер",
    ];
    // Codes that are an address, a discount or a choice from a public list.
    const PUBLIC: &[&str] = &[
        "zip",
        "postal",
        "post",
        "country",
        "area",
        "promo",
        "discount",
        "coupon",
        "referral",
        "dial",
        "dialing",
        "dialling",
        "language",
        "currency",
        "bar",
        "qr",
        "поштовий",
        "почтовый",
        "країни",
        "страны",
        "міста",
        "города",
    ];
    readings(name).iter().any(|text| {
        let words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        words.iter().enumerate().any(|(i, w)| {
            if let Some(kind) = w.strip_suffix("codes").or_else(|| w.strip_suffix("code")) {
                let beside = [i.checked_sub(1), Some(i + 1)];
                let public = beside
                    .iter()
                    .filter_map(|j| words.get((*j)?))
                    .any(|n| PUBLIC.contains(n));
                return !PUBLIC.contains(&kind) && !(kind.is_empty() && public);
            }
            WORDS.contains(w)
                || w.ends_with("card")
                || w.ends_with("cards")
                || w.ends_with("token")
                || ["парол", "секрет", "токен", "фраз"]
                    .iter()
                    .any(|stem| w.starts_with(stem))
                // "картинка" is a picture.
                || (w.starts_with("карт") && !w.starts_with("картин"))
                || (w.starts_with("код")
                    && !["країни", "страны", "міста", "города"]
                        .iter()
                        .any(|n| words.get(i + 1) == Some(n))
                    && !["поштовий", "почтовый"]
                        .iter()
                        .any(|n| i > 0 && words[i - 1] == *n))
        })
    })
}

fn keeps_out_of_the_file(n: &Node) -> bool {
    [
        Some(&n.name),
        n.field_name.as_ref(),
        n.id.as_ref(),
        n.placeholder.as_ref(),
        n.title.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|s| names_a_secret(s))
}

/// A card number, whatever the field is called: 13 to 19 digits, grouped or not, that pass the Luhn check.
fn card_number(value: &str) -> bool {
    let digits: Option<Vec<u32>> = value
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '.' | '\u{a0}'))
        .map(|c| c.to_digit(10))
        .collect();
    digits.is_some_and(|d| {
        let luhn = d.iter().rev().enumerate().map(|(i, &v)| match i % 2 {
            0 => v,
            _ if v > 4 => v * 2 - 9,
            _ => v * 2,
        });
        (13..=19).contains(&d.len()) && luhn.sum::<u32>() % 10 == 0
    })
}

fn variable(vars: &mut BTreeMap<String, Var>, node: &Node, value: &str) -> String {
    let source = node
        .field_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&node.name);
    let mut slug: String = source
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .split('_')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    slug.truncate(32);
    if slug.is_empty() {
        slug = "value".into();
    }
    let mut name = slug.clone();
    let mut i = 2;
    while vars.contains_key(&name) {
        name = format!("{slug}_{i}");
        i += 1;
    }
    vars.insert(
        name.clone(),
        Var {
            default: Some(value.to_string()),
        },
    );
    format!("{{{{{name}}}}}")
}

impl Recorder {
    pub fn new(name: &str, by: By, allow: Vec<String>, deny: Vec<String>) -> Recorder {
        Recorder {
            head: Header {
                name: name.into(),
                recorded_by: by,
                allow,
                deny,
                ..Header::default()
            },
            steps: Vec::new(),
            pending: None,
            field: None,
            secret: None,
            secret_refs: HashSet::new(),
            in_flight: 0,
            person_waiting: false,
        }
    }

    pub fn by(&self) -> By {
        self.head.recorded_by
    }

    pub fn name(&self) -> &str {
        &self.head.name
    }

    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Where the flow begins: the page open now.
    pub fn start(&mut self, now: &Snapshot) {
        if host_of(&now.url).is_some() && now.url.starts_with("http") {
            self.went(now, &now.url.clone());
        }
    }

    fn site(&mut self, url: &str) {
        if let Some(host) = host_of(url) {
            if url.starts_with("http") && !self.head.hosts.contains(&host) {
                self.head.hosts.push(host);
            }
        }
    }

    /// Writes into the last step what the page shows now: the result of that step.
    fn observe(&mut self, now: &Snapshot) {
        for n in &now.nodes {
            if n.redacted {
                self.secret_refs.extend(n.reference.clone());
            }
        }
        let Some((url_before, headings_before)) = self.pending.take() else {
            return;
        };
        let url = origin_path(&now.url);
        let appeared = headings(now)
            .into_iter()
            .find(|h| !headings_before.contains(h));
        // What a page says after a secret may repeat it, or be what the secret opened: no later heading is kept.
        let secret = self.steps.iter().any(|s| s.params.secret.is_some());
        let vars = &self.head.vars;
        let Some(step) = self.steps.last_mut() else {
            return;
        };
        let moved = url != origin_path(&url_before);
        let appeared = appeared.filter(|_| !secret);
        let stays = matches!(
            step.method,
            Method::Fill | Method::SelectOption | Method::Check | Method::Uncheck
        );
        let text = appeared.map(|mut t| {
            for (name, var) in vars {
                // derive: a shorter value is found inside unrelated words.
                if let Some(v) = var.default.as_deref().filter(|v| v.chars().count() >= 4) {
                    t = t.replace(v, &format!("{{{{{name}}}}}"));
                }
            }
            t
        });
        let url = (moved || !stays).then_some(url).filter(|u| !u.is_empty());
        if url.is_some() || text.is_some() {
            step.expect = Some(Expect { url, text });
        }
        self.site(&now.url);
    }

    fn push(&mut self, step: Step, before_url: &str, before_headings: BTreeSet<String>) {
        if self.steps.len() < MAX_STEPS {
            self.steps.push(step);
            self.pending = Some((before_url.to_string(), before_headings));
        }
    }

    fn add(&mut self, step: Step, before: &Snapshot) {
        if step.method != Method::Goto {
            self.site(&before.url);
        }
        self.push(step, &before.url, headings(before));
    }

    fn on_element(&mut self, method: Method, before: &Snapshot, reference: &str) -> Option<Step> {
        let mut step = Step::new(method);
        step.origin = origin_of(&before.url);
        step.target = Some(describe(&tidy(before.clone()), reference)?);
        Some(step)
    }

    fn secret_field(&self, n: &Node) -> bool {
        n.redacted
            || (n.editable || text_field(n) || matches!(n.tag.as_str(), "textarea" | "select"))
                && keeps_out_of_the_file(n)
            || n.reference
                .as_ref()
                .is_some_and(|r| self.secret_refs.contains(r))
    }

    // ---- what an agent does ----

    pub fn went(&mut self, before: &Snapshot, url: &str) {
        self.observe(before);
        self.site(url);
        let mut step = Step::new(Method::Goto);
        step.params.url = Some(address_template(url, &mut self.head.vars));
        self.add(step, before);
    }

    pub fn back(&mut self, before: &Snapshot) {
        self.observe(before);
        let mut step = Step::new(Method::GoBack);
        step.origin = origin_of(&before.url);
        self.add(step, before);
    }

    pub fn click(&mut self, before: &Snapshot, reference: &str) {
        self.observe(before);
        let Some(node) = before.find(reference) else {
            return;
        };
        let method = match node {
            n if tick_box(n)
                && n.checked == Some(true)
                && n.input_type.as_deref() == Some("checkbox") =>
            {
                Method::Uncheck
            }
            n if tick_box(n) => Method::Check,
            _ => Method::Click,
        };
        if let Some(step) = self.on_element(method, before, reference) {
            self.add(step, before);
        }
    }

    pub fn filled(&mut self, before: &Snapshot, reference: &str, value: &str) {
        self.wrote(Method::Fill, before, reference, value);
    }

    pub fn selected(&mut self, before: &Snapshot, reference: &str, value: &str) {
        self.wrote(Method::SelectOption, before, reference, value);
    }

    fn wrote(&mut self, method: Method, before: &Snapshot, reference: &str, value: &str) {
        self.observe(before);
        let Some(node) = before.find(reference) else {
            return;
        };
        if self.secret_field(node) || card_number(value) {
            // A field the page marks is refused upstream; one only its name or its value gives away is the
            // person's on replay.
            if !node.redacted {
                let name = variable(&mut BTreeMap::new(), node, "");
                let name = name.trim_matches(['{', '}']).to_string();
                self.person_step(before, "type it yourself and go on", Some(name));
            }
            return;
        }
        let Some(mut step) = self.on_element(method, before, reference) else {
            return;
        };
        let placeholder = Some(variable(&mut self.head.vars, node, value));
        if method == Method::Fill {
            step.params.text = placeholder;
        } else {
            step.params.value = placeholder;
        }
        self.add(step, before);
    }

    /// An agent's action is on its way to the page and not yet written down: what a person does in an agent's
    /// recording meanwhile is written after it.
    pub fn acting(&mut self) {
        self.in_flight += 1;
    }

    pub fn acted(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if std::mem::take(&mut self.person_waiting) {
            // An action that was dropped half way is still counted; it must not hold the step back.
            let others = std::mem::take(&mut self.in_flight);
            self.person_elsewhere();
            self.in_flight = others;
        }
    }

    // ---- what a person does ----

    /// A person acted during an agent's recording: the step is kept, what they did is not.
    pub fn person_elsewhere(&mut self) {
        if self.in_flight > 0 {
            self.person_waiting = true;
            return;
        }
        if self
            .steps
            .last()
            .is_some_and(|s| s.params.reason.as_deref() == Some(PERSON_DID))
        {
            return;
        }
        let (url, seen) = self.pending.clone().unwrap_or_default();
        let mut step = Step::new(Method::Person);
        step.params.reason = Some(PERSON_DID.into());
        self.pending = None;
        self.push(step, &url, seen);
    }

    fn person_step(&mut self, before: &Snapshot, reason: &str, secret: Option<String>) {
        if self.steps.last().is_some_and(|s| {
            s.method == Method::Person && s.params.reason.as_deref() == Some(reason)
        }) {
            return;
        }
        let mut step = Step::new(Method::Person);
        step.origin = origin_of(&before.url);
        step.params.reason = Some(reason.into());
        step.params.secret = secret;
        self.add(step, before);
    }

    /// Writes down the field the person was in, from the value the page holds now.
    fn flush(&mut self, now: &Snapshot) {
        let Some(dirty) = self.field.take() else {
            return;
        };
        let Some(node) = now.find(&dirty.reference) else {
            return;
        };
        if self.secret_field(node) || node.value == dirty.initial {
            return;
        }
        let Some(value) = node.value.clone() else {
            return;
        };
        let method = if node.tag == "select" {
            Method::SelectOption
        } else {
            Method::Fill
        };
        self.wrote(method, now, &dirty.reference, &value);
    }

    /// True while the person is on the page where they type a secret: everything there is part of that step.
    fn in_secret(&mut self, now: &Snapshot) -> bool {
        let Some(s) = &self.secret else {
            return false;
        };
        if s.url == now.url && now.find(&s.reference).is_some() {
            return true;
        }
        self.secret = None;
        false
    }

    pub fn person_click(&mut self, before: &Snapshot, at: Option<&str>) {
        if self.in_secret(before) {
            return;
        }
        if self
            .field
            .as_ref()
            .is_some_and(|f| Some(f.reference.as_str()) == at)
        {
            return;
        }
        self.flush(before);
        self.observe(before);
        let Some(node) = at.and_then(|r| before.find(r)) else {
            self.person_step(before, "click the same place yourself", None);
            return;
        };
        let reference = at.unwrap_or_default();
        if text_field(node) && !node.readonly {
            self.field = Some(Dirty {
                reference: reference.into(),
                initial: node.value.clone(),
            });
            return;
        }
        self.click(before, reference);
    }

    /// A key that writes or edits, with the field that has the focus before it.
    pub fn person_typing(&mut self, before: &Snapshot, focused: Option<&str>) {
        if self.in_secret(before) {
            return;
        }
        for n in &before.nodes {
            if n.redacted {
                self.secret_refs.extend(n.reference.clone());
            }
        }
        let Some(node) = focused
            .and_then(|r| before.find(r))
            .filter(|n| text_field(n) || n.editable)
        else {
            self.flush(before);
            self.observe(before);
            self.person_step(before, "type here yourself", None);
            return;
        };
        let reference = focused.unwrap_or_default();
        if self.secret_field(node) {
            // The same field, found to be secret on the way: what was in it is not written down.
            if self
                .field
                .as_ref()
                .is_some_and(|f| f.reference == reference)
            {
                self.field = None;
            }
            self.flush(before);
            self.observe(before);
            let name = variable(&mut BTreeMap::new(), node, "");
            let name = name.trim_matches(['{', '}']).to_string();
            self.secret = Some(Secret {
                url: before.url.clone(),
                reference: reference.into(),
            });
            self.person_step(before, "type it yourself and go on", Some(name));
            return;
        }
        if node.editable && node.value.is_none() {
            self.flush(before);
            self.observe(before);
            self.person_step(before, "type here yourself", None);
            return;
        }
        if self.field.as_ref().is_none_or(|f| f.reference != reference) {
            self.flush(before);
            self.field = Some(Dirty {
                reference: reference.into(),
                initial: node.value.clone(),
            });
        }
    }

    /// Typed text. A space on a button or a box presses it rather than writes.
    pub fn person_text(&mut self, before: &Snapshot, focused: Option<&str>, text: &str) {
        let pressed = text == " "
            && focused
                .and_then(|r| before.find(r))
                .is_some_and(|n| !text_field(n) && !n.editable);
        if pressed {
            self.person_key(before, focused, " ");
        } else {
            self.person_typing(before, focused);
        }
    }

    pub fn person_drag(&mut self, before: &Snapshot) {
        if self.in_secret(before) {
            return;
        }
        self.flush(before);
        self.observe(before);
        self.person_step(before, "drag the same way yourself", None);
    }

    /// Any other key.
    pub fn person_key(&mut self, before: &Snapshot, focused: Option<&str>, key: &str) {
        if self.in_secret(before) {
            return;
        }
        let node = focused.and_then(|r| before.find(r));
        let in_field = node.is_some_and(|n| text_field(n) || n.editable);
        match key {
            "Enter" if node.is_some_and(|n| n.tag == "textarea" || n.editable) => {
                self.person_typing(before, focused)
            }
            "Enter" => {
                self.flush(before);
                self.observe(before);
                let Some(reference) = focused else { return };
                match node {
                    Some(_) if in_field => {
                        if let Some(mut step) = self.on_element(Method::Press, before, reference) {
                            step.params.key = Some("Enter".into());
                            self.add(step, before);
                        }
                    }
                    Some(_) => self.click(before, reference),
                    None => self.person_step(before, "press Enter yourself", None),
                }
            }
            " " if node.is_some() && !in_field => {
                self.flush(before);
                self.click(before, focused.unwrap_or_default());
            }
            "Tab" => self.flush(before),
            "Backspace" | "Delete" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
            | "Home" | "End"
                if in_field =>
            {
                self.person_typing(before, focused)
            }
            _ => {}
        }
    }

    /// The flow, with the last field and result written from `now` when the recorder may look.
    pub fn finish(mut self, now: Option<&Snapshot>) -> Flow {
        if std::mem::take(&mut self.person_waiting) {
            self.in_flight = 0;
            self.person_elsewhere();
        }
        if let Some(now) = now {
            if !self.in_secret(now) {
                self.flush(now);
            }
            self.observe(now);
        }
        Flow {
            head: self.head,
            steps: self.steps,
        }
    }
}
