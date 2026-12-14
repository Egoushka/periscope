---
name: Periscope Browser for Mac
description: A native Mac browser where every tab runs on this Mac or on the box, and agents work in box tabs while the person watches and can take over.
themes: [light, dark]   # one name, two values; the app follows macOS. Values are "light | dark".
colors:
  # Neutral ramp, hue 260, near zero chroma (Radix roles: 1-2 background, 3-5 component, 6-8 border, 9-10 solid, 11-12 text)
  n-1:  { light: "oklch(0.995 0.002 260)", dark: "oklch(0.165 0.005 260)" }   # popovers, capsule, internal pages
  n-2:  { light: "oklch(0.980 0.003 260)", dark: "oklch(0.190 0.005 260)" }   # secondary button
  n-3:  { light: "oklch(0.955 0.003 260)", dark: "oklch(0.225 0.005 260)" }   # segmented track, kbd
  n-4:  { light: "oklch(0.930 0.004 260)", dark: "oklch(0.255 0.005 260)" }   # menu highlight
  n-5:  { light: "oklch(0.905 0.004 260)", dark: "oklch(0.285 0.005 260)" }   # separators in popovers
  n-6:  { light: "oklch(0.875 0.004 260)", dark: "oklch(0.320 0.005 260)" }
  n-7:  { light: "oklch(0.830 0.005 260)", dark: "oklch(0.380 0.005 260)" }   # control border
  n-8:  { light: "oklch(0.740 0.005 260)", dark: "oklch(0.470 0.005 260)" }
  n-9:  { light: "oklch(0.600 0.005 260)", dark: "oklch(0.600 0.005 260)" }
  n-10: { light: "oklch(0.550 0.005 260)", dark: "oklch(0.660 0.005 260)" }
  n-11: { light: "oklch(0.460 0.005 260)", dark: "oklch(0.790 0.005 260)" }   # muted text: 7.0 / 10.0 on n-1
  n-12: { light: "oklch(0.210 0.005 260)", dark: "oklch(0.955 0.004 260)" }   # text: 17.5 / 16.9 on n-1; also the ink button fill
  # Window chrome, tinted by the current space (H and C come from the space; Personal is H 250, C 0.018)
  win:       { light: "oklch(0.935 C H)", dark: "oklch(0.215 C H)" }          # sidebar and window background
  win-well:  { light: "oklch(0.965 0.6C H)", dark: "oklch(0.255 C H)" }       # URL pill, essentials tiles
  win-sel:   { light: "oklch(0.995 0.004 H)", dark: "oklch(0.305 C H)" }      # selected tab
  win-line:  { light: "oklch(0.860 C H)", dark: "oklch(0.315 C H)" }
  win-text:  "{colors.n-12}"                                                  # 14.7 / 15.4 on win
  win-muted: { light: "oklch(0.450 0.030 H)", dark: "oklch(0.760 0.020 H)" }  # 6.14 on win, 7.31 on win-sel / 8.17, 6.24
  win-ring:  { light: "oklch(0.560 0.120 H)", dark: "oklch(0.720 0.110 H)" }  # focus ring, current space mark
  # Meaning hues: each owns one meaning and nothing else
  you-3:  { light: "oklch(0.950 0.030 190)", dark: "oklch(0.250 0.040 190)" }
  you-8:  { light: "oklch(0.640 0.110 188)", dark: "oklch(0.640 0.110 188)" }  # frame ring while the person drives
  you-9:  { light: "oklch(0.720 0.120 185)", dark: "oklch(0.780 0.120 185)" }  # Take over, You have control
  you-on: "oklch(0.200 0.010 190)"                                            # 7.5 / 10.1 on you-9
  you-11: { light: "oklch(0.450 0.090 190)", dark: "oklch(0.820 0.100 185)" }  # 6.09 / 9.4 on you-3
  agent-3:  { light: "oklch(0.955 0.025 295)", dark: "oklch(0.250 0.050 295)" }
  agent-8:  { light: "oklch(0.620 0.150 295)", dark: "oklch(0.600 0.150 295)" } # frame ring while an agent drives
  agent-9:  { light: "oklch(0.550 0.180 295)", dark: "oklch(0.700 0.150 295)" } # agent pointer label
  agent-on: { light: "oklch(0.990 0.005 295)", dark: "oklch(0.180 0.020 295)" } # 5.1 / 6.7 on agent-9
  agent-11: { light: "oklch(0.470 0.160 295)", dark: "oklch(0.800 0.100 295)" } # 6.40 / 8.4 on agent-3
  ask-3:  { light: "oklch(0.960 0.040 85)", dark: "oklch(0.270 0.050 75)" }
  ask-9:  { light: "oklch(0.800 0.150 80)", dark: "oklch(0.820 0.140 80)" }
  ask-on: "oklch(0.200 0.010 80)"                                             # 9.3 / 10.9 on ask-9
  ask-11: { light: "oklch(0.500 0.110 65)", dark: "oklch(0.850 0.120 80)" }    # 5.50 / 9.5 on ask-3
  bad-3:  { light: "oklch(0.955 0.025 25)", dark: "oklch(0.260 0.050 25)" }
  bad-9:  { light: "oklch(0.570 0.200 25)", dark: "oklch(0.580 0.190 25)" }
  bad-on: "oklch(0.995 0 0)"                                                  # 4.87 / 4.64 on bad-9
  bad-11: { light: "oklch(0.500 0.170 25)", dark: "oklch(0.800 0.100 25)" }    # 6.46 / 9.9 on n-1
