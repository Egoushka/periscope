(function () {
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK', 'TITLE']);
  const NAME_FROM_CONTENT = new Set(['button', 'link', 'heading', 'option', 'tab', 'menuitem', 'cell', 'columnheader', 'rowheader', 'checkbox', 'radio', 'switch', 'treeitem', 'listitem', 'caption', 'legend', 'label', 'tooltip']);
  const SENSITIVE_AC = /^(cc-|one-time-code|current-password|new-password)/;
  const INPUT_ROLE = { button: 'button', submit: 'button', reset: 'button', image: 'button', checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton', search: 'searchbox', email: 'textbox', tel: 'textbox', url: 'textbox', text: 'textbox', password: 'textbox', date: 'textbox', 'datetime-local': 'textbox', month: 'textbox', week: 'textbox', time: 'textbox', color: 'textbox', file: 'button' };
  const TAG_ROLE = { A: 'link', BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox', OPTION: 'option', IMG: 'img', H1: 'heading', H2: 'heading', H3: 'heading', H4: 'heading', H5: 'heading', H6: 'heading', UL: 'list', OL: 'list', LI: 'listitem', NAV: 'navigation', MAIN: 'main', HEADER: 'banner', FOOTER: 'contentinfo', ASIDE: 'complementary', FORM: 'form', TABLE: 'table', TR: 'row', TD: 'cell', TH: 'columnheader', P: 'paragraph', DIALOG: 'dialog', FIELDSET: 'group', LABEL: 'label', SUMMARY: 'button', PRE: 'code', BLOCKQUOTE: 'blockquote', IFRAME: 'iframe', HR: 'separator', PROGRESS: 'progressbar', ARTICLE: 'article', SECTION: 'region', LEGEND: 'legend', CAPTION: 'caption' };

  // The script is injected fresh on every call and never cached on the page, where a hostile page could supply
  // its own. Refs survive between calls because they live in the DOM as attributes.
  let counter = -1;
  let seen = new Set();
  const S = { v: 1 };

  function attr(el, n) { const v = el.getAttribute(n); return v === null || v === '' ? null : v; }
  function collapse(s) { return (s || '').replace(/\s+/g, ' ').trim(); }

  function hidden(el) {
    if (el.hidden || el.getAttribute('aria-hidden') === 'true') return true;
    if (el.tagName === 'INPUT' && el.type === 'hidden') return true;
    try {
      const cs = (el.ownerDocument.defaultView || window).getComputedStyle(el);
      if (cs && (cs.display === 'none' || cs.visibility === 'hidden')) return true;
    } catch (e) {}
    return false;
  }

  function isEditable(el) {
    if (el.isContentEditable === true) return true;
    const v = el.getAttribute('contenteditable');
    return v !== null && /^(|true|plaintext-only)$/i.test(v);
  }

  function roleOf(el) {
    const explicit = attr(el, 'role');
    if (explicit) return explicit.split(/\s+/)[0];
    const t = el.tagName;
    if (t === 'INPUT') return INPUT_ROLE[(el.type || 'text').toLowerCase()] || 'textbox';
    if (t === 'A' && !el.hasAttribute('href')) return null;
    if (t === 'SELECT' && (el.multiple || el.size > 1)) return 'listbox';
    if (t === 'IMG' && el.getAttribute('alt') === '') return null;
    if (isEditable(el)) return 'textbox';
    return TAG_ROLE[t] || null;
  }

  function textOf(el) { return collapse(el.textContent); }

  // Accessible name from content: text nodes joined with spaces at element boundaries, the way a person reading
  // adjacent inline spans hears "M t3-memory-ttl" rather than "Mt3-memory-ttl".
  function contentText(el) {
    const parts = [];
    const walk = (n) => {
      for (let c = n.firstChild; c; c = c.nextSibling) {
        if (c.nodeType === 3) {
          const t = collapse(c.data ?? c.nodeValue);
          if (t) parts.push(t);
        } else if (c.nodeType === 1 && !SKIP.has(c.tagName) && !hidden(c)) {
          walk(c);
        }
      }
    };
    walk(el);
    return collapse(parts.join(' '));
  }

  function labelText(el) {
    const doc = el.ownerDocument;
    const parts = [];
    if (el.id) {
      for (const l of doc.querySelectorAll('label')) if (l.htmlFor === el.id) parts.push(textOf(l));
    }
    const wrap = el.closest && el.closest('label');
    if (wrap && !parts.length) parts.push(textOf(wrap));
    return collapse(parts.join(' '));
  }

  function nameOf(el, role) {
    const doc = el.ownerDocument;
    const lb = attr(el, 'aria-labelledby');
    if (lb) {
      const t = lb.split(/\s+/).map((id) => { const e = doc.getElementById(id); return e ? textOf(e) : ''; }).join(' ');
      if (collapse(t)) return collapse(t);
    }
    const al = attr(el, 'aria-label');
    if (al) return collapse(al);
    const tag = el.tagName;
    if (tag === 'INPUT') {
      const ty = (el.type || 'text').toLowerCase();
      if (ty === 'submit' || ty === 'reset' || ty === 'button') return collapse(el.value) || (ty === 'submit' ? 'Submit' : ty === 'reset' ? 'Reset' : '');
      if (ty === 'image') return collapse(attr(el, 'alt') || attr(el, 'title'));
    }
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') {
      return labelText(el) || collapse(attr(el, 'placeholder') || attr(el, 'title'));
    }
    if (tag === 'IMG') return collapse(attr(el, 'alt') || attr(el, 'title'));
    if (tag === 'IFRAME') return collapse(attr(el, 'title') || attr(el, 'name'));
    if (NAME_FROM_CONTENT.has(role)) return contentText(el) || collapse(attr(el, 'title'));
    if (role === 'region' || role === 'form' || role === 'navigation' || role === 'dialog' || role === 'group') return collapse(attr(el, 'title'));
    return '';
  }

  const REF = /^e\d{1,9}$/;
  function highestRef(root, depth) {
    let max = 0;
    const note = (r) => { if (r && REF.test(r)) max = Math.max(max, Number(r.slice(1))); };
    let all = [];
    try { all = root.querySelectorAll('*'); } catch (e) {}
    for (const e of all) {
      note(e.getAttribute('data-periscope-ref'));
      if (e.shadowRoot) max = Math.max(max, highestRef(e.shadowRoot, depth));
      if (e.tagName === 'IFRAME' && depth < 4) {
        try { if (e.contentDocument) max = Math.max(max, highestRef(e.contentDocument, depth + 1)); } catch (x) {}
      }
    }
    return max;
  }
  // A ref is kept only when well-formed and not already handed out in this snapshot: the page controls the
  // attribute, so a duplicate or malformed value is replaced rather than trusted.
  function stamp(el) {
    let r = el.getAttribute('data-periscope-ref');
    if (!r || !REF.test(r) || seen.has(r)) {
      if (counter < 0) counter = highestRef(document, 0);
      do { r = 'e' + (++counter); } while (seen.has(r));
      el.setAttribute('data-periscope-ref', r);
    }
    seen.add(r);
    return r;
  }

  function sensitive(el) {
    if (el.tagName !== 'INPUT') return false;
    const ty = (el.type || '').toLowerCase();
    const ac = (attr(el, 'autocomplete') || '').toLowerCase();
    return ty === 'password' || SENSITIVE_AC.test(ac);
  }

  function describe(el, role, depth, inFrame) {
    const tag = el.tagName;
    const n = { ref: stamp(el), role, name: nameOf(el, role), tag: tag.toLowerCase(), depth, inFrame };
    const isField = tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
    const ce = isEditable(el);
    if (ce) n.editable = true;
    if (isField || ce) {
      n.inputMode = attr(el, 'inputmode');
      n.pattern = attr(el, 'pattern');
      const ti = attr(el, 'title');
      if (ti) n.title = ti;
    }
    if (tag === 'INPUT') n.inputType = (el.type || 'text').toLowerCase();
    else if (tag === 'BUTTON') n.inputType = (el.type || 'submit').toLowerCase();
    if (isField) {
      n.autocomplete = attr(el, 'autocomplete');
      n.fieldName = attr(el, 'name');
      n.placeholder = attr(el, 'placeholder');
      if (sensitive(el)) { n.redacted = true; if (el.value) n.filled = true; }
      else if (tag === 'SELECT') { const o = el.selectedOptions && el.selectedOptions[0]; n.value = o ? collapse(o.value) : ''; }
      else if (!(el.type === 'checkbox' || el.type === 'radio')) n.value = el.value;
      n.disabled = !!el.disabled;
      n.readonly = !!el.readOnly;
      n.required = !!el.required;
      if (el.type === 'checkbox' || el.type === 'radio') n.checked = !!el.checked;
    } else {
      if (el.disabled) n.disabled = true;
      if (attr(el, 'aria-checked') !== null) n.checked = el.getAttribute('aria-checked') === 'true';
    }
    if (tag === 'OPTION') { n.selected = !!el.selected; n.value = el.value; }
    if (attr(el, 'id')) n.id = el.id;
    if (tag === 'A' && el.href) n.href = el.getAttribute('href');
    if (attr(el, 'aria-expanded') !== null) n.expanded = el.getAttribute('aria-expanded') === 'true';
    if (tag === 'DETAILS') n.expanded = el.open;
    const lv = /^H([1-6])$/.exec(tag);
    if (lv) n.level = +lv[1];
    else if (attr(el, 'aria-level')) n.level = +el.getAttribute('aria-level');
    if (attr(el, 'aria-disabled') === 'true') n.disabled = true;
    try { if (el.ownerDocument.activeElement === el) n.focused = true; } catch (e) {}
    return n;
  }

  function snapshot() {
    seen = new Set();
    const nodes = [];
    function walk(node, depth, inFrame, emitText) {
      for (let c = node.firstChild; c; c = c.nextSibling) {
        if (c.nodeType === 3) {
          if (!emitText) continue;
          const t = collapse(c.nodeValue);
          if (t) nodes.push({ role: 'text', name: t, tag: '#text', depth, inFrame });
          continue;
        }
        if (c.nodeType !== 1 || SKIP.has(c.tagName) || hidden(c)) continue;
        const role = roleOf(c);
        let childDepth = depth;
        let childText = emitText;
        if (role) {
          const n = describe(c, role, depth, inFrame);
          nodes.push(n);
          childDepth = depth + 1;
          if (NAME_FROM_CONTENT.has(role) && n.name) childText = false;
          if (c.tagName === 'SELECT' || c.tagName === 'TEXTAREA' || (c.tagName === 'INPUT')) {
            if (c.tagName === 'SELECT') walk(c, childDepth, inFrame, false);
            continue;
          }
          if (c.tagName === 'IMG') continue;
        }
        if (c.tagName === 'IFRAME') {
          let d = null;
          try { d = c.contentDocument; } catch (e) {}
          if (d && d.body) walk(d.body, childDepth, true, true);
          continue;
        }
        if (c.shadowRoot) walk(c.shadowRoot, childDepth, inFrame, childText);
        walk(c, childDepth, inFrame, childText);
      }
    }
    if (document.body) walk(document.body, 0, false, true);
    return { url: location.href, title: document.title, nodes };
  }

  function findIn(doc, ref, depth) {
    const sel = '[data-periscope-ref="' + String(ref).replace(/"/g, '') + '"]';
    let el = null;
    try { el = doc.querySelector(sel); } catch (e) {}
    if (el) return el;
    const all = doc.querySelectorAll('*');
    for (const e of all) {
      if (e.shadowRoot) { const r = findShadow(e.shadowRoot, sel); if (r) return r; }
    }
    if (depth > 4) return null;
    for (const f of doc.querySelectorAll('iframe')) {
      try { if (f.contentDocument) { const r = findIn(f.contentDocument, ref, depth + 1); if (r) return r; } } catch (e) {}
    }
    return null;
  }
  function findShadow(root, sel) {
    const el = root.querySelector(sel);
    if (el) return el;
    for (const e of root.querySelectorAll('*')) if (e.shadowRoot) { const r = findShadow(e.shadowRoot, sel); if (r) return r; }
    return null;
  }
  function find(ref) { return findIn(document, ref, 0); }
  function need(ref) { const el = find(ref); if (!el) throw new Error('ELEMENT_NOT_FOUND ' + ref); return el; }
  // Typing acts on exactly the element the safety check judged: a label is never redirected to its field, and
  // focusing one would let the browser forward the keys to a field the guard never saw.
  function field(ref) {
    const el = need(ref);
    if (el.tagName === 'LABEL' || !typable(el)) throw new Error('NOT_EDITABLE ' + ref);
    return el;
  }
  const NOT_TYPABLE = new Set(['button', 'submit', 'reset', 'image', 'file', 'hidden']);
  // Only these can take typed input; focusing anything else leaves focus where it was, so keys would land elsewhere.
  function typable(el) {
    if (isEditable(el)) return true;
    if (el.tagName === 'INPUT') return !NOT_TYPABLE.has((el.type || 'text').toLowerCase());
    return el.tagName === 'TEXTAREA' || el.tagName === 'SELECT';
  }
  function takesValue(el) { return el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT'; }

  function frameOffset(el) {
    let x = 0, y = 0;
    let win = el.ownerDocument.defaultView;
    while (win && win.frameElement) {
      const r = win.frameElement.getBoundingClientRect();
      x += r.left; y += r.top;
      win = win.parent === win ? null : win.parent;
    }
    return [x, y];
  }

  // Shared with the test library's locator engine, so a role or a name means the same in both.
  S.roleOf = roleOf;
  S.nameOf = nameOf;
  S.snapshot = snapshot;
  S.has = (ref) => !!find(ref);
  S.hasText = (t) => !!document.body && document.body.innerText !== undefined
    ? (document.body.innerText || '').includes(t) || (document.body.textContent || '').includes(t)
    : (document.documentElement.textContent || '').includes(t);
  S.layout = function () {
    const probe = [document.documentElement, document.body, ...Array.from(document.querySelectorAll('body *')).slice(0, 8)];
    for (const e of probe) {
      if (!e) continue;
      const r = e.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) return true;
    }
    return false;
  };
  S.rect = function (ref) {
    const el = need(ref);
    try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
    const r = el.getBoundingClientRect();
    const [ox, oy] = frameOffset(el);
    return { x: r.left + ox + r.width / 2, y: r.top + oy + r.height / 2, w: r.width, h: r.height };
  };
  // For recording what a person does: the element with a ref under a point, and the one that has the focus.
  const ACTS = 'a[href],button,input,select,textarea,label,summary,[role],[onclick],[tabindex],[contenteditable]';
  function innermost(el, x, y) {
    while (el) {
      if (el.shadowRoot) {
        const inner = el.shadowRoot.elementFromPoint(x, y);
        if (inner && inner !== el) { el = inner; continue; }
      }
      if (el.tagName === 'IFRAME') {
        try {
          const r = el.getBoundingClientRect();
          const inner = el.contentDocument && el.contentDocument.elementFromPoint(x - r.left, y - r.top);
          if (inner) { x -= r.left; y -= r.top; el = inner; continue; }
        } catch (e) {}
      }
      return el;
    }
    return null;
  }
  S.refAt = function (x, y) {
    let el = innermost(document.elementFromPoint(x, y), x, y);
    while (el && !el.matches(ACTS)) el = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    return el ? el.getAttribute('data-periscope-ref') : null;
  };
  S.activeRef = function () {
    let el = document.activeElement;
    for (;;) {
      if (el && el.shadowRoot && el.shadowRoot.activeElement) { el = el.shadowRoot.activeElement; continue; }
      if (el && el.tagName === 'IFRAME') {
        try {
          const d = el.contentDocument;
          if (d && d.activeElement && d.activeElement !== d.body) { el = d.activeElement; continue; }
        } catch (e) {}
      }
      break;
    }
    return el && el !== document.body ? el.getAttribute('data-periscope-ref') : null;
  };
  S.focus = function (ref, selectAll) {
    const el = selectAll ? field(ref) : need(ref);
    el.focus();
    if (selectAll && typeof el.select === 'function') { try { el.select(); } catch (e) {} }
    else if (selectAll && el.isContentEditable) {
      const sel = el.ownerDocument.defaultView.getSelection();
      sel.selectAllChildren(el);
    }
    return true;
  };
  function fire(el, type, init) {
    const w = el.ownerDocument.defaultView || window;
    const Ev = type === 'input' && w.InputEvent ? w.InputEvent : w.Event;
    el.dispatchEvent(new Ev(type, Object.assign({ bubbles: true, cancelable: false }, init || {})));
  }
  function setValue(el, v) {
    const proto = el.tagName === 'TEXTAREA' ? el.ownerDocument.defaultView.HTMLTextAreaElement.prototype
      : el.tagName === 'SELECT' ? el.ownerDocument.defaultView.HTMLSelectElement.prototype
        : el.ownerDocument.defaultView.HTMLInputElement.prototype;
    const d = Object.getOwnPropertyDescriptor(proto, 'value');
    if (d && d.set) d.set.call(el, v); else el.value = v;
  }
  const TEXT_TYPES = new Set(['', 'text', 'search', 'tel', 'url', 'email', 'password']);
  function textLike(el) {
    if (el.tagName === 'TEXTAREA') return true;
    return el.tagName === 'INPUT' && TEXT_TYPES.has((el.getAttribute('type') || '').toLowerCase()) && !el.multiple;
  }
  // The value the field should hold after the browser's own sanitising (newlines, url/email whitespace).
  function sanitized(el, s) {
    s = String(s).replace(/\r\n?/g, '\n');
    if (el.tagName === 'INPUT') {
      s = s.replace(/\n/g, '');
      const t = (el.getAttribute('type') || '').toLowerCase();
      if (t === 'email' || t === 'url') s = s.trim();
    }
    return s;
  }
  // True when `v` is what the field reports and, for a named field in a form, what a submission would carry.
  // Some engines accept the property write but submit from somewhere else, so the property alone proves nothing.
  function sticks(el, v) {
    if (!textLike(el)) return true;
    const want = sanitized(el, v);
    if (sanitized(el, el.value) !== want) return false;
    if (!el.form || !el.name || el.disabled) return true;
    try {
      const FD = (el.ownerDocument.defaultView || window).FormData;
      if (typeof FD !== 'function') return true;
      return new FD(el.form).getAll(el.name).some((x) => typeof x === 'string' && sanitized(el, x) === want);
    } catch (e) { return true; }
  }
  // Typed text must never vanish quietly: set it, read it back, try the other ways, then fail loudly.
  function setText(el, v, ref) {
    setValue(el, v);
    if (sticks(el, v)) return;
    try { el.value = v; } catch (e) {}
    if (sticks(el, v)) return;
    try { if (el.tagName === 'TEXTAREA') el.textContent = v; else el.setAttribute('value', v); } catch (e) {}
    if (sticks(el, v)) return;
    throw new Error('VALUE_NOT_SET ' + (ref || el.tagName.toLowerCase()));
  }
  // Lets the driver confirm that real key input reached the field; an engine may accept the input command and do nothing.
  // The element that really holds focus, followed into open shadow roots and same-origin frames.
  function deepActive() {
    let a = document.activeElement;
    for (let i = 0; a && i < 16; i++) {
      let inner = null;
      if (a.shadowRoot && a.shadowRoot.activeElement) inner = a.shadowRoot.activeElement;
      else if (a.tagName === 'IFRAME') { try { const d = a.contentDocument; if (d && d.activeElement && d.activeElement !== d.body) inner = d.activeElement; } catch (e) {} }
      if (!inner) break;
      a = inner;
    }
    return a;
  }
  // True only when the named element itself has focus; any key input sent when this is false would reach another element.
  S.focused = function (ref) { return deepActive() === need(ref); };
  S.holds = function (ref, text) {
    const el = field(ref);
    if (el.isContentEditable) return el.textContent === text;
    // Anything else only received the keys if it actually has focus.
    if (!takesValue(el)) { const a = el.ownerDocument.activeElement; return a === el || el.contains(a); }
    return sticks(el, text);
  };
  S.domType = function (ref, text) {
    const el = field(ref);
    el.focus();
    if (el.isContentEditable) { el.textContent = text; fire(el, 'input'); return true; }
    if (!takesValue(el)) throw new Error('NOT_EDITABLE ' + ref);
    setText(el, text, ref);
    fire(el, 'input', { data: text, inputType: 'insertText' });
    fire(el, 'change');
    return true;
  };
  S.domSelect = function (ref, value) {
    const el = need(ref);
    if (el.tagName !== 'SELECT') throw new Error('NOT_SELECT ' + ref);
    let hit = null;
    for (const o of el.options) if (o.value === value) { hit = o; break; }
    if (!hit) for (const o of el.options) if (collapse(o.textContent) === value) { hit = o; break; }
    if (!hit) throw new Error('NO_OPTION');
    setValue(el, hit.value);
    hit.selected = true;
    fire(el, 'input');
    fire(el, 'change');
    return hit.value;
  };
  S.domClick = function (ref) {
    const el = need(ref);
    try { el.scrollIntoView({ block: 'center' }); } catch (e) {}
    el.click();
    return true;
  };
  S.domSubmit = function (ref) {
    const el = need(ref);
    const form = el.tagName === 'FORM' ? el : (el.form || el.closest('form'));
    if (!form) throw new Error('NO_FORM ' + ref);
    if (typeof form.requestSubmit === 'function') form.requestSubmit(); else form.submit();
    return true;
  };
  S.domKey = function (key, mods) {
    const el = document.activeElement || document.body;
    const init = { key, bubbles: true, cancelable: true, ctrlKey: !!mods.ctrl, shiftKey: !!mods.shift, altKey: !!mods.alt, metaKey: !!mods.meta };
    const ok = el.dispatchEvent(new KeyboardEvent('keydown', init));
    if (ok) {
      if (key === 'Enter') {
        if (el.tagName === 'TEXTAREA') { setText(el, el.value + '\n'); fire(el, 'input'); }
        else if (el.form && el.tagName === 'INPUT') { if (el.form.requestSubmit) el.form.requestSubmit(); }
        else if (el.tagName === 'BUTTON' || el.tagName === 'A') el.click();
      } else if (key === 'Backspace' && 'value' in el) { setText(el, el.value.slice(0, -1)); fire(el, 'input'); }
      else if (key.length === 1 && 'value' in el && !mods.ctrl && !mods.meta) { setText(el, el.value + key); fire(el, 'input'); }
      else if (key === 'Tab') {
        const f = Array.from(document.querySelectorAll('a[href],button,input,select,textarea,[tabindex]')).filter((e) => !e.disabled && e.tabIndex >= 0);
        const i = f.indexOf(el);
        const nx = f[(i + (mods.shift ? -1 : 1) + f.length) % f.length];
        if (nx) nx.focus();
      }
    }
    el.dispatchEvent(new KeyboardEvent('keyup', init));
    return true;
  };
  S.domInsert = function (text) {
    const el = document.activeElement;
    if (!el || !('value' in el)) throw new Error('NO_FOCUSED_FIELD');
    setText(el, el.value + text);
    fire(el, 'input', { data: text, inputType: 'insertText' });
    return true;
  };
  S.domScroll = function (dx, dy) { window.scrollBy(dx, dy); return true; };

  return S;
})()
