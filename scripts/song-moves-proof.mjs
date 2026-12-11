// Hand-run proof of song_move (engine/songMoves.js): one agent edit puts every move on a 14 s
// synthetic song (120 bpm: a pitched, decaying note on each beat over a steady low pad), one MP4
// render from the agent's render call, and the rendered sound measured. Nothing is played.
//
//   node scripts/song-moves-proof.mjs            prints the measurements as JSON
//
// Run it under `nice -n 10` with a load under 6 (one FFmpeg job at a time). Its temporary server
// folder is deleted at the end.
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createAgentClient } from "../backend/agent/client.mjs";
import { run, startTestServer } from "../backend/media.test.support.mjs";

const RATE = 48_000;
setImmediate(main);

async function main() {
const folder = await mkdtemp(join(tmpdir(), "kino-song-moves-"));
const server = await startTestServer();
try {
  // The song: each beat a note (220 Hz times a step of the scale, with its 12th harmonic) with a 5 ms
  // attack and an exp(-6 t) decay, over a 110 Hz pad that never stops (so a cut without a fade clicks).
  const note = "pow(2,mod(floor(2*t),8)/12)";
  const env = "min(1,mod(t,0.5)/0.005)*exp(-6*mod(t,0.5))";
  const expr = `0.25*sin(2*PI*110*t)+0.45*${env}*(sin(2*PI*220*${note}*t)+0.35*sin(2*PI*2640*${note}*t))`;
  const songPath = join(folder, "song.wav");
  await run("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", `aevalsrc=exprs='${expr}':s=${RATE}:d=14`, "-ac", "2", "-c:a", "pcm_s16le", songPath]);
  const client = createAgentClient({ url: server.baseUrl, ownerToken: server.ownerToken }, { name: "song-moves-proof" });
  const agent = async (verb, body) => {
    const reply = await (await server.api(`/api/agent/${verb}`, { method: "POST", body })).json();
    if (reply.isError) throw new Error(`${verb}: ${reply.text}`);
    return reply;
  };
  const project = "song-moves";
  await agent("project", { action: "create", id: project, name: "Song moves", width: 64, height: 36, duration: 14, background: "#000000" });
  const song = await client.importFile(songPath);
  await agent("edit", { project, ops: [{ op: "add_layer", layerType: "audio", name: "song", properties: { src: song.src, mediaDuration: 14 } }, { op: "detect_beats", layer: "song" }] });
  const moves = [
    { move: "gap", at: 2 }, { move: "stutter", at: 4, beats: 4, slice: "1/8" }, { move: "reverse", at: 6 },
    { move: "tape_stop", at: 7 }, { move: "muffle", at: 10, beats: 2 }, { move: "echo_out", at: 11 },
  ];
  const edited = await agent("edit", { project, ops: [{ op: "song_move", layer: "song", moves }] });
  const report = edited.data.songMoves;
  const started = await agent("render", { project, action: "start", quality: "draft", format: "mp4", options: { loudness: "off" } });
  const done = await agent("render", { project, action: "wait", job: started.data.job, timeout_s: 120 });
  const file = done.data.files[0];
  const rendered = join(folder, "rendered.f32");
  const source = join(folder, "source.f32");
  // The left channel alone: FFmpeg's stereo-to-mono sums two equal channels 3 dB over either.
  await run("ffmpeg", ["-v", "error", "-y", "-i", file.path, "-map", "0:a:0", "-af", "pan=mono|c0=c0", "-ar", String(RATE), "-f", "f32le", rendered]);
  await run("ffmpeg", ["-v", "error", "-y", "-i", songPath, "-af", "pan=mono|c0=c0", "-ar", String(RATE), "-f", "f32le", source]);
  const out = samples(await readFile(rendered)), src = samples(await readFile(source));
  console.log(JSON.stringify({ receipt: report?.summary ?? edited.text.slice(0, 2000), render: { path: file.path, sound: done.text.match(/sound: [^\n]*/)?.[0] }, measured: measure(out, src, report) }, null, 2));
} finally {
  await server.stop();
  await rm(folder, { recursive: true, force: true });
}
}

function samples(buffer) {
  return new Float32Array(buffer.buffer, buffer.byteOffset, Math.floor(buffer.length / 4));
}
const at = (seconds) => Math.round(seconds * RATE);
const db = (value) => Math.round(20 * Math.log10(Math.max(1e-10, value)) * 10) / 10;
const span = (list, from, to) => list.subarray(at(from), at(to));
const peak = (list) => list.reduce((most, value) => Math.max(most, Math.abs(value)), 0);
const rms = (list) => Math.sqrt(list.reduce((sum, value) => sum + value * value, 0) / Math.max(1, list.length));
// The largest jump between two neighboring samples.
const step = (list) => { let most = 0; for (let index = 1; index < list.length; index += 1) most = Math.max(most, Math.abs(list[index] - list[index - 1])); return most; };
// Normalized correlation of two equal-length stretches (1 is the same shape at any level).
function correlation(a, b) {
  let ab = 0, aa = 0, bb = 0;
  for (let index = 0; index < Math.min(a.length, b.length); index += 1) { ab += a[index] * b[index]; aa += a[index] * a[index]; bb += b[index] * b[index]; }
  return Math.round((ab / Math.sqrt(aa * bb)) * 10000) / 10000;
}
// The first time after `from` the 2 ms envelope passes half of the stretch's peak (an attack).
function attack(list, from, to) {
  const part = span(list, from, to), half = peak(part) / 2, window = at(0.002);
  for (let index = 0; index < part.length - window; index += window) if (peak(part.subarray(index, index + window)) >= half) return Math.round((from + index / RATE) * 1000) / 1000;
  return null;
}
// Zero crossings per second over a window: twice the main frequency of a plain note.
const crossings = (list) => { let count = 0; for (let index = 1; index < list.length; index += 1) if ((list[index] >= 0) !== (list[index - 1] >= 0)) count += 1; return Math.round(count / (list.length / RATE) / 2); };
// The share of a stretch's energy in its sample-to-sample differences: higher when it has more highs.
const highShare = (list) => { let diff = 0, all = 0; for (let index = 1; index < list.length; index += 1) { diff += (list[index] - list[index - 1]) ** 2; all += list[index] ** 2; } return Math.round((diff / Math.max(1e-12, all)) * 10000) / 10000; };

