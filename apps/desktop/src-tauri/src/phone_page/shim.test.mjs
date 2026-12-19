// The phone page's crypto.subtle for plain http on the home Wi-Fi
// (subtle_shim.js), checked on its own: npm test. It must seal and open
// exactly as the Mac does (phone_e2e_vectors.json, phone_e2e.rs) and agree
// with Node's own crypto on everything the page uses.
import { readFileSync } from "node:fs";
import vm from "node:vm";
import nodeCrypto from "node:crypto";

const here = (p) => new URL(p, import.meta.url);
const V = JSON.parse(readFileSync(here("../phone_e2e_vectors.json"), "utf8"));
const SHIM = readFileSync(here("./subtle_shim.js"), "utf8");
const E2E = readFileSync(here("./phone_e2e_client.html"), "utf8").replace(/^<script>/, "").replace(/<\/script>\s*$/, "");

function check(claim, ok) {
  if (!ok) throw new Error(`phone shim: ${claim}`);
}
async function rejects(claim, p) {
  let threw = false;
  try {
    await p;
  } catch {
    threw = true;
  }
  check(claim, threw);
}

// A page with no crypto.subtle, as a phone browser gives an http page.
function page() {
  const crypto = { getRandomValues: (a) => nodeCrypto.randomFillSync(a) };
  const ctx = { window: {}, crypto, TextEncoder, TextDecoder, atob, btoa };
  vm.createContext(ctx);
  vm.runInContext(SHIM, ctx);
  vm.runInContext(E2E, ctx);
  return { subtle: ctx.crypto.subtle, E: ctx.window.JellyE2E };
}

const raw = (s) => new Uint8Array(Buffer.from(s, "base64url"));
const b64u = (u) => Buffer.from(u).toString("base64url");
const same = (a, b) => Buffer.from(new Uint8Array(a)).equals(Buffer.from(new Uint8Array(b)));

function jwkOf(hex) {
  const ec = nodeCrypto.createECDH("prime256v1");
  ec.setPrivateKey(Buffer.from(hex, "hex"));
  const pub = ec.getPublicKey();
  return { kty: "EC", crv: "P-256", x: b64u(pub.subarray(1, 33)), y: b64u(pub.subarray(33)), d: b64u(Buffer.from(hex, "hex")) };
}
async function keyPair(subtle, hex) {
  const jwk = jwkOf(hex);
  const privateKey = await subtle.importKey("jwk", jwk, { name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]);
  const publicKey = await subtle.importKey("jwk", { kty: "EC", crv: "P-256", x: jwk.x, y: jwk.y }, { name: "ECDH", namedCurve: "P-256" }, true, []);
  return { privateKey, publicKey };
}

// ---- the same seals as the Mac's vectors ----
{
  const { subtle, E } = page();
  check("the shim is in place where the browser has none", !!subtle && E.ready === true);
  const p = await E.pair(raw(V.ps), await keyPair(subtle, V.dev_d));
  check("the phone's public key", E.b64u(p.pub) === V.dev_pub);
  check("the bind the Mac checks", p.bind === V.bind);
  check("the pair key", E.b64u(p.pairKey) === V.pair_key);
  check("the four numbers both screens work out", (await E.confirmCode(raw(V.mac_pub), raw(V.dev_pub))) === V.confirm_code);
  const st = { dev: V.dev, macPub: raw(V.mac_pub), pairKey: p.pairKey, key: p.key };
  const s = await E.seal(st, V.op, V.args, { eph: await keyPair(subtle, V.eph_d), nonce: raw(V.req_nonce), seq: V.seq });
  check("a request sealed as the Mac opens it", JSON.stringify(s.frame) === JSON.stringify(V.frame));
  check("the Mac's answer opens", JSON.stringify(await s.open(V.resp)) === V.resp_plain);
  check("a part of the answer opens by its number", JSON.stringify(await s.openPart(V.part_n, V.part)) === V.part_plain);
  await rejects("a part does not open as another part", s.openPart(V.part_n + 1, V.part));
  await rejects("a part does not open as the answer", s.open(V.part));
  const flipped = { ...V.resp, ct: V.resp.ct.slice(0, -2) + (V.resp.ct.endsWith("A") ? "BA" : "AA") };
  await rejects("a changed answer does not open", s.open(flipped));
  const tap = await E.seal(st, "done", { task_id: "k1" }, { eph: await keyPair(subtle, V.eph_d), nonce: raw(V.req_nonce), seq: V.tap_seq, queue: true });
  check("a tap marked inside the seal, as the Mac opens it", JSON.stringify(tap.frame) === JSON.stringify(V.tap_frame));
  // Fresh keys: a new one-time key each request, and nothing readable.
  const a = await E.seal(st, "home", {});
  const b = await E.seal(st, "home", {});
  check("a new one-time key each time", a.frame.epk !== b.frame.epk && b.frame.seq > a.frame.seq);
  check("what is asked is not readable", !JSON.stringify(a.frame).includes("home"));
  // The page keeps keys as they are; none of them reads out a private part.
  await rejects("a private key can't be read out", subtle.exportKey("raw", p.key));
}

