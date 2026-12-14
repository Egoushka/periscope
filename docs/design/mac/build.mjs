// Writes the static mockup pages (<screen>.html) from shared parts. Run: node docs/design/mac/build.mjs
// The pages are the deliverable; this file only keeps the sidebar, tabs and capsule identical across them.
import { writeFileSync } from 'node:fs';
import icons from './icons.mjs';

// Linux has no font with the Mac key symbols, so the mockups draw them as icons.
const keyIcons = { '&#8984;': 'command', '&#8997;': 'option', '&#8679;': 'arrow-big-up', '&#8617;': 'corner-down-left' };
const out = (name, html) => writeFileSync(new URL(`${name}.html`, import.meta.url), html.replace(/&#(8984|8997|8679|8617);/g, (e) => ic(keyIcons[e], 'key')));
const ic = (n, c = '') => {
  if (!icons[n]) throw new Error(`no icon ${n}`);
  return `<svg class="i ${c}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${icons[n]}</svg>`;
};
const page = (title, body, space = 'personal') => `<!doctype html>
<html lang="en" data-space="${space}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=1440">
<title>Periscope for Mac: ${title}</title>
<link rel="stylesheet" href="tokens.css">
<link rel="stylesheet" href="app.css">
</head>
<body><span id="dark" class="mark"></span><span id="light" class="mark"></span>
${body}
</body>
</html>
`;

// ---------- Sites ----------
const site = {
  wiki: ['--site-wiki', 'book-open'], gh: ['--site-gh', 'git-pull-request'], coffee: ['--site-coffee', 'coffee'],
  yt: ['--site-yt', 'circle-play'], mail: ['--site-mail', 'mail'], cal: ['--site-cal', 'calendar'],
  music: ['--site-music', 'headphones'], air: ['--site-air', 'plane'], docs: ['--site-docs', 'book-marked'],
  news: ['--site-news', 'newspaper'], notes: ['--site-docs', 'pen-line'], weather: ['--site-air', 'globe'],
  guide: ['--site-news', 'file-text'], tram: ['--site-cal', 'clock'], leaf: ['--site-music', 'leaf'],
  term: ['--site-gh', 'square-terminal'], tv: ['--site-yt', 'tv'], set: ['--site-gh', 'settings'],
  meet: ['--site-cal', 'video'], code: ['--site-gh', 'code'],
};
const fav = (s, c = '') => { const [col, i] = site[s]; return `<span class="fav ${c}" style="--fc: var(${col})">${ic(i)}</span>`; };

// ---------- Sidebar parts ----------
const tab = (o) => {
  const cls = ['tab', o.t2 && 'two', o.sel && 'sel', o.hov && 'hov', o.in && 'in', o.off && 'off', o.cls].filter(Boolean).join(' ');
  const lead = o.spin ? '<span class="fav" style="--fc: transparent"><span class="spin"></span></span>' : o.lead ?? fav(o.s, o.st || '');
  const tail = [o.audio && ic('volume-2', 's'), o.hub && ic(o.off ? 'cloud-off' : 'server', 's'), o.x && ic('x', 's'), o.tail].filter(Boolean).join('');
  return `<div class="${cls}">${lead}<span class="ttl"><span class="t1">${o.t1}</span>${o.t2 ? `<span class="t2 ${o.t2c || ''}">${o.t2}</span>` : ''}</span><span class="tail">${tail}</span></div>`;
};
const folder = (name, n, open) => `<div class="tab"><span class="fav" style="--fc: transparent; color: var(--win-muted)">${ic(open ? 'folder-open' : 'folder')}</span><span class="ttl"><span class="t1">${name}</span></span><span class="tail"><span class="fig">${n}</span>${ic(open ? 'chevron-down' : 'chevron-right', 's')}</span></div>`;
const newTab = `<div class="tab"><span class="fav" style="--fc: transparent; color: var(--win-muted)">${ic('plus')}</span><span class="ttl"><span class="t1" style="color: var(--win-muted)">New tab</span></span><span class="tail"></span></div>`;
const div = '<div class="div"></div>';

const url = (u) => `<div class="url${u.focus ? ' focus' : ''}">${u.hub ? `<span class="where"${u.off ? ' style="background: var(--bad-3); color: var(--bad-11)"' : ''}>${ic(u.off ? 'cloud-off' : 'server', 's')}<span>nickel</span></span>` : u.icon ? `<span class="lock">${ic(u.icon, 's')}</span>` : `<span class="lock">${ic('lock', 's')}</span>`}<span class="host">${u.host}</span><span class="path">${u.path || ''}</span></div>`;

const spacesList = [['personal', 'house'], ['work', 'briefcase'], ['reading', 'book-marked'], ['errands', 'list']];
const foot = (space = 'personal', right) => `<div class="sb-foot"><div class="spaces">${spacesList.map(([k, i]) => `<span class="sp${space === k ? ' on' : ''}" data-space="${k}">${ic(i)}</span>`).join('')}<span class="sp">${ic('plus')}</span></div><div class="foot-r">${right ?? `<span class="chipbtn agent">${ic('bot', 's')}<span class="fig">2</span></span>`}</div></div>`;

const sidebar = (o) => `<aside class="sb${o.cls ? ' ' + o.cls : ''}">
<div class="sb-top"><div class="tl"><i></i><i></i><i></i></div><div class="nav"><span class="ib">${ic(o.compact ? 'panel-left-close' : 'panel-left')}</span><span class="ib">${ic('arrow-left')}</span><span class="ib dim">${ic('arrow-right')}</span><span class="ib">${ic('rotate-cw')}</span></div></div>
${url(o.url)}
<div class="ess">${o.ess.map((e) => e === '-' ? '<span class="empty"></span>' : `<span${e.on ? ' class="on"' : ''}>${fav(e.s || e, 'lg')}</span>`).join('')}</div>
<div class="space">${ic(o.spaceIcon || 'house')}<b>${o.spaceName || 'Personal'}</b></div>
<div class="sb-list${o.full ? ' full' : ''}">${o.items.join('')}</div>
${o.extra || ''}
${foot(o.space, o.footRight)}
</aside>`;

const personalEss = ['mail', 'cal', 'music', 'yt', 'gh', 'news'];

// The Personal space as he leaves it: 2 pinned, a folder, 8 tabs.
const personal = (m = {}) => {
  const t = {
    wiki: { s: 'wiki', t1: 'Periscope - Wikipedia' },
    shop: { s: 'coffee', t1: 'Checkout - Kavarnia', hub: true, t2: 'Claude is filling in the address', t2c: 'agent', st: 'agent' },
    ci: { s: 'gh', t1: 'Actions - egoushka/periscope', hub: true },
    yt: { s: 'yt', t1: 'Rain on a tin roof, 3 hours - YouTube', audio: true },
    long: { s: 'guide', t1: 'How to build and align a two-mirror periscope at home from cardboard, a ruler and two pocket mirrors, with diagrams and a printable template - Instructables' },
    arc: { s: 'docs', t1: 'Arc in std::sync - Rust' },
    tram: { s: 'tram', t1: 'Tram 18 timetable - Kyiv transport' },
    leaf: { s: 'leaf', t1: 'Monstera care: light, water and repotting' },
  };
  for (const [k, v] of Object.entries(m)) t[k] = v === null ? null : { ...t[k], ...v };
  return [
    tab({ s: 'weather', t1: 'Kyiv weather' }),
    tab({ s: 'notes', t1: 'Notes: periscope ideas' }),
    folder('Trip to Lisbon', 3),
    div, newTab,
    ...['wiki', 'shop', 'ci', 'yt', 'long', 'arc', 'tram', 'leaf'].filter((k) => t[k]).map((k) => tab(t[k])),
  ];
};

// ---------- Floating capsule on a hub tab ----------
const health = (label = 'Smooth', ms = '38', icon = 'signal') => `<div class="health">${ic(icon, 's')}<span><b>${label}</b> <span class="fig">${ms} ms</span></span></div>`;
const capsule = (o) => `<div class="cap ${o.k || ''}"${o.style ? ` style="${o.style}"` : ''}><div class="who"><span class="av ${o.av}">${ic(o.avi, 'l')}</span><span><span class="nm">${o.nm}</span><span class="doing">${o.doing}</span></span></div>${o.health === false ? '' : `<span class="vr"></span>${o.health || health()}`}<span class="vr"></span><div style="display: flex; gap: var(--s-2)">${o.btns}</div></div>`;
const takeOver = `<span class="btn you">${ic('hand', 's')}<span>Take over</span></span>`;
const pause = `<span class="btn">${ic('pause', 's')}<span>Pause</span></span>`;
const pointer = (style, name = 'Claude') => `<span class="ptr" style="${style}">${ic('mouse-pointer-2')}<span class="who-l">${name}</span></span>`;

// ---------- Page stand-ins ----------
const wiki = () => `<div class="wk-top"><span class="wk-logo">Wikipedia</span><span class="wk-search">${ic('search', 's')}<span>Search Wikipedia</span></span></div>
<div class="wk">
<nav class="wk-toc"><b>Contents</b><a>(Top)</a><a>History</a><a>Mirror periscopes</a><a>Naval periscopes</a><a>In tanks and trenches</a><a>See also</a></nav>
<article class="wk-body">
<h1>Periscope</h1>
<p class="from">From Wikipedia, the free encyclopedia</p>
<figure class="wk-fig"><span class="pic">${ic('image', 'xl')}</span>A mirror periscope: light turns twice, once at each 45 degree mirror.</figure>
<p>A <b>periscope</b> lets an observer see over, around or through an obstacle without being in the line of sight. The simplest kind is a tube with a mirror at each end, both set at 45 degrees, so that light entering the top window turns twice and leaves at the eyepiece below.</p>
<p>Periscopes are used where looking directly would be dangerous or impossible: from a <a>submarine</a> below the surface, from inside an <a>armoured vehicle</a>, or from a trench.</p>
<h2>History</h2>
<p>In the 1430s <a>Johannes Gutenberg</a> sold small mirror periscopes to pilgrims at Aachen, so that they could see the relics over the heads of the crowd. In 1647 <a>Johannes Hevelius</a> described a periscope with lenses and called it a polemoscope.</p>
<h2>Mirror periscopes</h2>
<p>Two plane mirrors give an upright image with no magnification. The view is narrow, because the tube limits how much light reaches the eye, and it narrows further as the tube gets longer.</p>
</article>
</div>`;

const summary = `<aside class="sum"><h2>Your order</h2>
<div class="row"><span>Ethiopia Guji, washed<br><span class="muted">250 g, whole bean</span></span><span class="fig">420&nbsp;грн</span></div>
<div class="row"><span>Colombia Huila<br><span class="muted">1 kg, whole bean</span></span><span class="fig">1 380&nbsp;грн</span></div>
<div class="row"><span class="muted">Delivery, Nova Poshta</span><span class="fig">70&nbsp;грн</span></div>
<div class="row tot"><span>Total</span><span class="fig">1 870&nbsp;грн</span></div>
<div class="pbtn">Pay 1 870&nbsp;грн</div></aside>`;

const shopTop = `<div class="shop-top"><span class="shop-logo">${ic('coffee', 'l')}<span>Kavarnia</span></span><span class="muted" style="color: var(--page-muted)">Roasted in Lviv, shipped on Mondays</span></div>`;

const shop = (st) => {
  const delivery = st === 'agent'
    ? `<h2>Delivery</h2><div class="form">
<label><span class="lbl">Full name</span><span class="inp">Taras Melnyk</span></label>
<label><span class="lbl">Phone</span><span class="inp fig">067 123 4567</span></label>
<label class="wide"><span class="lbl">Street and house</span><span class="inp agent-at">vul. Sahaidachnoho 2<span class="caret"></span>${pointer('left: 196px; top: 22px')}</span></label>
<label><span class="lbl">Apartment</span><span class="inp ph">Optional</span></label>
<label><span class="lbl">City</span><span class="inp ph">City</span></label>
</div>`
    : `<div class="done-row"><span class="ok">${ic('circle-check')}</span><span class="grow">Delivery to vul. Sahaidachnoho 25, apt 14, Kyiv</span><a>Edit</a></div>`;
  const cvv = {
    agent: `<span class="inp ph cvv">3 digits</span><span class="fnote muted">${ic('lock', 's')}<span>Claude will ask you for this. It can't read or fill this field.</span></span>`,
    you: `<span class="inp you-at cvv"><span class="fig">&bull;&bull;</span><span class="caret"></span><span class="tagline you">${ic('eye-off', 's')}<span>Hidden from agents</span></span></span><span class="fnote you">${ic('shield-check', 's')}<span>Typed by you. Claude is not shown what is in this field.</span></span>`,
    ask: `<span class="inp ask-at ph cvv">3 digits<span class="tagline ask">${ic('hand', 's')}<span>Waiting for you</span></span></span><span class="fnote ask">${ic('lock', 's')}<span>Claude can't see or fill this field.</span></span>`,
  }[st];
  return `${shopTop}<div class="shop"><div><h1>Checkout</h1>${delivery}
<h2>Payment</h2>
<div class="saved">${ic('credit-card')}<span class="grow">Visa ending <span class="fig">4417</span>, expires <span class="fig">08/29</span></span><a>Change</a></div>
<label style="display: block; max-width: 400px"><span class="lbl">Security code (CVV)</span>${cvv}</label>
</div>${summary}</div>`;
};

const ghActions = (watch) => `<div class="gh-top">${ic('git-pull-request')}<span>egoushka / <b>periscope</b></span></div>
<div class="gh-tabs"><span>${ic('code', 's')}Code</span><span>${ic('circle-dot', 's')}Issues</span><span>${ic('git-pull-request', 's')}Pull requests</span><span class="on">${ic('circle-play', 's')}Actions</span></div>
<div class="gh-body"><h2>All workflows</h2><div class="runs">
<div class="run${watch ? ' watch' : ''}"><span class="go">${ic('circle-dot')}</span><span><b>design: Mac app mockups</b><span class="sub">ci #142, e2e on lightpanda running</span></span><span class="when fig">3 min</span></div>
<div class="run"><span class="ok">${ic('circle-check')}</span><span><b>fix(driver): drop clipboard chords</b><span class="sub">ci #141, all four engines</span></span><span class="when fig">2 h</span></div>
<div class="run"><span class="bad">${ic('circle-alert')}</span><span><b>e2e: focus after a label click</b><span class="sub">ci #140, failed on lightpanda</span></span><span class="when">yesterday</span></div>
<div class="run"><span class="ok">${ic('circle-check')}</span><span><b>ui: check the build against the CSP</b><span class="sub">ci #139</span></span><span class="when">yesterday</span></div>
</div></div>`;

const docs = () => `<div class="docs"><span class="crumb">std::sync</span><h1>Struct Arc</h1>
<p>A thread-safe reference-counting pointer. <code>Arc</code> stands for Atomically Reference Counted.</p>
<pre>use std::sync::Arc;
use std::thread;

let five = Arc::new(5);
for _ in 0..10 {
    let five = Arc::clone(&amp;five);
    thread::spawn(move || println!("{five:?}"));
}</pre>
<h2>Thread safety</h2>
<p>Unlike <code>Rc</code>, <code>Arc</code> counts its references with atomic operations, so a value can be shared between threads. Atomic operations cost more than plain memory access, so keep <code>Rc</code> for data that stays on one thread.</p></div>`;

const product = () => `${shopTop}<div class="prod"><div class="pic">${ic('coffee')}</div><div>
<span class="muted">Single origin, washed</span><h1>Ethiopia Guji</h1><span class="price fig">420&nbsp;грн</span> <span class="muted">for 250 g</span>
<div class="notes"><span>Peach</span><span>Jasmine</span><span>Black tea</span></div>
<p class="muted" style="margin: 0">Grown at 2 100 m by smallholders around Shakiso, washed and dried on raised beds. Roasted light for filter.</p>
<div class="pbtn">Add to cart</div></div></div>`;

const win = (sb, main, o = {}) => `<div class="win${o.cls ? ' ' + o.cls : ''}"${o.space ? ` data-space="${o.space}"` : ''}>${sb}${main}${o.after || ''}</div>`;

// ================= Screens =================

// 1 main-local
out('main-local', page('Local tab', win(sidebar({
  url: { host: 'en.wikipedia.org', path: '/wiki/Periscope' }, ess: personalEss,
  items: personal({ wiki: { sel: true } }),
}), `<main class="frame">${wiki()}</main>`)));

// 2 hub-agent
out('hub-agent', page('Hub tab, agent driving', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/checkout', hub: true }, ess: personalEss,
  items: personal({ shop: { sel: true } }),
}), `<main class="frame agent">${shop('agent')}${capsule({ av: 'agent', avi: 'bot', nm: 'Claude is driving', doing: 'Order coffee beans: filling in the delivery address', btns: pause + takeOver })}</main>`)));

