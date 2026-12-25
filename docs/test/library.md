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

An action waits, in this order, for: attached (exactly one element), scrolled into view, visible, stable (same box on three consecutive animation frames, and no animation or transition on it or around it still waiting to start: the first frames of a new one can all show where it begins), enabled, editable (fill only), and receiving events (the point it will click is not covered; the timeout names the covering element). `Last check:` in a timeout message is the reason the last attempt failed. A locator that matches several elements fails at once with the count and tags, never waits.

`click`, `dblclick` and `tap` also check the press as it arrives: the element can move between the check and the press. A press that would land elsewhere is swallowed by the page script before the page sees it, and the action waits and presses again within its timeout, so it never reports a click that hit nothing and never clicks twice. `force` skips this.

## Locators

A locator is a page plus a list of steps, resolved afresh on every attempt, so it never goes stale. Open shadow roots are searched.

| Call | Finds |
| --- | --- |
| `page.locator(css)` | CSS selector (also inside open shadow roots), with Playwright's `:visible` anywhere except inside `:has()` |
| `get_by_role(role, RoleOptions)` | ARIA role (explicit or implied), `name`, `level`, `checked`, `disabled`, `expanded`, `pressed`, `selected`, `include_hidden`; hidden elements are left out unless asked |
| `get_by_text(text)` / `_matching(TextMatch)` | the deepest element whose readable text matches; script and style text is ignored |
| `get_by_label(text)` / `_matching` | form control named by `<label>`, `aria-label` or `aria-labelledby` |
| `get_by_placeholder(text)` / `_matching` | by `placeholder` |
| `get_by_test_id(id)` | by `data-testid`, or the attribute set in `LaunchOptions::test_id_attribute` |
| `locator.locator(css)`, `get_by_*` | narrows inside the parent |
| `filter_has_text`, `filter_has_text_matching`, `filter_has_not_text` | keeps or drops by text |
| `first()`, `last()`, `nth(i)` | by position; negative `i` counts from the end |
| `page.frame_locator(css)`, `locator.frame_locator(css)`, `locator.content_frame()` | a `FrameLocator`: its `locator` and `get_by_*` look inside that iframe |

