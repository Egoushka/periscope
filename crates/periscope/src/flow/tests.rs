use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use periscope_driver::{Node, Snapshot};

use super::record::Recorder;
use super::replay::{Limits, Surface, Unseen, replay};
use super::target::{Miss, describe, find};
use super::{By, Flow, Method, Target};

fn node(r: &str, role: &str, name: &str, tag: &str) -> Node {
    Node {
        reference: Some(r.into()),
        role: role.into(),
        name: name.into(),
        tag: tag.into(),
        ..Default::default()
    }
}

fn field(r: &str, name: &str, field: &str, value: &str) -> Node {
    Node {
        value: Some(value.into()),
        field_name: Some(field.into()),
        input_type: Some("text".into()),
        ..node(r, "textbox", name, "input")
    }
}

fn password(r: &str) -> Node {
    Node {
        redacted: true,
        input_type: Some("password".into()),
        field_name: Some("password".into()),
        ..node(r, "textbox", "Password", "input")
    }
}

fn button(r: &str, name: &str) -> Node {
    node(r, "button", name, "button")
}

fn heading(r: &str, name: &str) -> Node {
    node(r, "heading", name, "h1")
}

fn snap(url: &str, nodes: Vec<Node>) -> Snapshot {
    Snapshot {
        url: url.into(),
        title: "t".into(),
        nodes,
    }
}

// ---- target ----

#[test]
fn a_target_survives_new_refs_classes_and_position() {
    let before = snap("https://a.test/", vec![field("e1", "Email", "email", "")]);
    let t = describe(&before, "e1").unwrap();
    let after = snap(
        "https://a.test/",
        vec![
            heading("e7", "Hello"),
            button("e8", "Other"),
            field("e9", "Email", "email", "x"),
        ],
    );
    assert_eq!(find(&after, &t).unwrap().reference.as_deref(), Some("e9"));
}

#[test]
fn a_renamed_button_is_missing_and_nothing_else_is_tried() {
    let mut b = button("e1", "Continue");
    b.id = Some("go".into());
    let t = describe(&snap("https://a.test/", vec![b.clone()]), "e1").unwrap();
    b.name = "Proceed".into();
    let page = snap("https://a.test/", vec![b]);
    assert_eq!(find(&page, &t).unwrap_err(), Miss::Missing);
}

#[test]
fn equal_elements_are_told_apart_by_place_and_a_changed_count_stops() {
    let add = |r: &str| button(r, "Add");
    let t = describe(&snap("https://a.test/", vec![add("e1"), add("e2")]), "e2").unwrap();
    assert_eq!((t.nth, t.of), (1, 2));
    let same = snap("https://a.test/", vec![add("e5"), add("e6")]);
    assert_eq!(find(&same, &t).unwrap().reference.as_deref(), Some("e6"));
    let more = snap("https://a.test/", vec![add("e5"), add("e6"), add("e7")]);
    assert_eq!(find(&more, &t).unwrap_err(), Miss::Ambiguous(3));
}

#[test]
fn a_hint_picks_one_of_several_and_a_disagreeing_place_stops() {
    let with_id = |r: &str, id: &str| Node {
        id: Some(id.into()),
        ..button(r, "Add")
    };
    let t = describe(&snap("https://a.test/", vec![with_id("e1", "apple")]), "e1").unwrap();
    let grown = snap(
        "https://a.test/",
        vec![with_id("e2", "pear"), with_id("e3", "apple")],
    );
    assert_eq!(find(&grown, &t).unwrap().reference.as_deref(), Some("e3"));
    // Recorded as the first of two; now the two have swapped places.
    let t = describe(
        &snap(
            "https://a.test/",
            vec![with_id("e1", "apple"), with_id("e2", "pear")],
        ),
        "e1",
    )
    .unwrap();
    let swapped = snap(
        "https://a.test/",
        vec![with_id("e3", "pear"), with_id("e4", "apple")],
    );
    assert_eq!(find(&swapped, &t).unwrap_err(), Miss::Ambiguous(2));
}

#[test]
fn an_unnamed_element_needs_every_hint() {
    let bare = |r: &str, id: &str| Node {
        id: Some(id.into()),
        ..node(r, "textbox", "", "input")
    };
    let t = describe(&snap("https://a.test/", vec![bare("e1", "q")]), "e1").unwrap();
    let page = snap("https://a.test/", vec![bare("e2", "other")]);
    assert_eq!(find(&page, &t).unwrap_err(), Miss::Missing);
}

// ---- recording ----

const SECRET: &str = "hunter2-Zq9";