// 3 hub-you
out('hub-you', page('Hub tab, you in control', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/checkout/payment', hub: true }, ess: personalEss,
  items: personal({ shop: { sel: true, t2: 'You have control', t2c: 'you', st: 'you' } }),
}), `<main class="frame you">${shop('you')}${capsule({ k: 'you', av: 'you', avi: 'hand', nm: 'You have control', doing: 'Claude waits. What you type here is not shown to it.', btns: `<span class="btn ink">${ic('undo-2', 's')}<span>Hand back</span></span>` })}</main>`)));

// 4 ask (arriving while he reads another tab) and ask-open
const askCard = `<div class="askcard"><div class="top"><span class="av ask">${ic('hand', 'l')}</span><span><span class="nm">Claude needs you</span><p>Type the security code for the card ending <span class="fig">4417</span> on Kavarnia. It can't see that field.</p></span></div><div class="acts"><span class="btn ink sm">Open</span><span class="btn ghost sm">Later</span></div></div>`;
out('ask', page('An ask arrives', win(sidebar({
  url: { host: 'en.wikipedia.org', path: '/wiki/Periscope' }, ess: personalEss,
  items: personal({ wiki: { sel: true }, shop: { t2: 'Needs you: security code', t2c: 'ask', st: 'ask' }, tram: null, leaf: null }),
  extra: askCard,
  footRight: `<span class="chipbtn ask">${ic('hand', 's')}<span class="fig">1</span></span>`,
}), `<main class="frame">${wiki()}</main>`)));