// ---- the same answers as Node's own crypto ----
{
  const { subtle } = page();
  for (const n of [0, 1, 55, 56, 63, 64, 65, 119, 200, 1000]) {
    const m = nodeCrypto.randomBytes(n);
    check(`SHA-256 of ${n} bytes`, same(await subtle.digest("SHA-256", m), nodeCrypto.createHash("sha256").update(m).digest()));
  }
  for (const kl of [0, 16, 32, 64, 65, 100]) {
    const k = nodeCrypto.randomBytes(kl), m = nodeCrypto.randomBytes(77);
    const key = await subtle.importKey("raw", k, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    check(`HMAC with a ${kl}-byte key`, same(await subtle.sign("HMAC", key, m), nodeCrypto.createHmac("sha256", k).update(m).digest()));
  }
  for (const [sl, il, bits] of [[0, 0, 256], [32, 20, 256], [16, 100, 512], [65, 7, 128]]) {
    const ikm = nodeCrypto.randomBytes(48), salt = nodeCrypto.randomBytes(sl), info = nodeCrypto.randomBytes(il);
    const key = await subtle.importKey("raw", ikm, "HKDF", false, ["deriveBits"]);
    const got = await subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info }, key, bits);
    check(`HKDF ${sl}/${il}/${bits}`, same(got, Buffer.from(nodeCrypto.hkdfSync("sha256", ikm, salt, info, bits / 8))));
  }
  for (const [al, dl] of [[0, 0], [0, 1], [13, 16], [16, 17], [40, 100], [5, 5000]]) {
    const k = nodeCrypto.randomBytes(32), iv = nodeCrypto.randomBytes(12), aad = nodeCrypto.randomBytes(al), m = nodeCrypto.randomBytes(dl);
    const c = nodeCrypto.createCipheriv("aes-256-gcm", k, iv);
    c.setAAD(aad);
    const want = Buffer.concat([c.update(m), c.final(), c.getAuthTag()]);
    const key = await subtle.importKey("raw", k, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
    const got = await subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, key, m);
    check(`AES-GCM seals ${dl} bytes as Node does`, same(got, want));
    check(`AES-GCM opens ${dl} bytes`, same(await subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad }, key, want), m));
    const bad = Buffer.from(want);
    bad[0] ^= 1;
    await rejects(`AES-GCM refuses a changed byte (${dl})`, subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad }, key, bad));
  }
  for (let i = 0; i < 4; i++) {
    const mine = await subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]);
    const theirs = nodeCrypto.createECDH("prime256v1");
    theirs.generateKeys();
    const pub = await subtle.importKey("raw", theirs.getPublicKey(), { name: "ECDH", namedCurve: "P-256" }, false, []);
    const got = await subtle.deriveBits({ name: "ECDH", public: pub }, mine.privateKey, 256);
    const want = theirs.computeSecret(Buffer.from(await subtle.exportKey("raw", mine.publicKey)));
    check("ECDH agrees with Node", same(got, want));
  }
  await rejects("a point off the curve is refused", subtle.importKey("raw", new Uint8Array(65).fill(4), { name: "ECDH", namedCurve: "P-256" }, false, []));
  // A full size picture opens in reasonable time.
  const k = nodeCrypto.randomBytes(32), iv = nodeCrypto.randomBytes(12), m = nodeCrypto.randomBytes(500_000);
  const c = nodeCrypto.createCipheriv("aes-256-gcm", k, iv);
  const sealed = Buffer.concat([c.update(m), c.final(), c.getAuthTag()]);
  const key = await subtle.importKey("raw", k, { name: "AES-GCM" }, false, ["decrypt"]);
  const t0 = Date.now();
  check("a big picture opens", same(await subtle.decrypt({ name: "AES-GCM", iv }, key, sealed), m));
  check("a big picture opens in under five seconds here", Date.now() - t0 < 5000);
}

console.log("phone shim: all checks passed");
