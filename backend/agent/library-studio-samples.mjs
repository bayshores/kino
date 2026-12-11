// Playable studio sample scripts and op builders for the Library screen's studio capabilities
// (backend/agent/library-catalog.mjs). Pure Canvas 2D projection keeps previews deterministic and
// fast on every machine, with no network or WebGL requirement.
import { effectDefaults } from "../../engine/effects/catalog.js";

const SCRIPT_3D_SCENE = `export default function setup(layer) {
  const ctx = layer.canvas.getContext("2d");
  const verts = [
    [-1,-1,-1],[1,-1,-1],[1,1,-1],[-1,1,-1],
    [-1,-1,1],[1,-1,1],[1,1,1],[-1,1,1],
  ];
  const faces = [
    { idx: [0,1,2,3], base: [247, 212, 23] },
    { idx: [4,5,6,7], base: [242, 240, 234] },
    { idx: [0,1,5,4], base: [214, 178, 36] },
    { idx: [2,3,7,6], base: [78, 84, 96] },
    { idx: [1,2,6,5], base: [255, 138, 61] },
    { idx: [0,3,7,4], base: [56, 62, 74] },
  ];
  return function draw(frame) {
    const { width: w, height: h, time: t } = frame;
    const bg = ctx.createRadialGradient(w * 0.5, h * 0.42, 30, w * 0.5, h * 0.5, w * 0.65);
    bg.addColorStop(0, "#1D2129");
    bg.addColorStop(1, "#090B0E");
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, w, h);

    // Perspective floor grid.
    ctx.strokeStyle = "rgba(247, 212, 23, 0.14)";
    ctx.lineWidth = 1;
    const horizon = h * 0.68;
    for (let i = -8; i <= 8; i++) {
      ctx.beginPath();
      ctx.moveTo(w * 0.5 + i * 32, horizon);
      ctx.lineTo(w * 0.5 + i * 165, h + 20);
      ctx.stroke();
    }
    for (let r = 0; r < 6; r++) {
      const y = horizon + Math.pow(r / 5, 1.7) * (h - horizon);
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }

    // Orbiting studio ring behind the cube.
    const ry = t * 1.15;
    const rx = 0.48 + Math.sin(t * 0.9) * 0.18;
    const project = (x, y, z) => {
      const x1 = x * Math.cos(ry) - z * Math.sin(ry);
      const z1 = x * Math.sin(ry) + z * Math.cos(ry);
      const y2 = y * Math.cos(rx) - z1 * Math.sin(rx);
      const z2 = y * Math.sin(rx) + z1 * Math.cos(rx);
      const d = 4.6 / (4.6 - z2);
      return { x: w * 0.5 + x1 * 112 * d, y: h * 0.44 + y2 * 112 * d, z: z2 };
    };

    ctx.strokeStyle = "rgba(247, 212, 23, 0.55)";
    ctx.lineWidth = 2.5;
    ctx.beginPath();
    for (let i = 0; i <= 64; i++) {
      const a = (i / 64) * Math.PI * 2;
      const p = project(Math.cos(a) * 1.85, Math.sin(a) * 0.35, Math.sin(a) * 1.85);
      if (i === 0) ctx.moveTo(p.x, p.y);
      else ctx.lineTo(p.x, p.y);
    }
    ctx.stroke();

    const pts = verts.map(([x, y, z]) => project(x, y + Math.sin(t * 2) * 0.12, z));
    const sorted = faces.map((f) => {
      const poly = f.idx.map((i) => pts[i]);
      const depth = poly.reduce((sum, p) => sum + p.z, 0) / 4;
      return { poly, depth, base: f.base };
    }).sort((a, b) => a.depth - b.depth);

    for (const face of sorted) {
      const shade = Math.max(0.45, Math.min(1.15, 0.78 + face.depth * 0.22));
      const [r, g, b] = face.base.map((c) => Math.min(255, Math.round(c * shade)));
      ctx.fillStyle = "rgb(" + r + "," + g + "," + b + ")";
      ctx.strokeStyle = "rgba(10, 12, 16, 0.75)";
      ctx.lineWidth = 2;
      ctx.beginPath();
      face.poly.forEach((p, idx) => (idx === 0 ? ctx.moveTo(p.x, p.y) : ctx.lineTo(p.x, p.y)));
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
    }
  };
}`;