out('ask-open', page('An ask opened', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/checkout/payment', hub: true }, ess: personalEss,
  items: personal({ shop: { sel: true, t2: 'Needs you: security code', t2c: 'ask', st: 'ask' } }),
  footRight: `<span class="chipbtn ask">${ic('hand', 's')}<span class="fig">1</span></span>`,
}), `<main class="frame ask">${shop('ask')}${capsule({ k: 'ask', av: 'ask', avi: 'hand', nm: 'Claude asks you', doing: 'Type the security code for the card ending 4417. Claude can’t see this field.', health: false, btns: `<span class="btn">Decline</span>` + `<span class="btn you">${ic('hand', 's')}<span>Take over to type</span></span>` })}</main>`)));

// 5 command bar
const res = (lead, t, sub, right, hl) => `<div class="mi two${hl ? ' hl' : ''}">${lead}<span><span>${t}</span><span class="sub">${sub}</span></span><span class="k">${right}</span></div>`;
out('command-bar', page('Command bar', win(sidebar({
  url: { host: 'en.wikipedia.org', path: '/wiki/Periscope' }, ess: personalEss,
  items: personal({ wiki: { sel: true } }),
}), `<main class="frame">${wiki()}</main>`, {
  after: `<div class="veil"></div><div class="pop cmd">
<div class="cmd-in">${ic('search', 'l')}<span class="typed">github<span class="caret"></span></span><span class="on-seg"><span class="on">${ic('laptop', 's')}This Mac</span><span>${ic('server', 's')}nickel</span></span></div>
<div class="cmd-res">
<div class="mhead">Open tabs</div>
${res(fav('gh'), 'Actions - egoushka/periscope', `<span style="display: inline-flex; align-items: center; gap: var(--s-1)">${ic('server', 's')}On nickel</span>`, 'Switch to tab', true)}
${res(fav('gh'), 'Pull requests - egoushka/periscope', 'In Work', 'Switch to tab')}
<div class="mhead">On the box</div>
${res(`<span class="fav" style="--fc: var(--n-4); color: var(--n-12)">${ic('server')}</span>`, 'Open github.com on the box', 'Runs on nickel, so agents can work in it while this Mac sleeps', '<kbd>&#8997;</kbd> <kbd>&#8617;</kbd>')}
<div class="mhead">History</div>
${res(fav('gh'), 'egoushka/periscope: a browser an agent drives while you watch', 'github.com/egoushka/periscope, yesterday', '')}
${res(fav('gh'), 'GitHub status', 'githubstatus.com, last week', '')}
<div class="mhead">Search</div>
${res(`<span class="fav" style="--fc: var(--n-4); color: var(--n-12)">${ic('globe')}</span>`, 'Search the web for “github”', 'DuckDuckGo', '<kbd>&#8984;</kbd> <kbd>&#8617;</kbd>')}
</div>
<div class="cmd-foot"><span><kbd>&#8593;</kbd><kbd>&#8595;</kbd>Move</span><span><kbd>&#8617;</kbd>Open</span><span><kbd>&#8997;</kbd><kbd>&#8617;</kbd>Open on the box</span><span><kbd>esc</kbd>Close</span></div>
</div>`,
})));

