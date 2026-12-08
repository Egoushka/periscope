// Runs js/walker.js (injected fresh each time, as the driver does) against a tiny fake DOM.
// Usage: node walker_refs.js <path to walker.js>. Exits non-zero with a message on the first failed check.
const fs = require('fs');
const assert = require('assert');

const all = [];
const view = { getComputedStyle: () => ({ display: 'block', visibility: 'visible' }) };
const doc = { body: null, title: 't', querySelectorAll: () => all.slice(), getElementById: () => null };
globalThis.document = doc;
globalThis.location = { href: 'http://x.test/' };

function button(text, ref) {
  const attrs = ref ? { 'data-periscope-ref': ref } : {};
  const el = {
    nodeType: 1, tagName: 'BUTTON', hidden: false, shadowRoot: null, type: 'submit', ownerDocument: Object.assign(doc, { defaultView: view }),
    firstChild: { nodeType: 3, nodeValue: text, nextSibling: null }, nextSibling: null, textContent: text,
    getAttribute: (n) => (n in attrs ? attrs[n] : null), setAttribute(n, v) { attrs[n] = String(v); }, hasAttribute: (n) => n in attrs,
  };
  all.push(el);
  return el;
}
function mount(...els) {
  els.forEach((e, i) => { e.nextSibling = els[i + 1] || null; });
  doc.body = { nodeType: 1, tagName: 'BODY', firstChild: els[0] || null, nextSibling: null };
}
const inject = () => (0, eval)(fs.readFileSync(process.argv[2], 'utf8'));
const refs = (s) => s.nodes.filter((n) => n.role === 'button').map((n) => n.ref);

// A hostile page plants its own script object and expects the driver to call it.
const HOSTILE = { v: 1, snapshot: () => { throw new Error('the page object was used'); } };
globalThis.__periscope = HOSTILE;

const a = button('A');
const b = button('B');
mount(a, b);
const first = refs(inject().snapshot());
assert.deepStrictEqual(first, ['e1', 'e2']);
assert.strictEqual(globalThis.__periscope, HOSTILE, 'the script must not publish itself on the page');

assert.deepStrictEqual(refs(inject().snapshot()), first, 'refs stay the same across two snapshots');

const c = button('C');
mount(a, c, b);
const third = refs(inject().snapshot());
assert.deepStrictEqual(third, ['e1', 'e3', 'e2'], 'a new element gets a ref no existing element uses');

// Page-authored refs: malformed or duplicated ones are replaced, never trusted.
all.length = 0;
const x = button('X', 'e5');
const y = button('Y', 'e5');
const z = button('Z', '"><script>');
const w = button('W', 'e99999999999');
mount(x, y, z, w);
const got = refs(inject().snapshot());
assert.strictEqual(got[0], 'e5');
assert.strictEqual(new Set(got).size, 4, 'every ref is unique: ' + got);
for (const r of got) assert(/^e\d{1,9}$/.test(r), r);
assert.deepStrictEqual(refs(inject().snapshot()), got, 'and they stay stable once replaced');
console.log('walker ref checks passed');