const SCRIPT_3D_MODEL = `export default function setup(layer) {
  const ctx = layer.canvas.getContext("2d");
  return function draw(frame) {
    const { width: w, height: h, time: t } = frame;
    const bg = ctx.createLinearGradient(0, 0, 0, h);
    bg.addColorStop(0, "#141820");
    bg.addColorStop(1, "#080A0D");
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, w, h);

    // Turntable pedestal ellipses.
    const cx = w * 0.5;
    const cy = h * 0.7;
    ctx.fillStyle = "rgba(247, 212, 23, 0.08)";
    ctx.beginPath();
    ctx.ellipse(cx, cy + 16, 220, 48, 0, 0, Math.PI * 2);
    ctx.fill();
    ctx.strokeStyle = "rgba(242, 240, 234, 0.24)";
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.ellipse(cx, cy, 185, 38, 0, 0, Math.PI * 2);
    ctx.stroke();

    // Rotating 8-sided studio monolith prism.
    const angle = t * 1.1;
    const sides = 8;
    const radius = 112;
    const topY = h * 0.24;
    const botY = cy - 12;
    const ring = (y, rScale) => Array.from({ length: sides }, (_, i) => {
      const a = angle + (i / sides) * Math.PI * 2;
      return { x: cx + Math.cos(a) * radius * rScale, y: y + Math.sin(a) * 26 * rScale, z: Math.sin(a) };
    });
    const top = ring(topY, 0.86);
    const bot = ring(botY, 1.0);
    const quads = [];
    for (let i = 0; i < sides; i++) {
      const j = (i + 1) % sides;
      const z = (top[i].z + top[j].z) / 2;
      quads.push({ i, j, z });
    }
    quads.sort((a, b) => a.z - b.z);
    for (const q of quads) {
      if (q.z < -0.18) continue;
      const light = Math.max(0.22, Math.min(1, 0.55 + q.z * 0.45));
      const warm = Math.max(0, Math.cos(angle + (q.i / sides) * Math.PI * 2 - 0.8));
      const r = Math.round(48 + light * 165 + warm * 42);
      const g = Math.round(52 + light * 155 + warm * 24);
      const b = Math.round(62 + light * 140 - warm * 30);
      ctx.fillStyle = "rgb(" + Math.min(255, r) + "," + Math.min(255, g) + "," + Math.min(255, b) + ")";
      ctx.beginPath();
      ctx.moveTo(top[q.i].x, top[q.i].y);
      ctx.lineTo(top[q.j].x, top[q.j].y);
      ctx.lineTo(bot[q.j].x, bot[q.j].y);
      ctx.lineTo(bot[q.i].x, bot[q.i].y);
      ctx.closePath();
      ctx.fill();
    }
    ctx.fillStyle = "#F7D417";
    ctx.beginPath();
    top.forEach((p, idx) => (idx === 0 ? ctx.moveTo(p.x, p.y) : ctx.lineTo(p.x, p.y)));
    ctx.closePath();
    ctx.fill();

    // Sweeping rim highlight bar.
    const sweep = ((t * 0.45) % 1) * w;
    const beam = ctx.createLinearGradient(sweep - 90, 0, sweep + 90, 0);
    beam.addColorStop(0, "rgba(255,255,255,0)");
    beam.addColorStop(0.5, "rgba(247,212,23,0.16)");
    beam.addColorStop(1, "rgba(255,255,255,0)");
    ctx.fillStyle = beam;
    ctx.fillRect(0, 0, w, h);
  };
}`;