function measure(out, src, report) {
  const move = (name) => report.moves.find((entry) => entry.move === name);
  const gap = move("gap"), stutter = move("stutter"), reverse = move("reverse"), tape = move("tape_stop"), muffle = move("muffle"), echo = move("echo_out");
  const result = {};
  // Gap: silent inside (10 ms in from each edge, past the AAC frame's pre-echo), and the hit back on time.
  result.gap = { window: [gap.from, gap.to], peakDbfs: db(peak(span(out, gap.from + 0.01, gap.to - 0.022))), hitBackAt: attack(out, gap.to - 0.005, gap.to + 0.1), hit: gap.at };
  // Stutter: every slice is the first slice again; the joins' largest sample step against the song's own.
  const slice = (stutter.to - stutter.from) / stutter.layers.filter((id) => id.startsWith("song-stutter")).length;
  const first = span(src, stutter.from, stutter.from + slice);
  const starts = Array.from({ length: Math.round((stutter.to - stutter.from) / slice) }, (_, index) => stutter.from + index * slice);
  result.stutter = {
    slices: starts.length, sliceSeconds: Math.round(slice * 1000) / 1000,
    sameAsFirst: starts.map((time) => correlation(span(out, time + 0.01, time + slice - 0.01), first.subarray(at(0.01), at(slice - 0.01)))),
    attacks: starts.map((time) => attack(out, time - 0.01, time + slice / 2)),
    joinStep: Math.round(Math.max(...starts.slice(1).map((time) => step(span(out, time - 0.003, time + 0.003)))) * 10000) / 10000,
    songStep: Math.round(step(src) * 10000) / 10000,
    // The jump a join without its fades would make: the slice's last sample to its first.
    hardJoinStep: Math.round(Math.abs(src[at(stutter.from + slice) - 1] - src[at(stutter.from)]) * 10000) / 10000,
  };
  // Reverse: the window is the hit's own beat backwards. Searched in 1 ms steps: the song second the
  // heard stretch (10 ms in from the window's start) starts from, played backwards, and how well it matches.
  const heard = span(out, reverse.from + 0.01, reverse.to - 0.01);
  let best = { from: null, correlation: -1 };
  for (let end = at(reverse.from); end <= at(reverse.to + 1); end += 48) {
    const value = correlation(heard, Float32Array.from(Array.from(src.subarray(end - heard.length, end)).reverse()));
    if (value > best.correlation) best = { from: Math.round((end / RATE) * 1000) / 1000, correlation: value };
  }
  result.reverse = { window: [reverse.from, reverse.to], expectedFrom: Math.round((reverse.at + (reverse.to - reverse.from) - 0.01) * 1000) / 1000, heardReversedFrom: best.from, correlation: best.correlation };
  // Tape stop: the main frequency in 0.1 s windows falls.
  const windows = Array.from({ length: Math.floor((tape.to - tape.from) / 0.1) }, (_, index) => tape.from + index * 0.1);
  result.tapeStop = { window: [tape.from, tape.to], hzByTenth: windows.map((time) => crossings(span(out, time, time + 0.1))), sourceHz: crossings(span(src, tape.from, tape.from + 0.1)) };
  // Muffle: the highs' share inside the window against the same stretch of the song, and after the drop.
  result.muffle = { window: [muffle.from, muffle.to], highShareInside: highShare(span(out, muffle.from + 0.1, muffle.to - 0.03)), highShareSource: highShare(span(src, muffle.from + 0.1, muffle.to - 0.03)),
    highShareAfterDrop: highShare(span(out, muffle.to + 0.01, muffle.to + 0.4)), highShareSourceAfter: highShare(span(src, muffle.to + 0.01, muffle.to + 0.4)), dropAt: attack(out, muffle.to - 0.03, muffle.to + 0.1), hit: muffle.at };
  // Echo out: each repeat's level (dBFS RMS) falls.
  const repeats = echo.layers.filter((id) => id.startsWith("song-echo")).length, delay = 0.25;
  const echoStart = echo.at + delay;
  result.echoOut = { cutAt: echoStart, repeatRmsDb: Array.from({ length: repeats }, (_, index) => db(rms(span(out, echoStart + index * delay + 0.01, echoStart + (index + 1) * delay - 0.01)))) };
  result.mixPeakDbfs = db(peak(out));
  return result;
}