// 6 split
out('split', page('Split view', win(sidebar({
  url: { host: 'en.wikipedia.org', path: '/wiki/Periscope' }, ess: personalEss,
  items: [
    ...personal({ wiki: null, ci: null }).slice(0, 5),
    tab({ sel: true, lead: `<span class="fav" style="--fc: transparent; color: var(--win-muted)">${ic('columns-2')}</span>`, t1: 'Periscope and Actions', t2: 'Split: this Mac and nickel', tail: '' }),
    ...personal({ wiki: null, ci: null }).slice(5),
  ],
}), `<div class="split">
<section class="frame"><div class="pbar">${ic('lock', 's')}<span class="host">en.wikipedia.org</span><span class="grow"></span><span class="ib">${ic('ellipsis', 's')}</span></div><div class="pane-body">${wiki()}</div></section>
<section class="frame agent"><div class="pbar"><span class="where">${ic('server', 's')}<span>nickel</span></span><span class="host">github.com</span><span class="grow"></span><span class="ib">${ic('ellipsis', 's')}</span></div><div class="pane-body">${ghActions(true)}${capsule({ av: 'agent', avi: 'bot', nm: 'Claude is watching', doing: 'Check CI on periscope', health: health('Smooth', '41'), btns: takeOver, style: 'bottom: var(--s-4)' })}</div></section>
</div>`)));