spaces:
  personal: { hue: 250, chroma: 0.018 }   # slate
  work:     { hue: 150, chroma: 0.030 }   # moss
  reading:  { hue: 45,  chroma: 0.030 }   # clay
  errands:  { hue: 330, chroma: 0.022 }   # rose
typography:
  family: '-apple-system, "SF Pro Text", "Inter", "Liberation Sans", sans-serif'
  meta:    { fontSize: "12px", fontWeight: 600, lineHeight: "16px" }   # the floor; pointer and field labels only
  small:   { fontSize: "13px", fontWeight: 400, lineHeight: "20px" }   # second lines, captions, kbd
  body:    { fontSize: "15px", fontWeight: 400, lineHeight: "24px" }   # tab titles, menus
  label:   { fontSize: "15px", fontWeight: 500, lineHeight: "24px" }   # selected tab, buttons
  heading: { fontSize: "17px", fontWeight: 600, lineHeight: "28px" }   # panel headings, space name in sheets
  title:   { fontSize: "20px", fontWeight: 600, lineHeight: "28px" }
  figure:  { fontSize: "28px", fontWeight: 700, lineHeight: "32px", fontVariant: "tabular-nums" }   # page titles, pairing code
  display: { fontSize: "40px", fontWeight: 700, lineHeight: "44px" }
  text-size-steps: { default: "15px", larger: "17px", largest: "20px" }   # every role moves up one step together
rounded: { ctl: "8px", tab: "10px", frame: "10px", panel: "14px", pill: "999px" }
spacing: { 1: "4px", 2: "8px", 3: "12px", 4: "16px", 5: "20px", 6: "24px", 8: "32px", 10: "40px", 12: "48px", 16: "64px" }
sizes: { sidebar: "280px", frame-gap: "8px", row-roomy: "40px", row-snug: "36px", row-compact: "32px", row-two-line: "56px", url-pill: "40px" }
motion: { duration: "160ms", ease: "cubic-bezier(0.2, 0.8, 0.2, 1)", reduce: "every looping animation stops" }
components:
  button-ink:     { backgroundColor: "{colors.n-12}", textColor: "{colors.n-1}", rounded: "{rounded.ctl}", height: "36px", edge: "1px lit top edge, 1px press" }
  button-you:     { backgroundColor: "{colors.you-9}", textColor: "{colors.you-on}", rounded: "{rounded.ctl}", height: "36px", use: "Take over only" }
  button-secondary: { backgroundColor: "{colors.n-2}", border: "1px {colors.n-7}", textColor: "{colors.n-12}", rounded: "{rounded.ctl}", height: "36px" }
  tab-row:        { height: "{sizes.row-roomy}", rounded: "{rounded.tab}", selected: "{colors.win-sel} + e-1" }
  url-pill:       { height: "40px", rounded: "{rounded.tab}", backgroundColor: "{colors.win-well}", where-chip: "24px, pill, server icon + box name" }
  capsule:        { rounded: "16px", backgroundColor: "{colors.n-1}", elevation: "e-3", position: "bottom centre of the frame, 24px up" }
  chip:           { height: "24px", padding: "4px 8px", rounded: "{rounded.ctl}", typography: "{typography.meta}" }
---

# Periscope Browser for Mac

## Overview

A Mac browser in the Zen family: the sidebar is part of the window, the page sits in a rounded frame with an 8 px margin, the address lives in a pill at the top of the sidebar, essentials are a grid of tiles, and spaces tint the window. What Zen does not have is where a tab runs (this Mac or the box), who drives it, and the hand-over between an agent and the person. Those are carried by three meaning colours and one floating capsule, so the browser stays calm until something needs the person.

The mockups are in `docs/design/mac/` (one HTML file per screen, PNGs in `shots/`). `docs/design/mac/tokens.css` is the only file with colour values.

## Colors

- The chrome is neutral and takes the current space's tint (hue and a small chroma). Nothing in the chrome is coloured for decoration.
- Teal (`you`) means only "the person is in control", and the one control that gives it to him (Take over).
- Violet (`agent`) means an agent holds or acts in this tab: a ring round the favicon, a second line in the tab, a 2 px ring round the frame, the agent's pointer on the page.
- Amber (`ask`) means something waits for the person.
- Red (`bad`) means trouble: crashed, unreachable, refused.
- The primary button has no hue: it is ink (`n-12` on `n-1`). A hue on a button would claim a meaning.
- Every text pair has its contrast written next to it in the frontmatter and in `tokens.css` (light / dark).

