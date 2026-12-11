// Dual-theme studio PMREM environment and custom liquid-chrome Mobius GLSL shader
// for ChromeLoop3D: 5 studio softboxes, dark negative-fill cards, moving 35mm sprocket
// perforations with bevel normals, and 1-bounce analytic Mobius self-reflections.
import { CAMERA_Z } from "./chromeLoopGeometry.js";

// Five studio softboxes from scripts/icon-art.py in Blender world space (Z-up, -Y camera).
export const STUDIO_SOFTBOXES = [
  { name: "key", pos: [-3, -6, 8], size: [7.0, 3.0], watts: 1400 },
  { name: "stripLeft", pos: [-7, -4, 0], size: [0.35, 9.0], watts: 900 },
  { name: "stripRight", pos: [7, -3, 1], size: [0.35, 9.0], watts: 900 },
  { name: "floor", pos: [0, -6, -7], size: [9.0, 1.2], watts: 350 },
  { name: "rim", pos: [0, 7, 3], size: [8.0, 1.0], watts: 900 },
];

/** Computes exact orthonormal emitting basis for each Blender studio softbox. */
export function buildSoftboxFrames(THREE) {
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
export function buildStudioEnvironment(THREE, pmremGenerator, softboxes, isLight) {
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

  if (isLight) {
    // Editorial bright-studio surround with bold dark charcoal negative-fill cards so chrome
    // keeps deep dark mirror ribbons on #f4f2ec paper instead of washing out to pale gray.
    addPanel(blenderToThree(THREE, 0, -14, 10), origin, 18, 9, 0xfaf7f0, 1.35);
    addPanel(blenderToThree(THREE, 0, -10, -11), origin, 20, 8, 0xf0ece2, 0.95);
    addPanel(blenderToThree(THREE, -13, 2, 5), origin, 14, 12, 0xe8e5dd, 0.65);
    addPanel(blenderToThree(THREE, 13, 2, 5), origin, 14, 12, 0xe8e5dd, 0.65);
    addPanel(blenderToThree(THREE, 0, -10, 1.5), origin, 10, 6.5, 0x050506, 1.0);
    addPanel(blenderToThree(THREE, -9, -7, -2), origin, 6, 11, 0x040405, 1.0);
    addPanel(blenderToThree(THREE, 9, -7, -2), origin, 6, 11, 0x040405, 1.0);
    addPanel(blenderToThree(THREE, 0, 12, -3), origin, 16, 10, 0x070709, 1.0);
  } else {
    // Dark studio dome (studio.exr strength ~0.3 feel): dim cool-neutral panels + pure black voids.
    addPanel(blenderToThree(THREE, -11, 5, 7), origin, 12, 8, 0xcad0da, 0.42);
    addPanel(blenderToThree(THREE, 11, 6, 5), origin, 11, 7, 0xd8dce4, 0.36);
    addPanel(blenderToThree(THREE, 0, -13, -6), origin, 14, 5, 0x9aa0aa, 0.28);
    addPanel(blenderToThree(THREE, 0, -9, 1), origin, 9, 6, 0x010102, 1.0);
    addPanel(blenderToThree(THREE, 0, 11, -4), origin, 14, 8, 0x010102, 1.0);
  }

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

float sprocketSdf(vec2 uv, float phase, out vec2 gradUv) {
  float cellU = fract(uv.x * SPROCKET_COUNT - phase) - 0.5;
  float pitchU = STRIP_CIRC / SPROCKET_COUNT;
  float px = cellU * pitchU;

  float centeredV = uv.y - 0.5;
  float sideSign = centeredV >= 0.0 ? 1.0 : -1.0;
  float across = abs(centeredV);
  float py = (across - 0.38) * STRIP_WIDTH;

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

bool isInsideSprocket(float uRad, float vCoord, float phase) {
  float across = abs(vCoord) / STRIP_WIDTH;
  if (across < 0.33 || across > 0.43) return false;
  float uUv = fract(uRad / TWO_PI_C);
  float cellU = abs(fract(uUv * SPROCKET_COUNT - phase) - 0.5);
  return cellU < 0.27;
}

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

  float alpha = rough * rough;
  float coreBlur = max(t * (alpha * 2.4 + 0.0045), 0.018);
  float core = 1.0 - smoothstep(-coreBlur * 0.5, coreBlur * 1.1, dist);

  float tailBlur = max(t * (rough * 0.36 + 0.016), 0.065);
  float tail = exp(-max(dist, 0.0) / tailBlur) * 0.20;
  float spreadMask = 1.0 - smoothstep(0.0, tailBlur * 3.8, max(dist, 0.0));
  return core + tail * spreadMask;
}

float dirLobe(vec3 d, vec3 centerDir, float sharpness) {
  return pow(max(0.0, dot(d, normalize(centerDir))), sharpness);
}

vec3 evalStudioRadiance(vec3 roBlender, vec3 rdBlender, float rough, float isLight, float runningGlow) {
  vec3 d = normalize(rdBlender);
  vec3 env;
  if (isLight > 0.5) {
    float scrimKeySweep = dirLobe(d, vec3(0.46, -0.58, 0.67), 6.5);
    float scrimLeftRim = dirLobe(d, vec3(-0.88, -0.18, 0.44), 5.5);
    float paperBounce = dirLobe(d, vec3(0.12, -0.45, -0.88), 4.2);
    float rearStudio = dirLobe(d, vec3(0.18, 0.88, 0.44), 5.5);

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
    float scrimKeySweep = dirLobe(d, vec3(0.46, -0.60, 0.65), 5.8);
    float scrimLeftRim = dirLobe(d, vec3(-0.92, -0.16, 0.36), 4.8);
    float scrimRightRim = dirLobe(d, vec3(0.92, 0.14, 0.36), 5.2);
    float scrimFloorBounce = dirLobe(d, vec3(0.08, -0.52, -0.85), 4.6);
    float scrimRearWall = dirLobe(d, vec3(0.18, 0.86, 0.47), 4.4);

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

  vec3 softboxTint = mix(vec3(0.98, 0.99, 1.0), vec3(1.0, 0.992, 0.975), isLight);
  float lightBoost = mix(1.0, 0.88, isLight);
  for (int i = 0; i < 5; i += 1) {
    float s = evalSoftboxSpec(
      roBlender, d, uBoxPos[i], uBoxAxisX[i], uBoxAxisY[i], uBoxNormal[i], uBoxHalf[i], rough
    );
    vec3 boxColor = softboxTint;
    if (i == 4 && runningGlow > 0.001) {
      boxColor = mix(boxColor, vec3(1.0, 0.89, 0.58), runningGlow * 0.65);
      s *= (1.0 + runningGlow * 0.45);
    }
    env += boxColor * (s * uBoxPower[i] * lightBoost);
  }
  return env;
}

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

bool traceMobiusSelfReflection(vec3 ro, vec3 rd, float phase, out vec3 hitPos, out vec3 hitNormal) {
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

    float alignedPrevD = abs(currU - prevU) > PI_C ? -prevD : prevD;
    if (alignedPrevD * currD <= 0.0) {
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

/** Builds the custom chrome MeshPhysicalMaterial with sprocket holes and 1-bounce self-reflection. */
export function createChromeMaterial(THREE, softboxes, envMap, isLight) {
  const uniforms = {
    uPhase: { value: 0 },
    uThemeLight: { value: isLight ? 1 : 0 },
    uRunningGlow: { value: 0 },
    uLocalCameraPos: { value: new THREE.Vector3(0, -CAMERA_Z, 0) },
    uStripToBlender: { value: new THREE.Matrix4() },
    uStripNormalToBlender: { value: new THREE.Matrix3() },
    uBoxPos: { value: softboxes.map((b) => b.pos.clone()) },
    uBoxAxisX: { value: softboxes.map((b) => b.axisX.clone()) },
    uBoxAxisY: { value: softboxes.map((b) => b.axisY.clone()) },
    uBoxNormal: { value: softboxes.map((b) => b.normal.clone()) },
    uBoxHalf: { value: softboxes.map((b) => b.halfSize.clone()) },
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
        `float kinoBevelFactor = 0.0;
vec2 kinoBevelGrad = vec2(0.0);
float kinoDividerMask = 0.0;
if (abs(vSheet) > 0.5) {
  float dHole = sprocketSdf(vStripUv, uPhase, kinoBevelGrad);
  float aaHole = max(fwidth(dHole), 0.0005);
  float coverage = smoothstep(-aaHole * 0.9, aaHole * 0.9, dHole);
  if (coverage <= 0.01) discard;
  diffuseColor.a = coverage;

  kinoBevelFactor = (1.0 - smoothstep(0.0, 0.013, max(dHole, 0.0))) * step(-aaHole, dHole);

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
vec3 localN = normalize(vLocalNormal) * (gl_FrontFacing ? 1.0 : -1.0);
if (kinoBevelFactor > 0.001) {
  vec3 bevelShift = normalize(vLocalTanU) * kinoBevelGrad.x + normalize(vLocalTanV) * kinoBevelGrad.y;
  localN = normalize(localN - bevelShift * (kinoBevelFactor * 0.55));
}
vec3 localV = normalize(uLocalCameraPos - vLocalPos);
vec3 localR = reflect(-localV, localN);

vec3 roBlender = (uStripToBlender * vec4(vLocalPos, 1.0)).xyz;
vec3 rdBlender = normalize(uStripNormalToBlender * localR);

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
  float hitDist = length(hitLocalPos - vLocalPos);
  float selfAo = smoothstep(0.05, 0.72, hitDist) * 0.88 + 0.12;
  tracedRadiance = bounceStudio * vec3(0.86, 0.87, 0.90) * selfAo;
} else {
  tracedRadiance = evalStudioRadiance(roBlender, rdBlender, material.roughness, uThemeLight, uRunningGlow);
}

float ndotv = saturate(dot(localN, localV));
float grazingRim = pow(1.0 - ndotv, 3.4);
if (uThemeLight > 0.5) {
  tracedRadiance *= mix(1.0, 0.44, grazingRim * 0.78);
} else {
  float edgeBoost = mix(0.22, 0.38, step(abs(vSheet), 0.5));
  tracedRadiance += vec3(0.76, 0.80, 0.86) * (grazingRim * edgeBoost);
}

if (uRunningGlow > 0.001) {
  float runRim = pow(1.0 - ndotv, 4.6);
  tracedRadiance += vec3(0.46, 0.38, 0.22) * (runRim * uRunningGlow);
}

radiance = radiance * 0.05 + tracedRadiance;
#ifdef USE_CLEARCOAT
  vec3 coatRadiance = evalStudioRadiance(roBlender, rdBlender, material.clearcoatRoughness, uThemeLight, uRunningGlow);
  clearcoatRadiance = clearcoatRadiance * 0.05 + coatRadiance;
#endif`,
      );
  };

  return { material, uniforms };
}
