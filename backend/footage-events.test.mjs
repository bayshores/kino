// Footage events (backend/footage/events.mjs, footage/analyze.mjs): impacts, light and motion at
// the clip's own frame rate, and frames per drawing. A clip made here: a white square drawn on 2s
// moves right and hits a wall at 1.5 s, then the room's light comes up over 3 frames at 3 s, then
// one inverted frame at 3.5 s; then a texture pans right from 4 s and at 4.75 s cuts to another,
// brighter texture panning left (a cut, not a hit).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { ffmpeg, skipWithoutMediaTools } from "./media.test.support.mjs";
import { measureFootage } from "./footage/analyze.mjs";
import { GRID_H, GRID_W, eventWindows, footageEvents, phaseShift } from "./footage/events.mjs";
import { createHeroCache, fileMoments, heroPlaces, heroPlacesLine, heroPrompts, HIGHLIGHT_PROMPTS, highlightScore, rankHeroes, songPlaces } from "./footage/heroes.mjs";

process.env.KINO_MEASURE_HELPER = "none";
const WIDTH = 320, HEIGHT = 180, FPS = 24, SECONDS = 5.5;
const WALL_FRAME = 36; // 1.5 s
const PAN_FRAME = 96, CUT_FRAME = 114; // 4 s, 4.75 s

// Fixed noise (drawn in 32 px blocks), one pattern per seed.
const noise = (x, y, seed) => ((Math.sin(x * 12.9898 + y * 78.233 + seed * 37.719) * 43758.5453) % 1 + 1) % 1;

// One frame of the clip, 8-bit gray.
function frameAt(index) {
  const pixels = Buffer.alloc(WIDTH * HEIGHT);
  if (index >= PAN_FRAME) {
    // On 2s too, 12 px a drawing.
    const [seed, shift] = index < CUT_FRAME ? [1, 12 * Math.floor((index - PAN_FRAME) / 2)] : [2, -12 * Math.floor((index - CUT_FRAME) / 2)];
    for (let y = 0; y < HEIGHT; y += 1) for (let x = 0; x < WIDTH; x += 1) {
      pixels[y * WIDTH + x] = Math.round((seed === 1 ? 60 : 120) + 130 * noise(Math.floor((x - shift) / 32), Math.floor(y / 32), seed));
    }
    return pixels;
  }
  const ramp = Math.min(3, Math.max(0, index - 72 + 1)) / 3; // frames 72 to 74 brighten
  const back = Math.round(30 + 90 * ramp);
  pixels.fill(back);
  // The wall: a darker band on the right.
  for (let y = 0; y < HEIGHT; y += 1) for (let x = 260; x < WIDTH; x += 1) pixels[y * WIDTH + x] = back - 20;
  const drawing = Math.floor(Math.min(index, WALL_FRAME) / 2) * 2; // on 2s
  const left = 20 + Math.round((drawing / WALL_FRAME) * 208);
  for (let y = 70; y < 110; y += 1) for (let x = left; x < left + 32; x += 1) pixels[y * WIDTH + x] = 240;
  if (index === 84) for (let i = 0; i < pixels.length; i += 1) pixels[i] = 255 - pixels[i];
  return pixels;
}

async function makeClip(file) {
  const child = spawn(ffmpeg, ["-hide_banner", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", `${WIDTH}x${HEIGHT}`, "-r", String(FPS), "-i", "pipe:0",
    "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-pix_fmt", "yuv420p", file], { stdio: ["pipe", "ignore", "pipe"] });
  let stderr = "";
  child.stderr.on("data", (chunk) => { stderr += chunk; });
  const closed = new Promise((resolve, reject) => child.once("close", (code) => (code === 0 ? resolve() : reject(new Error(stderr)))));
  for (let index = 0; index < FPS * SECONDS; index += 1) {
    if (!child.stdin.write(frameAt(index))) await new Promise((resolve) => child.stdin.once("drain", resolve));
  }
  child.stdin.end();
  await closed;
}

