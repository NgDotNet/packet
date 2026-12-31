// BDD assertion library with the chai `expect` vocabulary plus HTTP assertions.
(function () {
  'use strict';
  const bm = __bm;

  class AssertionError extends Error {
    constructor(message, extra) { super(message); this.name = 'AssertionError'; Object.assign(this, extra); }
  }

  const typeOf = v => v === null ? 'null' : v === undefined ? 'undefined' : Array.isArray(v) ? 'array'
    : Object.prototype.toString.call(v).slice(8, -1).toLowerCase();
  function show(v) {
    let s;
    if (typeof v === 'string') s = "'" + v + "'";
    else if (typeof v === 'function') s = '[Function' + (v.name ? ' ' + v.name : '') + ']';
    else if (v === null || typeof v !== 'object') s = String(v);
    else s = bm.inspect(v);
    return s.length > 120 ? s.slice(0, 117) + '...' : s;
  }

  function same(a, b, seen) {
    if (Object.is(a, b) || a === b) return true;
    const t = typeOf(a);
    if (t !== typeOf(b) || a === null || typeof a !== 'object') return false;
    if (t === 'date') return a.getTime() === b.getTime();
    if (t === 'regexp') return String(a) === String(b);
    seen = seen || [];
    if (seen.some(p => p[0] === a && p[1] === b)) return true;
    seen.push([a, b]);
    let out;
    if (t === 'map' || t === 'set') {
      const x = Array.from(a), y = Array.from(b);
      out = x.length === y.length && x.every(i => y.some(j => same(i, j, seen.slice())));
    } else {
      const ka = Object.keys(a), kb = Object.keys(b);
      out = ka.length === kb.length && ka.every(k => Object.prototype.hasOwnProperty.call(b, k) && same(a[k], b[k], seen));
    }
    seen.pop();
    return out;
  }

  function pathParts(path) { return String(path).replace(/\[(\d+)\]/g, '.$1').split('.').filter(p => p !== ''); }
  function getPath(obj, path) {
    let cur = obj;
    for (const p of pathParts(path)) {
      if (cur === null || cur === undefined || !(p in Object(cur))) return { found: false };
      cur = cur[p];
    }
    return { found: true, value: cur };
  }

  function subset(part, whole, eq) {
    if (part === null || typeof part !== 'object' || whole === null || typeof whole !== 'object') return eq(part, whole);
    return Object.keys(part).every(k => k in whole && eq(part[k], whole[k]));
  }

  const methods = {}, chainables = {}, properties = {};
  const passthrough = ['to', 'be', 'been', 'is', 'that', 'which', 'and', 'has', 'have', 'with', 'at', 'of', 'same', 'but', 'does', 'still', 'also'];
  const allowed = new Set(['then', 'catch', 'constructor', 'inspect', 'toJSON', 'asymmetricMatch', '$$typeof']);

  class Assertion {
    constructor(obj, message, flags) {
      this._obj = obj;
      this._message = message;
      this._flags = flags || {};
      // A misspelt assertion must fail loudly instead of passing by doing nothing.
      return new Proxy(this, {
        get(target, prop, receiver) {
          if (typeof prop === 'string' && !(prop in target) && !allowed.has(prop)) throw new Error('Invalid Chai property: ' + prop);
          return Reflect.get(target, prop, receiver);
        },
      });
    }
    assert(ok, message, negated, expected, actual) {
      const not = !!this._flags.not;
      if (not ? !ok : ok) return this;
      let text = not ? negated : message;
      if (this._message) text = this._message + ': ' + text;
      throw new AssertionError(text, { expected, actual: actual === undefined ? this._obj : actual });
    }
    static addMethod(name, fn) { methods[name] = fn; install(name); }
    static addProperty(name, fn) { properties[name] = fn; install(name); }
    static addChainableMethod(name, fn, onAccess) { chainables[name] = [fn, onAccess]; install(name); }
  }

  function install(name) {
    let get;
    if (chainables[name]) {
      const [fn, onAccess] = chainables[name];
      get = function () {
        if (onAccess) onAccess.call(this);
        const self = this;
        const call = function (...args) { return fn.apply(self, args) || self; };
        // The function doubles as the assertion, so `.include.members` and `.length.above` work.
        return new Proxy(call, {
          get(target, prop) { return prop === 'then' ? undefined : self[prop]; },
        });
      };
    } else if (methods[name]) {
      const fn = methods[name];
      get = function () { const self = this; return function (...args) { return fn.apply(self, args) || self; }; };
    } else {
      const fn = properties[name];
      get = function () { return fn.call(this) || this; };
    }
    Object.defineProperty(Assertion.prototype, name, { configurable: true, get });
  }

  const method = (names, fn) => names.split(' ').forEach(n => Assertion.addMethod(n, fn));
  const property = (names, fn) => names.split(' ').forEach(n => Assertion.addProperty(n, fn));
  const chainable = (names, fn, onAccess) => names.split(' ').forEach(n => Assertion.addChainableMethod(n, fn, onAccess));
  const flag = (names, key) => property(names, function () { this._flags[key] = true; });

  passthrough.forEach(n => property(n, function () {}));
  flag('not', 'not'); flag('deep', 'deep'); flag('nested', 'nested'); flag('own', 'own'); flag('ordered', 'ordered'); flag('any', 'any');
  property('all', function () { this._flags.any = false; });
  property('itself', function () {});

  method('equal equals eq', function (val, msg) {
    if (msg) this._message = msg;
    if (this._flags.deep) return this.eql(val);
    this.assert(this._obj === val, 'expected ' + show(this._obj) + ' to equal ' + show(val), 'expected ' + show(this._obj) + ' to not equal ' + show(val), val);
  });
  method('eql eqls', function (val, msg) {
    if (msg) this._message = msg;
    this.assert(same(this._obj, val), 'expected ' + show(this._obj) + ' to deeply equal ' + show(val), 'expected ' + show(this._obj) + ' to not deeply equal ' + show(val), val);
  });

  chainable('include includes contain contains', function (val, msg) {
    if (msg) this._message = msg;
    const obj = this._obj, t = typeOf(obj), deep = this._flags.deep;
    const eq = deep ? same : (a, b) => a === b;
    let ok = false;
    if (t === 'string') ok = obj.includes(val);
    else if (t === 'array') ok = obj.some(x => eq(x, val));
    else if (t === 'set') ok = Array.from(obj).some(x => eq(x, val));
    else if (t === 'map') ok = Array.from(obj.values()).some(x => eq(x, val));
    else if (obj && typeof obj === 'object' && val && typeof val === 'object') {
      if (this._flags.nested) ok = Object.keys(val).every(k => { const r = getPath(obj, k); return r.found && eq(r.value, val[k]); });
      else ok = subset(val, obj, eq);
    } else throw new AssertionError('object tested must be an array, a map, an object, a set, or a string, but ' + t + ' given');
    this.assert(ok, 'expected ' + show(obj) + ' to include ' + show(val), 'expected ' + show(obj) + ' to not include ' + show(val), val);
  }, function () { this._flags.contains = true; });

  function propertyAssert(name, val, hasVal, own) {
    const obj = this._obj;
    if (obj === null || obj === undefined) throw new AssertionError('expected ' + show(obj) + " to have property '" + name + "'");
    const eq = this._flags.deep ? same : (a, b) => a === b;
    let r;
    if (this._flags.nested) r = getPath(obj, name);
    else {
      const found = own || this._flags.own ? Object.prototype.hasOwnProperty.call(obj, name) : name in Object(obj);
      r = { found, value: found ? obj[name] : undefined };
    }
    const label = (this._flags.nested ? 'nested ' : '') + "property '" + String(name) + "'";
    if (!hasVal) this.assert(r.found, 'expected ' + show(obj) + ' to have ' + label, 'expected ' + show(obj) + ' to not have ' + label);
    else this.assert(r.found && eq(r.value, val), 'expected ' + show(obj) + ' to have ' + label + ' of ' + show(val) + (r.found ? ', but got ' + show(r.value) : ''),
      'expected ' + show(obj) + ' to not have ' + label + ' of ' + show(val), val, r.value);
    if (!this._flags.not) return new Assertion(r.value, this._message, { deep: this._flags.deep });
  }
  method('property', function (...a) { return propertyAssert.call(this, a[0], a[1], a.length > 1, false); });
  method('ownProperty haveOwnProperty', function (...a) { return propertyAssert.call(this, a[0], a[1], a.length > 1, true); });
  method('ownPropertyDescriptor haveOwnPropertyDescriptor', function (name, desc) {
    const d = Object.getOwnPropertyDescriptor(Object(this._obj), name);
    this.assert(desc ? same(d, desc) : !!d, "expected an own property descriptor for '" + String(name) + "'", "expected no own property descriptor for '" + String(name) + "'");
    if (!this._flags.not) return new Assertion(d, this._message);
  });

  chainable('a an', function (type, msg) {
    if (msg) this._message = msg;
    type = String(type).toLowerCase();
    const article = /^[aeiou]/.test(type) ? 'an ' : 'a ';
    this.assert(typeOf(this._obj) === type, 'expected ' + show(this._obj) + ' to be ' + article + type, 'expected ' + show(this._obj) + ' not to be ' + article + type, type);
  });

  function sizeOf(o) {
    const t = typeOf(o);
    if (t === 'map' || t === 'set') return o.size;
    if (o === null || o === undefined || o.length === undefined) throw new AssertionError('expected ' + show(o) + ' to have property length');
    return o.length;
  }
  function measured() { return this._flags.length ? [sizeOf(this._obj), ' length'] : [this._obj, '']; }
  function compare(names, verb, test) {
    method(names, function (n, msg) {
      if (msg) this._message = msg;
      const [v, what] = measured.call(this);
      if (typeof v !== 'number' && typeof v !== 'bigint' && !(v instanceof Date)) throw new AssertionError('expected ' + show(v) + ' to be a number or a date');
      this.assert(test(v, n), 'expected ' + show(v) + what + ' to be ' + verb + ' ' + show(n), 'expected ' + show(v) + what + ' not to be ' + verb + ' ' + show(n), n, v);
    });
  }
  compare('above gt greaterThan', 'above', (a, b) => a > b);
  compare('below lt lessThan', 'below', (a, b) => a < b);
  compare('least gte greaterThanOrEqual', 'at least', (a, b) => a >= b);
  compare('most lte lessThanOrEqual', 'at most', (a, b) => a <= b);
  method('within', function (lo, hi) {
    const [v, what] = measured.call(this);
    this.assert(v >= lo && v <= hi, 'expected ' + show(v) + what + ' to be within ' + lo + '..' + hi, 'expected ' + show(v) + what + ' to not be within ' + lo + '..' + hi);
  });
  method('closeTo approximately', function (n, delta) {
    this.assert(typeof this._obj === 'number' && Math.abs(this._obj - n) <= delta, 'expected ' + show(this._obj) + ' to be close to ' + n + ' +/- ' + delta, 'expected ' + show(this._obj) + ' not to be close to ' + n + ' +/- ' + delta);
  });

  chainable('lengthOf length', function (n, msg) {
    if (msg) this._message = msg;
    const len = sizeOf(this._obj);
    this.assert(len === n, 'expected ' + show(this._obj) + ' to have a length of ' + n + ' but got ' + len, 'expected ' + show(this._obj) + ' to not have a length of ' + n, n, len);
  }, function () { this._flags.length = true; });

  method('instanceof instanceOf', function (ctor) {
    this.assert(this._obj instanceof ctor, 'expected ' + show(this._obj) + ' to be an instance of ' + ctor.name, 'expected ' + show(this._obj) + ' to not be an instance of ' + ctor.name);
  });
  method('match matches', function (re, msg) {
    if (msg) this._message = msg;
    re.lastIndex = 0;
    this.assert(re.test(this._obj), 'expected ' + show(this._obj) + ' to match ' + re, 'expected ' + show(this._obj) + ' not to match ' + re, re);
  });
  method('string', function (s) {
    this.assert(typeof this._obj === 'string' && this._obj.includes(s), 'expected ' + show(this._obj) + ' to contain ' + show(s), 'expected ' + show(this._obj) + ' to not contain ' + show(s), s);
  });
  method('oneOf', function (list) {
    let ok;
    if (this._flags.contains) ok = list.some(x => this._obj && this._obj.includes && this._obj.includes(x));
    else ok = list.some(x => this._flags.deep ? same(x, this._obj) : x === this._obj);
    this.assert(ok, 'expected ' + show(this._obj) + ' to be one of ' + show(list), 'expected ' + show(this._obj) + ' to not be one of ' + show(list), list);
  });

  method('keys key', function (...args) {
    const obj = this._obj, t = typeOf(obj);
    let expected = args;
    if (args.length === 1 && Array.isArray(args[0])) expected = args[0];
    else if (args.length === 1 && args[0] && typeof args[0] === 'object') expected = Object.keys(args[0]);
    if (!expected.length) throw new AssertionError('keys required');
    const actual = t === 'map' || t === 'set' ? Array.from(obj.keys()) : Object.keys(obj || {});
    const eq = this._flags.deep ? same : (a, b) => a === b || String(a) === String(b);
    const has = k => actual.some(a => eq(k, a));
    let ok = this._flags.any ? expected.some(has) : expected.every(has);
    if (!this._flags.any && !this._flags.contains) ok = ok && expected.length === actual.length;
    const what = (this._flags.contains ? 'contain' : 'have') + (this._flags.any ? ' any of' : '') + ' keys ' + show(expected);
    this.assert(ok, 'expected ' + show(obj) + ' to ' + what, 'expected ' + show(obj) + ' to not ' + what, expected, actual);
  });
  method('members', function (list, msg) {
    if (msg) this._message = msg;
    const obj = Array.from(this._obj || []), eq = this._flags.deep ? same : (a, b) => a === b;
    if (!this._obj || typeof this._obj !== 'object' || !Array.isArray(list)) throw new AssertionError('members requires arrays');
    const contains = this._flags.contains, ordered = this._flags.ordered;
    let ok = contains || obj.length === list.length;
    if (ok && ordered) ok = list.every((x, i) => eq(x, obj[i]));
    else if (ok) {
      const pool = obj.slice();
      ok = list.every(x => { const i = pool.findIndex(y => eq(x, y)); if (i < 0) return false; pool.splice(i, 1); return true; });
    }
    const what = (contains ? 'be a superset of ' : 'have the same members as ') + show(list);
    this.assert(ok, 'expected ' + show(this._obj) + ' to ' + what, 'expected ' + show(this._obj) + ' to not ' + what, list);
  });

  method('throw throws Throw', function (errorLike, matcher) {
    if (typeof this._obj !== 'function') throw new AssertionError('expected ' + show(this._obj) + ' to be a function');
    if (typeof errorLike === 'string' || errorLike instanceof RegExp) { matcher = errorLike; errorLike = undefined; }
    let thrown, didThrow = false;
    try { this._obj(); } catch (e) { thrown = e; didThrow = true; }
    let ok = didThrow;
    if (ok && typeof errorLike === 'function') ok = thrown instanceof errorLike;
    else if (ok && errorLike) ok = thrown === errorLike;
    const text = thrown && thrown.message !== undefined ? thrown.message : String(thrown);
    if (ok && matcher !== undefined) ok = matcher instanceof RegExp ? matcher.test(text) : text.includes(matcher);
    const want = (errorLike ? ' ' + (errorLike.name || show(errorLike)) : ' an error') + (matcher === undefined ? '' : ' matching ' + show(matcher));
    this.assert(ok, 'expected ' + show(this._obj) + ' to throw' + want + (didThrow ? ' but got ' + show(text) : ''), 'expected ' + show(this._obj) + ' to not throw' + want);
    if (!this._flags.not) return new Assertion(thrown, this._message);
  });
  method('respondTo respondsTo', function (name) {
    const target = typeof this._obj === 'function' && !this._flags.itself ? this._obj.prototype[name] : this._obj[name];
    this.assert(typeof target === 'function', 'expected ' + show(this._obj) + ' to respond to ' + show(name), 'expected ' + show(this._obj) + ' to not respond to ' + show(name));
  });
  method('satisfy satisfies', function (fn) {
    this.assert(!!fn(this._obj), 'expected ' + show(this._obj) + ' to satisfy ' + show(fn), 'expected ' + show(this._obj) + ' to not satisfy ' + show(fn));
  });
  function changeOf(name, test) {
    method(name + ' ' + name + 's', function (subject, prop) {
      const read = () => prop === undefined ? subject() : subject[prop];
      const before = read();
      this._obj();
      const after = read();
      this.assert(test(before, after), 'expected the value to ' + name + ' (was ' + show(before) + ', now ' + show(after) + ')', 'expected the value not to ' + name);
    });
  }
  changeOf('change', (a, b) => a !== b);
  changeOf('increase', (a, b) => b > a);
  changeOf('decrease', (a, b) => b < a);

  function predicate(names, phrase, test) {
    names.split(' ').forEach(name => property(name, function () {
      this.assert(test(this._obj), 'expected ' + show(this._obj) + ' to ' + phrase, 'expected ' + show(this._obj) + ' to not ' + phrase);
    }));
  }
  predicate('exist exists', 'exist', v => v !== null && v !== undefined);
  predicate('true', 'be true', v => v === true);
  predicate('false', 'be false', v => v === false);
  predicate('null', 'be null', v => v === null);
  predicate('undefined', 'be undefined', v => v === undefined);
  predicate('NaN', 'be NaN', v => Number.isNaN(v));
  predicate('finite', 'be a finite number', v => Number.isFinite(v));
  predicate('extensible', 'be extensible', v => Object.isExtensible(v));
  predicate('sealed', 'be sealed', v => Object.isSealed(v));
  predicate('frozen', 'be frozen', v => Object.isFrozen(v));
  predicate('arguments Arguments', 'be arguments', v => Object.prototype.toString.call(v) === '[object Arguments]');
  property('empty', function () {
    const v = this._obj, t = typeOf(v);
    let size;
    if (t === 'string' || t === 'array') size = v.length;
    else if (t === 'map' || t === 'set') size = v.size;
    else if (v && typeof v === 'object') size = typeof v.count === 'function' ? v.count() : Object.keys(v).length;
    else throw new AssertionError('.empty was passed non-string primitive ' + show(v));
    this.assert(size === 0, 'expected ' + show(v) + ' to be empty', 'expected ' + show(v) + ' not to be empty');
  });

  // ---- HTTP assertions; `bm.isResponse` / `bm.isRequest` are filled in by pm.js ----
  function response(a) {
    if (!bm.isResponse || !bm.isResponse(a._obj)) throw new AssertionError('this assertion needs a response object, got ' + show(a._obj));
    return a._obj;
  }
  function message(a) {
    if (bm.isResponse && bm.isResponse(a._obj) || bm.isRequest && bm.isRequest(a._obj)) return a._obj;
    throw new AssertionError('this assertion needs a request or response object, got ' + show(a._obj));
  }
  function bodyText(a) {
    const o = message(a);
    return bm.isResponse(o) ? o.text() : o.body ? o.body.toString() : '';
  }
  function parsedBody(a) {
    try { return JSON.parse(bodyText(a).replace(/^\uFEFF/, '')); }
    catch (e) { return undefined; }
  }

  property('postmanRequest', function () { this.assert(!!bm.isRequest && bm.isRequest(this._obj), 'expected a request', 'expected not a request'); });
  property('postmanResponse', function () { this.assert(!!bm.isResponse && bm.isResponse(this._obj), 'expected a response', 'expected not a response'); });
  property('ok', function () {
    if (bm.isResponse && bm.isResponse(this._obj)) return statusIs(this, 200);
    this.assert(!!this._obj, 'expected ' + show(this._obj) + ' to be truthy', 'expected ' + show(this._obj) + ' to be falsy');
  });
  function statusIs(a, code) {
    const r = response(a);
    a.assert(r.code === code, 'expected response to have status code ' + code + ' but got ' + r.code, 'expected response to not have status code ' + code, code, r.code);
  }
  [['accepted', 202], ['withoutContent', 204], ['badRequest', 400], ['unauthorized', 401], ['unauthorised', 401], ['forbidden', 403], ['notFound', 404], ['notAcceptable', 406], ['rateLimited', 429]]
    .forEach(([name, code]) => property(name, function () { statusIs(this, code); }));
  function classIs(a, test, label) {
    const code = response(a).code;
    a.assert(test(Math.floor(code / 100)), 'expected response code to be ' + label + ' but found ' + code, 'expected response code to not be ' + label);
  }
  [['info', 1, '1XX'], ['success', 2, '2XX'], ['redirection', 3, '3XX'], ['clientError', 4, '4XX'], ['serverError', 5, '5XX']]
    .forEach(([name, cls, label]) => property(name, function () { classIs(this, c => c === cls, label); }));
  property('error', function () {
    if (!(bm.isResponse && bm.isResponse(this._obj))) {
      return this.assert(this._obj instanceof Error, 'expected ' + show(this._obj) + ' to be an error', 'expected ' + show(this._obj) + ' to not be an error');
    }
    classIs(this, c => c === 4 || c === 5, '4XX or 5XX');
  });
  method('statusCodeClass', function (cls) { classIs(this, c => c === cls, cls + 'XX'); });
  method('statusCode', function (code) { statusIs(this, code); });
  method('statusReason', function (reason) {
    const r = response(this);
    this.assert(String(r.status).toLowerCase() === String(reason).toLowerCase(), 'expected response to have status reason ' + show(reason) + ' but got ' + show(r.status), 'expected response to not have status reason ' + show(reason), reason, r.status);
  });
  method('status', function (value) {
    const r = response(this);
    if (typeof value === 'number') return statusIs(this, value);
    this.assert(String(r.status).toLowerCase() === String(value).toLowerCase(), 'expected response to have status ' + show(value) + ' but got ' + show(r.status), 'expected response to not have status ' + show(value), value, r.status);
  });
  method('header', function (name, value) {
    const o = message(this);
    const h = o.headers;
    const present = h.has(name);
    if (arguments.length < 2) {
      return this.assert(present, "expected response to have header with key '" + name + "'", "expected response to not have header with key '" + name + "'");
    }
    const got = h.get(name);
    this.assert(present && got === String(value), "expected '" + name + "' header to have value " + show(value) + (present ? ' but got ' + show(got) : ' but it is missing'),
      "expected '" + name + "' header to not have value " + show(value), value, got);
  });
  property('withBody', function () {
    const text = bodyText(this);
    this.assert(text.length > 0, 'expected response to have content in body', 'expected response to not have content in body');
  });
  property('json', function () {
    this.assert(parsedBody(this) !== undefined, 'expected response body to be a valid json', 'expected response body not to be a valid json');
  });
  method('body', function (expected) {
    const text = bodyText(this);
    if (arguments.length === 0) return this.assert(text.length > 0, 'expected response to have content in body', 'expected response to not have content in body');
    if (expected instanceof RegExp) return this.assert(expected.test(text), 'expected response body text to match ' + expected, 'expected response body text to not match ' + expected);
    if (typeof expected === 'string') return this.assert(text === expected, 'expected response body to equal ' + show(expected) + ' but got ' + show(text), 'expected response body to not equal ' + show(expected), expected, text);
    const got = parsedBody(this);
    this.assert(same(got, expected), 'expected response body json to equal ' + show(expected) + ' but got ' + show(got), 'expected response body json to not equal ' + show(expected), expected, got);
  });
  method('jsonBody', function (path, value) {
    const got = parsedBody(this);
    if (got === undefined) return this.assert(false, 'expected response body to be a valid json', 'expected response body to be a valid json');
    if (arguments.length === 0) return this.assert(true, '', 'expected response body not to be a valid json');
    if (path !== null && typeof path === 'object') {
      return this.assert(same(got, path), 'expected response body json to equal ' + show(path) + ' but got ' + show(got), 'expected response body json to not equal ' + show(path), path, got);
    }
    const r = getPath(got, path);
    if (arguments.length === 1) return this.assert(r.found, 'expected ' + show(got) + " in response to contain property '" + path + "'", 'expected ' + show(got) + " in response to not contain property '" + path + "'");
    this.assert(r.found && same(r.value, value), "expected response body at '" + path + "' to be " + show(value) + ' but got ' + show(r.value), "expected response body at '" + path + "' to not be " + show(value), value, r.value);
  });
  method('jsonSchema', function (schema, options) {
    let target = this._obj;
    if (bm.isResponse && (bm.isResponse(target) || bm.isRequest(target))) {
      target = parsedBody(this);
      if (target === undefined) return this.assert(false, 'expected response body to be a valid json', 'expected response body to be a valid json');
    }
    const errors = bm.validateSchema(schema, target);
    const first = errors[0];
    this.assert(!first, first && 'expected data to satisfy schema but found following errors: data' + first.instancePath + ' ' + first.message, 'expected data to not satisfy schema');
  });
  bm.validateSchema = function (schema, data) {
    const out = bm.call('schema', { schema, data: data === undefined ? null : data });
    if (out.error) throw new Error('Invalid JSON schema: ' + out.error);
    return out.errors;
  };

  const expect = (obj, msg) => new Assertion(obj, msg);
  expect.fail = function (actual, expected, msg) {
    const text = arguments.length < 2 ? actual : msg;
    throw new AssertionError(text === undefined ? 'expect.fail()' : text, { actual, expected });
  };

  function assert(v, msg) { if (!v) throw new AssertionError(msg || 'expected ' + show(v) + ' to be truthy'); }
  const simple = {
    isOk: (a, m) => expect(!!a, m).to.be.true, ok: (a, m) => assert(a, m), isNotOk: (a, m) => expect(!!a, m).to.be.false,
    equal: (a, b, m) => expect(a == b, m || 'expected ' + show(a) + ' to equal ' + show(b)).to.be.true,
    notEqual: (a, b, m) => expect(a != b, m || 'expected ' + show(a) + ' to not equal ' + show(b)).to.be.true,
    strictEqual: (a, b, m) => expect(a, m).to.equal(b), notStrictEqual: (a, b, m) => expect(a, m).to.not.equal(b),
    deepEqual: (a, b, m) => expect(a, m).to.eql(b), deepStrictEqual: (a, b, m) => expect(a, m).to.eql(b), notDeepEqual: (a, b, m) => expect(a, m).to.not.eql(b),
    isTrue: (a, m) => expect(a, m).to.be.true, isFalse: (a, m) => expect(a, m).to.be.false, isNull: (a, m) => expect(a, m).to.be.null,
    isNotNull: (a, m) => expect(a, m).to.not.be.null, isUndefined: (a, m) => expect(a, m).to.be.undefined, isDefined: (a, m) => expect(a, m).to.not.be.undefined,
    exists: (a, m) => expect(a, m).to.exist, isArray: (a, m) => expect(a, m).to.be.an('array'), isObject: (a, m) => expect(a, m).to.be.an('object'),
    isString: (a, m) => expect(a, m).to.be.a('string'), isNumber: (a, m) => expect(a, m).to.be.a('number'), isBoolean: (a, m) => expect(a, m).to.be.a('boolean'),
    include: (a, b, m) => expect(a, m).to.include(b), property: (a, b, m) => expect(a, m).to.have.property(b), lengthOf: (a, b, m) => expect(a, m).to.have.lengthOf(b),
    match: (a, b, m) => expect(a, m).to.match(b), throws: (fn, a, b) => expect(fn).to.throw(a, b),
    fail: m => { throw new AssertionError(m || 'assert.fail()'); },
  };
  Object.assign(assert, simple);

  const chai = { expect, assert, Assertion, AssertionError, config: {}, use(plugin) { plugin(chai, {}); return chai; } };
  bm.chai = chai;
  bm.same = same;
  bm.getPath = getPath;
  bm.define('chai', module => { module.exports = chai; });
})();
