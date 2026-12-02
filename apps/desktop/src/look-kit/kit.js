// Look and explain, scenes written as code: real 3D that shows how a
// thing works. Jelly
// writes the body of a function (THREE, kit); this kit gives it Jelly's
// finish and the explanation's timing. It runs in a sandboxed frame with
// no network and no access to the app: it can only draw, and talk to the
// layer through postMessage.
(function () {
  "use strict";
  function post(m) { m.lookScene = true; parent.postMessage(m, "*"); }
  var THREE = window.THREE;
  if (!THREE || !THREE.WebGLRenderer) { post({ error: "three.js did not load" }); return; }
  window.addEventListener("error", function (e) { post({ error: String(e.message || e) }); });

  var W = innerWidth, H = innerHeight;
  var dpr = window.devicePixelRatio || 2;
  var renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
  renderer.setPixelRatio(dpr);
  renderer.setSize(W, H);
  renderer.setClearColor(0x000000, 0);
  renderer.toneMapping = THREE.NeutralToneMapping;
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = THREE.PCFSoftShadowMap;
  renderer.localClippingEnabled = true;
  document.getElementById("stage").appendChild(renderer.domElement);

  var scene = new THREE.Scene();
  // A soft studio for reflections: grey walls and two bright panels.
  (function () {
    var room = new THREE.Scene();
    room.add(new THREE.Mesh(new THREE.BoxGeometry(12, 12, 12), new THREE.MeshBasicMaterial({ color: 0x6d7178, side: THREE.BackSide })));
    var panel = new THREE.MeshBasicMaterial({ color: 0xffffff });
    var a = new THREE.Mesh(new THREE.PlaneGeometry(6, 2), panel); a.position.set(-2, 5.5, 2); a.rotation.x = Math.PI / 2; room.add(a);
    var b = new THREE.Mesh(new THREE.PlaneGeometry(2, 4), panel); b.position.set(5.5, 1, 1); b.rotation.y = -Math.PI / 2; room.add(b);
    var pm = new THREE.PMREMGenerator(renderer);
    scene.environment = pm.fromScene(room, 0.04).texture;
    scene.environmentIntensity = 0.55;
  })();
  scene.add(new THREE.HemisphereLight(0xffffff, 0x50555c, 0.7));
  var sun = new THREE.DirectionalLight(0xffffff, 2.4);
  sun.castShadow = true;
  sun.shadow.mapSize.set(2048, 2048);
  sun.shadow.camera.left = sun.shadow.camera.bottom = -5;
  sun.shadow.camera.right = sun.shadow.camera.top = 5;
  sun.shadow.camera.near = 0.5;
  sun.shadow.camera.far = 40;
  sun.shadow.bias = -0.0004;
  sun.shadow.normalBias = 0.02;
  scene.add(sun);
  var fill = new THREE.DirectionalLight(0xdfe8ff, 0.5);
  fill.position.set(6, 2, -3);
  scene.add(fill);
  var camera = new THREE.PerspectiveCamera(35, W / H, 0.05, 300);

  // The finish: a white outline round the silhouette and a soft
  // shadow cast on the screen behind.
  var target = new THREE.WebGLRenderTarget(Math.round(W * dpr), Math.round(H * dpr), { samples: 4, type: THREE.HalfFloatType });
  var finish = new THREE.ShaderMaterial({
    uniforms: {
      tex: { value: target.texture },
      px: { value: new THREE.Vector2(1 / (W * dpr), 1 / (H * dpr)) },
      line: { value: 3.2 * dpr },
      drop: { value: new THREE.Vector2(16 * dpr, -26 * dpr) },
      blur: { value: 14 * dpr },
      space: { value: 0 },
      sky: { value: 0 },
      world: { value: 0 },
      glow: { value: 26 * dpr },
    },
    vertexShader: "varying vec2 vUv; void main() { vUv = uv; gl_Position = vec4(position.xy, 0.0, 1.0); }",
    fragmentShader: [
      "uniform sampler2D tex; uniform vec2 px; uniform float line; uniform vec2 drop; uniform float blur; uniform float space; uniform float sky; uniform float glow; uniform float world; varying vec2 vUv;",
      "void main() {",
      "  vec4 c = texture2D(tex, vUv); float o = c.a;",
      // A world (a place, a planet's surface, weather): the whole frame is
      // the picture, like a film still, no outline; only light brighter
      // than white (the sun, lava, lightning) glows.
      "  if (world > 0.5) {",
      "    vec3 col = c.rgb;",
      "    vec3 bloom = vec3(0.0);",
      "    for (int i = 0; i < 16; i++) { float a = float(i) * 0.392699; vec2 d = vec2(cos(a), sin(a)) * px * glow;",
      "      bloom += max(texture2D(tex, vUv + d * 0.3).rgb - 1.0, 0.0) * 0.6 + max(texture2D(tex, vUv + d).rgb - 1.0, 0.0) * 0.4; }",
      "    col += bloom / 16.0 * 0.8;",
      "    vec2 q = vUv - 0.5; col *= 1.0 - dot(q, q) * 0.35;",
      "    #ifdef TONE_MAPPING",
      "    col = toneMapping(col);",
      "    #endif",
      "    gl_FragColor = vec4(linearToOutputTexel(vec4(col, 1.0)).rgb, 1.0);",
      "    return;",
      "  }",
      // Space: light on a dark sky, bright things glowing (bloom), no
      // outline and no shadow (a black hole, a star, fire, lightning).
      "  if (space > 0.5) {",
      "    vec3 col = c.rgb;",
      "    vec3 bloom = vec3(0.0);",
      "    for (int i = 0; i < 24; i++) { float a = float(i) * 0.261799; vec2 d = vec2(cos(a), sin(a)) * px * glow;",
      "      bloom += max(texture2D(tex, vUv + d * 0.25).rgb - 0.65, 0.0) * 0.5 + max(texture2D(tex, vUv + d * 0.6).rgb - 0.65, 0.0) * 0.3 + max(texture2D(tex, vUv + d).rgb - 0.65, 0.0) * 0.2; }",
      "    vec3 halo = bloom / 24.0 * (sky > 0.5 ? 2.2 : 1.1);",
      "    col += halo;",
      "    float a = sky > 0.5 ? 1.0 : clamp(max(c.a, max(halo.r, max(halo.g, halo.b))), 0.0, 1.0);",
      "    if (sky > 0.5) col += vec3(0.010, 0.012, 0.020) * (1.0 - c.a);",
      "    #ifdef TONE_MAPPING",
      "    col = toneMapping(col);",
      "    #endif",
      "    gl_FragColor = vec4(linearToOutputTexel(vec4(col, 1.0)).rgb, a);",
      "    return;",
      "  }",
      "  for (int i = 0; i < 16; i++) { float a = float(i) * 0.392699; vec2 d = vec2(cos(a), sin(a)) * px;",
      "    o = max(o, texture2D(tex, vUv + d * line).a); o = max(o, texture2D(tex, vUv + d * line * 0.5).a); }",
      "  float s = texture2D(tex, vUv - drop * px).a * 2.0;",
      "  for (int i = 0; i < 12; i++) { float a = float(i) * 0.523599; vec2 d = vec2(cos(a), sin(a)) * px * blur;",
      "    s += texture2D(tex, vUv - drop * px + d).a + texture2D(tex, vUv - drop * px + d * 0.5).a; }",
      "  s /= 26.0;",
      "  vec3 rgb = c.a > 0.0 ? c.rgb / c.a : vec3(0.0);",
      "  #ifdef TONE_MAPPING",
      "  rgb = toneMapping(rgb);",
      "  #endif",
      "  vec4 m = linearToOutputTexel(vec4(rgb, 1.0));",
      "  vec4 model = vec4(m.rgb * c.a, c.a);",
      "  float ol = min(1.0, o * 1.6);",
      "  vec4 under = vec4(vec3(ol), ol) + vec4(0.0, 0.0, 0.0, s * 0.4) * (1.0 - ol);",
      "  gl_FragColor = model + under * (1.0 - model.a);",
      "}",
    ].join("\n"),
    depthTest: false,
    depthWrite: false,
    blending: THREE.NoBlending,
  });
  // Resized by the person (the corner grip): drawn sharp at the new size.
  window.addEventListener("resize", function () {
    W = innerWidth; H = innerHeight;
    if (!W || !H) return;
    renderer.setSize(W, H);
    camera.aspect = W / H;
    camera.updateProjectionMatrix();
    target.setSize(Math.round(W * dpr), Math.round(H * dpr));
    finish.uniforms.px.value.set(1 / (W * dpr), 1 / (H * dpr));
  });
  var finishScene = new THREE.Scene();
  var quad = new THREE.Mesh(new THREE.PlaneGeometry(2, 2), finish);
  quad.frustumCulled = false;
  finishScene.add(quad);
  var finishCam = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);

  var root = new THREE.Group();
  var holder = new THREE.Group();
  holder.add(root);
  scene.add(holder);
  var parts = new Map();
  var frames = [];
  var fly = null;
  var faces = [];
  var beforeRender = [];
  var faceQ = new THREE.Quaternion();
  var state = { seg: -1, segAt: performance.now(), lit: [], labelled: [], names: {}, views: {}, moving: true };
  var startView = null;

  // ---------- what the scene code gets ----------
  var mats = {};
  /// Real models made for this scene, read before its code runs.
  var readyAssets = {};
  /// A material from a material, a THREE.Color or a colour string (the
  /// scene once passed its dial material as the face colour, and the dial
  /// came out white).
  function matOf(v, kind, fallback) {
    if (v && v.isMaterial) return v;
    if (v && v.isColor) return kit.mat(kind, "#" + v.getHexString());
    return kit.mat(kind, typeof v === "string" ? v : fallback);
  }
  function colorOf(v, fallback) {
    if (v && v.isMaterial && v.color) return "#" + v.color.getHexString();
    if (v && v.isColor) return "#" + v.getHexString();
    return typeof v === "string" ? v : fallback;
  }
  // A world (kit.world): its sun, fog and the size of what the view is
  // about; null for an object over their screen.
  var world = null;
  // Ground the world's camera stays above: { mesh, at(x, z) } in root units.
  var grounds = [];
  // Smooth 3D value noise in [-1, 1], the same every run.
  var perm = (function () { var p = [], seed = 1337; for (var i = 0; i < 256; i++) p[i] = i; for (var j = 255; j > 0; j--) { seed = (seed * 16807) % 2147483647; var k = seed % (j + 1), t = p[j]; p[j] = p[k]; p[k] = t; } return p.concat(p); })();
  function fade(t) { return t * t * t * (t * (t * 6 - 15) + 10); }
  function grad(h, x, y, z) { var u = (h & 15) < 8 ? x : y, v = (h & 15) < 4 ? y : ((h & 15) === 12 || (h & 15) === 14 ? x : z); return ((h & 1) ? -u : u) + ((h & 2) ? -v : v); }
  function noise3(x, y, z) {
    var X = Math.floor(x) & 255, Y = Math.floor(y) & 255, Z = Math.floor(z) & 255;
    x -= Math.floor(x); y -= Math.floor(y); z -= Math.floor(z);
    var u = fade(x), v = fade(y), w = fade(z);
    var A = perm[X] + Y, AA = perm[A] + Z, AB = perm[A + 1] + Z, B = perm[X + 1] + Y, BA = perm[B] + Z, BB = perm[B + 1] + Z;
    var L = function (a, b, t) { return a + t * (b - a); };
    return L(L(L(grad(perm[AA], x, y, z), grad(perm[BA], x - 1, y, z), u), L(grad(perm[AB], x, y - 1, z), grad(perm[BB], x - 1, y - 1, z), u), v),
      L(L(grad(perm[AA + 1], x, y, z - 1), grad(perm[BA + 1], x - 1, y, z - 1), u), L(grad(perm[AB + 1], x, y - 1, z - 1), grad(perm[BB + 1], x - 1, y - 1, z - 1), u), v), w);
  }
  // Water at any scale: fine moving ripples bent into the light (so it
  // never reads as a mirror or plastic), steep faces darker and clearer,
  // foam where it breaks. scale: the ripple size in the scene's units.
  function waterLook(mat, scale, time, foam) {
    var prev = mat.onBeforeCompile;
    mat.onBeforeCompile = function (sh) {
      if (prev) prev(sh);
      sh.uniforms.wTime = time;
      sh.vertexShader = "varying vec3 vLocal;\n" + sh.vertexShader.replace("#include <project_vertex>", "vLocal = transformed;\n#include <project_vertex>");
      sh.fragmentShader = [
        "uniform float wTime; varying vec3 vLocal;",
        "float wh(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }",
        "float wn(vec2 p) { vec2 i = floor(p), f = fract(p); f = f * f * (3.0 - 2.0 * f); return mix(mix(wh(i), wh(i + vec2(1.0, 0.0)), f.x), mix(wh(i + vec2(0.0, 1.0)), wh(i + vec2(1.0, 1.0)), f.x), f.y); }",
        "vec2 wslope(vec2 p) { float e = 0.15; float a = wn(p); return vec2(wn(p + vec2(e, 0.0)) - a, wn(p + vec2(0.0, e)) - a) / e; }",
        sh.fragmentShader,
      ].join("\n").replace("#include <normal_fragment_maps>", [
        "#include <normal_fragment_maps>",
        "{ vec2 p = vLocal.xz / " + scale.toFixed(5) + ";",
        "  vec2 g = wslope(p + vec2(wTime * 0.35, wTime * 0.2)) * 0.55 + wslope(p * 2.7 - vec2(wTime * 0.5, -wTime * 0.3)) * 0.3 + wslope(p * 7.3 + wTime * 0.8) * 0.15;",
        "  vec3 bump = (viewMatrix * vec4(-g.x * 0.35, 0.0, -g.y * 0.35, 0.0)).xyz;",
        "  normal = normalize(normal + bump); }",
      ].join("\n")).replace("#include <color_fragment>", [
        "#include <color_fragment>",
        "{ float steep = 1.0 - clamp(dot(normalize(vNormal), (viewMatrix * vec4(0.0, 1.0, 0.0, 0.0)).xyz), 0.0, 1.0);",
        "  diffuseColor.rgb = mix(diffuseColor.rgb, diffuseColor.rgb * vec3(0.75, 1.05, 1.0) * 0.8, smoothstep(0.3, 0.9, steep));",
        "  float fo = smoothstep(0.55, 0.95, steep) * wn(vLocal.xz / " + (scale * 0.6).toFixed(5) + " + wTime) * " + (foam == null ? 0.6 : +foam).toFixed(3) + ";",
        "  diffuseColor.rgb = mix(diffuseColor.rgb, vec3(0.92, 0.95, 0.97), fo); }",
      ].join("\n"));
    };
    mat.needsUpdate = true;
  }
  var puff = null;
  // A soft round puff, for clouds, mist and particles.
  function puffTexture() {
    if (puff) return puff;
    var cv = document.createElement("canvas"); cv.width = cv.height = 128;
    var cx = cv.getContext("2d"), img = cx.createImageData(128, 128);
    for (var y = 0; y < 128; y++) for (var x = 0; x < 128; x++) {
      var dx = (x - 64) / 64, dy = (y - 64) / 64, d = Math.sqrt(dx * dx + dy * dy);
      var n = 0.5 + 0.5 * (noise3(x * 0.06, y * 0.06, 2) * 0.6 + noise3(x * 0.14, y * 0.14, 5) * 0.4);
      var a = Math.max(0, 1 - d) * Math.max(0, 1 - d) * (0.55 + 0.6 * n);
      var o = (y * 128 + x) * 4; img.data[o] = img.data[o + 1] = img.data[o + 2] = 255; img.data[o + 3] = Math.min(255, a * 255);
    }
    cx.putImageData(img, 0, 0);
    puff = new THREE.CanvasTexture(cv); puff.colorSpace = THREE.SRGBColorSpace;
    return puff;
  }
  var kit = {
    /// A named part: it is labelled, lights up while it is said, and a
    /// click on it asks about it. Use the plan's part ids.
    part: function (id, obj) {
      obj.traverse(function (o) {
        o.userData.partId = id;
        // Its own copy, with any shader changes on it (a clone drops them:
        // the ocean's waves vanished when it was named, 2026-11-05).
        if (o.isMesh && o.material && o.material.isMeshStandardMaterial) {
          var m0 = o.material, m1 = m0.clone();
          m1.onBeforeCompile = m0.onBeforeCompile;
          m1.customProgramCacheKey = m0.customProgramCacheKey;
          o.material = m1;
        }
      });
      if (!obj.parent) root.add(obj);
      parts.set(id, obj);
      return obj;
    },
    /// Anything else in the scene.
    add: function (obj) { root.add(obj); return obj; },
    /// Ready materials: paint, steel, metal, aluminium, brass, gold, copper,
    /// bronze, ruby, glass, rubber, plastic, wood, enamel, glow; color optional.
    mat: function (kind, color) {
      if (color && color.isMaterial) return color;
      if (color && color.isColor) color = "#" + color.getHexString();
      if (color != null && typeof color !== "string") color = undefined;
      var key = kind + "|" + (color || "");
      if (mats[key]) return mats[key];
      var base = { paint: "#a3a9b0", steel: "#a7adb4", metal: "#9aa1a8", aluminium: "#c3c7cc", brass: "#c9a24a", gold: "#d4af37", copper: "#b87333", bronze: "#a97142", ruby: "#b3122e", glass: "#d6ecff", rubber: "#2b2d30", plastic: "#e6e3dd", wood: "#9c6b3f", enamel: "#f2efe6", glow: "#ffb347" };
      var c = new THREE.Color(color || base[kind] || "#a3a9b0");
      var m = new THREE.MeshPhysicalMaterial({ color: c, roughness: 0.6, metalness: 0.1 });
      if (/steel|metal|aluminium/.test(kind)) { m.metalness = 0.7; m.roughness = 0.32; }
      if (/brass|gold|copper|bronze/.test(kind)) { m.metalness = 0.85; m.roughness = 0.3; }
      if (kind === "ruby") { m.roughness = 0.1; m.clearcoat = 1; m.transmission = 0.2; }
      if (kind === "glass") { m.roughness = 0.03; m.transparent = true; m.opacity = 0.12; m.envMapIntensity = 0.3; m.depthWrite = false; }
      if (kind === "rubber") { m.roughness = 0.9; m.metalness = 0; }
      if (kind === "plastic" || kind === "enamel") { m.roughness = 0.4; m.clearcoat = 0.5; }
      if (kind === "wood") { m.roughness = 0.75; }
      if (kind === "glow") { m.emissive = c.clone(); m.emissiveIntensity = 0.6; }
      mats[key] = m;
      return m;
    },
    /// Called every frame: ({ t, dt, seg, segT }) with t seconds since the
    /// start, seg the sentence being said (0, 1, ...), segT seconds into it.
    onFrame: function (fn) { frames.push(fn); },
    /// Moves the viewer, called from kit.onFrame: { distance } as a share
    /// of the fitted view (1 the whole thing in sight, 0.3 close up, 0.05
    /// right at it), { dir } the direction from the object to the viewer,
    /// { fov } the lens in degrees (wider feels faster). A journey toward,
    /// around or into something (a fall into a black
    /// hole must not be a still picture). Their own turning wins for a few seconds.
    fly: function (o) {
      o = o || {};
      fly = {
        dist: o.distance == null ? null : Math.max(0.02, +o.distance),
        dir: o.dir ? new THREE.Vector3(o.dir[0], o.dir[1], o.dir[2]).normalize() : null,
        fov: o.fov == null ? null : Math.max(15, Math.min(110, +o.fov)),
        at: performance.now(),
      };
    },
    /// The first view: the direction from the object to the viewer.
    view: function (dir) { startView = new THREE.Vector3(dir[0], dir[1], dir[2]).normalize(); },
    /// A gear with real teeth, lying flat (its axis is y), centred.
    gear: function (o) {
      o = o || {};
      var r = o.radius || 1, n = Math.max(6, Math.round(o.teeth || 24)), th = o.thickness || r * 0.12;
      var depth = o.toothDepth || r * 0.12, hole = o.hole == null ? r * 0.12 : o.hole, spokes = o.spokes || 0;
      var s = new THREE.Shape();
      for (var i = 0; i < n; i++) {
        var a0 = (i / n) * Math.PI * 2, step = (Math.PI * 2) / n;
        var pts = [[a0, r - depth], [a0 + step * 0.18, r], [a0 + step * 0.48, r], [a0 + step * 0.66, r - depth]];
        for (var k = 0; k < pts.length; k++) {
          var x = Math.cos(pts[k][0]) * pts[k][1], y = Math.sin(pts[k][0]) * pts[k][1];
          if (i === 0 && k === 0) s.moveTo(x, y); else s.lineTo(x, y);
        }
      }
      s.closePath();
      if (hole > 0) { var h = new THREE.Path(); h.absarc(0, 0, hole, 0, Math.PI * 2, true); s.holes.push(h); }
      if (spokes > 0) {
        var rin = r - depth * 2.2, hub = Math.max(hole * 2, r * 0.25);
        for (var j = 0; j < spokes; j++) {
          var a = (j / spokes) * Math.PI * 2, gap = (Math.PI * 2) / spokes;
          var w = new THREE.Path();
          w.absarc(0, 0, rin, a + gap * 0.18, a + gap * 0.82, false);
          w.absarc(0, 0, hub, a + gap * 0.82, a + gap * 0.18, true);
          w.closePath();
          s.holes.push(w);
        }
      }
      var g = new THREE.ExtrudeGeometry(s, { depth: th, bevelEnabled: true, bevelThickness: th * 0.12, bevelSize: th * 0.1, bevelSegments: 1, curveSegments: 24 });
      g.translate(0, 0, -th / 2);
      g.rotateX(-Math.PI / 2);
      return new THREE.Mesh(g, o.material || kit.mat("brass"));
    },
    /// A flat spiral (hairspring, coil spring seen end on), axis y.
    spiral: function (o) {
      o = o || {};
      var inner = o.inner || 0.1, outer = o.outer || 1, turns = o.turns || 8, steps = Math.round(turns * 48), pts = [];
      for (var i = 0; i <= steps; i++) {
        var t = i / steps, a = t * turns * Math.PI * 2, rr = inner + (outer - inner) * t;
        pts.push(new THREE.Vector3(Math.cos(a) * rr, 0, Math.sin(a) * rr));
      }
      return new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts), steps, o.width || 0.012, 6, false), o.material || kit.mat("steel"));
    },
    /// A helix (a coil spring, a screw thread), axis y.
    helix: function (o) {
      o = o || {};
      var r = o.radius || 0.5, len = o.length || 2, turns = o.turns || 8, steps = Math.round(turns * 32), pts = [];
      for (var i = 0; i <= steps; i++) { var t = i / steps, a = t * turns * Math.PI * 2; pts.push(new THREE.Vector3(Math.cos(a) * r, (t - 0.5) * len, Math.sin(a) * r)); }
      return new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts), steps, o.width || r * 0.08, 8, false), o.material || kit.mat("steel"));
    },
    /// An arrow from a to b ([x, y, z]), bent by "bend" (0 straight), for
    /// flows and forces.
    arrow: function (a, b, o) {
      o = o || {};
      var A = new THREE.Vector3(a[0], a[1], a[2]), B = new THREE.Vector3(b[0], b[1], b[2]);
      var len = A.distanceTo(B), r = o.radius || len * 0.035, head = Math.min(r * 5, len * 0.4);
      var mid = A.clone().lerp(B, 0.5);
      if (o.bend) mid.add(new THREE.Vector3(0, 1, 0).cross(B.clone().sub(A)).normalize().multiplyScalar(len * o.bend));
      var curve = new THREE.QuadraticBezierCurve3(A, mid, B);
      var pts = curve.getSpacedPoints(48), k = Math.max(2, Math.round(48 * (1 - head / len)));
      var m = o.material || kit.mat("glow", o.color || "#6fb7c9");
      var g = new THREE.Group();
      g.add(new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts.slice(0, k + 1)), 48, r, 12, false), m));
      var cone = new THREE.Mesh(new THREE.ConeGeometry(r * 2.4, head, 24), m);
      cone.geometry.translate(0, head / 2, 0);
      cone.position.copy(pts[k]);
      cone.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), pts[48].clone().sub(pts[k]).normalize());
      g.add(cone);
      return g;
    },
    /// A rounded box (bodies, keys, casings, devices).
    roundedBox: function (w, h, d, r, material) {
      r = Math.min(r == null ? Math.min(w, d) * 0.1 : r, w / 2, d / 2);
      var s = new THREE.Shape(), x = -w / 2, y = -d / 2;
      s.moveTo(x + r, y); s.lineTo(x + w - r, y); s.quadraticCurveTo(x + w, y, x + w, y + r);
      s.lineTo(x + w, y + d - r); s.quadraticCurveTo(x + w, y + d, x + w - r, y + d);
      s.lineTo(x + r, y + d); s.quadraticCurveTo(x, y + d, x, y + d - r);
      s.lineTo(x, y + r); s.quadraticCurveTo(x, y, x + r, y);
      var bev = Math.min(h * 0.2, r);
      var g = new THREE.ExtrudeGeometry(s, { depth: Math.max(0.0001, h - bev * 2), bevelEnabled: true, bevelThickness: bev, bevelSize: bev * 0.8, bevelSegments: 3, curveSegments: 10 });
      g.translate(0, 0, -(h - bev * 2) / 2);
      g.rotateX(-Math.PI / 2);
      return new THREE.Mesh(g, material || kit.mat("paint"));
    },
    /// Text in the scene (note names, numbers on a dial), facing the viewer
    /// unless flat is true (then it lies on the x-z plane).
    text: function (str, o) {
      o = o || {};
      var c = document.createElement("canvas"), g = c.getContext("2d"), px = 128;
      g.font = (o.bold ? "600 " : "400 ") + px + "px " + (o.font || "'Chalkboard SE', -apple-system, sans-serif");
      var tw = Math.ceil(g.measureText(str).width) + 16;
      c.width = tw; c.height = px * 1.3;
      g.font = (o.bold ? "600 " : "400 ") + px + "px " + (o.font || "'Chalkboard SE', -apple-system, sans-serif");
      g.fillStyle = o.color || "#222"; g.textBaseline = "middle"; g.fillText(str, 8, c.height / 2);
      var tex = new THREE.CanvasTexture(c); tex.colorSpace = THREE.SRGBColorSpace; tex.anisotropy = 4;
      var size = o.size || 0.3, w = size * (c.width / c.height);
      if (o.flat) {
        var mesh = new THREE.Mesh(new THREE.PlaneGeometry(w, size), new THREE.MeshBasicMaterial({ map: tex, transparent: true, depthWrite: false }));
        mesh.rotation.x = -Math.PI / 2;
        return mesh;
      }
      var sp = new THREE.Sprite(new THREE.SpriteMaterial({ map: tex, transparent: true, depthWrite: false }));
      sp.scale.set(w, size, 1);
      return sp;
    },
    /// A ring (a case, a bezel, a bearing), axis y.
    ring: function (outer, inner, height, material) {
      var p = [new THREE.Vector2(inner, -height / 2), new THREE.Vector2(outer, -height / 2), new THREE.Vector2(outer, height / 2), new THREE.Vector2(inner, height / 2), new THREE.Vector2(inner, -height / 2)];
      return new THREE.Mesh(new THREE.LatheGeometry(p, 96), material || kit.mat("steel"));
    },
    /// Turns a part lying flat (axis y) clockwise as seen from above, by
    /// degrees from 12 o'clock: hands, dials, knobs. Clockwise is a
    /// negative turn about y, and a second hand once went the wrong way.
    clockwise: function (obj, degrees) { obj.rotation.y = -THREE.MathUtils.degToRad(degrees); return obj; },
    /// A dial's ticks and numerals laid out exactly, lying flat (axis y),
    /// 12 o'clock toward -z: clocks, watches, gauges, speedometers,
    /// compasses. { radius, ticks (60), majorEvery (5), numerals (true for
    /// 12 1 2 ... 11, or a list), start and sweep in degrees clockwise from
    /// 12 (a gauge: start -135, sweep 270), face (a colour for the disc),
    /// tickColor, numeralColor, numeralSize, font }.
    dial: function (o) {
      o = o || {};
      var r = o.radius || 1, n = o.ticks == null ? 60 : o.ticks, every = o.majorEvery || 5;
      var start = o.start || 0, sweep = o.sweep == null ? 360 : o.sweep;
      var g = new THREE.Group();
      var h = r * 0.008;
      if (o.face) {
        var face = new THREE.Mesh(new THREE.CylinderGeometry(r, r, r * 0.03, 128), matOf(o.face, "enamel", "#15191c"));
        face.position.y = -r * 0.015;
        g.add(face);
      }
      var tickMat = matOf(o.tickMaterial || o.tickColor, "enamel", "#ece6d6");
      var count = sweep >= 360 ? n : n + 1;
      for (var i = 0; i < count && n > 0; i++) {
        var major = i % every === 0;
        var len = major ? r * 0.12 : r * 0.05, w = major ? r * 0.028 : r * 0.011;
        var a = THREE.MathUtils.degToRad(start + (sweep * i) / n);
        var tick = new THREE.Mesh(new THREE.BoxGeometry(w, h, len), tickMat);
        var rr = r * 0.95 - len / 2;
        tick.position.set(Math.sin(a) * rr, h / 2, -Math.cos(a) * rr);
        tick.rotation.y = -a;
        g.add(tick);
      }
      var labels = o.numerals === true ? ["12", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11"] : Array.isArray(o.numerals) ? o.numerals : [];
      var steps = sweep >= 360 ? labels.length : Math.max(1, labels.length - 1);
      // A full circle numbered 1..N (a clock's 1..12) has N at the top, as
      // a real one does: "1" was put at 12 o'clock once.
      var counted = sweep >= 360 && labels.length > 1 && labels.every(function (x, i) { return String(x) === String(i + 1); });
      for (var k = 0; k < labels.length; k++) {
        var b = THREE.MathUtils.degToRad(start + (sweep * (counted ? k + 1 : k)) / steps);
        var txt = kit.text(String(labels[k]), { size: o.numeralSize || r * 0.13, color: colorOf(o.numeralColor || o.tickColor, "#ece6d6"), flat: true, font: o.font, bold: o.bold });
        var nr = r * (o.numeralRadius || 0.7);
        txt.position.set(Math.sin(b) * nr, h + 0.001, -Math.cos(b) * nr);
        g.add(txt);
      }
      return g;
    },
    /// A clock or gauge hand pivoted at its centre, lying flat, pointing
    /// at 12 (-z); turn it with kit.clockwise. { length, width, thickness,
    /// tail, shape: "baton" | "sword" | "needle", material, color }.
    hand: function (o) {
      o = o || {};
      var l = o.length || 1, w = o.width || l * 0.07, t = o.thickness || w * 0.25, tail = o.tail == null ? l * 0.16 : o.tail;
      var s = new THREE.Shape();
      if (o.shape === "needle") {
        s.moveTo(-w / 2, -tail); s.lineTo(w / 2, -tail); s.lineTo(w * 0.12, l); s.lineTo(-w * 0.12, l);
      } else if (o.shape === "sword") {
        s.moveTo(-w / 2, -tail); s.lineTo(w / 2, -tail); s.lineTo(w / 2, l * 0.82); s.lineTo(0, l); s.lineTo(-w / 2, l * 0.82);
      } else {
        s.moveTo(-w / 2, -tail); s.lineTo(w / 2, -tail); s.lineTo(w / 2, l); s.lineTo(-w / 2, l);
      }
      s.closePath();
      var geo = new THREE.ExtrudeGeometry(s, { depth: t, bevelEnabled: false });
      geo.rotateX(-Math.PI / 2);
      var m = o.material ? matOf(o.material, "steel") : kit.mat("steel", colorOf(o.color));
      var g = new THREE.Group();
      g.add(new THREE.Mesh(geo, m));
      var hub = new THREE.Mesh(new THREE.CylinderGeometry(w * 0.9, w * 0.9, t * 1.6, 32), m);
      hub.position.y = t / 2;
      g.add(hub);
      return g;
    },
    /// The look of the whole scene. { space: true } for things made of
    /// light (a black hole, a star, a nebula, fire, lightning, neon): a
    /// dark sky with stars, a glow round everything bright, no outline and
    /// no shadow. Call it first.
    /// A real model made for this scene (a person, an animal, a vehicle, a
    /// spacecraft): standing on y = 0, centred, its largest side "size"
    /// long, turned "turn" degrees; a plain stand-in when it was not made.
    asset: function (id, o) {
      o = o || {};
      var size = o.size || 1;
      var obj = readyAssets[id] ? readyAssets[id].clone(true) : null;
      if (!obj) {
        obj = new THREE.Mesh(new THREE.CapsuleGeometry(size * 0.16, size * 0.68, 6, 16), kit.mat("paint"));
        post({ log: "asset " + id + " not made: a stand-in" });
      }
      obj.updateMatrixWorld(true);
      var b = fitBox(obj);
      var sz = b.getSize(new THREE.Vector3()), c = b.getCenter(new THREE.Vector3());
      var inner = new THREE.Group();
      obj.position.sub(new THREE.Vector3(c.x, b.min.y, c.z));
      inner.add(obj);
      inner.scale.setScalar(size / Math.max(sz.x, sz.y, sz.z, 1e-6));
      if (o.turn) inner.rotation.y = THREE.MathUtils.degToRad(o.turn);
      var g = new THREE.Group();
      g.add(inner);
      root.add(g);
      return g;
    },
    /// Keeps something turned toward the viewer from any angle (light bent
    /// toward the eye, a halo, a sign, a label plate).
    facing: function (obj) { faces.push(obj); if (!obj.parent) root.add(obj); return obj; },
    /// A black hole as it really looks (Interstellar's Gargantua): light
    /// traced past the hole and bent by its gravity, so the shadow, the
    /// photon ring, the hot disk and its image arching over and under the
    /// shadow all come out of the bending itself. { size: the disk's outer
    /// radius, tilt: degrees, spin: 1 or -1, brightness }. Returns { group,
    /// shadow, disk, ring, lensed }: name them with kit.part.
    blackHole: function (o) {
      o = o || {};
      var inner = 3.0, outer = 12.0;
      var g = new THREE.Group();
      g.scale.setScalar((o.size || 3) / outer);
      if (o.tilt) g.rotation.x = THREE.MathUtils.degToRad(o.tilt);
      var uni = {
        time: { value: 0 }, camLocal: { value: new THREE.Vector3() }, holeInv: { value: new THREE.Matrix4() },
        inner: { value: inner }, outer: { value: outer }, spin: { value: o.spin === -1 ? -1 : 1 }, bright: { value: o.brightness || 1 },
      };
      var mat = new THREE.ShaderMaterial({
        uniforms: uni, transparent: true, depthWrite: false, premultipliedAlpha: true,
        vertexShader: "uniform mat4 holeInv; varying vec3 vLocal; void main() { vec4 w = modelMatrix * vec4(position, 1.0); vLocal = (holeInv * w).xyz; gl_Position = projectionMatrix * viewMatrix * w; }",
        fragmentShader: [
          "precision highp float;",
          "uniform float time; uniform float inner; uniform float outer; uniform float spin; uniform float bright; uniform vec3 camLocal; varying vec3 vLocal;",
          "float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }",
          "float noise(vec2 p) { vec2 i = floor(p); vec2 f = fract(p); f = f * f * (3.0 - 2.0 * f); return mix(mix(hash(i), hash(i + vec2(1.0, 0.0)), f.x), mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), f.x), f.y); }",
          "float fbm(vec2 p) { float v = 0.0; float a = 0.5; for (int i = 0; i < 4; i++) { v += a * noise(p); p *= 2.03; a *= 0.5; } return v; }",
          "vec3 heat(float t) { vec3 white = vec3(1.0, 0.92, 0.82) * 5.0; vec3 orange = vec3(1.0, 0.55, 0.22) * 2.4; vec3 red = vec3(0.7, 0.18, 0.05) * 0.9; return t < 0.35 ? mix(white, orange, t / 0.35) : mix(orange, red, (t - 0.35) / 0.65); }",
          "void main() {",
          "  vec3 rd = normalize(vLocal - camLocal);",
          "  vec3 pos = camLocal + rd * max(0.0, length(camLocal) - outer * 1.6);",
          "  vec3 vel = rd;",
          "  vec3 hv = cross(pos, vel); float h2 = dot(hv, hv);",
          "  vec3 col = vec3(0.0); float alpha = 0.0;",
          "  for (int i = 0; i < 220; i++) {",
          "    float r = length(pos);",
          "    if (r < 1.0) { alpha = 1.0; break; }",
          "    float dt = clamp(0.06 * r, 0.015, 0.8);",
          "    vec3 prev = pos;",
          "    vel += -1.5 * h2 * pos / pow(r, 5.0) * dt;",
          "    pos += vel * dt;",
          "    if (prev.y * pos.y < 0.0) {",
          "      vec3 p = mix(prev, pos, prev.y / (prev.y - pos.y));",
          "      float rr = length(p.xz);",
          "      if (rr > inner && rr < outer) {",
          "        float t = (rr - inner) / (outer - inner);",
          "        float ang = atan(p.z, p.x) + time * spin * 1.4 / pow(rr / inner, 1.5);",
          "        float n = fbm(vec2(rr * 2.2, ang * 6.0));",
          "        float streak = 0.45 + 0.9 * n * n;",
          "        vec3 tang = normalize(vec3(-p.z, 0.0, p.x)) * spin;",
          "        float dop = max(0.25, 1.0 + 0.75 * dot(tang, -normalize(vel)) * sqrt(inner / rr));",
          "        float edge = smoothstep(0.0, 0.08, t) * (1.0 - smoothstep(0.75, 1.0, t));",
          "        float a = clamp(edge * (0.55 + 0.45 * (1.0 - t)) * (0.6 + 0.6 * n), 0.0, 1.0);",
          "        col += heat(t) * streak * dop * dop * bright * a * (1.0 - alpha);",
          "        alpha += a * (1.0 - alpha);",
          "        if (alpha > 0.995) break;",
          "      }",
          "    }",
          "    if (r > outer * 2.0 && dot(pos, vel) > 0.0) break;",
          "  }",
          "  gl_FragColor = vec4(col, alpha);",
          "}",
        ].join("\n"),
      });
      // Drawn on a card that always faces the camera; the shader traces
      // the real rays through it.
      var card = new THREE.Group();
      // Wide enough to fill a wide lens close up (kit.fly): a smaller card
      // showed its straight edge across the disk.
      var quad = new THREE.Mesh(new THREE.PlaneGeometry(outer * 8, outer * 8), mat);
      quad.frustumCulled = false;
      quad.renderOrder = 10;
      quad.userData.noFit = true;
      card.add(quad);
      g.add(card);
      faces.push(card);
      beforeRender.push(function () {
        g.updateMatrixWorld(true);
        uni.holeInv.value.copy(g.matrixWorld).invert();
        uni.camLocal.value.copy(camera.position).applyMatrix4(uni.holeInv.value);
      });
      frames.push(function (f) { uni.time.value = f.t; });
      // Invisible shapes where each part is seen, for labels and clicks.
      var hid = new THREE.MeshBasicMaterial({ visible: false });
      var shadow = new THREE.Mesh(new THREE.SphereGeometry(2.6, 24, 16), hid);
      g.add(shadow);
      var disk = new THREE.Group();
      var diskMesh = new THREE.Mesh(new THREE.RingGeometry(inner, outer, 64), hid);
      diskMesh.rotation.x = -Math.PI / 2;
      disk.add(diskMesh);
      g.add(disk);
      var ring = new THREE.Group();
      ring.add(new THREE.Mesh(new THREE.TorusGeometry(2.6, 0.15, 8, 64), hid));
      card.add(ring);
      var lensed = new THREE.Group();
      var arc = new THREE.Mesh(new THREE.RingGeometry(3.0, 5.2, 48, 1, 0, Math.PI), hid);
      lensed.add(arc);
      card.add(lensed);
      if (!g.parent) root.add(g);
      return { group: g, shadow: shadow, disk: disk, ring: ring, lensed: lensed };
    },
    style: function (o) {
      if (!o || !o.space || finish.uniforms.space.value > 0.5) return;
      finish.uniforms.space.value = 1;
      scene.environmentIntensity = 0.2;
      // Just the thing over their screen unless a sky is asked for
      // (a black hole alone has no space behind it).
      // Their own words must have asked for it.
      if (!o.sky || !state.backdrop) return;
      finish.uniforms.sky.value = 1;
      renderer.domElement.style.borderRadius = "18px";
      // Stars, the same every time, far behind everything.
      var n = 1600, pos = new Float32Array(n * 3), seed = 7;
      var rnd = function () { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
      for (var i = 0; i < n; i++) {
        var u = rnd() * 2 - 1, th = rnd() * Math.PI * 2, r = 80, q = Math.sqrt(1 - u * u);
        pos[i * 3] = q * Math.cos(th) * r; pos[i * 3 + 1] = u * r; pos[i * 3 + 2] = q * Math.sin(th) * r;
      }
      var g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      scene.add(new THREE.Points(g, new THREE.PointsMaterial({ color: 0xcfd8ff, size: 1.6, sizeAttenuation: false, transparent: true, opacity: 0.75, depthWrite: false })));
    },
    // ---------- worlds: places, planets, weather ----------

    /// A world seen like a film still: a sky with its sun and haze all
    /// round, fog toward the horizon, light from the sky, no outline. sky:
    /// "day" | "dusk" | "night" | "overcast" | "storm" | "alien", or your
    /// own { top, horizon, ground } colours; sun: direction toward the sun;
    /// fog: 0 (clear) to 1 (thick); size: the size of what the view is
    /// about, when nothing else gives one (a bare landscape).
    world: function (o) {
      o = o || {};
      var presets = {
        day: { top: "#3d7fd6", horizon: "#cfe3f5", ground: "#5b6670", sun: "#fff4dc", sunI: 3.0, fog: 0.25 },
        dusk: { top: "#24345e", horizon: "#f2a35e", ground: "#3a2f33", sun: "#ffb46b", sunI: 2.4, fog: 0.3 },
        night: { top: "#04060f", horizon: "#1a2440", ground: "#05070c", sun: "#9fb4ff", sunI: 0.6, fog: 0.2, stars: true },
        overcast: { top: "#8a929b", horizon: "#c9cdd1", ground: "#5d6268", sun: "#ffffff", sunI: 1.2, fog: 0.55 },
        storm: { top: "#3b4148", horizon: "#7d858c", ground: "#2c3136", sun: "#dfe6ee", sunI: 0.9, fog: 0.7 },
        alien: { top: "#3a1f4f", horizon: "#e0a07a", ground: "#2a2230", sun: "#ffe0c0", sunI: 2.2, fog: 0.35 },
      };
      var p = Object.assign({}, presets[typeof o.sky === "string" ? o.sky : "day"] || presets.day, typeof o.sky === "object" ? o.sky : {});
      var top = new THREE.Color(p.top), hor = new THREE.Color(p.horizon), gnd = new THREE.Color(p.ground), sunC = new THREE.Color(p.sun);
      var sunDir = new THREE.Vector3().fromArray(o.sun || [0.4, 0.35, -0.85]).normalize();
      world = { sunDir: sunDir, fog: o.fog == null ? p.fog : +o.fog, horizon: hor, size: o.size || 0 };
      finish.uniforms.world.value = 1;
      renderer.domElement.style.borderRadius = "18px";
      renderer.toneMapping = THREE.ACESFilmicToneMapping;
      renderer.toneMappingExposure = o.exposure || 1.0;
      camera.far = 6000; camera.updateProjectionMatrix();
      var skyMat = function () {
        return new THREE.ShaderMaterial({
          side: THREE.BackSide, depthWrite: false, fog: false,
          uniforms: { top: { value: top }, hor: { value: hor }, gnd: { value: gnd }, sunC: { value: sunC }, sunDir: { value: sunDir }, haze: { value: world.fog } },
          vertexShader: "varying vec3 vDir; void main() { vDir = normalize(position); vec4 p = projectionMatrix * modelViewMatrix * vec4(position, 1.0); gl_Position = p.xyww; }",
          fragmentShader: [
            "uniform vec3 top; uniform vec3 hor; uniform vec3 gnd; uniform vec3 sunC; uniform vec3 sunDir; uniform float haze; varying vec3 vDir;",
            "void main() {",
            "  vec3 d = normalize(vDir); float y = d.y;",
            "  vec3 col = y > 0.0 ? mix(hor, top, pow(clamp(y, 0.0, 1.0), 0.55 - haze * 0.25)) : mix(hor, gnd, pow(clamp(-y, 0.0, 1.0), 0.4));",
            "  float s = max(dot(d, sunDir), 0.0);",
            "  col += sunC * (pow(s, 900.0) * 30.0 + pow(s, 60.0) * 0.45 * (1.0 - haze * 0.5) + pow(s, 6.0) * 0.18);",
            "  gl_FragColor = vec4(col, 1.0);",
            "}",
          ].join("\n"),
        });
      };
      var dome = new THREE.Mesh(new THREE.SphereGeometry(3000, 48, 24), skyMat());
      dome.renderOrder = -10; dome.frustumCulled = false;
      scene.add(dome);
      beforeRender.push(function () { dome.position.copy(camera.position); });
      if (p.stars || o.stars) {
        var n = 2200, pos = new Float32Array(n * 3), seed = 11;
        var rnd = function () { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
        for (var i = 0; i < n; i++) { var u = rnd(), th = rnd() * Math.PI * 2, r = 2500, q = Math.sqrt(1 - u * u); pos[i * 3] = q * Math.cos(th) * r; pos[i * 3 + 1] = u * r; pos[i * 3 + 2] = q * Math.sin(th) * r; }
        var sg = new THREE.BufferGeometry(); sg.setAttribute("position", new THREE.BufferAttribute(pos, 3));
        var stars = new THREE.Points(sg, new THREE.PointsMaterial({ color: 0xdfe6ff, size: 1.5, sizeAttenuation: false, fog: false, transparent: true, opacity: 0.85, depthWrite: false }));
        stars.frustumCulled = false; scene.add(stars);
        beforeRender.push(function () { stars.position.copy(camera.position); });
      }
      // Light and reflections from that sky.
      var envScene = new THREE.Scene();
      envScene.add(new THREE.Mesh(new THREE.SphereGeometry(50, 32, 16), skyMat()));
      var pm = new THREE.PMREMGenerator(renderer);
      scene.environment = pm.fromScene(envScene, 0.02).texture;
      scene.environmentIntensity = 0.9;
      scene.children.forEach(function (c) { if (c.isHemisphereLight) { c.color.copy(top).lerp(new THREE.Color(1, 1, 1), 0.4); c.groundColor.copy(gnd); c.intensity = 0.8; } });
      sun.color.copy(sunC); sun.intensity = p.sunI;
      fill.intensity = 0.15;
      return { dome: dome };
    },

    /// Smooth noise in [-1, 1], the same every time: for shaping anything
    /// natural (rocks, dunes, clouds, bark, a wave's crest).
    noise: function (x, y, z) { return noise3(x, y || 0, z || 0); },
    /// Several octaves of it, for rougher natural shapes.
    fbm: function (x, y, z, octaves) { var v = 0, a = 0.5, f = 1; for (var i = 0; i < (octaves || 5); i++) { v += a * noise3(x * f, (y || 0) * f, (z || 0) * f); f *= 2.03; a *= 0.5; } return v; },

    /// Open water to the horizon with real moving waves (rolling swell and
    /// chop), sky reflected in it, foam on the crests. size: how far it
    /// reaches; waveHeight; waveLength; color (deep water); choppy 0 to 1;
    /// speed. Returns { mesh, heightAt(x, z) } so things float on it.
    ocean: function (o) {
      o = o || {};
      var size = o.size || 400, H = o.waveHeight == null ? size * 0.004 : o.waveHeight, L = o.waveLength || size * 0.06, ch = o.choppy == null ? 0.5 : o.choppy, sp = o.speed || 1;
      var waves = [[1, 0.2, 1, 1], [0.7, -0.6, 0.62, 0.55], [-0.3, 1, 0.37, 0.35], [0.9, 0.5, 0.21, 0.2], [-0.8, 0.4, 0.13, 0.12]].map(function (w) {
        var d = new THREE.Vector2(w[0], w[1]).normalize(), len = L * w[2], k = 2 * Math.PI / len;
        return { d: d, k: k, a: H * w[3], q: ch * 0.9 / (k * H * w[3] * 5 + 1e-6), w: Math.sqrt(9.8 * k * (L / 10)) * sp };
      });
      var geo = new THREE.PlaneGeometry(size, size, 320, 320); geo.rotateX(-Math.PI / 2);
      var mat = new THREE.MeshPhysicalMaterial({ color: new THREE.Color(o.color || "#0d3a4f"), roughness: 0.22, metalness: 0.0, envMapIntensity: 1.1, specularIntensity: 0.6 });
      var uni = { time: { value: 0 } };
      mat.onBeforeCompile = function (sh) {
        sh.uniforms.time = uni.time;
        var decl = "uniform float time; varying float vCrest;\n";
        var body = "vec3 gp = position; vec3 gn = vec3(0.0, 1.0, 0.0); float crest = 0.0;\n";
        waves.forEach(function (w) {
          var dx = w.d.x.toFixed(4), dz = w.d.y.toFixed(4), k = w.k.toFixed(6), a = w.a.toFixed(6), q = Math.min(1, w.q).toFixed(4), wf = w.w.toFixed(4);
          body += "{ float ph = " + k + " * (" + dx + " * position.x + " + dz + " * position.z) - " + wf + " * time; float c = cos(ph), s = sin(ph);" +
            " gp.x += " + q + " * " + a + " * " + dx + " * c; gp.z += " + q + " * " + a + " * " + dz + " * c; gp.y += " + a + " * s;" +
            " gn.x -= " + dx + " * " + k + " * " + a + " * c; gn.z -= " + dz + " * " + k + " * " + a + " * c; gn.y -= " + q + " * " + k + " * " + a + " * s; crest += s * " + a + "; }\n";
        });
        body += "vCrest = crest / " + Math.max(1e-6, H * 2.3).toFixed(6) + ";\n";
        sh.vertexShader = decl + sh.vertexShader
          .replace("#include <beginnormal_vertex>", "#include <beginnormal_vertex>\n" + body + "objectNormal = normalize(gn);")
          .replace("#include <begin_vertex>", "vec3 transformed = gp;");
        sh.fragmentShader = "varying float vCrest;\n" + sh.fragmentShader.replace("#include <color_fragment>", "#include <color_fragment>\n diffuseColor.rgb = mix(diffuseColor.rgb, vec3(0.9, 0.95, 1.0), smoothstep(0.55, 1.0, vCrest) * " + (o.foam == null ? 0.7 : +o.foam).toFixed(3) + ");");
      };
      // Ripples sized to what is in view, so they read at that distance.
      waterLook(mat, o.ripple || (world && world.size ? world.size * 0.03 : L * 0.3), uni.time, o.foam);
      grounds.push({ at: function () { return H * 1.5; } });
      var mesh = new THREE.Mesh(geo, mat);
      mesh.userData.noFit = true; mesh.receiveShadow = true;
      root.add(mesh);
      var t = 0;
      frames.push(function (f) { t = f.t; uni.time.value = f.t; });
      return {
        mesh: mesh,
        heightAt: function (x, z) { var y = 0; waves.forEach(function (w) { y += w.a * Math.sin(w.k * (w.d.x * x + w.d.y * z) - w.w * t); }); return y; },
      };
    },

    /// Ground with real relief: hills, mountains, dunes, a crater, a
    /// shore. size; height; roughness (0 smooth dunes to 1 jagged peaks);
    /// shape(x, z) optional, your own height in [0, 1] mixed in (a ridge,
    /// a valley, a crater rim); colors { low, mid, high, peak } painted
    /// by height and steepness (sand, grass, rock, snow); seed.
    terrain: function (o) {
      o = o || {};
      var size = o.size || 200, h = o.height == null ? size * 0.12 : o.height, r = o.roughness == null ? 0.5 : o.roughness, seg = 220, sd = (o.seed || 1) * 17.13;
      var c = Object.assign({ low: "#6d8a45", mid: "#4f6a33", high: "#77695c", peak: "#f2f4f6" }, o.colors || {});
      var cl = new THREE.Color(c.low), cm = new THREE.Color(c.mid), chi = new THREE.Color(c.high), cp = new THREE.Color(c.peak);
      var geo = new THREE.PlaneGeometry(size, size, seg, seg); geo.rotateX(-Math.PI / 2);
      var pos = geo.attributes.position, col = new Float32Array(pos.count * 3);
      for (var i = 0; i < pos.count; i++) {
        var x = pos.getX(i), z = pos.getZ(i), u = x / size * 4, v = z / size * 4;
        var n = 0, a = 0.5, f = 1;
        for (var k = 0; k < 6; k++) { var nn = noise3(u * f + sd, 0.5, v * f - sd); n += a * (r > 0.6 ? 1 - Math.abs(nn) * 2 : nn); f *= 2.0 + r * 0.2; a *= 0.45 + r * 0.12; }
        var y = (n * 0.5 + 0.5);
        if (o.shape) y = y * 0.35 + Math.max(0, Math.min(1, +o.shape(x, z) || 0)) * 0.65;
        // A lower middle with the relief rising round it, so the view's
        // subject is not behind a peak; valley: false for none.
        else if (o.valley !== false) { var dc = Math.sqrt(x * x + z * z) / size, sm = Math.max(0, Math.min(1, (dc - 0.06) / 0.3)); y *= 0.12 + 0.88 * sm * sm * (3 - 2 * sm); }
        pos.setY(i, y * h);
      }
      geo.computeVertexNormals();
      var nor = geo.attributes.normal, tmp = new THREE.Color();
      for (var j = 0; j < pos.count; j++) {
        var t = pos.getY(j) / h, steep = 1 - nor.getY(j);
        if (t < 0.25) tmp.copy(cl).lerp(cm, t / 0.25); else if (t < 0.6) tmp.copy(cm).lerp(chi, (t - 0.25) / 0.35); else tmp.copy(chi).lerp(cp, Math.min(1, (t - 0.6) / 0.25));
        if (steep > 0.35) tmp.lerp(chi, Math.min(1, (steep - 0.35) * 2));
        tmp.offsetHSL(0, 0, (noise3(pos.getX(j) * 0.3, 1, pos.getZ(j) * 0.3)) * 0.04);
        col[j * 3] = tmp.r; col[j * 3 + 1] = tmp.g; col[j * 3 + 2] = tmp.b;
      }
      geo.setAttribute("color", new THREE.BufferAttribute(col, 3));
      var mesh = new THREE.Mesh(geo, new THREE.MeshStandardMaterial({ vertexColors: true, roughness: 0.92, metalness: 0 }));
      mesh.userData.noFit = true; mesh.receiveShadow = true; mesh.castShadow = true;
      root.add(mesh);
      // Height under a point, from the grid itself (row 0 is at -z).
      var at = function (x, z) {
        x -= mesh.position.x; z -= mesh.position.z;
        var fi = (x + size / 2) / size * seg, fj = (z + size / 2) / size * seg;
        if (fi < 0 || fj < 0 || fi > seg || fj > seg) return -Infinity;
        var i = Math.min(seg - 1, Math.floor(fi)), j = Math.min(seg - 1, Math.floor(fj)), u = fi - i, v = fj - j, row = seg + 1;
        var y00 = pos.getY(j * row + i), y10 = pos.getY(j * row + i + 1), y01 = pos.getY((j + 1) * row + i), y11 = pos.getY((j + 1) * row + i + 1);
        return mesh.position.y + (y00 * (1 - u) + y10 * u) * (1 - v) + (y01 * (1 - u) + y11 * u) * v;
      };
      grounds.push({ at: at });
      return { mesh: mesh, heightAt: at };
    },

    /// Any surface from a height function: height(x, z, t) in your units,
    /// over a square of size, re-shaped every frame when moving is true (a
    /// wall of water rolling in, a flag, lava, a dune moving). color,
    /// roughness, metalness, opacity; a water look with water: true.
    surface: function (o) {
      o = o || {};
      var size = o.size || 20, seg = o.segments || 160;
      var geo = new THREE.PlaneGeometry(size, size, seg, seg); geo.rotateX(-Math.PI / 2);
      var base = geo.attributes.position.array.slice();
      var mat = o.water
        ? new THREE.MeshPhysicalMaterial({ color: new THREE.Color(o.color || "#174a5c"), roughness: 0.1, clearcoat: 1, clearcoatRoughness: 0.1, transparent: o.opacity != null, opacity: o.opacity == null ? 1 : o.opacity, side: THREE.DoubleSide })
        : new THREE.MeshStandardMaterial({ color: new THREE.Color(o.color || "#888888"), roughness: o.roughness == null ? 0.8 : o.roughness, metalness: o.metalness || 0, transparent: o.opacity != null, opacity: o.opacity == null ? 1 : o.opacity, side: THREE.DoubleSide });
      if (o.water) {
        var wt = { value: 0 };
        mat.roughness = 0.2; mat.clearcoat = 0;
        waterLook(mat, o.ripple || size * 0.01, wt, o.foam == null ? 0.8 : o.foam);
        frames.push(function (f) { wt.value = f.t; });
      }
      var mesh = new THREE.Mesh(geo, mat);
      if (o.fit === false) mesh.userData.noFit = true;
      root.add(mesh);
      var shape = function (t) {
        var a = geo.attributes.position.array;
        for (var i = 0; i < a.length; i += 3) a[i + 1] = +o.height(base[i], base[i + 2], t) || 0;
        geo.attributes.position.needsUpdate = true; geo.computeVertexNormals(); geo.computeBoundingBox();
      };
      shape(0);
      if (o.moving) frames.push(function (f) { shape(f.t); });
      return mesh;
    },

    /// A whole planet or moon from space: kind "rocky" | "ocean" | "earth"
    /// | "ice" | "desert" | "lava" | "gas" (bands), radius, colors [deep,
    /// mid, light], atmosphere colour (or false), clouds 0 to 1, rings
    /// { inner, outer, color } as multiples of radius, seed. Turns slowly.
    planet: function (o) {
      o = o || {};
      var R = o.radius || 1, kind = o.kind || "rocky", sd = (o.seed || 3) * 9.7;
      var pal = { rocky: ["#4a4038", "#7d6e60", "#b3a594"], ocean: ["#0b2a48", "#1d5a7a", "#7fb3c7"], earth: ["#123a6b", "#3d6b35", "#c9b98a"], ice: ["#7f97ad", "#c7d6e2", "#f4f8fb"], desert: ["#8a5a32", "#c08850", "#e3c290"], lava: ["#1a0f0c", "#3b1d14", "#ff5a1f"], gas: ["#a8743f", "#d9b27c", "#f3e2c0"] }[kind] || ["#555", "#888", "#bbb"];
      var cs = (o.colors || pal).map(function (x) { return new THREE.Color(x); });
      var geo = new THREE.SphereGeometry(R, 160, 120), pos = geo.attributes.position, col = new Float32Array(pos.count * 3), tmp = new THREE.Color(), v = new THREE.Vector3();
      for (var i = 0; i < pos.count; i++) {
        v.fromBufferAttribute(pos, i).normalize();
        var n;
        if (kind === "gas") n = 0.5 + 0.5 * Math.sin(v.y * 18 + noise3(v.x * 2 + sd, v.y * 6, v.z * 2) * 2.2);
        else { n = 0; var a = 0.5, f = 1.6; for (var k = 0; k < 6; k++) { n += a * noise3(v.x * f + sd, v.y * f, v.z * f - sd); f *= 2.1; a *= 0.5; } n = n * 0.5 + 0.5; }
        if (kind === "earth" || kind === "ocean") { var land = kind === "earth" ? n > 0.52 : n > 0.66; tmp.copy(land ? cs[1] : cs[0]).lerp(land ? cs[2] : cs[0].clone().lerp(cs[1], 0.4), land ? (n - 0.52) * 3 : n); if (Math.abs(v.y) > 0.86) tmp.lerp(new THREE.Color("#f5f8fb"), 0.85); }
        else if (n < 0.5) tmp.copy(cs[0]).lerp(cs[1], n * 2); else tmp.copy(cs[1]).lerp(cs[2], (n - 0.5) * 2);
        if (kind !== "gas" && kind !== "earth" && kind !== "ocean" && kind !== "lava") { var bump = (n - 0.5) * 0.025 * R; pos.setXYZ(i, v.x * (R + bump), v.y * (R + bump), v.z * (R + bump)); }
        col[i * 3] = tmp.r; col[i * 3 + 1] = tmp.g; col[i * 3 + 2] = tmp.b;
      }
      geo.computeVertexNormals();
      geo.setAttribute("color", new THREE.BufferAttribute(col, 3));
      var g = new THREE.Group();
      var body = new THREE.Mesh(geo, new THREE.MeshStandardMaterial({ vertexColors: true, roughness: kind === "ocean" || kind === "earth" ? 0.55 : 0.9, metalness: 0, emissive: kind === "lava" ? new THREE.Color("#ff4a10") : new THREE.Color(0), emissiveIntensity: kind === "lava" ? 0.0 : 0 }));
      if (kind === "lava") body.material.onBeforeCompile = function (sh) { sh.fragmentShader = sh.fragmentShader.replace("#include <emissivemap_fragment>", "#include <emissivemap_fragment>\n totalEmissiveRadiance = vColor.rgb * max(0.0, vColor.r - vColor.g * 1.6) * 6.0;"); };
      g.add(body);
      if (o.clouds) {
        var cg = new THREE.SphereGeometry(R * 1.012, 96, 64), cpos = cg.attributes.position, ca = new Float32Array(cpos.count * 4);
        for (var j = 0; j < cpos.count; j++) { v.fromBufferAttribute(cpos, j).normalize(); var cn = 0, ca2 = 0.5, cf = 2.4; for (var m = 0; m < 5; m++) { cn += ca2 * noise3(v.x * cf - sd, v.y * cf * 1.6, v.z * cf + 3); cf *= 2.0; ca2 *= 0.5; } var al = Math.max(0, Math.min(1, (cn + 0.08) * 3)) * o.clouds; ca[j * 4] = ca[j * 4 + 1] = ca[j * 4 + 2] = 1; ca[j * 4 + 3] = al; }
        cg.setAttribute("color", new THREE.BufferAttribute(ca, 4));
        var cl = new THREE.Mesh(cg, new THREE.MeshStandardMaterial({ vertexColors: true, transparent: true, depthWrite: false, roughness: 1 }));
        g.add(cl);
        frames.push(function (f) { cl.rotation.y = f.t * 0.012; });
      }
      if (o.atmosphere !== false) {
        var ac = new THREE.Color(o.atmosphere || (kind === "desert" || kind === "lava" ? "#ffb070" : "#7fb6ff"));
        var atm = new THREE.Mesh(new THREE.SphereGeometry(R * 1.06, 96, 64), new THREE.ShaderMaterial({
          uniforms: { c: { value: ac } }, transparent: true, depthWrite: false, side: THREE.BackSide, blending: THREE.AdditiveBlending,
          vertexShader: "varying vec3 vN; varying vec3 vV; void main() { vN = normalize(normalMatrix * normal); vec4 mv = modelViewMatrix * vec4(position, 1.0); vV = normalize(-mv.xyz); gl_Position = projectionMatrix * mv; }",
          fragmentShader: "uniform vec3 c; varying vec3 vN; varying vec3 vV; void main() { float f = pow(1.0 - abs(dot(vN, vV)), 3.0); gl_FragColor = vec4(c * f * 1.6, f); }",
        }));
        atm.userData.noFit = true;
        g.add(atm);
      }
      if (o.rings) {
        var ri = (o.rings.inner || 1.4) * R, ro = (o.rings.outer || 2.3) * R, rg = new THREE.RingGeometry(ri, ro, 256, 8), rp = rg.attributes.position, rc = new Float32Array(rp.count * 4), rcol = new THREE.Color(o.rings.color || "#d8c7a4");
        for (var q = 0; q < rp.count; q++) { var rr = (Math.hypot(rp.getX(q), rp.getY(q)) - ri) / (ro - ri); var band = 0.55 + 0.45 * Math.sin(rr * 60 + noise3(rr * 9, 1, 2) * 4) * Math.sin(rr * 13); rc[q * 4] = rcol.r; rc[q * 4 + 1] = rcol.g; rc[q * 4 + 2] = rcol.b; rc[q * 4 + 3] = Math.max(0, band) * (rr > 0.02 && rr < 0.98 ? 0.85 : 0); }
        rg.setAttribute("color", new THREE.BufferAttribute(rc, 4));
        var ring = new THREE.Mesh(rg, new THREE.MeshStandardMaterial({ vertexColors: true, transparent: true, side: THREE.DoubleSide, depthWrite: false, roughness: 1 }));
        ring.rotation.x = -Math.PI / 2 + 0.35;
        g.add(ring);
      }
      frames.push(function (f) { body.rotation.y = f.t * 0.03; });
      root.add(g);
      return g;
    },

    /// Soft clouds or mist: count puffs over area [x, y, z] around center,
    /// color, opacity, drifting with wind [x, z]. In a world they take its
    /// light; dark storm clouds with color "#59606a".
    clouds: function (o) {
      o = o || {};
      var tex = puffTexture(), g = new THREE.Group(), area = o.area || [100, 10, 100], c = o.center || [0, 30, 0], n = o.count || 60, seed = (o.seed || 5) * 31;
      var rnd = function () { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
      for (var i = 0; i < n; i++) {
        var m = new THREE.SpriteMaterial({ map: tex, color: new THREE.Color(o.color || "#ffffff"), transparent: true, opacity: (o.opacity || 0.85) * (0.6 + rnd() * 0.4), depthWrite: false, fog: true });
        var s = new THREE.Sprite(m), k = (o.puff || Math.max(area[0], area[2]) * 0.18) * (0.6 + rnd() * 0.8);
        s.scale.set(k * 1.6, k, 1);
        s.position.set(c[0] + (rnd() - 0.5) * area[0], c[1] + (rnd() - 0.5) * area[1], c[2] + (rnd() - 0.5) * area[2]);
        g.add(s);
      }
      g.userData.noFit = true;
      root.add(g);
      if (o.wind) frames.push(function (f) { g.position.set(o.wind[0] * f.t, 0, o.wind[1] * f.t); });
      return g;
    },

    /// Many small moving things: kind "rain" | "snow" | "dust" | "sparks" |
    /// "embers" | "bubbles" | "stars", count, area [x, y, z] around center,
    /// color, size (in pixels), speed.
    particles: function (o) {
      o = o || {};
      var kind = o.kind || "dust", n = o.count || 3000, area = o.area || [40, 20, 40], c = o.center || [0, area[1] / 2, 0], sp = o.speed || 1, seed = 19;
      var rnd = function () { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
      var pos = new Float32Array(n * 3), vel = new Float32Array(n * 3);
      var fall = { rain: [0, -area[1] * 1.6, 0], snow: [0.05, -area[1] * 0.08, 0], dust: [0.02, 0.005, 0.01], sparks: [0, area[1] * 0.5, 0], embers: [0.02, area[1] * 0.12, 0], bubbles: [0, area[1] * 0.15, 0], stars: [0, 0, 0] }[kind] || [0, 0, 0];
      for (var i = 0; i < n; i++) {
        pos[i * 3] = c[0] + (rnd() - 0.5) * area[0]; pos[i * 3 + 1] = c[1] + (rnd() - 0.5) * area[1]; pos[i * 3 + 2] = c[2] + (rnd() - 0.5) * area[2];
        var jit = kind === "rain" ? 0.05 : 0.6;
        vel[i * 3] = (fall[0] + (rnd() - 0.5) * jit * area[0] * 0.02) * sp; vel[i * 3 + 1] = fall[1] * (0.8 + rnd() * 0.4) * sp; vel[i * 3 + 2] = (fall[2] + (rnd() - 0.5) * jit * area[2] * 0.02) * sp;
      }
      var geo = new THREE.BufferGeometry(); geo.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      var glow = kind === "sparks" || kind === "embers";
      var mat = new THREE.PointsMaterial({ map: puffTexture(), color: new THREE.Color(o.color || { rain: "#c8d4e0", snow: "#ffffff", dust: "#d8c9a8", sparks: "#ffb050", embers: "#ff6a2a", bubbles: "#cfefff", stars: "#e8eeff" }[kind] || "#ffffff").multiplyScalar(glow ? 3 : 1), size: o.size || (kind === "rain" ? 2 : kind === "snow" ? 4 : 3), sizeAttenuation: false, transparent: true, opacity: kind === "rain" ? 0.55 : 0.9, depthWrite: false, blending: glow ? THREE.AdditiveBlending : THREE.NormalBlending });
      var pts = new THREE.Points(geo, mat);
      pts.userData.noFit = true; pts.frustumCulled = false;
      root.add(pts);
      frames.push(function (f) {
        var a = geo.attributes.position.array;
        for (var i = 0; i < n; i++) {
          for (var k = 0; k < 3; k++) {
            a[i * 3 + k] += vel[i * 3 + k] * f.dt;
            var lo = c[k] - area[k] / 2, hi = c[k] + area[k] / 2;
            if (a[i * 3 + k] < lo) a[i * 3 + k] = hi; else if (a[i * 3 + k] > hi) a[i * 3 + k] = lo;
          }
        }
        geo.attributes.position.needsUpdate = true;
      });
      return pts;
    },
    THREE: THREE,
  };
  window.kit = kit;

  // ---------- labels, as Look3D draws them ----------
  var labelsEl = document.getElementById("labels"), linesEl = document.getElementById("lines");
  var colors = [["#fff3b8", "#e2c64a"], ["#ffd9e4", "#e58aa6"], ["#dff3d6", "#8cc47a"], ["#dbe8ff", "#7fa3e0"], ["#f0e0ff", "#b08ad9"], ["#d8f3f1", "#6cc2bb"]];
  var tags = new Map(), layout = new Map();
  function shownLabels() {
    var now = state.labelled.filter(function (id) { return state.lit.indexOf(id) >= 0 && parts.has(id); }).slice(0, 5);
    var room = Math.max(0, Math.min(4, 5 - now.length));
    var before = room > 0 ? state.labelled.filter(function (id) { return state.lit.indexOf(id) < 0 && parts.has(id); }).slice(-room) : [];
    return before.concat(now.filter(function (id) { return before.indexOf(id) < 0; }));
  }
  function syncTags() {
    var want = shownLabels();
    tags.forEach(function (t, id) { if (want.indexOf(id) < 0) { t.tag.remove(); t.line.remove(); t.dot.remove(); tags.delete(id); layout.delete(id); } });
    want.forEach(function (id) {
      var n = state.labelled.indexOf(id), c = colors[(n < 0 ? 0 : n) % colors.length];
      var t = tags.get(id);
      if (!t) {
        var tag = document.createElement("span"); tag.className = "tag"; tag.textContent = state.names[id] || id;
        tag.style.background = c[0]; tag.style.borderColor = c[1];
        labelsEl.appendChild(tag);
        var line = document.createElementNS("http://www.w3.org/2000/svg", "line"); line.setAttribute("class", "line"); linesEl.appendChild(line);
        var dot = document.createElementNS("http://www.w3.org/2000/svg", "circle"); dot.setAttribute("r", "4.5"); dot.setAttribute("class", "dot"); linesEl.appendChild(dot);
        t = { tag: tag, line: line, dot: dot }; tags.set(id, t);
      }
      var lit = state.lit.indexOf(id) >= 0;
      t.tag.classList.toggle("lit", lit); t.line.classList.toggle("lit", lit);
    });
  }
  var box = new THREE.Box3(), v = new THREE.Vector3();
  function screenOf(obj) {
    box.setFromObject(obj, true);
    if (box.isEmpty()) return null;
    box.getCenter(v).project(camera);
    return { x: (v.x * 0.5 + 0.5) * W, y: (-v.y * 0.5 + 0.5) * H };
  }
  var cornersLocal = [];
  function placeTags() {
    var top = H, bottom = 0;
    for (var i = 0; i < cornersLocal.length; i++) {
      var p = holder.localToWorld(cornersLocal[i].clone()).project(camera), y = (-p.y * 0.5 + 0.5) * H;
      top = Math.min(top, y); bottom = Math.max(bottom, y);
    }
    var topY = Math.max(40, Math.min(H - 140, top - 50)), bottomY = Math.max(topY + 60, Math.min(H - 50, bottom + 6));
    var panel = document.getElementById("panel");
    var bottomRight = panel && bottomY + 44 > panel.offsetTop - 6 ? panel.offsetLeft - 10 : W - 8;
    var pts = [], minY = H, maxY = 0;
    tags.forEach(function (t, id) { var p = screenOf(parts.get(id)); if (p) { pts.push({ id: id, t: t, p: p }); minY = Math.min(minY, p.y); maxY = Math.max(maxY, p.y); } });
    var mid = (minY + maxY) / 2, tops = [], bottoms = [];
    pts.forEach(function (r) {
      var prev = layout.get(r.id), tw = r.t.tag.offsetWidth;
      var side = prev ? prev.side : (r.p.y <= mid ? -1 : 1);
      if (side === -1 && r.p.y > mid + 50) side = 1;
      if (side === 1 && r.p.y < mid - 50) side = -1;
      if (side === 1 && bottomRight < W - 8 && r.p.x + tw / 2 > bottomRight) side = -1;
      r.tw = tw; r.x = r.p.x - tw / 2; r.side = side;
      (side === -1 ? tops : bottoms).push(r);
      if (!prev) layout.set(r.id, { x: r.x, y: 0, side: side }); else prev.side = side;
    });
    [[tops, topY, W - 8], [bottoms, bottomY, bottomRight]].forEach(function (row) {
      var list = row[0], y = row[1], right = row[2];
      list.sort(function (a, b) { return a.p.x - b.p.x; });
      for (var i = 0; i < list.length; i++) {
        list[i].x = Math.max(8, Math.min(right - list[i].tw, list[i].x));
        if (i > 0) list[i].x = Math.max(list[i].x, list[i - 1].x + list[i - 1].tw + 10);
      }
      var over = list.length ? list[list.length - 1].x + list[list.length - 1].tw - right : 0;
      if (over > 0) list.forEach(function (r) { r.x -= over; });
      list.forEach(function (r) {
        var L = layout.get(r.id);
        var nx = L.y === 0 ? r.x : L.x + (r.x - L.x) * 0.14, ny = L.y === 0 ? y : L.y + (y - L.y) * 0.14;
        L.x = nx; L.y = ny;
        r.t.tag.style.transform = "translate(" + nx + "px," + ny + "px)";
        var lx = Math.max(nx + 10, Math.min(nx + r.tw - 10, r.p.x));
        r.t.line.setAttribute("x1", lx); r.t.line.setAttribute("y1", list === tops ? ny + r.t.tag.offsetHeight : ny);
        r.t.line.setAttribute("x2", r.p.x); r.t.line.setAttribute("y2", r.p.y);
        r.t.dot.setAttribute("cx", r.p.x); r.t.dot.setAttribute("cy", r.p.y);
      });
    });
  }

  // ---------- turning by hand ----------
  var orbit = { theta: 0.62, phi: 1.2, dist: 10, touchedAt: 0, target: new THREE.Vector3() }, drag = null;
  function fromView(dir) {
    orbit.theta = Math.atan2(dir.x, dir.z);
    orbit.phi = Math.acos(Math.max(-0.999, Math.min(0.999, dir.y)));
  }
  function dirOf(theta, phi) {
    return new THREE.Vector3(Math.sin(phi) * Math.sin(theta), Math.cos(phi), Math.sin(phi) * Math.cos(theta));
  }
  function placeCamera() {
    camera.position.copy(dirOf(orbit.theta, orbit.phi).multiplyScalar(orbit.dist).add(orbit.target));
    camera.lookAt(orbit.target);
  }
  var ray = new THREE.Raycaster(), ndc = new THREE.Vector2();
  // Thin lines are hit only where they are, not a whole unit around them.
  ray.params.Line = { threshold: 0.01 };
  ray.params.Points = { threshold: 0.01 };

  // ---------- each sentence's view: the parts it explains in sight ----------
  // A self-check with no extra wait: when a sentence
  // starts, the camera goes to its planned view, and if the parts it names
  // are hidden from there (a dial over the movement, a case over a piston),
  // to the nearest angle that shows them; then in close enough to read.
  var probe = new THREE.Raycaster();
  probe.params.Line = { threshold: 0.01 };
  probe.params.Points = { threshold: 0.01 };
  function owner(o) {
    while (o) { if (o.userData && o.userData.partId) return o.userData.partId; o = o.parent; }
    return null;
  }
  function seenFrom(dir, target, dist, ids) {
    var eye = dir.clone().multiplyScalar(dist).add(target), seen = 0, total = 0;
    ids.forEach(function (id) {
      surfacePoints(parts.get(id), 8).forEach(function (pt) {
        total++;
        var to = pt.clone().sub(eye), far = to.length();
        probe.set(eye, to.normalize());
        probe.far = far + 0.05;
        var hits = probe.intersectObject(holder, true);
        for (var i = 0; i < hits.length; i++) {
          var o = hits[i].object;
          // Light and glass hide nothing (a black hole's glowing ring was
          // taken for a wall, and the camera turned off the film's view).
          if (!o.visible || o.isPoints || o.isLine || (o.material && (o.material.visible === false || o.material.transparent || o.material.blending === THREE.AdditiveBlending))) continue;
          if (owner(o) === id || hits[i].distance >= far - 0.05) { seen++; }
          break;
        }
        if (!hits.length) seen++;
      });
    });
    return total ? seen / total : 1;
  }
  /// Points on a part's own surface (the middle of its box can be empty
  /// space: the hole of a ring), spread over its meshes.
  function surfacePoints(obj, count) {
    var meshes = [];
    obj.traverse(function (o) { if (o.isMesh && o.geometry && o.geometry.attributes.position) meshes.push(o); });
    var pts = [], v3 = new THREE.Vector3();
    for (var k = 0; k < count && meshes.length; k++) {
      var m = meshes[k % meshes.length], pos = m.geometry.attributes.position;
      var i = Math.floor(((k * 7919) % 1000) / 1000 * pos.count);
      pts.push(v3.fromBufferAttribute(pos, i).clone().applyMatrix4(m.matrixWorld));
    }
    return pts;
  }
  var focus = null;
  function planFocus() {
    var ids = state.lit.filter(function (id) { return parts.has(id); });
    var want = state.views[state.seg];
    var base = want ? new THREE.Vector3(want[0], want[1], want[2]).normalize() : dirOf(orbit.theta, orbit.phi);
    if (!ids.length) { focus = { dir: want ? base : null, target: new THREE.Vector3(), dist: orbit.base, at: performance.now() }; return; }
    scene.updateMatrixWorld(true);
    var box = new THREE.Box3();
    ids.forEach(function (id) { box.union(new THREE.Box3().setFromObject(parts.get(id), true)); });
    var c = box.getCenter(new THREE.Vector3()), radius = box.getBoundingSphere(new THREE.Sphere()).radius || 1;
    // Toward the explained parts, keeping some of the whole in frame.
    var target = c.clone().multiplyScalar(0.7);
    var dist = Math.max(orbit.base * 0.65, Math.min(orbit.base, (radius / Math.sin(THREE.MathUtils.degToRad(17.5))) * 2.2));
    var best = base, bestScore = seenFrom(base, target, dist, ids);
    // In space the planned view is the point (a black hole edge on), and
    // light hides nothing.
    if (bestScore < 0.75 && finish.uniforms.space.value < 0.5) {
      var th0 = Math.atan2(base.x, base.z), ph0 = Math.acos(Math.max(-0.999, Math.min(0.999, base.y)));
      [[35, 0], [-35, 0], [70, 0], [-70, 0], [0, -30], [0, 30], [110, 0], [-110, 0], [180, 0], [0, -60]].forEach(function (d) {
        var ph = Math.max(0.08, Math.min(Math.PI - 0.08, ph0 + THREE.MathUtils.degToRad(d[1])));
        var dir = dirOf(th0 + THREE.MathUtils.degToRad(d[0]), ph);
        var sc = seenFrom(dir, target, dist, ids);
        if (sc > bestScore + 0.05) { best = dir; bestScore = sc; }
      });
      post({ log: "seg " + state.seg + ": " + ids.join(",") + " hidden from the planned view; turned to see " + Math.round(bestScore * 100) + "%" });
    }
    focus = { dir: best, target: target, dist: dist, at: performance.now() };
  }
  function partAt(e) {
    ndc.set((e.clientX / W) * 2 - 1, -(e.clientY / H) * 2 + 1);
    ray.setFromCamera(ndc, camera);
    var hits = ray.intersectObject(holder, true);
    for (var i = 0; i < hits.length; i++) { var id = hits[i].object.userData.partId; if (id) return id; }
    return null;
  }
  var canvas = renderer.domElement, hoverEl = document.getElementById("hover");
  canvas.addEventListener("pointerdown", function (e) { drag = { x: e.clientX, y: e.clientY, sx: e.clientX, sy: e.clientY }; orbit.touchedAt = performance.now(); canvas.setPointerCapture(e.pointerId); });
  canvas.addEventListener("pointermove", function (e) {
    if (drag) {
      orbit.theta -= (e.clientX - drag.x) * 0.008;
      orbit.phi = Math.max(0.08, Math.min(Math.PI - 0.08, orbit.phi - (e.clientY - drag.y) * 0.008));
      drag.x = e.clientX; drag.y = e.clientY; orbit.touchedAt = performance.now();
      return;
    }
    var id = partAt(e);
    canvas.style.cursor = id ? "pointer" : "grab";
    if (id) { hoverEl.style.display = "block"; hoverEl.textContent = (state.names[id] || id) + " · click to ask"; hoverEl.style.transform = "translate(" + (e.clientX + 14) + "px," + (e.clientY + 12) + "px)"; }
    else hoverEl.style.display = "none";
  });
  canvas.addEventListener("pointerup", function (e) {
    if (drag && Math.hypot(e.clientX - drag.sx, e.clientY - drag.sy) < 5) { var id = partAt(e); if (id) post({ ask: id }); }
    drag = null;
  });
  canvas.addEventListener("pointerleave", function () { hoverEl.style.display = "none"; });
  canvas.addEventListener("wheel", function (e) { e.preventDefault(); orbit.dist = Math.max(orbit.base * 0.4, Math.min(orbit.base * 2.5, orbit.dist * (1 + e.deltaY * 0.001))); orbit.touchedAt = performance.now(); }, { passive: false });
  document.getElementById("moving").addEventListener("click", function () { state.moving = !state.moving; this.classList.toggle("on", state.moving); });
  document.getElementById("close").addEventListener("click", function () { post({ close: true }); });

  // ---------- building and running ----------
  /// What the scene is made of, not the cards light is drawn on.
  function fitBox(obj) {
    var boxes = [], big = 0;
    obj.traverse(function (o) {
      if (!o.isMesh || !o.geometry) return;
      for (var p = o; p; p = p.parent) if (p.userData && p.userData.noFit) return;
      // A backdrop (a sphere or box seen from inside: a sky, a starfield) is
      // never what the view is about: framed on it, a black hole shrank to
      // a dot inside a black disc (2026-11-05).
      var ms = Array.isArray(o.material) ? o.material : [o.material];
      if (ms.some(function (m) { return m && m.side === THREE.BackSide; })) return;
      if (!o.geometry.boundingBox) o.geometry.computeBoundingBox();
      var wb = o.geometry.boundingBox.clone().applyMatrix4(o.matrixWorld);
      var r = wb.getSize(new THREE.Vector3()).length();
      boxes.push([wb, r]);
      big = Math.max(big, r);
    });
    // Specks far smaller than the main thing (stars, dust scattered round
    // it) never set the frame: Saturn shrank to a dot inside its own
    // scattered stars (2026-11-06). Small parts on the thing sit inside
    // its box anyway.
    var b = new THREE.Box3();
    boxes.forEach(function (x) { if (x[1] >= big * 0.03) b.union(x[0]); });
    return b;
  }
  var t0 = performance.now(), last = t0, lastPoints = 0, built = false, building = false;
  // One picture of the scene as drawn, a moment after it is ready, for
  // Jelly to check its own design against the real thing (2026-11-05).
  var readyAt = 0, snapped = false;
  function snapshot() {
    try {
      var src = renderer.domElement, w = 768, h = Math.round(w * src.height / src.width);
      var cv = document.createElement("canvas"); cv.width = w; cv.height = h;
      var cx = cv.getContext("2d");
      cx.fillStyle = "#6b7280"; cx.fillRect(0, 0, w, h);
      cx.drawImage(src, 0, 0, w, h);
      post({ snapshot: cv.toDataURL("image/jpeg", 0.8) });
    } catch (e) { post({ log: "snapshot failed: " + (e && e.message ? e.message : e) }); }
  }
  function build(msg) {
    state.names = msg.names || {};
    state.backdrop = !!msg.backdrop;
    state.views = msg.views || {};
    document.getElementById("title").textContent = msg.title || "";
    try {
      new Function("THREE", "kit", msg.code)(THREE, kit);
    } catch (e) {
      post({ error: "build: " + (e && e.message ? e.message : String(e)) });
      return;
    }
    // Centred and scaled to fit, whatever units the code used.
    scene.updateMatrixWorld(true);
    var b = fitBox(root);
    // A bare landscape has nothing to fit: the size the world was given.
    // A world is framed on the size it was given (what the view is about),
    // not on the sea or land that runs to the horizon.
    if (world && (world.size || b.isEmpty())) { var half = (world.size || 40) / 2; b.set(new THREE.Vector3(-half, 0, -half), new THREE.Vector3(half, half * 0.4, half)); }
    if (b.isEmpty() || parts.size === 0) { post({ error: "empty scene (" + parts.size + " parts)" }); return; }
    var size = b.getSize(new THREE.Vector3()), mid = b.getCenter(new THREE.Vector3());
    root.position.sub(mid);
    holder.scale.setScalar(4 / Math.max(size.x, size.y, size.z, 0.001));
    scene.updateMatrixWorld(true);
    holder.traverse(function (o) { if (o.isMesh) { o.castShadow = !(o.material && o.material.transparent); o.receiveShadow = true; } });
    var whole = fitBox(holder), inv = holder.matrixWorld.clone().invert();
    parts.forEach(function (obj) {
      var l = new THREE.Box3().setFromObject(obj, true).applyMatrix4(inv);
      for (var k = 0; k < 8; k++) cornersLocal.push(new THREE.Vector3(k & 1 ? l.max.x : l.min.x, k & 2 ? l.max.y : l.min.y, k & 4 ? l.max.z : l.min.z));
    });
    var radius = whole.getBoundingSphere(new THREE.Sphere()).radius || 2.5;
    // A world's view is on its given size (scaled to 4 above), not on all
    // the water and land around it.
    if (world) radius = 2.3;
    orbit.base = orbit.dist = (radius / Math.sin(THREE.MathUtils.degToRad(35 / 2))) * 0.8;
    fromView(startView || new THREE.Vector3(0.55, 0.32, 0.77).normalize());
    // In a world the haze closes in toward the horizon, as in the sky.
    if (world && world.fog > 0) scene.fog = new THREE.FogExp2(world.horizon.clone(), (0.1 + world.fog * 0.3) / orbit.base);
    if (world) { sun.shadow.camera.left = sun.shadow.camera.bottom = -orbit.base; sun.shadow.camera.right = sun.shadow.camera.top = orbit.base; sun.shadow.camera.far = orbit.base * 8; sun.shadow.camera.updateProjectionMatrix(); }
    built = true;
    placeCamera();
    planFocus();
    readyAt = performance.now();
    post({ ready: true, parts: Array.from(parts.keys()) });
  }
  function tick(now) {
    var dt = Math.min(0.05, (now - last) / 1000); last = now;
    if (built) {
      var t = (now - t0) / 1000, segT = (now - state.segAt) / 1000;
      if (state.moving) {
        for (var i = 0; i < frames.length; i++) {
          try { frames[i]({ t: t, dt: dt, seg: state.seg, segT: segT }); } catch (e) { post({ error: "frame: " + e.message }); frames.splice(i, 1); i--; }
        }
      }
      // The sentence's view and focus, unless they turned it by hand since
      // the sentence began (it waits for the next one then).
      if (focus && orbit.touchedAt < focus.at && !drag) {
        var k = Math.min(1, dt * 2);
        if (focus.dir) {
          var th = Math.atan2(focus.dir.x, focus.dir.z), ph = Math.acos(Math.max(-0.999, Math.min(0.999, focus.dir.y)));
          var d = th - orbit.theta; while (d > Math.PI) d -= Math.PI * 2; while (d < -Math.PI) d += Math.PI * 2;
          orbit.theta += d * k; orbit.phi += (ph - orbit.phi) * k;
        }
        orbit.target.lerp(focus.target, k);
        orbit.dist += (focus.dist - orbit.dist) * k;
      }
      var flying = fly && now - fly.at < 250 && now - orbit.touchedAt > 3000 && !drag;
      // The lens goes back once nothing flies.
      if (!flying && camera.fov !== 35) { camera.fov = 35; camera.updateProjectionMatrix(); }
      if (flying) {
        if (fly.dist != null) orbit.dist = orbit.base * fly.dist;
        if (fly.dir) fromView(fly.dir);
        if (fly.fov != null && Math.abs(camera.fov - fly.fov) > 0.01) { camera.fov = fly.fov; camera.updateProjectionMatrix(); }
      } else if ((!focus || !focus.dir) && now - orbit.touchedAt > 6000 && !drag) {
        holder.rotation.y = 0.2 * Math.sin(t / 4);
      }
      placeCamera();
      // In a world the eye never goes under the ground or the sea.
      if (world && grounds.length) {
        var lc = root.worldToLocal(camera.position.clone()), gh = -Infinity;
        for (var gi = 0; gi < grounds.length; gi++) gh = Math.max(gh, grounds[gi].at(lc.x, lc.z));
        var clear = (world.size || 40) * 0.05;
        if (gh > -Infinity && lc.y < gh + clear) { lc.y = gh + clear; camera.position.copy(root.localToWorld(lc)); }
      }
      // A world is seen as someone standing in it sees it: looking out,
      // at most gently down, so the horizon and sky stay in the frame.
      if (world) {
        var look = orbit.target.clone(), flat = Math.hypot(look.x - camera.position.x, look.z - camera.position.z);
        look.y = Math.max(look.y, camera.position.y - flat * 0.18);
        camera.lookAt(look);
      }
      for (var bi = 0; bi < beforeRender.length; bi++) beforeRender[bi]();
      for (var fi = 0; fi < faces.length; fi++) {
        var fo = faces[fi];
        if (!fo.parent) continue;
        fo.parent.getWorldQuaternion(faceQ);
        fo.quaternion.copy(faceQ.invert().multiply(camera.quaternion));
      }
      if (world) sun.position.copy(world.sunDir).multiplyScalar(orbit.base * 3);
      else sun.position.copy(new THREE.Vector3(-0.55, 0.75, 0.35).applyQuaternion(camera.quaternion).multiplyScalar(camera.position.length() * 0.9).add(camera.position));
      // No glow on the part being said (a whole black
      // dial once turned maroon): its label lights up and the pointer goes to it.
      renderer.setRenderTarget(target); renderer.clear(); renderer.render(scene, camera);
      renderer.setRenderTarget(null); renderer.render(finishScene, finishCam);
      if (!snapped && readyAt && now - readyAt > 2500) { snapped = true; snapshot(); }
      placeTags();
      if (now - lastPoints > 150) {
        lastPoints = now;
        var pts = {};
        parts.forEach(function (obj, id) { var p = screenOf(obj); if (p) pts[id] = p; });
        post({ points: pts });
      }
    }
    requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);

  window.addEventListener("message", function (e) {
    if (!e.data || !e.data.lookParent) return;
    var m = e.data;
    if (m.hello) post({ loaded: true });
    if (m.build && !built && !building) {
      // Real models first (their pictures load as they are read), then the
      // scene's code, which asks for them by name.
      building = true;
      var ids = Object.keys(m.assets || {});
      Promise.all(ids.map(function (id) {
        return new THREE.ObjectLoader().parseAsync(m.assets[id]).then(function (obj) { readyAssets[id] = obj; }).catch(function (e) { post({ log: "asset " + id + " unreadable: " + (e && e.message ? e.message : e) }); });
      })).then(function () { build(m); });
    }
    if (m.seg !== undefined) {
      var changed = m.seg !== state.seg || (m.lit || []).join("|") !== state.lit.join("|");
      if (m.seg !== state.seg) state.segAt = performance.now();
      state.seg = m.seg; state.lit = m.lit || []; state.labelled = m.labelled || [];
      syncTags();
      if (changed && built) planFocus();
    }
  });
  post({ loaded: true });
})();
