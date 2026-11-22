import test from "node:test";
import assert from "node:assert/strict";
import { createDocument, createLayer, createScene } from "./model.js";
import { mediaPlaybackRange } from "./playback.js";
import { volumeAt, lowpassSampler } from "./animation.js";
import { applyOperations } from "./operations.js";
import { applySongMoveOperation, planSongMoves, MOVE_FADE } from "./songMoves.js";

// A 12 s song at 120 bpm (a beat is 0.5 s, a bar 2 s), a heavy hit on the bar line at 8 s.
function songDocument({ layers = [], duration = 12, songEnd = null } = {}) {
  const beats = Array.from({ length: 24 }, (_, index) => ({ name: `beat-${index + 1}`, time: index * 0.5, kind: "beat", ...(index % 4 === 0 ? { downbeat: true } : {}) }));
  const cues = [...beats, { name: "onset-1", time: 4.02, kind: "onset", weight: 0.4 }, { name: "accent-1", time: 8.01, kind: "accent", weight: 0.95 }, { name: "onset-2", time: 9.5, kind: "onset", weight: 0.5 }];
  const music = createLayer("audio", { id: "music", name: "music", src: "/api/media/song.wav", mediaStart: 0, mediaOffset: 0, ...(songEnd ? { mediaDuration: songEnd } : {}), mediaSourceDuration: 12, volume: 0.8, animations: [] });
  return createDocument({ rhythm: { bpm: 120, offset: 0 }, cues, scenes: [createScene({ id: "s1", name: "s1", duration, layers: [music, ...layers] })] });
}
const layersOf = (document) => document.scenes[0].layers;
const byId = (document, id) => layersOf(document).find((layer) => layer.id === id);
const range = (document, id) => mediaPlaybackRange(byId(document, id), document.scenes[0].duration);

test("a gap takes the song out right before the hit, keeping its clock, with 4 ms edges", () => {
  const document = songDocument();
  const report = applySongMoveOperation(document, { sceneId: "s1", layerId: "music", moves: [{ move: "gap", at: 8 }] });
  // at snaps to the accent 8.01 (within 3 frames); half a beat before it is silent.
  assert.equal(report.moves[0].at, 8.01);
  assert.match(report.summary, /^gap at 8\.01 s \(on accent-1 weight 0\.95, on a bar line\): music silent from 7\.76 to 8\.01 s \(half a beat\)/);
  const [before, after] = report.moves[0].layers;
  assert.deepEqual([range(document, before).end, range(document, after).start, range(document, after).offset], [7.76, 8.01, 8.01]);
  assert.ok(volumeAt(byId(document, before), 7.76) < 1e-9);
  assert.ok(volumeAt(byId(document, after), 8.01) < 1e-9);
  assert.equal(volumeAt(byId(document, after), 8.01 + MOVE_FADE), 0.8);
});

test("a stutter repeats one slice up to the hit, a reverse plays the hit's beat backwards, a tape stop ramps speed to 0", () => {
  const stutter = songDocument();
  const report = applySongMoveOperation(stutter, { sceneId: "s1", layerId: "music", moves: [{ move: "stutter", at: 8, slice: "1/16" }] });
  const slices = report.moves[0].layers.filter((id) => id.startsWith("song-stutter"));
  assert.equal(slices.length, 8);
  // Each slice plays the same 0.125 s of the file, one after the other, faded in and out.
  assert.deepEqual(slices.map((id) => [byId(stutter, id).mediaStart, byId(stutter, id).mediaOffset, byId(stutter, id).mediaDuration]).slice(0, 2), [[7.01, 7.01, 0.125], [7.135, 7.01, 0.125]]);
  assert.ok(volumeAt(byId(stutter, slices[1]), 7.135) < 1e-9);
  assert.equal(volumeAt(byId(stutter, slices[1]), 7.135 + 0.06), 0.8);

  const reverse = songDocument();
  const [rev] = applySongMoveOperation(reverse, { sceneId: "s1", moves: [{ move: "reverse", at: 8 }] }).moves;
  const back = byId(reverse, rev.layers.find((id) => id.startsWith("song-reverse")));
  assert.deepEqual([back.mediaStart, back.mediaOffset, back.mediaDuration, back.mediaReverse], [7.51, 8.01, 0.5, true]);

  const tape = songDocument();
  const [stop] = applySongMoveOperation(tape, { sceneId: "s1", moves: [{ move: "tape_stop", at: 4 }] }).moves;
  const slow = byId(tape, stop.layers.find((id) => id.startsWith("song-tapestop")));
  assert.deepEqual(slow.animations.filter((animation) => animation.to.speed !== undefined).map((animation) => [animation.start, animation.duration, animation.from.speed, animation.to.speed]), [[4.02, 1, 1, 0]]);
  assert.equal(range(tape, stop.layers.find((id) => id.startsWith("music-part"))).start, 5.02);
});

