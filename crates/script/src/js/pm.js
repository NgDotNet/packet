// The `pm` object and the legacy globals, built from the input the host passes to init.
(function () {
  'use strict';
  const bm = __bm;
  const { expect } = bm.chai;
  const str = v => typeof v === 'string' ? v : v === undefined ? '' : v !== null && typeof v === 'object' ? JSON.stringify(v) : String(v);

  // ---- asynchronous host calls ----
  const pending = new Map();
  function hostAsync(op, arg) {
    return new Promise((resolve, reject) => {
      const { id } = bm.call(op, arg);
      pending.set(id, { resolve, reject });
    });
  }
  bm.settle = function (id, result) {
    const p = pending.get(id);
    if (!p) return;
    pending.delete(id);
    const r = JSON.parse(result);
    if (r.ok) p.resolve(r.value); else p.reject(new Error(r.error));
  };
  // Node style: with a callback nothing is returned, without one a promise.
  function deliver(promise, callback) {
    if (typeof callback !== 'function') return promise;
    promise.then(v => callback(null, v), e => callback(e, undefined)).catch(bm.fail);
  }
  const attempt = work => new Promise((resolve, reject) => { try { resolve(work()); } catch (e) { reject(e); } });

  // ---- property lists ----
  class PropertyList {
    constructor(items, options) {
      Object.defineProperty(this, '_fold', { value: !!(options && options.caseInsensitive) });
      this.members = items || [];
    }
    _key(k) { const s = String(k); return this._fold ? s.toLowerCase() : s; }
    _make(item) {
      if (typeof item === 'string') {
        const i = item.indexOf(':');
        item = i < 0 ? { key: item, value: '' } : { key: item.slice(0, i).trim(), value: item.slice(i + 1).trim() };
      }
      return Object.assign({}, item, { key: str(item.key !== undefined ? item.key : item.name), value: item.value === undefined ? '' : item.value });
    }
    one(key) {
      const k = this._key(key);
      for (let i = this.members.length - 1; i >= 0; i--) if (!this.members[i].disabled && this._key(this.members[i].key) === k) return this.members[i];
      for (let i = this.members.length - 1; i >= 0; i--) if (this._key(this.members[i].key) === k) return this.members[i];
    }
    get(key) { const m = this.one(key); return m && !m.disabled ? m.value : undefined; }
    has(key, value) {
      const k = this._key(typeof key === 'object' ? key.key : key);
      return this.members.some(m => !m.disabled && this._key(m.key) === k && (value === undefined || m.value === value));
    }
    add(item) { this.members.push(this._make(item)); }
    append(item) { this.add(item); }
    prepend(item) { this.members.unshift(this._make(item)); }
    upsert(item) {
      const made = this._make(item);
      const found = this.one(made.key);
      if (found) Object.assign(found, { disabled: false }, made); else this.members.push(made);
    }
    remove(what) {
      let test;
      if (typeof what === 'function') test = what;
      else { const k = this._key(typeof what === 'object' ? what.key : what); test = m => this._key(m.key) === k; }
      this.members = this.members.filter(m => !test(m));
    }
    clear() { this.members = []; }
    populate(items) { if (typeof items === 'string') items = items.split(/\r?\n/).filter(Boolean); (items || []).forEach(i => this.add(i)); }
    repopulate(items) { this.clear(); this.populate(items); }
    all() { return this.members.slice(); }
    count() { return this.members.length; }
    idx(i) { return this.members[i]; }
    each(fn) { this.members.forEach(fn); }
    forEach(fn) { this.members.forEach(fn); }
    map(fn) { return this.members.map(fn); }
    filter(fn) { return this.members.filter(fn); }
    find(fn) { return this.members.find(fn); }
    reduce(fn, init) { return this.members.reduce(fn, init); }
    indexOf(item) { return this.members.indexOf(item); }
    toObject() {
      const out = {};
      for (const m of this.members) if (!m.disabled) out[m.key] = m.value;
      return out;
    }
    toString() { return this.members.filter(m => !m.disabled).map(m => m.key + ': ' + str(m.value)).join('\n'); }
    toJSON() { return this.members; }
    [Symbol.iterator]() { return this.members[Symbol.iterator](); }
  }

  const fromModel = k => {
    const item = { key: k.key, value: k.value };
    if (!k.enabled) item.disabled = true;
    if (k.description) item.description = k.description;
    return item;
  };
  const toModel = m => ({ enabled: !m.disabled, key: str(m.key), value: str(m.value), description: str(m.description) });

  // ---- request ----
  class Url {
    constructor(base, query, variables) {
      this._base = base;
      this.query = new PropertyList(query);
      this.variables = new PropertyList(variables);
    }
    update(value) {
      const s = typeof value === 'string' ? value : value && typeof value.raw === 'string' ? value.raw : String(value);
      const q = s.indexOf('?');
      this._base = q < 0 ? s : s.slice(0, q);
      this.query.clear();
      if (q >= 0) this.addQueryParams(s.slice(q + 1));
    }
    addQueryParams(params) {
      const list = typeof params === 'string'
        ? params.split('&').filter(Boolean).map(p => { const i = p.indexOf('='); return i < 0 ? { key: p, value: '' } : { key: p.slice(0, i), value: p.slice(i + 1) }; })
        : Array.isArray(params) ? params : [params];
      list.forEach(p => this.query.add(p));
    }
    removeQueryParams(names) { (Array.isArray(names) ? names : [names]).forEach(n => this.query.remove(n)); }
    _split() {
      const m = /^(?:([A-Za-z][A-Za-z0-9+.-]*):\/\/)?(?:[^/@#]*@)?(\[[^\]]*\]|(?:\{\{[^}]*\}\}|[^/:#])*)(?::([^/#]*))?([^#]*)?(?:#(.*))?$/.exec(this._base) || [];
      return { protocol: m[1], host: m[2] || '', port: m[3], path: m[4] || '', hash: m[5] };
    }
    get protocol() { return this._split().protocol; }
    get host() { const h = this._split().host; return h ? h.split('.') : []; }
    get port() { return this._split().port; }
    get path() { return this._split().path.split('/').slice(1); }
    get hash() { return this._split().hash; }
    getHost() { return this._split().host; }
    getPath() { return this._split().path || '/'; }
    getQueryString() { return this.query.filter(q => !q.disabled).map(q => q.key + (q.value === null ? '' : '=' + str(q.value))).join('&'); }
    getPathWithQuery() { const q = this.getQueryString(); return this.getPath() + (q ? '?' + q : ''); }
    getRemote() { const s = this._split(); return s.host + (s.port ? ':' + s.port : ''); }
    toString() {
      const q = this.getQueryString();
      if (!q) return this._base;
      const h = this._base.indexOf('#');
      return h < 0 ? this._base + '?' + q : this._base.slice(0, h) + '?' + q + this._base.slice(h);
    }
    toJSON() { return this.toString(); }
  }

  const partFromModel = p => {
    const item = { key: p.key, type: p.is_file ? 'file' : 'text' };
    if (p.is_file) item.src = p.files.length === 1 ? p.files[0] : p.files.slice();
    else item.value = p.value;
    if (!p.enabled) item.disabled = true;
    if (p.content_type) item.contentType = p.content_type;
    if (p.file_name) item.fileName = p.file_name;
    if (p.description) item.description = p.description;
    return item;
  };
  const partToModel = m => {
    const isFile = m.type === 'file' || m.src !== undefined;
    return {
      enabled: !m.disabled, key: str(m.key), value: isFile ? '' : str(m.value),
      files: m.src === undefined || m.src === null ? [] : [].concat(m.src).map(String), is_file: isFile,
      content_type: str(m.contentType), file_name: str(m.fileName), description: str(m.description),
    };
  };
  const toList = v => v instanceof PropertyList ? v : new PropertyList(
    typeof v === 'string' ? v.split('&').filter(Boolean).map(p => { const i = p.indexOf('='); return i < 0 ? { key: p, value: '' } : { key: p.slice(0, i), value: p.slice(i + 1) }; })
      : Array.isArray(v) ? v.map(x => Object.assign({}, x)) : Object.keys(v || {}).map(key => ({ key, value: v[key] })));

  class RequestBody {
    constructor(spec) { this.update(spec); }
    update(spec) {
      for (const k of Object.keys(this)) delete this[k];
      if (typeof spec === 'string') spec = { mode: 'raw', raw: spec };
      Object.assign(this, spec);
      if (!this.mode) this.mode = ['raw', 'urlencoded', 'formdata', 'graphql', 'file'].find(m => this[m] !== undefined);
      if (this.urlencoded !== undefined) this.urlencoded = toList(this.urlencoded);
      if (this.formdata !== undefined) this.formdata = toList(this.formdata);
    }
    isEmpty() { const s = this.toString(); return !s && this.mode !== 'file'; }
    toString() {
      if (this.mode === 'raw') return str(this.raw);
      if (this.mode === 'urlencoded') return this.urlencoded.filter(m => !m.disabled).map(m => m.key + '=' + str(m.value)).join('&');
      if (this.mode === 'formdata') return this.formdata.filter(m => !m.disabled).map(m => m.key + '=' + str(m.value === undefined ? m.src : m.value)).join('&');
      if (this.mode === 'graphql') return JSON.stringify(this.graphql);
      return '';
    }
  }
  function bodyFromModel(b) {
    switch (b.mode) {
      case 'raw': return new RequestBody({ mode: 'raw', raw: b.text, options: { raw: { language: b.lang } } });
      case 'urlencoded': return new RequestBody({ mode: 'urlencoded', urlencoded: b.fields.map(fromModel) });
      case 'formdata': return new RequestBody({ mode: 'formdata', formdata: b.parts.map(partFromModel) });
      case 'graphql': return new RequestBody({ mode: 'graphql', graphql: { query: b.query, variables: b.variables, operationName: b.operation } });
      case 'binary': return new RequestBody({ mode: 'file', file: { src: b.path } });
      default: return undefined;
    }
  }
  function bodyToModel(body, headers) {
    if (!body || !body.mode) return { mode: 'none' };
    switch (body.mode) {
      case 'raw': {
        let lang = body.options && body.options.raw && body.options.raw.language;
        if (!['text', 'json', 'xml', 'html', 'javascript'].includes(lang)) {
          const type = str(headers && headers.get('content-type'));
          lang = ['json', 'xml', 'html', 'javascript'].find(l => type.includes(l)) || (type ? 'text' : /^\s*[[{]/.test(str(body.raw)) ? 'json' : 'text');
        }
        return { mode: 'raw', lang, text: str(body.raw) };
      }
      case 'urlencoded': return { mode: 'urlencoded', fields: body.urlencoded.map(toModel) };
      case 'formdata': return { mode: 'formdata', parts: body.formdata.map(partToModel) };
      case 'graphql': {
        const g = body.graphql || {};
        return { mode: 'graphql', query: str(g.query), variables: str(g.variables), operation: str(g.operationName) };
      }
      case 'file': return { mode: 'binary', path: str(body.file && body.file.src) };
      default: throw new Error('Unsupported body mode: ' + body.mode);
    }
  }

  const PARAM_AUTH = ['digest', 'oauth1', 'hawk', 'awsv4', 'ntlm', 'edgegrid', 'asap', 'jwt'];
  function authParams(spec, type) {
    const raw = spec[type];
    const out = {};
    if (Array.isArray(raw) || raw instanceof PropertyList) for (const p of raw) out[p.key] = str(p.value);
    else for (const k of Object.keys(raw || {})) out[k] = str(raw[k]);
    return out;
  }
  function authToModel(spec) {
    if (!spec || !spec.type) return { type: 'inherit' };
    const type = String(spec.type).toLowerCase();
    if (type === 'noauth' || type === 'none') return { type: 'none' };
    const p = authParams(spec, spec.type);
    if (type === 'basic') return { type, username: str(p.username), password: str(p.password) };
    if (type === 'bearer') return { type, token: str(p.token) };
    if (type === 'apikey') return { type, key: str(p.key), value: str(p.value), placement: p.in === 'query' ? 'query' : 'header' };
    if (type === 'oauth2') {
      return { type, config: { header_prefix: p.headerPrefix === undefined ? 'Bearer' : p.headerPrefix.trim(), placement: p.addTokenTo === 'queryParams' ? 'query' : 'header', token: { access_token: str(p.accessToken) } } };
    }
    if (PARAM_AUTH.includes(type)) return { type, params: p };
    throw new Error('Unsupported auth type: ' + spec.type);
  }
  function authFromModel(a) {
    if (a.type === 'inherit') return undefined;
    let params = {};
    if (a.type === 'basic') params = { username: a.username, password: a.password };
    else if (a.type === 'bearer') params = { token: a.token };
    else if (a.type === 'apikey') params = { key: a.key, value: a.value, in: a.placement };
    else if (a.type === 'oauth2') params = { accessToken: a.config.token.access_token, headerPrefix: a.config.header_prefix, addTokenTo: a.config.placement === 'query' ? 'queryParams' : 'header' };
    else if (a.params) params = a.params;
    const type = a.type === 'none' ? 'noauth' : a.type;
    const list = new PropertyList(Object.keys(params).map(key => ({ key, value: params[key] })));
    const view = { type, [type]: list };
    Object.defineProperties(view, {
      parameters: { value: () => view[view.type] },
      update: { value(options, newType) { if (newType) view.type = newType; view[view.type] = toList(options[view.type] || options); } },
    });
    return view;
  }

  class ScriptRequest {
    constructor(model) {
      this.id = model.id;
      this.name = model.name;
      this.method = model.method;
      const url = new Url(model.url, model.params.map(fromModel), model.path_vars.map(fromModel));
      const headers = new PropertyList(model.headers.map(fromModel), { caseInsensitive: true });
      let body = bodyFromModel(model.body);
      let auth = authFromModel(model.auth);
      Object.defineProperties(this, {
        url: { enumerable: true, get: () => url, set: v => url.update(v) },
        headers: { enumerable: true, get: () => headers, set: v => { headers.repopulate(Array.isArray(v) ? v : toList(v).all()); } },
        body: { enumerable: true, get: () => body, set: v => { body = v === undefined || v === null ? undefined : new RequestBody(v); } },
        auth: { enumerable: true, get: () => auth, set: v => { auth = v === null ? undefined : v; } },
      });
      const snapshot = () => ({ body: JSON.stringify(body), auth: JSON.stringify(auth && [auth.type, auth[auth.type]]) });
      const initial = snapshot();
      // Untouched parts keep their exact original form, which the script view cannot fully express.
      Object.defineProperty(this, '_export', {
        value: () => {
          const now = snapshot();
          return Object.assign({}, model, {
            method: str(this.method).toUpperCase(), url: url._base, params: url.query.map(toModel), path_vars: url.variables.map(toModel), headers: headers.map(toModel),
            body: now.body === initial.body ? model.body : bodyToModel(body, headers),
            auth: now.auth === initial.auth ? model.auth : authToModel(auth),
          });
        },
      });
    }
    addHeader(h) { this.headers.add(h); }
    removeHeader(h) { this.headers.remove(h); }
    upsertHeader(h) { this.headers.upsert(h); }
    addQueryParams(p) { this.url.addQueryParams(p); }
    removeQueryParams(p) { this.url.removeQueryParams(p); }
    getHeaders() { return this.headers.toObject(); }
    toJSON() { return { method: this.method, url: this.url.toString(), header: this.headers.all(), body: this.body, auth: this.auth }; }
    get to() { return expect(this).to; }
  }

  // ---- response ----
  class ScriptResponse {
    constructor(r) {
      this.code = r.code;
      this.status = r.reason;
      this.headers = new PropertyList(r.headers, { caseInsensitive: true });
      this.responseTime = r.responseTime;
      this.responseSize = r.size;
      this.cookies = new PropertyList(r.cookies.map(c => Object.assign({ key: c.name }, c)));
      Object.defineProperty(this, '_text', { value: r.body });
      Object.defineProperty(this, '_bytes', { value: r.bodyBase64 });
    }
    text() { return this._text; }
    json() {
      try { return JSON.parse(this._text.replace(/^\uFEFF/, '')); }
      catch (e) { const err = new Error(e.message + ' (response body is not valid JSON)'); err.name = 'JSONError'; throw err; }
    }
    get stream() { return this._bytes === null ? Buffer.from(this._text) : Buffer.from(this._bytes, 'base64'); }
    reason() { return this.status; }
    size() {
      const header = this.headers.all().reduce((n, h) => n + h.key.length + str(h.value).length + 4, 0);
      return { body: this.responseSize, header, total: this.responseSize + header };
    }
    mime() { return str(this.headers.get('content-type')).split(';')[0].trim(); }
    dataURI() { return 'data:' + (this.mime() || 'application/octet-stream') + ';base64,' + this.stream.toString('base64'); }
    toJSON() { return { code: this.code, status: this.status, header: this.headers.all(), body: this._text, responseTime: this.responseTime }; }
    get to() { return expect(this).to; }
  }
  bm.isResponse = o => o instanceof ScriptResponse;
  bm.isRequest = o => o instanceof ScriptRequest;

  // Accepts a URL string, a collection-format request definition, or pm.request itself.
  function requestToModel(input, resolve) {
    if (input instanceof ScriptRequest) input = input._export();
    else if (typeof input === 'string' || input instanceof URL || input instanceof Url) input = { url: String(input) };
    let model;
    if (input && input.protocol && input.protocol.protocol !== undefined) model = input;
    else {
      if (!input || input.url === undefined) throw new Error('pm.sendRequest: a url is required');
      const rawUrl = typeof input.url === 'object' && !(input.url instanceof Url)
        ? input.url.raw || (input.url.protocol ? input.url.protocol + '://' : '') + [].concat(input.url.host || []).join('.') + (input.url.port ? ':' + input.url.port : '') + '/' + [].concat(input.url.path || []).join('/')
        : String(input.url);
      const url = new Url('', [], []);
      url.update(rawUrl);
      if (typeof input.url === 'object' && !input.url.raw && input.url.query) url.query.repopulate(Array.from(input.url.query));
      const headerSpec = input.header !== undefined ? input.header : input.headers;
      const headers = new PropertyList([], { caseInsensitive: true });
      if (typeof headerSpec === 'string') headers.populate(headerSpec);
      else if (Array.isArray(headerSpec) || headerSpec instanceof PropertyList) Array.from(headerSpec).forEach(h => headers.add(h));
      else Object.keys(headerSpec || {}).forEach(key => headers.add({ key, value: headerSpec[key] }));
      const body = input.body === undefined || input.body === null ? undefined : new RequestBody(input.body);
      model = {
        name: input.name || 'pm.sendRequest', method: str(input.method || 'GET').toUpperCase(), url: url._base,
        params: url.query.map(toModel), headers: headers.map(toModel), body: bodyToModel(body, headers),
        auth: input.auth ? authToModel(input.auth) : { type: 'none' },
      };
    }
    return (function walk(v) {
      if (typeof v === 'string') return resolve(v);
      if (Array.isArray(v)) return v.map(walk);
      if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x)]));
      return v;
    })(model);
  }

  // ---- variable scopes ----
  function replaceIn(template, maps) {
    if (typeof template !== 'string') return template;
    let cur = template;
    for (let pass = 0; pass < 19 && cur.includes('{{'); pass++) {
      const next = cur.replace(/\{\{([^{}]*)\}\}/g, (all, raw) => {
        const name = raw.trim();
        const map = maps.find(m => m.has(name));
        if (map) return str(map.get(name));
        if (name[0] === '$') { const v = bm.call('dynamic', { name: name.slice(1) }).value; if (v !== null) return v; }
        return all;
      });
      if (next === cur) break;
      cur = next;
    }
    return cur;
  }
  class VariableScope {
    constructor(pairs) {
      Object.defineProperty(this, '_map', { value: new Map(pairs) });
    }
    get(key) { return this._map.get(String(key)); }
    set(key, value) {
      if (key === undefined || key === null || key === '') throw new Error('variable name is required');
      this._map.set(String(key), value);
    }
    has(key) { return this._map.has(String(key)); }
    unset(key) { this._map.delete(String(key)); }
    clear() { this._map.clear(); }
    toObject() { return Object.fromEntries(this._map); }
    replaceIn(template) { return replaceIn(template, [this._map]); }
    toJSON() { return this.toObject(); }
  }

  bm.init = function (input) {
    const scopes = {};
    for (const name of ['local', 'data', 'environment', 'collection', 'globals']) scopes[name] = new VariableScope(input.scopes[name]);
    // Request and folder variables are read-only here: they belong to the saved request.
    const inherited = ['request', 'folder'].map(n => new Map(input.scopes[n]));
    const layers = () => [scopes.local._map, scopes.data._map, ...inherited, scopes.environment._map, scopes.collection._map, scopes.globals._map];
    const resolve = s => replaceIn(s, layers());
    const processEnv = {
      get(key) { const v = bm.call('processEnv', { key: str(key) }).value; return v === null ? undefined : v; },
      has(key) { return processEnv.get(key) !== undefined; },
    };
    const variables = {
      get(key) { const m = layers().find(m => m.has(String(key))); return m ? m.get(String(key)) : undefined; },
      has(key) { return layers().some(m => m.has(String(key))); },
      set(key, value) { scopes.local.set(key, value); },
      unset(key) { scopes.local.unset(key); },
      clear() { scopes.local.clear(); },
      toObject() { return Object.assign({}, ...layers().reverse().map(m => Object.fromEntries(m))); },
      replaceIn: resolve,
    };

    Object.defineProperty(scopes.environment, 'name', { value: input.info.environmentName });
    const isTest = input.phase === 'test';
    const request = new ScriptRequest(input.request);
    const response = input.response ? new ScriptResponse(input.response) : undefined;
    const state = { next: null, skip: false, stop: false, visualizer: null };
    const info = input.info;
    const requestUrl = () => resolve(request.url.toString());

    // ---- tests ----
    let testCount = 0;
    function startTest(name) {
      const { index } = bm.call('testStart', { name: str(name) });
      testCount++;
      let done = false;
      return (error, skipped) => {
        if (done) return;
        done = true;
        const failed = error !== undefined && error !== null;
        const r = failed && error instanceof Error ? bm.report(error) : null;
        const text = !failed ? null : r ? r.text : bm.inspect(error);
        bm.call('testEnd', { index, passed: !failed && !skipped, skipped: !!skipped, error: text, at: r && r.at, message: r && r.message });
      };
    }
    function test(name, fn) {
      const end = startTest(name);
      if (typeof fn !== 'function') { end(null, true); return pm; }
      try {
        if (fn.length >= 1) {
          const result = fn(err => end(err));
          if (result && typeof result.then === 'function') result.then(undefined, e => end(e));
        } else {
          const result = fn();
          if (result && typeof result.then === 'function') result.then(() => end(), e => end(e === undefined ? new Error('rejected') : e));
          else end();
        }
      } catch (e) {
        if (e && e.__skipSignal) { end(null, true); throw e; }
        end(e === undefined ? new Error('thrown') : e);
      }
      return pm;
    }
    test.skip = name => { startTest(name)(null, true); return pm; };
    test.index = () => testCount;

    // ---- cookies ----
    const hostCookies = url => bm.call('cookies', { url });
    function currentCookies() {
      let list;
      try { list = hostCookies(requestUrl()); }
      catch (e) { list = input.response ? input.response.cookies : []; }
      // The response's own cookies are the freshest view of this exchange.
      for (const c of input.response ? input.response.cookies : []) if (!list.some(x => x.name === c.name)) list.push(c);
      return new PropertyList(list.map(c => Object.assign({ key: c.name }, c)));
    }
    const jar = () => ({
      get(url, name, cb) { return deliver(attempt(() => { const c = hostCookies(resolve(url)).find(c => c.name === name); return c ? c.value : null; }), cb); },
      getAll(url, options, cb) {
        if (typeof options === 'function') cb = options;
        return deliver(attempt(() => new PropertyList(hostCookies(resolve(url)).map(c => Object.assign({ key: c.name }, c)))), cb);
      },
      set(url, name, value, cb) {
        let cookie;
        if (name && typeof name === 'object') { cookie = name; if (typeof value === 'function') cb = value; }
        else cookie = { name, value: typeof value === 'function' ? '' : value };
        if (typeof value === 'function') cb = value;
        return deliver(attempt(() => {
          let header = str(cookie.name || cookie.key) + '=' + str(cookie.value) + '; Path=' + (cookie.path || '/');
          if (cookie.domain) header += '; Domain=' + cookie.domain;
          if (cookie.expires) header += '; Expires=' + new Date(cookie.expires).toUTCString();
          if (cookie.maxAge !== undefined) header += '; Max-Age=' + cookie.maxAge;
          if (cookie.secure) header += '; Secure';
          if (cookie.httpOnly) header += '; HttpOnly';
          if (cookie.sameSite) header += '; SameSite=' + cookie.sameSite;
          bm.call('setCookie', { url: resolve(url), header });
          return Object.assign({ key: cookie.name }, cookie);
        }), cb);
      },
      unset(url, name, cb) { return deliver(attempt(() => { bm.call('deleteCookie', { url: resolve(url), name: str(name) }); return null; }), cb); },
      clear(url, cb) { return deliver(attempt(() => { bm.call('deleteCookie', { url: resolve(url), name: null }); return null; }), cb); },
    });
    const cookies = {
      get(name) { return currentCookies().get(name); },
      has(name) { return currentCookies().has(name); },
      one(name) { return currentCookies().one(name); },
      toObject() { return currentCookies().toObject(); },
      all() { return currentCookies().all(); },
      count() { return currentCookies().count(); },
      each(fn) { currentCookies().each(fn); },
      jar,
    };

    // ---- execution ----
    const location = input.info.location.slice();
    location.current = location[location.length - 1];
    const setNextRequest = id => { state.next = { value: id === null || id === undefined ? null : String(id) }; };
    const execution = {
      location,
      setNextRequest,
      runRequest: id => hostAsync('runRequest', { target: String(id) }).then(v => new ScriptResponse(v)),
      stopRun() { state.stop = true; },
    };
    if (!isTest) {
      execution.skipRequest = () => {
        state.skip = true;
        const signal = new Error('request skipped');
        signal.__skipSignal = true;
        throw signal;
      };
    }

    function datasets(id) {
      if (!id) throw new Error('pm.datasets: a dataset id or name is required');
      const query = (sql, params) => {
        if (params !== undefined && params !== null && !Array.isArray(params)) return Promise.reject(new Error('pm.datasets: params must be an array'));
        return hostAsync('datasetQuery', { dataset: String(id), sql, params: params || [] }).then(({ columns, rows }) => {
          const records = () => rows.map(row => Object.fromEntries(columns.map((c, i) => [c, row[i]])));
          return {
            columns,
            rows: {
              async *[Symbol.asyncIterator]() { yield* records(); },
              toArray: () => Promise.resolve(records()),
            },
          };
        });
      };
      return {
        executeQuery: (sql, params) => typeof sql === 'string' && sql.trim() ? query(sql, params) : Promise.reject(new Error('pm.datasets: sql is required')),
        executeView(view, params) {
          const name = String(view === undefined || view === null ? '' : view);
          if (!name || name.includes('\0')) return Promise.reject(new Error('pm.datasets: invalid view name'));
          return query('SELECT * FROM "' + name.replace(/"/g, '""') + '"', params);
        },
      };
    }

    const packages = new Map(Object.entries(input.packages));
    const loaded = new Map();
    function pmRequire(name) {
      if (loaded.has(name)) return loaded.get(name).exports;
      if (!packages.has(name)) throw new Error("Cannot find package '" + name + "'");
      const module = { exports: {} };
      loaded.set(name, module);
      try {
        new Function('module', 'exports', 'require', 'pm', packages.get(name))(module, module.exports, bm.require, String(name).includes(':') ? pm : undefined);
      } catch (e) { loaded.delete(name); throw e; }
      return module.exports;
    }

    const pm = {
      info: {
        eventName: input.phase, iteration: info.iteration, iterationCount: info.iterationCount,
        requestName: info.requestName, requestId: info.requestId,
      },
      variables,
      environment: scopes.environment,
      collectionVariables: scopes.collection,
      globals: scopes.globals,
      iterationData: scopes.data,
      request,
      response,
      cookies,
      execution,
      test,
      expect,
      require: pmRequire,
      setNextRequest,
      sendRequest(req, callback) {
        const work = attempt(() => requestToModel(req, resolve)).then(model => hostAsync('send', { request: model })).then(v => new ScriptResponse(v));
        return deliver(work, callback);
      },
      visualizer: {
        set(template, data, options) {
          if (typeof template !== 'string') throw new Error('pm.visualizer.set: template must be a string');
          state.visualizer = { template, data: JSON.parse(JSON.stringify(data === undefined ? {} : data)), options: options || {} };
        },
        clear() { state.visualizer = null; },
      },
      vault: {
        get: key => attempt(() => { const v = bm.call('vaultGet', { key: str(key) }).value; return v === null ? undefined : v; }),
        set: (key, value) => attempt(() => { bm.call('vaultSet', { key: str(key), value: str(value) }); }),
        unset: key => attempt(() => { bm.call('vaultSet', { key: str(key), value: null }); }),
      },
      datasets,
      processEnv,
      message: response && { data: response.text(), text: () => response.text(), json: () => response.json() },
    };
    Object.defineProperty(globalThis, 'pm', { value: pm, writable: true, configurable: true, enumerable: true });

    const legacy = installLegacy({ input, scopes, request, response, setNextRequest, info });

    const plain = v => v === undefined ? 'undefined' : v === null ? 'null' : str(v);
    bm.finish = function () {
      const out = { scopes: {}, request: null, legacyTests: [], next: state.next, skip: state.skip, stop: state.stop, visualizer: state.visualizer, error: bm.failure, errorAt: bm.failureAt };
      for (const name of Object.keys(scopes)) out.scopes[name] = Array.from(scopes[name]._map, ([k, v]) => [k, plain(v)]);
      try { out.request = request._export(); }
      catch (e) { out.error = out.error || bm.describeError(e); }
      if (legacy.tests && typeof legacy.tests === 'object') out.legacyTests = Object.keys(legacy.tests).map(k => [k, !!legacy.tests[k]]);
      return JSON.stringify(out);
    };
  };

  // ---- the deprecated pre-`pm` interface ----
  function installLegacy({ input, scopes, request, response, setNextRequest, info }) {
    const box = { tests: {} };
    const set = (name, value) => Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: true });
    Object.defineProperty(globalThis, 'tests', { configurable: true, get: () => box.tests, set: v => { box.tests = v; } });
    const lazy = (name, make) => {
      let value, made = false;
      Object.defineProperty(globalThis, name, {
        configurable: true,
        get() { if (!made) { value = make(); made = true; } return value; },
        set(v) { value = v; made = true; },
      });
    };
    lazy('_', () => bm.require('lodash'));
    lazy('CryptoJS', () => bm.require('crypto-js'));
    lazy('tv4', () => bm.require('tv4'));
    lazy('xml2Json', () => bm.require('xml2js').xml2Json);
    lazy('cheerio', () => bm.require('cheerio'));
    lazy('Backbone', () => bm.require('backbone'));

    const env = scopes.environment, glob = scopes.globals;
    set('postman', {
      setEnvironmentVariable: (k, v) => env.set(k, v),
      getEnvironmentVariable: k => env.get(k),
      clearEnvironmentVariable: k => env.unset(k),
      clearEnvironmentVariables: () => env.clear(),
      setGlobalVariable: (k, v) => glob.set(k, v),
      getGlobalVariable: k => glob.get(k),
      clearGlobalVariable: k => glob.unset(k),
      clearGlobalVariables: () => glob.clear(),
      setNextRequest,
      getResponseHeader: name => response && response.headers.get(name),
      getResponseCookie: name => response && response.cookies.one(name),
    });
    set('environment', env.toObject());
    set('globals', glob.toObject());
    set('data', scopes.data.toObject());
    set('iteration', info.iteration);
    lazy('request', () => ({
      id: request.id, name: request.name, method: request.method, url: request.url.toString(), headers: request.headers.toObject(),
      data: !request.body ? {} : request.body.mode === 'raw' ? request.body.raw : request.body.mode === 'urlencoded' ? request.body.urlencoded.toObject()
        : request.body.mode === 'formdata' ? request.body.formdata.toObject() : {},
    }));
    if (response) {
      if (input.response.size <= 50 * 1024 * 1024) set('responseBody', response.text());
      set('responseCode', { code: response.code, name: response.status, detail: response.status });
      set('responseHeaders', response.headers.toObject());
      set('responseTime', response.responseTime);
    }
    return box;
  }

  bm.run = function (main) {
    main().then(() => {}, bm.fail);
  };
})();
