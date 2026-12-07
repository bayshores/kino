// Real-time 3D sculptural 35mm chrome Mobius film loop matching scripts/icon-art.py.
// Lazy-loads Three.js inside useEffect with clean fallback to kino-loop.png, continuous
// sprocket travel along the endless Mobius ribbon, 1-bounce chrome self-reflection,
// dual-theme studio lighting (dark obsidian and light editorial negative-fill), and
// strict 0-RAF / 0-CPU pausing when hidden, offscreen, still, or reduced motion.
import React, { useEffect, useRef, useState } from "react";
import "./chromeLoop3D.css";
import kinoLoopUrl from "./kino-loop.png";

// Exact Mobius solid dimensions from scripts/icon-art.py:82.
const MOBIUS_R = 1.62;
const MOBIUS_W = 0.74;
const MOBIUS_H = 0.025;
const SEG_U = 320;
const SEG_V = 20;

// Base pose from scripts/icon-art.py:126 (Blender XYZ Euler: 42 deg, 6 deg, -40 deg).
const DEG = Math.PI / 180;
const BASE_RX = 42 * DEG;
const BASE_RY = 6 * DEG;
const BASE_RZ = -40 * DEG;

// Long telephoto framing matching scripts/icon-art.py:47-49 (calm perspective, ~12% margin).
const CAMERA_FOV = 19.0;
const CAMERA_Z = 16.5;

// Five studio softboxes from scripts/icon-art.py:63-67 in Blender world space (Z-up, -Y camera).
const STUDIO_SOFTBOXES = [
  { name: "key", pos: [-3, -6, 8], size: [7.0, 3.0], watts: 1400 },
  { name: "stripLeft", pos: [-7, -4, 0], size: [0.35, 9.0], watts: 900 },
  { name: "stripRight", pos: [7, -3, 1], size: [0.35, 9.0], watts: 900 },
  { name: "floor", pos: [0, -6, -7], size: [9.0, 1.2], watts: 350 },
  { name: "rim", pos: [0, 7, 3], size: [8.0, 1.0], watts: 900 },
];

function readIsLightTheme() {
  if (typeof document === "undefined") return false;
  return document.documentElement?.dataset?.theme === "light";
}

function readReducedMotion() {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function readDocHidden() {
  if (typeof document === "undefined") return false;
  return document.hidden === true || document.visibilityState === "hidden";
}

function normalize3(x, y, z) {
  const len = Math.hypot(x, y, z) || 1;
  return [x / len, y / len, z / len];
}

function cross3(ax, ay, az, bx, by, bz) {
  return [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx];
}

// Evaluates point, smooth surface normal, and tangent frame on the Mobius mid-surface.
function evalMobiusPoint(u, v) {
  const half = u * 0.5;
  const c = Math.cos(half);
  const s = Math.sin(half);
  const cu = Math.cos(u);
  const su = Math.sin(u);
  const r = MOBIUS_R + v * c;

  const px = r * cu;
  const py = r * su;
  const pz = v * s;

  const drDu = -0.5 * v * s;
  const dux = drDu * cu - r * su;
  const duy = drDu * su + r * cu;
  const duz = 0.5 * v * c;

  const dvx = c * cu;
  const dvy = c * su;
  const dvz = s;

  const [nx, ny, nz] = normalize3(...cross3(dux, duy, duz, dvx, dvy, dvz));
  const [tux, tuy, tuz] = normalize3(dux, duy, duz);
  // Unit vector perpendicular to normal and tanU, pointing toward +v (edge wall outward at +W).
  const [tvx, tvy, tvz] = normalize3(...cross3(nx, ny, nz, tux, tuy, tuz));

  return { px, py, pz, nx, ny, nz, tux, tuy, tuz, tvx, tvy, tvz };
}

/**
 * Builds the closed thick solid Mobius ribbon matching scripts/icon-art.py:82-125:
 * seamless half-twist stitching (top connects to bottom mirrored across v at u = 2*pi)
 * and split sharp-normal edge walls (>50 deg sharp crease on the thin rim walls).
 */
function buildMobiusGeometry(THREE) {
  const cols = SEG_U + 1;
  const rows = SEG_V + 1;
  const sheetVerts = cols * rows;
  const wallVerts = cols * 2;
  const totalVerts = sheetVerts * 2 + wallVerts * 2;

  const positions = new Float32Array(totalVerts * 3);
  const normals = new Float32Array(totalVerts * 3);
  const uvs = new Float32Array(totalVerts * 2);
  const tanUs = new Float32Array(totalVerts * 3);
  const tanVs = new Float32Array(totalVerts * 3);
  const sheets = new Float32Array(totalVerts);

  const setVert = (idx, x, y, z, nx, ny, nz, u, v, tux, tuy, tuz, tvx, tvy, tvz, sheet) => {
    const p3 = idx * 3;
    const p2 = idx * 2;
    positions[p3] = x;
    positions[p3 + 1] = y;
    positions[p3 + 2] = z;
    normals[p3] = nx;
    normals[p3 + 1] = ny;
    normals[p3 + 2] = nz;
    uvs[p2] = u;
    uvs[p2 + 1] = v;
    tanUs[p3] = tux;
    tanUs[p3 + 1] = tuy;
    tanUs[p3 + 2] = tuz;
    tanVs[p3] = tvx;
    tanVs[p3 + 1] = tvy;
    tanVs[p3 + 2] = tvz;
    sheets[idx] = sheet;
  };

  const topOffset = 0;
  const botOffset = sheetVerts;
  const wallPosOffset = sheetVerts * 2;
  const wallNegOffset = sheetVerts * 2 + wallVerts;

  for (let i = 0; i <= SEG_U; i += 1) {
    const uFrac = i / SEG_U;
    const u = Math.PI * 2 * uFrac;

    for (let j = 0; j <= SEG_V; j += 1) {
      const vFrac = j / SEG_V;
      const v = -MOBIUS_W + 2 * MOBIUS_W * vFrac;
      const s = evalMobiusPoint(u, v);

      const topIdx = topOffset + i * rows + j;
      setVert(
        topIdx,
        s.px + s.nx * MOBIUS_H,
        s.py + s.ny * MOBIUS_H,
        s.pz + s.nz * MOBIUS_H,
        s.nx, s.ny, s.nz,
        uFrac, vFrac,
        s.tux, s.tuy, s.tuz,
        s.tvx, s.tvy, s.tvz,
        1.0,
      );

      const botIdx = botOffset + i * rows + j;
      setVert(
        botIdx,
        s.px - s.nx * MOBIUS_H,
        s.py - s.ny * MOBIUS_H,
        s.pz - s.nz * MOBIUS_H,
        -s.nx, -s.ny, -s.nz,
        uFrac, vFrac,
        s.tux, s.tuy, s.tuz,
        s.tvx, s.tvy, s.tvz,
        -1.0,
      );

      // Sharp edge walls at v = +W (j = SEG_V) and v = -W (j = 0).
      if (j === SEG_V) {
        const wIdx = wallPosOffset + i * 2;
        setVert(
          wIdx,
          s.px + s.nx * MOBIUS_H, s.py + s.ny * MOBIUS_H, s.pz + s.nz * MOBIUS_H,
          s.tvx, s.tvy, s.tvz,
          uFrac, 1.0,
          s.tux, s.tuy, s.tuz,
          -s.nx, -s.ny, -s.nz,
          0.0,
        );
        setVert(
          wIdx + 1,
          s.px - s.nx * MOBIUS_H, s.py - s.ny * MOBIUS_H, s.pz - s.nz * MOBIUS_H,
          s.tvx, s.tvy, s.tvz,
          uFrac, 1.0,
          s.tux, s.tuy, s.tuz,
          -s.nx, -s.ny, -s.nz,
          0.0,
        );
      } else if (j === 0) {
        const wIdx = wallNegOffset + i * 2;
        setVert(
          wIdx,
          s.px + s.nx * MOBIUS_H, s.py + s.ny * MOBIUS_H, s.pz + s.nz * MOBIUS_H,
          -s.tvx, -s.tvy, -s.tvz,
          uFrac, 0.0,
          s.tux, s.tuy, s.tuz,
          s.nx, s.ny, s.nz,
          0.0,
        );
        setVert(
          wIdx + 1,
          s.px - s.nx * MOBIUS_H, s.py - s.ny * MOBIUS_H, s.pz - s.nz * MOBIUS_H,
          -s.tvx, -s.tvy, -s.tvz,
          uFrac, 0.0,
          s.tux, s.tuy, s.tuz,
          s.nx, s.ny, s.nz,
          0.0,
        );
      }
    }
  }

  const indices = [];
  for (let i = 0; i < SEG_U; i += 1) {
    for (let j = 0; j < SEG_V; j += 1) {
      // Top sheet outward (+N_surf).
      const ta = topOffset + i * rows + j;
      const tb = topOffset + (i + 1) * rows + j;
      const tc = topOffset + (i + 1) * rows + (j + 1);
      const td = topOffset + i * rows + (j + 1);
      indices.push(ta, tb, tc, ta, tc, td);

      // Bottom sheet outward (-N_surf).
      const ba = botOffset + i * rows + j;
      const bb = botOffset + (i + 1) * rows + j;
      const bc = botOffset + (i + 1) * rows + (j + 1);
      const bd = botOffset + i * rows + (j + 1);
      indices.push(ba, bc, bb, ba, bd, bc);
    }

    // Edge wall at v = +W (outward = +tanV).
    const pt0 = wallPosOffset + i * 2;
    const pb0 = pt0 + 1;
    const pt1 = pt0 + 2;
    const pb1 = pt0 + 3;
    indices.push(pt0, pt1, pb1, pt0, pb1, pb0);

    // Edge wall at v = -W (outward = -tanV).
    const nt0 = wallNegOffset + i * 2;
    const nb0 = nt0 + 1;
    const nt1 = nt0 + 2;
    const nb1 = nt0 + 3;
    indices.push(nt0, nb1, nt1, nt0, nb0, nb1);
  }

  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.BufferAttribute(positions, 3));
  geometry.setAttribute("normal", new THREE.BufferAttribute(normals, 3));
  geometry.setAttribute("uv", new THREE.BufferAttribute(uvs, 2));
  geometry.setAttribute("aTanU", new THREE.BufferAttribute(tanUs, 3));
  geometry.setAttribute("aTanV", new THREE.BufferAttribute(tanVs, 3));
  geometry.setAttribute("aSheet", new THREE.BufferAttribute(sheets, 1));
  geometry.setIndex(indices);
  geometry.computeBoundingSphere();
  return geometry;
}

