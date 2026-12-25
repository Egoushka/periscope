# @periscope/test

Playwright-compatible `test` and `expect` for suites run by `periscope-test`, the Rust runner in
[Egoushka/periscope](https://github.com/Egoushka/periscope). A spec that imports `@playwright/test` or
`@periscope/test` gets this package; Chromium is driven by the runner, so no browser binary is downloaded.

Run `npx periscope-test run` in the folder that holds `playwright.config.ts`. The runner comes with the package on Linux
x64 (`@periscope/test-linux-x64`); elsewhere set `PERISCOPE_TEST_BIN` to one you built. It uses the copy of this package
in the project's `node_modules`, and `PERISCOPE_TEST_PACKAGE` overrides that. `chromium.launch()` outside the runner
starts `PERISCOPE_TEST_BIN`, the installed runner, or `periscope-test` on `PATH`. Chromium itself is not included: set
`CHROMIUM_BIN`, or have a Playwright browser cache or a Chrome on `PATH`.

`@periscope/test/axe` exports `AxeBuilder`; it needs `axe-core` in the suite.

Needs Node 22.18 or 23.6 and later: specs are TypeScript that Node runs without a build step.
Supported calls: [docs/test/library.md](https://github.com/Egoushka/periscope/blob/main/docs/test/library.md).