const SCRIPT_RIVE_RIG = `export default function setup(layer) {
  const ctx = layer.canvas.getContext("2d");
  return function draw(frame) {
    const { width: w, height: h, time: t } = frame;
    ctx.fillStyle = "#11141B";
    ctx.fillRect(0, 0, w, h);

    // Subtle rigged state-machine arc ring.
    const cx = w * 0.5;
    const cy = h * 0.52;
    const bounce = Math.sin(t * 4.2) * 14;
    const tilt = Math.sin(t * 2.1) * 0.14;
    const wave = Math.sin(t * 6.5) * 0.45 - 0.5;
    const blink = (t % 2.2) > 2.04 ? 0.12 : 1;

    ctx.strokeStyle = "rgba(66, 192, 182, 0.25)";
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.arc(cx, cy, 175, 0, Math.PI * 2);
    ctx.stroke();
    ctx.strokeStyle = "#42C0B6";
    ctx.lineWidth = 4;
    ctx.beginPath();
    ctx.arc(cx, cy, 175, -Math.PI * 0.5, -Math.PI * 0.5 + ((t * 0.65) % 1) * Math.PI * 2);
    ctx.stroke();

    // Shadow under character.
    ctx.fillStyle = "rgba(0, 0, 0, 0.38)";
    ctx.beginPath();
    ctx.ellipse(cx, cy + 128, 76 - bounce * 0.4, 14, 0, 0, Math.PI * 2);
    ctx.fill();

    // Articulated rigged body + waving arm + expressive face.
    ctx.save();
    ctx.translate(cx, cy + bounce);
    ctx.rotate(tilt);

    // Right waving arm bone.
    ctx.save();
    ctx.translate(74, 8);
    ctx.rotate(wave);
    ctx.strokeStyle = "#F7D417";
    ctx.lineWidth = 22;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(54, -44);
    ctx.stroke();
    ctx.restore();

    // Left resting arm bone.
    ctx.save();
    ctx.translate(-74, 12);
    ctx.rotate(-tilt * 1.3);
    ctx.strokeStyle = "#F7D417";
    ctx.lineWidth = 22;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(-42, 34);
    ctx.stroke();
    ctx.restore();

    // Torso capsule.
    ctx.fillStyle = "#F2F0EA";
    ctx.beginPath();
    ctx.roundRect(-84, -92, 168, 178, 56);
    ctx.fill();

    // Visor screen.
    ctx.fillStyle = "#12151C";
    ctx.beginPath();
    ctx.roundRect(-60, -56, 120, 74, 24);
    ctx.fill();

    // Blinking expressive eyes.
    ctx.fillStyle = "#42C0B6";
    const eyeH = 24 * blink;
    ctx.beginPath();
    ctx.roundRect(-34, -22 - eyeH / 2, 18, Math.max(3, eyeH), 9);
    ctx.roundRect(16, -22 - eyeH / 2, 18, Math.max(3, eyeH), 9);
    ctx.fill();

    // Antenna spring bone.
    ctx.strokeStyle = "#F2F0EA";
    ctx.lineWidth = 6;
    ctx.beginPath();
    ctx.moveTo(0, -92);
    ctx.quadraticCurveTo(Math.sin(t * 4.2) * 18, -124, Math.sin(t * 4.2) * 26, -142);
    ctx.stroke();
    ctx.fillStyle = "#FF7D3D";
    ctx.beginPath();
    ctx.arc(Math.sin(t * 4.2) * 26, -144, 12, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  };
}`;

const SCRIPT_BEAT_WAVE = `export default function setup(layer) {
  const ctx = layer.canvas.getContext("2d");
  return function draw(frame) {
    const { width: w, height: h, time: t } = frame;
    ctx.clearRect(0, 0, w, h);
    const bars = 36;
    const beat = (t * 2) % 1;
    const hit = Math.exp(-beat * 6);
    const pad = 40;
    const gap = 8;
    const bw = (w - pad * 2 - gap * (bars - 1)) / bars;
    for (let i = 0; i < bars; i++) {
      const norm = i / (bars - 1);
      const env = Math.sin(norm * Math.PI);
      const wave = 0.3 + 0.7 * Math.abs(Math.sin(t * 7 + i * 0.55));
      const bh = Math.max(8, (18 + wave * 62 * env) * (0.65 + hit * 0.55));
      const x = pad + i * (bw + gap);
      const y = h - 22 - bh;
      ctx.fillStyle = hit > 0.45 && Math.abs(norm - 0.5) < 0.25 ? "#F7D417" : "rgba(242, 240, 234, 0.82)";
      ctx.fillRect(x, y, bw, bh);
    }
  };
}`;

