// Smaller require() modules: uuid, ajv, tv4, xml2js, csv-parse, querystring, url and Node basics.
(function () {
  'use strict';
  const bm = __bm;
  const unsupported = name => () => { throw new Error("require('" + name + "') is not supported in Packet scripts"); };

  bm.define('uuid', module => {
    const v4 = () => bm.call('uuid', { v: 4 });
    const pattern = /^([0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}|0{8}-0{4}-0{4}-0{4}-0{12})$/i;
    module.exports = {
      v4, v7: () => bm.call('uuid', { v: 7 }),
      validate: s => typeof s === 'string' && pattern.test(s),
      version: s => parseInt(s.charAt(14), 16),
      NIL: '00000000-0000-0000-0000-000000000000',
    };
  });

  // ---- JSON schema ----
  const ajvErrors = errors => errors.map(e => ({ instancePath: e.instancePath, dataPath: e.instancePath, schemaPath: '#' + e.schemaPath, keyword: e.keyword, message: e.message, params: {} }));
  bm.define('ajv', module => {
    class Ajv {
      constructor(options) { this.opts = options || {}; this.errors = null; this._schemas = new Map(); }
      _find(ref) {
        if (typeof ref !== 'string') return ref;
        if (!this._schemas.has(ref)) throw new Error('no schema with key or ref "' + ref + '"');
        return this._schemas.get(ref);
      }
      addSchema(schema, key) { this._schemas.set(key || schema.$id || schema.id, schema); return this; }
      compile(schema) {
        const validate = data => {
          const errors = bm.validateSchema(this._find(schema), data);
          validate.errors = errors.length ? ajvErrors(this.opts.allErrors ? errors : errors.slice(0, 1)) : null;
          this.errors = validate.errors;
          return !errors.length;
        };
        validate.errors = null;
        validate.schema = schema;
        return validate;
      }
      getSchema(key) { return this._schemas.has(key) ? this.compile(this._schemas.get(key)) : undefined; }
      validate(schema, data) { return this.compile(schema)(data); }
      addFormat() { throw new Error('custom formats are not supported by the Packet ajv module'); }
      addKeyword() { throw new Error('custom keywords are not supported by the Packet ajv module'); }
      errorsText(errors) {
        const list = errors || this.errors;
        return list ? list.map(e => 'data' + e.instancePath + ' ' + e.message).join(', ') : 'No errors';
      }
    }
    Ajv.default = Ajv;
    module.exports = Ajv;
  });
  bm.define('tv4', module => {
    const schemas = new Map();
    const run = (data, schema) => bm.validateSchema(typeof schema === 'string' ? schemas.get(schema) : schema, data)
      .map(e => ({ message: e.message, dataPath: e.instancePath, schemaPath: e.schemaPath, code: e.keyword, params: {} }));
    const tv4 = {
      error: null, missing: [],
      validate(data, schema) { const e = run(data, schema); tv4.error = e[0] || null; return !e.length; },
      validateResult(data, schema) { const e = run(data, schema); return { valid: !e.length, error: e[0] || null, missing: [] }; },
      validateMultiple(data, schema) { const e = run(data, schema); return { valid: !e.length, errors: e, missing: [] }; },
      addSchema(uri, schema) { if (schema) schemas.set(uri, schema); else schemas.set(uri.id, uri); },
      addFormat() { throw new Error('custom formats are not supported by the Packet tv4 module'); },
    };
    module.exports = tv4;
  });

  // ---- XML ----
  bm.define('xml2js', module => {
    function shape(node, o) {
      const out = {};
      let hasKeys = false;
      if (!o.ignoreAttrs && node.attrs.length) {
        const attrs = Object.fromEntries(node.attrs);
        if (o.mergeAttrs) for (const k of Object.keys(attrs)) out[k] = o.explicitArray ? [attrs[k]] : attrs[k];
        else out[o.attrkey] = attrs;
        hasKeys = true;
      }
      for (const child of node.children) {
        const value = shape(child, o);
        const name = child.name;
        if (!Object.prototype.hasOwnProperty.call(out, name)) out[name] = o.explicitArray ? [value] : value;
        else if (Array.isArray(out[name])) out[name].push(value);
        else out[name] = [out[name], value];
        hasKeys = true;
      }
      let text = o.trim ? node.text.trim() : node.text;
      if (hasKeys && !text.trim()) return out;
      if (!hasKeys && !o.explicitCharkey) return text;
      out[o.charkey] = text;
      return out;
    }
    function parse(xml, options) {
      const o = Object.assign({ explicitArray: true, explicitRoot: true, ignoreAttrs: false, mergeAttrs: false, attrkey: '$', charkey: '_', trim: false, explicitCharkey: false }, options);
      if (!String(xml).trim()) return null;
      const tree = bm.call('xml', { xml: String(xml) });
      if (tree.error) throw new Error(tree.error);
      const value = shape(tree.root, o);
      return o.explicitRoot ? { [tree.root.name]: value } : value;
    }
    class Parser {
      constructor(options) { this.options = options; }
      parseString(xml, callback) {
        let result;
        try { result = parse(xml, this.options); }
        catch (e) { if (callback) return callback(e, null); throw e; }
        if (callback) callback(null, result);
      }
      parseStringPromise(xml) { return new Promise(resolve => resolve(parse(xml, this.options))); }
    }
    const escape = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
    class Builder {
      constructor(options) { this.options = Object.assign({ rootName: 'root', attrkey: '$', charkey: '_', headless: false, renderOpts: { pretty: true } }, options); }
      buildObject(obj) {
        const o = this.options, pretty = o.renderOpts.pretty !== false;
        const node = (name, value, depth) => {
          if (Array.isArray(value)) return value.map(v => node(name, v, depth)).join('');
          const gap = pretty ? '  '.repeat(depth) : '', nl = pretty ? '\n' : '';
          let attrs = '', inner = '', text = '';
          if (value !== null && typeof value === 'object') {
            for (const [k, v] of Object.entries(value)) {
              if (k === o.attrkey) attrs = Object.entries(v).map(([a, x]) => ' ' + a + '="' + escape(x) + '"').join('');
              else if (k === o.charkey) text = escape(v);
              else inner += node(k, v, depth + 1);
            }
          } else if (value !== null && value !== undefined) text = escape(value);
          if (inner) return gap + '<' + name + attrs + '>' + nl + text + inner + gap + '</' + name + '>' + nl;
          return gap + '<' + name + attrs + (text ? '>' + text + '</' + name + '>' : '/>') + nl;
        };
        const keys = Object.keys(obj);
        const body = keys.length === 1 ? node(keys[0], obj[keys[0]], 0) : node(o.rootName, obj, 0);
        return (o.headless ? '' : '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n') + body.replace(/\n$/, '');
      }
    }
    module.exports = {
      Parser, Builder,
      parseString(xml, options, callback) {
        if (typeof options === 'function') { callback = options; options = {}; }
        new Parser(options).parseString(xml, callback);
      },
      parseStringPromise: (xml, options) => new Parser(options).parseStringPromise(xml),
      // Legacy helper: no arrays for single children.
      xml2Json: xml => parse(xml, { explicitArray: false, trim: true }),
    };
  });

  // ---- CSV ----
  bm.define('csv-parse/lib/sync', module => {
    module.exports = function (input, options = {}) {
      const out = bm.call('csv', {
        input: bm.enc.utf8Decode(typeof input === 'string' ? bm.enc.utf8Encode(input) : input),
        delimiter: options.delimiter || ',', quote: options.quote || '"', trim: !!options.trim,
        relax: !!(options.relax_column_count || options.relaxColumnCount), skipEmpty: !!(options.skip_empty_lines || options.skipEmptyLines),
      });
      if (out.error) throw new Error(out.error);
      let rows = out.rows.slice((options.from_line || options.from || 1) - 1);
      let names = options.columns;
      if (names === true) names = rows.shift() || [];
      else if (typeof names === 'function') names = names(rows.shift() || []);
      const convert = v => typeof options.cast === 'function' ? options.cast(v, {}) : options.cast && /^[-+]?(\d+\.?\d*|\.\d+)$/.test(v) && !/^[-+]?0\d/.test(v) ? Number(v) : v;
      return rows.map(row => {
        const values = row.map(convert);
        if (!Array.isArray(names)) return values;
        const record = {};
        names.forEach((n, i) => { if (n !== false && n !== null && n !== undefined && i < values.length) record[n] = values[i]; });
        return record;
      });
    };
  });
  bm.define('csv-parse/sync', (module, exports, require) => {
    const parse = require('csv-parse/lib/sync');
    module.exports = Object.assign(parse.bind(null), { parse });
  });

  // ---- Node basics ----
  bm.define('querystring', module => {
    const escape = s => encodeURIComponent(s);
    const unescape = s => { const t = String(s).replace(/\+/g, ' '); try { return decodeURIComponent(t); } catch (_) { return t; } };
    module.exports = {
      escape, unescape,
      parse(text, sep = '&', eq = '=') {
        const out = {};
        for (const pair of String(text).split(sep).filter(Boolean)) {
          const i = pair.indexOf(eq);
          const k = unescape(i < 0 ? pair : pair.slice(0, i)), v = i < 0 ? '' : unescape(pair.slice(i + eq.length));
          if (!Object.prototype.hasOwnProperty.call(out, k)) out[k] = v;
          else out[k] = [].concat(out[k], v);
        }
        return out;
      },
      stringify(obj, sep = '&', eq = '=') {
        const value = v => v === null || v === undefined || typeof v === 'object' ? '' : escape(String(v));
        return Object.keys(obj || {}).flatMap(k => [].concat(obj[k]).map(v => escape(k) + eq + value(v))).join(sep);
      },
    };
    module.exports.decode = module.exports.parse;
    module.exports.encode = module.exports.stringify;
  });
  bm.define('url', (module, exports, require) => {
    const qs = require('querystring');
    module.exports = {
      URL: globalThis.URL, URLSearchParams: globalThis.URLSearchParams,
      parse(input, parseQuery) {
        const u = new globalThis.URL(input);
        const query = u.search.slice(1);
        return {
          href: u.href, protocol: u.protocol, slashes: u.href.startsWith(u.protocol + '//'), auth: u.username ? u.username + (u.password ? ':' + u.password : '') : null,
          host: u.host, hostname: u.hostname, port: u.port || null, pathname: u.pathname, search: u.search || null,
          query: parseQuery ? qs.parse(query) : query || null, hash: u.hash || null, path: u.pathname + u.search,
        };
      },
      format(o) {
        if (typeof o === 'string') return o;
        if (o instanceof globalThis.URL) return o.href;
        const protocol = o.protocol ? o.protocol.replace(/:?$/, ':') : '';
        const host = o.host || (o.hostname || '') + (o.port ? ':' + o.port : '');
        let search = o.search || (o.query ? typeof o.query === 'string' ? o.query : qs.stringify(o.query) : '');
        if (search && search[0] !== '?') search = '?' + search;
        const hash = o.hash ? o.hash.replace(/^#?/, '#') : '';
        return protocol + (host ? '//' + (o.auth ? o.auth + '@' : '') + host : '') + (o.pathname || '') + search + hash;
      },
      resolve: (from, to) => new globalThis.URL(to, from).href,
    };
  });
  bm.define('atob', module => { module.exports = globalThis.atob; });
  bm.define('btoa', module => { module.exports = globalThis.btoa; });
  bm.define('buffer', module => { module.exports = { Buffer: globalThis.Buffer }; });
  bm.define('json', module => { module.exports = { parse: (s, r) => JSON.parse(String(s).replace(/^\uFEFF/, ''), r), stringify: JSON.stringify }; });
  bm.define('timers', module => {
    module.exports = { setTimeout, setInterval, setImmediate, clearTimeout, clearInterval, clearImmediate };
  });
  bm.define('process', module => { module.exports = { env: {}, argv: [], version: '', platform: 'packet', nextTick: (f, ...a) => queueMicrotask(() => f(...a)) }; });
  bm.define('util', module => {
    const inspect = v => typeof v === 'string' ? "'" + v + "'" : bm.inspect(v);
    module.exports = {
      inspect,
      format(f, ...args) {
        if (typeof f !== 'string') return [f, ...args].map(inspect).join(' ');
        const out = f.replace(/%([sdifjoO%])/g, (m, c) => {
          if (c === '%') return '%';
          if (!args.length) return m;
          const v = args.shift();
          if (c === 's') return typeof v === 'string' ? v : bm.inspect(v);
          if (c === 'd' || c === 'f') return String(Number(v));
          if (c === 'i') return String(parseInt(v, 10));
          if (c === 'j') return JSON.stringify(v);
          return inspect(v);
        });
        return [out, ...args.map(bm.inspect)].join(' ');
      },
      isArray: Array.isArray,
      isString: v => typeof v === 'string',
      isNumber: v => typeof v === 'number',
      isFunction: v => typeof v === 'function',
      isObject: v => v !== null && typeof v === 'object',
      isDeepStrictEqual: bm.same,
      promisify: f => (...a) => new Promise((resolve, reject) => f(...a, (e, v) => e ? reject(e) : resolve(v))),
    };
  });
  bm.define('assert', module => {
    const chai = bm.chai.assert;
    const assert = (v, m) => chai.ok(v, m);
    Object.assign(assert, chai, { equal: chai.equal, strictEqual: chai.strictEqual, deepStrictEqual: chai.deepStrictEqual });
    module.exports = assert;
  });
  bm.define('events', module => {
    class EventEmitter {
      constructor() { this._events = new Map(); }
      on(name, f) { (this._events.get(name) || this._events.set(name, []).get(name)).push(f); return this; }
      once(name, f) { const w = (...a) => { this.off(name, w); f.apply(this, a); }; w.listener = f; return this.on(name, w); }
      off(name, f) { this._events.set(name, (this._events.get(name) || []).filter(x => x !== f && x.listener !== f)); return this; }
      removeAllListeners(name) { if (name === undefined) this._events.clear(); else this._events.delete(name); return this; }
      listenerCount(name) { return (this._events.get(name) || []).length; }
      emit(name, ...a) {
        const list = (this._events.get(name) || []).slice();
        if (!list.length && name === 'error') throw a[0];
        list.forEach(f => f.apply(this, a));
        return list.length > 0;
      }
    }
    EventEmitter.prototype.addListener = EventEmitter.prototype.on;
    EventEmitter.prototype.removeListener = EventEmitter.prototype.off;
    EventEmitter.EventEmitter = EventEmitter;
    module.exports = EventEmitter;
  });
  bm.define('path', module => {
    const normalize = p => {
      const out = [];
      for (const s of String(p).split('/')) {
        if (s === '' || s === '.') continue;
        if (s === '..' && out.length && out[out.length - 1] !== '..') out.pop(); else if (s !== '..' || p[0] !== '/') out.push(s);
      }
      return (p[0] === '/' ? '/' : '') + out.join('/') || '.';
    };
    const basename = (p, ext) => { const b = String(p).replace(/\/+$/, '').split('/').pop(); return ext && b.endsWith(ext) ? b.slice(0, -ext.length) : b; };
    module.exports = {
      sep: '/', normalize, basename,
      join: (...a) => normalize(a.filter(Boolean).join('/')),
      dirname: p => { const s = String(p).replace(/\/+$/, ''); const i = s.lastIndexOf('/'); return i < 0 ? '.' : s.slice(0, i) || '/'; },
      extname: p => { const b = basename(p); const i = b.lastIndexOf('.'); return i > 0 ? b.slice(i) : ''; },
    };
  });
  for (const name of ['backbone', 'stream', 'string_decoder', 'punycode', 'fs', 'os']) bm.define(name, unsupported(name));
})();