// Computes exact orthonormal emitting basis for each Blender studio softbox.
function buildSoftboxFrames(THREE) {
  const worldUp = new THREE.Vector3(0, 0, 1);
  return STUDIO_SOFTBOXES.map((box) => {
    const pos = new THREE.Vector3(...box.pos);
    const normal = pos.clone().negate().normalize();
    const axisX = new THREE.Vector3().crossVectors(normal, worldUp);
    if (axisX.lengthSq() < 1e-6) axisX.set(1, 0, 0);
    else axisX.normalize();
    const axisY = new THREE.Vector3().crossVectors(axisX, normal).normalize();
    return {
      ...box,
      pos,
      normal,
      axisX,
      axisY,
      halfSize: new THREE.Vector2(box.size[0] * 0.5, box.size[1] * 0.5),
    };
  });
}

// Converts a Blender world vector (bx, by, bz) to Three.js world (bx, bz, -by).
function blenderToThree(THREE, bx, by, bz) {
  return new THREE.Vector3(bx, bz, -by);
}

/**
 * Builds a procedural PMREM studio environment replicating scripts/icon-art.py's 5 softboxes
 * plus dark negative-fill cards so MeshPhysicalMaterial has realistic broad studio IBL
 * in both dark mode and light editorial mode.
 */
