---
title: "Overview"
description: "periscope is a browser that an AI agent drives over MCP while a person watches the same session live, takes over, and hands back."
order: 1
section: "Get started"
---

periscope is a browser that an agent and a person share. The agent drives a session over MCP (the Model Context Protocol). You watch the same session live in periscope's web UI. When the agent meets something it must not do itself, such as a captcha, a login or a card number, it asks you to take over. You do the step, then hand back.

## Who it is for

You run an AI agent that needs a real browser, and you want to see what it does and step in when needed. You can run Docker Compose on a host you control.

## How it works in one paragraph

A control plane (`crates/periscope`) owns sessions, saved profiles and memory limits. It speaks MCP at `/mcp` and REST plus a WebSocket to the UI. Each browser engine runs in its own container behind a small supervisor, `periscope-engined`. The control plane drives an engine over CDP (Chrome DevTools Protocol) or WebDriver BiDi. Four engines are supported: `chromium`, `firefox`, `moli` and `lightpanda`. A fifth tier, `fetch`, reads pages as text without running scripts. With `engine: auto` periscope picks the lightest one that works. See [How it works](how-it-works.md).

## What it does not do

- It does not publish any port. You put a reverse proxy in front of the control plane yourself ([quickstart](quickstart.md#reach-the-control-plane)).
- It does not give an agent your passwords or card numbers. Password, card and one-time-code fields are refused for agents; the agent calls `handoff` instead ([Take over and hand back](handoff.md)).
- It does not block private networks for UDP. Compose cannot filter UDP by destination, so that needs host firewall rules ([deploy/compose.yaml](../../deploy/compose.yaml)).
- It does not have a hosted service. You run it yourself.

## Where it stands

periscope is at version 0.1.0 (git tag `v0.1.0`). Images are published to `ghcr.io/egoushka/periscope` and `ghcr.io/egoushka/periscope-session` when a `v*` tag is pushed ([.github/workflows/ci.yml](../../.github/workflows/ci.yml)). Some behaviour is covered only by tests against fake endpoints; the places where that matters are marked "not verified" in these pages.

## Where to go next

- [Quickstart](quickstart.md): install, first run, how you know it worked.
- [Configuration](configuration.md): every environment variable.
- [MCP tools](mcp.md): what an agent can call.
- [Troubleshooting](troubleshooting.md): error messages and their fixes.

## Report a problem

Open an issue at [github.com/Egoushka/periscope/issues/new/choose](https://github.com/Egoushka/periscope/issues/new/choose). Include:

- the periscope version (the image tag) and the engine involved;
- your operating system and Docker version;
- what you did (the tool call or the command);
- the output, with tokens and keys removed.

periscope is MIT licensed ([LICENSE](../../LICENSE)). The engines keep their own licences; Lightpanda is AGPL-3.0 and runs unmodified as a separate process ([session/README.md](../../session/README.md)).
