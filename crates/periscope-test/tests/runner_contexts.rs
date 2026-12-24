//! Contexts a spec opens itself with `browser.newContext()`, checked through `periscope-test run`.

use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn contexts_a_spec_opens_take_its_options_and_run_service_workers() {
    let dir = std::env::temp_dir().join(format!("periscope-runner-contexts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let config = dir.join("playwright.config.mjs");
    std::fs::write(
        &config,
        r#"export default { testDir: ".", timeout: 30000, workers: 1, use: { colorScheme: "dark" }, projects: [{ name: "p", use: {} }] };"#,
    )
    .expect("write config");
    std::fs::write(
        dir.join("contexts.spec.ts"),
        r#"import { createServer } from "node:http";
import { expect, test } from "@playwright/test";

test.use({ viewport: { width: 1011, height: 612 } });

const seen = (page) => page.evaluate(() => [innerWidth, innerHeight, matchMedia("(prefers-color-scheme: dark)").matches]);

test("options reach a context the test opens", async ({ browser }) => {
  const plain = await browser.newContext();
  expect(await seen(await plain.newPage())).toEqual([1011, 612, true]);
  const own = await browser.newContext({ viewport: { width: 700, height: 500 } });
  expect(await seen(await own.newPage())).toEqual([700, 500, true]);
});

test("a service worker becomes ready and controls the page after a reload", async ({ browser }) => {
  const server = createServer((req, res) => {
    const script = req.url === "/sw.js";
    res.writeHead(200, { "content-type": script ? "text/javascript" : "text/html" });
    res.end(script
      ? `addEventListener("install", (e) => e.waitUntil(skipWaiting())); addEventListener("activate", (e) => e.waitUntil(clients.claim()));`
      : `<script>addEventListener("load", () => navigator.serviceWorker.register("/sw.js"))</script>`);
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", () => r()));
  try {
    const context = await browser.newContext({ baseURL: `http://127.0.0.1:${(server.address() as any).port}` });
    const page = await context.newPage();
    await page.goto("/");
    await page.evaluate(() => navigator.serviceWorker.ready.then(() => undefined));
    await page.reload();
    expect(await page.evaluate(() => navigator.serviceWorker.controller !== null)).toBe(true);
  } finally {
    server.closeAllConnections();
    server.close();
  }
});
"#,
    )
    .expect("write spec");

    let out = Command::new(env!("CARGO_BIN_EXE_periscope-test"))
        .args(["run", "--config", config.to_str().unwrap(), "--workers", "1"])
        .current_dir(&dir)
        .env("PERISCOPE_TEST_PACKAGE", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ts").canonicalize().unwrap())
        .stdin(Stdio::null())
        .output()
        .expect("run the runner");
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("2 passed"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
}
