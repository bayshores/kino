// The music map (musicMap.js): sections on the bar grid, the key of a chroma, and the facts of a song
// join. A made-up song shape (24 bars of 2 s, a drop on bar 9), no sound.
import assert from "node:assert/strict";
import { test } from "node:test";
import { buildMusicMap, joinsText, keyDistance, keyOf, musicMapText, sectionAt, songJoins } from "./musicMap.js";

const lines = Array.from({ length: 24 }, (_, i) => i * 2);
// C major's pitch classes loud (C D E F G A B), the others quiet; D minor's relative is F.
const cMajor = [9, 1, 7, 1, 8, 7, 1, 9, 1, 7, 1, 6];
const shape = {
  version: 7, seconds: 48, sections: [{ at: 0, kind: "intro" }, { at: 16.01, kind: "drop", weight: 1 }], marks: [], vocals: "whisper", voice: [[20, 40]],
  bars: { lines, all: lines.map((_, i) => (i < 8 ? -12 : -2)), out: [], last: { bar: 23 } },
  chroma: lines.map(() => cMajor),
};

test("key: a chroma's best key profile, and the circle-of-fifths distance (a minor key counts as its relative major)", () => {
  assert.equal(keyOf(cMajor).name, "C");
  assert.equal(keyOf(new Array(12).fill(0)), null);
  const [c, g, am, fsharp] = [{ tonic: 0, minor: false }, { tonic: 7, minor: false }, { tonic: 9, minor: true }, { tonic: 6, minor: false }];
  assert.deepEqual([keyDistance(c, g), keyDistance(c, am), keyDistance(c, fsharp)], [1, 0, 6]);
});

test("music map: sections on the bar grid with phrase edges, energy and vocals, in at most 15 lines; sectionAt finds the one playing", () => {
  const map = buildMusicMap(shape, { name: "song" });
  assert.deepEqual(map.sections.map((part) => [part.kind, part.bar, part.bars, part.edge]), [["intro", 0, 8, 8], ["drop", 8, 16, 8]]);
  assert.ok(map.sections[1].energy > map.sections[0].energy && map.sections[0].vocals === "no vocals" && map.sections[1].vocals === "vocals", JSON.stringify(map.sections));
  assert.equal(map.key.name, "C");
  assert.equal(sectionAt(map, 20).kind, "drop");
  assert.equal(sectionAt(map, 3).kind, "intro");
  assert.equal(sectionAt(map, 999).kind, "drop", "past the end is the last section");
  const text = musicMapText(map).split("\n");
  assert.ok(text.length === 3 && text[0].includes("4-bar phrases start on bar 1") && /drop\s+16\.0-48\.0 s, bars 9-24/.test(text[2]), text.join("\n"));
  assert.equal(buildMusicMap({ ...shape, bars: undefined }), null, "no bar grid, no map");
});

test("song joins: a jump to the middle of a phrase is a fact with the call that moves it; a split that plays on is no join", () => {
  const map = buildMusicMap(shape, { name: "song" });
  const piece = (id, start, offset, duration) => ({ id, name: id, type: "audio", src: "song.mp3", mediaStart: start, mediaOffset: offset, mediaDuration: duration, volume: 1, animations: [] });
  const jump = songJoins({ duration: 30, layers: [piece("a", 0, 0, 16), piece("b", 16, 7, 14)] }, { "song.mp3": map });
  assert.deepEqual(jump.map((join) => join.kind), ["jump", "out"]);
  const [join] = jump;
  assert.ok(join.left.edge === 8 && join.right.edge === 0 && join.click.risk === "high" && join.step === 0 && join.keyDistance === 0, JSON.stringify(join));
  assert.ok(join.flags.includes("right is off the phrase") && join.advice[0].includes('"mediaOffset":8'), JSON.stringify(join.advice));
  assert.match(joinsText(jump), /jump: left song 16 s bar 9 on the 1 \(8-bar edge\)/);
  const split = songJoins({ duration: 30, layers: [piece("a", 0, 0, 16), piece("b", 16, 16, 14)] }, { "song.mp3": map });
  assert.deepEqual(split.map((item) => item.kind), ["out"], "the second piece plays on where the first stopped");
});