// 7 spaces (Work) with the switcher, and spaces-move (tab context menu)
const workItems = [
  tab({ s: 'gh', t1: 'Pull requests - egoushka/periscope' }),
  tab({ s: 'term', t1: 'Land service log' }),
  folder('Periscope 0.9 release', 3, true),
  tab({ s: 'notes', t1: 'Release notes draft', in: true }),
  tab({ s: 'gh', t1: 'Milestone 0.9 - egoushka/periscope', in: true }),
  tab({ s: 'code', t1: 'Changelog, v0.8 to main', in: true }),
  div, newTab,
  tab({ s: 'docs', t1: 'Arc in std::sync - Rust', sel: true }),
  tab({ s: 'gh', t1: 'CI run 142 - GitHub Actions', hub: true, t2: 'Claude is watching the e2e job', t2c: 'agent', st: 'agent' }),
  tab({ s: 'docs', t1: 'tokio::sync::watch - Rust' }),
];
const swRow = (k, i, name, n, on) => `<div class="mi sw-row${on ? ' hl' : ''}" data-space="${k}"><span class="swi">${ic(i)}</span><span>${name}</span><span class="fig">${on ? ic('check', 's') : n}</span></div>`;
out('spaces', page('Spaces', win(sidebar({
  url: { host: 'doc.rust-lang.org', path: '/std/sync/struct.Arc.html' }, ess: ['gh', 'mail', 'cal', 'term', 'docs', 'code'],
  spaceIcon: 'briefcase', spaceName: 'Work', space: 'work', items: workItems,
  extra: `<div class="pop" style="left: var(--s-3); bottom: 56px; width: 264px">
<div class="mhead">Spaces</div>
${swRow('personal', 'house', 'Personal', '11', false)}
${swRow('work', 'briefcase', 'Work', '', true)}
${swRow('reading', 'book-marked', 'Reading', '6', false)}
${swRow('errands', 'list', 'Errands', '0', false)}
<div class="msep"></div>
<div class="mi">${ic('plus')}<span>New space</span><span class="k"></span></div>
<div class="mi">${ic('palette')}<span>Icon and tint</span><span class="k"></span></div>
</div>`,
}), `<main class="frame">${docs()}</main>`, { space: 'work' }), 'work'));

out('spaces-move', page('Move a tab between this Mac and the box', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/beans/ethiopia-guji' }, ess: personalEss,
  items: personal({ wiki: { s: 'coffee', t1: 'Ethiopia Guji - Kavarnia', sel: true }, shop: null }),
  extra: `<div class="pop" style="left: 236px; top: 388px; width: 340px; z-index: 3">
<div class="mi">${ic('plus')}<span>New tab below</span><span class="k">&#8984;T</span></div>
<div class="mi">${ic('pin')}<span>Pin tab</span><span class="k"></span></div>
<div class="mi">${ic('columns-2')}<span>Split with another tab</span><span class="k"></span></div>
<div class="mi">${ic('copy')}<span>Copy link</span><span class="k">&#8679;&#8984;C</span></div>
<div class="msep"></div>
<div class="mi two hl">${ic('server')}<span><span>Move to the box</span><span class="sub">Runs on nickel and keeps going while this Mac sleeps. Takes the address and this site's sign-in; passkeys stay here.</span></span><span class="k"></span></div>
<div class="mi">${ic('bot')}<span>Move to the box and share</span><span class="k"></span></div>
<div class="mi">${ic('layers')}<span>Move to space</span><span class="k">${ic('chevron-right', 's')}</span></div>
<div class="msep"></div>
<div class="mi">${ic('x')}<span>Close tab</span><span class="k">&#8984;W</span></div>
</div>`,
}), `<main class="frame">${product()}</main>`)));

