// What a sound's code can use (`make_sound`). Every maker below keeps its own state, so make it
// once outside `sample` and call it for each sample in order.
const TAU = Math.PI * 2;
const { sin, cos, tan, tanh, exp, log, log2, pow, sqrt, abs, min, max, floor, ceil, round, sign, PI } = Math;
const clamp = (x, a = 0, b = 1) => min(max(x, a), b);
const mix = (a, b, k) => a + (b - a) * k;
const step = (a, b, x) => { const k = clamp((x - a) / (b - a)); return k * k * (3 - 2 * k); };
const gain = (db) => pow(10, db / 20);
const note = (midi) => 440 * pow(2, (midi - 69) / 12);

// A seeded random stream, 0 to 1: the same seed gives the same numbers every time.
const random = (seed = 1) => () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let v = Math.imul(seed ^ (seed >>> 15), seed | 1);
  v ^= v + Math.imul(v ^ (v >>> 7), v | 61);
  return ((v ^ (v >>> 14)) >>> 0) / 4294967296;
};
const noise = (seed = 1) => { const r = random(seed); return () => r() * 2 - 1; };
const pink = (seed = 1) => {
  const r = noise(seed); let a = 0, b = 0, c = 0;
  return () => {
    const w = r();
    a = 0.99765 * a + w * 0.099046; b = 0.963 * b + w * 0.2965164; c = 0.57 * c + w * 1.0526913;
    return (a + b + c + w * 0.1848) * 0.2;
  };
};

// Oscillators: call with the pitch in Hz (it may change every sample). saw and square do not alias.
const osc = (shape = "sine", phase = 0) => {
  const edge = (p, d) => p < d ? (p /= d, p + p - p * p - 1) : p > 1 - d ? (p = (p - 1) / d, p * p + p + p + 1) : 0;
  return (hz) => {
    const d = min(abs(hz) / SR, 0.5), p = phase;
    phase = (phase + d) % 1;
    if (shape === "saw") return 2 * p - 1 - edge(p, d);
    if (shape === "square") return (p < 0.5 ? 1 : -1) + edge(p, d) - edge((p + 0.5) % 1, d);
    if (shape === "triangle") return 1 - 4 * abs(p - 0.5);
    return sin(TAU * p);
  };
};

// Filters: f(x, hz, q). hz and q may change every sample.
const filter = (kind) => {
  let a = 0, b = 0;
  return (x, hz, q = 0.7) => {
    const g = tan(PI * clamp(hz, 10, SR * 0.49) / SR), k = 1 / max(q, 0.05);
    const v = (x - (g + k) * a - b) / (1 + g * (g + k));
    const band = g * v + a, low = g * band + b;
    a = 2 * band - a; b = 2 * low - b;
    return kind === "low" ? low : kind === "high" ? v : band * k;
  };
};
const lowpass = () => filter("low"), highpass = () => filter("high"), bandpass = () => filter("band");
// Follows x slowly: `seconds` to cover about two thirds of a change.
const smooth = (seconds, value = 0) => { const k = 1 - exp(-1 / (SR * max(seconds, 1e-5))); return (x) => (value += (x - value) * k); };

// A struck, scraped or blown body: modes([[hz, seconds, amount], ...]) rings at those pitches,
// each dying away (60 dB) in its seconds. Feed it a click, a noise burst or a recording.
// A long blow on its own pitch builds up far above the blow; `level` says how high its loudest
// moment comes out. Without it the ring stays as it is, unless the whole sound then goes over 1.
let __rings = [], __turn = [];
const modes = (list, level) => {
  const bad = Array.isArray(list) ? list.find((m) => !(Array.isArray(m) && [m[0], m[1], m[2] ?? 1].every(Number.isFinite))) : list ?? null;
  if (bad !== undefined) throw new Error(`modes wants [[hz, seconds, amount], ...], such as modes([[190, 0.12, 1], [415, 0.07, 0.6]]); it got ${String(JSON.stringify(bad)).slice(0, 60)}`);
  const rows = list.filter((m) => m[0] > 0 && m[0] < SR * 0.49), n = rows.length;
  const c = new Float64Array(n), r2 = new Float64Array(n), g = new Float64Array(n);
  const y1 = new Float64Array(n), y2 = new Float64Array(n);
  rows.forEach(([hz, seconds, amount = 1], i) => {
    const r = exp(-6.908 / (max(seconds, 1e-3) * SR)), w = TAU * hz / SR;
    c[i] = 2 * r * cos(w); r2[i] = r * r; g[i] = amount * sin(w);
  });
  const ring = { level, most: rows.reduce((m, row) => max(m, abs(row[2] ?? 1)), 0), fed: 0, top: 0 };
  const turn = __turn[__rings.push(ring) - 1] ?? 1;
  return (x) => {
    let out = 0;
    for (let i = 0; i < n; i += 1) { const y = g[i] * x + c[i] * y1[i] - r2[i] * y2[i]; y2[i] = y1[i]; y1[i] = y; out += y; }
    if (x > ring.fed) ring.fed = x; else if (-x > ring.fed) ring.fed = -x;
    if (out > ring.top) ring.top = out; else if (-out > ring.top) ring.top = -out;
    return out * turn;
  };
};
// A plucked string or a pipe: string(lowest hz) gives s(x, hz, seconds, bright).
const string = (lowest = 20) => {
  const d = delay(1 / lowest); let last = 0, old = 0;
  return (x, hz, seconds = 2, bright = 0.5) => {
    const y = d.read(1 / hz - 0.5 / SR);
    last = mix(old, y, 0.5 + 0.5 * bright); old = y;
    d.write(x + last * pow(0.001, 1 / (hz * max(seconds, 1e-3))));
    return y;
  };
};
// delay(longest seconds): d(x, seconds) gives x from that long ago; .read(seconds) and .write(x)
// are its two halves, for feedback.
function delay(longest) {
  const buf = new Float32Array(ceil(longest * SR) + 4), n = buf.length; let w = 0;
  const read = (seconds) => { const p = (w - clamp(seconds * SR, 1, n - 3) + n) % n, i = floor(p), f = p - i; return buf[i] + (buf[(i + 1) % n] - buf[i]) * f; };
  const write = (x) => { buf[w] = x; w = (w + 1) % n; };
  return Object.assign((x, seconds) => { write(x); return read(seconds); }, { read, write });
}
// A room: r(left, right) gives [left, right] of the echoes only. seconds to die away, bright 0 to 1.
const room = (seconds = 2, bright = 0.5, size = 1) => {
  const lens = [0.0297, 0.0371, 0.0411, 0.0437, 0.0533, 0.0617, 0.0677, 0.0743].map((s) => s * size);
  const lines = lens.map((s) => delay(s + 0.01)), damp = lens.map(() => 0);
  const early = [0.0043, 0.0091].map((s) => delay(s * size + 0.01)), out = new Float64Array(8);
  const back = lens.map((s) => pow(0.001, s / max(seconds, 0.05))), k = 0.15 + 0.85 * bright;
  return (l, r = l) => {
    const inL = l + early[0](l, 0.0043 * size) * 0.6, inR = r + early[1](r, 0.0091 * size) * 0.6;
    let sum = 0;
    for (let i = 0; i < 8; i += 1) { damp[i] += (lines[i].read(lens[i]) - damp[i]) * k; out[i] = damp[i]; sum += out[i]; }
    for (let i = 0; i < 8; i += 1) lines[i].write((i & 1 ? inR : inL) * 0.5 + (out[i] - sum * 0.25) * back[i]);
    return [(out[0] - out[2] + out[4] - out[6]) * 0.5, (out[1] - out[3] + out[5] - out[7]) * 0.5];
  };
};

