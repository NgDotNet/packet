// The subset of the crypto-js API that API scripts use; the primitives run natively.
__bm.define('crypto-js', function (module) {
  'use strict';
  const bm = __bm;
  const { utf8Encode, utf8Decode, toBase64, fromBase64, toHex, fromHex, latin1Encode, latin1Decode } = bm.enc;

  class WordArray {
    constructor(words, sigBytes) {
      this.words = words || [];
      this.sigBytes = sigBytes === undefined ? this.words.length * 4 : sigBytes;
    }
    static create(words, sigBytes) { return new WordArray(words, sigBytes); }
    static random(n) { return fromBytes(fromHex(bm.call('random', { n }))); }
    toString(encoder) { return (encoder || Hex).stringify(this); }
    concat(other) {
      const joined = fromBytes([...toBytes(this), ...toBytes(other)]);
      this.words = joined.words;
      this.sigBytes = joined.sigBytes;
      return this;
    }
    clone() { return new WordArray(this.words.slice(), this.sigBytes); }
    clamp() { this.words.length = Math.ceil(this.sigBytes / 4); }
  }
  function fromBytes(bytes) {
    const words = [];
    for (let i = 0; i < bytes.length; i++) words[i >>> 2] |= bytes[i] << (24 - (i % 4) * 8);
    return new WordArray(words, bytes.length);
  }
  function toBytes(wa) {
    const out = new Uint8Array(wa.sigBytes);
    for (let i = 0; i < wa.sigBytes; i++) out[i] = wa.words[i >>> 2] >>> (24 - (i % 4) * 8) & 255;
    return out;
  }
  const encoder = (stringify, parse) => ({ stringify: wa => stringify(toBytes(wa)), parse: s => fromBytes(parse(s)) });
  const Hex = encoder(toHex, fromHex);
  const Base64 = encoder(b => toBase64(b), fromBase64);
  const Base64url = encoder(b => toBase64(b, true), fromBase64);
  const Latin1 = encoder(latin1Decode, latin1Encode);
  const Utf8 = encoder(b => {
    const s = utf8Decode(b);
    // crypto-js callers rely on an exception when a wrong key yields garbage.
    if (s.includes('\uFFFD') && toHex(utf8Encode(s)) !== toHex(b)) throw new Error('Malformed UTF-8 data');
    return s;
  }, utf8Encode);

  const bytesOf = v => v instanceof WordArray ? toBytes(v) : v instanceof Uint8Array ? v : utf8Encode(v);
  const hexOf = v => toHex(bytesOf(v));
  const fromNative = hex => fromBytes(fromHex(hex));
  const C = { lib: { WordArray }, enc: { Hex, Base64, Base64url, Latin1, Utf8 }, mode: { CBC: { name: 'cbc' }, ECB: { name: 'ecb' } }, pad: { Pkcs7: { name: 'pkcs7' }, NoPadding: { name: 'none' }, ZeroPadding: { name: 'zero' } }, algo: {} };
  for (const alg of ['MD5', 'SHA1', 'SHA224', 'SHA256', 'SHA384', 'SHA512']) {
    C[alg] = message => fromNative(bm.call('hash', { alg, data: hexOf(message) }));
    C['Hmac' + alg] = (message, key) => fromNative(bm.call('hmac', { alg, key: hexOf(key), data: hexOf(message) }));
    C.algo[alg] = { name: alg };
    const incremental = make => {
      let chunks = [];
      const self = {
        update(part) { chunks.push(...bytesOf(part)); return self; },
        finalize(part) { if (part !== undefined) self.update(part); const out = make(Uint8Array.from(chunks)); chunks = []; return out; },
        reset() { chunks = []; return self; },
      };
      return self;
    };
    C.algo[alg].create = () => incremental(data => C[alg](data));
  }
  C.RIPEMD160 = message => fromNative(bm.call('hash', { alg: 'RIPEMD160', data: hexOf(message) }));
  // crypto-js "SHA3" is the original Keccak padding, 512 bits by default.
  C.SHA3 = (message, cfg = {}) => fromNative(bm.call('hash', { alg: 'KECCAK' + (cfg.outputLength || 512), data: hexOf(message) }));
  C.algo.HMAC = {
    create(algo, key) {
      let chunks = [];
      const self = {
        update(part) { chunks.push(...bytesOf(part)); return self; },
        finalize(part) { if (part !== undefined) self.update(part); const out = C['Hmac' + algo.name](Uint8Array.from(chunks), key); chunks = []; return out; },
        reset() { chunks = []; return self; },
      };
      return self;
    },
  };
  C.PBKDF2 = function (password, salt, cfg = {}) {
    const alg = cfg.hasher ? cfg.hasher.name : 'SHA256';
    return fromNative(bm.call('pbkdf2', { alg, password: hexOf(password), salt: hexOf(salt), iterations: cfg.iterations || 250000, length: (cfg.keySize || 4) * 4 }));
  };

  class CipherParams {
    constructor(props) { Object.assign(this, props); }
    static create(props) { return new CipherParams(props); }
    toString(formatter) { return (formatter || OpenSSL).stringify(this); }
  }
  const SALTED = utf8Encode('Salted__');
  const OpenSSL = {
    stringify(p) {
      const body = toBytes(p.ciphertext);
      return toBase64(p.salt ? Uint8Array.from([...SALTED, ...toBytes(p.salt), ...body]) : body);
    },
    parse(s) {
      const raw = fromBase64(s);
      if (raw.length >= 16 && SALTED.every((b, i) => raw[i] === b)) return new CipherParams({ salt: fromBytes(raw.slice(8, 16)), ciphertext: fromBytes(raw.slice(16)) });
      return new CipherParams({ ciphertext: fromBytes(raw) });
    },
  };
  C.lib.CipherParams = CipherParams;
  C.format = { OpenSSL, Hex: { stringify: p => Hex.stringify(p.ciphertext), parse: s => new CipherParams({ ciphertext: Hex.parse(s) }) } };

  // A string key is a passphrase: OpenSSL's MD5 based EVP_BytesToKey gives a 256 bit key and IV.
  function fromPassphrase(passphrase, salt) {
    let block = new Uint8Array(0);
    const material = [];
    while (material.length < 48) {
      block = toBytes(C.MD5(Uint8Array.from([...block, ...utf8Encode(passphrase), ...salt])));
      material.push(...block);
    }
    return { key: Uint8Array.from(material.slice(0, 32)), iv: Uint8Array.from(material.slice(32, 48)) };
  }
  function run(encrypt, input, key, iv, cfg) {
    return bm.call('aes', {
      encrypt, key: toHex(key), iv: iv ? toHex(iv) : '', data: toHex(input),
      mode: cfg.mode ? cfg.mode.name : 'cbc', padding: cfg.padding ? cfg.padding.name : 'pkcs7',
    });
  }
  C.AES = {
    encrypt(message, key, cfg = {}) {
      let salt, iv = cfg.iv && toBytes(cfg.iv), bytes;
      if (typeof key === 'string') {
        salt = fromHex(bm.call('random', { n: 8 }));
        ({ key: bytes, iv } = fromPassphrase(key, salt));
      } else bytes = toBytes(key);
      const out = run(true, bytesOf(message), bytes, iv, cfg);
      return new CipherParams({ ciphertext: fromNative(out), key: fromBytes(bytes), iv: iv && fromBytes(iv), salt: salt && fromBytes(salt) });
    },
    decrypt(cipher, key, cfg = {}) {
      const params = typeof cipher === 'string' ? (cfg.format || OpenSSL).parse(cipher) : cipher;
      let iv = cfg.iv && toBytes(cfg.iv), bytes;
      if (typeof key === 'string') ({ key: bytes, iv } = fromPassphrase(key, params.salt ? toBytes(params.salt) : []));
      else bytes = toBytes(key);
      // A wrong key shows up as bad padding; crypto-js reports that as an empty result.
      const out = run(false, toBytes(params.ciphertext), bytes, iv, cfg);
      return out === null ? new WordArray([], 0) : fromNative(out);
    },
  };
  module.exports = C;
});
