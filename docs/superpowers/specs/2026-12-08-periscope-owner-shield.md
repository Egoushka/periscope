# Periscope owner shield: prevention, identities, vault, extensions, flows

Date: 2026-12-08. Source: Yehor, same day: "it should protect proactively from all kinds of attacks just by preventing them / email masking by automation / google acc connected and overall some hub with apps / extensions (i guess) / passwords rotations / some acts that i can construct, record or such and then replay, so flow can be just executed, not clicked by agent / think of more things i did not mention".

Builds on: `2026-12-08-periscope-design.md` (v0), `docs/contract.md`, and the workspace spec `docs/specs/2026-11-30-passwords-one-place.md` (decision D-334: one Vaultwarden vault, random catch-all address per site on hrabovskyi.online, accounts map in wheelhouse Apps > Accounts, agents never open the vault).

Terms: **secret handle** = a name an agent can pass instead of a value ("fill field e5 with `new-password`"); the control plane puts the value in the page and the agent never receives it. **Flow** = a saved list of steps that the control plane replays without a model.

## Rule that stays

An agent never receives a password, card number, CVV, one-time code or vault content, in any form. Everything below is built so the value moves control plane → page, or owner → page, and never through a tool result.

## A. Prevent, don't detect (default on, no setting needed)

| # | Prevention | How | Check that can fail |
|---|---|---|---|
| A1 | Pages cannot reach anything outside the session's allowed sites | Each engine's only route out is an allow-listing proxy in the control plane (also closes the Firefox gap) | A fixture page fetching a non-listed host gets no connection, on all four engines |
| A2 | Known phishing, malware and tracker hosts never load | Block lists loaded into the same proxy, refreshed by a job; list age shown in `/api/stats` | A listed host is refused; a stale list raises an alert |
| A3 | A look-alike address cannot collect a sign-in | Before any secret handle or saved sign-in is used, the page's registrable domain must equal the one the secret is bound to; mixed-script and near-miss names of a saved site are refused and shown to the owner in the hand-off | `paypa1.test` with a profile bound to `paypal.test` is refused |
| A4 | No plain-http page, no bypassed certificate error | HTTPS-only mode; certificate errors end the navigation, no "proceed" path | An expired-certificate fixture cannot be opened |
| A5 | Nothing is downloaded, opened or installed by a page | Downloads land in a per-session quarantine folder, never executed, owner-only to fetch; external protocol links (`mailto:`, app links) refused | A fixture download is in quarantine and the agent gets only name, size, hash |
| A6 | A page cannot talk the agent into acting | Planted-instruction fixtures run in CI (fire drill); page text stays inside the untrusted wrapper; tool calls whose target site differs from the session purpose need the owner | CI fails when planted text appears outside the wrapper |
| A7 | Text read on one site cannot be typed into another | Information-flow guard (research N2): text snapshot content is tagged by site; typing a long match of it into a different site is refused | A fixture secret from site A typed on site B is refused |
| A8 | Stolen session cookies are useless elsewhere | Profiles are encrypted at rest, decrypted only into a tmpfs, never exported through any tool; one profile per site group, no cross-site reuse | No tool or route returns cookie values |
| A9 | Permissions, popups, device access | Camera, microphone, location, notifications, clipboard read, USB, popups: denied; the owner can allow one per session in the live view | A permission request resolves denied without a prompt |
| A10 | A walk-away session cannot be used | UI locks after idle; sensitive actions (profile use on a high-tier site, flow with a secret) need a fresh sign-in | Cookie older than the fresh window is refused on those routes |
| A11 | One switch stops everything | "Panic" in the UI and CLI: close all sessions, wipe scratch, revoke agent tokens, lock profiles until the owner signs in again | After panic every agent token gets 401 |
| A12 | Exfiltration is noticed even when prevention is bypassed | Canary values: a fake card and password planted in each profile; any outbound request or typed text carrying one closes the session and alerts | Typing the canary anywhere closes the session |

## B. Email masking by automation

- On a sign-up form the agent asks for `identity.email` (a secret handle is not needed; an alias is not secret, but it is generated, not chosen by the agent).
- The control plane creates a random address on hrabovskyi.online, the scheme D-334 already chose, binds it to the site's registrable domain and records name-only in the accounts map (wheelhouse Apps > Accounts).
- Verification mail: periscope asks postbox (the existing mail control plane for agents) for "the newest message to alias X from site Y"; the link or code goes control plane → page, not through the agent.
- Retiring a leaked alias: one action that writes the forward-to-nowhere rule and marks the account.
- Check: a sign-up on a fixture site ends with a new alias in the accounts map and the fixture's verification link opened, with the alias never typed by the agent.

## C. Accounts hub

- One screen: every saved sign-in (Google first) with site, tier (D-334 tiers), state (signed in / expired / needs owner), last used, which agents may use it, and "open" (starts a session with that sign-in).
- Google: one profile signed in by the owner in the live view; sites offering "Sign in with Google" reuse it, each use logged; a weekly flow reads Google's third-party-access page and lists apps connected to the account, so stale ones can be removed from the hub.
- Health job: opens each profile headless on a quiet page, marks expired ones, posts one board item per profile needing the owner.
- The hub is periscope's own UI plus a row source for wheelhouse Apps > Accounts; no second inventory.
- Check: an expired fixture profile shows "needs owner" within one health run.

