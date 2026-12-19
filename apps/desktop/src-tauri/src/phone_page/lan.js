// The phone page over the home Wi-Fi (phone_lan.rs). The Mac's code opens
// the page on this Mac's address, which every phone can reach. A phone
// that also finds the Mac by its Bonjour name moves there before it pairs:
// the name stays the same when the Wi-Fi gives the Mac a new address, and
// the phone keeps its pairing under the name it paired on. A phone that
// can't find the name pairs on the address.
(function () {
  "use strict";
  var lan = window.JELLY_LAN || {};
  var hash = location.hash || "";
  var onAddress = /^[0-9.]+$/.test(location.hostname) || location.hostname.indexOf(":") >= 0 || location.hostname.charAt(0) === "[";
  if (!lan.name || !lan.port || !onAddress || !/[#&]pair=/.test(hash) || /[#&]ip=1/.test(hash)) return;
  // The page must not use the code while this looks: it works once.
  history.replaceState(history.state, "", location.pathname);
  document.documentElement.style.visibility = "hidden";
  var there = lan.scheme + lan.name + ":" + lan.port;
  var decided = false;
  function go(found) {
    if (decided) return;
    decided = true;
    if (found) {
      location.replace(there + "/m" + hash);
      return;
    }
    history.replaceState(history.state, "", location.pathname + hash + "&ip=1");
    location.reload();
  }
  var img = new Image();
  img.onload = function () { go(true); };
  img.onerror = function () { go(false); };
  setTimeout(function () { go(false); }, 2500);
  img.src = there + "/m/logo.png?find=" + Date.now();
})();

// Photos and files over the home Wi-Fi, sealed (owner, 2026-12-13: "they
// should be able to do all the things they can do with main app"). The
// page sends each one to /v1/phone/upload as it is picked; on a plain http
// page that would cross the Wi-Fi open, so here it goes sealed for this
// Mac like every question (phone_e2e_client.html), and the Mac's sealed
// answer is opened before the page reads it. The page itself is unchanged.
(function () {
  "use strict";
  var plain = window.fetch;
  if (typeof plain !== "function" || typeof Response !== "function") return;
  var WENT_WRONG = "That didn't come through. Try again.";
  var PAIR_AGAIN = "This phone is not paired any more. Pair it again from Smart Jelly on your computer.";
  function answer(status, body) {
    return new Response(JSON.stringify(body), { status: status, headers: { "content-type": "application/json" } });
  }
  function header(h, name) {
    if (!h) return "";
    if (typeof h.get === "function") return h.get(name) || "";
    for (var k in h) if (Object.prototype.hasOwnProperty.call(h, k) && k.toLowerCase() === name) return h[k] || "";
    return "";
  }
  function sealedUpload(url, init) {
    var E2E = window.JellyE2E;
    var h = init.headers;
    var name = "file";
    try { name = decodeURIComponent(header(h, "x-file-name")) || "file"; } catch (e) { /* as it is */ }
    var mime = header(h, "content-type") || "application/octet-stream";
    return Promise.all([E2E.load(), new Response(init.body).arrayBuffer()]).then(function (r) {
      var st = r[0];
      if (!st) return answer(401, { error: PAIR_AGAIN });
      return E2E.seal(st, "upload", { name: name, mime: mime, data: E2E.b64u(new Uint8Array(r[1])) }).then(function (s) {
        var out = { "content-type": "application/json" };
        var auth = header(h, "authorization");
        if (auth) out.authorization = auth;
        return plain.call(window, url, { method: "POST", headers: out, body: JSON.stringify({ sealed: s.frame }) }).then(function (res) {
          return res.json().catch(function () { return {}; }).then(function (b) {
            if (!res.ok) return answer(res.status, b);
            return s.open(b).then(function (opened) {
              if (opened && typeof opened.error === "string") return answer(409, { error: opened.error });
              return answer(200, opened || {});
            }, function () { return answer(502, { error: WENT_WRONG }); });
          });
        });
      });
    });
  }
  window.fetch = function (url, init) {
    var path = typeof url === "string" ? url : (url && url.url) || "";
    var E2E = window.JellyE2E;
    if (!/\/v1\/phone\/upload(\?|$)/.test(path) || !init || init.method !== "POST" || !init.body || !E2E || !E2E.ready) return plain.apply(window, arguments);
    return sealedUpload(path, init);
  };
})();