fn login_page(email: &str) -> Snapshot {
    snap(
        "https://shop.test/login",
        vec![
            heading("e1", "Sign in here"),
            field("e2", "Email", "email", email),
            password("e3"),
            button("e4", "Enter shop"),
        ],
    )
}

/// A person fills a login form: field values come from the snapshots, never from keystrokes.
fn person_login() -> Flow {
    let mut r = Recorder::new("login", By::Person, vec![], vec![]);
    let empty = login_page("");
    r.start(&empty);
    r.person_click(&empty, Some("e2"));
    r.person_typing(&empty, Some("e2"));
    let typed = login_page("bob@shop.test");
    r.person_click(&typed, Some("e3"));
    r.person_typing(&typed, Some("e3"));
    r.person_typing(&typed, Some("e3"));
    r.person_click(&typed, Some("e4"));
    let home = snap(
        "https://shop.test/home",
        vec![heading("e9", "Welcome back"), button("e10", "Open cart")],
    );
    r.person_click(&home, Some("e10"));
    r.finish(Some(&home))
}

#[test]
fn a_recorded_password_is_a_person_step_and_is_nowhere_in_the_file() {
    let flow = person_login();
    let methods: Vec<Method> = flow.steps.iter().map(|s| s.method).collect();
    assert_eq!(
        methods,
        [Method::Goto, Method::Fill, Method::Person, Method::Click]
    );
    let person = &flow.steps[2];
    assert_eq!(person.params.secret.as_deref(), Some("password"));
    assert_eq!(
        person.expect.as_ref().unwrap().url.as_deref(),
        Some("https://shop.test/home")
    );
    let text = flow.to_jsonl();
    assert!(!text.contains(SECRET), "{text}");
    assert_eq!(
        flow.head.vars["email"].default.as_deref(),
        Some("bob@shop.test")
    );
    assert_eq!(flow.steps[1].params.text.as_deref(), Some("{{email}}"));
    assert_eq!(flow.head.hosts, ["shop.test"]);
    assert_eq!(Flow::parse(&text).unwrap().to_jsonl(), text);
}

#[test]
fn a_step_on_a_page_names_the_host_it_was_recorded_on() {
    let flow = person_login();
    let hosts: Vec<Option<&str>> = flow.steps.iter().map(|s| s.host.as_deref()).collect();
    assert_eq!(
        hosts,
        [
            None,
            Some("shop.test"),
            Some("shop.test"),
            Some("shop.test")
        ]
    );
    let mut r = Recorder::new("back", By::Agent, vec![], vec![]);
    r.back(&login_page(""));
    assert_eq!(r.finish(None).steps[0].host.as_deref(), Some("shop.test"));
}

#[test]
fn a_field_once_seen_as_secret_stays_secret() {
    let mut r = Recorder::new("shown", By::Person, vec![], vec![]);
    let hidden = login_page("");
    r.start(&hidden);
    r.person_click(&hidden, Some("e3"));
    // A "show password" button turns the field into an ordinary one.
    let mut shown = login_page("");
    shown.nodes[2] = field("e3", "Pass", "pw", SECRET);
    r.person_typing(&shown, Some("e3"));
    r.person_click(&shown, Some("e4"));
    let text = r.finish(Some(&shown)).to_jsonl();
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("\"person\""), "{text}");
}

#[test]
fn an_agent_recording_takes_nothing_a_person_does() {
    let mut r = Recorder::new("mine", By::Agent, vec![], vec![]);
    let page = login_page("");
    r.start(&page);
    r.person_elsewhere();
    r.person_elsewhere();
    let flow = r.finish(None);
    let methods: Vec<Method> = flow.steps.iter().map(|s| s.method).collect();
    assert_eq!(methods, [Method::Goto, Method::Person]);
    assert!(flow.steps[1].params.secret.is_none());
}

#[test]
fn a_secret_in_an_address_becomes_a_variable_with_no_value() {
    let mut r = Recorder::new("reset", By::Agent, vec![], vec![]);
    let page = snap(
        "https://shop.test/reset?token=abc123secretvalue&lang=uk",
        vec![],
    );
    r.start(&page);
    let flow = r.finish(Some(&page));
    let text = flow.to_jsonl();
    assert!(!text.contains("abc123secretvalue"), "{text}");
    assert!(
        flow.head.vars.values().any(|v| v.default.is_none()),
        "{text}"
    );
    assert!(flow.bind(&BTreeMap::new()).is_err());
}