test("an echo out repeats the hit's slice quieter and darker; a muffle closes the song's lowpass and opens on the hit", () => {
  const echo = songDocument();
  const [out] = applySongMoveOperation(echo, { sceneId: "s1", moves: [{ move: "echo_out", at: 8 }] }).moves;
  const repeats = out.layers.filter((id) => id.startsWith("song-echo")).map((id) => byId(echo, id));
  // A 1/8 note is 0.25 s at 120 bpm: the hit's first 0.25 s plays, then repeats 0.25 s apart.
  assert.deepEqual(repeats.map((layer) => [layer.mediaStart, layer.mediaOffset, layer.volume, layer.lowpass]).slice(0, 3), [[8.26, 8.01, 0.4, 8000], [8.51, 8.01, 0.2, 4800], [8.76, 8.01, 0.1, 2880]]);
  assert.equal(range(echo, "music").end, 8.26);

  const muffle = songDocument();
  applySongMoveOperation(muffle, { sceneId: "s1", moves: [{ move: "muffle", at: 8, beats: 4 }] });
  const cutoff = lowpassSampler(byId(muffle, "music"));
  assert.deepEqual([cutoff(5.9), Math.round(cutoff(7)), cutoff(8.01)], [0, 450, 0]);
});

test("after a move splits the song, duck_audio, a fade and a delete on the song's ID reach every piece", () => {
  const voice = createLayer("audio", { id: "vo", name: "vo", src: "/api/media/vo.wav", mediaStart: 6, mediaDuration: 4 });
  const split = songDocument({ layers: [voice] });
  const report = applySongMoveOperation(split, { sceneId: "s1", layerId: "music", moves: [{ move: "gap", at: 8 }] });
  assert.match(report.summary, /music now plays as 2 pieces \(music, music-part-2\): an op on music \(duck_audio, keep_line, volume, lowpass, a fade, delete\) reaches every piece/);
  const ducked = applyOperations(split, [{ type: "duck_audio", sceneId: "s1", layerId: "music", under: ["vo"], to: 0.2, fade: 0.25 }]);
  // The voice plays 6 to 10 s, across the gap: both pieces dip to 0.2 under it.
  assert.ok(Math.abs(volumeAt(byId(ducked, "music"), 7) - 0.2) < 1e-9);
  assert.ok(Math.abs(volumeAt(byId(ducked, "music-part-2"), 9) - 0.2) < 1e-9);
  const faded = applyOperations(split, [{ type: "add_animation", sceneId: "s1", layerId: "music", animation: { kind: "out", start: 10, duration: 1, from: { volume: 0.8 }, to: { volume: 0 } } }]);
  assert.equal(volumeAt(byId(faded, "music-part-2"), 11), 0);
  // A move that starts with the song keeps the song's own ID on the piece after it.
  const head = songDocument();
  applySongMoveOperation(head, { sceneId: "s1", layerId: "music", moves: [{ move: "stutter", at: 1, beats: 2, snap: false }] });
  assert.equal(range(head, "music").start, 1);
  const gone = applyOperations(head, [{ type: "delete_layer", sceneId: "s1", layerId: "music" }]);
  assert.deepEqual(layersOf(gone), []);
});

test("the song pass picks moves from the song and the picture, each with a reason, and none without a tempo", () => {
  // The picture holds before the drop at 8 s: a muffle opens on it.
  const calm = planSongMoves(songDocument(), songDocument().scenes[0]);
  assert.deepEqual(calm.moves.map((move) => [move.move, move.at]), [["muffle", 8.01]]);
  assert.match(calm.moves[0].why, /the picture holds through the 2 bars before the main drop \(accent-1 weight 0\.95, on a bar line\) \(0 cuts\)/);
  // Fast cuts in the half bar before it: a stutter. A clip frozen at 4.4 s: a tape stop.
  const clip = (name, start, extra = {}) => createLayer("video", { id: name, name, src: `/api/media/${name}.mp4`, mediaStart: start, mediaDuration: 0.5, ...extra });
  const fast = songDocument({ layers: [clip("c1", 7.1), clip("c2", 7.5), clip("c3", 7.8), clip("frozen", 3.4, { mediaDuration: 1, mediaFreeze: "last" })] });
  assert.deepEqual(planSongMoves(fast, fast.scenes[0]).moves.map((move) => [move.move, move.at]), [["tape_stop", 4.4], ["stutter", 8.01]]);
  // The song stops on a hit at 10 s and the picture runs on to 12 s: an echo out.
  const ends = songDocument({ songEnd: 10 });
  assert.ok(planSongMoves(ends, ends.scenes[0]).moves.some((move) => move.move === "echo_out" && move.at === 9.5));
  // A second pass finds the moves already there and adds none.
  const twice = songDocument({ layers: [clip("c1", 7.1), clip("c2", 7.5), clip("c3", 7.8)] });
  assert.equal(applySongMoveOperation(twice, { sceneId: "s1", move: "auto" }).moves.length, 1);
  const again = applySongMoveOperation(twice, { sceneId: "s1", move: "auto" });
  assert.deepEqual([again.moves.length, again.skipped], [0, ["stutter at 8.01 s: a move is already there"]]);
  const plain = songDocument();
  delete plain.rhythm;
  assert.deepEqual(applySongMoveOperation(plain, { sceneId: "s1", move: "auto" }).moves, []);
});
