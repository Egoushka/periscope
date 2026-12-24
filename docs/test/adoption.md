# Our other browser scripts, and whether Periscope Test covers them

Read on 2026-12-24 at `personal-website` c810e53 and `kiwi` d3b75a5. Neither repo was changed. Periscope Test is this branch's `ts/` and debug runner; the comparison is Playwright on the same machine and Chromium.

| File | What it does | Covered today | Evidence |
| --- | --- | --- | --- |
| `personal-website/scripts/smoke.mjs` | Budgets, layout shift, CSP, axe and figure checks over the built site | Yes, every call | Each kind of call ran once against one page of the built site: same output as Playwright 1.65.1. The whole script has not run on Periscope Test. |
| `kiwi/test/voice-browser.test.ts` | Voice page: fake microphone, two mocked WebSockets | Yes | The unmodified file passes with `PLAYWRIGHT_MODULE` pointed at this package. |
| `kiwi/scripts/talk-shots.mjs` | Talk page: screenshots and axe at two widths | Calls exist, one option is ignored | Unproven: the script stops at its first `waitForFunction` (`#life` is not on the page), with Playwright as well. |

Other references: the website's `ci.yml` installs Chromium with `npx playwright install`, `package.json` declares `playwright` and `@axe-core/playwright`, and `tests/smoke-gate.test.ts` only sets `PLAYWRIGHT_BROWSERS_PATH`. The rest are lockfiles and prose.

## Calls used

**`smoke.mjs`**

- Browser and context: `chromium.launch()`, `newContext({ viewport, colorScheme, reducedMotion, permissions, javaScriptEnabled })`, `addInitScript`, `route` with `fulfill`, `newPage`, `close`.
- Page: `goto`, `evaluate`, `locator`, `waitForTimeout`, `waitForLoadState('networkidle')`, `waitForFunction(fn, null, { timeout })`, `waitForURL`, `keyboard.press` (with `ControlOrMeta+k`), `mouse.wheel`, `close`.
- Events: `request`, `response`, `requestfinished` with `request.sizes()` and `resourceType()`, `console` with `type()`, `text()` and `location()`, `pageerror`.
- Locators: `first`, `locator`, `getByRole`, `waitFor`, `fill`, `click`, `focus`, `count`, `all`, `evaluate`, `evaluateAll`, `isVisible`, `innerText`.
- axe: `new AxeBuilder({ page }).withTags([...]).analyze()`.

**`voice-browser.test.ts`**

- `chromium.launch({ args })`, `newContext({ extraHTTPHeaders, permissions: ['microphone'] })`, `newPage`, `close`.
- `page.routeWebSocket(RegExp)` with `onMessage` (text and binary) and `send`; `goto`, `click`, `waitForFunction`, `evaluate`, `screenshot({ path })`, `locator().allTextContents()`.
- Events: `console`, `pageerror`, `response` with `url()` and `text()`.

**`talk-shots.mjs`**

- `chromium.launch()`, `newContext({ viewport, extraHTTPHeaders, serviceWorkers: 'block' })`, `newPage`, `close`.
- `goto`, `waitForFunction`, `screenshot({ path })`, events `pageerror` and `console`.
- Locators: `fill`, `press`, `click`, `first`, `nth`, `waitFor`, `count`, `innerText`, `inputValue`, `isEnabled`, `isHidden`.
- axe: `new AxeBuilder({ page }).analyze()`.

## What a move needs

- `@periscope/test` is not on npm and does not bring the runner binary. A script outside `periscope-test run` finds it through `PERISCOPE_TEST_BIN` or `PATH`.
- All three are plain Node programs, so the runner's import mapping does not apply: they would import `@periscope/test` instead of `playwright`, and `@periscope/test/axe` (with `axe-core` installed) instead of `@axe-core/playwright`.
- `serviceWorkers: 'block'` is ignored without a message: nothing in `ts/src` reads it. `talk-shots.mjs` is the only one that sets it.
- Playwright's own selector words are missing: `a:visible` is an error here. None of the three scripts uses one.
