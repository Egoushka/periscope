# Periscope Test: the library

`crates/periscope-test` is a Playwright-style test library on `periscope-driver`. Chromium over CDP only; the driver seam is where Firefox follows. `crates/periscope-engines` finds, starts and stops the browser.

There are no built-in timing constants. Every wait is bounded by a `Timeouts` the caller passes; a per-call limit overrides it (`Locator::with_timeout`, `Expect::timeout`, `timeoutMs` on the wire). Waiting never sleeps: the page script re-checks on animation frames, DOM mutations and visibility changes, and Rust holds the deadline and cancels the script when it passes.

```rust
let timeouts = Timeouts { launch, navigation, action, expect }; // no Default
let browser = Browser::launch(LaunchOptions::new(timeouts)).await?;
let page = browser.new_context().await?.new_page().await?;
page.goto("http://127.0.0.1:8080/").await?;
page.get_by_role("button", RoleOptions::named("Save")).click().await?;
expect(&page.locator("#status")).to_have_text("saved").await?;
```

## Actionability

An action waits, in this order, for: attached (exactly one element), scrolled into view, visible, stable (same box on three consecutive animation frames), enabled, editable (fill only), and receiving events (the point it will click is not covered; the timeout names the covering element). `Last check:` in a timeout message is the reason the last attempt failed. A locator that matches several elements fails at once with the count and tags, never waits.

## Locators

A locator is a page plus a list of steps, resolved afresh on every attempt, so it never goes stale. Open shadow roots are searched.

| Call | Finds |
| --- | --- |
| `page.locator(css)` | CSS selector (also inside open shadow roots) |
| `get_by_role(role, RoleOptions)` | ARIA role (explicit or implied), `name`, `level`, `checked`, `disabled`, `expanded`, `pressed`, `selected`, `include_hidden`; hidden elements are left out unless asked |
| `get_by_text(text)` / `_matching(TextMatch)` | the deepest element whose readable text matches; script and style text is ignored |
| `get_by_label(text)` / `_matching` | form control named by `<label>`, `aria-label` or `aria-labelledby` |
| `get_by_placeholder(text)` / `_matching` | by `placeholder` |
| `get_by_test_id(id)` | by `data-testid`, or the attribute set in `LaunchOptions::test_id_attribute` |
| `locator.locator(css)`, `get_by_*` | narrows inside the parent |
| `filter_has_text`, `filter_has_text_matching`, `filter_has_not_text` | keeps or drops by text |
| `first()`, `last()`, `nth(i)` | by position; negative `i` counts from the end |