function buildStudioEnvironment(THREE, pmremGenerator, softboxes, isLight) {
  const envScene = new THREE.Scene();
  envScene.background = new THREE.Color(isLight ? 0x101114 : 0x030304);

  const disposables = [];
  const addPanel = (pos, lookTarget, width, height, colorHex, intensity) => {
    const geom = new THREE.PlaneGeometry(width, height);
    const color = new THREE.Color(colorHex).multiplyScalar(intensity);
    const mat = new THREE.MeshBasicMaterial({ color, side: THREE.DoubleSide });
    const mesh = new THREE.Mesh(geom, mat);
    mesh.position.copy(pos);
    mesh.lookAt(lookTarget);
    envScene.add(mesh);
    disposables.push(geom, mat);
  };

  const origin = new THREE.Vector3(0, 0, 0);

  // Subtle ambient studio walls mimicking studio.exr at low strength, interrupted by dark flags.
  if (isLight) {
    // Editorial bright-studio surround with bold dark charcoal negative-fill cards so chrome
    // keeps deep dark mirror ribbons on #f4f2ec paper instead of washing out to pale grey.
    addPanel(blenderToThree(THREE, 0, -14, 10), origin, 18, 9, 0xfaf7f0, 1.35);
    addPanel(blenderToThree(THREE, 0, -10, -11), origin, 20, 8, 0xf0ece2, 0.95);
    addPanel(blenderToThree(THREE, -13, 2, 5), origin, 14, 12, 0xe8e5dd, 0.65);
    addPanel(blenderToThree(THREE, 13, 2, 5), origin, 14, 12, 0xe8e5dd, 0.65);
    // Negative-fill black velvet flags positioned to carve obsidian contrast bands.
    addPanel(blenderToThree(THREE, 0, -10, 1.5), origin, 10, 6.5, 0x050506, 1.0);
    addPanel(blenderToThree(THREE, -9, -7, -2), origin, 6, 11, 0x040405, 1.0);
    addPanel(blenderToThree(THREE, 9, -7, -2), origin, 6, 11, 0x040405, 1.0);
    addPanel(blenderToThree(THREE, 0, 12, -3), origin, 16, 10, 0x070709, 1.0);
  } else {
    // Dark studio dome (studio.exr strength ~0.3 feel): dim cool-neutral panels + pure black voids.
    addPanel(blenderToThree(THREE, -11, 5, 7), origin, 12, 8, 0xcad0da, 0.42);
    addPanel(blenderToThree(THREE, 11, 6, 5), origin, 11, 7, 0xd8dce4, 0.36);
    addPanel(blenderToThree(THREE, 0, -13, -6), origin, 14, 5, 0x9aa0aa, 0.28);
    // Negative-fill void cards for deep obsidian contrast.
    addPanel(blenderToThree(THREE, 0, -9, 1), origin, 9, 6, 0x010102, 1.0);
    addPanel(blenderToThree(THREE, 0, 11, -4), origin, 14, 8, 0x010102, 1.0);
  }

  // All 5 softboxes from scripts/icon-art.py:63-67.
  const powerScale = isLight ? 0.0038 : 0.0044;
  for (const box of softboxes) {
    const pos = blenderToThree(THREE, box.pos.x, box.pos.y, box.pos.z);
    const intensity = Math.max(1.2, box.watts * powerScale);
    const tint = isLight ? 0xfffcf6 : 0xf6f8fc;
    addPanel(pos, origin, box.size[0], box.size[1], tint, intensity);
  }

  const target = pmremGenerator.fromScene(envScene, 0.015);
  for (const item of disposables) item.dispose();
  return target;
}