#[test]
fn a_bad_file_is_refused() {
    let head = r#"{"type":"flow","format":"periscope-flow","version":1,"name":"x","recordedBy":"agent","hosts":["a.test"]}"#;
    for (why, step) in [
        ("unknown method", r#"{"type":"step","method":"page.eval"}"#),
        (
            "unknown field",
            r#"{"type":"step","method":"page.goBack","script":"x"}"#,
        ),
        ("no url", r#"{"type":"step","method":"page.goto"}"#),
        (
            "other site",
            r#"{"type":"step","method":"page.goto","params":{"url":"https://evil.test/"}}"#,
        ),
        ("no target", r#"{"type":"step","method":"locator.click"}"#),
        (
            "undeclared variable",
            r#"{"type":"step","method":"locator.fill","target":{"role":"textbox","name":"A"},"params":{"text":"{{nope}}"}}"#,
        ),
        (
            "other host",
            r#"{"type":"step","method":"locator.click","host":"evil.test","target":{"role":"button","name":"A"}}"#,
        ),
    ] {
        assert!(Flow::parse(&format!("{head}\n{step}\n")).is_err(), "{why}");
    }
    assert!(Flow::parse(&format!("{head}\n")).is_ok());
    assert!(Flow::parse("{\"type\":\"trace\"}").is_err());
}

// ---- replay ----

/// Pages by name; an action on a ref moves to the page the script names.
struct Fake {
    pages: BTreeMap<String, Snapshot>,
    moves: BTreeMap<(String, String), String>,
    at: Mutex<String>,
    done: Mutex<Vec<String>>,
}

impl Fake {
    fn new(start: &str, pages: Vec<(&str, Snapshot)>, moves: &[(&str, &str, &str)]) -> Fake {
        Fake {
            pages: pages.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            moves: moves
                .iter()
                .map(|(a, b, c)| ((a.to_string(), b.to_string()), c.to_string()))
                .collect(),
            at: Mutex::new(start.into()),
            done: Mutex::default(),
        }
    }
    fn act(&self, what: String, r: &str) -> Result<(), String> {
        let mut at = self.at.lock().unwrap();
        self.done.lock().unwrap().push(what);
        if let Some(to) = self.moves.get(&(at.clone(), r.to_string())) {
            *at = to.clone();
        }
        Ok(())
    }
    fn done(&self) -> Vec<String> {
        self.done.lock().unwrap().clone()
    }
}

#[async_trait]
impl Surface for Fake {
    async fn look(&self) -> Result<Snapshot, Unseen> {
        Ok(self.pages[&*self.at.lock().unwrap()].clone())
    }
    async fn goto(&self, url: &str) -> Result<(), String> {
        self.act(format!("goto {url}"), url)
    }
    async fn back(&self) -> Result<(), String> {
        self.act("back".into(), "back")
    }
    async fn click(&self, r: &str) -> Result<(), String> {
        self.act(format!("click {r}"), r)
    }
    async fn fill(&self, r: &str, text: &str) -> Result<(), String> {
        self.act(format!("fill {r} {text}"), r)
    }
    async fn select(&self, r: &str, v: &str) -> Result<(), String> {
        self.act(format!("select {r} {v}"), r)
    }
    async fn press_enter(&self, r: &str) -> Result<(), String> {
        self.act(format!("enter {r}"), r)
    }
    async fn person(&self, reason: &str, _done_url: Option<&str>) -> Result<(), String> {
        self.act(format!("person {reason}"), "person")
    }
}

fn quick() -> Limits {
    Limits {
        wait: Duration::from_millis(60),
        poll: Duration::from_millis(5),
    }
}

fn flow(steps: &[&str]) -> Flow {
    let head = r#"{"type":"flow","format":"periscope-flow","version":1,"name":"f","recordedBy":"agent","hosts":["a.test"],"vars":{"who":{"default":"Bob"}}}"#;
    Flow::parse(&format!("{head}\n{}\n", steps.join("\n"))).unwrap()
}

fn two_pages(second: &str) -> Fake {
    Fake::new(
        "one",
        vec![
            (
                "one",
                snap(
                    "https://a.test/one",
                    vec![field("e1", "Name", "name", "Ann"), button("e2", "Next")],
                ),
            ),
            (
                "two",
                snap(
                    "https://a.test/two",
                    vec![heading("e3", "Step two"), button("e4", second)],
                ),
            ),
        ],
        &[("one", "e2", "two")],
    )
}

const FILL: &str = r#"{"type":"step","method":"locator.fill","target":{"role":"textbox","name":"Name","tag":"input"},"params":{"text":"{{who}}"}}"#;
const NEXT: &str = r#"{"type":"step","method":"locator.click","target":{"role":"button","name":"Next","tag":"button"},"expect":{"url":"https://a.test/two","text":"Step two"}}"#;
const FINISH: &str = r#"{"type":"step","method":"locator.click","target":{"role":"button","name":"Finish","tag":"button"}}"#;

#[tokio::test]
async fn a_replay_fills_and_clicks_in_order() {
    let fake = two_pages("Finish");
    // The fake field keeps "Ann", so ask for that.
    let values = BTreeMap::from([("who".to_string(), "Ann".to_string())]);
    let report = replay(&flow(&[FILL, NEXT, FINISH]), &values, &fake, quick())
        .await
        .unwrap();
    assert_eq!(report.steps, 3);
    assert_eq!(fake.done(), ["fill e1 Ann", "click e2", "click e4"]);
}

#[tokio::test]
async fn a_changed_page_stops_at_that_step() {
    let fake = two_pages("Complete");
    let stop = replay(&flow(&[NEXT, FINISH]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert_eq!((stop.step, stop.of), (2, 2));
    assert!(stop.reason.contains("Finish"), "{}", stop.reason);
    assert_eq!(fake.done(), ["click e2"]);
}

#[tokio::test]
async fn a_step_whose_result_does_not_come_stops() {
    let fake = two_pages("Finish");
    let step = r#"{"type":"step","method":"locator.click","target":{"role":"button","name":"Next"},"expect":{"url":"https://a.test/elsewhere"}}"#;
    let stop = replay(&flow(&[step]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert_eq!(stop.step, 1);
}

#[tokio::test]
async fn a_field_that_does_not_take_the_text_stops() {
    let fake = two_pages("Finish");
    let stop = replay(&flow(&[FILL]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert_eq!(stop.step, 1);
}

#[tokio::test]
async fn a_page_on_another_site_is_not_acted_on() {
    let fake = Fake::new(
        "one",
        vec![(
            "one",
            snap("https://evil.test/", vec![button("e2", "Next")]),
        )],
        &[],
    );
    let stop = replay(&flow(&[NEXT]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert!(stop.reason.contains("site"), "{}", stop.reason);
    assert!(fake.done().is_empty());
}

#[tokio::test]
async fn a_button_that_pays_sends_or_deletes_is_left_to_the_person() {
    for name in ["Pay now", "Delete account", "Send", "Надіслати"] {
        let fake = Fake::new(
            "one",
            vec![("one", snap("https://a.test/", vec![button("e1", name)]))],
            &[],
        );
        let step = format!(
            r#"{{"type":"step","method":"locator.click","target":{{"role":"button","name":"{name}"}}}}"#
        );
        replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick())
            .await
            .unwrap();
        let done = fake.done();
        assert!(done[0].starts_with("person "), "{done:?}");
        assert_eq!(done.len(), 1, "the replay clicked {name} itself");
    }
}

#[tokio::test]
async fn enter_in_a_form_that_deletes_is_left_to_the_person() {
    let mut form = node("e1", "form", "", "form");
    form.depth = 0;
    let mut input = field("e2", "Name", "name", "x");
    input.depth = 1;
    let mut del = button("e3", "Delete everything");
    del.depth = 1;
    let fake = Fake::new(
        "one",
        vec![("one", snap("https://a.test/", vec![form, input, del]))],
        &[],
    );
    let step = r#"{"type":"step","method":"locator.press","target":{"role":"textbox","name":"Name"},"params":{"key":"Enter"}}"#;
    replay(&flow(&[step]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap();
    assert!(fake.done()[0].starts_with("person "), "{:?}", fake.done());
}

#[test]
fn a_target_serialises_without_empty_hints() {
    let t = Target {
        role: "button".into(),
        name: "Go".into(),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&t).unwrap(),
        r#"{"role":"button","name":"Go"}"#
    );
}

#[test]
fn what_the_page_says_after_a_secret_is_not_kept() {
    let mut r = Recorder::new("echo", By::Person, vec![], vec![]);
    let empty = login_page("");
    r.start(&empty);
    r.person_click(&empty, Some("e3"));
    r.person_typing(&empty, Some("e3"));
    // A hostile or careless page repeats what was entered.
    let echoed = snap(
        "https://shop.test/home",
        vec![heading("e9", &format!("Your password {SECRET} is weak"))],
    );
    let flow = r.finish(Some(&echoed));
    assert!(!flow.to_jsonl().contains(SECRET), "{}", flow.to_jsonl());
    assert_eq!(
        flow.steps
            .last()
            .unwrap()
            .expect
            .as_ref()
            .unwrap()
            .url
            .as_deref(),
        Some("https://shop.test/home")
    );
}
