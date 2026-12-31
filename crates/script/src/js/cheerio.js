// A small cheerio: tolerant HTML parsing, simple CSS selectors and read access.
__bm.define('cheerio', function (module) {
  'use strict';
  const VOID = new Set('area base br col embed hr img input link meta source track wbr param keygen'.split(' '));
  const RAW = new Set(['script', 'style', 'textarea', 'title']);
  // Opening one of these closes an open element of the listed kinds.
  const CLOSES = { li: ['li'], p: ['p'], tr: ['tr', 'td', 'th'], td: ['td', 'th'], th: ['td', 'th'], option: ['option'], dt: ['dt', 'dd'], dd: ['dt', 'dd'] };
  const BOUNDARY = new Set(['ul', 'ol', 'table', 'select', 'dl', 'div', 'body']);
  const MAX_DEPTH = 256;
  const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0', copy: '\u00a9', reg: '\u00ae', hellip: '\u2026', mdash: '\u2014', ndash: '\u2013', euro: '\u20ac' };
  const decode = s => s.replace(/&(#x?[0-9a-fA-F]+|[a-zA-Z]+);/g, (all, e) => {
    if (e[0] !== '#') return Object.prototype.hasOwnProperty.call(ENTITIES, e) ? ENTITIES[e] : all;
    const code = e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
    return code <= 0x10ffff ? String.fromCodePoint(code) : all;
  });
  const escapeText = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

  function parse(html) {
    html = String(html);
    const root = { type: 'root', name: '', attribs: {}, children: [], parent: null };
    const stack = [root];
    const add = node => { const parent = stack[stack.length - 1]; node.parent = parent; parent.children.push(node); return node; };
    const text = (data, raw) => { if (data) add({ type: 'text', data: raw ? data : decode(data) }); };
    const tag = /<(\/?)([A-Za-z][^\s/>]*)/y;
    const attr = /[\s/]*(?:(>)|([^\s/>=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?)/y;
    let at = 0, textFrom = 0;
    while (at < html.length) {
      const open = html.indexOf('<', at);
      if (open < 0) break;
      if (html.startsWith('<!', open) || html.startsWith('<?', open)) {
        text(html.slice(textFrom, open));
        const end = html.startsWith('<!--', open) ? html.indexOf('-->', open + 4) : html.indexOf('>', open);
        at = textFrom = end < 0 ? html.length : end + (html.startsWith('<!--', open) ? 3 : 1);
        continue;
      }
      tag.lastIndex = open;
      const m = tag.exec(html);
      if (!m) { at = open + 1; continue; }
      text(html.slice(textFrom, open));
      const name = m[2].toLowerCase();
      let pos = tag.lastIndex;
      const attribs = {};
      for (;;) {
        attr.lastIndex = pos;
        const a = attr.exec(html);
        if (!a) { const end = html.indexOf('>', pos); pos = end < 0 ? html.length : end + 1; break; }
        pos = attr.lastIndex;
        if (a[1]) break;
        const key = a[2].toLowerCase();
        if (!Object.prototype.hasOwnProperty.call(attribs, key) && key !== '__proto__') {
          attribs[key] = decode(a[3] !== undefined ? a[3] : a[4] !== undefined ? a[4] : a[5] !== undefined ? a[5] : '');
        }
      }
      at = textFrom = pos;
      if (m[1]) {
        for (let i = stack.length - 1; i > 0; i--) if (stack[i].name === name) { stack.length = i; break; }
        continue;
      }
      if (CLOSES[name]) {
        for (let i = stack.length - 1; i > 0 && !BOUNDARY.has(stack[i].name); i--) if (CLOSES[name].includes(stack[i].name)) stack.length = i;
      }
      const node = add({ type: 'tag', name, attribs, children: [] });
      if (RAW.has(name)) {
        const close = new RegExp('</' + name.replace(/[^a-z0-9]/g, '') + '[\\s/>]', 'ig');
        close.lastIndex = pos;
        const found = close.exec(html);
        const end = found ? found.index : html.length;
        stack.push(node);
        text(html.slice(pos, end), name === 'script' || name === 'style');
        stack.pop();
        const gt = html.indexOf('>', end);
        at = textFrom = gt < 0 ? html.length : gt + 1;
      } else if (!VOID.has(name) && stack.length < MAX_DEPTH) stack.push(node);
    }
    text(html.slice(textFrom));
    return root;
  }

  // ---- selectors ----
  const PART = /(\*)|([A-Za-z][\w-]*)|#([\w-]+)|\.([\w-]+)|\[\s*([\w:-]+)\s*(?:([~|^$*]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\]\s]+))\s*)?\]|\s*([>,])\s*|(\s+)/y;
  function compile(selector) {
    const source = String(selector).trim();
    const groups = [[]];
    let current = null, child = false, at = 0;
    const push = () => { if (current) { groups[groups.length - 1].push(current); current = null; } };
    while (at < source.length) {
      PART.lastIndex = at;
      const m = PART.exec(source);
      if (!m) throw new Error('cheerio: unsupported selector "' + selector + '"');
      at = PART.lastIndex;
      if (m[10] === ',') { push(); groups.push([]); continue; }
      if (m[10] === '>') { push(); child = true; continue; }
      if (m[11]) { push(); continue; }
      if (!current) { current = { child, tests: [] }; child = false; }
      const tests = current.tests;
      if (m[2]) { const name = m[2].toLowerCase(); tests.push(n => n.name === name); }
      else if (m[3]) { const id = m[3]; tests.push(n => n.attribs.id === id); }
      else if (m[4]) { const cls = m[4]; tests.push(n => (n.attribs.class || '').split(/\s+/).includes(cls)); }
      else if (m[5]) {
        const key = m[5].toLowerCase(), op = m[6], want = m[7] !== undefined ? m[7] : m[8] !== undefined ? m[8] : m[9];
        tests.push(n => {
          if (!Object.prototype.hasOwnProperty.call(n.attribs, key)) return false;
          const v = n.attribs[key];
          if (!op) return true;
          if (op === '=') return v === want;
          if (op === '^=') return want !== '' && v.startsWith(want);
          if (op === '$=') return want !== '' && v.endsWith(want);
          if (op === '*=') return want !== '' && v.includes(want);
          if (op === '~=') return v.split(/\s+/).includes(want);
          return v === want || v.startsWith(want + '-');
        });
      }
    }
    push();
    if (groups.some(g => !g.length)) throw new Error('cheerio: unsupported selector "' + selector + '"');
    return groups;
  }
  const matchesAt = (node, steps, i) => {
    if (!node || node.type !== 'tag' || !steps[i].tests.every(t => t(node))) return false;
    if (i === 0) return true;
    if (steps[i].child) return matchesAt(node.parent, steps, i - 1);
    for (let p = node.parent; p; p = p.parent) if (matchesAt(p, steps, i - 1)) return true;
    return false;
  };
  const matches = (node, groups) => groups.some(steps => matchesAt(node, steps, steps.length - 1));
  function descendants(node, out) {
    for (const c of node.children || []) if (c.type === 'tag') { out.push(c); descendants(c, out); }
    return out;
  }

  const textOf = n => n.type === 'text' ? n.data : n.children.map(textOf).join('');
  function serialize(n) {
    if (n.type === 'text') return n.parent && (n.parent.name === 'script' || n.parent.name === 'style') ? n.data : escapeText(n.data);
    const inner = n.children.map(serialize).join('');
    if (n.type === 'root') return inner;
    const attrs = Object.entries(n.attribs).map(([k, v]) => ' ' + k + '="' + escapeText(v).replace(/"/g, '&quot;') + '"').join('');
    return '<' + n.name + attrs + '>' + (VOID.has(n.name) ? '' : inner + '</' + n.name + '>');
  }

  function load(html) {
    const root = parse(html);
    class Selection {
      constructor(nodes) {
        const unique = Array.from(new Set(nodes));
        unique.forEach((n, i) => { this[i] = n; });
        this.length = unique.length;
      }
      toArray() { return Array.from({ length: this.length }, (_, i) => this[i]); }
      [Symbol.iterator]() { return this.toArray()[Symbol.iterator](); }
      get(i) { return i === undefined ? this.toArray() : this[i < 0 ? this.length + i : i]; }
      find(selector) {
        const groups = compile(selector);
        return new Selection(this.toArray().flatMap(n => descendants(n, []).filter(d => matches(d, groups))));
      }
      filter(test) {
        if (typeof test === 'function') return new Selection(this.toArray().filter((n, i) => test.call(n, i, n)));
        const groups = compile(test);
        return new Selection(this.toArray().filter(n => matches(n, groups)));
      }
      each(fn) {
        for (let i = 0; i < this.length; i++) if (fn.call(this[i], i, this[i]) === false) break;
        return this;
      }
      map(fn) {
        const out = this.toArray().map((n, i) => fn.call(n, i, n)).filter(v => v !== null && v !== undefined).flat();
        return { length: out.length, get: i => i === undefined ? out : out[i], toArray: () => out };
      }
      eq(i) { const n = this.get(i); return new Selection(n ? [n] : []); }
      first() { return this.eq(0); }
      last() { return this.eq(-1); }
      parent() { return new Selection(this.toArray().map(n => n.parent).filter(p => p && p.type === 'tag')); }
      children(selector) {
        const all = new Selection(this.toArray().flatMap(n => n.children.filter(c => c.type === 'tag')));
        return selector ? all.filter(selector) : all;
      }
      text() { return this.toArray().map(textOf).join(''); }
      html() { return this.length ? this[0].children.map(serialize).join('') : null; }
      attr(name) {
        if (!this.length) return undefined;
        return name === undefined ? Object.assign({}, this[0].attribs) : this[0].attribs[String(name).toLowerCase()];
      }
      val() { return this.length && this[0].name === 'textarea' ? this.text() : this.attr('value'); }
      hasClass(cls) { return this.toArray().some(n => (n.attribs.class || '').split(/\s+/).includes(cls)); }
    }
    const $ = function (selector, context) {
      if (selector instanceof Selection) return selector;
      if (selector && typeof selector === 'object') return new Selection(Array.isArray(selector) ? selector : [selector]);
      if (selector === undefined || selector === null || selector === '') return new Selection([]);
      if (context !== undefined) return $(context).find(selector);
      return new Selection([root]).find(selector);
    };
    $.html = node => node === undefined ? serialize(root) : $(node).toArray().map(serialize).join('');
    $.text = () => textOf(root);
    $.root = () => new Selection([root]);
    return $;
  }
  module.exports = { load };
});
