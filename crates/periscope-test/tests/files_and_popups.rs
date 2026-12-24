mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::{Fixture, Reply, Site};
use periscope_test::{expect, ErrorKind, InputFile, LoadState};
use serde_json::json;

const LIMIT: Duration = Duration::from_secs(20);

const FORM: &str = r#"<body>
<input id="one" type="file"><label id="lab" for="many">Pick</label><input id="many" type="file" multiple style="display:none">
<input id="dir" type="file" webkitdirectory><input id="plain"><button id="open" onclick="document.getElementById('many').click()">Open</button>
<iframe id="f" srcdoc="<input type=file>"></iframe>
<script>
  window.log = [];
  for (const i of document.querySelectorAll('input')) for (const t of ['input', 'change'])
    i.addEventListener(t, async (e) => { log.push([i.id, t, Array.from(i.files || [], (f) => f.webkitRelativePath || f.name).sort().join()]) });
  window.read = async (id) => { const out = []; for (const f of document.getElementById(id).files) out.push([f.name, f.type, await f.text()]); return out };
</script></body>"#;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("periscope-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn file(&self, name: &str, text: &str) -> InputFile {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        InputFile::Path(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn content(name: &str, bytes: &[u8]) -> InputFile {
    InputFile::Content { name: name.into(), mime_type: "text/plain".into(), bytes: bytes.to_vec() }
}

/// The browser lists a directory after it has answered the call that sets it.
#[tokio::test]
async fn a_directory_is_on_the_input_when_the_call_returns() {
    let f = Fixture::open(FORM).await;
    let d = Dir::new("many");
    for i in 0..400 {
        d.file(&format!("{i}.txt"), "x");
    }
    f.page.locator("#dir").set_input_files(&[InputFile::Path(d.0.clone())]).await.unwrap();
    assert_eq!(f.page.evaluate("() => document.getElementById('dir').files.length", None).await.unwrap(), json!(400));

    let empty = Dir::new("empty");
    f.page.locator("#dir").set_input_files(&[InputFile::Path(empty.0.clone())]).await.unwrap();
    assert_eq!(f.page.evaluate("() => document.getElementById('dir').files.length", None).await.unwrap(), json!(0));
}

#[tokio::test]
async fn files_are_set_from_paths_and_from_content() {
    let f = Fixture::open(FORM).await;
    let d = Dir::new("set");
    let (a, b) = (d.file("a.txt", "AA"), d.file("b.txt", "BB"));
    let log = || f.page.evaluate("() => log.splice(0)", None);

    f.page.locator("#one").set_input_files(&[a.clone()]).await.unwrap();
    assert_eq!(f.page.evaluate("() => read('one')", None).await.unwrap(), json!([["a.txt", "text/plain", "AA"]]));
    assert_eq!(log().await.unwrap(), json!([["one", "input", "a.txt"], ["one", "change", "a.txt"]]), "each event once");

    f.page.locator("#one").set_input_files(&[content("c.txt", "ÿ\0c".as_bytes())]).await.unwrap();
    assert_eq!(f.page.evaluate("() => read('one')", None).await.unwrap(), json!([["c.txt", "text/plain", "ÿ\0c"]]));
    assert_eq!(log().await.unwrap(), json!([["one", "input", "c.txt"], ["one", "change", "c.txt"]]));

    f.page.locator("#one").set_input_files(&[]).await.unwrap();
    assert_eq!(f.page.evaluate("() => read('one')", None).await.unwrap(), json!([]));
    log().await.unwrap();

    // A hidden input behind its label.
    f.page.locator("#lab").set_input_files(&[a.clone(), b.clone()]).await.unwrap();
    assert_eq!(log().await.unwrap(), json!([["many", "input", "a.txt,b.txt"], ["many", "change", "a.txt,b.txt"]]));

    let inside = f.page.frame_locator("#f").locator("input");
    inside.set_input_files(&[b.clone()]).await.unwrap();
    assert_eq!(inside.evaluate("async (el) => el.files[0].name + await el.files[0].text()", None).await.unwrap(), json!("b.txtBB"));

    f.page.locator("#dir").set_input_files(&[InputFile::Path(d.0.clone())]).await.unwrap();
    let base = d.0.file_name().unwrap().to_str().unwrap();
    assert_eq!(log().await.unwrap()[0], json!(["dir", "input", format!("{base}/a.txt,{base}/b.txt")]));

    for (target, files, why) in [
        ("#one", vec![a.clone(), b.clone()], "takes one file"),
        ("#many", vec![a.clone(), content("x", b"")], "cannot be mixed"),
        ("#one", vec![InputFile::Path(d.0.clone())], "needs an input with webkitdirectory"),
        ("#dir", vec![a.clone()], "takes the path of a directory"),
        ("#one", vec![InputFile::Path(d.0.join("none"))], "No such file"),
        ("#plain", vec![a.clone()], "not an <input type=\"file\">"),
    ] {
        let e = f.page.locator(target).set_input_files(&files).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
        assert!(e.message.contains(why), "{e}");
    }
}

#[tokio::test]
async fn a_click_that_opens_a_file_chooser_hands_it_over() {
    let f = Fixture::open(FORM).await;
    let d = Dir::new("chooser");
    let mut choosers = f.page.file_choosers().await.unwrap();
    f.page.locator("#open").click().await.unwrap();
    let chooser = choosers.next(LIMIT).await.unwrap();
    assert!(chooser.is_multiple());
    chooser.set_files(&[d.file("p.txt", "P"), d.file("q.txt", "Q")]).await.unwrap();
    assert_eq!(f.page.evaluate("() => read('many')", None).await.unwrap(), json!([["p.txt", "text/plain", "P"], ["q.txt", "text/plain", "Q"]]));

    f.page.locator("#one").click().await.unwrap();
    let chooser = choosers.next(LIMIT).await.unwrap();
    assert!(!chooser.is_multiple());
    let e = chooser.set_files(&[content("1", b""), content("2", b"")]).await.unwrap_err();
    assert!(e.message.contains("takes one file"), "{e}");
    let e = choosers.next(Duration::from_millis(200)).await.err().unwrap();
    assert_eq!(e.kind, ErrorKind::Timeout, "{e}");
}

async fn site() -> Fixture {
    Fixture::with(
        Site::serve(|r| match r.path.as_str() {
            "/" => Reply::html(
                r#"<a id="dl" href="/file">file</a><a id="blob" download="note.txt">blob</a><a id="slow" href="/never">never</a>
                <button id="pop" onclick="window.child = window.open('/child')">pop</button><a id="blank" target="_blank" href="/child">blank</a>
                <button id="empty" onclick="window.open('').document.body.textContent = 'written'">empty</button>
                <script>document.getElementById('blob').href = URL.createObjectURL(new Blob(['from a blob']))</script>"#,
            ),
            "/file" => Reply::html("the file").header("content-disposition", "attachment; filename=\"a report.txt\""),
            "/child" => Reply::html("<title>Child</title><button onclick=\"this.textContent='hit'\">b</button><script>window.early = !!window.__periscopeTest</script>"),
            _ => Reply::not_found(),
        })
        .await,
    )
    .await
}

#[tokio::test]
async fn a_download_is_saved_and_goes_with_its_context() {
    let f = site().await;
    let d = Dir::new("downloads");
    let mut downloads = f.page.downloads().await.unwrap();
    f.page.locator("#dl").click().await.unwrap();
    let one = downloads.next(LIMIT).await.unwrap();
    assert_eq!(one.suggested_filename(), "a report.txt");
    assert!(one.url().ends_with("/file"), "{}", one.url());
    let path = one.path().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "the file");
    assert_eq!(one.failure().await.unwrap(), None);
    let to = d.0.join("made/on the way/kept.txt");
    one.save_as(&to).await.unwrap();

    f.page.locator("#blob").click().await.unwrap();
    let two = downloads.next(LIMIT).await.unwrap();
    assert_eq!(two.suggested_filename(), "note.txt");
    assert_eq!(std::fs::read_to_string(two.path().await.unwrap()).unwrap(), "from a blob");

    f.context.close().await.unwrap();
    assert!(!path.exists() && !path.parent().unwrap().exists(), "the context's downloads are gone");
    assert_eq!(std::fs::read_to_string(to).unwrap(), "the file");
}

#[tokio::test]
async fn a_popup_is_a_page_ready_from_its_first_script() {
    let f = site().await;
    let mut popups = f.page.popups().await.unwrap();
    let mut all = f.context.popups().await.unwrap();
    for id in ["#pop", "#blank"] {
        f.page.locator(id).click().await.unwrap();
        let p = popups.next(LIMIT).await.unwrap();
        assert!(p.url().await.unwrap().ends_with("/child"));
        p.wait_for_load_state(LoadState::Load, None).await.unwrap();
        assert_eq!(p.title().await.unwrap(), "Child");
        assert_eq!(p.evaluate("() => window.early", None).await.unwrap(), json!(true), "{id}: init scripts ran first");
        p.locator("button").click().await.unwrap();
        expect(&p.locator("button")).to_have_text("hit").await.unwrap();
        assert_eq!(all.next(LIMIT).await.unwrap().id(), p.id());
        p.close().await.unwrap();
    }
    f.page.locator("#empty").click().await.unwrap();
    let p = popups.next(LIMIT).await.unwrap();
    expect(&p.locator("body")).to_have_text("written").await.unwrap();
    // Pages the test opens itself are not popups, and are not held up.
    let own = f.context.new_page().await.unwrap();
    own.goto(&f.site.url("/child")).await.unwrap();
    assert_eq!(popups.next(Duration::from_millis(200)).await.err().unwrap().kind, ErrorKind::Timeout);
}
