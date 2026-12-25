//! `screenshot_devices` against a page that lays itself out by screen.

use base64::Engine as _;
use periscope_e2e::{on_each_engine, Rig};
use rmcp::model::CallToolRequestParams;
use serde_json::json;

on_each_engine!(four_devices);

async fn pictures(rig: &Rig, id: &str) -> (bool, Vec<u32>, String) {
    let args = json!({"session": id});
    let params = CallToolRequestParams::new("screenshot_devices").with_arguments(args.as_object().cloned().unwrap_or_default());
    let out = serde_json::to_value(rig.client().call_tool(params).await.expect("the call reaches /mcp")).expect("tool result is JSON");
    let items = out["content"].as_array().cloned().unwrap_or_default();
    // A PNG states its width in bytes 16..20.
    let widths = items
        .iter()
        .filter(|c| c["type"] == "image")
        .map(|c| base64::engine::general_purpose::STANDARD.decode(c["data"].as_str().expect("image data")).expect("base64"))
        .map(|png| u32::from_be_bytes(png[16..20].try_into().expect("a PNG header")))
        .collect();
    let text = items.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
    (out["isError"].as_bool().unwrap_or(false), widths, text)
}

/// Chromium pictures four screens, each set up before the page loads, and leaves the session's page alone;
/// the other engines refuse. A filled secret on the page withholds every picture.
async fn four_devices(engine: &str) {
    let rig = Rig::start(engine).await;
    let id = rig.open("read").await;
    rig.navigate(&id, "/device.html").await;
    let (is_error, widths, text) = pictures(&rig, &id).await;
    if engine != "chromium" {
        assert!(is_error && widths.is_empty() && text.contains("chromium"), "[{engine}] not refused clearly: {text}");
        rig.close(&id).await;
        return;
    }
    assert!(!is_error, "[{engine}] {text}");
    assert_eq!(widths, [390, 820, 1366, 1920], "[{engine}] {text}");
    let seen: Vec<String> = rig.fixture.submissions().iter().map(|s| ["w", "s", "t", "m"].map(|k| s.get(k).map(String::as_str).unwrap_or("?")).join(" ")).collect();
    for screen in ["390 3 1 1", "820 2 1 0", "1366 1 0 0", "1920 1 0 0"] {
        assert!(seen.iter().any(|s| s == screen), "[{engine}] no page loaded as {screen}: {seen:?}");
    }
    // The session's own page was loaded once: picturing it did not reload or resize it.
    assert_eq!(seen.len(), 5, "[{engine}] {seen:?}");
    let snap = rig.snapshot_full(&id).await;
    assert!(snap.contains("Side menu"), "[{engine}] the session's page lost its own layout:\n{snap}");

    rig.navigate(&id, "/device.html?filled").await;
    let (_, widths, text) = pictures(&rig, &id).await;
    assert!(widths.is_empty(), "[{engine}] a page with a filled password was pictured: {text}");
    assert!(!text.contains("fixture-value"), "[{engine}] {text}");
    rig.close(&id).await;
}
