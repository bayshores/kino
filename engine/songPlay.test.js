// songPlays: a song file cut into pieces is read the way it sounds. Made-up layers, no sound.
import assert from "node:assert/strict";
import { test } from "node:test";
import { heardAt, loudestPlayed, mapSongSections, songPlays } from "./songPlay.js";

const piece = (id, start, offset, duration) => ({ id, name: id, type: "audio", src: "song.mp3", mediaStart: start, mediaOffset: offset, mediaDuration: duration, volume: 1, animations: [] });
// Two loop bars cut out: piece A plays file 0-3.88 s, piece B plays the file from 7.715 s on, right after it.
const scene = { duration: 40, layers: [piece("a", 0, 0, 3.88), piece("b", 3.88, 7.715, 36.12)] };
const sections = [{ at: 0, kind: "intro" }, { at: 5, kind: "build", weight: 0.4 }, { at: 19.25, kind: "drop", weight: 1 }, { at: 38.71, kind: "outro" }];

test("a song cut in two: the drop lands where it plays (3.84 s earlier than the straight read), a section in the cut-out stretch is absent", () => {
  const plays = songPlays(scene, "song.mp3");
  assert.deepEqual(plays.map((play) => [play.start, play.from, play.to].map((value) => Math.round(value * 1000) / 1000)), [[0, 0, 3.88], [3.88, 7.715, 43.835]]);
  assert.equal(songPlays(scene, "song.mp3"), plays, "one answer per scene revision");
  assert.deepEqual(heardAt(plays, 19.25), [15.415]);
  assert.deepEqual(heardAt(plays, 5), [], "file 3.88-7.715 s is never heard");
  assert.deepEqual(mapSongSections(plays, sections).map((part) => [part.kind, part.at]), [["intro", 0], ["drop", 15.415], ["outro", 34.875]]);
  assert.deepEqual(loudestPlayed(scene, "song.mp3", sections), { time: 15.415, kind: "drop" });
});
