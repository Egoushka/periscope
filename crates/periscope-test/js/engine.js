// Locator engine and waiting rules of the test library. One function, called once per document as
// `(this file)(walker, config)`: `W` is the driver's page script (it supplies role and accessible-name code, so a
// role means the same here and in a snapshot) and `cfg` holds `testId`, the attribute `getByTestId` reads.
//
// Nothing here owns a clock. A wait is a promise that settles when the page satisfies it, woken by animation
// frames, mutation observers and visibility events; the caller holds the deadline and cancels by token.
(function (W, cfg) {
  'use strict';
  const NS = '__periscopeTest';
  if (Object.prototype.hasOwnProperty.call(globalThis, NS)) return;

  const SKIP_TEXT = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'HEAD', 'TITLE', 'META', 'LINK', 'TEMPLATE']);
  const FILL_DIRECT = new Set(['date', 'time', 'datetime-local', 'month', 'week', 'color', 'range']);
  const NOT_FILLABLE = new Set(['checkbox', 'radio', 'button', 'submit', 'reset', 'image', 'file', 'hidden']);
  const waiters = new Map();
  // The browser's own frames: a page under `page.clock` has others, which may stand still.
  const { requestAnimationFrame, cancelAnimationFrame } = globalThis.__periscopeClock?.native ?? globalThis;

  class Fail extends Error {
    constructor(kind, message) { super(message); this.kind = kind; }
  }
  // A condition that may clear by itself: the wait goes on and the reason is kept for the timeout message.
  class Retry extends Error {}

  const norm = (s) => String(s == null ? '' : s).replace(/\s+/g, ' ').trim();
  const parentOf = (n) => n.parentElement || (n.parentNode && n.parentNode.host) || null;

  function* deepElements(root) {
    if (root.shadowRoot) yield* deepElements(root.shadowRoot);
    for (const el of root.querySelectorAll('*')) {
      yield el;
      if (el.shadowRoot) yield* deepElements(el.shadowRoot);
    }
  }

  // Playwright's `:visible`, which no browser knows. A selector that has it is matched here, from the last part back.
  const VISIBLE = /:visible(?![\w-])/;

  // Cuts at every separator `sep(text, i)` measures (its length, 0 for none) outside strings, brackets and escapes.
  // Returns [part, separator, part, ...].
  function cut(text, sep) {
    const out = [];
    let from = 0, depth = 0, quote = '';
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (c === '\\') { i++; continue; }
      if (quote) { if (c === quote) quote = ''; continue; }
      if (c === '"' || c === "'") { quote = c; continue; }
      const n = depth ? 0 : sep(text, i);
      if (n) { out.push(text.slice(from, i), text.slice(i, i + n)); from = i + n; i = from - 1; continue; }
      if (c === '(' || c === '[') depth++;
      else if (c === ')' || c === ']') depth--;
    }
    out.push(text.slice(from));
    return out;
  }
  const measure = (re) => (text, i) => { re.lastIndex = i; const m = re.exec(text); return m ? m[0].length : 0; };

  // `div:visible > a, b` as [[{ css, visible, nested }, '>', {...}], [{...}]].
  function parseVisible(selector) {
    const wrong = (why) => new Fail('invalid', 'invalid selector "' + selector + '": ' + why);
    const compound = (text) => {
      if (!text) throw wrong('a part is empty');
      const c = { css: '', visible: false, scope: false, nested: [] };
      cut(text, measure(/:visible(?![\w-])|:scope(?![\w-])/y)).forEach((part, i) => {
        if (i % 2) { if (part === ':scope') c.scope = true; else c.visible = true; return; }
        const pieces = cut(part, (t, j) => {
          const m = /^:(not|is|where|has)\(/i.exec(t.slice(j, j + 7));
          if (!m) return 0;
          const end = cut(t.slice(j + m[0].length), (s, k) => (s[k] === ')' ? s.length - k : 0))[0].length;
          return m[0].length + end + 1;
        });
        pieces.forEach((piece, k) => {
          if (k % 2 === 0 || !VISIBLE.test(piece)) { c.css += piece; return; }
          const open = piece.indexOf('(');
          const name = piece.slice(1, open).toLowerCase();
          if (name === 'has') throw wrong(':visible inside :has() is not supported; use locator.filter({ has })');
          c.nested.push({ not: name === 'not', list: parseVisible(piece.slice(open + 1, -1)) });
        });
      });
      c.css = c.css || '*';
      try { document.createDocumentFragment().querySelector(c.css); } catch (e) { throw wrong(e.message); }
      return c;
    };
    return cut(selector, measure(/,/y)).filter((_, i) => i % 2 === 0).map((one) =>
      cut(one.trim(), measure(/\s*[>+~]\s*|\s+/y)).map((part, i) => (i % 2 ? part.trim() || ' ' : compound(part))));
  }

  function fits(el, chain, scope, at = chain.length - 1) {
    const c = chain[at];
    if (c.scope && el !== scope) return false;
    if (!el.matches(c.css) || (c.visible && !isVisible(el))) return false;
    if (!c.nested.every((n) => n.list.some((l) => fits(el, l, scope)) !== n.not)) return false;
    if (at === 0) return true;
    const how = chain[at - 1];
    const next = (e) => (how === '>' || how === ' ' ? e.parentElement : e.previousElementSibling);
    for (let e = next(el); e; e = next(e)) {
      if (fits(e, chain, scope, at - 2)) return true;
      if (how === '>' || how === '+') return false;
    }
    return false;
  }

  function queryDeep(root, selector) {
    const out = [];
    const parsed = VISIBLE.test(selector) ? parseVisible(selector) : null;
    const walk = (r) => {
      let found;
      if (parsed) found = Array.from(r.querySelectorAll('*')).filter((el) => parsed.some((chain) => fits(el, chain, root === document ? document.documentElement : root)));
      else {
        try { found = r.querySelectorAll(selector); } catch (e) { throw new Fail('invalid', 'invalid selector "' + selector + '": ' + e.message); }
      }
      for (const e of found) out.push(e);
      if (r.shadowRoot) walk(r.shadowRoot);
      for (const h of r.querySelectorAll('*')) if (h.shadowRoot) walk(h.shadowRoot);
    };
    walk(root);
    return out;
  }

  // m: { kind: 'exact' | 'contains' | 'regex', value, ignoreCase, flags }. Text matches see whitespace collapsed.
  function matcher(m, normalise) {
    if (m.kind === 'regex') {
      const re = new RegExp(m.value, (m.flags || '').replace(/[gy]/g, ''));
      return (s) => re.test(normalise ? norm(s) : String(s));
    }
    const ic = !!m.ignoreCase;
    const want0 = normalise ? norm(m.value) : String(m.value);
    const want = ic ? want0.toLowerCase() : want0;
    return (s) => {
      let got = normalise ? norm(s) : String(s);
      if (ic) got = got.toLowerCase();
      return m.kind === 'exact' ? got === want : got.includes(want);
    };
  }

  // ---- element state -------------------------------------------------------------------------------------------

  function isVisible(el) {
    if (!el.isConnected) return false;
    if (el.tagName === 'OPTION' || el.tagName === 'OPTGROUP') {
      const sel = el.closest('select');
      return sel ? isVisible(sel) : false;
    }
    const cs = getComputedStyle(el);
    if (cs.visibility !== 'visible') return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  // Whether the element's box overlaps the viewport by at least `ratio` of its area.
  function inViewport(el, ratio) {
    if (!el.isConnected) return false;
    const r = el.getBoundingClientRect();
    const vw = window.innerWidth || document.documentElement.clientWidth || 0;
    const vh = window.innerHeight || document.documentElement.clientHeight || 0;
    const w = Math.max(0, Math.min(r.right, vw) - Math.max(r.left, 0));
    const h = Math.max(0, Math.min(r.bottom, vh) - Math.max(r.top, 0));
    if (w <= 0 || h <= 0) return false;
    const area = r.width * r.height;
    if (area > 0 && (w * h) / area < (ratio || 0)) return false;
    return shownByFrames(Math.max(r.left, 0), Math.max(r.top, 0), w, h, area * (ratio || 0));
  }

  // Whether the frames around this document leave at least `least` of the box on screen. A cross-origin parent
  // cannot be read; what it clips is not seen here.
  function shownByFrames(x, y, w, h, least) {
    for (let win = window, owner; (owner = frameOwner(win)); win = win.parent) {
      const at = project(owner, x, y);
      const vw = win.parent.innerWidth, vh = win.parent.innerHeight;
      x = Math.max(at.x, 0);
      y = Math.max(at.y, 0);
      w = Math.min(at.x + w * at.sx, vw) - x;
      h = Math.min(at.y + h * at.sy, vh) - y;
      least *= at.sx * at.sy;
      if (w <= 0 || h <= 0 || w * h < least) return false;
    }
    return true;
  }

  function frameOwner(win) {
    try { return win.frameElement; } catch (e) { return null; }
  }

  // A point of an iframe's document in the coordinates of the document that holds the iframe.
  function project(frame, x, y) {
    const r = frame.getBoundingClientRect();
    const cs = frame.ownerDocument.defaultView.getComputedStyle(frame);
    const sx = frame.offsetWidth ? r.width / frame.offsetWidth : 1;
    const sy = frame.offsetHeight ? r.height / frame.offsetHeight : 1;
    return {
      x: r.left + (frame.clientLeft + (parseFloat(cs.paddingLeft) || 0) + x) * sx,
      y: r.top + (frame.clientTop + (parseFloat(cs.paddingTop) || 0) + y) * sy,
      sx, sy,
    };
  }

  // Hidden from the accessibility tree: what getByRole leaves out unless asked.
  function inaccessible(el) {
    if (getComputedStyle(el).visibility === 'hidden') return true;
    for (let n = el; n; n = parentOf(n)) {
      if (n.hidden || n.getAttribute('aria-hidden') === 'true') return true;
      if (getComputedStyle(n).display === 'none') return true;
    }
    return false;
  }

  function isDisabled(el) {
    try { if (el.matches(':disabled')) return true; } catch (e) { /* not a form control */ }
    for (let n = el; n; n = parentOf(n)) if (n.getAttribute('aria-disabled') === 'true') return true;
    return false;
  }

  function describeEl(el) {
    let s = '<' + el.tagName.toLowerCase();
    if (el.id) s += ' id="' + el.id + '"';
    const c = el.getAttribute('class');
    if (c) s += ' class="' + c + '"';
    return s + '>';
  }

  function checkedState(el) {
    if (el.tagName === 'INPUT' && (el.type === 'checkbox' || el.type === 'radio')) return el.checked;
    const a = el.getAttribute('aria-checked');
    if (a === 'true') return true;
    if (a === 'false') return false;
    throw new Fail('invalid', 'not a checkbox, radio button or switch: ' + describeEl(el));
  }

  function checkFillable(el) {
    const tag = el.tagName;
    if (tag === 'INPUT') {
      const t = (el.type || 'text').toLowerCase();
      if (NOT_FILLABLE.has(t)) throw new Fail('invalid', 'input of type "' + t + '" cannot be filled');
      return;
    }
    if (tag === 'TEXTAREA') return;
    if (el.isContentEditable) return;
    throw new Fail('invalid', 'element is not an <input>, <textarea> or [contenteditable]: ' + describeEl(el));
  }

  function isReadonly(el) {
    return el.readOnly === true || el.getAttribute('aria-readonly') === 'true';
  }

  // ---- resolution ----------------------------------------------------------------------------------------------

  // The text a person could read in the element: script and style text is left out, open shadow roots are in.
  function textOf(el, memo) {
    if (el.tagName === 'INPUT' && /^(button|submit|reset)$/i.test(el.type)) return el.value;
    if (memo) { const known = memo.get(el); if (known !== undefined) return known; }
    let out = '';
    const kids = el.shadowRoot ? [...el.childNodes, ...el.shadowRoot.childNodes] : el.childNodes;
    for (const n of kids) {
      if (n.nodeType === 3) out += n.data;
      else if (n.nodeType === 1 && !SKIP_TEXT.has(n.tagName)) out += textOf(n, memo);
    }
    if (memo) memo.set(el, out);
    return out;
  }

  function byText(root, m) {
    const test = matcher(m, true);
    const memo = new Map();
    const texts = new Map();
    const hit = (el) => {
      let v = memo.get(el);
      if (v === undefined) { v = !SKIP_TEXT.has(el.tagName) && test(textOf(el, texts)); memo.set(el, v); }
      return v;
    };
    const out = [];
    for (const el of deepElements(root)) {
      if (!hit(el)) continue;
      let deeper = false;
      for (const c of el.children) if (hit(c)) { deeper = true; break; }
      if (!deeper && el.shadowRoot) {
        for (const c of el.shadowRoot.querySelectorAll('*')) if (hit(c)) { deeper = true; break; }
      }
      if (!deeper) out.push(el);
    }
    return out;
  }

  function levelOf(el) {
    const m = /^H([1-6])$/.exec(el.tagName);
    if (m) return Number(m[1]);
    const a = el.getAttribute('aria-level');
    return a === null ? null : Number(a);
  }

  function boolState(el, prop, aria) {
    if (prop in el && typeof el[prop] === 'boolean') return el[prop];
    return el.getAttribute(aria) === 'true';
  }

  function byRole(root, st) {
    const want = String(st.role).toLowerCase();
    const nameTest = st.name ? matcher(st.name, true) : null;
    const out = [];
    for (const el of deepElements(root)) {
      const role = W.roleOf(el);
      if (!role || role.toLowerCase() !== want) continue;
      if (!st.includeHidden && inaccessible(el)) continue;
      if (nameTest && !nameTest(W.nameOf(el, role) || '')) continue;
      if (st.level != null && levelOf(el) !== st.level) continue;
      if (st.checked != null && boolState(el, 'checked', 'aria-checked') !== st.checked) continue;
      if (st.disabled != null && isDisabled(el) !== st.disabled) continue;
      if (st.expanded != null && el.getAttribute('aria-expanded') !== String(st.expanded)) continue;
      if (st.pressed != null && el.getAttribute('aria-pressed') !== String(st.pressed)) continue;
      if (st.selected != null && boolState(el, 'selected', 'aria-selected') !== st.selected) continue;
      out.push(el);
    }
    return out;
  }

  function labelsOf(el) {
    const texts = [];
    if (el.labels) for (const l of el.labels) texts.push(l.textContent);
    const al = el.getAttribute('aria-label');
    if (al) texts.push(al);
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const doc = el.getRootNode();
      for (const id of by.split(/\s+/)) {
        const t = doc.getElementById ? doc.getElementById(id) : document.getElementById(id);
        if (t) texts.push(t.textContent);
      }
    }
    return texts;
  }

  function searchStep(root, st) {
    switch (st.kind) {
      case 'css': return queryDeep(root, st.selector);
      case 'text': return byText(root, st.text);
      case 'role': return byRole(root, st);
      case 'label': { const t = matcher(st.text, true); return Array.from(deepElements(root)).filter((el) => labelsOf(el).some(t)); }
      case 'placeholder': { const t = matcher(st.text, true); return Array.from(deepElements(root)).filter((el) => el.hasAttribute('placeholder') && t(el.getAttribute('placeholder'))); }
      case 'title': { const t = matcher(st.text, true); return Array.from(deepElements(root)).filter((el) => el.hasAttribute('title') && t(el.getAttribute('title'))); }
      case 'alt': { const t = matcher(st.text, true); return Array.from(deepElements(root)).filter((el) => el.hasAttribute('alt') && t(el.getAttribute('alt'))); }
      case 'testId': return queryDeep(root, '[' + cfg.testId + ']').filter((el) => el.getAttribute(cfg.testId) === st.id);
      default: throw new Fail('invalid', 'unknown locator step "' + st.kind + '"');
    }
  }

  function applyStep(cur, st) {
    if (st.kind === 'nth') {
      const i = st.index < 0 ? cur.length + st.index : st.index;
      return i >= 0 && i < cur.length ? [cur[i]] : [];
    }
    if (st.kind === 'hasText') {
      const t = matcher(st.text, true);
      return cur.filter((el) => t(el.textContent) !== !!st.negate);
    }
    if (st.kind === 'has') return cur.filter((el) => (resolve(st.steps, [el]).length > 0) !== !!st.negate);
    if (st.kind === 'or') {
      const both = new Set([...resolve(st.left), ...resolve(st.right)]);
      return Array.from(both).sort((a, b) => (a === b ? 0 : a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
    }
    if (st.kind === 'and') {
      const set = new Set(resolve(st.right));
      return cur.filter((el) => set.has(el));
    }
    const found = [];
    for (const root of cur) for (const el of searchStep(root, st)) found.push(el);
    const unique = Array.from(new Set(found));
    if (cur.length > 1) unique.sort((a, b) => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
    return unique;
  }

  function resolve(steps, roots) {
    let cur = roots || [document];
    for (const st of steps) cur = applyStep(cur, st);
    return cur;
  }

  function strict(els) {
    const tags = {};
    for (const el of els) { const t = el.tagName.toLowerCase(); tags[t] = (tags[t] || 0) + 1; }
    return { status: 'strict', count: els.length, tags };
  }

  // ---- geometry ------------------------------------------------------------------------------------------------

  // In quirks mode the root element's client size is the whole document, so the window size bounds it.
  function viewport() {
    return {
      vw: Math.min(window.innerWidth, document.documentElement.clientWidth || window.innerWidth),
      vh: Math.min(window.innerHeight, document.documentElement.clientHeight || window.innerHeight),
    };
  }

  function scrollIfNeeded(el) {
    const r = el.getBoundingClientRect();
    if (!r.width && !r.height) return;
    const { vw, vh } = viewport();
    let needs = r.top < 0 || r.left < 0 || r.bottom > vh || r.right > vw;
    if (!needs) {
      // A phone's main area is its own scroller under a fixed tab bar: the window viewport says nothing about
      // whether the element is clipped by an ancestor that scrolls.
      for (let n = parentOf(el); n; n = parentOf(n)) {
        const cs = getComputedStyle(n);
        if (!/(auto|scroll|hidden|clip)/.test(cs.overflowY + ' ' + cs.overflowX)) continue;
        const cr = n.getBoundingClientRect();
        if (r.top < cr.top || r.left < cr.left || r.bottom > cr.bottom || r.right > cr.right) {
          needs = true;
          break;
        }
      }
    }
    if (!needs) return;
    el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  }

  function clickPoint(el) {
    const { vw, vh } = viewport();
    for (const r of el.getClientRects()) {
      if (r.width <= 0 || r.height <= 0) continue;
      const x0 = Math.max(r.left, 0), x1 = Math.min(r.right, vw);
      const y0 = Math.max(r.top, 0), y1 = Math.min(r.bottom, vh);
      if (x1 > x0 && y1 > y0) return { x: (x0 + x1) / 2, y: (y0 + y1) / 2 };
    }
    return null;
  }

  function deepFromPoint(x, y) {
    let e = document.elementFromPoint(x, y);
    while (e && e.shadowRoot) {
      const inner = e.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === e) break;
      e = inner;
    }
    return e;
  }

  function composedContains(outer, inner) {
    for (let n = inner; n; n = parentOf(n)) if (n === outer) return true;
    return false;
  }

  // Why a click at this point would not reach the element, or null when it would.
  // Where `position`, an offset inside the element's border, is in the viewport now.
  function pointAt(el, position) {
    const r = el.getBoundingClientRect();
    return { x: r.left + el.clientLeft + Number(position.x || 0), y: r.top + el.clientTop + Number(position.y || 0) };
  }

  // Brings that point into view, not the element: the centre of an element taller than the window can be a screen
  // away from the point to click.
  function scrollToPoint(el, position) {
    for (let n = parentOf(el); n; n = parentOf(n)) {
      // The window scrolls for these: `body` hands its overflow to the window unless `html` has one of its own.
      if (n === document.documentElement) continue;
      if (n === document.body && getComputedStyle(document.documentElement).overflowY === 'visible') continue;
      const cs = getComputedStyle(n);
      if (!/(auto|scroll|hidden)/.test(cs.overflowY + ' ' + cs.overflowX)) continue;
      const cr = n.getBoundingClientRect();
      const p = pointAt(el, position);
      const dx = p.x < cr.left || p.x >= cr.right ? p.x - (cr.left + cr.right) / 2 : 0;
      const dy = p.y < cr.top || p.y >= cr.bottom ? p.y - (cr.top + cr.bottom) / 2 : 0;
      if (dx || dy) n.scrollBy({ left: dx, top: dy, behavior: 'instant' });
    }
    const { vw, vh } = viewport();
    const p = pointAt(el, position);
    const dx = p.x < 0 || p.x >= vw ? p.x - vw / 2 : 0;
    const dy = p.y < 0 || p.y >= vh ? p.y - vh / 2 : 0;
    if (dx || dy) window.scrollBy({ left: dx, top: dy, behavior: 'instant' });
  }

  function hitBlocker(el, p) {
    const hit = deepFromPoint(p.x, p.y);
    if (!hit) return 'nothing is at the click point';
    if (composedContains(el, hit)) return null;
    return describeEl(hit) + ' intercepts pointer events';
  }

  // An animation of the element, or of something around it, that has moved nothing yet. Its first frames can come back
  // to back and all show where it starts, which looks like an element that holds still.
  function aboutToMove(el) {
    const notStarted = (a) => a.pending || (a.playState === 'running' && a.currentTime <= 0);
    for (let n = el; n; n = parentOf(n)) if (n.getAnimations && n.nodeType === 1 && n.getAnimations().some(notStarted)) return true;
    return false;
  }

  // ---- the press -----------------------------------------------------------------------------------------------

  // A press goes where the point is when the browser gets it, and the element can have moved since the point was
  // checked. From `guard` until `landed`, a press that arrives anywhere else is swallowed: nothing acts on it, so the
  // runner can press again without a second click. Listening from the start puts this before the page's own handlers.
  const PRESS_STARTS = ['pointerdown', 'touchstart', 'mousedown'];
  let guarded = null;
  function guard(el) { guarded = { el, seen: false, missed: null }; }
  function landed() {
    const g = guarded;
    guarded = null;
    return g && g.missed;
  }
  function onPress(e) {
    const g = guarded;
    if (!g || !e.isTrusted) return;
    if (!g.seen) {
      if (!PRESS_STARTS.includes(e.type)) return;
      g.seen = true;
      const at = e.touches ? e.touches[0] : e;
      g.missed = e.composedPath().includes(g.el) ? null : hitBlocker(g.el, { x: at.clientX, y: at.clientY });
    }
    if (g.missed) { e.preventDefault(); e.stopImmediatePropagation(); }
  }
  for (const type of [...PRESS_STARTS, 'pointerup', 'touchend', 'mouseup', 'click', 'auxclick', 'dblclick', 'contextmenu']) {
    addEventListener(type, onPress, { capture: true, passive: false });
  }

  function rectKey(el) {
    const r = el.getBoundingClientRect();
    return r.x + ',' + r.y + ',' + r.width + ',' + r.height;
  }

  // ---- operations run on the element the moment it is ready ---------------------------------------------------

  function setNative(el, value) {
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
    setter.call(el, value);
  }

  function fire(el, type, init) {
    el.dispatchEvent(type === 'input' ? new InputEvent('input', Object.assign({ bubbles: true, composed: true }, init)) : new Event(type, { bubbles: true, composed: true }));
  }

  // Focuses and selects the field's content so the caller's text replaces it. Types the browser cannot type into
  // are set directly. Returns whether the value is already in place.
  function fillPrepare(el, text) {
    if (el.tagName === 'INPUT' && FILL_DIRECT.has((el.type || '').toLowerCase())) {
      setNative(el, text);
      fire(el, 'input', { data: text, inputType: 'insertReplacementText' });
      fire(el, 'change');
      return { direct: true };
    }
    el.focus();
    if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') {
      try { el.select(); } catch (e) { /* types without a selection */ }
    } else {
      const sel = getSelection();
      const range = document.createRange();
      range.selectNodeContents(el);
      sel.removeAllRanges();
      sel.addRange(range);
    }
    if (text === '') {
      if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') {
        setNative(el, '');
        fire(el, 'input', { inputType: 'deleteContentBackward' });
      } else {
        document.execCommand('delete');
      }
      return { direct: true };
    }
    return { direct: false };
  }

  function selectOptions(el, values) {
    if (el.tagName !== 'SELECT') throw new Fail('invalid', 'element is not a <select>: ' + describeEl(el));
    const chosen = [];
    for (const v of values) {
      // A plain string is a value or a label; an object must match in every field it gives.
      const plain = v === null || typeof v !== 'object';
      const opt = Array.from(el.options).find((o, i) => plain
        ? o.value === String(v) || o.label === String(v)
        : (v.value === undefined || o.value === String(v.value)) &&
          (v.label === undefined || o.label === String(v.label)) &&
          (v.index === undefined || i === Number(v.index)));
      if (!opt) throw new Retry('option "' + (plain ? v : v.value ?? v.label ?? v.index) + '" is not in the list yet');
      chosen.push(opt);
    }
    const picked = el.multiple ? chosen : chosen.slice(0, 1);
    for (const o of el.options) o.selected = picked.includes(o);
    fire(el, 'input');
    fire(el, 'change');
    return picked.map((o) => o.value);
  }

  function runOp(el, op) {
    if (!op) return null;
    switch (op.name) {
      case 'textContent': return el.textContent;
      case 'innerText': return el.innerText;
      case 'innerHTML': return el.innerHTML;
      case 'blur': if (typeof el.blur === 'function') el.blur(); return null;
      case 'isDisabled': return isDisabled(el);
      case 'isEnabled': return !isDisabled(el);
      case 'isEditable': return !isDisabled(el) && !isReadonly(el);
      case 'selectText': {
        const tag = el.nodeName.toLowerCase();
        if (tag === 'input') { el.select(); el.focus(); return null; }
        if (tag === 'textarea') {
          el.selectionStart = 0;
          el.selectionEnd = el.value.length;
          el.focus();
          return null;
        }
        let focusTarget = el;
        while (focusTarget.isContentEditable && focusTarget.parentElement && focusTarget.parentElement.isContentEditable) focusTarget = focusTarget.parentElement;
        focusTarget.focus();
        const range = el.ownerDocument.createRange();
        range.selectNodeContents(el);
        const selection = el.ownerDocument.defaultView.getSelection();
        if (selection) {
          selection.removeAllRanges();
          selection.addRange(range);
        }
        return null;
      }
      case 'attr': return el.getAttribute(op.arg);
      case 'inputValue':
        if (!/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName)) throw new Fail('invalid', 'element is not an <input>, <textarea> or <select>: ' + describeEl(el));
        return el.value;
      case 'checked': return checkedState(el);
      case 'focus': el.focus(); return null;
      case 'fill': return fillPrepare(el, op.text);
      case 'select': return selectOptions(el, op.values);
      case 'hold': api.held = el; return null;
      case 'fileInput': {
        const input = (el.tagName === 'LABEL' && el.control) || el;
        if (input.tagName !== 'INPUT' || input.type !== 'file') throw new Fail('invalid', 'element is not an <input type="file">: ' + describeEl(input));
        api.held = input;
        return null;
      }
      case 'frame': {
        if (op.reveal) {
          const r = el.getBoundingClientRect();
          const { vw, vh } = viewport();
          if (r.right <= 0 || r.bottom <= 0 || r.left >= vw || r.top >= vh) el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        }
        return null;
      }
      case 'project': {
        const p = project(el, op.x, op.y);
        if (op.hit) p.blocked = hitBlocker(el, p);
        return p;
      }
      case 'centre': el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); return null;
      case 'scrollIntoView': scrollIfNeeded(el); return null;
      case 'box': {
        if (!isVisible(el)) return null;
        const r = el.getBoundingClientRect();
        return { x: r.left, y: r.top, width: r.width, height: r.height };
      }
      case 'rect': {
        const r = el.getBoundingClientRect();
        return { x: r.left + scrollX, y: r.top + scrollY, viewX: r.left, viewY: r.top, width: r.width, height: r.height };
      }
      case 'hit': {
        const why = hitBlocker(el, { x: op.x, y: op.y });
        if (!why && op.press) guard(el);
        return why ? { ok: false, reason: why } : { ok: true };
      }
      case 'dispatch': {
        const type = String(op.type);
        const init = Object.assign({ bubbles: true, cancelable: true, composed: true }, op.init || {});
        let ev;
        if (/^pointer/.test(type) && typeof PointerEvent === 'function') ev = new PointerEvent(type, init);
        else if (/^(click|dblclick|contextmenu|mouse|auxclick)/.test(type) || 'detail' in init || 'button' in init || 'buttons' in init || 'clientX' in init) ev = new MouseEvent(type, init);
        else if (/^(key)/.test(type)) ev = new KeyboardEvent(type, init);
        else if (/^(focus|blur)$/.test(type)) ev = new FocusEvent(type, init);
        else if (/^input$/.test(type)) ev = new InputEvent(type, init);
        else ev = new Event(type, init);
        el.dispatchEvent(ev);
        return null;
      }
      default: throw new Fail('invalid', 'unknown operation "' + op.name + '"');
    }
  }

  // ---- waiting -------------------------------------------------------------------------------------------------

  // Calls `onTick(isFrame)` on every animation frame, after every DOM mutation and when the page's
  // visibility changes. Returns the function that stops it.
  function watch(onTick) {
    let stopped = false;
    let queued = false;
    let raf = 0;
    const mo = new MutationObserver(() => {
      if (queued || stopped) return;
      queued = true;
      queueMicrotask(() => { queued = false; if (!stopped) onTick(false); });
    });
    mo.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    const vis = () => { if (!stopped) onTick(false); };
    document.addEventListener('visibilitychange', vis);
    const frame = () => {
      if (stopped) return;
      onTick(true);
      if (!stopped) raf = requestAnimationFrame.call(globalThis, frame);
    };
    raf = requestAnimationFrame.call(globalThis, frame);
    return () => {
      stopped = true;
      mo.disconnect();
      document.removeEventListener('visibilitychange', vis);
      cancelAnimationFrame.call(globalThis, raf);
    };
  }

  function failure(e) {
    if (e instanceof Fail) return { status: 'error', kind: e.kind, message: e.message };
    return { status: 'error', kind: 'script', message: String((e && e.stack) || e) };
  }

  // `tick(state, isFrame)` returns undefined to keep waiting or the settled value.
  function run(token, tick) {
    return new Promise((resolvePromise) => {
      const w = { last: null };
      let done = false;
      let stop = null;
      const finish = (v) => {
        if (done) return;
        done = true;
        waiters.delete(token);
        if (stop) stop();
        resolvePromise(v);
      };
      w.finish = finish;
      waiters.set(token, w);
      const attempt = (isFrame) => {
        if (done) return;
        try {
          const v = tick(w, isFrame);
          if (v !== undefined) finish(v);
        } catch (e) {
          if (e instanceof Retry) w.last = e.message;
          else finish(failure(e));
        }
      };
      // Most assertions and ready actions answer on this first look: no observer or frame is needed then.
      attempt(false);
      if (!done) {
        stop = watch(attempt);
        if (done) stop();
      }
    });
  }

  // Waits until the locator names one element that meets `req`, then runs `req.op` on it. req: visible, stable,
  // enabled, editable, hit (the click point is not covered), scroll (bring it into view first).
  function waitAct(token, steps, req) {
    return run(token, (w, isFrame) => {
      const els = resolve(steps);
      if (els.length > 1) return strict(els);
      if (els.length === 0) { w.last = 'element not found'; w.el = null; return undefined; }
      const el = els[0];
      if (w.el !== el) { w.el = el; w.rect = null; w.still = 0; w.scrolled = false; }
      if (req.editable) checkFillable(el);
      if (req.scroll && req.position) scrollToPoint(el, req.position);
      else if (req.scroll) scrollIfNeeded(el);
      if (req.visible && !isVisible(el)) { w.last = 'element is not visible'; w.rect = null; w.still = 0; return undefined; }
      if (req.stable) {
        if (isFrame || w.rect === null) {
          const key = rectKey(el);
          if (w.rect === key) w.still++;
          else { w.rect = key; w.still = 0; }
        }
        // Two matching samples on animation frames after the first: a transition may not have
        // moved the element yet on the first frame, so one match is too early to click.
        if (aboutToMove(el)) { w.rect = null; w.still = 0; }
        if (w.still < 2) { w.last = 'element is not stable'; return undefined; }
      }
      if (req.enabled && isDisabled(el)) { w.last = 'element is not enabled'; return undefined; }
      if (req.editable && isReadonly(el)) { w.last = 'element is read-only'; return undefined; }
      let point = null;
      if (req.point || req.hit || req.position) {
        if (req.position) {
          point = pointAt(el, req.position);
        } else {
          point = clickPoint(el);
        }
        if (!point) { w.last = 'element is outside of the viewport'; return undefined; }
        if (req.hit) {
          const why = hitBlocker(el, point);
          if (why) {
            // Something fixed covers the spot (a sticky footer or bar): bring the element to the middle of the
            // viewport once so the point is free, as a person would scroll the page.
            if (req.scroll && !w.scrolled) {
              w.scrolled = true;
              el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
              w.last = why;
              return undefined;
            }
            w.last = why;
            return undefined;
          }
        }
      }
      return { status: 'ready', point, value: runOp(el, req.op) };
    });
  }

  function activeDeep() {
    let a = document.activeElement;
    while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
    return a;
  }

  // A list of texts against the elements, in order: all of them (`contain` false) or as a run of them (`contain`).
  function judgeTexts(spec, els) {
    const got = els.map((e) => norm(e.textContent));
    const want = spec.expected.map((m) => matcher(m, true));
    if (!spec.contain) return { pass: got.length === want.length && want.every((w, i) => w(got[i])), received: got };
    let at = 0;
    for (const w of want) {
      while (at < got.length && !w(got[at])) at++;
      if (at === got.length) return { pass: false, received: got };
      at++;
    }
    return { pass: true, received: got };
  }

  function judge(spec, els) {
    if (spec.kind === 'texts') return judgeTexts(spec, els);
    const el = els[0];
    switch (spec.kind) {
      case 'count': return { pass: els.length === spec.expected, received: els.length };
      case 'attached': return { pass: !!el, received: el ? 'attached' : 'detached' };
      case 'detached': return { pass: !el, received: el ? 'attached' : 'detached' };
      case 'visible': return { pass: !!el && isVisible(el), received: el && isVisible(el) ? 'visible' : 'hidden' };
      case 'hidden': return { pass: !el || !isVisible(el), received: el && isVisible(el) ? 'visible' : 'hidden' };
      case 'inViewport': { const on = !!el && inViewport(el, spec.ratio || 0); return { pass: on, received: on ? 'in viewport' : 'outside viewport' }; }
    }
    if (!el) return { pass: false, missing: true };
    switch (spec.kind) {
      case 'enabled': return { pass: !isDisabled(el), received: isDisabled(el) ? 'disabled' : 'enabled' };
      case 'disabled': return { pass: isDisabled(el), received: isDisabled(el) ? 'disabled' : 'enabled' };
      case 'editable': { const ok = !isDisabled(el) && !isReadonly(el); return { pass: ok, received: ok ? 'editable' : 'not editable' }; }
      case 'checked': { const c = checkedState(el); return { pass: c === spec.expected, received: c ? 'checked' : 'unchecked' }; }
      case 'text': { const t = norm(el.textContent); return { pass: matcher(spec.expected, true)(t), received: t }; }
      case 'value': {
        if (!/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName)) throw new Fail('invalid', 'element is not an <input>, <textarea> or <select>: ' + describeEl(el));
        return { pass: matcher(spec.expected, false)(el.value), received: el.value };
      }
      case 'class': { const c = el.getAttribute('class') || ''; return { pass: matcher(spec.expected, false)(c), received: c }; }
      case 'focused': { const on = el === activeDeep(); return { pass: on, received: on ? 'focused' : 'inactive' }; }
      case 'attribute': {
        const v = el.getAttribute(spec.name);
        return { pass: v !== null && matcher(spec.expected, false)(v), received: v };
      }
      case 'empty': {
        const isField = el.tagName === 'INPUT' || el.tagName === 'TEXTAREA';
        const v = isField ? el.value : String(el.textContent || '').trim();
        return { pass: !v, received: v ? 'not empty' : 'empty' };
      }
      case 'css': {
        const v = getComputedStyle(el, spec.pseudo ? '::' + spec.pseudo : undefined).getPropertyValue(spec.name);
        return { pass: matcher(spec.expected, false)(v), received: v };
      }
      case 'accessibleName': {
        const name = W.nameOf(el, W.roleOf(el)) || '';
        return { pass: matcher(spec.expected, true)(name), received: name };
      }
      default: throw new Fail('invalid', 'unknown assertion "' + spec.kind + '"');
    }
  }

  // Waits until the assertion holds. spec: { kind, steps, expected, name, not }.
  function waitAssert(token, spec) {
    return run(token, (w) => {
      let r;
      if (spec.kind === 'url') r = { pass: matcher(spec.expected, false)(location.href), received: location.href };
      else if (spec.kind === 'title') r = { pass: matcher(spec.expected, false)(document.title), received: document.title };
      else {
        const els = resolve(spec.steps);
        if (els.length > 1 && spec.kind !== 'count' && spec.kind !== 'texts') return strict(els);
        r = judge(spec, els);
      }
      if (r.pass !== !!spec.not) return { status: 'ok' };
      w.last = r;
      return undefined;
    });
  }

  // The assertion against no element at all: what a locator in an absent frame finds.
  function judgeNone(spec) {
    try {
      const r = judge(spec, []);
      return r.pass !== !!spec.not ? { status: 'ok' } : { status: 'waiting', last: r };
    } catch (e) {
      return failure(e);
    }
  }

  function cancel(token) {
    const w = waiters.get(token);
    if (!w) return { last: null };
    const last = w.last;
    w.finish({ status: 'cancelled', last });
    return { last };
  }

  // Whether text typed into it is a password or a one-time code.
  function takesSecret(el) {
    const field = (el.tagName === 'LABEL' && el.control) || el;
    return field.type === 'password' || /password|one-time-code/.test((field.getAttribute('autocomplete') || '').toLowerCase());
  }

  // Answers at once, without waiting: the number of matches, whether the one match is visible, or an operation on it.
  function peek(steps, what) {
    try {
      const els = resolve(steps);
      if (what.name === 'count') return { status: 'ok', value: els.length };
      if (what.name === 'holdAll') { api.heldAll = els; return { status: 'ok', value: els.length }; }
      if (what.name === 'takesSecret') return { status: 'ok', value: els.length ? els.some(takesSecret) : null };
      if (els.length > 1) return strict(els);
      if (what.name === 'visible') return { status: 'ok', value: els.length === 1 && isVisible(els[0]) };
      if (els.length === 0) return { status: 'gone' };
      return { status: 'ok', value: runOp(els[0], what) };
    } catch (e) {
      return failure(e);
    }
  }

  const api = { v: 1, held: null, heldAll: null, waitAct, waitAssert, judgeNone, cancel, peek, landed };
  Object.defineProperty(globalThis, NS, { value: api, enumerable: false, configurable: true, writable: false });
})
