mod common;

use std::time::Duration;

use common::Fixture;
use periscope_test::{SocketReport, Sockets};
use serde_json::{json, Value};

const LIMIT: Duration = Duration::from_secs(20);

const PAGE: &str = r#"<body><script>
  window.log = [];
  window.start = (type) => {
    const ws = window.ws = new WebSocket('/live', ['a', 'b']);
    ws.binaryType = type;
    ws.onopen = () => log.push('open ' + ws.protocol);
    ws.onmessage = async (e) => log.push(typeof e.data === 'string' ? e.data : [e.data.constructor.name, ...new Uint8Array(await new Response(e.data).arrayBuffer())]);
    ws.onerror = () => log.push('error');
    ws.onclose = (e) => log.push([e.code, e.reason, e.wasClean]);
  };
  window.fails = (f) => { try { f(); return 'no error' } catch (e) { return e.name } };
</script></body>"#;

async fn of_type(sockets: &mut Sockets, kind: &str) -> SocketReport {
    loop {
        let r = sockets.next(LIMIT).await.unwrap();
        if r.message["type"] == kind {
            return r;
        }
    }
}

async fn log(f: &Fixture) -> Value {
    f.page.evaluate("() => new Promise((done) => setTimeout(() => done(log), 50))", None).await.unwrap()
}

#[tokio::test]
async fn a_routed_socket_does_what_it_is_told() {
    let f = Fixture::open(PAGE).await;
    let mut sockets = f.page.route_web_sockets().await.unwrap();
    f.page.reload().await.unwrap();
    f.page.evaluate("() => start('blob')", None).await.unwrap();
    let created = of_type(&mut sockets, "created").await;
    let (doc, id) = (created.document.unwrap(), created.message["socket"].clone());
    assert!(created.message["url"].as_str().unwrap().starts_with("ws://127.0.0.1:"), "{:?}", created.message);
    assert_eq!(created.message["protocols"], json!(["a", "b"]));
    assert_eq!(f.page.evaluate("() => [ws.readyState, fails(() => ws.send('early')), fails(() => ws.close(5)), fails(() => new WebSocket('ftp://x'))]", None).await.unwrap(), json!([0, "InvalidStateError", "InvalidAccessError", "SyntaxError"]));

    let answers = [
        json!({"socket": id, "type": "open"}),
        json!({"socket": id, "type": "toPage", "text": "hé"}),
        json!({"socket": id, "type": "toPage", "base64": "AAH/"}),
    ];
    f.page.answer_sockets(doc, &answers).await.unwrap();
    assert_eq!(log(&f).await, json!(["open a", "hé", ["Blob", 0, 1, 255]]));

    f.page.evaluate("() => { ws.send(new Blob(['x'])); ws.send('after'); ws.send(12); ws.close(3000, 'done') }", None).await.unwrap();
    for want in [json!({"base64": "eA=="}), json!({"text": "after"}), json!({"text": "12"})] {
        let got = of_type(&mut sockets, "pageMessage").await.message;
        for (k, v) in want.as_object().unwrap() {
            assert_eq!(&got[k], v);
        }
    }
    let closed = of_type(&mut sockets, "pageClose").await.message;
    assert_eq!((&closed["code"], &closed["reason"]), (&json!(3000), &json!("done")));
    f.page.answer_sockets(doc, &[json!({"socket": id, "type": "closePage", "code": 3000, "reason": "done"})]).await.unwrap();
    assert_eq!(log(&f).await[3], json!([3000, "done", true]));

    f.page.reload().await.unwrap();
    assert_eq!(of_type(&mut sockets, "gone").await.message, json!({"type": "gone"}));
}

#[tokio::test]
async fn a_socket_passed_through_fails_as_a_real_one() {
    let f = Fixture::open(PAGE).await;
    let mut sockets = f.page.route_web_sockets().await.unwrap();
    // The document that is open is covered too.
    f.page.evaluate("() => start('arraybuffer')", None).await.unwrap();
    let created = of_type(&mut sockets, "created").await;
    f.page.answer_sockets(created.document.unwrap(), &[json!({"socket": created.message["socket"], "type": "passthrough"})]).await.unwrap();
    let wait = "() => new Promise((done) => { const t = setInterval(() => { if (log.length > 1) { clearInterval(t); done(log) } }, 20) })";
    assert_eq!(f.page.evaluate(wait, None).await.unwrap(), json!(["error", [1006, "", false]]));
}
