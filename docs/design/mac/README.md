# Periscope Browser for Mac: screen mockups

HTML mockups of the native Mac app, rendered to PNG at 1440x900, device scale 2, in dark and light. Tokens: `tokens.css` (the only file with colour values) and `/DESIGN.md`.

```
node build.mjs          # writes every <screen>.html from the parts in build.mjs
node shoot.mjs [screen] # writes shots/<screen>-dark.png and -light.png (Playwright, one browser)
node /home/node/Projects/skills/ui-design/scripts/ui-gate.mjs check shots/X-dark.png --url "file://$PWD/X.html#dark" --src .
```

If the gate stops with "not a PNG", one of the shared board images in the ui-gate home is another format; run it with `UI_GATE_HOME` pointing at a copy where that image is converted.

A page follows the system theme; `#dark` or `#light` in the address forces one.

## Screens

| Screen | Shows | Primary action |
|---|---|---|
| `main-local` | An article in a local tab; sidebar with essentials, two pinned tabs, a folder, ten tabs incl. a very long title, an audio tab, two box tabs (one with an agent) | Read; nothing asks for attention |
| `hub-agent` | A box tab while Claude fills a shop checkout: violet frame ring, agent pointer, capsule with what it does and stream health | Take over |
| `hub-you` | The same tab after take-over: teal ring and capsule, a CVV field he typed, marked as never shown to the agent | Hand back |
| `ask` | An ask arrives while he reads another tab: amber card docked in the sidebar, amber ring on the asking tab | Open the ask |
| `ask-open` | The ask opened on its tab: the question in the capsule, the field it is about highlighted | Answer (Allow once) |
| `command-bar` | Floating command bar over the page: open tabs on this Mac and on nickel, history, Open on the box, search fallback | Open the selected result |
| `split` | One local pane (docs) beside one box pane (CI run an agent watches) | Work in either pane |
| `spaces` | Work space with its own tint and essentials; space switcher popover | Switch space |
| `spaces-move` | Tab context menu with Move to the box / Move to this Mac | Move to the box |
| `agents` | Agents panel: shared tabs, which agent holds which tab, the record as origin and path only | Stop sharing / Take over |
| `first-run` | Pair this Mac with the box: code shown here, confirmed on the box; no password field | Pair |
| `hub-offline` | The box is unreachable: local tabs work, box tabs say so plainly | Try again |
| `settings-look` | Look settings: text size, density, sidebar side, compact, reduce motion, theme and tint, live preview | Change a setting (applies at once) |
| `compact` | Sidebar hidden; pointer at the edge brings it back floating | Pick a tab |
| `states` | Empty space, loading, crashed, download, camera prompt, password fill, long content, ask while compact, choppy stream | Each state's own one action |

## What the app shows today, and where it differs

Compared on 2026-12-25 with the screenshots of the `mac` workflow on main (slice B-a: hub tabs only). The colour values are the same: the 40 tokens in `mac/App/Palette.swift` match `tokens.css` in both themes. So do the 280 px sidebar, the 8 px frame margin and 10 px frame radius, the 2 px ring that says who drives, the 40 px address pill and the capsule at the bottom of the frame. The mockups stay the target; this is the list of what is not there yet or is different.

| Screen part | Mockup | App |
|---|---|---|
| Sidebar top | sidebar toggle, back, forward, reload | the toggle only, at the right edge of the sidebar |
| Above the tabs | essentials tiles, space name, pinned tabs, folder, New tab | the hub's name; no tiles, spaces, pinned tabs, folders or New tab |
| Tab rows | 40 px, 56 px with a state line | always 56 px: every hub tab says who drives |
| Site marks | the site's icon | the first letter of the host on a fixed colour |
| Bottom of the sidebar | space switcher and agents count | the agents count, or Offline |
| Capsule | the agent's name, what it is doing now, Pause, Take over | "An agent is driving", the tab's purpose, Take over or Hand back |
| On the page | the agent's pointer and the field it fills | nothing on the page |
| First run | pairing: address, sign in on the hub, compare a code | the same three steps; the code is fourteen letters ([the device key spec](../../specs/2026-12-24-device-key.md)) where the mockup draws six digits, and the third step then asks whether the account that accepted is yours |
| Box unreachable | says local tabs keep working; keeps the last address | one text for all tabs; the address is emptied, because nobody knows where the page is now |
| Type | Inter, standing in for SF Pro | SF Pro |
| Not built | command bar, ask card, split, spaces, agents panel, compact hover, settings, states | |

## Plan

**Named colours.** Slate window (neutral, tinted by the space: Personal slate, Work moss, Reading clay, Errands rose). Ink for the primary button. Teal for "you are in control", violet for "an agent acts here", amber for "waiting for you", red for trouble. No brand accent.

**Type scale.** 12/16 meta (floor), 13/20 small, 15/24 body and labels, 17/28 heading, 20/28 title, 28/32 figure, 40/44 display. Weights 400, 500, 600, 700. Text size Default, Larger, Largest moves all roles one step.

**Wireframe.**

```
+-- window -------------------------------------------------------------+
| sidebar 280            | 8px | page frame, radius 10              | 8 |
|  lights  nav           |     |                                    |   |
|  [where] url pill      |     |                                    |   |
|  essentials 3 x n      |     |                                    |   |
|  space name            |     |                                    |   |
|  pinned / folder       |     |                                    |   |
|  ----                  |     |          [ capsule: who drives,  ] |   |
|  tabs (40 / 56 rows)   |     |          [ doing, health, action ] |   |
|  [ask card]            |     |                                    |   |
|  spaces strip   agents |     +------------------------------------+   |
+-----------------------------------------------------------------------+
```

**Principles.**
1. The page is the brightest thing; chrome recedes and takes the space's tint.
2. A colour is a meaning: teal you, violet agent, amber ask, red trouble. Nothing else is coloured.
3. Where a tab runs is said once, quietly: a server icon on box tabs and the box name in the URL pill. This Mac is the default and has no badge.
4. Who drives is said in words, with the action next to it, in one capsule at the bottom of the frame.
5. Roomy by default, 15 px body, nothing under 12 px; text size and density are his to change.

## After the AI-default comparison

- Dropped ALL CAPS section eyebrows ("ESSENTIALS", "PINNED") for sentence case or no label at all.
- Dropped " · " meta strings in tab second lines; each line says one thing.
- Dropped the arrow on every row in the command bar; a row says in words what Return does ("Switch to tab") or shows its key.
- Dropped the near-black-plus-one-acid-accent dark theme: dark is a tinted slate, and the four hues are meanings, not an accent.
- Dropped monospace for host names, ids and the pairing code; the only monospace is code inside the docs stand-in.
- Dropped the card kit on the agents panel: rows on the panel surface, separated by space, not boxed cards.
