(function () {
  const T = '$t';
  function b64(buf) {
    const u = new Uint8Array(buf.buffer || buf, buf.byteOffset || 0, buf.byteLength);
    let s = '';
    for (let i = 0; i < u.length; i += 0x8000) s += String.fromCharCode.apply(null, u.subarray(i, i + 0x8000));
    return btoa(s);
  }
  function unb64(s) {
    const bin = atob(s);
    const u = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
    return u;
  }
  function enc(v, seen) {
    if (v === undefined) return { [T]: 'undef' };
    if (v === null || typeof v === 'string' || typeof v === 'boolean') return v;
    if (typeof v === 'number') return Number.isFinite(v) && !Object.is(v, -0) ? v : { [T]: 'num', v: String(Object.is(v, -0) ? '-0' : v) };
    if (typeof v === 'bigint') return { [T]: 'bigint', v: v.toString() };
    if (typeof v !== 'object') return null;
    if (seen.has(v)) return null;
    seen.add(v);
    try {
      if (v instanceof Date) return { [T]: 'date', v: v.getTime() };
      if (v instanceof RegExp) return { [T]: 'regexp', src: v.source, flags: v.flags };
      if (v instanceof ArrayBuffer) return { [T]: 'bytes', k: 'ArrayBuffer', v: b64(new Uint8Array(v)) };
      if (ArrayBuffer.isView(v)) return { [T]: 'bytes', k: v.constructor.name, v: b64(v) };
      if (v instanceof Map) return { [T]: 'map', v: Array.from(v, ([k, x]) => [enc(k, seen), enc(x, seen)]) };
      if (v instanceof Set) return { [T]: 'set', v: Array.from(v, (x) => enc(x, seen)) };
      if (typeof Blob !== 'undefined' && v instanceof Blob) return null;
      if (Array.isArray(v)) return v.map((x) => enc(x, seen));
      const o = {};
      for (const k of Object.keys(v)) o[k] = enc(v[k], seen);
      return Object.prototype.hasOwnProperty.call(o, T) ? { [T]: 'obj', v: o } : o;
    } finally { seen.delete(v); }
  }
  function dec(v) {
    if (v === null || typeof v !== 'object') return v;
    if (Array.isArray(v)) return v.map(dec);
    switch (v[T]) {
      case undefined: { const o = {}; for (const k of Object.keys(v)) o[k] = dec(v[k]); return o; }
      case 'undef': return undefined;
      case 'num': return Number(v.v);
      case 'bigint': return BigInt(v.v);
      case 'date': return new Date(v.v);
      case 'regexp': return new RegExp(v.src, v.flags);
      case 'bytes': { const u = unb64(v.v); return v.k === 'ArrayBuffer' ? u.buffer : new globalThis[v.k](u.buffer); }
      case 'map': return new Map(v.v.map(([k, x]) => [dec(k), dec(x)]));
      case 'set': return new Set(v.v.map(dec));
      case 'obj': { const o = {}; for (const k of Object.keys(v.v)) o[k] = dec(v.v[k]); return o; }
      default: return null;
    }
  }
  const req = (r) => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });

  async function dumpDb(name) {
    const db = await new Promise((ok, no) => { const r = indexedDB.open(name); r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); r.onblocked = () => no(new Error('blocked')); });
    try {
      const stores = [];
      for (const sn of Array.from(db.objectStoreNames)) {
        const tx = db.transaction(sn, 'readonly');
        const st = tx.objectStore(sn);
        const records = [];
        await new Promise((ok, no) => {
          const c = st.openCursor();
          c.onsuccess = () => { const cur = c.result; if (!cur) return ok(); records.push({ k: enc(cur.primaryKey, new Set()), v: enc(cur.value, new Set()) }); cur.continue(); };
          c.onerror = () => no(c.error);
        });
        stores.push({
          name: sn, keyPath: st.keyPath, autoIncrement: st.autoIncrement,
          indexes: Array.from(st.indexNames).map((n) => { const i = st.index(n); return { name: n, keyPath: i.keyPath, unique: i.unique, multiEntry: i.multiEntry }; }),
          records,
        });
      }
      return { name, version: db.version, stores };
    } finally { db.close(); }
  }

  async function restoreDb(d) {
    await new Promise((ok) => { const r = indexedDB.deleteDatabase(d.name); r.onsuccess = r.onerror = r.onblocked = () => ok(); });
    const db = await new Promise((ok, no) => {
      const r = indexedDB.open(d.name, d.version || 1);
      r.onupgradeneeded = () => {
        for (const s of d.stores) {
          const st = r.result.createObjectStore(s.name, { keyPath: s.keyPath === null ? undefined : s.keyPath, autoIncrement: s.autoIncrement });
          for (const i of s.indexes) st.createIndex(i.name, i.keyPath, { unique: i.unique, multiEntry: i.multiEntry });
        }
      };
      r.onsuccess = () => ok(r.result);
      r.onerror = () => no(r.error);
    });
    try {
      for (const s of d.stores) {
        if (!s.records.length) continue;
        const tx = db.transaction(s.name, 'readwrite');
        const st = tx.objectStore(s.name);
        for (const rec of s.records) {
          if (s.keyPath !== null && s.keyPath !== undefined) st.put(dec(rec.v)); else st.put(dec(rec.v), dec(rec.k));
        }
        await new Promise((ok, no) => { tx.oncomplete = ok; tx.onerror = () => no(tx.error); tx.onabort = () => no(tx.error); });
      }
    } finally { db.close(); }
  }

  return {
    origin: () => location.origin,
    async dump() {
      const ls = [];
      try { for (let i = 0; i < localStorage.length; i++) { const k = localStorage.key(i); ls.push([k, localStorage.getItem(k)]); } } catch (e) {}
      let idb = null;
      try {
        if (indexedDB && indexedDB.databases) {
          const dbs = [];
          for (const info of await indexedDB.databases()) { try { dbs.push(await dumpDb(info.name)); } catch (e) {} }
          if (dbs.length) idb = { databases: dbs };
        }
      } catch (e) {}
      return { localStorage: ls, indexedDb: idb };
    },
    async restore(data) {
      try { for (const [k, v] of data.localStorage || []) localStorage.setItem(k, v); } catch (e) {}
      if (data.indexedDb) for (const d of data.indexedDb.databases || []) { try { await restoreDb(d); } catch (e) {} }
      return true;
    },
  };
})()