test("phase correlation reads which way the picture moved", () => {
  // A textured picture (2 px blocks of fixed noise) moved right by `shift` grid pixels.
  const grid = (shift) => {
    const out = new Float32Array(GRID_W * GRID_H);
    const noise = (x, y) => ((Math.sin(x * 12.9898 + y * 78.233) * 43758.5453) % 1 + 1) % 1;
    for (let y = 0; y < GRID_H; y += 1) for (let x = 0; x < GRID_W; x += 1) out[y * GRID_W + x] = noise(Math.floor((x - shift) / 2), Math.floor(y / 2));
    return out;
  };
  const moved = phaseShift(grid(0), grid(4));
  assert.ok(Math.abs(moved.dx * GRID_W - 4) < 0.5 && Math.abs(moved.dy) < 0.01, JSON.stringify(moved));
  assert.ok(moved.peak > 0.3);
  // Nothing moves and nothing new: no events, no drawing rate.
  assert.deepEqual(footageEvents([{ start: 0, fps: 24, frames: Array.from({ length: 24 }, () => grid(0)) }]), { events: [], drawing: null });
  // A square moving right at a steady 3 grid px a frame, drawn on 4s: no stop between drawings.
  const square = (index) => {
    const out = new Float32Array(GRID_W * GRID_H).fill(0.2);
    const left = 4 + 3 * Math.floor(index / 4) * 4;
    for (let y = 26; y < 38; y += 1) for (let x = left; x < left + 12; x += 1) out[y * GRID_W + x] = 0.9;
    return out;
  };
  const onFours = footageEvents([{ start: 0, fps: 24, frames: Array.from({ length: 36 }, (_, index) => square(index)) }]);
  assert.ok(onFours.events.some((event) => event.kind === "motion" && event.dir === "right"), JSON.stringify(onFours));
  assert.deepEqual(onFours.events.filter((event) => event.kind === "impact"), []);
});

test("close-look windows go to flashes and light, not cuts, across the whole clip", () => {
  // 5 minutes at 24 fps: a hard cut every 106 frames, a 1-frame flash at 250 s, and light rising
  // 0.02 a frame for 10 frames at 200 s (under the 1-frame jump of 0.05).
  const frames = 300 * 24;
  const luma = Array.from({ length: frames }, (_, i) => 0.4 + 0.02 * Math.min(10, Math.max(0, i - 4800)));
  const change = Array.from({ length: frames }, (_, i) => (i > 0 ? 0.01 : 0)), back = Array(frames).fill(0.01);
  for (let i = 106; i < frames; i += 106) { change[i] = 0.3; back[i] = 0.3; }
  change[6000] = 0.3; back[6000] = 0.005; change[6001] = 0.3;
  const windows = eventWindows({ luma, change, back }, 24, 300);
  const covers = (t) => windows.some(([start, end]) => start <= t && end >= t);
  assert.ok(covers(250) && covers(4808 / 24), JSON.stringify(windows));
  assert.ok(windows.at(-1)[0] > 200 && windows[0][1] < 60, JSON.stringify(windows));
});

