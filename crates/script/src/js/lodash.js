// A compact lodash-compatible utility library.
__bm.define('lodash', function (module) {
  'use strict';
  const bm = __bm;
  const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const isObject = v => v !== null && (typeof v === 'object' || typeof v === 'function');
  const tag = v => Object.prototype.toString.call(v).slice(8, -1);
  const isPlainObject = v => v !== null && typeof v === 'object' && (Object.getPrototypeOf(v) === null || Object.getPrototypeOf(v) === Object.prototype);
  const isArrayLike = v => v !== null && v !== undefined && typeof v !== 'function' && Number.isInteger(v.length) && v.length >= 0;
  const keys = o => o === null || o === undefined ? [] : Object.keys(o);
  const values = o => keys(o).map(k => o[k]);
  const toList = c => c === null || c === undefined ? [] : isArrayLike(c) ? Array.from(c) : values(c);
  const toPath = p => Array.isArray(p) ? p.map(String) : String(p).replace(/\[(?:"([^"]*)"|'([^']*)'|([^\]]*))\]/g, (m, a, b, c) => '.' + (a !== undefined ? a : b !== undefined ? b : c)).split('.').filter((s, i) => s !== '' || i > 0);

  function get(obj, path, fallback) {
    if (obj !== null && obj !== undefined && typeof path === 'string' && own(obj, path)) return obj[path];
    let cur = obj;
    for (const key of toPath(path)) {
      if (cur === null || cur === undefined) return fallback;
      cur = cur[key];
    }
    return cur === undefined ? fallback : cur;
  }
  function set(obj, path, value) {
    if (!isObject(obj)) return obj;
    const parts = toPath(path);
    let cur = obj;
    parts.forEach((key, i) => {
      if (key === '__proto__') return;
      if (i === parts.length - 1) cur[key] = value;
      else {
        if (!isObject(cur[key])) cur[key] = /^\d+$/.test(parts[i + 1]) ? [] : {};
        cur = cur[key];
      }
    });
    return obj;
  }
  function has(obj, path) {
    let cur = obj;
    return toPath(path).every(key => {
      if (cur === null || cur === undefined || !own(cur, key)) return false;
      cur = cur[key];
      return true;
    });
  }
  function isMatch(obj, source) {
    if (!isObject(source)) return Object.is(obj, source) || obj === source;
    if (!isObject(obj)) return false;
    return Object.keys(source).every(k => isObject(source[k]) ? isMatch(obj[k], source[k]) : bm.same(obj[k], source[k]));
  }
  // lodash "iteratee" shorthands: function, property path, [path, value] pair or partial object.
  function iteratee(f) {
    if (typeof f === 'function') return f;
    if (f === undefined || f === null) return x => x;
    if (Array.isArray(f)) return x => bm.same(get(x, f[0]), f[1]);
    if (typeof f === 'object') return x => isMatch(x, f);
    return x => get(x, f);
  }
  function each(c, fn) {
    if (isArrayLike(c)) { for (let i = 0; i < c.length; i++) if (fn(c[i], i, c) === false) break; }
    else for (const k of keys(c)) if (fn(c[k], k, c) === false) break;
    return c;
  }
  const entriesOf = c => isArrayLike(c) ? Array.from(c, (v, i) => [v, i]) : keys(c).map(k => [c[k], k]);
  const map = (c, f) => { const fn = iteratee(f); return entriesOf(c).map(([v, k]) => fn(v, k, c)); };
  const filter = (c, f) => { const fn = iteratee(f); return entriesOf(c).filter(([v, k]) => fn(v, k, c)).map(p => p[0]); };
  const find = (c, f) => { const fn = iteratee(f); const hit = entriesOf(c).find(([v, k]) => fn(v, k, c)); return hit && hit[0]; };
  function reduce(c, fn, init) {
    const list = entriesOf(c);
    let i = 0;
    let acc = arguments.length > 2 ? init : list.length ? list[i++][0] : undefined;
    for (; i < list.length; i++) acc = fn(acc, list[i][0], list[i][1], c);
    return acc;
  }
  const compare = (a, b) => a === b ? 0 : a === undefined ? 1 : b === undefined ? -1 : a === null ? 1 : b === null ? -1 : a < b ? -1 : a > b ? 1 : 0;
  function orderBy(c, by, orders) {
    const fns = [].concat(by === undefined ? [x => x] : by).map(iteratee);
    const dirs = [].concat(orders || []);
    return toList(c).map((v, i) => ({ v, i, k: fns.map(f => f(v)) })).sort((a, b) => {
      for (let n = 0; n < fns.length; n++) {
        const r = compare(a.k[n], b.k[n]);
        if (r) return dirs[n] === 'desc' ? -r : r;
      }
      return a.i - b.i;
    }).map(x => x.v);
  }
  const uniqBy = (a, f) => {
    const fn = iteratee(f), seen = [], out = [];
    for (const x of a || []) { const k = fn(x); if (!seen.some(s => s === k || Number.isNaN(s) && Number.isNaN(k))) { seen.push(k); out.push(x); } }
    return out;
  };
  const uniqWith = (a, eq) => { const out = []; for (const x of a || []) if (!out.some(y => eq(x, y))) out.push(x); return out; };
  const sumBy = (a, f) => { const fn = iteratee(f); return (a || []).reduce((s, x) => s + fn(x), 0); };
  const extreme = (a, f, better) => {
    const fn = iteratee(f);
    let best, key;
    for (const x of a || []) { const k = fn(x); if (k !== undefined && k !== null && (key === undefined || better(k, key))) { best = x; key = k; } }
    return best;
  };
  function group(c, f, step) {
    const fn = iteratee(f), out = {};
    for (const x of toList(c)) step(out, fn(x), x);
    return out;
  }
  const flattenDepth = (a, depth) => (a || []).flat(depth);
  function cloneDeep(v, seen) {
    if (v === null || typeof v !== 'object') return v;
    seen = seen || new Map();
    if (seen.has(v)) return seen.get(v);
    if (v instanceof Date) return new Date(v.getTime());
    if (v instanceof RegExp) return new RegExp(v.source, v.flags);
    if (ArrayBuffer.isView(v)) return v.slice();
    const out = Array.isArray(v) ? new Array(v.length) : v instanceof Map ? new Map() : v instanceof Set ? new Set() : Object.create(Object.getPrototypeOf(v));
    seen.set(v, out);
    if (v instanceof Map) for (const [k, x] of v) out.set(k, cloneDeep(x, seen));
    else if (v instanceof Set) for (const x of v) out.add(cloneDeep(x, seen));
    else for (const k of Object.keys(v)) out[k] = cloneDeep(v[k], seen);
    return out;
  }
  function mergeInto(target, source, custom) {
    if (!isObject(source)) return target;
    for (const key of Object.keys(source)) {
      if (key === '__proto__') continue;
      const src = source[key], cur = target[key];
      const chosen = custom ? custom(cur, src, key, target, source) : undefined;
      if (chosen !== undefined) target[key] = chosen;
      else if (Array.isArray(src)) target[key] = mergeInto(Array.isArray(cur) ? cur : [], src, custom);
      else if (isPlainObject(src)) target[key] = mergeInto(isObject(cur) ? cur : {}, src, custom);
      else if (src !== undefined || !(key in target)) target[key] = src;
    }
    return target;
  }
  const pickBy = (o, f) => { const out = {}; for (const k in o) if (f(o[k], k)) out[k] = o[k]; return out; };
  const flatPaths = a => a.flat();

  const words = s => String(s === null || s === undefined ? '' : s).match(/[A-Z]+(?![a-z])|[A-Z]?[a-z]+|[0-9]+|[^\x00-\x7f]+/g) || [];
  const lowerWords = s => words(s).map(w => w.toLowerCase());
  const upperFirst = s => { s = String(s || ''); return s.charAt(0).toUpperCase() + s.slice(1); };
  const padding = (n, chars) => n <= 0 ? '' : String(chars || ' ').repeat(Math.ceil(n / String(chars || ' ').length)).slice(0, n);
  const trimSet = chars => chars === undefined ? '\\s' : String(chars).replace(/[\\\]\[^-]/g, '\\$&');
  const trimStart = (s, c) => String(s || '').replace(new RegExp('^[' + trimSet(c) + ']+'), '');
  const trimEnd = (s, c) => String(s || '').replace(new RegExp('[' + trimSet(c) + ']+$'), '');

  let idCounter = 0;
  const lib = {
    // arrays
    chunk: (a, size = 1) => { const out = []; if (size >= 1) for (let i = 0; i < (a || []).length; i += size) out.push(a.slice(i, i + size)); return out; },
    compact: a => (a || []).filter(Boolean),
    concat: (a, ...b) => [].concat(a, ...b),
    difference: (a, ...others) => { const ex = others.flat(); return (a || []).filter(x => !ex.includes(x)); },
    differenceBy: (a, b, f) => { const fn = iteratee(f), ex = (b || []).map(fn); return (a || []).filter(x => !ex.includes(fn(x))); },
    differenceWith: (a, b, eq) => (a || []).filter(x => !(b || []).some(y => eq(x, y))),
    drop: (a, n = 1) => (a || []).slice(Math.max(n, 0)),
    dropRight: (a, n = 1) => (a || []).slice(0, Math.max((a || []).length - n, 0)),
    fill: (a, v, s, e) => a.fill(v, s, e),
    findIndex: (a, f) => { const fn = iteratee(f); return (a || []).findIndex(x => fn(x)); },
    findLastIndex: (a, f) => { const fn = iteratee(f); for (let i = (a || []).length - 1; i >= 0; i--) if (fn(a[i])) return i; return -1; },
    head: a => a ? a[0] : undefined,
    first: a => a ? a[0] : undefined,
    last: a => a && a.length ? a[a.length - 1] : undefined,
    nth: (a, n = 0) => a ? a[n < 0 ? a.length + n : n] : undefined,
    flatten: a => flattenDepth(a, 1),
    flattenDeep: a => flattenDepth(a, Infinity),
    flattenDepth: (a, d = 1) => flattenDepth(a, d),
    fromPairs: pairs => Object.fromEntries(pairs || []),
    indexOf: (a, v, from) => (a || []).indexOf(v, from),
    initial: a => (a || []).slice(0, -1),
    tail: a => (a || []).slice(1),
    intersection: (a, ...others) => uniqBy(a, x => x).filter(x => others.every(o => o.includes(x))),
    intersectionBy: (a, b, f) => { const fn = iteratee(f), keep = (b || []).map(fn); return (a || []).filter(x => keep.includes(fn(x))); },
    join: (a, sep = ',') => (a || []).join(sep),
    pull: (a, ...v) => { for (let i = a.length - 1; i >= 0; i--) if (v.includes(a[i])) a.splice(i, 1); return a; },
    remove: (a, f) => { const fn = iteratee(f), out = []; for (let i = 0; i < a.length;) { if (fn(a[i], i, a)) out.push(...a.splice(i, 1)); else i++; } return out; },
    reverse: a => a.reverse(),
    slice: (a, s, e) => (a || []).slice(s, e),
    sortedIndex: (a, v) => { let i = 0; while (i < a.length && a[i] < v) i++; return i; },
    take: (a, n = 1) => (a || []).slice(0, Math.max(n, 0)),
    takeRight: (a, n = 1) => n > 0 ? (a || []).slice(-n) : [],
    takeWhile: (a, f) => { const fn = iteratee(f); let i = 0; while (i < a.length && fn(a[i])) i++; return a.slice(0, i); },
    dropWhile: (a, f) => { const fn = iteratee(f); let i = 0; while (i < a.length && fn(a[i])) i++; return a.slice(i); },
    union: (...a) => uniqBy(a.flat(), x => x),
    unionBy: (...a) => { const f = a.pop(); return uniqBy(a.flat(), f); },
    uniq: a => uniqBy(a, x => x),
    uniqBy,
    uniqWith,
    without: (a, ...v) => (a || []).filter(x => !v.includes(x)),
    xor: (...a) => { const all = a.map(x => uniqBy(x, y => y)).flat(); return all.filter(x => all.indexOf(x) === all.lastIndexOf(x)); },
    zip: (...a) => Array.from({ length: Math.max(0, ...a.map(x => x.length)) }, (_, i) => a.map(x => x[i])),
    unzip: a => lib.zip(...(a || [])),
    zipObject: (k, v = []) => Object.fromEntries((k || []).map((key, i) => [key, v[i]])),
    // collections
    each, forEach: each,
    forEachRight: (c, fn) => { const list = entriesOf(c).reverse(); for (const [v, k] of list) if (fn(v, k, c) === false) break; return c; },
    map, filter, find, reduce,
    findLast: (c, f) => find(toList(c).reverse(), f),
    reject: (c, f) => { const fn = iteratee(f); return filter(c, (v, k) => !fn(v, k)); },
    flatMap: (c, f) => map(c, f).flat(),
    flatMapDeep: (c, f) => map(c, f).flat(Infinity),
    reduceRight: (c, fn, init) => toList(c).reduceRight(fn, init),
    some: (c, f) => { const fn = iteratee(f); return entriesOf(c).some(([v, k]) => fn(v, k, c)); },
    every: (c, f) => { const fn = iteratee(f); return entriesOf(c).every(([v, k]) => fn(v, k, c)); },
    includes: (c, v, from) => c === null || c === undefined ? false : typeof c === 'string' ? c.includes(v, from) : toList(c).includes(v, from),
    size: c => c === null || c === undefined ? 0 : c instanceof Map || c instanceof Set ? c.size : isArrayLike(c) ? c.length : keys(c).length,
    sortBy: (c, ...f) => orderBy(c, f.length ? f.flat() : undefined),
    orderBy,
    groupBy: (c, f) => group(c, f, (o, k, x) => { (own(o, k) ? o[k] : (o[k] = [])).push(x); }),
    keyBy: (c, f) => group(c, f, (o, k, x) => { o[k] = x; }),
    countBy: (c, f) => group(c, f, (o, k) => { o[k] = (own(o, k) ? o[k] : 0) + 1; }),
    partition: (c, f) => { const fn = iteratee(f), yes = [], no = []; for (const x of toList(c)) (fn(x) ? yes : no).push(x); return [yes, no]; },
    invokeMap: (c, path, ...args) => toList(c).map(x => typeof path === 'function' ? path.apply(x, args) : get(x, path).apply(x, args)),
    sample: c => { const a = toList(c); return a[Math.floor(Math.random() * a.length)]; },
    sampleSize: (c, n = 1) => lib.shuffle(c).slice(0, n),
    shuffle: c => { const a = toList(c).slice(); for (let i = a.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [a[i], a[j]] = [a[j], a[i]]; } return a; },
    // math
    sum: a => sumBy(a, x => x), sumBy,
    mean: a => sumBy(a, x => x) / (a || []).length, meanBy: (a, f) => sumBy(a, f) / (a || []).length,
    max: a => extreme(a, x => x, (x, y) => x > y), maxBy: (a, f) => extreme(a, f, (x, y) => x > y),
    min: a => extreme(a, x => x, (x, y) => x < y), minBy: (a, f) => extreme(a, f, (x, y) => x < y),
    add: (a, b) => a + b, subtract: (a, b) => a - b, multiply: (a, b) => a * b, divide: (a, b) => a / b,
    round: (n, p = 0) => Math.round(n * 10 ** p) / 10 ** p,
    floor: (n, p = 0) => Math.floor(n * 10 ** p) / 10 ** p,
    ceil: (n, p = 0) => Math.ceil(n * 10 ** p) / 10 ** p,
    clamp: (n, lo, hi) => hi === undefined ? Math.min(n, lo) : Math.min(Math.max(n, lo), hi),
    inRange: (n, a, b) => { if (b === undefined) { b = a; a = 0; } return n >= Math.min(a, b) && n < Math.max(a, b); },
    random: (a = 0, b, floating) => {
      if (typeof b === 'boolean') { floating = b; b = undefined; }
      if (b === undefined) { b = a; a = 0; }
      return floating || !Number.isInteger(a) || !Number.isInteger(b) ? a + Math.random() * (b - a) : a + Math.floor(Math.random() * (b - a + 1));
    },
    range: (start, end, step) => {
      if (end === undefined) { end = start; start = 0; }
      if (step === undefined) step = start < end ? 1 : -1;
      return Array.from({ length: Math.max(Math.ceil((end - start) / (step || 1)), 0) }, (_, i) => start + i * step);
    },
    times: (n, f) => Array.from({ length: n }, (_, i) => (f || (x => x))(i)),
    // objects
    get, set, has, keys, values,
    hasIn: (o, p) => get(o, p) !== undefined,
    keysIn: o => { const out = []; for (const k in o) out.push(k); return out; },
    entries: o => keys(o).map(k => [k, o[k]]), toPairs: o => keys(o).map(k => [k, o[k]]),
    assign: Object.assign,
    assignIn: (t, ...s) => { for (const o of s) for (const k in o) t[k] = o[k]; return t; },
    extend: (t, ...s) => lib.assignIn(t, ...s),
    defaults: (t, ...s) => { for (const o of s) for (const k in o) if (t[k] === undefined) t[k] = o[k]; return t; },
    defaultsDeep: (t, ...s) => { for (const o of s) for (const k in o) { if (isPlainObject(t[k]) && isPlainObject(o[k])) lib.defaultsDeep(t[k], o[k]); else if (t[k] === undefined) t[k] = cloneDeep(o[k]); } return t; },
    merge: (t, ...s) => { for (const o of s) mergeInto(t, o); return t; },
    mergeWith: (t, ...s) => { const custom = s.pop(); for (const o of s) mergeInto(t, o, custom); return t; },
    pick: (o, ...paths) => { const out = {}; for (const p of flatPaths(paths)) if (has(o, p)) set(out, p, get(o, p)); return out; },
    pickBy: (o, f) => pickBy(o, iteratee(f)),
    omit: (o, ...paths) => { const out = cloneDeep(Object.assign({}, o)); for (const p of flatPaths(paths)) { const parts = toPath(p), last = parts.pop(); const parent = parts.length ? get(out, parts) : out; if (parent) delete parent[last]; } return out; },
    omitBy: (o, f) => { const fn = iteratee(f); return pickBy(o, (v, k) => !fn(v, k)); },
    unset: (o, p) => { const parts = toPath(p), last = parts.pop(); const parent = parts.length ? get(o, parts) : o; if (parent) delete parent[last]; return true; },
    update: (o, p, f) => set(o, p, f(get(o, p))),
    result: (o, p, d) => { const v = get(o, p, d); return typeof v === 'function' ? v.call(o) : v; },
    invert: o => Object.fromEntries(keys(o).map(k => [o[k], k])),
    mapKeys: (o, f) => { const fn = iteratee(f), out = {}; for (const k of keys(o)) out[fn(o[k], k, o)] = o[k]; return out; },
    mapValues: (o, f) => { const fn = iteratee(f), out = {}; for (const k of keys(o)) out[k] = fn(o[k], k, o); return out; },
    forOwn: (o, f) => { for (const k of keys(o)) if (f(o[k], k, o) === false) break; return o; },
    forIn: (o, f) => { for (const k in o) if (f(o[k], k, o) === false) break; return o; },
    findKey: (o, f) => { const fn = iteratee(f); return keys(o).find(k => fn(o[k], k, o)); },
    transform: (o, f, acc) => { if (acc === undefined) acc = Array.isArray(o) ? [] : {}; each(o, (v, k) => f(acc, v, k, o)); return acc; },
    at: (o, ...p) => flatPaths(p).map(x => get(o, x)),
    // lang
    clone: v => Array.isArray(v) ? v.slice() : isPlainObject(v) ? Object.assign({}, v) : v instanceof Date ? new Date(v.getTime()) : v,
    cloneDeep: v => cloneDeep(v),
    isEqual: (a, b) => bm.same(a, b),
    isMatch,
    isArray: Array.isArray,
    isArrayLike,
    isBoolean: v => typeof v === 'boolean',
    isDate: v => tag(v) === 'Date',
    isElement: () => false,
    isEmpty: v => v === null || v === undefined || (typeof v === 'string' || Array.isArray(v) ? v.length === 0 : v instanceof Map || v instanceof Set ? v.size === 0 : typeof v === 'object' ? Object.keys(v).length === 0 : true),
    isError: v => v instanceof Error,
    isFinite: Number.isFinite,
    isFunction: v => typeof v === 'function',
    isInteger: Number.isInteger,
    isSafeInteger: Number.isSafeInteger,
    isMap: v => tag(v) === 'Map',
    isSet: v => tag(v) === 'Set',
    isNaN: v => Number.isNaN(v),
    isNil: v => v === null || v === undefined,
    isNull: v => v === null,
    isNumber: v => typeof v === 'number',
    isObject,
    isObjectLike: v => v !== null && typeof v === 'object',
    isPlainObject,
    isRegExp: v => tag(v) === 'RegExp',
    isString: v => typeof v === 'string',
    isSymbol: v => typeof v === 'symbol',
    isUndefined: v => v === undefined,
    toArray: v => toList(v).slice(),
    toNumber: v => Number(v),
    toInteger: v => Math.trunc(Number(v) || 0),
    toString: v => v === null || v === undefined ? '' : String(v),
    castArray: (...a) => !a.length ? [] : Array.isArray(a[0]) ? a[0] : [a[0]],
    defaultTo: (v, d) => v === null || v === undefined || Number.isNaN(v) ? d : v,
    eq: (a, b) => a === b || Number.isNaN(a) && Number.isNaN(b),
    gt: (a, b) => a > b, gte: (a, b) => a >= b, lt: (a, b) => a < b, lte: (a, b) => a <= b,
    // strings
    camelCase: s => lowerWords(s).map((w, i) => i ? upperFirst(w) : w).join(''),
    kebabCase: s => lowerWords(s).join('-'),
    snakeCase: s => lowerWords(s).join('_'),
    lowerCase: s => lowerWords(s).join(' '),
    upperCase: s => lowerWords(s).join(' ').toUpperCase(),
    startCase: s => words(s).map(upperFirst).join(' '),
    capitalize: s => upperFirst(String(s || '').toLowerCase()),
    upperFirst,
    lowerFirst: s => { s = String(s || ''); return s.charAt(0).toLowerCase() + s.slice(1); },
    toLower: s => String(s || '').toLowerCase(),
    toUpper: s => String(s || '').toUpperCase(),
    words,
    trim: (s, c) => trimEnd(trimStart(s, c), c), trimStart, trimEnd,
    pad: (s, n, c) => { s = String(s || ''); const d = n - s.length; return d <= 0 ? s : padding(Math.floor(d / 2), c) + s + padding(Math.ceil(d / 2), c); },
    padStart: (s, n, c) => { s = String(s || ''); return padding(n - s.length, c) + s; },
    padEnd: (s, n, c) => { s = String(s || ''); return s + padding(n - s.length, c); },
    repeat: (s, n = 1) => String(s || '').repeat(Math.max(n, 0)),
    replace: (s, a, b) => String(s || '').replace(a, b),
    split: (s, sep, n) => String(s || '').split(sep, n),
    startsWith: (s, t, p) => String(s || '').startsWith(t, p),
    endsWith: (s, t, p) => String(s || '').endsWith(t, p),
    parseInt: (s, r) => parseInt(s, r || 10),
    truncate: (s, o) => { const len = o && o.length !== undefined ? o.length : 30, om = o && o.omission !== undefined ? o.omission : '...'; s = String(s || ''); return s.length <= len ? s : s.slice(0, Math.max(len - om.length, 0)) + om; },
    escape: s => String(s || '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c])),
    unescape: s => String(s || '').replace(/&(amp|lt|gt|quot|#39);/g, m => ({ '&amp;': '&', '&lt;': '<', '&gt;': '>', '&quot;': '"', '&#39;': "'" }[m])),
    escapeRegExp: s => String(s || '').replace(/[\\^$.*+?()[\]{}|]/g, '\\$&'),
    template: () => { throw new Error('_.template is not supported in Packet scripts'); },
    // functions and utilities
    identity: x => x,
    noop: () => {},
    constant: v => () => v,
    property: p => o => get(o, p),
    matches: s => o => isMatch(o, s),
    iteratee,
    once: f => { let done = false, out; return function (...a) { if (!done) { done = true; out = f.apply(this, a); } return out; }; },
    memoize: (f, key) => { const cache = new Map(); const m = function (...a) { const k = key ? key.apply(this, a) : a[0]; if (!cache.has(k)) cache.set(k, f.apply(this, a)); return cache.get(k); }; m.cache = cache; return m; },
    partial: (f, ...a) => (...b) => f(...a, ...b),
    curry: (f, n = f.length) => function curried(...a) { return a.length >= n ? f.apply(this, a) : (...b) => curried.apply(this, a.concat(b)); },
    debounce: (f, wait) => { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => f(...a), wait); }; },
    delay: (f, wait, ...a) => setTimeout(f, wait, ...a),
    defer: (f, ...a) => setTimeout(f, 0, ...a),
    negate: f => (...a) => !f(...a),
    flow: (...f) => { const fns = f.flat(); return (...a) => fns.length ? fns.slice(1).reduce((v, fn) => fn(v), fns[0](...a)) : a[0]; },
    now: () => Date.now(),
    uniqueId: (prefix = '') => prefix + (++idCounter),
    attempt: (f, ...a) => { try { return f(...a); } catch (e) { return e; } },
    tap: (v, f) => { f(v); return v; },
    thru: (v, f) => f(v),
  };
  lib.contains = lib.includes;
  lib.collect = lib.map;
  lib.pluck = (c, p) => map(c, p);
  lib.where = (c, s) => filter(c, s);
  lib.findWhere = (c, s) => find(c, s);
  lib.any = lib.some;
  lib.object = lib.zipObject;

  function Chain(value, explicit) { this.value_ = value; this.explicit_ = explicit; }
  const _ = function (value) { return value instanceof Chain ? value : new Chain(value, false); };
  Object.assign(_, lib);
  _.chain = value => new Chain(value, true);
  _.noConflict = () => _;
  _.VERSION = '4.17.21';
  // Implicit chains unwrap on single values, explicit ones only on value().
  const unwrapping = new Set('head first last nth find findLast reduce sum sumBy mean meanBy max maxBy min minBy size includes some every join get has isEmpty isEqual'.split(' '));
  for (const name of Object.keys(lib)) {
    Chain.prototype[name] = function (...args) {
      const out = lib[name](this.value_, ...args);
      return !this.explicit_ && unwrapping.has(name) ? out : new Chain(out, this.explicit_);
    };
  }
  Chain.prototype.value = Chain.prototype.valueOf = Chain.prototype.toJSON = function () { return this.value_; };
  module.exports = _;
});