## D. Extensions

- Chromium headless shell cannot load extensions; Firefox can. So: an allow-list in the repo (`deploy/extensions.toml`: id, version, file hash, permissions granted), installed only in Firefox sessions that ask for one; a hash mismatch refuses the start.
- First entries: the Bitwarden extension (for E), a content blocker. Anything else is added by PR.
- An extension is code with full page access, so each one is owner-only to enable, and sessions with an extension never run under an agent token alone.
- Check: an unlisted or re-hashed extension file stops the session from opening.

## E. Passwords: fill, rotate, passkeys

Decision: periscope does not get the vault key. The vault stays Vaultwarden, opened only by the owner.

- **Fill**: owner-unlocked Bitwarden extension in a Firefox session fills sign-in forms during a hand-off; the agent continues after the hand-back condition.
- **Rotate**: a flow per site (F). The control plane generates the new password, puts it into "new password" fields by secret handle, and shows it once in the owner-only live view where the extension's save prompt takes it into the vault. The owner confirms the save; the session then signs out and back in with the new one to prove it works before the old one is dropped. Rotation list comes from the accounts map (age, breach flag, tier).
- **Breach check**: password hashes are checked by k-anonymity range query from the owner's vault client, not by periscope; periscope only reads the "breached" flag from the accounts map.
- **Passkeys** (preferred where a site offers them): a virtual authenticator per profile, keys stored in the encrypted profile; nothing phishable to type.
- **One-time codes**: delivered by postbox (mail) or typed by the owner; a TOTP seed is never stored in periscope.
- Changes D-334's "agents never act on a site account" to: an agent may start a rotation flow; it never sees either password.
- Check: on a fixture site a rotation ends with the new password working, the old one refused, and no tool result, log line or action-log entry containing either.

## F. Flows: construct, record, replay

- **Record**: while the owner (or an agent) drives, the control plane saves each step as: action, target described by role + accessible name + nearby text (not the per-snapshot ref), value kind (literal, parameter, secret handle, identity), and the expected result (URL pattern or text).
- **Construct**: the same steps as a small file, editable in the UI (reorder, turn a typed value into a parameter, add an expected result).
- **Replay**: `flow_run(name, params)` runs in the control plane with no model call; each step re-finds its target and checks its expected result. A miss stops the flow and hands that one step to the agent or the owner, and a successful repair can be saved back.
- Secrets typed by the owner during recording are stored as "owner types here" pauses, never as values.
- Flows are bound to a site and a profile; a flow that pays, sends or deletes carries an owner-approval step that cannot be removed.
- Schedule: a flow can run on a timer (health checks, the Google connected-apps read, rotations due).
- Check: a recorded fixture form flow replays with zero model calls and fails cleanly when the fixture's button is renamed.

## G. Not mentioned, worth having