test("a clip's impacts, light, motion and drawing rate, at its own frame rate", { skip: skipWithoutMediaTools }, async () => {
  const folder = await mkdtemp(path.join(tmpdir(), "kino-footage-events-"));
  try {
    const file = path.join(folder, "events.mp4");
    await makeClip(file);
    const measured = await measureFootage(file, { width: WIDTH, height: HEIGHT, duration: SECONDS });
    assert.equal(measured.version, 2);
    assert.equal(measured.rate, 24);
    const frame = 1 / FPS;
    const near = (kind, t, extra = () => true) => measured.events.find((event) => event.kind === kind && Math.abs(event.t - t) <= frame + 1e-3 && extra(event));
    const contact = near("impact", WALL_FRAME / FPS, (event) => event.how === "contact");
    assert.ok(contact, JSON.stringify(measured.events));
    assert.equal(contact.dir, "right");
    const light = near("light", 74 / FPS);
    assert.ok(light && light.from <= 73 / FPS && light.from >= 71 / FPS, JSON.stringify(measured.events));
    const flash = near("impact", 84 / FPS, (event) => event.how === "frame");
    assert.ok(flash && flash.frames === 1, JSON.stringify(measured.events));
    assert.ok(measured.events.some((event) => event.kind === "motion" && event.dir === "right" && event.t < WALL_FRAME / FPS), JSON.stringify(measured.events));
    // No false impact while the square is still or the light holds, and none at the cuts.
    assert.equal(measured.events.filter((event) => event.kind === "impact").length, 2, JSON.stringify(measured.events));
    assert.ok(measured.events.some((event) => event.kind === "motion" && event.t >= CUT_FRAME / FPS && event.dir === "left"), JSON.stringify(measured.events));
    assert.deepEqual(measured.drawing && { frames: measured.drawing.frames, perSecond: measured.drawing.perSecond }, { frames: 2, perSecond: 12 });
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
});

// Heroes (footage/heroes.mjs): a calm clip, one with a hit (impact, motion, a louder sound) at
// 4 s and an impact on its first frame (the cut that made it), and one whose light comes up at 2 s.
function calmMeasure({ hit = null, light = null } = {}) {
  const samples = Array.from({ length: 32 }, (_, index) => {
    const t = index / 4;
    const bright = light !== null && t >= light ? 0.7 : 0.2;
    const near = hit !== null && Math.abs(t - hit) < 0.01;
    return { t, luma: bright, change: near ? 0.2 : 0.01, motion: near ? 0.8 : 0.05 };
  });
  const events = [...(hit !== null ? [{ t: hit, kind: "impact", confidence: 0.9 }, { t: 0, kind: "impact", confidence: 1 }] : []), ...(light !== null ? [{ t: light, kind: "light", confidence: 0.8 }] : [])];
  return { duration: 8, fps: 4, samples, events };
}

test("heroes rank a clip's hit first, name its signals and skip a clip's first frame", () => {
  const loud = { curve: Array.from({ length: 16 }, (_, index) => (index === 8 ? -10 : -30)) };
  const files = [
    { src: "calm", name: "calm", moments: fileMoments(calmMeasure()) },
    { src: "hit", name: "hit", moments: fileMoments(calmMeasure({ hit: 4 }), { loudness: loud }) },
    { src: "light", name: "light", moments: fileMoments(calmMeasure({ light: 2 })) },
  ];
  assert.ok(files[1].moments.every((moment) => moment.t >= 0.4), "no moment on the cut that starts the clip");
  const heroes = rankHeroes(files);
  assert.deepEqual([heroes[0].name, heroes[0].t], ["hit", 4]);
  assert.match(heroes[0].reason, /impact 0\.9 .*sound \+20 dB|impact 0\.9 .*motion 0\.8/);
  const lit = heroes.find((hero) => hero.name === "light");
  assert.ok(lit && Math.abs(lit.t - 2) <= 0.5 && /light change/.test(lit.reason), "the light coming up is a hero");
  assert.ok(heroes.findIndex((hero) => hero.name === "calm") === -1 || heroes.findIndex((hero) => hero.name === "calm") > heroes.indexOf(lit));
  // A line said joins the moment near it.
  const said = rankHeroes([{ ...files[1], lines: [{ start: 4.3, text: "go" }] }]);
  assert.match(said[0].reason + JSON.stringify(said[0].signals), /"line":1/);
  // Sound counts against the clip's own level: coming up from silence at its start is no rise.
  const fromSilence = { curve: Array.from({ length: 16 }, (_, index) => (index < 2 ? -70 : -30)) };
  assert.ok(fileMoments(calmMeasure(), { loudness: fromSilence }).every((moment) => moment.loud === 0));
  // In a shot's first 1.5 s only its clear peak counts: a weaker hit at 0.8 s gives way to the one at 4 s.
  const early = calmMeasure({ hit: 4 });
  early.events.push({ t: 0.8, kind: "impact", confidence: 0.5 });
  assert.deepEqual(fileMoments(early).map((moment) => moment.t).filter((t) => t < 1.5), []);
});

test("a file's hero moments are made once, kept by its size and modified time", async () => {
  const folder = await mkdtemp(path.join(tmpdir(), "kino-heroes-"));
  try {
    const file = path.join(folder, "clip.mp4");
    await writeFile(file, "one");
    let made = 0;
    const make = async () => { made += 1; return [{ t: made }]; };
    assert.deepEqual(await createHeroCache().moments(file, make), [{ t: 1 }]);
    const fresh = createHeroCache();
    assert.deepEqual(await fresh.moments(file, make), [{ t: 1 }], "read from the .heroes-v1 file beside it");
    assert.deepEqual(await fresh.moments(file), [{ t: 1 }], "then from memory");
    assert.equal(made, 1);
    assert.equal(await createHeroCache().moments(path.join(folder, "other.mp4"), null), null, "no file: nothing");
    await writeFile(file, "changed");
    await utimes(file, new Date(), new Date(Date.now() + 5000));
    assert.equal(await createHeroCache().moments(file), null, "a changed file reads nothing kept");
    assert.deepEqual(await createHeroCache().moments(file, make), [{ t: 2 }]);
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
});

test("the board says where the picked heroes are in the edit, as advice", () => {
  const picks = [{ src: "a", name: "F1.2", t: 4 }, { src: "b", name: "F3.1", t: 1.5 }, { src: "a", name: "F1.2", t: 9 }];
  const plays = [{ src: "a", from: 3, to: 6, at: (file) => 10 + file - 3 }];
  const places = heroPlaces(picks, plays);
  assert.deepEqual(places.map((place) => place.at), [11, null, null]);
  assert.equal(heroPlacesLine(places), "heroes picked: 1 F1.2 4.0 s at 11.0 s · 2 F3.1 1.5 s not in the edit · 3 F1.2 9.0 s not in the edit. Put them on the hook, the turn and the payoff.");
  assert.equal(heroPlacesLine(heroPlaces(picks.slice(0, 1), plays)), "heroes picked: 1 F1.2 4.0 s at 11.0 s.");
  // With a song (its music map): each place names its section, the advice the drop and the section starts.
  const sections = [{ kind: "intro", from: 0, to: 12 }, { kind: "build", from: 12, to: 20 }, { kind: "drop", from: 20, to: 40 }];
  const song = songPlaces([{ src: "song", start: 0, end: 30, from: 10, to: 40 }], { song: { sections } });
  assert.equal(heroPlacesLine(places, { song }), "heroes picked: 1 F1.2 4.0 s at 11.0 s (drop) · 2 F3.1 1.5 s not in the edit · 3 F1.2 9.0 s not in the edit. Put them on the hook, the turn and the payoff (song: drop at 10.0 s; sections start intro 0.0, build 2.0, drop 10.0 s).");
});

test("a picture that looks like a highlight (SigLIP) outranks the same signals that look plain", async () => {
  const prompts = await heroPrompts();
  assert.equal(prompts.highlight.length, HIGHLIGHT_PROMPTS.length, "the shipped prompt vectors load");
  const unit = (k) => Float32Array.from({ length: 4 }, (_, index) => (index === k ? 1 : 0));
  const toy = { highlight: [unit(0)], plain: [unit(1)] };
  assert.equal(highlightScore(unit(0), toy), 1);
  assert.equal(highlightScore(null, toy), null);
  const moments = fileMoments(calmMeasure({ hit: 4 }));
  const heroes = rankHeroes([{ src: "plain", name: "plain", moments: moments.map((moment) => ({ ...moment, highlight: -0.05 })) },
    { src: "trick", name: "trick", moments: moments.map((moment) => ({ ...moment, highlight: 0.05 })) }]);
  assert.equal(heroes[0].name, "trick");
  assert.match(heroes[0].reason, /^looks like a highlight \+0\.05/);
});

test("a moment inside a burned-in subtitle ranks below the same moment of a clean clip, and says why", () => {
  const moments = fileMoments(calmMeasure({ hit: 4 }));
  const subtitles = [{ from: 3.5, to: 4.5, box: [0.4, 0.9, 0.2, 0.04], words: "It hurts!" }];
  const heroes = rankHeroes([{ src: "subbed", name: "subbed", moments, subtitles }, { src: "clean", name: "clean", moments }]);
  assert.equal(heroes[0].name, "clean");
  const subbed = heroes.find((hero) => hero.name === "subbed");
  assert.match(subbed.reason, /a subtitle is burned in here/);
  assert.ok(subbed.score < heroes[0].score);
});
