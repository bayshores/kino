// Procedural thick Mobius film-ribbon geometry and base camera/pose constants matching
// scripts/icon-art.py for ChromeLoop3D. Pure math and Three.js BufferGeometry construction.

// Exact Mobius solid dimensions from scripts/icon-art.py.
export const MOBIUS_R = 1.62;
export const MOBIUS_W = 0.74;
export const MOBIUS_H = 0.025;
export const SEG_U = 320;
export const SEG_V = 20;

// Base pose from scripts/icon-art.py (Blender XYZ Euler: 42 deg, 6 deg, -40 deg).
const DEG = Math.PI / 180;
export const BASE_RX = 42 * DEG;
export const BASE_RY = 6 * DEG;
export const BASE_RZ = -40 * DEG;

// Long telephoto framing matching scripts/icon-art.py (calm perspective, ~12% margin).
export const CAMERA_FOV = 19.0;
export const CAMERA_Z = 16.5;

function normalize3(x, y, z) {
  const len = Math.hypot(x, y, z) || 1;
  return [x / len, y / len, z / len];
}

function cross3(ax, ay, az, bx, by, bz) {
  return [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx];
}

/** Evaluates point, smooth surface normal, and tangent frame on the Mobius mid-surface. */
export function evalMobiusPoint(u, v) {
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
 * Builds the closed thick solid Mobius ribbon matching scripts/icon-art.py:
 * seamless half-twist stitching (top connects to bottom mirrored across v at u = 2*pi)
 * and split sharp-normal edge walls (>50 deg sharp crease on the thin rim walls).
 */
export function buildMobiusGeometry(THREE) {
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
      const ta = topOffset + i * rows + j;
      const tb = topOffset + (i + 1) * rows + j;
      const tc = topOffset + (i + 1) * rows + (j + 1);
      const td = topOffset + i * rows + (j + 1);
      indices.push(ta, tb, tc, ta, tc, td);

      const ba = botOffset + i * rows + j;
      const bb = botOffset + (i + 1) * rows + j;
      const bc = botOffset + (i + 1) * rows + (j + 1);
      const bd = botOffset + i * rows + (j + 1);
      indices.push(ba, bc, bb, ba, bd, bc);
    }

    const pt0 = wallPosOffset + i * 2;
    const pb0 = pt0 + 1;
    const pt1 = pt0 + 2;
    const pb1 = pt0 + 3;
    indices.push(pt0, pt1, pb1, pt0, pb1, pb0);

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
