// Put into every document before its scripts run, in a world of its own that the page can neither read nor reach.
// An agent's press is engine input carrying values no mouse reports (the tilt and twist below, as in page.rs). Such a
// press passes only where this document was armed for it, only once, and only if it arrives soon after. Everything
// else, the person's input included, goes through untouched.
(() => {
  // Its own property only: an element of the same name is a property of the window too.
  if (Object.prototype.hasOwnProperty.call(globalThis, '__periscopeGuard')) return;
  // An arm no press took ends by itself. The driver's own disarm comes first, after REPORT_WAIT (page.rs). A press
  // that took it is not timed: the page's handlers run between its events, for as long as they take.
  // derive: longer than REPORT_WAIT, 2 s.
  const LIFE_MS = 5000;
  let armed = null, press = null, held = false, until = 0;
  const reset = () => { press = null; held = false; };
  // A web view an app drives itself cannot mark its input. There the app keeps the person's input out of the page
  // while an agent drives, so what arrives while the document is armed is the agent's, and nothing else is held.
  const unmarked = globalThis.__periscopeUnmarked === true;
  const marked = (e) => e.tiltX === -47 && e.tiltY === 43 && e.twist === 271;
  const agents = (e) => {
    if (!unmarked) return marked(e);
    return e.type === 'pointerdown' ? armed !== null && !armed.text : press !== null || held;
  };
  // A check that throws is a no: a page that can make it fail must not get the press.
  const passes = (e) => {
    try { return press !== null && press.holds(e.composedPath()) === true; } catch (x) { return false; }
  };
  // The press this document was armed for is held: nothing more of it passes, and the driver is told so.
  const refuse = () => {
    const step = press;
    press = null;  // a press held once stays held, whatever the page puts back before the release
    if (step) try { step.held(); } catch (x) {}
  };
  const on = (e) => {
    if (!e.isTrusted) return;  // the page's own events
    if (e.type === 'pagehide') { armed = null; reset(); return; }  // a document put by and shown again starts unarmed
    if (e.type === 'keydown') { reset(); return; }  // an agent sends no keys as input
    if (e.type === 'beforeinput') {  // listened for only where input is unmarked
      if (!armed || !armed.text) return;
      const step = armed;
      armed = null;
      let ok = false;
      if (performance.now() < until) { try { ok = step.holds(e.composedPath()) === true; } catch (x) {} }
      if (!ok) { e.preventDefault(); e.stopImmediatePropagation(); }
      try { if (ok) step.done(); else step.held(); } catch (x) {}
      return;
    }
    if (e.type === 'pointerdown' || e.type === 'pointerup') {
      if (!agents(e)) { reset(); return; }
      if (e.type === 'pointerdown') {
        press = armed;
        armed = null;
        if (performance.now() >= until) refuse();
      }
      held = !passes(e);
      if (held) refuse();
    } else if (e.type === 'click' && press && !held) {
      // The click itself, which carries no mark: it belongs to the release just seen.
      held = !passes(e);
      if (held) refuse(); else press.done();
      press = null;
    }
    if (held) { e.preventDefault(); e.stopImmediatePropagation(); }
  };
  const listen = () => {
    for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'keydown', 'pagehide']) addEventListener(type, on, true);
    if (unmarked) addEventListener('beforeinput', on, true);
  };
  listen();
  // document.open() drops every listener, this world's too. What it writes changes the tree, and they are put back.
  new MutationObserver(listen).observe(document, { childList: true });
  globalThis.__periscopeGuard = { arm: (step) => { armed = step; until = performance.now() + LIFE_MS; reset(); } };
})();