## Typography

One family: SF Pro on the Mac. Inter, self-hosted in `ui/src/fonts`, stands in on machines without it. Body text is 15 px and nothing is below 12 px. Three weight jobs: 400 to read, 500 for labels and the selected tab, 600 to 700 for names and figures. Figures are tabular. The text-size setting moves every role up one step together (15, 17, 20 px body).

## Layout

```
+--------------------------+------------------------------------------------+
| o o o   [=] <  >  ⟳      |                                                |
| [nickel] kavarnia.ua/... |                                                |
| [■][■][■]                |               page, in a rounded frame         |
| [■][■][■]   essentials   |               8 px from the window edge        |
| ⌂ Personal               |                                                |
|   pinned                 |                                                |
|   ▸ folder           3   |                                                |
|   ─────────────          |                                                |
|   + New tab              |      +------------------------------------+    |
|   ◉ tab (selected)       |      | (bot) Claude is driving | ▂▄▆ 38ms |    |
|   ◎ hub tab, agent  ▤    |      |        Pause  [Take over]          |    |
|     Claude is filling... |      +------------------------------------+    |
| ⌂ ▣ ▤ ≡ +         (bot 2)|                                                |
+--------------------------+------------------------------------------------+
```

Sidebar 280 px, on the window colour. Rows are 40 px (Roomy), 36 (Snug) or 32 (Compact); a tab with a state line is 56 px. Spacing is on a 4 px grid.

## Elevation & Depth

Three levels: `e-1` (selected tab, page frame), `e-2` (ask card), `e-3` (capsule, popovers, command bar, floating sidebar). In dark the shadow carries a 1 px light edge so levels still read.

## Shapes

Controls 8 px, tabs and the frame 10 px, panels and popovers 14 px, capsule 16 px. Pills only for the "where" chip and toggles.

## Components

- **URL pill**: lock or "where" chip, host in 500, path muted, fades at the right edge.
- **Tab row**: favicon, title (fades at the edge, full on hover), tail icons (server for a box tab, speaker for audio). A state line under the title when an agent or an ask is involved.
- **Capsule**: who drives, what it is doing, stream health, and the hand-over buttons. Violet-neutral while an agent drives, teal while the person drives, amber when an agent asks.
- **Ask card**: docks above the space strip in the sidebar; in compact mode it floats at the edge.
- **Buttons**: ink primary, one per region; secondary on a neutral surface with a hairline; teal only for Take over.

## Do's and Don'ts

- Do keep colour for meaning. Don't add a brand accent.
- Do say where a tab runs with an icon and the box name. Don't badge local tabs: this Mac is the default.
- Do show what an agent is doing in words. Don't show a spinner instead.
- Do show addresses as origin and path only in records. Don't show query strings or field contents.
- Don't use ALL CAPS labels, coloured rails on list items, or more than two small monospace labels on a screen.

## Kept on purpose

Only the owner's own words; a refinement may not weaken them.
- 2026-12-13: "I liked Zen, that is my current browser."
- 2026-12-13: "i wanna it to be nice", and "i would love to use it as main browser".
- 2026-12-08: "it's all too small and not readable for me a bit / I should have possibility to increase zoom and other accessibility features".
- 2026-12-08: "it's too dense".
- 2026-11-15: "i love customization".

## Calls made by the designer

Not approved by the owner; each can be overturned.
- The primary button is ink, not a hue, so the four meaning colours stay unambiguous.
- Take over is teal although the person is not yet in control: it is the control that gives him control, as in the web UI.
- Local tabs carry no badge; box tabs carry a server icon in the tab and a "nickel" chip in the URL pill.
- Long tab titles fade at the edge instead of ending in an ellipsis; the full title shows on hover and in the URL pill.
- The command bar has a This Mac / nickel switch, and Option-Return opens on the box.
- Box tabs get no camera, microphone or password fill; the prompt says so and offers moving the tab to this Mac.
- A download an agent started on the box waits there until the person keeps or deletes it.
- Spaces tint only the chrome, with a small chroma, so the page frame stays the brightest or darkest thing.
- The hub-offline screen has one action (Try again); local tabs are not touched.
- SF Pro is not on the build machine; the shots use Inter in its place.
- Prices in the mockups use "грн", not the hryvnia sign: the sign has no glyph in the fonts on the build machine, and the app uses the system's currency format anyway.
- Key symbols (Command, Option, Shift, Return) are drawn as Lucide icons in the mockups, because the stand-in fonts lack those glyphs. The app uses the system's own glyphs.
- The Look setting previews the option under the pointer, not only the one selected, so a person can see a size before picking it.