// 8 agents panel
const holds = (s, t, hub = true) => `<span>${fav(s)}<span>${t}</span>${hub ? ic('server', 's') : ''}</span>`;
out('agents', page('Agents', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/checkout', hub: true }, ess: personalEss,
  items: personal({ shop: { sel: true } }),
  footRight: `<span class="chipbtn agent" style="background: var(--win-sel); box-shadow: var(--e-1)">${ic('bot', 's')}<span class="fig">2</span></span>`,
}), `<main class="frame agent">${shop('agent')}</main>`, {
  cls: 'with-ap',
  after: `<aside class="ap">
<div class="ap-top"><h2>Agents</h2><span class="ib">${ic('x')}</span></div>
<div class="ap-sec">
<div class="ag sel"><div class="who"><span class="av agent">${ic('bot', 'l')}</span><span style="flex: 1"><span class="nm">Order coffee beans</span><span class="doing">Filling in the delivery address</span></span><span class="state agent-s">Driving</span></div>
<div class="holds">${holds('coffee', 'Checkout - Kavarnia')}</div>
<div class="acts"><span class="btn sm">${ic('eye', 's')}<span>Watch</span></span>${takeOver.replace('btn you', 'btn you sm')}</div></div>
<div class="ag"><div class="who"><span class="av agent">${ic('bot', 'l')}</span><span style="flex: 1"><span class="nm">Compare flights to Lisbon</span><span class="doing">Reading fares in 2 tabs</span></span><span class="state agent-s">Working</span></div>
<div class="holds">${holds('air', 'Kyiv to Lisbon, 14 to 21 March')}${holds('air', 'Lisbon fares, flexible dates')}</div></div>
<div class="ag"><div class="who"><span class="av" style="background: var(--win-well); color: var(--win-muted)">${ic('bot', 'l')}</span><span style="flex: 1"><span class="nm">Check CI on periscope</span><span class="doing">Done at <span class="fig">14:02</span>. All checks passed.</span></span><span class="state done-s">Done</span></div></div>
</div>
<div class="ap-sec"><p class="ap-h">Tabs you share</p>
<div class="share">${fav('coffee')}<span><span>Checkout - Kavarnia</span><span class="t2 agent">Held by Order coffee beans</span></span><span class="tog on"></span></div>
<div class="share">${fav('gh')}<span><span>Actions - egoushka/periscope</span><span class="t2">Free</span></span><span class="tog on"></span></div>
<div class="share">${fav('wiki')}<span><span>Periscope - Wikipedia</span><span class="t2">On this Mac. Move it to the box to share.</span></span><span class="btn sm">Move</span></div>
</div>
<div class="ap-sec"><p class="ap-h">Record: Order coffee beans</p>
<ul class="rec">
<li><time>14:01</time><span>Opened <span class="o">kavarnia.ua/beans/ethiopia-guji</span></span></li>
<li><time>14:02</time><span>Clicked Add to cart</span></li>
<li><time>14:03</time><span>Opened <span class="o">kavarnia.ua/checkout</span></span></li>
<li><time>14:04</time><span>Typed into Full name and Phone</span></li>
<li class="now"><time>14:04</time><span>Typing into Street and house</span></li>
</ul>
<p class="note" style="margin: var(--s-3) 0 0; color: var(--win-muted)">Sites and paths only; typed text is not kept.</p>
</div>
<div class="ap-foot"><span class="btn sm">Stop sharing</span><span class="btn sm ghost" style="color: var(--bad-11)">Stop agent</span></div>
</aside>`,
})));

// 9a first run
out('first-run', page('First run: pair this Mac', win(sidebar({
  url: { host: '', path: 'Search or type an address', icon: 'search' }, ess: ['-', '-', '-', '-', '-', '-'],
  items: [newTab], footRight: '',
}), `<main class="frame app"><div class="fr"><div>
<h1 class="sr">Connect to your hub</h1>
<div class="stack" style="max-width: none"><h1 aria-hidden="true">Connect this Mac to your hub</h1><p>Hub tabs run on your box, where agents can work while you watch and take over. Tabs on this Mac work with or without it.</p></div>
<ol class="steps">
<li class="done"><span class="num">${ic('check', 's')}</span><span><b>Hub address</b><p>The box that runs your hub tabs.</p><span class="field">${ic('server', 's')}<span>nickel.example.ts.net</span></span></span></li>
<li class="done"><span class="num">${ic('check', 's')}</span><span><b>Sign in on the hub</b><p>Opens the hub's sign-in in a tab on this Mac. You type your password there; no agent sees or types it.</p></span></li>
<li><span class="num">3</span><span><b>Check the code</b><p>Your hub shows a code too. Pair only if the two match.</p><span class="code">K7F 29Q</span></span></li>
</ol>
<div class="fr-acts"><span class="btn ink lg">${ic('link', 's')}<span>Pair this Mac</span></span><span class="btn ghost lg">Not now, use this Mac only</span></div>
</div>
<div class="diagram"><div class="dg">
<div class="node"><span class="av">${ic('laptop')}</span><b>This Mac</b><span class="cap-l">Local tabs, your passwords and passkeys</span></div>
<span class="wire"></span>
<div class="node"><span class="av">${ic('server')}</span><b>nickel</b><span class="cap-l">Hub tabs, where agents work while you watch</span></div>
</div></div>
</div></main>`)));