// Custom GLSL helpers injected into MeshPhysicalMaterial via onBeforeCompile:
// - 64 rounded-rect 35mm sprocket holes traveling along u with fwidth() antialiasing
// - Physical micro-chamfer bevel normal around each sprocket perforation
// - 8 subtle dark-anodized micro-frame dividers locked to the sprocket feed
// - Exact analytic reflections of all 5 studio softboxes + dual-theme negative-fill studio
// - Real 1-bounce analytic Mobius self-reflection (seeing moving sprockets inside reflections!)
const CHROME_FRAGMENT_PARS = /* glsl */ `
uniform float uPhase;
uniform float uThemeLight;
uniform float uRunningGlow;
uniform vec3 uLocalCameraPos;
uniform mat4 uStripToBlender;
uniform mat3 uStripNormalToBlender;
uniform vec3 uBoxPos[5];
uniform vec3 uBoxAxisX[5];
uniform vec3 uBoxAxisY[5];
uniform vec3 uBoxNormal[5];
uniform vec2 uBoxHalf[5];
uniform float uBoxPower[5];

varying vec2 vStripUv;
varying vec3 vLocalPos;
varying vec3 vLocalNormal;
varying vec3 vLocalTanU;
varying vec3 vLocalTanV;
varying float vSheet;

const float PI_C = 3.14159265359;
const float TWO_PI_C = 6.28318530718;
const float MOBIUS_R_C = 1.62;
const float MOBIUS_W_C = 0.74;
const float SPROCKET_COUNT = 64.0;
const float STRIP_CIRC = TWO_PI_C * MOBIUS_R_C;
const float STRIP_WIDTH = 2.0 * MOBIUS_W_C;

// Signed distance to a rounded 35mm sprocket hole in physical surface units (negative inside hole).
float sprocketSdf(vec2 uv, float phase, out vec2 gradUv) {
  float cellU = fract(uv.x * SPROCKET_COUNT - phase) - 0.5;
  float pitchU = STRIP_CIRC / SPROCKET_COUNT;
  float px = cellU * pitchU;

  float centeredV = uv.y - 0.5;
  float sideSign = centeredV >= 0.0 ? 1.0 : -1.0;
  float across = abs(centeredV);
  // Matches scripts/icon-art.py:155: |v - 0.5| in [0.33, 0.43] (center 0.38, half-height 0.05).
  float py = (across - 0.38) * STRIP_WIDTH;

  // Matches scripts/icon-art.py:156: along < 0.27 (half-width 0.27 * pitchU).
  vec2 halfBox = vec2(0.27 * pitchU, 0.05 * STRIP_WIDTH);
  float cornerR = 0.0065;
  vec2 inner = halfBox - vec2(cornerR);
  vec2 q = abs(vec2(px, py)) - inner;
  vec2 qPos = max(q, 0.0);
  float outside = length(qPos);
  float inside = min(max(q.x, q.y), 0.0);
  float d = outside + inside - cornerR;

  vec2 signP = vec2(px >= 0.0 ? 1.0 : -1.0, py >= 0.0 ? 1.0 : -1.0);
  vec2 localGrad;
  if (outside > 1e-5) {
    localGrad = (qPos / outside) * signP;
  } else if (q.x > q.y) {
    localGrad = vec2(signP.x, 0.0);
  } else {
    localGrad = vec2(0.0, signP.y);
  }
  gradUv = vec2(localGrad.x, localGrad.y * sideSign);
  return d;
}

// Fast boolean sprocket check for 1-bounce self-reflections.
bool isInsideSprocket(float uRad, float vCoord, float phase) {
  float across = abs(vCoord) / STRIP_WIDTH;
  if (across < 0.33 || across > 0.43) return false;
  float uUv = fract(uRad / TWO_PI_C);
  float cellU = abs(fract(uUv * SPROCKET_COUNT - phase) - 0.5);
  return cellU < 0.27;
}

// Analytic GGX-like studio softbox reflection with crisp core and silky chrome shoulder.
float evalSoftboxSpec(vec3 ro, vec3 rd, vec3 center, vec3 axisX, vec3 axisY, vec3 normal, vec2 halfSize, float rough) {
  float denom = dot(rd, normal);
  if (denom >= -1e-4) return 0.0;
  float t = dot(center - ro, normal) / denom;
  if (t <= 0.0) return 0.0;
  vec3 hit = ro + rd * t;
  vec3 rel = hit - center;
  vec2 p = vec2(dot(rel, axisX), dot(rel, axisY));
  vec2 d = abs(p) - halfSize;
  float dist = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0);

  // Blender Principled BSDF squares roughness (alpha = r^2), yielding razor-sharp liquid chrome.
  float alpha = rough * rough;
  float coreBlur = max(t * (alpha * 2.4 + 0.0045), 0.018);
  float core = 1.0 - smoothstep(-coreBlur * 0.5, coreBlur * 1.1, dist);

  float tailBlur = max(t * (rough * 0.36 + 0.016), 0.065);
  float tail = exp(-max(dist, 0.0) / tailBlur) * 0.20;
  float spreadMask = 1.0 - smoothstep(0.0, tailBlur * 3.8, max(dist, 0.0));
  return core + tail * spreadMask;
}

// Smooth spherical lobe around a 3D unit direction (C-infinity smooth on S^2, zero poles!).
float dirLobe(vec3 d, vec3 centerDir, float sharpness) {
  return pow(max(0.0, dot(d, normalize(centerDir))), sharpness);
}

// Evaluates the full Blender studio environment (5 softboxes + pole-free 3D studio scrims + negative fill).
vec3 evalStudioRadiance(vec3 roBlender, vec3 rdBlender, float rough, float isLight, float runningGlow) {
  vec3 d = normalize(rdBlender);

  // Pure 3D directional studio dome (zero polar coordinates -> zero pole pinch singularities).
  // Matches studio.exr at 0.3 strength: deep obsidian negative-fill valleys paired with
  // sweeping architectural soft scrims so liquid chrome has dramatic black-to-white contrast.
  vec3 env;
  if (isLight > 0.5) {
    // Editorial bright-studio chrome lighting for #f4f2ec paper:
    // Broad dark-charcoal negative-fill flags carve bold obsidian mirror ribbons across all
    // rotation angles so the sculpture stays razor-sharp against warm paper (never washed out).
    float scrimKeySweep = dirLobe(d, vec3(0.46, -0.58, 0.67), 6.5);
    float scrimLeftRim = dirLobe(d, vec3(-0.88, -0.18, 0.44), 5.5);
    float paperBounce = dirLobe(d, vec3(0.12, -0.45, -0.88), 4.2);
    float rearStudio = dirLobe(d, vec3(0.18, 0.88, 0.44), 5.5);

    // Four charcoal-black negative-fill flags positioned around the studio hemisphere.
    float flagFront = dirLobe(d, vec3(-0.14, -0.92, 0.36), 2.8);
    float flagLowerRight = dirLobe(d, vec3(0.68, -0.56, -0.47), 2.6);
    float flagUpperSide = dirLobe(d, vec3(0.76, 0.38, 0.52), 2.8);
    float flagLowerLeft = dirLobe(d, vec3(-0.70, -0.54, -0.46), 3.0);
    float negFill = clamp(max(max(flagFront, flagLowerRight), max(flagUpperSide, flagLowerLeft)), 0.0, 1.0);

    env = vec3(0.014, 0.015, 0.018);
    env += vec3(0.95, 0.94, 0.91) * scrimKeySweep;
    env += vec3(0.58, 0.58, 0.60) * scrimLeftRim;
    env += vec3(0.42, 0.39, 0.34) * paperBounce;
    env += vec3(0.42, 0.42, 0.44) * rearStudio;
    env = mix(env, vec3(0.008, 0.009, 0.011), smoothstep(0.10, 0.62, negFill) * 0.95);
  } else {
    // Dark product studio matching scripts/icon-art.py: jet-black valleys + luminous mirror sweeps.
    float scrimKeySweep = dirLobe(d, vec3(0.46, -0.60, 0.65), 5.8);
    float scrimLeftRim = dirLobe(d, vec3(-0.92, -0.16, 0.36), 4.8);
    float scrimRightRim = dirLobe(d, vec3(0.92, 0.14, 0.36), 5.2);
    float scrimFloorBounce = dirLobe(d, vec3(0.08, -0.52, -0.85), 4.6);
    float scrimRearWall = dirLobe(d, vec3(0.18, 0.86, 0.47), 4.4);

    // Pure obsidian studio negative-fill zones carving Cycles-like black mirror pockets.
    float voidFront = dirLobe(d, vec3(-0.18, -0.92, 0.34), 3.6);
    float voidRightLow = dirLobe(d, vec3(0.58, -0.68, -0.44), 3.2);
    float voidBack = dirLobe(d, vec3(-0.55, 0.72, -0.42), 3.4);
    float negFill = clamp(max(voidFront, max(voidRightLow, voidBack)), 0.0, 1.0);

    env = vec3(0.004, 0.0045, 0.006);
    env += vec3(1.05, 1.08, 1.14) * scrimKeySweep;
    env += vec3(0.68, 0.71, 0.76) * scrimLeftRim;
    env += vec3(0.54, 0.56, 0.62) * scrimRightRim;
    env += vec3(0.28, 0.29, 0.33) * scrimFloorBounce;
    env += vec3(0.46, 0.48, 0.52) * scrimRearWall;
    env *= (1.0 - smoothstep(0.14, 0.66, negFill) * 0.96);
  }

  // Exact analytic reflections of all 5 studio softboxes from scripts/icon-art.py:63-67.
  vec3 softboxTint = mix(vec3(0.98, 0.99, 1.0), vec3(1.0, 0.992, 0.975), isLight);
  float lightBoost = mix(1.0, 0.88, isLight);
  for (int i = 0; i < 5; i += 1) {
    float s = evalSoftboxSpec(
      roBlender, d, uBoxPos[i], uBoxAxisX[i], uBoxAxisY[i], uBoxNormal[i], uBoxHalf[i], rough
    );
    vec3 boxColor = softboxTint;
    // Refined warm champagne rim accent on rear rim softbox (index 4) only while running.
    if (i == 4 && runningGlow > 0.001) {
      boxColor = mix(boxColor, vec3(1.0, 0.89, 0.58), runningGlow * 0.65);
      s *= (1.0 + runningGlow * 0.45);
    }
    env += boxColor * (s * uBoxPower[i] * lightBoost);
  }
  return env;
}

// Signed perpendicular distance to the Mobius mid-surface in Blender local space.
float mobiusSignedDist(vec3 q, out float outU, out float outV) {
  float u = atan(q.y, q.x);
  float r = length(q.xy) - MOBIUS_R_C;
  float halfU = 0.5 * u;
  float c = cos(halfU);
  float s = sin(halfU);
  outU = u;
  outV = r * c + q.z * s;
  return -r * s + q.z * c;
}

vec3 mobiusNormalAt(float u, float v) {
  float halfU = 0.5 * u;
  float c = cos(halfU);
  float s = sin(halfU);
  float cu = cos(u);
  float su = sin(u);
  float r = MOBIUS_R_C + v * c;
  float drDu = -0.5 * v * s;
  vec3 dPdu = vec3(drDu * cu - r * su, drDu * su + r * cu, 0.5 * v * c);
  vec3 dPdv = vec3(c * cu, c * su, s);
  return normalize(cross(dPdu, dPdv));
}

// 1-bounce analytic Mobius self-reflection: intersects reflected ray with the opposite curved
// band (respecting moving sprocket holes!) so the chrome reflects its own dark silhouette and
// glowing sprocket dots just like Cycles ray tracing.
bool traceMobiusSelfReflection(vec3 ro, vec3 rd, float phase, out vec3 hitPos, out vec3 hitNormal) {
  // Fast bounding-sphere intersection (radius 2.40).
  float b = dot(ro, rd);
  float c = dot(ro, ro) - 2.40 * 2.40;
  float disc = b * b - c;
  if (disc <= 0.0) return false;
  float sqrtDisc = sqrt(disc);
  float tStart = max(0.09, -b - sqrtDisc);
  float tEnd = -b + sqrtDisc;
  if (tEnd <= tStart) return false;

  const int STEPS = 26;
  float dt = (tEnd - tStart) / float(STEPS);
  float prevT = tStart;
  float prevU = 0.0;
  float prevV = 0.0;
  float prevD = mobiusSignedDist(ro + rd * prevT, prevU, prevV);

  for (int i = 1; i <= STEPS; i += 1) {
    float currT = tStart + dt * float(i);
    float currU = 0.0;
    float currV = 0.0;
    float currD = mobiusSignedDist(ro + rd * currT, currU, currV);

    // Unwrap the half-twist sign flip when crossing atan's -pi/+pi branch cut.
    float alignedPrevD = abs(currU - prevU) > PI_C ? -prevD : prevD;
    if (alignedPrevD * currD <= 0.0) {
      // Refine exact intersection with 4 bisection steps.
      float loT = prevT;
      float hiT = currT;
      float loD = alignedPrevD;
      float hitU = currU;
      float hitV = currV;
      for (int k = 0; k < 4; k += 1) {
        float midT = 0.5 * (loT + hiT);
        float midU = 0.0;
        float midV = 0.0;
        float midD = mobiusSignedDist(ro + rd * midT, midU, midV);
        if (abs(midU - currU) > PI_C) midD = -midD;
        if (loD * midD <= 0.0) {
          hiT = midT;
        } else {
          loT = midT;
          loD = midD;
        }
        hitU = midU;
        hitV = midV;
      }
      if (abs(hitV) <= MOBIUS_W_C) {
        if (!isInsideSprocket(hitU, hitV, phase)) {
          float finalT = 0.5 * (loT + hiT);
          hitPos = ro + rd * finalT;
          vec3 n = mobiusNormalAt(hitU, hitV);
          if (dot(n, rd) > 0.0) n = -n;
          hitNormal = n;
          return true;
        }
      }
    }
    prevT = currT;
    prevU = currU;
    prevV = currV;
    prevD = currD;
  }
  return false;
}
`;