`get_by_*` with a `&str` matches by part and ignores case (Playwright's default). A `TextMatch` is `exact`, `contains` or `regex(pattern, flags)`, with `ignoring_case()`; a bare `&str` given to an `expect` is an exact match.

## Page, context, browser

| Call | Waits for | Returns |
| --- | --- | --- |
| `Browser::launch(LaunchOptions)` | the DevTools endpoint (`timeouts.launch`) | `Browser`; fails with kind `browser` listing where it looked when no Chromium exists |
| `Browser::connect(endpoint, timeouts, test_id_attribute)` | the connection | `Browser` |
| `browser.new_context()` | | `Context` with its own cookies and storage |
| `browser.close()` | the process to exit | `()`; no process or profile directory is left |
| `context.new_page()` / `cookies()` / `close()` | | `Page` / `Vec<Cookie>` / `()` |
| `page.goto(url)` | load (`timeouts.navigation`) | `()`; failure is kind `navigation` and names the URL |
| `page.url()` / `title()` | | `String` |
| `page.evaluate(function, arg)` | the returned promise | JSON value; `function` is source such as `(a) => a.x`; a page error keeps its own message (kind `script`) |
| `page.screenshot()` | | PNG bytes of the viewport |

## Locator calls

| Call | What it waits for | Returns |
| --- | --- | --- |
| `click()` | attached, visible, stable, enabled, receives events | `()` |
| `click_with(&ClickOptions)` / `dblclick()` | as `click` | `()`; button, click count, hold delay, position, modifiers; `force` skips the checks, `trial` skips the press |
| `tap()` | as `click` | `()`; touch events; kind `invalid` unless touch is on (`hasTouch`) |
| `hover()` | attached, visible, stable, receives events | `()` |
| `fill(text)` | attached, visible, stable, enabled, editable | `()`; replaces content; works on inputs, textareas and contenteditable; other elements fail with kind `invalid` |
| `type_text(text)` | attached, visible, enabled | `()`; one key per letter or digit, inserted text for the rest |
| `press(key)` | attached, visible, enabled | `()`; `Enter`, `Tab`, `Control+a` and so on |
| `check()` / `uncheck()` / `set_checked(b)` | as `click` | `()`; clicks only when the state differs |
| `select_option(&[values])` | attached, visible, enabled, and the options to exist | the selected values; matches value or label |
| `text_content()` | attached | `Option<String>` |
| `inner_text()` | attached | `String` |
| `get_attribute(name)` | attached | `Option<String>` |
| `input_value()` | attached | `String` |
| `is_checked()` | attached | `bool` |
| `is_enabled()` / `is_disabled()` / `is_editable()` | attached | `bool` |
| `inner_html()` | attached | `String` |
| `blur()` / `dispatch_event(type, init)` | attached | `()` |
| `select_text()` | attached, visible | `()`; focuses the element or its editable root |
| `is_visible()` | nothing | `bool`; `false` when missing |
| `count()` | nothing | number of matches |
| `evaluate(function, arg)` | attached | JSON; the function receives the element first |
| `screenshot()` | attached, visible, stable | PNG bytes of the element |
| `wait_for(WaitState)` | `attached`, `detached`, `visible` or `hidden` | `()` |

## Assertions

`expect(&locator)` and `expect_page(&page)` give builders with `.not()` and `.timeout(d)`. Each retries until it holds or `timeouts.expect` passes. A missing element fails a positive assertion, satisfies a negated one, and satisfies `to_be_hidden`.

| Call | Holds when |
| --- | --- |
| `to_be_visible` / `to_be_hidden` | visible / not visible or absent |
| `to_be_enabled` / `to_be_disabled` | not disabled / disabled |
| `to_be_editable` | enabled and not read-only |
| `to_be_checked` | checked |
| `to_have_text(m)` | text, whitespace collapsed, matches |
| `to_contain_text(s)` | text contains `s` |
| `to_have_value(m)` | form value matches |
| `to_have_count(n)` | the locator matches `n` elements |
| `to_have_attribute(name, m)` | attribute matches |
| `to_have_url(m)` / `to_have_title(m)` (page) | URL / title matches |

A failure reads:

```
expect(locator("#stay")).to_have_text: Timeout 400ms exceeded.
Locator: locator("#stay")
Expected: "changing"
Received: "steady"
```

## Messages for the TypeScript client

Everything crosses as plain JSON. `periscope_test::rpc::Server::handle(Value) -> Value` answers one message and never panics on a bad one.

Request: `{ "id": 7, "method": "locator.click", "params": { "locator": "l3", "timeoutMs": 2000 } }`

Response: `{ "id": 7, "result": { ... } }` or `{ "id": 7, "error": { "kind": "timeout", "message": "..." } }`

Ids: contexts `c<n>`, pages `p<n>`, locators `l<n>` from one counter. A locator is a handle on a chain of steps and holds no element, so `handle.release { id }` only frees the table entry. `timeoutMs` and `not` are optional on any locator or expect call.

Error kinds: `timeout`, `strictness`, `assertion`, `script`, `navigation`, `browser`, `closed`, `invalid`, `unsupported`.

Timeouts on the wire: `{ "launchMs": n, "navigationMs": n, "actionMs": n, "expectMs": n }`, all required.

A `TextMatch` is `{ "kind": "exact" | "contains" | "regex", "value": "...", "ignoreCase": false, "flags": "" }`. Where `expected` is a text, a bare string means exact.

A step is tagged by `kind`: `css {selector}`, `role {role, name?, level?, checked?, disabled?, expanded?, pressed?, selected?, includeHidden?}`, `text {text}`, `label {text}`, `placeholder {text}`, `testId {id}`, `hasText {text, negate?}`, `nth {index}`.

| Method | Params | Result |
| --- | --- | --- |
| `browser.launch` | `timeouts`, `testIdAttribute?`, `bin?`, `args?` | `{version}` |
| `browser.connect` | `endpoint`, `timeouts`, `testIdAttribute?` | `{version}` |
| `browser.close` | | `{}` |
| `context.new` | | `{context}` |
| `context.grantPermissions` | `context`, `permissions` | `{}` (Playwright names mapped to Chromium permissions) |
| `context.cookies` / `context.close` | `context` | `{cookies}` / `{}` |
| `request.new` | `context?` | `{request}`; a fresh jar optionally linked to a browser context |
| `request.fetch` | `request`, `url`, `method?`, `headers?`, `body?`/`bodyBase64?`, `timeoutMs?`, `maxRedirects?` | `{url,status,statusText,ok,headers,bodyBase64,bytes,trace}`; `headers` omits `Set-Cookie`, `trace` is scrubbed request metadata |
| `request.dispose` | `request` | `{}` |
| `page.new` | `context` | `{page}` |
| `page.close` | `page` | `{}` |
| `page.goto` | `page`, `url` | `{response}` |
| `page.url` / `page.title` | `page` | `{url}` / `{title}` |
| `page.evaluate` | `page`, `function`, `arg?`; `expression: true` runs `function` as source | `{value}` |
| `page.responseBody` | `page`, `requestId` | `{body, base64Encoded}` |
| `page.screenshot` | `page` | `{base64}` |
| `page.waitForLoadState` | `page`, `state`, `timeoutMs?` | `{}` |
| `page.reload`, `page.setViewport`, `page.setColorScheme` | `page`, ... (`setViewport` accepts `width`, `height`, `deviceScaleFactor?`, `mobile?`, `screenWidth?`, `screenHeight?`) | `{}` |
| `page.setUserAgent`, `page.setTouch` | `page`, `userAgent` / `enabled` | `{}` |
| `page.setReducedMotion` | `page`, `value` (`reduce`/`no-preference`) | `{}` |
| `page.setJavaScriptEnabled` | `page`, `enabled` | `{}` |
| `page.setExtraHeaders` | `page`, `headers` | `{}` |
| `page.setOffline` | `page`, `offline` | `{}` |
| `page.mouseMove`, `page.mouseDown`, `page.mouseUp`, `page.mouseWheel` | `page`, coordinates/button/deltas | `{}` |
| `page.listen` | `page`, `kind` (`console`, `pageerror`, `request`, `route`, `response`, `requestfinished`, `requestfailed`) | `{}` |
| `page.routePatterns` / `page.routeAnswer` | `page`, patterns / request answer | `{}` |
| `locator.create` | `parent` (a page or locator id), `step` | `{locator}` |
| `locator.describe` | `locator` | `{description}` |
| `handle.release` | `id` | `{}` |
| `locator.click`, `hover`, `check`, `uncheck` | `locator`, `timeoutMs?` | `{}` |
| `locator.fill`, `type` | `locator`, `text` | `{}` |
| `locator.press` | `locator`, `key` | `{}` |
| `locator.setChecked` | `locator`, `checked` | `{}` |
| `locator.selectOption` | `locator`, `values` | `{values}` |
| `locator.textContent`, `innerText`, `inputValue`, `isVisible`, `isChecked`, `count` | `locator` | `{value}` |
| `locator.getAttribute` | `locator`, `name` | `{value}` |
| `locator.evaluate` | `locator`, `function`, `arg?` | `{value}` |
| `locator.screenshot` | `locator` | `{base64}` |
| `locator.waitFor` | `locator`, `state` | `{}` |
| `expect.toBeVisible`, `toBeHidden`, `toBeEnabled`, `toBeDisabled`, `toBeEditable`, `toBeChecked` | `locator`, `not?`, `timeoutMs?` | `{}` |
| `expect.toHaveText`, `toHaveValue` | `locator`, `expected`, `not?`, `timeoutMs?` | `{}` |
| `expect.toContainText` | `locator`, `expected` (string), `not?`, `timeoutMs?` | `{}` |
| `expect.toHaveCount` | `locator`, `expected` (number), `not?`, `timeoutMs?` | `{}` |
| `expect.toHaveAttribute` | `locator`, `name`, `expected`, `not?`, `timeoutMs?` | `{}` |
| `expect.toHaveUrl`, `toHaveTitle` | `page`, `expected`, `not?`, `timeoutMs?` | `{}` |

## Limits

- Chromium over CDP only. Firefox is not built.
- No frame or iframe locators.
- No list form of `to_have_text` (one element per assertion).
- An action does not wait for a navigation it started; follow it with an `expect` or `wait_for`.
- A scroll into view uses one alignment (centre).
- No `page.routeWebSocket`, `page.clock`, `frameLocator`, `setInputFiles`, `dragTo`, or `waitForEvent` for a popup, download or file chooser.
- `Page::evaluate` takes the source of a function, not a closure.
- `Locator::evaluate` on an element removed between the lookup and the call fails with kind `script`.
- The engine's clipboard is shared, so copy, cut and paste chords are dropped by the driver.

## Locator engine

One file, `crates/periscope-test/js/engine.js`, is injected once per document (as an init script, and again if a call finds it missing). It takes the driver's `walker.js` for role and accessible-name computation (`S.roleOf`, `S.nameOf`), so a role locator and the agent's snapshot agree on what a thing is called.

## `@periscope/test`: the TypeScript package

`ts/` is the Node-side surface for existing `@playwright/test` specs, plus the library binding.
It runs on Node's built-in TypeScript stripping (no build step). `ts/src/hooks.ts` registers
resolve hooks that map `@playwright/test` and `@periscope/test` to the package and resolve
extensionless relative TypeScript imports the way the suites' bundler/tsconfig do.

- `test`, `expect` (with `.not`, `.timeout`, `.soft`, `.poll`, `.resolves`, `.rejects`,
  Playwright matcher names, and asymmetric matchers `expect.any/anything/objectContaining/
  arrayContaining/stringContaining/stringMatching/closeTo`, including inside `toEqual` and
  `toContain`), `test.describe/beforeEach/afterEach/beforeAll/afterAll/use/skip/only/fixme/
  slow/step`, `test.describe.configure`, and `devices` presets. `beforeAll`/`afterAll` run
  once per worker for each suite that has tests. `test.use()` sets defaults for live and
  newly created pages; `test.info()` exposes `project.name`, `outputPath()` and `attach()`.
- `Page`, `Locator`, `Context`, `Request`, `Response`, `Route`, `Dialog`, keyboard, mouse
  (including `down`/`up` and stepped `move`), screenshots, navigation, `evaluate`,
  `waitForFunction/URL/Response/Request`, `waitForLoadState`, events (`page.on('request'|
  'response'|'requestfinished'|'requestfailed'|'console'|'pageerror'|'dialog'|
  'framenavigated'|'load')`), `Response.body/text/json`, `page.route/unroute`,
  `addInitScript`, `context.cookies`, `context.setOffline`, `context.grantPermissions`
  (via `newContext({ permissions })`), `context.newPage`, `page.setViewportSize`,
  `emulateMedia`/`setColorScheme`/`setReducedMotion`, `extraHTTPHeaders`, `AxeBuilder`
  (also exported as `@periscope/test/axe`), and legacy element aliases such as
  `page.click/fill/check/inputValue/selectOption/waitForSelector` and
  `locator.allTextContents/allInnerTexts`.
- `browser.newContext(options)` honors `viewport`, `deviceScaleFactor`, `isMobile`,
  `hasTouch`, `userAgent`, `screen`, `colorScheme`, `reducedMotion`, `javaScriptEnabled`,
  `permissions`, `extraHTTPHeaders` and `offline` for each page it creates. Options left out
  come from the config and `test.use()`, as in Playwright. `devices`
  exports `Desktop Chrome`, `Pixel 5`, `Pixel 7` and `iPhone 12` presets.
- `chromium.launch()` / `chromium.executablePath()` for scripts that use Playwright as a
  library (`T8`), and
  `request.newContext(options)` plus the `request` fixture (`APIRequestContext`:
  `fetch/get/post/put/patch/delete/head`, `dispose`; `APIResponse`: `status`, `statusText`,
  `ok`, `url`, `headers`, `headersArray`, `body`, `text`, `json`, `dispose`; `expect(response)
  .toBeOK()`). Relative URLs resolve against `baseURL`; `params`, `headers`, `data`, `json`,
  `form`, `timeout`, `maxRedirects` and `failOnStatusCode` are supported. The request kernel
  handles the call with the fixture's cookie jar and `Auto` extraction; its `Set-Cookie`
  headers stay in the jar (never in `APIResponse.headers()`) and sync into a linked browser
  context, while the context's browser cookies merge into the jar before each call. A test
  that only destructures `request` never launches Chromium.
- Each test in a Node worker gets a request jar; tests using `page`/`context` also get a fresh
  `BrowserContext` and `Page` from the worker's `periscope-test serve` child. Browser launch
  and context/page creation happen only when a test body or hook asks for those fixtures.
  A test timeout rejects the body and closes its context and request handle. Hooks run in
  Playwright order (`beforeEach`, `test`, `afterEach`).
- When trace is enabled (`test.use({ trace })`, config `use.trace`, or config `trace`, including
  `retain-on-failure`), request events are written as JSON lines to
  `test-results/<sanitized-file>-<index>/trace.jsonl` (or under `outputDir`): `{type:"request",
  method, url, status, durationMs, bytes, tokens, fromCache}`. `url` is audit-scrubbed
  (origin and redacted path, no query/fragment secrets) and `tokens` is the bytes/4 estimate;
  headers and bodies are never written. Trace events are also included on the worker result
  and passed through by the JSON reporter.

## Runner: `periscope-test run`

`periscope-test run [filters...] [--config path] [--workers N] [--reporter list|json]`

- Finds `playwright.config.{ts,mts,mjs,cjs,js}` in the cwd or `--config`; loads it with Node
  (`worker.ts config`) so TypeScript/ESM configs work. Reads `testDir`, `projects` (`use`),
  `use`, `webServer` (`command`, `url`, `reuseExistingServer`, `timeout`), `globalSetup`,
  `testIgnore`, `workers`, `retries`, `timeout`, `expect.timeout`.
- Discovers `*.spec.{ts,tsx,js,mjs}` and `*.test.{ts,tsx,js,mjs}` under `testDir`, skipping
  `node_modules`, `.git`, `dist`, `build`, `.vite`.
- Starts `webServer` in its own process group (stdout/stderr to `/dev/null`), waits for its
  URL, reuses it when `reuseExistingServer` is true and the URL answers, and kills the whole
  group on exit so no preview/browser process is left behind.
- Worker count precedence: `--workers N`, then config `workers`, then `PERISCOPE_WORKERS`, then
  half the logical cores (1–12, so a 24-core box uses 12 by default).
- Spawns up to the worker count Node workers running `ts/src/worker.ts`; each worker spawns one
  `periscope-test serve` child (stdin/stdout JSON lines) that owns the request kernel and
  browser; Chromium starts only when a test or hook uses `page`/`context`. The runner
  asks each worker for its test list, then dispatches tests across the pool, applies
  `retries`, and reports in list format or the JSON shape `{durationMs, passed, failed,
  skipped, results:[{file, project, title, titlePath, status, durationMs, error, trace?,
  traceFile?}]}`.
  Positional filters are case-insensitive substrings matched against the full title path.
- Exit code is `0` when no test failed, `1` when tests failed, `2` for usage/setup errors.
  `--reporter json` writes only JSON to stdout (progress goes to stderr).
- `PERISCOPE_TEST_PACKAGE` overrides the `ts/` package location; `NODE` overrides the Node
  binary.
- `trace` config/use enables request trace files (`trace.jsonl` with scrubbed URLs and token
  counts); suite screenshots, actions and full trace format (T4) remain future work.
- Limits today: no full trace format/checker (T4), no sharding, no JUnit, no `--project`
  filter, no `--grep` flag (use a title substring positional filter), and `--last-failed`/UI
  mode are not built.

## Bench: `periscope-test bench`

`periscope-test bench --against playwright <suite> [--runs N] [--workers N] [--name S]
[--config path] [--out file]`

- Runs `<suite>` with `periscope-test run --config ... --reporter json` and with
  `node_modules/.bin/playwright test --reporter=json`, alternating tool order each round,
  same count of runs each.
- Measures wall time (spawn → exit), peak process-tree RSS sampled every 100 ms from `/proc`,
  and `/proc/loadavg` before and after each run.
- Pairs cases by `file :: project :: full title path`; computes median/min–max wall and RSS,
  flake rate (cases that passed at least once and failed at least once across runs, skipped
  cases excluded) and stable failures per tool.
- Writes `docs/measurements/<date>-<suite>.md` (or `--out`); `--name` overrides the suite
  name in the filename. Only `--against playwright` is supported today.

## The npm package

`ts/` is `@periscope/test`: `npm run build` writes JavaScript and types to `ts/dist`, and only that is packed. It is not published yet (`"private": true`).

`periscope-test run` picks the package in this order: `PERISCOPE_TEST_PACKAGE`, the nearest `node_modules/@periscope/test` above the config, the checkout the binary was built from. A checkout runs its sources, a published package its build, because Node does not strip types under `node_modules`.

Node 22.18 or 23.6 and later: earlier versions do not run a TypeScript spec without a flag.

`npm test` in `ts/` needs a built runner (`cargo build -p periscope-test`, or `PERISCOPE_TEST_BIN`) and Linux: it reads `/proc` to check that no process outlives a run.