// 9b hub offline
out('hub-offline', page('Hub offline', win(sidebar({
  url: { host: 'kavarnia.ua', path: '/checkout', hub: true, off: true }, ess: personalEss,
  items: personal({ shop: { sel: true, off: true, t2: 'Box unreachable', t2c: 'bad', st: '' }, ci: { off: true, t2: 'Box unreachable', t2c: 'bad' } }),
  footRight: `<span class="chipbtn bad">${ic('cloud-off', 's')}<span>Offline</span></span>`,
}), `<main class="frame app"><div class="centre"><div class="stack">
<span class="av bad xl">${ic('cloud-off')}</span>
<h1>nickel can't be reached</h1>
<p class="strong">This tab runs on your box. This Mac lost the link at <span class="fig">14:07</span>; if the box is up, the tab and its agent carry on there.</p>
<p>Tabs on this Mac keep working.</p>
<span class="btn ink lg">${ic('refresh-cw', 's')}<span>Try again</span></span>
<span class="note">Also trying on its own. Last try <span class="fig">14:09</span>.</span>
</div></div></main>`)));

// 10 settings: look
const seg = (opts, on, hov = -1) => `<span class="seg">${opts.map((o, i) => `<span${i === on ? ' class="on"' : i === hov ? ' class="hov"' : ''}>${o}</span>`).join('')}${hov >= 0 ? `<span class="cursor">${ic('mouse-pointer-2')}</span>` : ''}</span>`;
const row = (b, note, ctl) => `<div class="set-row"><span><b>${b}</b>${note ? `<span class="note">${note}</span>` : ''}</span><span class="ctl">${ctl}</span></div>`;
out('settings-look', page('Settings: look', win(sidebar({
  url: { host: 'Settings', path: ' / Look', icon: 'settings' }, ess: personalEss,
  items: [...personal({ leaf: null }).slice(0, 5), tab({ s: 'set', t1: 'Settings: Look', sel: true }), ...personal({ leaf: null, tram: null }).slice(5)],
}), `<main class="frame app"><div class="set"><div>
<h1 style="font-size: var(--t-page); line-height: var(--lh-page); font-weight: var(--w-figure); margin: 0">Look</h1>
<p style="margin: var(--s-2) 0 0; color: var(--n-11)">A setting changes the whole app at once; point at an option to preview it.</p>
<div class="set-rows">
${row('Text size', 'Every label and tab title', seg([`${ic('a-large-small', 's')}Default`, 'Larger', 'Largest'], 0, 1))}
${row('Contrast', '', seg(['Standard', 'More'], 0))}
${row('Density', 'Space between tabs and rows', seg(['Roomy', 'Snug', 'Compact'], 0))}
${row('Sidebar side', '', seg([`${ic('panel-left', 's')}Left`, 'Right'], 0))}
${row('Compact mode', 'Hide the sidebar; it shows when the pointer meets the edge', '<span class="tog"></span>')}
${row('Reduce motion', 'Follows macOS unless you set it here', seg(['Follow macOS', 'On', 'Off'], 0))}
${row('Theme', '', seg([`${ic('monitor', 's')}System`, `${ic('sun', 's')}Light`, `${ic('moon', 's')}Dark`], 0))}
${row('Space tint', 'For Personal', `<span class="sw on" data-space="personal"></span><span class="sw" data-space="work"></span><span class="sw" data-space="reading"></span><span class="sw" data-space="errands"></span><span class="btn sm">${ic('palette', 's')}<span>Custom</span></span>`)}
</div></div>
<aside class="pv"><div class="pv-h"><b>Preview</b><span class="note">Pointing at Larger</span></div>
<div class="pv-win">${url({ host: 'kavarnia.ua', path: '/checkout', hub: true })}
${tab({ s: 'wiki', t1: 'Periscope - Wikipedia' })}
${tab({ s: 'coffee', t1: 'Checkout - Kavarnia', hub: true, t2: 'Claude is filling in the address', t2c: 'agent', st: 'agent', sel: true })}
${tab({ s: 'yt', t1: 'Rain on a tin roof - YouTube', audio: true })}
<div class="pv-page"><p>A periscope lets an observer see over an obstacle without being in the line of sight.</p></div>
</div></aside>
</div></main>`)));

// 11 compact
out('compact', page('Compact mode', win(`<span class="edge"></span>`, `<main class="frame" style="margin: var(--frame-gap)">${wiki()}</main>`, {
  cls: 'no-sb',
  after: sidebar({
    cls: 'float', compact: true, url: { host: 'en.wikipedia.org', path: '/wiki/Periscope' }, ess: personalEss,
    items: personal({ wiki: { sel: true } }),
  }) + `<span class="cursor" style="left: 4px; top: 452px">${ic('mouse-pointer-2')}</span>`,
})));