function createChromeMaterial(THREE, softboxes, envMap) {
  const uniforms = {
    uPhase: { value: 0 },
    uThemeLight: { value: readIsLightTheme() ? 1 : 0 },
    uRunningGlow: { value: 0 },
    uLocalCameraPos: { value: new THREE.Vector3(0, -CAMERA_Z, 0) },
    uStripToBlender: { value: new THREE.Matrix4() },
    uStripNormalToBlender: { value: new THREE.Matrix3() },
    uBoxPos: { value: softboxes.map((b) => b.pos.clone()) },
    uBoxAxisX: { value: softboxes.map((b) => b.axisX.clone()) },
    uBoxAxisY: { value: softboxes.map((b) => b.axisY.clone()) },
    uBoxNormal: { value: softboxes.map((b) => b.normal.clone()) },
    uBoxHalf: { value: softboxes.map((b) => b.halfSize.clone()) },
    // Calibrated radiant power per softbox matching scripts/icon-art.py's relative watts.
    uBoxPower: { value: [4.2, 5.4, 4.9, 2.35, 3.45] },
  };

  const material = new THREE.MeshPhysicalMaterial({
    color: 0xf0f1f4,
    metalness: 1.0,
    roughness: 0.06,
    clearcoat: 0.28,
    clearcoatRoughness: 0.045,
    envMap,
    envMapIntensity: 1.35,
    side: THREE.DoubleSide,
    alphaTest: 0.5,
    alphaToCoverage: true,
  });

  material.customProgramCacheKey = () => "kino-chrome-mobius-v2";
  material.onBeforeCompile = (shader) => {
    Object.assign(shader.uniforms, uniforms);

    shader.vertexShader = shader.vertexShader
      .replace(
        "#include <common>",
        `#include <common>
attribute vec3 aTanU;
attribute vec3 aTanV;
attribute float aSheet;
varying vec2 vStripUv;
varying vec3 vLocalPos;
varying vec3 vLocalNormal;
varying vec3 vLocalTanU;
varying vec3 vLocalTanV;
varying float vSheet;`,
      )
      .replace(
        "#include <begin_vertex>",
        `#include <begin_vertex>
vStripUv = uv;
vLocalPos = position;
vLocalNormal = normal;
vLocalTanU = aTanU;
vLocalTanV = aTanV;
vSheet = aSheet;`,
      );

    shader.fragmentShader = shader.fragmentShader
      .replace("#include <common>", `#include <common>\n${CHROME_FRAGMENT_PARS}`)
      .replace(
        "#include <alphatest_fragment>",
        `// Cut 64 moving rounded-rect 35mm sprocket holes on top and bottom sheets only.
// Single-pass fwidth() antialiasing feeds WebGL2 alphaToCoverage directly (no double-smoothstep).
float kinoBevelFactor = 0.0;
vec2 kinoBevelGrad = vec2(0.0);
float kinoDividerMask = 0.0;
if (abs(vSheet) > 0.5) {
  float dHole = sprocketSdf(vStripUv, uPhase, kinoBevelGrad);
  float aaHole = max(fwidth(dHole), 0.0005);
  float coverage = smoothstep(-aaHole * 0.9, aaHole * 0.9, dHole);
  if (coverage <= 0.01) discard;
  diffuseColor.a = coverage;

  // Crisp metallic micro-chamfer rim around each sprocket perforation.
  kinoBevelFactor = (1.0 - smoothstep(0.0, 0.013, max(dHole, 0.0))) * step(-aaHole, dHole);

  // Ultra-subtle dark-anodized micro-frame dividers (8 frames around loop, locked to sprocket feed).
  float centerBand = 1.0 - smoothstep(0.285, 0.305, abs(vStripUv.y - 0.5));
  if (centerBand > 0.01) {
    float frameCell = abs(fract(vStripUv.x * 8.0 - uPhase / 8.0) - 0.5);
    float distDiv = abs(frameCell - 0.5) * (STRIP_CIRC / 8.0);
    float aaDiv = max(fwidth(distDiv), 0.0005);
    kinoDividerMask = (1.0 - smoothstep(0.0016, 0.0016 + aaDiv * 1.35, distDiv)) * centerBand;
    diffuseColor.rgb *= mix(1.0, 0.84, kinoDividerMask);
  }
} else {
  diffuseColor.a = 1.0;
}`,
      )
      .replace(
        "#include <roughnessmap_fragment>",
        `#include <roughnessmap_fragment>
roughnessFactor = clamp(roughnessFactor + kinoDividerMask * 0.06 + kinoBevelFactor * 0.02, 0.045, 0.95);`,
      )
      .replace(
        "#include <lights_fragment_maps>",
        `#include <lights_fragment_maps>
// Perturb local normal for crisp specular glint along each sprocket micro-bevel.
vec3 localN = normalize(vLocalNormal) * (gl_FrontFacing ? 1.0 : -1.0);
if (kinoBevelFactor > 0.001) {
  vec3 bevelShift = normalize(vLocalTanU) * kinoBevelGrad.x + normalize(vLocalTanV) * kinoBevelGrad.y;
  localN = normalize(localN - bevelShift * (kinoBevelFactor * 0.55));
}
vec3 localV = normalize(uLocalCameraPos - vLocalPos);
vec3 localR = reflect(-localV, localN);

vec3 roBlender = (uStripToBlender * vec4(vLocalPos, 1.0)).xyz;
vec3 rdBlender = normalize(uStripNormalToBlender * localR);

// Evaluate exact studio softboxes + negative-fill environment + 1-bounce self-reflection.
vec3 hitLocalPos;
vec3 hitLocalN;
vec3 tracedRadiance;
if (traceMobiusSelfReflection(vLocalPos + localN * 0.003, localR, uPhase, hitLocalPos, hitLocalN)) {
  vec3 bounceLocalR = reflect(localR, hitLocalN);
  vec3 hitBlenderPos = (uStripToBlender * vec4(hitLocalPos, 1.0)).xyz;
  vec3 bounceBlenderR = normalize(uStripNormalToBlender * bounceLocalR);
  vec3 bounceStudio = evalStudioRadiance(
    hitBlenderPos, bounceBlenderR, min(material.roughness + 0.05, 0.5), uThemeLight, uRunningGlow
  );
  // Metallic bounce tint + subtle inner ambient occlusion for realistic deep chrome reflections.
  float hitDist = length(hitLocalPos - vLocalPos);
  float selfAo = smoothstep(0.05, 0.72, hitDist) * 0.88 + 0.12;
  tracedRadiance = bounceStudio * vec3(0.86, 0.87, 0.90) * selfAo;
} else {
  tracedRadiance = evalStudioRadiance(roBlender, rdBlender, material.roughness, uThemeLight, uRunningGlow);
}

// Edge silhouette definition tailored per theme:
// - Dark theme: subtle silver studio rim light keeps dark shadows separated from #0a0a0a.
// - Light theme: dark studio horizon flag keeps outer chrome edges razor-sharp on #f4f2ec.
float ndotv = saturate(dot(localN, localV));
float grazingRim = pow(1.0 - ndotv, 3.4);
if (uThemeLight > 0.5) {
  tracedRadiance *= mix(1.0, 0.44, grazingRim * 0.78);
} else {
  float edgeBoost = mix(0.22, 0.38, step(abs(vSheet), 0.5));
  tracedRadiance += vec3(0.76, 0.80, 0.86) * (grazingRim * edgeBoost);
}

// Delicate grazing warm-champagne rim kiss only while running (never yellows the chrome body).
if (uRunningGlow > 0.001) {
  float runRim = pow(1.0 - ndotv, 4.6);
  tracedRadiance += vec3(0.46, 0.38, 0.22) * (runRim * uRunningGlow);
}

// Keep PMREM contribution subtle so obsidian negative-fill valleys stay pure jet black.
radiance = radiance * 0.05 + tracedRadiance;
#ifdef USE_CLEARCOAT
  vec3 coatRadiance = evalStudioRadiance(roBlender, rdBlender, material.clearcoatRoughness, uThemeLight, uRunningGlow);
  clearcoatRadiance = clearcoatRadiance * 0.05 + coatRadiance;
#endif`,
      );
  };

  return { material, uniforms };
}

