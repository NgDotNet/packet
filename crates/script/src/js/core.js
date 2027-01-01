// Runtime plumbing: native bridge, module registry, console, timers, encodings and web globals.
(function () {
  'use strict';
  const native = globalThis.__native;
  delete globalThis.__native;
  const bm = { modules: Object.create(null), cache: Object.create(null), failure: null, failureAt: null };
  Object.defineProperty(globalThis, '__bm', { value: bm, enumerable: false, configurable: false, writable: false });

  bm.call = function (op, arg) {
    const out = native(op, JSON.stringify(arg === undefined ? null : arg));
    return out === '' ? undefined : JSON.parse(out);
  };
  bm.define = function (name, factory) { bm.modules[name] = factory; };
  bm.require = function (name) {
    const id = String(name).replace(/^node:/, '');
    if (bm.cache[id]) return bm.cache[id].exports;
    const factory = bm.modules[id];
    if (!factory) throw new Error("Cannot find module '" + name + "' (not supported in Packet scripts)");
    const module = { exports: {} };
    bm.cache[id] = module;
    factory(module, module.exports, bm.require);
    return module.exports;
  };
  globalThis.require = bm.require;

  bm.describeError = function (e) {
    if (e instanceof Error) return (e.name || 'Error') + ': ' + e.message;
    return 'Error: ' + bm.inspect(e);
  };
  // Position in the user's code; its source is wrapped in one extra first line.
  bm.where = function (e) {
    const m = e && typeof e.stack === 'string' && /user_script:(\d+):(\d+)/.exec(e.stack);
    return m && m[1] > 1 ? { line: m[1] - 1, column: Number(m[2]) } : null;
  };
  // Assertion messages stay clean; the position still travels in the structured error.
  bm.report = function (e) {
    const at = bm.where(e);
    const text = bm.describeError(e);
    return { at, message: text, text: at && e.name !== 'AssertionError' ? text + ' (line ' + at.line + ':' + at.column + ')' : text };
  };
  bm.fail = function (e) {
    if (bm.failure !== null || (e && e.__skipSignal)) return;
    const r = bm.report(e);
    bm.failure = r.text;
    bm.failureAt = r.at && { line: r.at.line, column: r.at.column, message: r.message };
  };

  // ---- console ----
  function inspect(v, depth, seen) {
    if (typeof v === 'string') return depth ? JSON.stringify(v) : v;
    if (typeof v === 'function') return '[Function ' + (v.name || 'anonymous') + ']';
    if (typeof v === 'symbol' || typeof v === 'bigint') return String(v);
    if (v === null || typeof v !== 'object') return String(v);
    if (v instanceof Error) return bm.describeError(v);
    if (v instanceof Date) return isNaN(v) ? 'Invalid Date' : v.toISOString();
    if (v instanceof RegExp) return String(v);
    if (seen.has(v)) return '[Circular]';
    if (depth > 5) return Array.isArray(v) ? '[Array]' : '[Object]';
    if (typeof v.toJSON === 'function') {
      seen.add(v);
      const out = inspect(v.toJSON(), depth, seen);
      seen.delete(v);
      return out;
    }
    seen.add(v);
    let out;
    if (Array.isArray(v) || ArrayBuffer.isView(v)) {
      const a = Array.prototype.slice.call(v, 0, 200).map(x => inspect(x, depth + 1, seen));
      if (v.length > 200) a.push('... ' + (v.length - 200) + ' more');
      out = '[' + a.join(', ') + ']';
    } else if (v instanceof Map) {
      out = 'Map {' + Array.from(v, ([k, x]) => inspect(k, depth + 1, seen) + ' => ' + inspect(x, depth + 1, seen)).join(', ') + '}';
    } else if (v instanceof Set) {
      out = 'Set {' + Array.from(v, x => inspect(x, depth + 1, seen)).join(', ') + '}';
    } else {
      out = '{' + Object.keys(v).map(k => JSON.stringify(k) + ': ' + inspect(v[k], depth + 1, seen)).join(', ') + '}';
    }
    seen.delete(v);
    return out;
  }
  bm.inspect = v => inspect(v, 0, new Set());
  const log = level => function (...args) { bm.call('log', { level, text: args.map(bm.inspect).join(' ') }); };
  const counts = Object.create(null);
  const starts = Object.create(null);
  globalThis.console = {
    log: log('log'), info: log('info'), warn: log('warn'), error: log('error'), debug: log('debug'), trace: log('debug'),
    dir: log('log'), table: log('log'), group: log('log'), groupCollapsed: log('log'), groupEnd() {},
    assert(cond, ...args) { if (!cond) this.error('Assertion failed:', ...args); },
    count(label = 'default') { counts[label] = (counts[label] || 0) + 1; this.log(label + ': ' + counts[label]); },
    time(label = 'default') { starts[label] = Date.now(); },
    timeEnd(label = 'default') { if (label in starts) { this.log(label + ': ' + (Date.now() - starts[label]) + 'ms'); delete starts[label]; } },
    clear() { bm.call('clearConsole'); },
  };

  // ---- timers ----
  const timers = new Map();
  let timerId = 0;
  function addTimer(fn, delay, args, repeat) {
    if (typeof fn !== 'function') return 0;
    const ms = Math.max(Number(delay) || 0, repeat ? 1 : 0);
    timers.set(++timerId, { fn, args, due: Date.now() + ms, every: repeat ? ms : null });
    return timerId;
  }
  globalThis.setTimeout = (fn, ms, ...args) => addTimer(fn, ms, args, false);
  globalThis.setInterval = (fn, ms, ...args) => addTimer(fn, ms, args, true);
  globalThis.setImmediate = (fn, ...args) => addTimer(fn, 0, args, false);
  globalThis.clearTimeout = globalThis.clearInterval = globalThis.clearImmediate = id => { timers.delete(id); };
  bm.nextDelay = function () {
    let due = Infinity;
    for (const t of timers.values()) due = Math.min(due, t.due);
    return due === Infinity ? -1 : Math.max(0, due - Date.now());
  };
  bm.fireTimer = function () {
    let best = null;
    for (const [id, t] of timers) if (!best || t.due < best[1].due) best = [id, t];
    if (!best || best[1].due > Date.now()) return;
    const [id, t] = best;
    if (t.every === null) timers.delete(id); else t.due = Date.now() + t.every;
    try { t.fn(...t.args); } catch (e) { bm.fail(e); }
  };
  if (typeof globalThis.queueMicrotask !== 'function') {
    globalThis.queueMicrotask = fn => { Promise.resolve().then(fn).catch(bm.fail); };
  }

  // Rejections nobody handles must not vanish silently.
  const rejected = new Map();
  bm.rejection = function (promise, reason, handled) {
    if (handled) rejected.delete(promise); else rejected.set(promise, reason);
  };
  bm.flushRejections = function () {
    for (const reason of rejected.values()) bm.fail(reason);
    rejected.clear();
  };

  // ---- encodings ----
  function utf8Encode(s) {
    s = String(s);
    const out = [];
    for (let i = 0; i < s.length; i++) {
      let c = s.codePointAt(i);
      if (c > 0xffff) i++;
      else if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | c >> 6, 0x80 | c & 63);
      else if (c < 0x10000) out.push(0xe0 | c >> 12, 0x80 | c >> 6 & 63, 0x80 | c & 63);
      else out.push(0xf0 | c >> 18, 0x80 | c >> 12 & 63, 0x80 | c >> 6 & 63, 0x80 | c & 63);
    }
    return Uint8Array.from(out);
  }
  function utf8Decode(bytes) {
    const parts = [];
    let chunk = [];
    for (let i = 0; i < bytes.length;) {
      const b = bytes[i];
      let c = 0xfffd, n = 1;
      const need = b < 0x80 ? 0 : (b & 0xe0) === 0xc0 ? 1 : (b & 0xf0) === 0xe0 ? 2 : (b & 0xf8) === 0xf0 ? 3 : -1;
      if (need === 0) c = b;
      else if (need > 0 && i + need < bytes.length) {
        let v = b & (0x3f >> need), ok = true;
        for (let k = 1; k <= need; k++) {
          const x = bytes[i + k];
          if ((x & 0xc0) !== 0x80) { ok = false; break; }
          v = v << 6 | x & 63;
        }
        if (ok && v <= 0x10ffff) { c = v; n = need + 1; }
      }
      chunk.push(c);
      if (chunk.length > 4000) { parts.push(String.fromCodePoint(...chunk)); chunk = []; }
      i += n;
    }
    parts.push(String.fromCodePoint(...chunk));
    return parts.join('');
  }
  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function toBase64(bytes, url) {
    const out = [];
    for (let i = 0; i < bytes.length; i += 3) {
      const n = bytes[i] << 16 | (bytes[i + 1] || 0) << 8 | (bytes[i + 2] || 0);
      const left = bytes.length - i;
      out.push(B64[n >> 18], B64[n >> 12 & 63], left > 1 ? B64[n >> 6 & 63] : '=', left > 2 ? B64[n & 63] : '=');
    }
    const s = out.join('');
    return url ? s.replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '') : s;
  }
  function fromBase64(s) {
    const out = [];
    let acc = 0, bits = 0;
    for (const ch of String(s)) {
      if (ch === '=') break;
      const v = ch === '-' ? 62 : ch === '_' ? 63 : B64.indexOf(ch);
      if (v < 0) continue;
      acc = (acc << 6 | v) & 0xffffff;
      bits += 6;
      if (bits >= 8) { bits -= 8; out.push(acc >> bits & 255); }
    }
    return Uint8Array.from(out);
  }
  const toHex = bytes => Array.from(bytes, b => (b < 16 ? '0' : '') + b.toString(16)).join('');
  function fromHex(s) {
    const out = new Uint8Array(s.length >> 1);
    for (let i = 0; i < out.length; i++) out[i] = parseInt(s.substr(i * 2, 2), 16);
    return out;
  }
  const latin1Encode = s => Uint8Array.from(String(s), c => c.charCodeAt(0) & 255);
  const latin1Decode = bytes => Array.from(bytes, b => String.fromCharCode(b)).join('');
  bm.enc = { utf8Encode, utf8Decode, toBase64, fromBase64, toHex, fromHex, latin1Encode, latin1Decode };

  globalThis.btoa = function (s) {
    s = String(s);
    for (let i = 0; i < s.length; i++) if (s.charCodeAt(i) > 255) throw new Error('btoa: string contains characters outside of the Latin1 range');
    return toBase64(latin1Encode(s));
  };
  globalThis.atob = function (s) {
    const clean = String(s).replace(/\s+/g, '');
    if (!/^[A-Za-z0-9+/]*={0,2}$/.test(clean) || clean.replace(/=+$/, '').length % 4 === 1) throw new Error('atob: invalid base64 string');
    return latin1Decode(fromBase64(clean));
  };
  globalThis.TextEncoder = class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(s = '') { return utf8Encode(s); }
  };
  globalThis.TextDecoder = class TextDecoder {
    get encoding() { return 'utf-8'; }
    decode(b) {
      if (b === undefined) return '';
      const bytes = b instanceof ArrayBuffer ? new Uint8Array(b) : new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
      return utf8Decode(bytes);
    }
  };

  const codecs = {
    utf8: [utf8Encode, utf8Decode], 'utf-8': [utf8Encode, utf8Decode],
    base64: [fromBase64, toBase64], base64url: [fromBase64, b => toBase64(b, true)],
    hex: [fromHex, toHex], latin1: [latin1Encode, latin1Decode], binary: [latin1Encode, latin1Decode],
    ascii: [latin1Encode, b => latin1Decode(b.map(x => x & 127))],
  };
  function codec(name) {
    const c = codecs[String(name || 'utf8').toLowerCase()];
    if (!c) throw new Error('Unsupported encoding: ' + name);
    return c;
  }
  class Buffer extends Uint8Array {
    static from(value, encoding, length) {
      if (typeof value === 'string') { const b = codec(encoding)[0](value); return new Buffer(b.buffer, b.byteOffset, b.length); }
      if (value instanceof ArrayBuffer) return new Buffer(value, encoding || 0, length);
      return new Buffer(Uint8Array.from(value).buffer);
    }
    static alloc(n, fill, encoding) {
      const b = new Buffer(n);
      if (fill !== undefined) {
        const f = typeof fill === 'string' ? codec(encoding)[0](fill) : [fill];
        for (let i = 0; i < n && f.length; i++) b[i] = f[i % f.length];
      }
      return b;
    }
    static isBuffer(v) { return v instanceof Buffer; }
    static byteLength(s, encoding) { return typeof s === 'string' ? codec(encoding)[0](s).length : s.byteLength; }
    static concat(list) {
      const out = new Buffer(list.reduce((n, b) => n + b.length, 0));
      let at = 0;
      for (const b of list) { out.set(b, at); at += b.length; }
      return out;
    }
    toString(encoding, start, end) { return codec(encoding)[1](this.subarray(start || 0, end === undefined ? this.length : end)); }
    slice(start, end) { const s = this.subarray(start, end); return new Buffer(s.buffer, s.byteOffset, s.length); }
    equals(o) { return this.length === o.length && this.every((x, i) => x === o[i]); }
    toJSON() { return { type: 'Buffer', data: Array.from(this) }; }
  }
  globalThis.Buffer = Buffer;

  // ---- URL ----
  class URLSearchParams {
    constructor(init = '') {
      this._list = [];
      this._url = null;
      if (typeof init === 'string') this._parse(init);
      else if (Array.isArray(init) || init instanceof Map || init instanceof URLSearchParams) for (const [k, v] of init) this._list.push([String(k), String(v)]);
      else if (init) for (const k of Object.keys(init)) this._list.push([k, String(init[k])]);
    }
    _parse(s) {
      const dec = x => { const t = x.replace(/\+/g, ' '); try { return decodeURIComponent(t); } catch (_) { return t; } };
      this._list = s.replace(/^\?/, '').split('&').filter(Boolean).map(p => {
        const i = p.indexOf('=');
        return i < 0 ? [dec(p), ''] : [dec(p.slice(0, i)), dec(p.slice(i + 1))];
      });
    }
    _changed() { if (this._url) this._url._setQuery(this.toString()); }
    append(k, v) { this._list.push([String(k), String(v)]); this._changed(); }
    delete(k) { this._list = this._list.filter(p => p[0] !== String(k)); this._changed(); }
    get(k) { const p = this._list.find(p => p[0] === String(k)); return p ? p[1] : null; }
    getAll(k) { return this._list.filter(p => p[0] === String(k)).map(p => p[1]); }
    has(k) { return this._list.some(p => p[0] === String(k)); }
    set(k, v) {
      const i = this._list.findIndex(p => p[0] === String(k));
      if (i < 0) return this.append(k, v);
      this._list[i][1] = String(v);
      this._list = this._list.filter((p, j) => j === i || p[0] !== String(k));
      this._changed();
    }
    sort() { this._list.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this._changed(); }
    forEach(fn, self) { for (const [k, v] of this._list) fn.call(self, v, k, this); }
    keys() { return this._list.map(p => p[0])[Symbol.iterator](); }
    values() { return this._list.map(p => p[1])[Symbol.iterator](); }
    entries() { return this._list.map(p => [p[0], p[1]])[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    get size() { return this._list.length; }
    toString() {
      const enc = x => encodeURIComponent(x).replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase()).replace(/%20/g, '+');
      return this._list.map(p => enc(p[0]) + '=' + enc(p[1])).join('&');
    }
  }
  class URL {
    constructor(input, base) {
      this._load(String(input), base === undefined ? null : String(base));
    }
    _load(input, base) {
      const p = bm.call('url', { input, base });
      if (p.error) throw new TypeError('Invalid URL: ' + input);
      this._p = p;
      if (!this._search) { this._search = new URLSearchParams(); this._search._url = this; }
      this._search._parse(p.search);
    }
    _setQuery(q) { this._p.search = q ? '?' + q : ''; this._build(); }
    _build() {
      const p = this._p;
      const auth = p.username ? p.username + (p.password ? ':' + p.password : '') + '@' : '';
      p.href = p.protocol + (p.host || p.protocol === 'file:' ? '//' + auth + p.host : '') + p.pathname + p.search + p.hash;
    }
    get searchParams() { return this._search; }
    get origin() { return /^(https?|wss?|ftp):$/.test(this._p.protocol) ? this._p.protocol + '//' + this._p.host : 'null'; }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }
  for (const key of ['href', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) {
    Object.defineProperty(URL.prototype, key, {
      enumerable: true,
      get() { return this._p[key]; },
      set(value) {
        const p = Object.assign({}, this._p);
        value = String(value);
        if (key === 'href') return this._load(value, null);
        if (key === 'search') value = value && '?' + value.replace(/^\?/, '');
        if (key === 'hash') value = value && '#' + value.replace(/^#/, '');
        if (key === 'pathname' && value[0] !== '/') value = '/' + value;
        if (key === 'protocol') value = value.replace(/:?$/, ':');
        p[key] = value;
        if (key === 'hostname' || key === 'port') p.host = p.hostname + (p.port ? ':' + p.port : '');
        this._p = p;
        this._build();
        this._load(this._p.href, null);
      },
    });
  }
  globalThis.URL = URL;
  globalThis.URLSearchParams = URLSearchParams;

  globalThis.structuredClone = function (value) {
    const seen = new Map();
    return (function copy(v) {
      if (typeof v === 'function') throw new Error('structuredClone: functions cannot be cloned');
      if (v === null || typeof v !== 'object') return v;
      if (seen.has(v)) return seen.get(v);
      if (v instanceof Date) return new Date(v.getTime());
      if (v instanceof RegExp) return new RegExp(v.source, v.flags);
      if (ArrayBuffer.isView(v)) return v.slice();
      const out = Array.isArray(v) ? [] : v instanceof Map ? new Map() : v instanceof Set ? new Set() : {};
      seen.set(v, out);
      if (v instanceof Map) for (const [k, x] of v) out.set(copy(k), copy(x));
      else if (v instanceof Set) for (const x of v) out.add(copy(x));
      else for (const k of Object.keys(v)) out[k] = copy(v[k]);
      return out;
    })(value);
  };
  globalThis.crypto = {
    getRandomValues(array) {
      const bytes = fromHex(bm.call('random', { n: array.byteLength }));
      new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(bytes);
      return array;
    },
    randomUUID() { return bm.call('uuid', { v: 4 }); },
    subtle: {
      digest(algorithm, data) {
        return new Promise(resolve => {
          const name = String(typeof algorithm === 'string' ? algorithm : algorithm && algorithm.name).toUpperCase();
          if (!['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512'].includes(name)) throw new Error('crypto.subtle.digest: unsupported algorithm ' + name);
          const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
          resolve(fromHex(bm.call('hash', { alg: name.replace('-', ''), data: toHex(bytes) })).buffer);
        });
      },
    },
  };
})();
