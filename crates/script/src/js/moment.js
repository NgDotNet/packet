// The commonly used part of moment: parsing, formatting, arithmetic and comparison.
__bm.define('moment', function (module) {
  'use strict';
  const MONTHS = 'January February March April May June July August September October November December'.split(' ');
  const DAYS = 'Sunday Monday Tuesday Wednesday Thursday Friday Saturday'.split(' ');
  const UNITS = {
    y: 'year', year: 'year', years: 'year', Q: 'quarter', quarter: 'quarter', quarters: 'quarter', M: 'month', month: 'month', months: 'month',
    w: 'week', week: 'week', weeks: 'week', isoWeek: 'isoWeek', d: 'day', day: 'day', days: 'day', D: 'date', date: 'date', dates: 'date',
    h: 'hour', hour: 'hour', hours: 'hour', m: 'minute', minute: 'minute', minutes: 'minute',
    s: 'second', second: 'second', seconds: 'second', ms: 'millisecond', millisecond: 'millisecond', milliseconds: 'millisecond',
  };
  const unit = u => UNITS[u] || UNITS[String(u).toLowerCase()];
  const FIXED = { week: 6048e5, day: 864e5, hour: 36e5, minute: 6e4, second: 1e3, millisecond: 1 };
  const FIELD = { year: 'FullYear', month: 'Month', date: 'Date', hour: 'Hours', minute: 'Minutes', second: 'Seconds', millisecond: 'Milliseconds' };
  const pad = (n, w = 2) => (n < 0 ? '-' : '') + String(Math.abs(n)).padStart(w, '0');
  const ordinal = n => n + (n % 100 >= 11 && n % 100 <= 13 ? 'th' : ['th', 'st', 'nd', 'rd'][n % 10] || 'th');
  const TOKENS = /\[([^\]]*)\]|YYYY|YY|Qo|Q|MMMM|MMM|MM|Mo|M|DDDD|DDD|DD|Do|D|dddd|ddd|dd|do|d|HH|H|hh|h|kk|k|mm|m|ss|s|SSS|SS|S|A|a|ZZ|Z|X|x|WW|W|ww|w|GGGG|gggg|E/g;

  class Moment {
    constructor(time, offset) {
      this._t = time;
      this._offset = offset; // minutes east of UTC, or null for local time
    }
    _off() { return this._offset === null ? -new Date(this._t).getTimezoneOffset() : this._offset; }
    // All calendar maths happens on a Date shifted so that its UTC fields are the wall clock.
    _wall() { return new Date(this._t + this._off() * 6e4); }
    _setWall(d) {
      const t = d.getTime();
      if (this._offset !== null) this._t = t - this._offset * 6e4;
      else this._t = t + new Date(t + new Date(t).getTimezoneOffset() * 6e4).getTimezoneOffset() * 6e4;
      return this;
    }
    isValid() { return !Number.isNaN(this._t); }
    valueOf() { return this._t; }
    unix() { return Math.floor(this._t / 1000); }
    toDate() { return new Date(this._t); }
    toISOString() { return this.isValid() ? new Date(this._t).toISOString() : null; }
    toJSON() { return this.toISOString(); }
    toString() { return this.format('ddd MMM DD YYYY HH:mm:ss [GMT]ZZ'); }
    clone() { return new Moment(this._t, this._offset); }
    utc() { this._offset = 0; return this; }
    local() { this._offset = null; return this; }
    utcOffset(v) {
      if (v === undefined) return this._off();
      if (typeof v === 'string') { const m = /([+-])(\d\d):?(\d\d)/.exec(v); v = m ? (m[1] === '-' ? -1 : 1) * (+m[2] * 60 + +m[3]) : 0; }
      this._offset = Math.abs(v) < 16 ? v * 60 : v;
      return this;
    }
    format(spec) {
      if (!this.isValid()) return 'Invalid date';
      const d = this._wall(), off = this._off();
      const y = d.getUTCFullYear(), M = d.getUTCMonth(), D = d.getUTCDate(), dow = d.getUTCDay();
      const H = d.getUTCHours(), m = d.getUTCMinutes(), s = d.getUTCSeconds(), ms = d.getUTCMilliseconds();
      const doy = Math.floor((Date.UTC(y, M, D) - Date.UTC(y, 0, 1)) / 864e5) + 1;
      const thursday = new Date(Date.UTC(y, M, D - ((dow + 6) % 7) + 3));
      const isoYear = thursday.getUTCFullYear();
      const isoWeek = 1 + Math.floor((thursday - Date.UTC(isoYear, 0, 1)) / 6048e5);
      const week = Math.floor((doy - 1 + new Date(Date.UTC(y, 0, 1)).getUTCDay()) / 7) + 1;
      const zone = sep => (off < 0 ? '-' : '+') + pad(Math.floor(Math.abs(off) / 60)) + sep + pad(Math.abs(off) % 60);
      const table = {
        YYYY: () => pad(y, 4), YY: () => pad(y % 100), Q: () => Math.floor(M / 3) + 1, Qo: () => ordinal(Math.floor(M / 3) + 1),
        MMMM: () => MONTHS[M], MMM: () => MONTHS[M].slice(0, 3), MM: () => pad(M + 1), Mo: () => ordinal(M + 1), M: () => M + 1,
        DDDD: () => pad(doy, 3), DDD: () => doy, DD: () => pad(D), Do: () => ordinal(D), D: () => D,
        dddd: () => DAYS[dow], ddd: () => DAYS[dow].slice(0, 3), dd: () => DAYS[dow].slice(0, 2), do: () => ordinal(dow), d: () => dow, E: () => dow || 7,
        HH: () => pad(H), H: () => H, hh: () => pad(H % 12 || 12), h: () => H % 12 || 12, kk: () => pad(H || 24), k: () => H || 24,
        mm: () => pad(m), m: () => m, ss: () => pad(s), s: () => s, SSS: () => pad(ms, 3), SS: () => pad(Math.floor(ms / 10)), S: () => Math.floor(ms / 100),
        A: () => H < 12 ? 'AM' : 'PM', a: () => H < 12 ? 'am' : 'pm', Z: () => zone(':'), ZZ: () => zone(''),
        X: () => Math.floor(this._t / 1000), x: () => this._t, WW: () => pad(isoWeek), W: () => isoWeek, ww: () => pad(week), w: () => week,
        GGGG: () => isoYear, gggg: () => y,
      };
      const fmt = spec || (this._offset === 0 ? 'YYYY-MM-DDTHH:mm:ss[Z]' : 'YYYY-MM-DDTHH:mm:ssZ');
      return fmt.replace(TOKENS, (token, literal) => literal !== undefined ? literal : String(table[token]()));
    }
    _shift(sign, amount, u) {
      if (amount && typeof amount === 'object') { for (const k of Object.keys(amount)) this._shift(sign, amount[k], k); return this; }
      if (typeof amount === 'string' && typeof u === 'number') { const t = amount; amount = u; u = t; }
      const name = unit(u || 'ms');
      const n = sign * Number(amount);
      if (FIXED[name] && name !== 'day' && name !== 'week') { this._t += n * FIXED[name]; return this; }
      const d = this._wall();
      if (name === 'day' || name === 'date' || name === 'week') d.setUTCDate(d.getUTCDate() + Math.round(n * (name === 'week' ? 7 : 1)));
      else {
        const months = Math.round(n * (name === 'year' ? 12 : name === 'quarter' ? 3 : 1));
        const day = d.getUTCDate();
        d.setUTCDate(1);
        d.setUTCMonth(d.getUTCMonth() + months);
        d.setUTCDate(Math.min(day, new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 0)).getUTCDate()));
      }
      return this._setWall(d);
    }
    add(amount, u) { return this._shift(1, amount, u); }
    subtract(amount, u) { return this._shift(-1, amount, u); }
    startOf(u) {
      const name = unit(u), d = this._wall();
      if (name === 'year') d.setUTCMonth(0, 1);
      if (name === 'quarter') d.setUTCMonth(Math.floor(d.getUTCMonth() / 3) * 3, 1);
      if (name === 'month') d.setUTCDate(1);
      if (name === 'week') d.setUTCDate(d.getUTCDate() - d.getUTCDay());
      if (name === 'isoWeek') d.setUTCDate(d.getUTCDate() - (d.getUTCDay() + 6) % 7);
      if (['year', 'quarter', 'month', 'week', 'isoWeek', 'day', 'date'].includes(name)) d.setUTCHours(0, 0, 0, 0);
      else if (name === 'hour') d.setUTCMinutes(0, 0, 0);
      else if (name === 'minute') d.setUTCSeconds(0, 0);
      else if (name === 'second') d.setUTCMilliseconds(0);
      return this._setWall(d);
    }
    endOf(u) {
      const name = unit(u);
      return this.startOf(u).add(1, name === 'isoWeek' ? 'week' : name === 'date' ? 'day' : name).subtract(1, 'ms');
    }
    diff(other, u, precise) {
      const o = toMoment(other), name = u ? unit(u) : 'millisecond';
      let out;
      if (name === 'month' || name === 'year' || name === 'quarter') {
        const a = this._wall(), b = o.clone();
        b._offset = this._offset;
        const bw = b._wall();
        let months = (a.getUTCFullYear() - bw.getUTCFullYear()) * 12 + a.getUTCMonth() - bw.getUTCMonth();
        const anchor = b.clone().add(months, 'month')._t;
        const next = b.clone().add(months + (this._t < anchor ? -1 : 1), 'month')._t;
        months += (this._t - anchor) / Math.abs(next - anchor || 1);
        out = months / (name === 'year' ? 12 : name === 'quarter' ? 3 : 1);
      } else {
        const zone = name === 'day' || name === 'week' ? (this._off() - o._off()) * 6e4 : 0;
        out = (this._t - o._t + zone) / FIXED[name === 'date' ? 'day' : name];
      }
      return precise ? out : Math.trunc(out) || 0;
    }
    _cmp(other, u) {
      const o = toMoment(other);
      if (!u || unit(u) === 'millisecond') return Math.sign(this._t - o._t);
      const a = this.clone().startOf(u)._t, b = this.clone().endOf(u)._t;
      return o._t < a ? 1 : o._t > b ? -1 : 0;
    }
    isBefore(o, u) { return this._cmp(o, u) < 0; }
    isAfter(o, u) { return this._cmp(o, u) > 0; }
    isSame(o, u) { return this._cmp(o, u) === 0; }
    isSameOrBefore(o, u) { return this._cmp(o, u) <= 0; }
    isSameOrAfter(o, u) { return this._cmp(o, u) >= 0; }
    isBetween(a, b, u, inclusivity = '()') {
      const lo = this._cmp(a, u), hi = this._cmp(b, u);
      return (inclusivity[0] === '[' ? lo >= 0 : lo > 0) && (inclusivity[1] === ']' ? hi <= 0 : hi < 0);
    }
    get(u) {
      const name = unit(u);
      if (name === 'day') return this._wall().getUTCDay();
      return this._wall()['getUTC' + FIELD[name]]();
    }
    set(u, v) {
      if (u && typeof u === 'object') { for (const k of Object.keys(u)) this.set(k, u[k]); return this; }
      const name = unit(u), d = this._wall();
      if (name === 'day') d.setUTCDate(d.getUTCDate() + v - d.getUTCDay());
      else d['setUTC' + FIELD[name]](v);
      return this._setWall(d);
    }
    daysInMonth() { const d = this._wall(); return new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 0)).getUTCDate(); }
    dayOfYear() { return +this.format('DDD'); }
    isoWeekday() { return +this.format('E'); }
    week() { return +this.format('w'); }
    isoWeek() { return +this.format('W'); }
    quarter() { return +this.format('Q'); }
    isLeapYear() { const y = this.year(); return y % 4 === 0 && y % 100 !== 0 || y % 400 === 0; }
    fromNow(noSuffix) { return humanize(this._t - Date.now(), noSuffix); }
    from(other, noSuffix) { return humanize(this._t - toMoment(other)._t, noSuffix); }
  }
  for (const [names, u] of [['year years', 'year'], ['month months', 'month'], ['date dates', 'date'], ['day days', 'day'], ['hour hours', 'hour'], ['minute minutes', 'minute'], ['second seconds', 'second'], ['millisecond milliseconds', 'millisecond']]) {
    for (const n of names.split(' ')) Moment.prototype[n] = function (v) { return v === undefined ? this.get(u) : this.set(u, v); };
  }

  function humanize(ms, noSuffix) {
    const s = Math.abs(ms) / 1000, m = s / 60, h = m / 60, d = h / 24;
    const text = s < 45 ? 'a few seconds' : s < 90 ? 'a minute' : m < 45 ? Math.round(m) + ' minutes' : m < 90 ? 'an hour'
      : h < 22 ? Math.round(h) + ' hours' : h < 36 ? 'a day' : d < 26 ? Math.round(d) + ' days' : d < 46 ? 'a month'
        : d < 320 ? Math.round(d / 30.44) + ' months' : d < 548 ? 'a year' : Math.round(d / 365.25) + ' years';
    return noSuffix ? text : ms > 0 ? 'in ' + text : text + ' ago';
  }

  function parseWithFormat(input, format, utc) {
    const parts = { y: new Date().getFullYear(), M: 0, D: 1, H: 0, m: 0, s: 0, ms: 0 };
    let rest = String(input), pm = null, offset = null, epoch = null, sawYear = false, sawDate = false;
    const take = re => { const m = re.exec(rest); if (!m) return null; rest = rest.slice(m.index + m[0].length); return m[0]; };
    for (const match of format.matchAll(TOKENS)) {
      const token = match[0];
      if (match[1] !== undefined) { rest = rest.replace(match[1], ''); continue; }
      let v;
      if (token === 'YYYY') { v = take(/\d{1,4}/); parts.y = +v; sawYear = true; }
      else if (token === 'YY') { v = take(/\d{2}/); parts.y = +v + (+v > 68 ? 1900 : 2000); sawYear = true; }
      else if (token === 'MMMM' || token === 'MMM') { v = take(/[A-Za-z]+/); const i = MONTHS.findIndex(n => v && n.toLowerCase().startsWith(v.toLowerCase().slice(0, 3))); if (i < 0) v = null; parts.M = i; sawDate = true; }
      else if (token[0] === 'M') { v = take(/\d{1,2}/); parts.M = +v - 1; sawDate = true; }
      else if (token[0] === 'D') { v = take(/\d{1,2}/); parts.D = +v; sawDate = true; if (token === 'Do') take(/^(st|nd|rd|th)/i); }
      else if (token[0] === 'd') v = take(/[A-Za-z]+|\d/);
      else if (token[0] === 'H' || token[0] === 'h' || token[0] === 'k') { v = take(/\d{1,2}/); parts.H = +v; }
      else if (token[0] === 'm') { v = take(/\d{1,2}/); parts.m = +v; }
      else if (token[0] === 's') { v = take(/\d{1,2}/); parts.s = +v; }
      else if (token[0] === 'S') { v = take(/\d+/); parts.ms = +String(v).padEnd(3, '0').slice(0, 3); }
      else if (token[0] === 'A' || token === 'a') { v = take(/[ap]\.?m?\.?/i); pm = v && v[0].toLowerCase() === 'p'; }
      else if (token[0] === 'Z') { v = take(/Z|[+-]\d\d:?\d\d/); if (v) offset = v === 'Z' ? 0 : (v[0] === '-' ? -1 : 1) * (+v.slice(1, 3) * 60 + +v.slice(-2)); }
      else if (token === 'X') { v = take(/-?\d+(\.\d+)?/); epoch = +v * 1000; }
      else if (token === 'x') { v = take(/-?\d+/); epoch = +v; }
      else continue;
      if (v === null) return new Moment(NaN, utc ? 0 : null);
    }
    if (epoch !== null) return new Moment(epoch, utc ? 0 : null);
    if (pm !== null) parts.H = parts.H % 12 + (pm ? 12 : 0);
    if (!sawYear && !sawDate) { const n = new Date(); parts.M = n.getMonth(); parts.D = n.getDate(); }
    const wall = new Date(Date.UTC(2000, 0, 1, parts.H, parts.m, parts.s, parts.ms));
    wall.setUTCFullYear(parts.y, parts.M, parts.D);
    if (wall.getUTCMonth() !== parts.M || wall.getUTCDate() !== parts.D) return new Moment(NaN, utc ? 0 : null);
    if (offset !== null) return new Moment(wall.getTime() - offset * 6e4, utc ? 0 : null);
    return new Moment(0, utc ? 0 : null)._setWall(wall);
  }

  function parse(input, format, utc) {
    const zone = utc ? 0 : null;
    if (input instanceof Moment) return utc ? input.clone().utc() : input.clone();
    if (typeof format === 'string') return parseWithFormat(input, format, utc);
    if (Array.isArray(format)) return format.map(f => parseWithFormat(input, f, utc)).find(m => m.isValid()) || new Moment(NaN, zone);
    if (input === undefined) return new Moment(Date.now(), zone);
    if (input === null) return new Moment(NaN, zone);
    if (typeof input === 'number') return new Moment(input, zone);
    if (input instanceof Date) return new Moment(input.getTime(), zone);
    if (Array.isArray(input)) {
      const [y, M = 0, D = 1, H = 0, m = 0, s = 0, ms = 0] = input;
      return new Moment(0, zone)._setWall(new Date(Date.UTC(y, M, D, H, m, s, ms)));
    }
    const text = String(input).trim();
    const iso = /^(\d{4})-?(\d\d)-?(\d\d)(?:[T ](\d\d)(?::?(\d\d)(?::?(\d\d)(?:[.,](\d+))?)?)?)?\s*(Z|[+-]\d\d(?::?\d\d)?)?$/i.exec(text);
    if (iso) {
      const wall = new Date(Date.UTC(+iso[1], +iso[2] - 1, +iso[3], +(iso[4] || 0), +(iso[5] || 0), +(iso[6] || 0), +(iso[7] || '0').padEnd(3, '0').slice(0, 3)));
      if (!iso[8]) return new Moment(0, zone)._setWall(wall);
      const z = iso[8].replace(':', '');
      const off = /z/i.test(z) ? 0 : (z[0] === '-' ? -1 : 1) * (+z.slice(1, 3) * 60 + +(z.slice(3, 5) || 0));
      return new Moment(wall.getTime() - off * 6e4, zone);
    }
    return new Moment(Date.parse(text), zone);
  }

  const toMoment = v => v instanceof Moment ? v : parse(v);
  const moment = (input, format) => parse(input, format, false);
  moment.utc = (input, format) => parse(input, format, true);
  moment.unix = seconds => new Moment(seconds * 1000, null);
  moment.isMoment = v => v instanceof Moment;
  moment.parseZone = input => {
    const m = /(Z|[+-]\d\d:?\d\d)$/.exec(String(input));
    return parse(input).utcOffset(!m || m[1] === 'Z' ? 0 : m[1]);
  };
  moment.min = (...a) => a.flat().reduce((x, y) => toMoment(y)._t < x._t ? toMoment(y) : x, toMoment(a.flat()[0]));
  moment.max = (...a) => a.flat().reduce((x, y) => toMoment(y)._t > x._t ? toMoment(y) : x, toMoment(a.flat()[0]));
  moment.ISO_8601 = undefined;
  moment.fn = Moment.prototype;
  module.exports = moment;
});