1. **Effect preview** (research N1): before a submit the owner sees the actual request (site, fields, amounts), not the agent's description.
2. **Per-site trust ladder**: read → act → sign-in use, raised only by the owner, lowered automatically after a refused action or a failed fire drill.
3. **Spend guard**: a page whose submit carries a price needs the owner, whatever the flow says.
4. **Private by default sessions**: no profile unless asked; scratch wiped on close; history kept only as the action log.
5. **Data-removal and unsubscribe flows**: ready-made flows for "delete my account" and "unsubscribe" on a site in the accounts map.
6. **Receipt**: after each session, one page of what was read, typed (lengths), submitted and blocked, kept with the session.
7. **Recovery-path check**: for high-tier accounts a flow reads the site's recovery email/phone page and flags ones not pointing at the owner's current address.
8. **Travel/legal mode**: one switch that locks all profiles and hides the hub until a full sign-in.
9. **Backup and key rotation of profiles** with a restore test in CI (already in the audit's build list).

## Order

1. A1, A9, A5, A4 and the fire drill A6 (prevention with no new surface).
2. F (flows): B, E-rotate and the hub's health job all run on it.
3. C hub screen, B masking.
4. D extensions with E fill and rotate; passkeys.
5. A2, A3, A7, A10-A12, then G.

## Not built

Stealth, fingerprint spoofing, CAPTCHA solving; a second password vault; storing card numbers, CVV or TOTP seeds in periscope.

## H. For other people too: accounts, self-service, accessibility

Yehor, 2026-12-08: "it's not only for me, it's for other people too, so it should be accessible and managable". This reverses the audit's "one owner, no accounts" and the single owner/agent token pair. My reading: other people run their own periscope or share one instance; each must be able to use it without reading code, and whoever runs it must be able to manage it from the UI.

**People and isolation**
- A **person** has their own sessions, saved sign-ins, flows, action logs, agent tokens and settings. Nothing of one person is visible to another, admins included: profiles are encrypted with a key wrapped per person, so an admin can delete a person's data but not read it.
- Roles: **admin** (people, engines, limits, block lists, extension allow-list, updates), **member** (own data only). The first sign-in on a fresh install becomes admin.
- Sign-in: OIDC (any provider; Pocket ID here) or the trusted-proxy header already built; passkey sign-in for installs with neither. The two fixed tokens become per-person agent tokens: created, named, scoped (read / act / which sites / which flows) and revoked in the UI; shown once.
- Capacity is shared fairly from live memory: a person's sessions can be evicted only by their own newer ones while others are waiting.
- Check: with two people, every route and tool returns NotFound for the other's session, profile, flow and log; an admin token cannot read a member's profile or live view.

**Manageable**
- Settings in the UI, not in env files: everything that is not needed to boot (limits, notify target, block lists, allowed private hosts, extension list, identity and mail providers) is stored config with a change log and one-step undo; env only seeds the first start.
- Providers behind interfaces, so nothing assumes this homelab: password store (Bitwarden-compatible extension first), mail alias (catch-all domain; an alias service adapter), verification mail reader (postbox; IMAP), notification (webhook; ntfy; web push). Each has a "test" button that runs a real round trip.
- Admin screen: people, sessions per person (counts and states only, never content), engine health, capacity, refusals and blocks, version and update state.
- Per-person export and delete: one action gives a person their flows, logs and encrypted profiles; delete removes them and the wrapped key.
- First-run setup: one page that checks engines, storage, sign-in and notification with real probes and tells what is missing in plain words.
- Install for others: one compose file plus one generated secrets file, documented in the README with a copy-paste start; images public on ghcr.
- Check: a fresh install reaches a working first session through the setup page with no file edited after `compose up`; a changed setting is undone by one action.

**Accessible**
- WCAG 2.2 AA for the whole UI, measured in CI (axe on every screen, in Vitest and one browser run): keyboard for everything including take over, hand back, approve and panic; visible focus; contrast; labels; reduced motion; 200% zoom and a phone layout.
- The live view is a picture, so it gets a text twin: the same page as the accessible snapshot tree beside the frame, operable by keyboard (focus a field, type, activate), so a screen-reader user can take over a session.
- Hand-off requests are announced (live region, web push), state is never colour alone, timeouts warn before they fire and can be extended.
- Plain words everywhere; every refusal says what was refused, why, and what to do. Interface text in separate message files (English and Ukrainian first).
- Check: axe reports zero violations on every screen; a keyboard-only script completes take over → type → hand back.

**Order**: the person model lands before the UI pass (the UI is built once, against it); settings store and providers with flows; accessibility is part of the UI pass's gate.

## I. Periscope as a paid product

Yehor, 2026-12-08: "i mean we would be getting money from it". So "other people" in section H means customers, not guests on his instance.

**Shape (decisions taken, each reversible by PR before the first sale)**
- **Self-hosted first.** Customers run their own instance from the public images. A hosted service would mean holding strangers' signed-in sessions on our machines; that is deferred until the `compliance` gate has passed on it, and is not needed to charge.
- **Open core.** The MIT repo stays the free product: one person, all four engines, MCP tools, live view and take-over, every prevention in section A, profiles, the data protections. Safety is never behind payment. Paid, in a separate source-available crate loaded by a licence: several people and admin (H), accounts hub (C), flows on a timer and shared flows (F), email masking automation (B), rotation flows (E), settings store with undo, OIDC sign-in.
- **Licence check.** A signed licence file verified offline against a public key built into the binary; no phone-home, no telemetry by default. An expired or missing licence turns paid features off and nothing else; nothing nags.
- **Payment and delivery** through what exists: Paddle as merchant of record, `paddle-fulfil` (already verifies the signed webhook and mails a link) extended to mail a signed licence file. Periscope is its second consumer.
- **Updates.** Images and a signed release manifest on ghcr; the admin screen shows current against latest and the change notes; security fixes go to free and paid at the same time.

**What a paying stranger needs that Yehor did not**
- Install that works without him: the setup page of H, a README path tested in CI from a clean machine, upgrade and rollback instructions tested the same way.
- Docs site: install, connect an agent (client configs), security model in plain words, threat model, what periscope never does (no stealth, no CAPTCHA solving, no card storage).
- A stated security policy: `SECURITY.md` with a contact and disclosure terms, signed images, a software bill of materials per release, dependency audit in CI.
- Terms: licence text for the paid crate, acceptable use (automation only of accounts the customer owns or is allowed to use), privacy statement (self-hosted: we receive nothing but the purchase record).
- Support path: issues for the free product; one mailbox for customers, read through postbox.
- A demo that needs no install: a recorded session on the site, and a fixture site in the compose file for a first run.

**Open, and who settles it**
- Prices, tiers and the free/paid line in detail: the `product` gate with live research on comparable tools. UNKNOWN until then; no number is written here.
- Licence wording, sale terms, tax and data-protection duties: the `compliance` gate.
- Site and first channel: the `marketing` and `sales` gates.

**Order change**: the person model (already in build) stays first; then licence verification and the paid crate split, before paid features are written into the MIT tree.
