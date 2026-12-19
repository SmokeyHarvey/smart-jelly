// The phone page over the home Wi-Fi (phone_lan.rs) comes from this Mac on
// a plain http address, and phone browsers give such a page no
// crypto.subtle. What the phone and the Mac send each other is still
// sealed (owner, 2026-12-12: phone access over home Wi-Fi with no server),
// so this gives the page the few parts of crypto.subtle its sealing uses
// (phone_e2e_client.html): P-256 key agreement, HKDF and HMAC with SHA-256,
// SHA-256 itself, and AES-256-GCM. It is put in place only when the browser
// has none. shim.test.mjs checks it against the same vectors as the Mac.
(function () {
  "use strict";
  if (typeof crypto === "undefined" || crypto.subtle || typeof BigInt === "undefined" || typeof crypto.getRandomValues !== "function") return;

  // ---- bytes ----
  function bytes(data) {
    if (data instanceof Uint8Array) return data;
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    if (Object.prototype.toString.call(data) === "[object ArrayBuffer]") return new Uint8Array(data);
    throw new TypeError("expected bytes");
  }
  function out(u) {
    var c = new Uint8Array(u.length);
    c.set(u);
    return c.buffer;
  }
  function concat(list) {
    var n = 0, i, at = 0;
    for (i = 0; i < list.length; i++) n += list[i].length;
    var r = new Uint8Array(n);
    for (i = 0; i < list.length; i++) { r.set(list[i], at); at += list[i].length; }
    return r;
  }
  function nameOf(alg) { return String(typeof alg === "string" ? alg : alg && alg.name || "").toUpperCase(); }

  // ---- SHA-256 ----
  var K = new Uint32Array([
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2]);
  function rotr(x, n) { return (x >>> n) | (x << (32 - n)); }
  function sha256(msg) {
    var l = msg.length;
    var n = ((l + 9 + 63) >> 6) << 6;
    var m = new Uint8Array(n);
    m.set(msg);
    m[l] = 0x80;
    var hi = Math.floor(l / 0x20000000), lo = (l << 3) >>> 0;
    m[n - 8] = hi >>> 24; m[n - 7] = hi >>> 16; m[n - 6] = hi >>> 8; m[n - 5] = hi;
    m[n - 4] = lo >>> 24; m[n - 3] = lo >>> 16; m[n - 2] = lo >>> 8; m[n - 1] = lo;
    var H = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    var w = new Uint32Array(64), i;
    for (var off = 0; off < n; off += 64) {
      for (i = 0; i < 16; i++) w[i] = (m[off + 4 * i] << 24) | (m[off + 4 * i + 1] << 16) | (m[off + 4 * i + 2] << 8) | m[off + 4 * i + 3];
      for (i = 16; i < 64; i++) {
        var a15 = w[i - 15], a2 = w[i - 2];
        var s0 = rotr(a15, 7) ^ rotr(a15, 18) ^ (a15 >>> 3);
        var s1 = rotr(a2, 17) ^ rotr(a2, 19) ^ (a2 >>> 10);
        w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
      }
      var a = H[0], b = H[1], c = H[2], d = H[3], e = H[4], f = H[5], g = H[6], h = H[7];
      for (i = 0; i < 64; i++) {
        var t1 = (h + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) >>> 0;
        var t2 = ((rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) >>> 0;
        h = g; g = f; f = e; e = (d + t1) >>> 0; d = c; c = b; b = a; a = (t1 + t2) >>> 0;
      }
      H[0] = (H[0] + a) >>> 0; H[1] = (H[1] + b) >>> 0; H[2] = (H[2] + c) >>> 0; H[3] = (H[3] + d) >>> 0;
      H[4] = (H[4] + e) >>> 0; H[5] = (H[5] + f) >>> 0; H[6] = (H[6] + g) >>> 0; H[7] = (H[7] + h) >>> 0;
    }
    var r = new Uint8Array(32);
    for (i = 0; i < 8; i++) { r[4 * i] = H[i] >>> 24; r[4 * i + 1] = H[i] >>> 16; r[4 * i + 2] = H[i] >>> 8; r[4 * i + 3] = H[i]; }
    return r;
  }
  function hmac(key, data) {
    if (key.length > 64) key = sha256(key);
    var k = new Uint8Array(64), ipad = new Uint8Array(64), opad = new Uint8Array(64);
    k.set(key);
    for (var i = 0; i < 64; i++) { ipad[i] = k[i] ^ 0x36; opad[i] = k[i] ^ 0x5c; }
    return sha256(concat([opad, sha256(concat([ipad, data]))]));
  }
  function hkdf(ikm, salt, info, len) {
    var prk = hmac(salt.length ? salt : new Uint8Array(32), ikm);
    var okm = [], t = new Uint8Array(0), have = 0;
    for (var i = 1; have < len; i++) {
      t = hmac(prk, concat([t, info, new Uint8Array([i])]));
      okm.push(t);
      have += t.length;
    }
    return concat(okm).slice(0, len);
  }

  // ---- AES (encryption only: GCM never decrypts a block) ----
  var T0 = new Uint32Array(256), T1 = new Uint32Array(256), T2 = new Uint32Array(256), T3 = new Uint32Array(256), SBOX = new Uint8Array(256);
  (function () {
    var d = [], th = [], i, x, xInv, x2, s, t;
    for (i = 0; i < 256; i++) th[(d[i] = (i << 1) ^ ((i >> 7) * 283)) ^ i] = i;
    var seen = new Uint8Array(256);
    for (x = xInv = 0; !seen[x]; x ^= x2 || 1, xInv = th[xInv] || 1) {
      s = xInv ^ (xInv << 1) ^ (xInv << 2) ^ (xInv << 3) ^ (xInv << 4);
      s = (s >> 8) ^ (s & 255) ^ 99;
      SBOX[x] = s;
      seen[x] = 1;
      x2 = d[x];
      t = (d[s] * 0x101) ^ (s * 0x1010100);
      T0[x] = t = (t << 24) ^ (t >>> 8);
      T1[x] = t = (t << 24) ^ (t >>> 8);
      T2[x] = t = (t << 24) ^ (t >>> 8);
      T3[x] = t = (t << 24) ^ (t >>> 8);
    }
  })();
  function expandKey(key) {
    var nk = key.length / 4;
    if (nk !== 4 && nk !== 6 && nk !== 8) throw new Error("AES key size");
    var w = new Uint32Array(4 * nk + 28), i, t, rcon = 1;
    for (i = 0; i < nk; i++) w[i] = (key[4 * i] << 24) | (key[4 * i + 1] << 16) | (key[4 * i + 2] << 8) | key[4 * i + 3];
    for (i = nk; i < w.length; i++) {
      t = w[i - 1];
      if (i % nk === 0 || (nk === 8 && i % nk === 4)) {
        t = (SBOX[t >>> 24] << 24) ^ (SBOX[(t >> 16) & 255] << 16) ^ (SBOX[(t >> 8) & 255] << 8) ^ SBOX[t & 255];
        if (i % nk === 0) { t = (t << 8) ^ (t >>> 24) ^ (rcon << 24); rcon = (rcon << 1) ^ ((rcon >> 7) * 283); }
      }
      w[i] = w[i - nk] ^ t;
    }
    return w;
  }
  // One block, as four big-endian words in and out.
  function encryptBlock(w, x0, x1, x2, x3, o) {
    var a = x0 ^ w[0], b = x1 ^ w[1], c = x2 ^ w[2], d = x3 ^ w[3], a2, b2, c2, k = 4, rounds = w.length / 4 - 2, i;
    for (i = 0; i < rounds; i++) {
      a2 = T0[a >>> 24] ^ T1[(b >> 16) & 255] ^ T2[(c >> 8) & 255] ^ T3[d & 255] ^ w[k];
      b2 = T0[b >>> 24] ^ T1[(c >> 16) & 255] ^ T2[(d >> 8) & 255] ^ T3[a & 255] ^ w[k + 1];
      c2 = T0[c >>> 24] ^ T1[(d >> 16) & 255] ^ T2[(a >> 8) & 255] ^ T3[b & 255] ^ w[k + 2];
      d = T0[d >>> 24] ^ T1[(a >> 16) & 255] ^ T2[(b >> 8) & 255] ^ T3[c & 255] ^ w[k + 3];
      k += 4; a = a2; b = b2; c = c2;
    }
    for (i = 0; i < 4; i++) {
      o[i] = ((SBOX[a >>> 24] << 24) ^ (SBOX[(b >> 16) & 255] << 16) ^ (SBOX[(c >> 8) & 255] << 8) ^ SBOX[d & 255] ^ w[k++]) >>> 0;
      a2 = a; a = b; b = c; c = d; d = a2;
    }
  }

  // ---- GCM ----
  function word(u, i) { return ((u[i] << 24) | (u[i + 1] << 16) | (u[i + 2] << 8) | u[i + 3]) >>> 0; }
  function putWord(u, i, v) { u[i] = v >>> 24; u[i + 1] = v >>> 16; u[i + 2] = v >>> 8; u[i + 3] = v; }
  // Z = X * H in GF(2^128), bits as GCM orders them.
  function gmul(z, h) {
    var r0 = 0, r1 = 0, r2 = 0, r3 = 0, v0 = h[0], v1 = h[1], v2 = h[2], v3 = h[3], i, bit, lsb;
    for (i = 0; i < 128; i++) {
      bit = (z[i >> 5] >>> (31 - (i & 31))) & 1;
      if (bit) { r0 ^= v0; r1 ^= v1; r2 ^= v2; r3 ^= v3; }
      lsb = v3 & 1;
      v3 = (v3 >>> 1) | (v2 << 31); v2 = (v2 >>> 1) | (v1 << 31); v1 = (v1 >>> 1) | (v0 << 31); v0 = v0 >>> 1;
      if (lsb) v0 ^= 0xe1000000;
    }
    z[0] = r0 >>> 0; z[1] = r1 >>> 0; z[2] = r2 >>> 0; z[3] = r3 >>> 0;
  }
  function ghashBytes(y, h, data) {
    for (var off = 0; off < data.length; off += 16) {
      var blk = new Uint8Array(16);
      blk.set(data.subarray(off, Math.min(off + 16, data.length)));
      y[0] ^= word(blk, 0); y[1] ^= word(blk, 4); y[2] ^= word(blk, 8); y[3] ^= word(blk, 12);
      gmul(y, h);
    }
  }
  function gcm(keyBytes, iv, aad, input, encrypt) {
    if (iv.length !== 12) throw new Error("AES-GCM iv must be 12 bytes");
    var w = expandKey(keyBytes), h = [0, 0, 0, 0], o = [0, 0, 0, 0];
    encryptBlock(w, 0, 0, 0, 0, h);
    var j0 = [word(iv, 0), word(iv, 4), word(iv, 8), 1];
    var ct, data;
    if (encrypt) data = input;
    else {
      if (input.length < 16) throw new Error("AES-GCM data too short");
      data = input.subarray(0, input.length - 16);
      ct = input.subarray(input.length - 16);
    }
    var res = new Uint8Array(data.length), ctr = j0[3];
    for (var off = 0; off < data.length; off += 16) {
      ctr = (ctr + 1) >>> 0;
      encryptBlock(w, j0[0], j0[1], j0[2], ctr, o);
      var ks = new Uint8Array(16);
      putWord(ks, 0, o[0]); putWord(ks, 4, o[1]); putWord(ks, 8, o[2]); putWord(ks, 12, o[3]);
      for (var i = 0; i < 16 && off + i < data.length; i++) res[off + i] = data[off + i] ^ ks[i];
    }
    var cipher = encrypt ? res : data;
    var y = [0, 0, 0, 0];
    ghashBytes(y, h, aad);
    ghashBytes(y, h, cipher);
    var lens = new Uint8Array(16), abits = aad.length * 8, cbits = cipher.length * 8;
    putWord(lens, 0, Math.floor(abits / 0x100000000)); putWord(lens, 4, abits >>> 0);
    putWord(lens, 8, Math.floor(cbits / 0x100000000)); putWord(lens, 12, cbits >>> 0);
    ghashBytes(y, h, lens);
    encryptBlock(w, j0[0], j0[1], j0[2], j0[3], o);
    var tag = new Uint8Array(16);
    putWord(tag, 0, (o[0] ^ y[0]) >>> 0); putWord(tag, 4, (o[1] ^ y[1]) >>> 0); putWord(tag, 8, (o[2] ^ y[2]) >>> 0); putWord(tag, 12, (o[3] ^ y[3]) >>> 0);
    if (encrypt) return concat([res, tag]);
    var diff = 0;
    for (var t = 0; t < 16; t++) diff |= tag[t] ^ ct[t];
    if (diff !== 0) throw new Error("The data could not be opened.");
    return res;
  }

  // ---- P-256 ----
  var P = BigInt("0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
  var N = BigInt("0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
  var B = BigInt("0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b");
  var GX = BigInt("0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296");
  var GY = BigInt("0x4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5");
  var ZERO = BigInt(0), ONE = BigInt(1), TWO = BigInt(2), THREE = BigInt(3), FOUR = BigInt(4), EIGHT = BigInt(8);
  function md(a) { var r = a % P; return r < ZERO ? r + P : r; }
  function pow(b, e) {
    var r = ONE;
    b = md(b);
    while (e > ZERO) {
      if (e & ONE) r = (r * b) % P;
      b = (b * b) % P;
      e >>= ONE;
    }
    return r;
  }
  function inv(a) { return pow(a, P - TWO); }
  // Points in Jacobian form [X, Y, Z]; Z = 0 is the point at infinity.
  function dbl(p) {
    var X = p[0], Y = p[1], Z = p[2];
    if (Z === ZERO || Y === ZERO) return [ONE, ONE, ZERO];
    var delta = md(Z * Z), gamma = md(Y * Y), beta = md(X * gamma);
    var alpha = md(THREE * md((X - delta) * (X + delta)));
    var X3 = md(alpha * alpha - EIGHT * beta);
    var Z3 = md(md((Y + Z) * (Y + Z)) - gamma - delta);
    var Y3 = md(alpha * (FOUR * beta - X3) - EIGHT * md(gamma * gamma));
    return [X3, Y3, Z3];
  }
  function add(p, q) {
    if (p[2] === ZERO) return q;
    if (q[2] === ZERO) return p;
    var z1z1 = md(p[2] * p[2]), z2z2 = md(q[2] * q[2]);
    var u1 = md(p[0] * z2z2), u2 = md(q[0] * z1z1);
    var s1 = md(p[1] * md(q[2] * z2z2)), s2 = md(q[1] * md(p[2] * z1z1));
    if (u1 === u2) return s1 === s2 ? dbl(p) : [ONE, ONE, ZERO];
    var hh = md(u2 - u1), i = md(FOUR * hh * hh), j = md(hh * i), r = md(TWO * (s2 - s1)), v = md(u1 * i);
    var X3 = md(r * r - j - TWO * v);
    var Y3 = md(r * (v - X3) - TWO * md(s1 * j));
    var Z3 = md(md(md((p[2] + q[2]) * (p[2] + q[2])) - z1z1 - z2z2) * hh);
    return [X3, Y3, Z3];
  }
  function mul(k, x, y) {
    var r = [ONE, ONE, ZERO], q = [x, y, ONE];
    for (var i = 255; i >= 0; i--) {
      r = dbl(r);
      if ((k >> BigInt(i)) & ONE) r = add(r, q);
    }
    if (r[2] === ZERO) return null;
    var zi = inv(r[2]), zi2 = md(zi * zi);
    return [md(r[0] * zi2), md(r[1] * md(zi2 * zi))];
  }
  function big(u) {
    var h = "0x";
    for (var i = 0; i < u.length; i++) h += (u[i] < 16 ? "0" : "") + u[i].toString(16);
    return u.length ? BigInt(h) : ZERO;
  }
  function be32(n) {
    var h = n.toString(16);
    while (h.length < 64) h = "0" + h;
    var r = new Uint8Array(32);
    for (var i = 0; i < 32; i++) r[i] = parseInt(h.substr(2 * i, 2), 16);
    return r;
  }
  function onCurve(x, y) {
    if (x >= P || y >= P) return false;
    return md(y * y) === md(x * x * x - THREE * x + B);
  }
  function pointOf(raw) {
    if (raw.length !== 65 || raw[0] !== 4) throw new Error("not a P-256 public key");
    var x = big(raw.subarray(1, 33)), y = big(raw.subarray(33));
    if (!onCurve(x, y)) throw new Error("not a P-256 public key");
    return [x, y];
  }
  function publicOf(d) {
    var q = mul(d, GX, GY);
    return concat([new Uint8Array([4]), be32(q[0]), be32(q[1])]);
  }
  function newScalar() {
    for (;;) {
      var d = big(crypto.getRandomValues(new Uint8Array(32)));
      if (d > ZERO && d < N) return d;
    }
  }
  function b64uBytes(s) {
    var t = String(s || "").replace(/-/g, "+").replace(/_/g, "/");
    t += "===".slice((t.length + 3) % 4);
    var b = atob(t), r = new Uint8Array(b.length);
    for (var i = 0; i < b.length; i++) r[i] = b.charCodeAt(i);
    return r;
  }

  // ---- keys: plain objects, so the page's own store keeps them as they are ----
  var EC = { name: "ECDH", namedCurve: "P-256" };
  function ecKeys(d, extractable, usages) {
    var pub = publicOf(d);
    return {
      privateKey: { type: "private", extractable: !!extractable, algorithm: EC, usages: usages || [], _d: be32(d), _pub: pub },
      publicKey: { type: "public", extractable: true, algorithm: EC, usages: [], _pub: pub },
    };
  }
  function secret(raw, alg, usages) {
    return { type: "secret", extractable: false, algorithm: { name: nameOf(alg) }, usages: usages || [], _raw: new Uint8Array(raw) };
  }
  function run(fn) {
    return new Promise(function (ok) { ok(fn()); });
  }

  var subtle = {
    digest: function (alg, data) {
      return run(function () {
        if (nameOf(alg) !== "SHA-256") throw new Error("only SHA-256");
        return out(sha256(bytes(data)));
      });
    },
    generateKey: function (alg, extractable, usages) {
      return run(function () {
        if (nameOf(alg) !== "ECDH" || (alg.namedCurve && alg.namedCurve !== "P-256")) throw new Error("only ECDH P-256");
        return ecKeys(newScalar(), extractable, usages);
      });
    },
    importKey: function (format, data, alg, extractable, usages) {
      return run(function () {
        var name = nameOf(alg);
        if (name === "ECDH") {
          if (format === "raw") {
            var raw = new Uint8Array(bytes(data));
            pointOf(raw);
            return { type: "public", extractable: true, algorithm: EC, usages: [], _pub: raw };
          }
          if (format === "jwk" && data && data.kty === "EC" && data.crv === "P-256") {
            if (data.d) {
              var d = big(b64uBytes(data.d));
              if (!(d > ZERO && d < N)) throw new Error("not a P-256 private key");
              return ecKeys(d, extractable, usages).privateKey;
            }
            var pub = concat([new Uint8Array([4]), b64uBytes(data.x), b64uBytes(data.y)]);
            pointOf(pub);
            return { type: "public", extractable: true, algorithm: EC, usages: [], _pub: pub };
          }
          throw new Error("unsupported key format");
        }
        if (format !== "raw") throw new Error("unsupported key format");
        if (name !== "HKDF" && name !== "HMAC" && name !== "AES-GCM") throw new Error("unsupported key");
        return secret(bytes(data), name, usages);
      });
    },
    exportKey: function (format, key) {
      return run(function () {
        if (format !== "raw") throw new Error("only raw");
        if (key.type === "public") return out(key._pub);
        throw new Error("This key can't be read out.");
      });
    },
    deriveBits: function (alg, key, length) {
      return run(function () {
        var name = nameOf(alg);
        if (name === "ECDH") {
          var q = pointOf(alg.public._pub);
          var s = mul(big(key._d), q[0], q[1]);
          if (!s) throw new Error("no shared secret");
          return out(be32(s[0]).slice(0, length / 8));
        }
        if (name === "HKDF") return out(hkdf(key._raw, bytes(alg.salt || new Uint8Array(0)), bytes(alg.info || new Uint8Array(0)), length / 8));
        throw new Error("unsupported");
      });
    },
    sign: function (alg, key, data) {
      return run(function () {
        if (nameOf(alg) !== "HMAC") throw new Error("only HMAC");
        return out(hmac(key._raw, bytes(data)));
      });
    },
    encrypt: function (alg, key, data) {
      return run(function () {
        if (nameOf(alg) !== "AES-GCM") throw new Error("only AES-GCM");
        return out(gcm(key._raw, bytes(alg.iv), bytes(alg.additionalData || new Uint8Array(0)), bytes(data), true));
      });
    },
    decrypt: function (alg, key, data) {
      return run(function () {
        if (nameOf(alg) !== "AES-GCM") throw new Error("only AES-GCM");
        return out(gcm(key._raw, bytes(alg.iv), bytes(alg.additionalData || new Uint8Array(0)), bytes(data), false));
      });
    },
  };

  try {
    Object.defineProperty(crypto, "subtle", { value: subtle, configurable: true });
  } catch (e) {
    /* the page then says this browser can't keep things private */
  }
})();
