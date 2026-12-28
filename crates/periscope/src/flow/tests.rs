use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use periscope_driver::{Node, Seal, Snapshot};

use super::record::Recorder;
use super::replay::{Facts, Limits, Surface, Unseen, replay};
use super::target::{Miss, describe, find};
use super::{By, Flow, Method, Target};
use crate::risk::consequential;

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

fn snap(url: &str, mut nodes: Vec<Node>) -> Snapshot {
    for n in &mut nodes {
        n.seal = Seal(format!("{url} {}", n.name));
    }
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
fn a_step_on_a_page_names_the_origin_it_was_recorded_on() {
    let flow = person_login();
    let hosts: Vec<Option<&str>> = flow.steps.iter().map(|s| s.origin.as_deref()).collect();
    assert_eq!(
        hosts,
        [
            None,
            Some("https://shop.test"),
            Some("https://shop.test"),
            Some("https://shop.test")
        ]
    );
    let mut r = Recorder::new("back", By::Agent, vec![], vec![]);
    r.back(&login_page(""));
    assert_eq!(
        r.finish(None).steps[0].origin.as_deref(),
        Some("https://shop.test")
    );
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

/// The page does not mark these as secret, and an agent may type into them: the file must not keep what went in.
#[test]
fn a_code_or_a_card_never_reaches_the_file_whatever_the_page_calls_it() {
    for name in [
        "Code",
        "SMS code",
        "Enter the code",
        "Card",
        "Recovery key",
        "API token",
        "Код з SMS",
        "Gift card",
        "CVV2",
        "CVC2",
        "Seed phrase",
        "smsCode",
    ] {
        for by_person in [false, true] {
            let empty = snap("https://a.test/", vec![field("e1", name, "f", "")]);
            let typed = snap("https://a.test/", vec![field("e1", name, "f", SECRET)]);
            let flow = if by_person {
                let mut r = Recorder::new("f", By::Person, vec![], vec![]);
                r.start(&empty);
                r.person_typing(&empty, Some("e1"));
                r.person_typing(&typed, Some("e1"));
                r.finish(Some(&typed))
            } else {
                let mut r = Recorder::new("f", By::Agent, vec![], vec![]);
                r.start(&empty);
                r.filled(&empty, "e1", SECRET);
                r.selected(&empty, "e1", SECRET);
                r.finish(Some(&typed))
            };
            let text = flow.to_jsonl();
            assert!(!text.contains(SECRET), "{name} {by_person}: {text}");
            let last = flow.steps.last().unwrap();
            assert_eq!(last.method, Method::Person, "{name} {by_person}: {text}");
            assert!(last.params.secret.is_some(), "{name} {by_person}: {text}");
        }
    }
}

#[test]
fn a_card_number_never_reaches_the_file_from_a_field_of_any_name() {
    for number in [
        "4111 1111 1111 1111",
        "4111-1111-1111-1111",
        "378282246310005",
        "4222222222222",
    ] {
        for by_person in [false, true] {
            let empty = snap("https://a.test/", vec![field("e1", "Number", "f", "")]);
            let typed = snap("https://a.test/", vec![field("e1", "Number", "f", number)]);
            let flow = if by_person {
                let mut r = Recorder::new("f", By::Person, vec![], vec![]);
                r.start(&empty);
                r.person_typing(&empty, Some("e1"));
                r.finish(Some(&typed))
            } else {
                let mut r = Recorder::new("f", By::Agent, vec![], vec![]);
                r.start(&empty);
                r.filled(&empty, "e1", number);
                r.finish(Some(&typed))
            };
            let text = flow.to_jsonl();
            assert!(!text.contains(number), "{by_person}: {text}");
            let last = flow.steps.last().unwrap();
            assert_eq!(last.method, Method::Person, "{by_person}: {text}");
            assert!(last.params.secret.is_some(), "{by_person}: {text}");
        }
    }
}

#[test]
fn a_number_that_is_no_card_is_still_written_down() {
    // Fails the check digit, then too short and too long to be a card.
    for number in [
        "4111111111111112",
        "0501234567",
        "400000000002",
        "41111111111111111115",
    ] {
        let empty = snap("https://a.test/", vec![field("e1", "Number", "f", "")]);
        let mut r = Recorder::new("f", By::Agent, vec![], vec![]);
        r.start(&empty);
        r.filled(&empty, "e1", number);
        let flow = r.finish(None);
        assert_eq!(flow.steps.last().unwrap().method, Method::Fill, "{number}");
    }
}

#[test]
fn a_code_that_is_an_address_or_a_discount_is_still_written_down() {
    for name in [
        "Zip code",
        "Postal code",
        "Postcode",
        "Country code",
        "Promo code",
        "Код країни",
        "Email",
    ] {
        let empty = snap("https://a.test/", vec![field("e1", name, "f", "")]);
        let mut r = Recorder::new("f", By::Agent, vec![], vec![]);
        r.start(&empty);
        r.filled(&empty, "e1", "79000");
        let flow = r.finish(None);
        assert_eq!(flow.steps.last().unwrap().method, Method::Fill, "{name}");
    }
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
            r#"{"type":"step","method":"locator.click","origin":"https://evil.test","target":{"role":"button","name":"A"}}"#,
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
    judged: Mutex<Vec<Seal>>,
    frames: Vec<String>,
    /// What every write answers after it was sent.
    lost: Option<String>,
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
            judged: Mutex::default(),
            frames: Vec::new(),
            lost: None,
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
    fn write(&self, what: String, on: &Node) -> Result<(), String> {
        self.judged.lock().unwrap().push(on.seal.clone());
        self.act(what, on.reference.as_deref().unwrap_or(""))?;
        match &self.lost {
            Some(answer) => Err(answer.clone()),
            None => Ok(()),
        }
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
    async fn facts(&self) -> Result<Facts, String> {
        Ok(Facts {
            url: self.at.lock().unwrap().clone(),
            frames: self.frames.clone(),
            files: Vec::new(),
        })
    }
    async fn back(&self) -> Result<(), String> {
        self.act("back".into(), "back")
    }
    async fn click(&self, on: &Node) -> Result<(), String> {
        let r = on.reference.as_deref().unwrap_or("");
        self.write(format!("click {r}"), on)
    }
    async fn fill(&self, on: &Node, text: &str) -> Result<(), String> {
        let r = on.reference.as_deref().unwrap_or("");
        self.write(format!("fill {r} {text}"), on)
    }
    async fn select(&self, on: &Node, v: &str) -> Result<(), String> {
        let r = on.reference.as_deref().unwrap_or("");
        self.write(format!("select {r} {v}"), on)
    }
    async fn press_enter(&self, on: &Node) -> Result<(), String> {
        let r = on.reference.as_deref().unwrap_or("");
        self.write(format!("enter {r}"), on)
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

const FILL: &str = r#"{"type":"step","method":"locator.fill","origin":"https://a.test","target":{"role":"textbox","name":"Name","tag":"input"},"params":{"text":"{{who}}"}}"#;
const NEXT: &str = r#"{"type":"step","method":"locator.click","origin":"https://a.test","target":{"role":"button","name":"Next","tag":"button"},"expect":{"url":"https://a.test/two","text":"Step two"}}"#;
const FINISH: &str = r#"{"type":"step","method":"locator.click","origin":"https://a.test","target":{"role":"button","name":"Finish","tag":"button"}}"#;

#[tokio::test]
async fn a_write_carries_the_seal_of_the_element_it_was_judged_on() {
    let fake = two_pages("Finish");
    replay(&flow(&[NEXT]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap();
    assert_eq!(
        *fake.judged.lock().unwrap(),
        [Seal("https://a.test/one Next".into())]
    );
}

#[tokio::test]
async fn a_click_that_may_have_happened_stops_for_a_look_and_is_not_made_again() {
    let mut fake = two_pages("Finish");
    fake.lost = Some(periscope_driver::Error::ClickUnconfirmed("e2".into()).to_string());
    let err = replay(&flow(&[NEXT, FINISH]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert_eq!(err.step, 1);
    assert!(err.reason.contains("may have happened"), "{}", err.reason);
    assert!(
        err.reason.contains("Look at the page before"),
        "{}",
        err.reason
    );
    assert_eq!(fake.done().len(), 1, "{:?}", fake.done());
}

#[tokio::test]
async fn a_step_the_person_would_be_asked_about_is_left_to_them() {
    let mut fake = two_pages("Finish");
    fake.frames = vec!["https://js.stripe.com/v3/card".into()];
    let _ = replay(&flow(&[NEXT]), &BTreeMap::new(), &fake, quick()).await;
    assert_eq!(
        fake.done(),
        ["person flow step 1: payment frame, so use button \"Next\" yourself"]
    );
}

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
    let step = r#"{"type":"step","method":"locator.click","origin":"https://a.test","target":{"role":"button","name":"Next"},"expect":{"url":"https://a.test/elsewhere"}}"#;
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

/// Condition: a step runs only on the host it was recorded on.
#[tokio::test]
async fn a_step_runs_only_on_the_host_it_was_recorded_on() {
    let head = r#"{"type":"flow","format":"periscope-flow","version":1,"name":"f","recordedBy":"person","hosts":["a.test","b.test"]}"#;
    let click = r#""method":"locator.click","target":{"role":"button","name":"Next"}"#;
    let password =
        r#""method":"person","params":{"reason":"type the password","secret":"password"}"#;
    let back = r#""method":"page.goBack""#;
    for step in [click, password, back] {
        for host in [r#""origin":"https://a.test","#, ""] {
            // The other site of the flow has the same page.
            let fake = Fake::new(
                "one",
                vec![("one", snap("https://b.test/", vec![button("e2", "Next")]))],
                &[],
            );
            let text = format!("{head}\n{{\"type\":\"step\",{host}{step}}}\n");
            let flow = Flow::parse(&text).unwrap();
            let stop = replay(&flow, &BTreeMap::new(), &fake, quick())
                .await
                .expect_err(&text);
            assert!(stop.reason.contains("host"), "{}", stop.reason);
            assert!(fake.done().is_empty(), "{text}: {:?}", fake.done());
        }
    }
}

/// Condition: paying, sending and deleting stop for the person in every run, whoever recorded the flow.
#[test]
fn the_names_of_buttons_that_commit_to_something() {
    for name in [
        "Confirm",
        "Submit",
        "Make payment",
        "PayNow",
        "Unsubscribe",
        "Deactivate",
        "Close account",
        "Cancel subscription",
        "Cancel my order",
        "Publish",
        "Book now",
        "Authorize",
        "Sell",
        "Erase",
        "De\u{ad}lete",
        "Pa\u{200b}y",
        "Придбати",
        "Підтвердити",
        "Оплатити",
        "Удалить",
        "Оплатить",
        "Підтверджую замовлення",
        "Скасувати підписку",
        "Reserve",
        "Reserving…",
        "Post",
        "+ Post",
        "Post comment",
        "Posting",
        "Save and post",
        "Repost",
        "Merge",
        "Merge pull request",
        "Merging",
        "Deleting…",
        "Sending",
        "Submitting",
        "Removal",
        "Place bid",
        "Bidding",
        "Empty trash",
        "Empty recycle bin",
        "Disable",
        "Disabling",
        "Discard",
        "Reset",
        "Resetting",
        "Зарезервувати",
        "Вимкнути",
        "Скинути",
        "Очистити кошик",
        "Отключить",
        "Сбросить",
        "Очистить корзину",
    ] {
        assert!(consequential(name), "{name:?}");
    }
    for name in [
        "Next",
        "Sign in",
        "Close",
        "Cancel",
        "Search",
        "Continue",
        "Далі",
        "Скасувати",
        // Names of pages and states, not of what a button does.
        "Posts",
        "All posts",
        "Blog post",
        "Previous post",
        "Books",
        "Deleted items",
        "Disabled",
        "Resets",
        "Empty",
        "Sing",
        "Очистити фільтр",
    ] {
        assert!(!consequential(name), "{name:?}");
    }
}

/// A person's run reports to whoever holds the owner token: not the path of a page the person drove, and not
/// what a page said when the flow was recorded.
#[tokio::test]
async fn a_stop_names_neither_the_path_nor_the_words_of_a_page() {
    for expect in [
        r#"{"url":"https://a.test/reset/k9Qz"}"#,
        r#"{"text":"Balance 7431"}"#,
    ] {
        let fake = Fake::new(
            "one",
            vec![(
                "one",
                snap("https://a.test/account/7431", vec![button("e1", "Next")]),
            )],
            &[],
        );
        let step = format!(
            r#"{{"type":"step","method":"locator.click","origin":"https://a.test","target":{{"role":"button","name":"Next"}},"expect":{expect}}}"#
        );
        let stopped = replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick())
            .await
            .unwrap_err();
        let said = stopped.reason;
        assert!(!said.contains("7431") && !said.contains("k9Qz"), "{said}");
        assert!(said.contains("https://a.test"), "{said}");
    }
}

#[tokio::test]
async fn an_option_that_commits_to_something_is_the_persons_to_choose() {
    for (label, value) in [("Delete all", "3"), ("All of them", "delete_all")] {
        let option = |r: &str, name: &str, value: &str| Node {
            value: Some(value.into()),
            depth: 1,
            ..node(r, "option", name, "option")
        };
        let choice = Node {
            value: Some(String::new()),
            ..node("e1", "combobox", "Bulk action", "select")
        };
        let fake = Fake::new(
            "one",
            vec![(
                "one",
                snap(
                    "https://a.test/",
                    vec![
                        choice,
                        option("e2", "Choose", ""),
                        option("e3", label, value),
                    ],
                ),
            )],
            &[],
        );
        // The file names the option by its value or by its label; both are what a select takes.
        for said in [value, label] {
            fake.done.lock().unwrap().clear();
            let step = format!(
                r#"{{"type":"step","method":"locator.selectOption","origin":"https://a.test","target":{{"role":"combobox","name":"Bulk action"}},"params":{{"value":"{said}"}}}}"#
            );
            let report = replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick())
                .await
                .unwrap();
            assert_eq!(report.handed_over, 1, "{label} {said}");
            let done = fake.done();
            assert!(
                done.len() == 1 && done[0].starts_with("person "),
                "{label} {said}: {done:?}"
            );
        }
    }
}

#[tokio::test]
async fn an_address_that_commits_to_something_is_not_opened() {
    for address in [
        "https://a.test/account/delete?confirm=1",
        "https://a.test/list?action=unsubscribe",
        "https://a.test/%64elete/7",
        "https://a.test/app#/deleteAccount",
        "https://a.test/account/close",
    ] {
        let fake = two_pages("Next");
        let step =
            format!(r#"{{"type":"step","method":"page.goto","params":{{"url":"{address}"}}}}"#);
        let stopped = replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick())
            .await
            .expect_err(address);
        assert!(fake.done().is_empty(), "{address}: {:?}", fake.done());
        assert!(
            !stopped.reason.contains("a.test/"),
            "{address}: {}",
            stopped.reason
        );
    }
    for address in [
        "https://a.test/posts?page=2",
        "https://a.test/post/7",
        "https://a.test/search?q=shoes",
    ] {
        let fake = two_pages("Next");
        let step =
            format!(r#"{{"type":"step","method":"page.goto","params":{{"url":"{address}"}}}}"#);
        replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick())
            .await
            .expect(address);
        assert_eq!(fake.done(), [format!("goto {address}")]);
    }
}

#[tokio::test]
async fn a_step_recorded_over_https_is_not_taken_over_http() {
    let fake = Fake::new(
        "one",
        vec![("one", snap("http://a.test/", vec![button("e1", "Next")]))],
        &[],
    );
    let step = r#"{"type":"step","method":"locator.click","origin":"https://a.test","target":{"role":"button","name":"Next"}}"#;
    let stopped = replay(&flow(&[step]), &BTreeMap::new(), &fake, quick())
        .await
        .unwrap_err();
    assert!(
        stopped.reason.contains("http://a.test"),
        "{}",
        stopped.reason
    );
    assert_eq!(fake.done(), Vec::<String>::new());
}

#[tokio::test]
async fn a_button_that_pays_sends_or_deletes_is_left_to_the_person() {
    // A button with no name could be any of them.
    for (name, by) in ["Pay now", "Delete account", "Send", "Надіслати", ""]
        .into_iter()
        .flat_map(|n| [(n, "agent"), (n, "person")])
    {
        let fake = Fake::new(
            "one",
            vec![(
                "one",
                snap(
                    "https://a.test/",
                    vec![Node {
                        id: Some("go".into()),
                        ..button("e1", name)
                    }],
                ),
            )],
            &[],
        );
        let step = format!(
            r#"{{"type":"step","method":"locator.click","origin":"https://a.test","target":{{"role":"button","name":"{name}","id":"go"}}}}"#
        );
        let mut recorded = flow(&[&step]);
        recorded.head.recorded_by = serde_json::from_value(by.into()).unwrap();
        replay(&recorded, &BTreeMap::new(), &fake, quick())
            .await
            .unwrap();
        let done = fake.done();
        assert!(done[0].starts_with("person "), "{done:?}");
        assert_eq!(done.len(), 1, "the replay clicked {name} itself");
    }
}

/// An edited flow cannot reach a button by calling it a tick box.
#[tokio::test]
async fn a_check_step_clicks_neither_a_button_nor_a_box_that_deletes() {
    let mut ticked = node("e1", "checkbox", "Delete my account", "input");
    ticked.checked = Some(false);
    for (node, role) in [(button("e1", "Pay now"), "button"), (ticked, "checkbox")] {
        let name = node.name.clone();
        let fake = Fake::new(
            "one",
            vec![("one", snap("https://a.test/", vec![node]))],
            &[],
        );
        let step = format!(
            r#"{{"type":"step","method":"locator.check","origin":"https://a.test","target":{{"role":"{role}","name":"{name}"}}}}"#
        );
        let _ = replay(&flow(&[&step]), &BTreeMap::new(), &fake, quick()).await;
        assert!(
            !fake.done().iter().any(|d| d.starts_with("click")),
            "{name}: {:?}",
            fake.done()
        );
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
    let step = r#"{"type":"step","method":"locator.press","origin":"https://a.test","target":{"role":"textbox","name":"Name"},"params":{"key":"Enter"}}"#;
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
fn no_later_page_is_quoted_once_a_secret_was_typed() {
    let mut r = Recorder::new("later", By::Person, vec![], vec![]);
    let empty = login_page("");
    r.start(&empty);
    r.person_click(&empty, Some("e3"));
    r.person_typing(&empty, Some("e3"));
    let home = snap("https://shop.test/home", vec![button("e9", "Profile")]);
    r.person_click(&home, Some("e9"));
    let profile = snap(
        "https://shop.test/profile",
        vec![heading("e10", "Balance 7431")],
    );
    let flow = r.finish(Some(&profile));
    assert!(!flow.to_jsonl().contains("7431"), "{}", flow.to_jsonl());
    assert!(flow.to_jsonl().contains("https://shop.test/profile"));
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