/** Builds the map of studio sample builders for libraryCatalog's studio entries. */
export function createStudioSamples({ W, H, rect, picture, SHOT_A, SHOT_B, CLIP, WORD, anim }) {
  // Ball trajectory matching drawClipFrame in library-media.mjs so the object-tracking sample
  // locks its reticle and callout badge directly onto the rolling ball in clip.mp4.
  function ballTrackAnim(layer, offsetX, offsetY) {
    const duration = 3.6;
    const steps = 24;
    const keys = Array.from({ length: steps + 1 }, (_, index) => {
      const share = index / steps;
      const t = share * duration;
      const cx = (t / 4) * W * 1.1 - W * 0.05;
      const cy = H * 0.66 - Math.abs(Math.sin(t * 4)) * H * 0.08;
      return {
        t: Number(share.toFixed(4)),
        value: { x: Number((cx + offsetX).toFixed(1)), y: Number((cy + offsetY).toFixed(1)) },
      };
    });
    return {
      op: "add_animation",
      layer,
      animation: {
        kind: "custom",
        start: 0,
        duration,
        easing: "linear",
        from: keys[0].value,
        to: keys[keys.length - 1].value,
        keys,
      },
    };
  }

  return {
    "3d-scene": () => ({
      ops: [{ op: "add_layer", layerType: "script", name: "3d-sculpture", properties: { x: 0, y: 0, width: W, height: H, script: SCRIPT_3D_SCENE } }],
      duration: 3.6,
      still: 1.3,
    }),
    "3d-model": () => ({
      ops: [{ op: "add_layer", layerType: "script", name: "turntable", properties: { x: 0, y: 0, width: W, height: H, script: SCRIPT_3D_MODEL } }],
      duration: 3.6,
      still: 1.1,
    }),
    "rive-animation": () => ({
      ops: [{ op: "add_layer", layerType: "script", name: "rive-rig", properties: { x: 0, y: 0, width: W, height: H, script: SCRIPT_RIVE_RIG } }],
      duration: 3.2,
      still: 1.2,
    }),
    "hand-drawn-pen": () => ({
      ops: [
        rect("ground", { x: 0, y: 0, width: W, height: H, fill: "#111318" }),
        { ...WORD("INKED", 148), properties: { ...WORD("INKED", 148).properties, x: 185, y: 120, fill: "#F4F2EC" } },
        {
          op: "add_layer",
          layerType: "path",
          name: "ink-stroke",
          properties: {
            x: 150, y: 280, width: 660, height: 150,
            path: "M 18 90 C 170 18 330 132 490 54 C 555 24 610 42 642 32 M 60 128 C 240 94 430 122 612 88",
            fillEnabled: false, stroke: "#F7D417", strokeWidth: 8,
            penSize: 13, penThinning: 0.62, penTaperStart: 0.18, penTaperEnd: 0.34,
            penJitter: 1.6, penBoil: 8, penOrder: "sequence",
          },
        },
        anim("ink-stroke", "trim", 0.25, 1.4, { easing: "smooth" }),
      ],
      duration: 3,
      still: 1.75,
    }),
    "hatch-fill": () => ({
      ops: [
        rect("ground", { x: 0, y: 0, width: W, height: H, fill: "#F4EFE6" }),
        {
          op: "add_layer",
          layerType: "star",
          name: "hatched-emblem",
          properties: {
            x: W / 2 - 175, y: H / 2 - 175, width: 350, height: 350,
            spikes: 6, starThickness: 0.56, roundCorners: 18,
            fill: "#FF5C35", fillStyle: "crosshatch", hatchGap: 14, hatchAngle: -36, hatchSize: 4,
            penBoil: 8, stroke: "#141414", strokeWidth: 4, penSize: 6,
          },
        },
        {
          op: "add_animation", layer: "hatched-emblem", start: 0.2, duration: 1.3, easing: "smooth",
          from: { hatchGap: 44, rotation: -18 }, to: { hatchGap: 14, rotation: 0 },
        },
      ],
      duration: 3,
      still: 1.6,
    }),
    "frame-poses": () => ({
      ops: [
        rect("ground", { x: 0, y: 0, width: W, height: H, fill: "#0D1016" }),
        {
          op: "add_layer",
          layerType: "path",
          name: "pose-wave",
          properties: {
            x: 140, y: 120, width: 680, height: 300,
            path: "M 20 180 C 170 40 310 270 470 110 C 560 40 620 140 660 95",
            fillEnabled: false, stroke: "#42C0B6", strokeWidth: 10,
            penSize: 16, penThinning: 0.5, penTaperStart: 0.2, penTaperEnd: 0.28, penBoil: 6,
            poses: {
              paths: [
                "M 20 180 C 170 40 310 270 470 110 C 560 40 620 140 660 95",
                "M 20 130 C 190 250 320 40 480 185 C 560 250 615 80 660 155",
                "M 20 205 C 160 110 340 190 465 75 C 555 20 625 215 660 120",
              ],
              every: 0.25,
              loop: "pingpong",
            },
          },
        },
      ],
      duration: 2.8,
      still: 1.1,
    }),
    "line-art-trace": () => ({
      ops: [
        SHOT_A,
        {
          op: "add_animation", layer: "shot-a", effect: "edge-lines", start: 0.3, duration: 2.2, easing: "smooth",
          from: { ...effectDefaults("edge-lines", { neutral: true }), color: "#FFE14D", dim: 0.1 },
          parameters: { ...effectDefaults("edge-lines"), color: "#FFE14D", dim: 0.72, width: 4, threshold: 0.025 },
        },
      ],
      duration: 3,
      still: 1.8,
    }),
    "subject-cutout": () => ({
      ops: [
        SHOT_B,
        {
          op: "add_layer", layerType: "text", name: "depth-word",
          properties: { text: "DEPTH", fontSize: 186, fontWeight: 900, fill: "#F7D417", x: 30, y: 150, width: 900, height: 240, textAlign: "center" },
        },
        picture("logo", {
          x: W / 2 - 145, y: H / 2 - 145, width: 290, height: 290,
          shadows: [{ color: "#7FE3FF", x: 0, y: 0, blur: 28, opacity: 0.9 }],
        }),
        anim("logo", "scale", 0.2, 2.2, { from: 0.92, to: 1.08, easing: "smooth" }),
      ],
      duration: 2.8,
      still: 1.4,
    }),
    "object-tracking": () => ({
      ops: [
        CLIP,
        { op: "add_layer", layerType: "rectangle", name: "track-box", properties: { x: -87, y: 317, width: 78, height: 78, fillEnabled: false, stroke: "#F7D417", strokeWidth: 4 } },
        { op: "add_layer", layerType: "rectangle", name: "track-pill", properties: { x: -110, y: 274, width: 124, height: 34, fill: "#F7D417" } },
        { op: "add_layer", layerType: "text", name: "track-label", properties: { text: "TRACKED", fontSize: 18, fontWeight: 800, fill: "#121212", x: -110, y: 280, width: 124, height: 28, textAlign: "center" } },
        ballTrackAnim("track-box", -39, -39),
        ballTrackAnim("track-pill", -62, -82),
        ballTrackAnim("track-label", -62, -76),
      ],
      duration: 3.6,
      still: 1.7,
    }),
    "screen-recording": () => ({
      ops: [CLIP, { op: "move", name: "screen-recording", id: "piece", layer: "clip", zoom: 2, at: 0.2 }],
      duration: 4,
      still: 1.4,
    }),
    "optical-flow": () => ({
      ops: [
        { ...CLIP, properties: { ...CLIP.properties, mediaMotionBlur: 180 } },
        { op: "add_animation", layer: "clip", preset: "speed", start: 0.2, duration: 2.6, from: 2.2, to: 0.35, easing: "smooth" },
        rect("speed-tag", { x: 44, y: 42, width: 170, height: 42, fill: "#0A0A0A", opacity: 0.82 }),
        { op: "add_layer", layerType: "text", name: "speed-word", properties: { text: "0.35x FLOW", fontSize: 20, fontWeight: 700, fill: "#F7D417", x: 58, y: 50, width: 150, height: 30 } },
      ],
      duration: 3.2,
      still: 1.8,
    }),
    "voice-and-beats": () => ({
      ops: [
        SHOT_B,
        {
          op: "move", name: "caption-words", id: "piece", at: 0.2,
          words: [{ text: "Cut", at: 0.3 }, { text: "right on", at: 1.0 }, { text: "every beat.", at: 1.8, end: 3.0 }],
          highlight: "active", fill: "#FFFFFF", accent: "#121212", activeBackground: "#F7D417", activeScale: 1.08, saidOpacity: 0.65, unsaidOpacity: 0.65,
        },
        { op: "add_layer", layerType: "script", name: "beat-wave", properties: { x: 0, y: H - 150, width: W, height: 150, script: SCRIPT_BEAT_WAVE } },
      ],
      duration: 3.2,
      still: 1.25,
    }),
  };
}