`get_by_*` with a `&str` matches by part and ignores case (Playwright's default). A `TextMatch` is `exact`, `contains` or `regex(pattern, flags)`, with `ignoring_case()`; a bare `&str` given to an `expect` is an exact match.

A `FrameLocator` has no element of its own. The iframe is found again on every attempt, so a call waits for a frame that is still to come and goes on when the frame loads another document. An absent frame counts as no match: `to_be_hidden` holds and `count()` is 0. Same-origin, `srcdoc`, nested and cross-origin frames work; boxes and pointer input are translated to the top window. `or`, `and` and `filter` take locators of the same frame only.

## Page, context, browser

| Call | Waits for | Returns |
| --- | --- | --- |
| `Browser::launch(LaunchOptions)` | the DevTools endpoint (`timeouts.launch`) | `Browser`; fails with kind `browser` listing where it looked when no Chromium exists |
| `Browser::connect(endpoint, timeouts, test_id_attribute)` | the connection | `Browser` |
| `browser.new_context()` | | `Context` with its own cookies and storage |
| `browser.close()` | the process to exit | `()`; no process or profile directory is left |
| `context.new_page()` / `cookies()` / `close()` | | `Page` / `Vec<Cookie>` / `()` |
| `page.set_content(html, until, limit)` | the state asked for (`None` does not wait) | `()`; the page keeps its address |
| `page.dialogs()` | nothing | `Dialogs`: `next(limit)` gives a `Dialog` (`kind`, `message`, `default_value`), which waits for `page.accept_dialog(text)` or `page.dismiss_dialog()`. With nobody listening a dialog is dismissed, and `beforeunload` is accepted |
| `page.goto(url)` | load (`timeouts.navigation`) | `()`; failure is kind `navigation` and names the URL |
| `page.url()` / `title()` | | `String` |
| `page.evaluate(function, arg)` | the returned promise | JSON value; `function` is source such as `(a) => a.x`; a page error keeps its own message (kind `script`) |
| `page.screenshot()` | | PNG bytes of the viewport |
| `page.popups()` / `context.popups()` | | a queue; `next(limit)` waits for a page opened by this page / by any page of the context |
| `page.downloads()` | | a queue; `next(limit)` gives a `Download`: `url()`, `suggested_filename()`, `path()` and `failure()` (wait for the end), `save_as(path)`, `cancel()` |
| `page.clock()` | the page to be open | `Clock`; `install`, `set_fixed_time`, `set_system_time`, `run_for`, `fast_forward`, `pause_at`, `resume` set and move the page's dates and timers, also for documents loaded later; an error a callback throws during a move is the move's error |
| `page.route_web_sockets()` | the page to have the stand-in | `Sockets`; `next(limit)` gives each report of a WebSocket the page makes from then on; `page.answer_sockets(document, &[message])` says what it does |
| `page.file_choosers()` | | a queue; `next(limit)` gives a `FileChooser`: `is_multiple()`, `set_files(&[InputFile])` |

Make a queue before the click that causes the event. Downloads and file choosers are reported once something asks for them; the files of a context's downloads are deleted when it closes.

## Locator calls

| Call | What it waits for | Returns |
| --- | --- | --- |
| `click()` | attached, visible, stable, enabled, receives events | `()` |
| `click_with(&ClickOptions)` / `dblclick()` | as `click` | `()`; button, click count, hold delay, position, modifiers; `force` skips the checks, `trial` skips the press |
| `tap()` | as `click` | `()`; touch events; kind `invalid` unless touch is on (`hasTouch`) |
| `hover()` | attached, visible, stable, receives events | `()` |
| `drag_to(&target)` / `drag_to_with(&target, &DragOptions)` | source as `hover`; target visible and not covered | `()`; press, move, release; a page that starts an HTML5 drag gets `dragenter`, `dragover` and `drop`, any other gets pointer and mouse events; source and target position, `steps`, `force`, `trial` |
| `fill(text)` | attached, visible, stable, enabled, editable | `()`; replaces content; works on inputs, textareas and contenteditable; other elements fail with kind `invalid` |
| `type_text(text)` | attached, visible, enabled | `()`; one key per letter or digit, inserted text for the rest |
| `press(key)` | attached, visible, enabled | `()`; `Enter`, `Tab`, `Control+a` and so on |
| `check()` / `uncheck()` / `set_checked(b)` | as `click` | `()`; clicks only when the state differs |
| `select_option(&[values])` | attached, visible, enabled, and the options to exist | the selected values; matches value or label |
| `set_input_files(&[InputFile])` | attached | `()`; an `InputFile` is a path or content with a name and MIME type; the element is a file input or a label of one, hidden or not; an empty list clears it |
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

A step is tagged by `kind`: `css {selector}`, `role {role, name?, level?, checked?, disabled?, expanded?, pressed?, selected?, includeHidden?}`, `text {text}`, `label {text}`, `placeholder {text}`, `testId {id}`, `hasText {text, negate?}`, `nth {index}`, `frame` (the steps after it look inside the iframe the steps before it name).

| Method | Params | Result |
| --- | --- | --- |
| `browser.launch` | `timeouts`, `testIdAttribute?`, `bin?`, `args?` | `{version}` |
| `browser.connect` | `endpoint`, `timeouts`, `testIdAttribute?` | `{version}` |
| `trace.start` | `dir`, `trace?`, `screenshot?`, `attempt?`, `test: {file, title, project}` | `{file, screenshot: {passed, failed}}`; `file` is null when this attempt is not recorded |
| `trace.attach` | `name`, `contentType`, `base64` or `omitted` | `{}` |
| `trace.stop` | `status`, `error?`, `timedOut?` | `{file}`; null when it was not kept |
| `browser.close` | | `{}` |
| `context.new` | | `{context}` |
| `context.grantPermissions` | `context`, `permissions` | `{}` (Playwright names mapped to Chromium permissions) |
| `context.cookies` / `context.close` | `context` | `{cookies}` / `{}` |
| `context.listen` | `context`, `kind: "page"` | `{}`; then each page the context's pages open arrives as `{event: "context.page", context, page, opener}` and is held until `page.resume` |
| `page.resume` | `page`, `calls` (`[{method, params}]`, applied before its first request) | `{url, failed}`; `failed` has the errors of the calls |
| `download.end` / `download.cancel` | `context`, `guid` | `{path}` or `{failure}` / `{}` |
| `filechooser.setFiles` | `page`, `node`, `files` | `{}`; a file is `{path}` or `{name, mimeType, base64}` |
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
| `page.setContent` | `page`, `html`, `state` (as above, or `commit` for no wait), `timeoutMs?` | `{}` |
| `page.handleDialog` | `page`, `accept`, `promptText?` | `{}`; answers the dialog the event `page.dialog` (`type`, `message`, `defaultValue`) reported |
| `page.reload`, `page.setViewport`, `page.setColorScheme` | `page`, ... (`setViewport` accepts `width`, `height`, `deviceScaleFactor?`, `mobile?`, `screenWidth?`, `screenHeight?`) | `{}` |
| `page.setUserAgent`, `page.setTouch` | `page`, `userAgent` / `enabled` | `{}` |
| `page.setReducedMotion` | `page`, `value` (`reduce`/`no-preference`) | `{}` |
| `page.setJavaScriptEnabled` | `page`, `enabled` | `{}` |
| `page.setExtraHeaders` | `page`, `headers` | `{}` |
| `page.setOffline` | `page`, `offline` | `{}` |
| `page.mouseMove`, `page.mouseDown`, `page.mouseUp`, `page.mouseWheel` | `page`, coordinates/button/deltas | `{}` |
| `page.mouseClick` | `page`, `x`, `y`, `button`, `clickCount`, `delay` (ms held) | `{}` |
| `page.clock` | `page`, `steps`: `{type, at, value?}` with `type` `install`, `setFixedTime`, `setSystemTime`, `runFor`, `fastForward`, `pauseAt`, `resume`, `at` the real time and `value` a time or length, all in milliseconds; `past?`: the steps were taken before this page opened | `{}` |
| `page.answerSockets` | `page`, `document`, `messages`: `{socket, type}` with `type` `passthrough`, `connect`, `open`, `toPage`/`toServer` (`text` or `base64`), `closePage`/`closeServer` (`code?`, `reason?`) | `{}` |
| `page.listen` | `page`, `kind` (`console`, `pageerror`, `request`, `route`, `response`, `requestfinished`, `requestfailed`, `websocket`, `wsroute`, `navigation`, `worker`, `load`, `domcontentloaded`, `download`, `filechooser`, `dialog`) | `{}`; a page that is gone sends `page.closed` unasked |
| `page.routePatterns` / `page.routeAnswer` | `page`, patterns / request answer | `{}` |
| `locator.create` | `parent` (a page or locator id), `step` | `{locator}` |
| `locator.describe` | `locator` | `{description}` |
| `handle.release` | `id` | `{}` |
| `locator.click`, `hover`, `check`, `uncheck` | `locator`, `timeoutMs?` | `{}` |
| `locator.dragTo` | `locator`, `target` (a locator), `sourcePosition?`, `targetPosition?`, `steps?`, `force?`, `trial?`, `timeoutMs?` | `{}` |
| `locator.fill`, `type` | `locator`, `text` | `{}` |
| `locator.press` | `locator`, `key` | `{}` |
| `locator.setInputFiles` | `locator`, `files` | `{}` |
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
- In Rust there are no `Frame` objects; in TypeScript a `Frame` from `page.frames()` has only `url()`, `evaluate()` and `evaluateHandle()`, and there is no `page.frame(name)`. Use a frame locator. Init scripts do not run in a frame Chromium puts in another process, and `toBeInViewport` in such a frame does not see clipping by the page around it.
- `evaluateHandle` (page, frame, locator) returns a copy of the result, not a live handle: `jsonValue()` and `dispose()` work, `asElement()` is `null`, and it has no properties and cannot be passed back to `evaluate`.
- No list form of `to_have_text` (one element per assertion).
- An action does not wait for a navigation it started; follow it with an `expect` or `wait_for`.
- A scroll into view uses one alignment (centre).
- `page.clock` moves the page and the frames of its own origin; a cross-origin frame and workers keep real time. Moves of a page with a paused clock run the page's own callbacks, so an animation frame or timer never comes by itself there; actions and `expect` still wait in real time.
- `page.routeWebSocket` does not reach a worker's sockets, or a frame Chromium puts in another process. Two behaviours differ from Playwright: `send` on a closing or closed routed socket does nothing, as in a real browser, and an `onClose` handler is not called a second time for the close it answers. An error in a handler is printed and does not fail the test.
- `page.mouse` cannot start an HTML5 drag inside a cross-origin frame; `drag_to` can.
- A file chooser opened with `showOpenFilePicker`, or inside a frame Chromium puts in another process, is not reported. `fileChooser.element()` is an error.
- `serviceWorkers: 'block'` works by an init script, so a frame Chromium puts in another process can still register one.
- `page.goto` and `page.reload` keep the limit the run started with; `test.setTimeout` moves the test's limit and that of its actions.
- `:visible` is the only one of Playwright's own selector words; `:has-text()`, `text=` and `>>` are errors.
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
  slow/fail/step`, `test.describe.only`, `test.describe.configure`, and `devices` presets. `beforeAll`/`afterAll` run
  once per worker for each suite that has tests. `test.use()` sets defaults for live and
  newly created pages; `test.info()` exposes `project.name`, `outputPath()` and `attach()`.
- With a `test.only` or `test.describe.only` in any file, only the marked tests and the tests of
  marked groups run; a mark inside a marked group narrows that group. `test.fail(condition?,
  description?)` in a test, a group or a file, `test.fail(title, body)`, `test.fail.only` and
  `testInfo.fail()` turn the result round: the test passes when it fails and fails when it passes.
  A test that runs out of time still fails. `test.setTimeout(ms)` in a test, a group or a file, `testInfo.setTimeout`
  and `test.describe.configure({ timeout })` set the test's limit, counted from its start; 0 is no limit.
  `testInfo.retry` is the number of the attempt, from 0.
- `Page`, `Locator`, `FrameLocator`, `Context`, `Request`, `Response`, `Route`, `Download`, `FileChooser`, `Dialog`, keyboard, mouse (`move`, `down`, `up`, `click`, `dblclick`, `wheel`; `locator.page()` and the `BrowserContext` type name are there too)
  (including `down`/`up` and stepped `move`), screenshots, navigation, `evaluate`,
  `waitForFunction/URL/Response/Request`, `waitForLoadState`, events (`page.on('request'|
  'response'|'requestfinished'|'requestfailed'|'console'|'pageerror'|
  'framenavigated'|'load'|'domcontentloaded'|'popup'|'download'|'filechooser'|'dialog'|'close')`), `context.on('dialog')`, `page.setContent`,
  `page.waitForEvent` for the same events, `context.on`/`waitForEvent('page')`, `setInputFiles`,
  `dragTo`, `page.dragAndDrop`, `page.routeWebSocket`/`context.routeWebSocket` (glob, RegExp or
  URL predicate; `connectToServer`), WebSocket `framesent`/`framereceived` (a binary frame is a `Buffer`), `Response.body/text/json`, `page.route/unroute`,
  `page.clock`/`context.clock` (one clock per context: `install`, `setFixedTime`, `setSystemTime`,
  `runFor`, `fastForward`, `pauseAt`, `resume`), `addInitScript`, `context.cookies`, `context.setOffline`, `context.grantPermissions`
  (via `newContext({ permissions })`), `context.newPage`, `page.setViewportSize`,
  `emulateMedia`/`setColorScheme`/`setReducedMotion`, `extraHTTPHeaders`, `AxeBuilder`
  (also exported as `@periscope/test/axe`), and legacy element aliases such as
  `page.click/fill/check/inputValue/selectOption/waitForSelector` and
  `locator.allTextContents/allInnerTexts`.
- `browser.newContext(options)` honors `viewport`, `deviceScaleFactor`, `isMobile`,
  `hasTouch`, `userAgent`, `screen`, `colorScheme`, `reducedMotion`, `javaScriptEnabled`,
  `permissions`, `serviceWorkers`, `extraHTTPHeaders` and `offline` for each page it creates and each page those open;
  a popup gets them, and the context's routes and init scripts, before its first request. Options left out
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
- `testInfo.attach(name, {path | body, contentType?})` lists the file in `testInfo.attachments` and copies it
  into the trace.
- Each `request.fetch` adds `{type:"request", method, url, status, durationMs, bytes, tokens, fromCache}` to
  `trace` on the worker's result, which the JSON reporter passes on. `url` is scrubbed; `tokens` is bytes/4.

## Traces

`trace` and `screenshot` are read from `test.use`, a project's `use`, the config's `use`, or the config itself.
Each is a name or an object with a `mode`. An unknown value, `true` included, ends the run with exit code 2 before
any test starts; in `test.use` it fails the test.

| `trace` | Records | Keeps |
|---|---|---|
| `off` | nothing | |
| `on` | every attempt | always |
| `retain-on-failure` | every attempt | a failed attempt |
| `on-first-retry` | the first retry | always |
| `on-all-retries` | every retry | always |
| `retain-on-first-failure` | the first attempt | when it failed |
| `retain-on-failure-and-retries` | every attempt | a failed attempt, and every retry |

`screenshot` is `off`, `on`, `only-on-failure` or `on-first-failure`: a PNG of each open page at the end of the test,
as `test-failed-N.png` or `test-finished-N.png`.

Files go to `<outputDir>/<file>-<index>[-<project>][-retry<N>]/`. These directories, the
trace `trace.jsonl` and the screenshots are readable by their owner only. An attempt first removes what an earlier run left there under these names. A trace that is not kept is deleted
with the directories made for it.

`periscope-test trace check <file>` prints a summary and says whether the trace is whole. Exit code 0: whole. 1: cut,
changed, of another version, or without the failing action, its two screenshots or its requests. 2: no such file.

### Format, version 1

One JSON object a line. Events are held in memory and written once, when the test ends. `at` is milliseconds since the start.

| `type` | Fields |
|---|---|
| `trace` (first line) | `format: "periscope-trace"`, `version`, `test: {file, title, project}`, `attempt`, `mode`, `startedAt` |
| `begin` | `action` (its number), `method`, `page`, `target`, `params` |
| `end` | `action`, `durationMs`, `ok`, `error?: {kind, message}`; `unfinished: true` when the test ended first |
| `request` | `source` (`page` or `api`), `method`, `url`, `resource`, `status`, `durationMs`, `bytes`, `failure?`, `route?` (`fulfilled`, `aborted`, `continued`) |
| `console`, `pageerror` | `page`, `level`, `text` |
| `attachment` | `name`, `contentType`, and `text`, `base64` or `omitted` with the reason (too large, or it may hold a secret) |
| `screenshot` | `action`, `when` (`before`, `after`), `jpeg`, or `missing` with the reason |
| `end-of-trace` (last line) | `status`, `error`, `failingAction` or `reason`, counts of `lines`, `actions`, `requests`, `dropped`, `lost` and `leftOut`, `sha256` |

- The failing action is the one whose error failed the test, or the one still running when its time ran out. When a
  plain assertion or a client-side wait such as `waitForResponse` failed, there is none: `reason` says so, and the
  trace has one screenshot, of the end.
- `route: "continued"` also covers a request that a handler was asked about and did not match.
- When a worker is killed in the middle of a test, its `periscope-test serve` cleans and writes what it holds, without
  screenshots and without a last line. When `serve` is killed too, there is no trace. The result's error names the
  file, or says that there is none.
- The hash has no key. It detects damage, not a deliberate rewrite: whoever changes the file can compute a new hash.
- Limits: 20,000 events of the test in 8 MB, 10,000 of its pages in 16 MB, attachments of 5 MB each and 20 MB together;
  10,000 characters in a text, 2,000 in an address, 1,000 in a name. A cut text says so. Events over the limit are
  counted in `dropped`.
- Cleaning has 2 s for the test's own events, 1 s for attachments and 2 s for what the pages said. A text not reached
  in that time, or with too many secrets to look for, is replaced by `[left out: ...]` and counted in `leftOut`.
- A page can send events faster than they are read. Those that were lost are counted in `lost`, together with events of
  other pages of the same browser, so the number is an upper bound. At the end the recorder waits up to 3 s for events
  already sent; what is not read by then counts as lost.
- `check` refuses a trace with a count in `dropped`, `lost` or `leftOut`.
- Before each action the recorder takes a screenshot and keeps it in memory, which slows the test. A page that does
  not draw within 3 s is not asked again. A call that only reads, and the `mouse.move`, `down` and `up` calls of one
  gesture, reuse a screenshot of the same page younger than 500 ms, so the picture before a step of a gesture can be
  that much older than the step.
  On a screen denser than one device pixel per CSS pixel (a phone profile) a `before` picture has one pixel per CSS
  pixel; an `after` picture, taken only of a failure, keeps the device's own.

**The screenshots in a trace show the page**, with everything that is readable on it. Cleaning does not touch them.
Whoever gets the trace, a CI artifact included, sees them. Treat the file as you would treat the page.

A trace has no field for page script and its arguments, request and response headers and bodies, or typed text and
the HTML of `page.setContent` (only their length). Addresses go through `safety::redact_url`, also inside messages and when their slashes are escaped
(`:\/\/`, `%3A%2F%2F`). A home directory in a path loses its user name.

These values are replaced by `[redacted]` in every text, those written before the value was known too:

- cookies: sent, received, given to an API request, read with `context.cookies()` and `context.storageState()`, or set
  by script and still there when the recorder looks (after an action, before a page or context closes, and at the end).
  Where the browser has `cookieStore` (https and the local host) one that a script removes sooner is replaced too;
- the value of every header, of a request, an answer, a redirect, a routed answer or a WebSocket handshake, unless the
  header is on the list of harmless names in `scrub.rs` (`HARMLESS`), such as `content-type`. In `location`, `referer`
  and other headers with an address, what is named like a credential in the address;
- text typed into a password or one-time-code field, what such a field holds after an action (prefilled or set by
  script, in frames and open shadow roots too), and what the test expects its value to be;
- the answer a test gives to a prompt, which does not say whether it asks for a password;
- values named like a credential in an address, its fragment included (`#access_token=...`), in local and session storage, and in the JSON or form body of an API
  request or its answer.

How much of a value is replaced depends on its length, so that a short one does not make the trace unreadable:

- 6 characters or more: everywhere, inside other words too. Of text the test typed, a beginning of 4 characters or more
  is replaced as well where a word ends with it, because a page can log a field while it grows;
- 2 to 5 characters: where it is a word of its own. `4711` stays in `47110`;
- one character, or up to 5 that are no letters or digits: only where a value stands: when it is all of a text or its
  last word, between quotes or slashes, and after `=` or `: `. This covers the expected and received value and the
  error of the field. The same character elsewhere, such as `it is e now`, stays.

What it does not recognise:

- a secret that is encoded otherwise than for JSON, HTML or an address, such as base64, or is reversed or split;
- a token in the body of a page's own response, or in an API answer under a name that does not say so;
- a password field's value that came and went between two actions, or is in a closed shadow root;
- what a page holds when it does not answer within 1 s;
- a cookie or unknown header value under 6 characters, which is hidden only together with its name;
- a cookie that a script set and removed between two looks where the browser has no `cookieStore` (plain http), or in a
  popup before its script was watched;
- a token in the path of an address, when it stands without the address;
- a value that only a lost event carried. `check` says when events were lost.

## Runner: `periscope-test run`

`periscope-test run [filters...] [--config path] [--project name...] [--grep pattern] [--retries N] [--timeout ms] [--workers N] [--reporter list|json] [--forbid-only] [--pass-with-no-tests]`

A filter is a part of a file name or of a title. A flag the runner does not know, a flag without its value and a value
that does not parse end the run with exit code 2 and name the flag, so a value never turns into a filter. `--project`,
`--grep` (`-g`), `--retries` and `--timeout` do what they do in Playwright: a project name ignores case and may hold
`*`, `--project a b` names two, and a name no project has ends the run with code 1; `--grep` is a regular expression (`/source/flags`, or a source that
ignores case) on project, file, describe titles and title. The pattern syntax is Rust's `regex`, without look-around and
backreferences.
`--retries` and `--timeout` override the config. A run that finds no test at all exits 1 with `No tests found` and names
the filter or `--grep` that matched nothing; `--pass-with-no-tests` makes it exit 0 (it does not excuse an unknown
project). As in Playwright only the whole run counts, so one filter of two may match nothing. `--reporter` takes `list` or
`json` and refuses anything else; a reporter the config names that is neither runs as `list`.
Playwright's other flags are refused.

- Finds `playwright.config.{ts,mts,mjs,cjs,js}` in the cwd or `--config`; loads it with Node
  (`worker.ts config`) so TypeScript/ESM configs work. Reads `testDir`, `projects` (`use`),
  `use`, `webServer` (`command`, `url`, `reuseExistingServer`, `timeout`), `globalSetup`,
  `testIgnore`, `workers`, `retries`, `timeout`, `expect.timeout`, `forbidOnly`.
- `forbidOnly` or `--forbid-only` ends the run with exit code 1 when a test or group is marked
  `.only`, names each one, and runs nothing.
- Discovers `*.spec.{ts,tsx,js,mjs}` and `*.test.{ts,tsx,js,mjs}` under `testDir`, skipping
  `node_modules`, `.git`, `dist`, `build`, `.vite`.
- Starts `webServer` in its own process group (stdout/stderr to `/dev/null`), waits for its
  URL, reuses it when `reuseExistingServer` is true and the URL answers, and kills the whole
  group on exit so no preview/browser process is left behind.
- Worker count precedence: `--workers N`, then config `workers`, then `PERISCOPE_WORKERS`, then
  half the logical cores (1–12, so a 24-core box uses 12 by default), at most one per GiB of
  free memory (file cache counts as free), and half of that when the load is 3 per core or more.
  Never more workers than there are files to run, or tests with `fullyParallel`.
- Worker 1 lists the tests and starts running them; the others start side by side and join when
  ready. Without a `globalSetup` in the config no process starts for it.
- Spawns up to the worker count Node workers running `ts/src/worker.ts`; each worker spawns one
  `periscope-test serve` child (stdin/stdout JSON lines) that owns the request kernel and
  browser; Chromium starts only when a test or hook uses `page`/`context`. The runner
  asks each worker for its test list, then dispatches tests across the pool, applies
  `retries`, and reports in list format or the JSON shape `{durationMs, passed, failed,
  skipped, results:[{file, project, title, titlePath, status, durationMs, error, trace?,
  traceFile?, screenshots?}]}`.
  Positional filters are substrings of the file name or of the title path.
- Exit code is `0` when no test failed, `1` when tests failed, none was found or a named project is unknown, `2` for
  usage/setup errors.
  `--reporter json` writes only JSON to stdout (progress goes to stderr).
- `PERISCOPE_TEST_PACKAGE` overrides the `ts/` package location; `NODE` overrides the Node
  binary.
- Limits today: no trace viewer, no sharding, no JUnit, and `--last-failed`/UI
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

`ts/` is `@periscope/test`: `npm run build` writes JavaScript and types to `ts/dist`, and that and the `bin/` launcher are packed. It is not published yet.

The runner reaches the user as a second package per platform, `@periscope/test-<platform>-<arch>`, that holds the binary, the licence and a `THIRD-PARTY-NOTICES` that names every crate compiled into it with its licence files (`ts/scripts/platform-package.mjs` writes it from a built runner and `cargo metadata`). The release job lists it in `optionalDependencies` of the package it publishes, so `npm install -D @periscope/test` brings the runner and `npx periscope-test run` starts it. Today only `linux-x64` (glibc) is built. On another platform, set `PERISCOPE_TEST_BIN` to a runner you built (`cargo install --git https://github.com/Egoushka/periscope periscope-test`). Chromium is not in either package: the runner uses `CHROMIUM_BIN`, a Playwright browser cache or a Chrome on `PATH`.

A release tag packs both packages, runs the pack-and-install test on the release binary and, when the repository has an `NPM_TOKEN` secret, publishes them.

`periscope-test run` picks the package in this order: `PERISCOPE_TEST_PACKAGE`, the nearest `node_modules/@periscope/test` above the config, the checkout the binary was built from. A checkout runs its sources, a published package its build, because Node does not strip types under `node_modules`.

Node 22.18 or 23.6 and later: earlier versions do not run a TypeScript spec without a flag.

`ts/test/package.test.ts` packs both packages, installs them in an empty project and runs a spec and a plain Node script with no variable pointing back at the checkout.

`npm test` in `ts/` needs a built runner (`cargo build -p periscope-test`, or `PERISCOPE_TEST_BIN`) and Linux: it reads `/proc` to check that no process outlives a run.

## Suites Periscope runs on itself

- `ts/test/workers.test.ts`: at every worker count from 1 to 4 (or the core count, if lower), all workers write cookies, web storage, IndexedDB, caches and a service worker on one origin at the same moment, and each sees only its own. Each also listens on its own port, `base + testInfo.parallelIndex`. Two runs that share a context or a port on purpose must fail. `PERISCOPE_WORKER_COUNTS=24 npm test` picks other counts.
- `ui/e2e/`: the web UI against the real control plane and one Chromium: sign-in, the session list, the new session form, the live view, take over and hand back. CI job `test-ui`. On your machine, from the repo root:

```sh
(cd ts && npm ci) && (cd ui && npm ci && npm run build)
cargo build -p periscope-test -p periscope
target/debug/periscope-test run --config ui/e2e/periscope.config.ts
```

Which of our other browser scripts could move to Periscope Test: [adoption.md](adoption.md).