/**
 * Real-time sculptural 35mm chrome Mobius centerpiece for First-Open.
 * Renders inside a <div className="chrome-loop-3d"> filling 100% of its parent.
 */
export function ChromeLoop3D({
  still = false,
  hidden = false,
  active = false,
  running = false,
  dragging = false,
  pointerRef = null,
}) {
  const containerRef = useRef(null);
  const canvasRef = useRef(null);
  const [ready, setReady] = useState(false);

  // Live props synced into a ref so the RAF loop reads them with zero React re-renders.
  const propsRef = useRef({ still, hidden, active, running, dragging, pointerRef });
  propsRef.current = { still, hidden, active, running, dragging, pointerRef };

  // Callback ref allowing prop-change effect to wake or render one frame on state updates.
  const syncLoopRef = useRef(null);

  useEffect(() => {
    syncLoopRef.current?.();
  }, [still, hidden, active, running, dragging]);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    if (!container || !canvas || typeof window === "undefined") return undefined;

    let disposed = false;
    let rafId = 0;
    let inView = true;
    let docHidden = readDocHidden();
    let reducedMotion = readReducedMotion();
    let isLight = readIsLightTheme();
    let contextLost = false;
    let width = 0;
    let height = 0;

    // Resources allocated after dynamic import("three") and disposed on unmount.
    let renderer = null;
    let geometry = null;
    let material = null;
    let pmremGenerator = null;
    let pmremDark = null;
    let pmremLight = null;
    let resizeObserver = null;
    let intersectionObserver = null;
    let themeObserver = null;
    let mediaQuery = null;

    let onVisibilityChange = null;
    let onMotionChange = null;
    let onContextLost = null;
    let onContextRestored = null;

    const cleanup = () => {
      disposed = true;
      syncLoopRef.current = null;
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      resizeObserver?.disconnect();
      intersectionObserver?.disconnect();
      themeObserver?.disconnect();
      if (onVisibilityChange && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      if (mediaQuery && onMotionChange) {
        if (typeof mediaQuery.removeEventListener === "function") {
          mediaQuery.removeEventListener("change", onMotionChange);
        } else if (typeof mediaQuery.removeListener === "function") {
          mediaQuery.removeListener(onMotionChange);
        }
      }
      if (onContextLost) canvas.removeEventListener("webglcontextlost", onContextLost);
      if (onContextRestored) canvas.removeEventListener("webglcontextrestored", onContextRestored);

      geometry?.dispose();
      material?.dispose();
      pmremDark?.dispose();
      pmremLight?.dispose();
      pmremGenerator?.dispose();
      renderer?.dispose();
    };

    import("three")
      .then((THREE) => {
        if (disposed) return;

        try {
          renderer = new THREE.WebGLRenderer({
            canvas,
            alpha: true,
            antialias: true,
            powerPreference: "low-power",
            depth: true,
            stencil: false,
          });
        } catch {
          setReady(false);
          return;
        }

        if (!renderer.getContext()) {
          renderer.dispose();
          renderer = null;
          setReady(false);
          return;
        }

        renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
        renderer.setClearColor(0x000000, 0);
        renderer.toneMapping = THREE.ACESFilmicToneMapping;
        renderer.toneMappingExposure = 1.08;
        renderer.outputColorSpace = THREE.SRGBColorSpace;

        const scene = new THREE.Scene();
        const camera = new THREE.PerspectiveCamera(CAMERA_FOV, 1, 0.5, 60);
        camera.position.set(0, 0, CAMERA_Z);
        camera.lookAt(0, 0, 0);

        const softboxes = buildSoftboxFrames(THREE);
        pmremGenerator = new THREE.PMREMGenerator(renderer);
        pmremGenerator.compileEquirectangularShader();
        pmremDark = buildStudioEnvironment(THREE, pmremGenerator, softboxes, false);
        pmremLight = buildStudioEnvironment(THREE, pmremGenerator, softboxes, true);

        const currentEnv = () => (isLight ? pmremLight.texture : pmremDark.texture);
        scene.environment = currentEnv();

        // Blender Z-up world (-Y toward camera) mapped cleanly into Three.js Y-up (+Z toward camera).
        // Optical recentering offsets the Mobius twist's visual weight so all four margins match.
        const worldGroup = new THREE.Group();
        worldGroup.rotation.x = -Math.PI * 0.5;
        worldGroup.position.set(-0.24, 0.08, 0);
        scene.add(worldGroup);

        // Pose rig in Blender world space: base sculptural orientation + continuous 3D turn + pointer tilt.
        const poseGroup = new THREE.Group();
        worldGroup.add(poseGroup);

        const baseEuler = new THREE.Euler(BASE_RX, BASE_RY, BASE_RZ, "ZYX");
        const baseQuat = new THREE.Quaternion().setFromEuler(baseEuler);

        geometry = buildMobiusGeometry(THREE);
        const created = createChromeMaterial(THREE, softboxes, currentEnv());
        material = created.material;
        const uniforms = created.uniforms;

        const mesh = new THREE.Mesh(geometry, material);
        poseGroup.add(mesh);

        // Reusable scratch objects (zero per-frame heap allocations).
        const turnQuat = new THREE.Quaternion();
        const tiltQuat = new THREE.Quaternion();
        const orbitQuat = new THREE.Quaternion();
        const localTwistQuat = new THREE.Quaternion();
        const eulerScratch = new THREE.Euler(0, 0, 0, "ZYX");
        const zAxis = new THREE.Vector3(0, 0, 1);
        const invStripMatrix = new THREE.Matrix4();
        const blenderCameraPos = new THREE.Vector3(0.24, -CAMERA_Z, -0.08);

        // Animation state (all damped smoothly with zero React state writes).
        let elapsed = 0;
        let sprocketPhase = 0;
        let pointerX = 0;
        let pointerY = 0;
        let runningMix = propsRef.current.running ? 1 : 0;
        let activeMix = propsRef.current.active ? 1 : 0;
        let dragMix = propsRef.current.dragging ? 1 : 0;
        let lastNow = 0;
        let hasRendered = false;

        const syncSize = () => {
          const rect = container.getBoundingClientRect();
          const nextW = Math.max(0, Math.round(rect.width));
          const nextH = Math.max(0, Math.round(rect.height));
          if (nextW === width && nextH === height) return false;
          width = nextW;
          height = nextH;
          if (width > 0 && height > 0) {
            renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
            renderer.setSize(width, height, false);
            camera.aspect = width / height;
            camera.updateProjectionMatrix();
            return true;
          }
          return false;
        };

        const renderFrame = (dt, isStaticFrame) => {
          if (disposed || contextLost || width <= 0 || height <= 0) return;

          const { active: isActive, running: isRunning, dragging: isDragging, pointerRef: pRef } = propsRef.current;

          if (isStaticFrame) {
            runningMix = isRunning ? 1 : 0;
            activeMix = isActive ? 1 : 0;
            dragMix = isDragging ? 1 : 0;
            pointerX = 0;
            pointerY = 0;
          } else {
            const damp = (rate) => 1 - Math.exp(-dt * rate);
            runningMix += ((isRunning ? 1 : 0) - runningMix) * damp(4.5);
            activeMix += ((isActive ? 1 : 0) - activeMix) * damp(6.0);
            dragMix += ((isDragging ? 1 : 0) - dragMix) * damp(6.0);

            const rawP = pRef?.current;
            const targetPx = Number.isFinite(rawP?.x) ? Math.max(-1, Math.min(1, rawP.x)) : 0;
            const targetPy = Number.isFinite(rawP?.y) ? Math.max(-1, Math.min(1, rawP.y)) : 0;
            const ptrRate = isActive ? 7.5 : 5.0;
            pointerX += (targetPx - pointerX) * damp(ptrRate);
            pointerY += (targetPy - pointerY) * damp(ptrRate);

            elapsed += dt;
            // Continuous 35mm sprocket travel: ~1.65 holes/sec idle, ~1.8x faster while running.
            const feedSpeed = (1.65 + activeMix * 0.35) * (1 + runningMix * 0.82);
            sprocketPhase = (sprocketPhase + dt * feedSpeed) % 64;
          }

          // Sculptural 3D pose: exact icon-art.py hero angle at t=0, then weighty continuous
          // orbital turn + gentle precession + damped interactive pointer tilt.
          const twistAngle = isStaticFrame ? 0 : elapsed * (0.18 + runningMix * 0.09);
          const yawOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.46) * 0.26;
          const pitchOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.31 + 0.6) * 0.13;
          const rollOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.23) * 0.07;

          const ptrBoost = 1 + activeMix * 0.22;
          // In Blender Z-up space: Z is yaw (left/right), X is pitch (up/down), Y is roll.
          const tiltZ = pointerX * 0.24 * ptrBoost;
          const tiltX = -pointerY * 0.18 * ptrBoost - dragMix * 0.16;

          localTwistQuat.setFromAxisAngle(zAxis, twistAngle);
          eulerScratch.set(pitchOsc, rollOsc, yawOsc, "ZYX");
          orbitQuat.setFromEuler(eulerScratch);
          eulerScratch.set(tiltX, 0, tiltZ, "ZYX");
          tiltQuat.setFromEuler(eulerScratch);

          // Combine: tilt * orbit * base * localTwist (twist spins around the strip's own ring axis).
          turnQuat.copy(tiltQuat).multiply(orbitQuat).multiply(baseQuat).multiply(localTwistQuat);
          mesh.quaternion.copy(turnQuat);

          const scale = 1 + activeMix * 0.025 + dragMix * 0.035;
          mesh.scale.setScalar(scale);
          mesh.updateMatrix();

          // Update shader uniforms in Blender studio space.
          uniforms.uPhase.value = isStaticFrame ? 0 : sprocketPhase;
          uniforms.uThemeLight.value = isLight ? 1 : 0;
          uniforms.uRunningGlow.value = runningMix;
          uniforms.uStripToBlender.value.copy(mesh.matrix);
          uniforms.uStripNormalToBlender.value.getNormalMatrix(mesh.matrix);
          invStripMatrix.copy(mesh.matrix).invert();
          uniforms.uLocalCameraPos.value.copy(blenderCameraPos).applyMatrix4(invStripMatrix);

          renderer.render(scene, camera);

          if (!hasRendered) {
            hasRendered = true;
            setReady(true);
          }
        };

        const isStaticMode = () => Boolean(propsRef.current.still) || reducedMotion;
        const isPaused = () => Boolean(propsRef.current.hidden) || docHidden || !inView || contextLost || width <= 0 || height <= 0;

        const stopLoop = () => {
          if (rafId) {
            cancelAnimationFrame(rafId);
            rafId = 0;
          }
        };

        const tick = (now) => {
          rafId = 0;
          if (disposed || isPaused() || isStaticMode()) return;
          const rawDt = lastNow ? (now - lastNow) * 0.001 : 1 / 60;
          lastNow = now;
          const dt = Math.max(0, Math.min(rawDt, 0.05));
          renderFrame(dt, false);
          if (!disposed && !isPaused() && !isStaticMode()) {
            rafId = requestAnimationFrame(tick);
          }
        };

        const syncLoop = (forceSingleFrame = false) => {
          if (disposed) return;
          if (isPaused()) {
            stopLoop();
            lastNow = 0;
            return;
          }
          if (isStaticMode()) {
            stopLoop();
            lastNow = 0;
            renderFrame(0, true);
            return;
          }
          if (forceSingleFrame) {
            renderFrame(0, false);
          }
          if (!rafId) {
            lastNow = 0;
            rafId = requestAnimationFrame(tick);
          }
        };

        syncLoopRef.current = () => syncLoop(true);

        const applyTheme = () => {
          const nextLight = readIsLightTheme();
          if (nextLight === isLight) return;
          isLight = nextLight;
          const env = currentEnv();
          scene.environment = env;
          material.envMap = env;
          material.needsUpdate = false;
          // Render immediately so view-transition theme switches capture the updated chrome studio.
          if (!isPaused()) renderFrame(0, isStaticMode());
        };

        // Observe container size.
        syncSize();
        if (typeof ResizeObserver === "function") {
          resizeObserver = new ResizeObserver(() => {
            if (syncSize()) syncLoop(true);
          });
          resizeObserver.observe(container);
        }

        // Pause immediately when scrolled or hidden out of viewport.
        if (typeof IntersectionObserver === "function") {
          intersectionObserver = new IntersectionObserver(
            (entries) => {
              const entry = entries[entries.length - 1];
              inView = Boolean(entry?.isIntersecting);
              syncLoop(false);
            },
            { threshold: 0.01 },
          );
          intersectionObserver.observe(container);
        }

        // Observe dark/light theme changes on <html>.
        if (typeof MutationObserver === "function" && typeof document !== "undefined" && document.documentElement) {
          themeObserver = new MutationObserver(applyTheme);
          themeObserver.observe(document.documentElement, {
            attributes: true,
            attributeFilter: ["data-theme"],
          });
        }

        // Observe tab / window visibility directly as defense-in-depth for 0% background CPU.
        onVisibilityChange = () => {
          docHidden = readDocHidden();
          syncLoop(false);
        };
        if (typeof document !== "undefined") {
          document.addEventListener("visibilitychange", onVisibilityChange);
        }

        // Observe OS reduced-motion preference.
        if (typeof window.matchMedia === "function") {
          mediaQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
          onMotionChange = (event) => {
            reducedMotion = Boolean(event.matches);
            syncLoop(true);
          };
          if (typeof mediaQuery.addEventListener === "function") {
            mediaQuery.addEventListener("change", onMotionChange);
          } else if (typeof mediaQuery.addListener === "function") {
            mediaQuery.addListener(onMotionChange);
          }
        }

        // Clean WebGL context loss / restore handling.
        onContextLost = (event) => {
          event.preventDefault();
          contextLost = true;
          stopLoop();
          setReady(false);
        };
        onContextRestored = () => {
          contextLost = false;
          hasRendered = false;
          syncLoop(true);
        };
        canvas.addEventListener("webglcontextlost", onContextLost);
        canvas.addEventListener("webglcontextrestored", onContextRestored);

        // Render hero frame immediately on boot, then start continuous loop if not paused/still.
        if (!isPaused()) {
          renderFrame(0, isStaticMode());
        }
        syncLoop(false);
      })
      .catch(() => {
        if (!disposed) setReady(false);
      });

    return cleanup;
  }, []);

  const rootClass = `chrome-loop-3d${ready ? " is-ready" : ""}`;
  return (
    <div
      ref={containerRef}
      className={rootClass}
      data-chrome-state={ready ? (still ? "still" : hidden ? "paused" : "live") : "fallback"}
      aria-hidden="true"
    >
      <img
        className="chrome-loop-3d-fallback"
        src={kinoLoopUrl}
        width={220}
        height={220}
        alt=""
        draggable={false}
      />
      <canvas ref={canvasRef} className="chrome-loop-3d-canvas" />
    </div>
  );
}
