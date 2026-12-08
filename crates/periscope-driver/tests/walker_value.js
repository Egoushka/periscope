// Runs js/walker.js against a hand-made DOM whose text inputs misbehave in the ways an engine can.
// Usage: node walker_value.js <path to walker.js>. Exits non-zero with a message on the first failed check.
const fs = require('fs');
const assert = require('assert');

const registry = new Map();
globalThis.location = { href: 'http://x.test/' };
globalThis.document = {
  body: null,
  title: '',
  querySelector(sel) { return registry.get(/"([^"]*)"/.exec(sel)[1]) || null; },
  querySelectorAll() { return []; },
};

// kind: ok | strip (single-line sanitising) | attr-only (property is not what submission reads) | own-setter (prototype setter is dead) | dead
function field(ref, kind) {
  const st = { prop: '', attrs: { type: 'text' } };
  class HTMLInputElement {}
  const submitted = () => (kind === 'attr-only' ? st.attrs.value || '' : st.prop);
  const accessor = {
    get() { return st.prop; },
    set(v) { st.prop = kind === 'strip' ? String(v).replace(/[\r\n]/g, '') : String(v); },
  };
  if (kind === 'dead') Object.defineProperty(HTMLInputElement.prototype, 'value', { get: () => '', set() {} });
  else if (kind === 'own-setter') Object.defineProperty(HTMLInputElement.prototype, 'value', { get: () => '', set() {} });
  else Object.defineProperty(HTMLInputElement.prototype, 'value', accessor);
  const el = new HTMLInputElement();
  if (kind === 'own-setter') Object.defineProperty(el, 'value', accessor);
  const form = { fields: [] };
  function FormData(f) { this.getAll = (n) => f.fields.filter((x) => x.name === n).map((x) => x.submitted()); }
  Object.assign(el, {
    tagName: 'INPUT', name: ref + '-name', disabled: false, form, isContentEditable: false,
    ownerDocument: { defaultView: { HTMLInputElement, HTMLTextAreaElement: class {}, HTMLSelectElement: class {}, FormData, Event: class { constructor(t) { this.type = t; } } } },
    focus() {}, dispatchEvent() { return true; },
    getAttribute: (n) => (n in st.attrs ? st.attrs[n] : null),
    setAttribute(n, v) { st.attrs[n] = String(v); },
    submitted,
  });
  form.fields.push(el);
  registry.set(ref, el);
  return el;
}

const S = (0, eval)(fs.readFileSync(process.argv[2], 'utf8'));
const SECRET = 'typed-text-xyz';

const ok = field('e1', 'ok');
S.domType('e1', SECRET);
assert.strictEqual(ok.submitted(), SECRET, 'a normal field keeps the text');

const own = field('e2', 'own-setter');
S.domType('e2', SECRET);
assert.strictEqual(own.submitted(), SECRET, 'falls back to plain assignment');

const attr = field('e3', 'attr-only');
S.domType('e3', SECRET);
assert.strictEqual(attr.submitted(), SECRET, 'falls back to the value attribute when submission ignores the property');

field('e4', 'dead');
let err = null;
try { S.domType('e4', SECRET); } catch (e) { err = e; }
assert(err, 'a value that never sticks must throw');
assert(/VALUE_NOT_SET e4/.test(err.message), err.message);
assert(!err.message.includes(SECRET), 'the error must not echo the typed text');

// Newlines are stripped by a real single-line input; that is not a lost value.
const nl = field('e5', 'strip');
S.domType('e5', 'a\nb');
assert.strictEqual(nl.submitted(), 'ab');
console.log('walker value checks passed');
