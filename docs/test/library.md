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
| `context.cookies` / `context.close` | `context` | `{cookies}` / `{}` |
| `page.new` | `context` | `{page}` |
| `page.close` | `page` | `{}` |
| `page.goto` | `page`, `url` | `{}` |
| `page.url` / `page.title` | `page` | `{url}` / `{title}` |
| `page.evaluate` | `page`, `function`, `arg?` | `{value}` |
| `page.screenshot` | `page` | `{base64}` |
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
- No `wait_for_function`.
- `Page::evaluate` takes the source of a function, not a closure.
- `Locator::evaluate` on an element removed between the lookup and the call fails with kind `script`.
- The engine's clipboard is shared, so copy, cut and paste chords are dropped by the driver.

## Locator engine

One file, `crates/periscope-test/js/engine.js`, is injected once per document (as an init script, and again if a call finds it missing). It takes the driver's `walker.js` for role and accessible-name computation (`S.roleOf`, `S.nameOf`), so a role locator and the agent's snapshot agree on what a thing is called.
