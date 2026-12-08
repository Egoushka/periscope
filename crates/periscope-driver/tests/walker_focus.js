// Typing must reach exactly the named element: the script says whether the named element itself holds focus,
// following open shadow roots and same-origin frames, and refuses non-fields before any focus is attempted.
// Usage: node walker_focus.js <path to walker.js>. Exits non-zero with a message on the first failed check.
const fs = require('fs');
const assert = require('assert');

function el(tag, ref, extra) {
  const attrs = { 'data-periscope-ref': ref };
  const e = Object.assign({
    nodeType: 1, tagName: tag, shadowRoot: null, type: undefined, isContentEditable: false, ownerDocument: null,
    getAttribute: (n) => (n in attrs ? attrs[n] : null), hasAttribute: (n) => n in attrs,
    focus() { this.ownerDocument.activeElement = this; },
  }, extra || {});
  return e;
}
function docOf(...els) {
  const d = { activeElement: null, body: { tagName: 'BODY' }, defaultView: { getSelection: () => ({ selectAllChildren() {} }) }, all: els, frames: [], querySelector: (s) => lookup(d.all, s), querySelectorAll: (s) => (s === 'iframe' ? d.frames : d.all) };
  els.forEach((e) => { e.ownerDocument = d; });
  return d;
}
function lookup(list, sel) {
  const ref = /"([^"]*)"/.exec(sel)[1];
  return list.find((e) => e.getAttribute('data-periscope-ref') === ref) || null;
}
const inject = () => (0, eval)(fs.readFileSync(process.argv[2], 'utf8'));
const thrown = (f) => { try { f(); } catch (e) { return String(e.message); } return null; };
globalThis.location = { href: 'http://x.test/' };

// The password field holds focus; the heading cannot take it.
const pw = el('INPUT', 'e1', { type: 'password' });
const h = el('H1', 'e2', { focus() {} });
const doc = (globalThis.document = docOf(pw, h));
pw.focus();
let S = inject();
assert.strictEqual(S.focused('e1'), true);
assert.strictEqual(S.focused('e2'), false, 'a heading is not the focused element');
assert.strictEqual(thrown(() => S.focus('e2', true)), 'NOT_EDITABLE e2', 'a non-field is refused before focus is attempted');
assert.strictEqual(doc.activeElement, pw);

// Elements that take no typed input are refused; real fields are not.
for (const [tag, type] of [['INPUT', 'submit'], ['INPUT', 'button'], ['INPUT', 'file'], ['BUTTON', 'submit'], ['DIV', undefined], ['LABEL', undefined]]) {
  const b = el(tag, 'e9', { type });
  globalThis.document = docOf(b);
  assert.strictEqual(thrown(() => inject().focus('e9', true)), 'NOT_EDITABLE e9', tag + ' ' + type);
}
for (const [tag, type, ce] of [['INPUT', 'text'], ['INPUT', 'checkbox'], ['INPUT', 'radio'], ['TEXTAREA'], ['SELECT'], ['DIV', undefined, true]]) {
  const f = el(tag, 'e9', { type, isContentEditable: !!ce });
  globalThis.document = docOf(f);
  assert.strictEqual(thrown(() => inject().focus('e9', true)), null, tag);
  assert.strictEqual(inject().focused('e9'), true, tag + ' holds focus after focus()');
}

// A field whose focus() does not take leaves focus elsewhere: not focused.
const a = el('INPUT', 'e1', { type: 'text' });
const stuck = el('INPUT', 'e2', { type: 'text', focus() {} });
globalThis.document = docOf(a, stuck);
a.focus();
assert.strictEqual(inject().focused('e2'), false);

// Open shadow root: the inner element is focused, its host is not.
const host = el('DIV', 'e1');
const inner = el('INPUT', 'e2', { type: 'text' });
const root = { activeElement: inner, querySelector: (s) => lookup([inner], s), querySelectorAll: () => [] };
inner.ownerDocument = { activeElement: null };
host.shadowRoot = root;
const d2 = (globalThis.document = docOf(host));
d2.activeElement = host;
S = inject();
assert.strictEqual(S.focused('e2'), true);
assert.strictEqual(S.focused('e1'), false);

// Same-origin frame: the field inside it is focused, the frame element is not.
const fin = el('INPUT', 'e3', { type: 'text' });
const fdoc = docOf(fin);
fin.focus();
const frame = el('IFRAME', 'e1', { contentDocument: fdoc });
const d3 = (globalThis.document = docOf(frame));
d3.frames = [frame];
d3.activeElement = frame;
S = inject();
assert.strictEqual(S.focused('e3'), true);
assert.strictEqual(S.focused('e1'), false);

// A frame the page script cannot read (cross-origin) is judged as the frame element itself.
const xframe = el('IFRAME', 'e1', {});
Object.defineProperty(xframe, 'contentDocument', { get() { throw new Error('blocked'); } });
const d4 = (globalThis.document = docOf(xframe));
d4.frames = [xframe];
d4.activeElement = xframe;
assert.strictEqual(inject().focused('e1'), true);

// An unknown ref is an error, never a quiet false.
assert.strictEqual(thrown(() => inject().focused('e77')), 'ELEMENT_NOT_FOUND e77');