// An envelope: 0 before `at`, up in `attack`, then falls to a thousandth in `fall` seconds.
const hit = (t, at = 0, attack = 0.002, fall = 0.4) => t < at ? 0 : t < at + attack ? (t - at) / attack : exp(-6.908 * (t - at - attack) / fall);

function fft(re, im, back) {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i += 1) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) { [re[i], re[j]] = [re[j], re[i]]; [im[i], im[j]] = [im[j], im[i]]; }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const half = len >> 1, turn = (back ? TAU : -TAU) / len, cs = new Float64Array(half), sn = new Float64Array(half);
    for (let k = 0; k < half; k += 1) { cs[k] = cos(turn * k); sn[k] = sin(turn * k); }
    for (let i = 0; i < n; i += len) for (let k = 0; k < half; k += 1) {
      const a = i + k, b = a + half, x = re[b] * cs[k] - im[b] * sn[k], y = re[b] * sn[k] + im[b] * cs[k];
      re[b] = re[a] - x; im[b] = im[a] - y; re[a] += x; im[a] += y;
    }
  }
  if (back) for (let i = 0; i < n; i += 1) { re[i] /= n; im[i] /= n; }
}
// convolve(a, b): a heard through b (a voice through a bell, a hammer through fire), as loud as a.
function convolve(a, b) {
  a = a.L || a; b = b.L || b;
  let n = 1; while (n < a.length + b.length) n <<= 1;
  const ar = new Float64Array(n), ai = new Float64Array(n), br = new Float64Array(n), bi = new Float64Array(n);
  ar.set(a); br.set(b); fft(ar, ai); fft(br, bi);
  for (let i = 0; i < n; i += 1) { const x = ar[i] * br[i] - ai[i] * bi[i]; ai[i] = ar[i] * bi[i] + ai[i] * br[i]; ar[i] = x; }
  fft(ar, ai, true);
  const out = new Float32Array(a.length + b.length); let top = 0, own = 0;
  for (let i = 0; i < out.length; i += 1) { out[i] = ar[i]; top = max(top, abs(out[i])); }
  for (let i = 0; i < a.length; i += 1) own = max(own, abs(a[i]));
  if (top > 0) for (let i = 0; i < out.length; i += 1) out[i] *= own / top;
  return tape(out, out);
}
// A recording: tape(t) is its sound at t seconds (both channels' average), so speed, direction
// and jumps are only how you move t. .left(t) .right(t) .L .R .dur
function tape(L, R = L) {
  const at = (buf) => (t) => {
    const p = t * SR, i = floor(p), f = p - i;
    if (i < 1 || i > buf.length - 3) return 0;
    const a = buf[i - 1], b = buf[i], c = buf[i + 1], d = buf[i + 2];
    return b + 0.5 * f * (c - a + f * (2 * a - 5 * b + 4 * c - d + f * (3 * (b - c) + d - a)));
  };
  const left = at(L), right = at(R);
  return Object.assign(L === R ? (t) => left(t) : (t) => (left(t) + right(t)) / 2, { left, right, L, R, dur: L.length / SR });
}
// Where a sound sits: pan(x, -1 left to 1 right) gives [left, right].
const pan = (x, p) => { const a = (clamp(p, -1, 1) + 1) * PI / 4; return [x * cos(a) * 1.4142, x * sin(a) * 1.4142]; };
