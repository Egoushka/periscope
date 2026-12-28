(function () {
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK', 'TITLE']);
  const NAME_FROM_CONTENT = new Set(['button', 'link', 'heading', 'option', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'cell', 'columnheader', 'rowheader', 'checkbox', 'radio', 'switch', 'treeitem', 'listitem', 'caption', 'legend', 'label', 'tooltip']);
  const SENSITIVE_AC = /^(cc-|one-time-code|current-password|new-password)/;
  const INPUT_ROLE = { button: 'button', submit: 'button', reset: 'button', image: 'button', checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton', search: 'searchbox', email: 'textbox', tel: 'textbox', url: 'textbox', text: 'textbox', password: 'textbox', date: 'textbox', 'datetime-local': 'textbox', month: 'textbox', week: 'textbox', time: 'textbox', color: 'textbox', file: 'button' };
  const TAG_ROLE = { A: 'link', BUTTON: 'button', SELECT: 'combobox', TEXTAREA: 'textbox', OPTION: 'option', IMG: 'img', H1: 'heading', H2: 'heading', H3: 'heading', H4: 'heading', H5: 'heading', H6: 'heading', UL: 'list', OL: 'list', LI: 'listitem', NAV: 'navigation', MAIN: 'main', HEADER: 'banner', FOOTER: 'contentinfo', ASIDE: 'complementary', FORM: 'form', TABLE: 'table', TR: 'row', TD: 'cell', TH: 'columnheader', P: 'paragraph', DIALOG: 'dialog', FIELDSET: 'group', LABEL: 'label', SUMMARY: 'button', PRE: 'code', BLOCKQUOTE: 'blockquote', IFRAME: 'iframe', HR: 'separator', PROGRESS: 'progressbar', ARTICLE: 'article', SECTION: 'region', LEGEND: 'legend', CAPTION: 'caption' };

  // The script is injected fresh on every call and never cached on the page, where a hostile page could supply
  // its own. Refs survive between calls because they live in the DOM as attributes.
  let counter = -1;
  let seen = new Set();
  const S = { v: 1 };

  // A page can name an element after a member and take its place: `<img name="matches">` becomes `document.matches`,
  // and a control stands in for its form's member of the same name. Only documents and forms take names, so their
  // members are read from the interfaces they inherit, which no name reaches.
  const TAKES_NAMES = /^\[object (Document|HTMLDocument|HTMLFormElement)\]$/;
  function read(node, name) {
    if (!TAKES_NAMES.test(Object.prototype.toString.call(node))) return node[name];
    for (let p = Object.getPrototypeOf(node); p; p = Object.getPrototypeOf(p)) {
      const d = Object.getOwnPropertyDescriptor(p, name);
      if (d) return d.get ? d.get.call(node) : d.value;
    }
    return undefined;
  }
  function call(node, name, ...args) { return Reflect.apply(read(node, name), node, args); }
  function has(node, name) { return typeof read(node, name) === 'function'; }

  // For the walks up from a node, which can reach a document or the window.
  const is = (node, selector) => read(node, 'nodeType') === 1 && has(node, 'matches') && call(node, 'matches', selector);
  const docOf = (node) => read(node, 'ownerDocument');
  const viewOf = (node) => read(docOf(node), 'defaultView');

  function attr(el, n) { const v = call(el, 'getAttribute', n); return v === null || v === '' ? null : v; }
  function collapse(s) { return (s || '').replace(/\s+/g, ' ').trim(); }

  function hidden(el) {
    if (read(el, 'hidden') || call(el, 'getAttribute', 'aria-hidden') === 'true') return true;
    if (read(el, 'tagName') === 'INPUT' && read(el, 'type') === 'hidden') return true;
    try {
      const cs = (viewOf(el) || window).getComputedStyle(el);
      if (cs && (cs.display === 'none' || cs.visibility === 'hidden')) return true;
    } catch (e) {}
    return false;
  }

  function isEditable(el) {
    if (read(el, 'isContentEditable') === true) return true;
    const v = call(el, 'getAttribute', 'contenteditable');
    return v !== null && /^(|true|plaintext-only)$/i.test(v);
  }

  function roleOf(el) {
    const explicit = attr(el, 'role');
    // A role is matched in any case, as browsers read it.
    if (explicit) return explicit.trim().toLowerCase().split(/\s+/)[0];
    const t = read(el, 'tagName');
    if (t === 'INPUT') return INPUT_ROLE[(read(el, 'type') || 'text').toLowerCase()] || 'textbox';
    if (t === 'A' && !call(el, 'hasAttribute', 'href')) return null;
    if (t === 'SELECT' && (read(el, 'multiple') || read(el, 'size') > 1)) return 'listbox';
    if (t === 'IMG' && call(el, 'getAttribute', 'alt') === '') return null;
    if (isEditable(el)) return 'textbox';
    return TAG_ROLE[t] || null;
  }

  function textOf(el) { return collapse(read(el, 'textContent')); }

  // Accessible name from content: text nodes joined with spaces at element boundaries, the way a person reading
  // adjacent inline spans hears "M t3-memory-ttl" rather than "Mt3-memory-ttl".
  function contentText(el) {
    const parts = [];
    const walk = (n) => {
      for (let c = read(n, 'firstChild'); c; c = read(c, 'nextSibling')) {
        if (read(c, 'nodeType') === 3) {
          const t = collapse(c.data ?? c.nodeValue);
          if (t) parts.push(t);
        } else if (read(c, 'nodeType') === 1 && !SKIP.has(read(c, 'tagName')) && !hidden(c)) {
          walk(c);
        }
      }
    };
    walk(el);
    return collapse(parts.join(' '));
  }

  function labelText(el) {
    const doc = docOf(el);
    const parts = [];
    if (read(el, 'id')) {
      for (const l of call(doc, 'querySelectorAll', 'label')) if (l.htmlFor === read(el, 'id')) parts.push(textOf(l));
    }
    const wrap = has(el, 'closest') && call(el, 'closest', 'label');
    if (wrap && !parts.length) parts.push(textOf(wrap));
    return collapse(parts.join(' '));
  }

  function nameOf(el, role) {
    const doc = docOf(el);
    const lb = attr(el, 'aria-labelledby');
    if (lb) {
      const t = lb.split(/\s+/).map((id) => { const e = call(doc, 'getElementById', id); return e ? textOf(e) : ''; }).join(' ');
      if (collapse(t)) return collapse(t);
    }
    const al = attr(el, 'aria-label');
    if (al) return collapse(al);
    const tag = read(el, 'tagName');
    if (tag === 'INPUT') {
      const ty = (read(el, 'type') || 'text').toLowerCase();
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
    try { all = call(root, 'querySelectorAll', '*'); } catch (e) {}
    for (const e of all) {
      note(call(e, 'getAttribute', 'data-periscope-ref'));
      if (read(e, 'shadowRoot')) max = Math.max(max, highestRef(read(e, 'shadowRoot'), depth));
      if (read(e, 'tagName') === 'IFRAME' && depth < 4) {
        try { if (read(e, 'contentDocument')) max = Math.max(max, highestRef(read(e, 'contentDocument'), depth + 1)); } catch (x) {}
      }
    }
    return max;
  }
  // A ref is kept only when well-formed and not already handed out in this snapshot: the page controls the
  // attribute, so a duplicate or malformed value is replaced rather than trusted.
  function stamp(el) {
    let r = call(el, 'getAttribute', 'data-periscope-ref');
    if (!r || !REF.test(r) || seen.has(r)) {
      if (counter < 0) counter = highestRef(document, 0);
      do { r = 'e' + (++counter); } while (seen.has(r));
      call(el, 'setAttribute', 'data-periscope-ref', r);
    }
    seen.add(r);
    return r;
  }

  // What an act is bound to: the document, what the element is and where using it leads. A random mark tells one
  // document from the next, as refs start again at e1 in each.
  // A symbol: no element's name is one.
  const MARK = Symbol.for('periscope.document');
  function markOf(doc) {
    if (typeof doc[MARK] !== 'string') {
      const n = new Uint32Array(4);
      try { crypto.getRandomValues(n); } catch (e) { for (let i = 0; i < n.length; i++) n[i] = Math.random() * 4294967296; }
      Object.defineProperty(doc, MARK, { value: Array.from(n).join('-'), configurable: true });
    }
    return doc[MARK];
  }
  function up(n) { return read(n, 'parentElement') || (has(n, 'getRootNode') && read(call(n, 'getRootNode'), 'host')) || null; }
  function around(el, selector) { for (let n = el; n; n = up(n)) if (is(n, selector)) return n; return null; }
  function leads(doc, address) {
    if (address === null) return null;
    try { return new URL(address, read(doc, 'baseURI')).href; } catch (e) { return address; }
  }
  function kindOf(el) {
    return [read(el, 'tagName'), read(el, 'type') || null, call(el, 'getAttribute', 'name'), call(el, 'getAttribute', 'autocomplete'), isEditable(el), sensitive(el)];
  }
  // The link and the form that using the element follows or sends, through open shadow roots.
  function goes(el) {
    const doc = docOf(el);
    const a = around(el, 'a[href], area[href]');
    const link = a && [leads(doc, a.getAttribute('href')), a.getAttribute('target'), a.getAttribute('download')];
    const f = read(el, 'form') || around(el, 'form');
    const form = f && [leads(doc, call(f, 'getAttribute', 'action') || ''), call(f, 'getAttribute', 'method'), call(f, 'getAttribute', 'target'), call(f, 'getAttribute', 'enctype'),
      leads(doc, call(el, 'getAttribute', 'formaction')), call(el, 'getAttribute', 'formmethod'), call(el, 'getAttribute', 'formtarget'), call(el, 'getAttribute', 'formenctype')];
    return [link, form];
  }
  const SENT_AS_WRITTEN = new Set(['submit', 'button', 'reset', 'image', 'checkbox', 'radio']);
  // Never the content of a field: only what a button, a box or an option stands for.
  function stands(el) {
    if (read(el, 'tagName') === 'SELECT') return Array.from(el.options || [], (o) => [o.value, collapse(o.textContent)]);
    const plain = read(el, 'tagName') === 'BUTTON' || read(el, 'tagName') === 'OPTION' || (read(el, 'tagName') === 'INPUT' && SENT_AS_WRITTEN.has((read(el, 'type') || '').toLowerCase()));
    return plain ? call(el, 'getAttribute', 'value') : null;
  }
  // Buttons and links by their role, in any case, and by their element.
  const ACTING_ROLES = new Set(['button', 'link', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'switch', 'option', 'treeitem']);
  const actingRole = (el) => (call(el, 'getAttribute', 'role') || '').toLowerCase().split(/\s+/).some((r) => ACTING_ROLES.has(r));
  const CONTROLS = 'a, area, button, summary, input[type=button], input[type=submit], input[type=reset], input[type=image]';
  const isControl = (n) => read(n, 'nodeType') === 1 && (is(n, CONTROLS) || actingRole(n));
  // What a control says besides its name: the text it shows, and the alt, aria-label, title and SVG title of it and of
  // everything inside it, through shadow roots and slots. The words of an icon are often nowhere else.
  function says(el) {
    const found = new Set();
    const note = (t) => { const s = collapse(t); if (s) found.add(s); };
    const visit = (n) => {
      for (const a of ['alt', 'aria-label', 'title']) note(call(n, 'getAttribute', a));
      // SVG's <title>; the tag of HTML's own is in capitals.
      if (read(n, 'tagName') === 'title') note(read(n, 'textContent'));
      const root = read(n, 'shadowRoot');
      if (root) inside(root);
      if (read(n, 'tagName') === 'SLOT') {
        for (const c of call(n, 'assignedNodes', { flatten: true })) {
          if (read(c, 'nodeType') === 3) note(read(c, 'data'));
          else if (read(c, 'nodeType') === 1) { visit(c); inside(c); }
        }
      }
    };
    const inside = (from) => {
      note(contentText(from));
      for (const c of call(from, 'querySelectorAll', '*')) visit(c);
    };
    visit(el);
    inside(el);
    return Array.from(found);
  }
  // Named once in a snapshot: a clickable card is around everything in it.
  let named = null;
  function control(el) {
    let c = named && named.get(el);
    if (!c) {
      const tag = read(el, 'tagName').toLowerCase();
      const link = tag === 'a' || tag === 'area';
      const role = roleOf(el) || (link ? 'link' : '');
      const href = link ? call(el, 'getAttribute', 'href') || call(el, 'getAttribute', 'xlink:href') : null;
      c = { role, name: nameOf(el, role), tag, href: leads(docOf(el), href), says: says(el) };
      if (named) named.set(el, c);
    }
    return c;
  }
  // The buttons and links a press on `el` uses as well: those around it, as the press's own event goes (through slots
  // and open shadow roots), and whatever a label hands the press to.
  function within(el) {
    const found = new Set();
    const climb = (from) => {
      for (let n = from; n; n = read(n, 'assignedSlot') || up(n)) {
        if (n !== el && isControl(n)) found.add(n);
        const held = read(n, 'tagName') === 'LABEL' && read(n, 'control');
        if (held && held !== el && !found.has(held)) { found.add(held); climb(held); }
      }
    };
    climb(el);
    return Array.from(found, control);
  }
  // The button Enter presses from `el`: the first submit button of its form in tree order, which may stand outside
  // the form (`form="…"`) or not be shown.
  let defaults = null;
  function enterOf(el) {
    const f = read(el, 'form') || around(el, 'form');
    if (!f) return null;
    let b = defaults ? defaults.get(f) : undefined;
    if (b === undefined) {
      b = Array.from(call(call(f, 'getRootNode'), 'querySelectorAll', 'button, input'))
        .find((x) => read(x, 'form') === f && /^(submit|image)$/.test((read(x, 'type') || '').toLowerCase())) || null;
      if (defaults) defaults.set(f, b);
    }
    return b ? control(b) : null;
  }
  function sealOf(el, role, name) {
    const r = role === undefined ? roleOf(el) : role;
    const label = around(el, 'label');
    // Not `control`: that is the function describing a button or link, called below.
    const labelled = label && label.control;
    const behind = labelled && labelled !== el ? [kindOf(labelled), goes(labelled)] : null;
    return JSON.stringify([markOf(docOf(el)), r, name === undefined ? nameOf(el, r) : name, kindOf(el), goes(el), behind, stands(el), within(el), isControl(el) ? control(el).says : null, enterOf(el)]);
  }

  function sensitive(el) {
    if (read(el, 'tagName') !== 'INPUT') return false;
    const ty = (read(el, 'type') || '').toLowerCase();
    const ac = (attr(el, 'autocomplete') || '').toLowerCase();
    return ty === 'password' || SENSITIVE_AC.test(ac);
  }

  function describe(el, role, depth, inFrame) {
    const tag = read(el, 'tagName');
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
    if (tag === 'INPUT') n.inputType = (read(el, 'type') || 'text').toLowerCase();
    else if (tag === 'BUTTON') n.inputType = (read(el, 'type') || 'submit').toLowerCase();
    if (isField) {
      n.autocomplete = attr(el, 'autocomplete');
      n.fieldName = attr(el, 'name');
      n.placeholder = attr(el, 'placeholder');
      if (sensitive(el)) { n.redacted = true; if (read(el, 'value')) n.filled = true; }
      else if (tag === 'SELECT') { const o = read(el, 'selectedOptions') && read(el, 'selectedOptions')[0]; n.value = o ? collapse(o.value) : ''; }
      else if (!(read(el, 'type') === 'checkbox' || read(el, 'type') === 'radio')) n.value = read(el, 'value');
      n.disabled = !!read(el, 'disabled');
      n.readonly = !!read(el, 'readOnly');
      n.required = !!read(el, 'required');
      if (read(el, 'type') === 'checkbox' || read(el, 'type') === 'radio') n.checked = !!read(el, 'checked');
    } else {
      if (read(el, 'disabled')) n.disabled = true;
      if (attr(el, 'aria-checked') !== null) n.checked = call(el, 'getAttribute', 'aria-checked') === 'true';
    }
    if (tag === 'OPTION') { n.selected = !!el.selected; n.value = el.value; }
    if (attr(el, 'id')) n.id = read(el, 'id');
    if (tag === 'A' && read(el, 'href')) n.href = call(el, 'getAttribute', 'href');
    if (attr(el, 'aria-expanded') !== null) n.expanded = call(el, 'getAttribute', 'aria-expanded') === 'true';
    if (tag === 'DETAILS') n.expanded = read(el, 'open');
    const lv = /^H([1-6])$/.exec(tag);
    if (lv) n.level = +lv[1];
    else if (attr(el, 'aria-level')) n.level = +call(el, 'getAttribute', 'aria-level');
    if (attr(el, 'aria-disabled') === 'true') n.disabled = true;
    try { if (read(docOf(el), 'activeElement') === el) n.focused = true; } catch (e) {}
    n.within = within(el);
    if (isControl(el)) n.says = control(el).says;
    n.enter = enterOf(el);
    n.seal = sealOf(el, role, n.name);
    return n;
  }

  function snapshot() {
    seen = new Set();
    named = new Map();
    defaults = new Map();
    const nodes = [];
    function walk(node, depth, inFrame, emitText) {
      for (let c = read(node, 'firstChild'); c; c = read(c, 'nextSibling')) {
        if (read(c, 'nodeType') === 3) {
          if (!emitText) continue;
          const t = collapse(c.nodeValue);
          if (t) nodes.push({ role: 'text', name: t, tag: '#text', depth, inFrame });
          continue;
        }
        if (read(c, 'nodeType') !== 1 || SKIP.has(read(c, 'tagName')) || hidden(c)) continue;
        const role = roleOf(c);
        let childDepth = depth;
        let childText = emitText;
        if (role) {
          const n = describe(c, role, depth, inFrame);
          nodes.push(n);
          childDepth = depth + 1;
          if (NAME_FROM_CONTENT.has(role) && n.name) childText = false;
          if (read(c, 'tagName') === 'SELECT' || read(c, 'tagName') === 'TEXTAREA' || (read(c, 'tagName') === 'INPUT')) {
            if (read(c, 'tagName') === 'SELECT') walk(c, childDepth, inFrame, false);
            continue;
          }
          if (read(c, 'tagName') === 'IMG') continue;
        }
        if (read(c, 'tagName') === 'IFRAME') {
          let d = null;
          try { d = c.contentDocument; } catch (e) {}
          if (d && read(d, 'body')) walk(read(d, 'body'), childDepth, true, true);
          continue;
        }
        if (read(c, 'shadowRoot')) walk(read(c, 'shadowRoot'), childDepth, inFrame, childText);
        walk(c, childDepth, inFrame, childText);
      }
    }
    if (read(document, 'body')) walk(read(document, 'body'), 0, false, true);
    named = null;
    defaults = null;
    return { url: location.href, title: read(document, 'title'), nodes };
  }

  function findIn(doc, ref, depth) {
    const sel = '[data-periscope-ref="' + String(ref).replace(/"/g, '') + '"]';
    let el = null;
    try { el = call(doc, 'querySelector', sel); } catch (e) {}
    if (el) return el;
    const all = call(doc, 'querySelectorAll', '*');
    for (const e of all) {
      if (read(e, 'shadowRoot')) { const r = findShadow(read(e, 'shadowRoot'), sel); if (r) return r; }
    }
    if (depth > 4) return null;
    for (const f of call(doc, 'querySelectorAll', 'iframe')) {
      try { if (f.contentDocument) { const r = findIn(f.contentDocument, ref, depth + 1); if (r) return r; } } catch (e) {}
    }
    return null;
  }
  function findShadow(root, sel) {
    const el = root.querySelector(sel);
    if (el) return el;
    for (const e of root.querySelectorAll('*')) if (read(e, 'shadowRoot')) { const r = findShadow(read(e, 'shadowRoot'), sel); if (r) return r; }
    return null;
  }
  function find(ref) { return findIn(document, ref, 0); }
  function need(ref) { const el = find(ref); if (!el) throw new Error('ELEMENT_NOT_FOUND ' + ref); return el; }
  // Typing acts on exactly the element the safety check judged: a label is never redirected to its field, and
  // focusing one would let the browser forward the keys to a field the guard never saw.
  function field(ref) {
    const el = need(ref);
    if (read(el, 'tagName') === 'LABEL' || !typable(el)) throw new Error('NOT_EDITABLE ' + ref);
    return el;
  }
  const NOT_TYPABLE = new Set(['button', 'submit', 'reset', 'image', 'file', 'hidden']);
  // Only these can take typed input; focusing anything else leaves focus where it was, so keys would land elsewhere.
  function typable(el) {
    if (isEditable(el)) return true;
    if (read(el, 'tagName') === 'INPUT') return !NOT_TYPABLE.has((read(el, 'type') || 'text').toLowerCase());
    return read(el, 'tagName') === 'TEXTAREA' || read(el, 'tagName') === 'SELECT';
  }
  function takesValue(el) { return read(el, 'tagName') === 'INPUT' || read(el, 'tagName') === 'TEXTAREA' || read(el, 'tagName') === 'SELECT'; }

  function frameOffset(el) {
    let x = 0, y = 0;
    let win = viewOf(el);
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
  S.hasText = (t) => !!read(document, 'body') && read(document, 'body').innerText !== undefined
    ? (read(document, 'body').innerText || '').includes(t) || (read(document, 'body').textContent || '').includes(t)
    : (read(document, 'documentElement').textContent || '').includes(t);
  S.layout = function () {
    const probe = [read(document, 'documentElement'), read(document, 'body'), ...Array.from(call(document, 'querySelectorAll', 'body *')).slice(0, 8)];
    for (const e of probe) {
      if (!e) continue;
      const r = call(e, 'getBoundingClientRect');
      if (r.width > 0 && r.height > 0) return true;
    }
    return false;
  };
  S.rect = function (ref) {
    const el = need(ref);
    try { call(el, 'scrollIntoView', { block: 'center', inline: 'center' }); } catch (e) {}
    const r = call(el, 'getBoundingClientRect');
    const [ox, oy] = frameOffset(el);
    return { x: r.left + ox + r.width / 2, y: r.top + oy + r.height / 2, w: r.width, h: r.height };
  };
  // For recording what a person does: the element with a ref under a point, and the one that has the focus.
  const ACTS = 'a[href],button,input,select,textarea,label,summary,[role],[onclick],[tabindex],[contenteditable]';
  function innermost(el, x, y) {
    while (el) {
      if (read(el, 'shadowRoot')) {
        const inner = read(el, 'shadowRoot').elementFromPoint(x, y);
        if (inner && inner !== el) { el = inner; continue; }
      }
      if (read(el, 'tagName') === 'IFRAME') {
        try {
          const r = call(el, 'getBoundingClientRect');
          const inner = el.contentDocument && call(el.contentDocument, 'elementFromPoint', x - r.left, y - r.top);
          if (inner) { x -= r.left; y -= r.top; el = inner; continue; }
        } catch (e) {}
      }
      return el;
    }
    return null;
  }
  S.refAt = function (x, y) {
    let el = innermost(call(document, 'elementFromPoint', x, y), x, y);
    while (el && !call(el, 'matches', ACTS)) el = up(el);
    return el ? call(el, 'getAttribute', 'data-periscope-ref') : null;
  };
  S.activeRef = function () {
    let el = read(document, 'activeElement');
    for (;;) {
      if (el && read(el, 'shadowRoot') && read(el, 'shadowRoot').activeElement) { el = read(el, 'shadowRoot').activeElement; continue; }
      if (el && read(el, 'tagName') === 'IFRAME') {
        try {
          const d = el.contentDocument;
          if (d && read(d, 'activeElement') && read(d, 'activeElement') !== read(d, 'body')) { el = read(d, 'activeElement'); continue; }
        } catch (e) {}
      }
      break;
    }
    return el && el !== read(document, 'body') ? call(el, 'getAttribute', 'data-periscope-ref') : null;
  };
  S.focus = function (ref, selectAll) {
    const el = selectAll ? field(ref) : need(ref);
    call(el, 'focus');
    if (selectAll && has(el, 'select')) { try { call(el, 'select'); } catch (e) {} }
    else if (selectAll && read(el, 'isContentEditable')) {
      const sel = viewOf(el).getSelection();
      sel.selectAllChildren(el);
    }
    return true;
  };
  function fire(el, type, init) {
    const w = viewOf(el) || window;
    const Ev = type === 'input' && w.InputEvent ? w.InputEvent : w.Event;
    call(el, 'dispatchEvent', new Ev(type, Object.assign({ bubbles: true, cancelable: false }, init || {})));
  }
  function setValue(el, v) {
    const proto = read(el, 'tagName') === 'TEXTAREA' ? viewOf(el).HTMLTextAreaElement.prototype
      : read(el, 'tagName') === 'SELECT' ? viewOf(el).HTMLSelectElement.prototype
        : viewOf(el).HTMLInputElement.prototype;
    const d = Object.getOwnPropertyDescriptor(proto, 'value');
    if (d && d.set) d.set.call(el, v); else el.value = v;
  }
  const TEXT_TYPES = new Set(['', 'text', 'search', 'tel', 'url', 'email', 'password']);
  function textLike(el) {
    if (read(el, 'tagName') === 'TEXTAREA') return true;
    return read(el, 'tagName') === 'INPUT' && TEXT_TYPES.has((call(el, 'getAttribute', 'type') || '').toLowerCase()) && !el.multiple;
  }
  // The value the field should hold after the browser's own sanitising (newlines, url/email whitespace).
  function sanitized(el, s) {
    s = String(s).replace(/\r\n?/g, '\n');
    if (read(el, 'tagName') === 'INPUT') {
      s = s.replace(/\n/g, '');
      const t = (call(el, 'getAttribute', 'type') || '').toLowerCase();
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
      const FD = (viewOf(el) || window).FormData;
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
    throw new Error('VALUE_NOT_SET ' + (ref || read(el, 'tagName').toLowerCase()));
  }
  // Lets the driver confirm that real key input reached the field; an engine may accept the input command and do nothing.
  // The element that really holds focus, followed into open shadow roots and same-origin frames.
  function deepActive() {
    let a = read(document, 'activeElement');
    for (let i = 0; a && i < 16; i++) {
      let inner = null;
      if (read(a, 'shadowRoot') && read(a, 'shadowRoot').activeElement) inner = read(a, 'shadowRoot').activeElement;
      else if (read(a, 'tagName') === 'IFRAME') { try { const d = a.contentDocument; if (d && read(d, 'activeElement') && read(d, 'activeElement') !== read(d, 'body')) inner = read(d, 'activeElement'); } catch (e) {} }
      if (!inner) break;
      a = inner;
    }
    return a;
  }
  // True only when the named element itself has focus; any key input sent when this is false would reach another element.
  S.focused = function (ref) { return deepActive() === need(ref); };
  S.holds = function (ref, text) {
    const el = field(ref);
    if (read(el, 'isContentEditable')) return read(el, 'textContent') === text;
    // Anything else only received the keys if it actually has focus.
    if (!takesValue(el)) { const a = read(docOf(el), 'activeElement'); return a === el || call(el, 'contains', a); }
    return sticks(el, text);
  };
  S.domType = function (ref, text) {
    const el = field(ref);
    call(el, 'focus');
    if (read(el, 'isContentEditable')) { Reflect.set(Node.prototype, 'textContent', text, el); fire(el, 'input'); return true; }
    if (!takesValue(el)) throw new Error('NOT_EDITABLE ' + ref);
    setText(el, text, ref);
    fire(el, 'input', { data: text, inputType: 'insertText' });
    fire(el, 'change');
    return true;
  };
  S.domSelect = function (ref, value) {
    const el = need(ref);
    if (read(el, 'tagName') !== 'SELECT') throw new Error('NOT_SELECT ' + ref);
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
    try { call(el, 'scrollIntoView', { block: 'center' }); } catch (e) {}
    call(el, 'click');
    return true;
  };
  const activates = (n) => read(n, 'nodeType') === 1 && (is(n, 'a[href], area[href], button, input, select, textarea, label, summary') || actingRole(n));
  const FOCUSABLE = 'a[href], area[href], button, input, select, textarea, summary, iframe, [tabindex], [contenteditable]';
  // The deepest part of `el` at its middle, as a real click names it. `el` itself when something lies over it or when
  // that part has an act of its own, such as a link put inside a button.
  function under(el, x, y) {
    let hit = null;
    try { hit = deepest(call(el, 'getRootNode'), x, y); } catch (e) {}
    return partOf(hit, el) ? hit : el;
  }
  // What lies on top at (x, y), followed into open shadow roots.
  function deepest(root, x, y) {
    let hit = call(root, 'elementFromPoint', x, y);
    while (hit && read(hit, 'shadowRoot')) {
      const deeper = read(hit, 'shadowRoot').elementFromPoint(x, y);
      if (!deeper || deeper === hit) break;
      hit = deeper;
    }
    return hit;
  }
  // Whether acting on `hit` is acting on `el`: it is `el` or a part of it with no act of its own.
  function partOf(hit, el) {
    for (let n = hit; n; n = up(n)) {
      if (n === el) return true;
      if (activates(n)) break;
    }
    return false;
  }
  // The events a mouse click makes, dispatched here: input sent through the engine arrives after this run is over, by
  // when another document may be in its place.
  function press(el, layout) {
    try { call(el, 'scrollIntoView', { block: 'center', inline: 'center' }); } catch (e) {}
    const box = layout ? call(el, 'getBoundingClientRect') : null;
    if (!box || !(box.width > 0 && box.height > 0)) { call(el, 'click'); return true; }
    let off = read(el, 'disabled') === true;
    try { off = off || call(el, 'matches', ':disabled'); } catch (e) {}
    if (off) return true;
    const x = box.left + box.width / 2, y = box.top + box.height / 2;
    const at = under(el, x, y);
    const w = viewOf(el) || window;
    const send = (type, more) => {
      const pointer = type.startsWith('pointer');
      const Ev = pointer ? w.PointerEvent : w.MouseEvent;
      if (!Ev) return true;
      const still = type.endsWith('enter');
      return call(at, 'dispatchEvent', new Ev(type, Object.assign(
        { bubbles: !still, cancelable: !still, composed: true, view: w, clientX: x, clientY: y, button: 0, detail: 1 },
        pointer ? { pointerId: 1, pointerType: 'mouse', isPrimary: true } : {}, more)));
    };
    for (const type of ['pointerover', 'pointerenter', 'mouseover', 'mouseenter', 'pointermove', 'mousemove']) send(type, { detail: 0 });
    send('pointerdown', { buttons: 1 });
    if (send('mousedown', { buttons: 1 })) {
      const f = around(at, FOCUSABLE);
      try {
        if (f) call(f, 'focus', { preventScroll: true });
        else { const a = deepActive(); if (a && a !== read(docOf(a), 'body') && has(a, 'blur')) call(a, 'blur'); }
      } catch (e) {}
    }
    send('pointerup');
    send('mouseup');
    send('click');
    return true;
  }
  // The browser's own editing command, so that the events are its own. False where it did not take.
  function edit(el, text) {
    if (!read(el, 'isContentEditable') && !textLike(el)) return false;
    try {
      const doc = docOf(el);
      if (read(el, 'isContentEditable')) read(doc, 'defaultView').getSelection().selectAllChildren(el);
      else call(el, 'select');
      if (!(text ? call(doc, 'execCommand', 'insertText', false, text) : call(doc, 'execCommand', 'delete'))) return false;
    } catch (e) { return false; }
    return read(el, 'isContentEditable') ? read(el, 'textContent') === text : sticks(el, text);
  }
  function enter(ref, text, layout) {
    const el = field(ref);
    const kind = JSON.stringify(kindOf(el));
    try { call(el, 'scrollIntoView', { block: 'center' }); } catch (e) {}
    call(el, 'focus');
    // A field that does not take the focus is not one a person could type into either.
    if (layout && deepActive() !== el) throw new Error('NOT_EDITABLE ' + ref);
    // The page's focus handlers have just run.
    if (JSON.stringify(kindOf(el)) !== kind) throw new Error('PAGE_CHANGED ' + ref);
    if (layout && edit(el, text)) return true;
    return S.domType(ref, text);
  }
  // An agent's act. The check and the act are one run of this script, so the page cannot move or change in between.
  // The element `ref` names now, if it still is what the seal says.
  function checked(ref, seal) {
    const el = find(ref);
    if (!el || sealOf(el) !== seal) throw new Error('PAGE_CHANGED ' + ref);
    return el;
  }
  // Elements a real press opens a list or picker of the browser's own on, which would take the input that follows.
  const PICKS = 'select, option, input[type=color], input[type=date], input[type=datetime-local], input[type=file], input[type=month], input[type=time], input[type=week]';
  // Where the engine's pointer goes to press the middle of `el`; null where it would not get there: no box, or
  // something else lies on top at any level of frames.
  function spot(el) {
    const box = call(el, 'getBoundingClientRect');
    if (!(box.width > 0 && box.height > 0)) return null;
    let x = box.left + box.width / 2, y = box.top + box.height / 2;
    let node = el, win = viewOf(el);
    for (;;) {
      if (!partOf(deepest(docOf(node), x, y), node)) return null;
      const f = win.frameElement;
      if (!f) break;
      const r = f.getBoundingClientRect(), s = win.parent.getComputedStyle(f);
      x += r.left + f.clientLeft + parseFloat(s.paddingLeft);
      y += r.top + f.clientTop + parseFloat(s.paddingTop);
      node = f;
      win = win.parent;
    }
    // Input is counted from what is on screen, layout from the window: they differ where the page is shown zoomed.
    const v = win.visualViewport;
    return v ? { x: x - v.offsetLeft, y: y - v.offsetTop } : { x, y };
  }
  // Where `el` lies in the picture of the page, for the person to see. It decides nothing and acts on nothing. Null when
  // none of it shows. `viewWidth` is the CSS width the picture covers, so the screen can scale the box to it.
  S.box = function (ref, seal) {
    const el = checked(ref, seal);
    const r = call(el, 'getBoundingClientRect');
    let x = r.left, y = r.top, win = viewOf(el);
    while (win !== window) {
      const f = win && win.frameElement;
      // Scrolled out of its own frame, or the frame is gone.
      if (!f || x + r.width <= 0 || y + r.height <= 0 || x >= win.innerWidth || y >= win.innerHeight) return null;
      const at = f.getBoundingClientRect(), s = win.parent.getComputedStyle(f);
      x += at.left + f.clientLeft + parseFloat(s.paddingLeft);
      y += at.top + f.clientTop + parseFloat(s.paddingTop);
      win = win.parent;
    }
    const v = window.visualViewport || { offsetLeft: 0, offsetTop: 0, width: innerWidth, height: innerHeight, scale: 1 };
    const root = read(document, 'compatMode') === 'BackCompat' ? read(document, 'body') : read(document, 'documentElement');
    // A desktop scrollbar is in the picture and not in the visual viewport. derive: the engines' scrollbars are 15 to
    // 17 CSS px; a wider difference is the layout viewport of a mobile page, not a scrollbar.
    const bar = (all, inner) => (all - inner > 0 && all - inner <= 24 ? (all - inner) / v.scale : 0);
    const viewWidth = v.width + bar(innerWidth, root ? root.clientWidth : innerWidth);
    const viewHeight = v.height + bar(innerHeight, root ? root.clientHeight : innerHeight);
    x -= v.offsetLeft;
    y -= v.offsetTop;
    if (!(r.width > 0 && r.height > 0) || x + r.width <= 0 || y + r.height <= 0 || x >= viewWidth || y >= viewHeight) return null;
    const n = Math.round;
    return { x: n(x), y: n(y), width: n(r.width), height: n(r.height), viewWidth: n(viewWidth), viewHeight: n(viewHeight) };
  };
  S.aim = checked;
  // Run in the guard's world (guard.js) on the element `aim` handed over, so on that element of that document. Arms the
  // document for one press on it and says where to send that press; null where the act was done here instead.
  S.arm = function (el, ref, seal, token) {
    const win = viewOf(el);
    // The first part of a seal is the mark of the document, which each world keeps for itself.
    const rest = (s) => JSON.stringify(JSON.parse(s).slice(1));
    const was = rest(seal);
    const holds = () => read(el, 'isConnected') && rest(sealOf(el)) === was;
    if (!win || !holds()) throw new Error('PAGE_CHANGED ' + ref);
    try { call(el, 'scrollIntoView', { block: 'center', inline: 'center', behavior: 'instant' }); } catch (e) {}
    const guard = win.__periscopeGuard;
    let at = null;
    try { if (!call(el, 'matches', ':disabled') && !call(el, 'matches', PICKS)) at = spot(el); } catch (e) {}
    if (!at || !guard || typeof win.__periscopeClicked !== 'function') {
      press(el, true);
      return null;
    }
    // Kept on the element so that a disarm reaches this guard wherever the page has moved the element since.
    el[Symbol.for('periscope.armed')] = guard;
    guard.arm({
      holds: (path) => {
        for (const n of path) {
          if (n === el) return holds();
          if (activates(n)) break;
        }
        return false;
      },
      done: () => win.__periscopeClicked(String(token)),
      held: () => win.__periscopeClicked('held ' + token),
    });
    return at;
  };
  S.act = function (ref, seal, kind, value, layout) {
    const el = checked(ref, seal);
    if (kind === 'click') return press(el, layout);
    if (kind === 'type') return enter(ref, value, layout);
    if (kind === 'submit') return S.domSubmit(ref);
    return S.domSelect(ref, value);
  };
  S.domSubmit = function (ref) {
    const el = need(ref);
    const form = read(el, 'tagName') === 'FORM' ? el : (read(el, 'form') || call(el, 'closest', 'form'));
    if (!form) throw new Error('NO_FORM ' + ref);
    if (has(form, 'requestSubmit')) call(form, 'requestSubmit'); else call(form, 'submit');
    return true;
  };
  S.domKey = function (key, mods) {
    const el = read(document, 'activeElement') || read(document, 'body');
    const init = { key, bubbles: true, cancelable: true, ctrlKey: !!mods.ctrl, shiftKey: !!mods.shift, altKey: !!mods.alt, metaKey: !!mods.meta };
    const ok = call(el, 'dispatchEvent', new KeyboardEvent('keydown', init));
    if (ok) {
      if (key === 'Enter') {
        if (read(el, 'tagName') === 'TEXTAREA') { setText(el, el.value + '\n'); fire(el, 'input'); }
        else if (read(el, 'form') && read(el, 'tagName') === 'INPUT') { if (has(read(el, 'form'), 'requestSubmit')) call(read(el, 'form'), 'requestSubmit'); }
        else if (read(el, 'tagName') === 'BUTTON' || read(el, 'tagName') === 'A') call(el, 'click');
      } else if (key === 'Backspace' && read(el, 'value') !== undefined) { setText(el, el.value.slice(0, -1)); fire(el, 'input'); }
      else if (key.length === 1 && read(el, 'value') !== undefined && !mods.ctrl && !mods.meta) { setText(el, el.value + key); fire(el, 'input'); }
      else if (key === 'Tab') {
        const f = Array.from(call(document, 'querySelectorAll', 'a[href],button,input,select,textarea,[tabindex]')).filter((e) => !read(e, 'disabled') && read(e, 'tabIndex') >= 0);
        const i = f.indexOf(el);
        const nx = f[(i + (mods.shift ? -1 : 1) + f.length) % f.length];
        if (nx) call(nx, 'focus');
      }
    }
    call(el, 'dispatchEvent', new KeyboardEvent('keyup', init));
    return true;
  };
  S.domInsert = function (text) {
    const el = read(document, 'activeElement');
    if (!el || read(el, 'value') === undefined) throw new Error('NO_FOCUSED_FIELD');
    setText(el, el.value + text);
    fire(el, 'input', { data: text, inputType: 'insertText' });
    return true;
  };
  S.domScroll = function (dx, dy) { window.scrollBy(dx, dy); return true; };

  return S;
})()
