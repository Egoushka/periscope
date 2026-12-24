# @periscope/test

Playwright-compatible `test` and `expect` for suites run by `periscope-test`, the Rust runner in
[Egoushka/periscope](https://github.com/Egoushka/periscope). A spec that imports `@playwright/test` or
`@periscope/test` gets this package; Chromium is driven by the runner, so no browser binary is downloaded.

The runner is a separate binary: `periscope-test run` in the folder that holds `playwright.config.ts`. It uses the copy
of this package in the project's `node_modules`, and `PERISCOPE_TEST_PACKAGE` overrides that. `chromium.launch()` outside
the runner starts the binary named by `PERISCOPE_TEST_BIN`, or `periscope-test` on `PATH`.

`@periscope/test/axe` exports `AxeBuilder`; it needs `axe-core` in the suite.

Needs Node 22.18 or 23.6 and later: specs are TypeScript that Node runs without a build step.
Supported calls: [docs/test/library.md](https://github.com/Egoushka/periscope/blob/main/docs/test/library.md).