// 12 states sheet
const vig = (title, note, body, space) => `<section class="vig"><h2>${title}</h2><p>${note}</p><div class="vbox"${space ? ` data-space="${space}"` : ''}>${body}</div></section>`;
out('states', page('States', `<div class="board">
<h1>States</h1><p>Each part at real size, in the state it is rarely seen in.</p>
<div class="vigs">
${vig('Empty space', 'A new space shows one way forward.', `<div class="space" style="margin: 0">${ic('list')}<b>Errands</b></div>
<div class="empty-sp"><span class="av l">${ic('plus', 'l')}</span><b>Nothing open in Errands</b><p>Tabs you open here stay here. Pin the ones you come back to.</p><span class="btn sm">New tab <kbd>&#8984;T</kbd></span></div>
${foot('errands', '')}`, 'errands')}
${vig('Tab loading', 'The favicon turns; a thin line in the space tint runs along the top.', `${tab({ spin: true, t1: 'tram.kyiv.ua', t2: 'Loading', sel: true })}${tab({ s: 'leaf', t1: 'Monstera care: light, water and repotting' })}
<div class="stub frame" style="margin-top: var(--s-2)"><span class="progress" style="width: 42%"></span></div>`)}
${vig('Tab crashed', 'Only this tab stopped; it says so and offers one way back.', `${tab({ s: 'yt', t1: 'Rain on a tin roof - YouTube', t2: 'Stopped', t2c: 'bad', sel: true })}
<div class="frame app" style="margin-top: var(--s-2); padding: var(--s-6)"><div class="stack" style="gap: var(--s-3)"><span class="av bad">${ic('triangle-alert', 'l')}</span><b>This tab stopped</b><p class="note" style="font-size: var(--t-small)">The page ran out of memory and macOS ended it. Other tabs were not affected.</p><span class="btn ink sm">${ic('rotate-cw', 's')}<span>Reload tab</span></span></div></div>`)}
${vig('Download in progress', 'A download an agent started on the box waits for you.', `<div class="pop">
<div class="dl"><span style="color: var(--n-11)">${ic('file-down')}</span><span><b>periscope-0.9.0-mac.dmg</b><span class="sub"><span class="fig">48</span> of <span class="fig">112</span> MB, about a minute left</span><span class="bar" style="display: block"><span style="width: 43%"></span></span></span><span class="ib">${ic('x', 's')}</span></div>
<div class="dl"><span style="color: var(--agent-11)">${ic('bot')}</span><span><b>kavarnia-invoice-1042.pdf</b><span class="sub">Saved on nickel by Order coffee beans</span><span class="acts"><span class="btn ink sm">Keep on this Mac</span><span class="btn sm">Delete</span></span></span><span></span></div>
<div class="dl"><span style="color: var(--n-11)">${ic('file-text')}</span><span><b>lisbon-itinerary.pdf</b><span class="sub">Done, <span class="fig">240</span> KB</span></span><span class="ib">${ic('folder-open', 's')}</span></div>
</div>`)}
${vig('Camera permission', 'Asked from the address pill; never in a tab on the box.', `${url({ host: 'meet.jit.si', path: '/periscope-standup', focus: true })}
<div class="pop" style="margin-top: var(--s-2)"><span class="pop-h">meet.jit.si wants to use your camera</span><div class="cam">${ic('camera', 'xl')}</div>
<label class="chk"><input type="checkbox">Remember for this site</label>
<div class="pop-acts"><span class="btn sm">Don't allow</span><span class="btn ink sm">Allow</span></div>
<p class="pop-p" style="margin-top: var(--s-3)">Tabs on nickel get no camera or microphone. Move the tab to this Mac to use them.</p></div>`)}
${vig('Password fill offer', 'Passwords fill only on this Mac. A tab on the box asks you to take over.', `<span class="lbl" style="color: var(--win-muted)">Username or email</span><span class="field focus">${ic('user', 's')}<span></span></span>
<div class="pop" style="margin-top: var(--s-2)"><div class="mi two hl">${ic('key-round')}<span><span>egoushka</span><span class="sub">github.com, from Passwords</span></span><span class="k"></span></div><div class="mi">${ic('list')}<span>Other passwords</span><span class="k"></span></div></div>
<p class="fnote" style="color: var(--win-muted)">${ic('lock', 's')}<span>On a tab on nickel: Take over and type it, or move the tab here.</span></p>`)}
${vig('Long content', 'Titles fade at the edge; hovering shows the whole title. Record lines wrap.', `${tab({ s: 'guide', t1: 'How to build and align a two-mirror periscope at home from cardboard, a ruler and two pocket mirrors', sel: true })}
<div class="pop tip">How to build and align a two-mirror periscope at home from cardboard, a ruler and two pocket mirrors</div>
${tab({ s: 'gh', t1: 'Actions - egoushka/periscope - design: Mac app mockups, run 142, job e2e on lightpanda', hub: true, t2: 'Claude is reading the log of the lightpanda job, step 14 of 22', t2c: 'agent', st: 'agent' })}
<ul class="rec" style="margin-top: var(--s-2); padding: 0 var(--s-2)"><li><time>14:12</time><span>Opened <span class="o">github.com/egoushka/periscope/actions/runs/142/job/e2e-lightpanda/steps/14/log</span></span></li></ul>`)}
${vig('Ask while the sidebar is hidden', 'In compact mode the ask floats at the sidebar edge.', `<div class="stub" style="height: 200px; background: var(--page-bg)"><div class="askcard" style="position: absolute; left: var(--s-2); bottom: var(--s-2); width: 300px; margin: 0">${askCard.replace('<div class="askcard">', '').replace(/<\/div>$/, '')}</div></div>`)}
${vig('Choppy stream', 'Stream health says what it means for taking over.', `<div class="stub" style="height: 200px"><div class="cap" style="bottom: var(--s-4); gap: var(--s-3)"><div class="who"><span class="av agent">${ic('bot', 'l')}</span><span><span class="nm">Claude is driving</span><span class="doing">Order coffee beans</span></span></div><span class="vr"></span>${health('Choppy', '420', 'signal-low')}</div></div>
<p class="fnote" style="color: var(--win-muted)">${ic('circle-alert', 's')}<span>Taking over may lag until the link settles.</span></p>`)}
</div></div>`));

console.log('ok');
