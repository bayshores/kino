// An MP4 export drawn in 2 s segments kept in the render cache (export-segments.mjs): after an
// edit only the segments it reaches are drawn again, and the joined file shows the same frames
// and plays the same sound as an export drawn in one piece without the cache.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createLayer, createScene } from "../engine/model.js";
import { exportScene } from "./export.mjs";
import { exportSegmentPlan } from "./export-segments.mjs";
import { createSegmentCache } from "./render-segment-cache.mjs";
import { ffmpeg, ffprobe, run, skipWithoutMediaTools } from "./media.test.support.mjs";

const WIDTH = 160, HEIGHT = 90;
const OPTIONS = { format: "mp4", fps: 30, renderQuality: "draft" };

// 5 s: segments of frames 0-59, 60-119 and 120-149. "Early" shows until 1.8 s, "Late" from 2.5 s.
// With `sound`, a tone plays under all of it.
function scene(lateFill, sound = null) {
  const move = (id, start) => ({ id, name: "move", kind: "custom", start, duration: 1.5, easing: "linear", from: { x: 10 }, to: { x: 100 } });
  return createScene({ id: "segments", name: "Segments", width: WIDTH, height: HEIGHT, duration: 5, background: "#101114", layers: [
    createLayer("rectangle", { id: "early", name: "Early", x: 10, y: 20, width: 40, height: 40, fill: "#3CC8B4",
      animations: [move("early-move", 0), { id: "early-hide", name: "Hide", kind: "hide", start: 1.8 }] }),
    createLayer("rectangle", { id: "late", name: "Late", x: 10, y: 20, width: 40, height: 40, fill: lateFill,
      animations: [{ id: "late-show", name: "Show", kind: "show", start: 2.5 }, move("late-move", 2.6)] }),
    ...(sound ? [createLayer("audio", { id: "tone", name: "Tone", src: `/api/media/${sound}` })] : []),
  ] });
}

async function frames(path) {
  const raw = await run(ffmpeg, ["-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"]);
  const size = WIDTH * HEIGHT * 3;
  return Array.from({ length: raw.length / size }, (_, index) => raw.subarray(index * size, (index + 1) * size));
}

function meanDifference(left, right) {
  let sum = 0;
  for (let index = 0; index < left.length; index += 1) sum += Math.abs(left[index] - right[index]);
  return sum / left.length;
}

async function setup(t) {
  const folder = await mkdtemp(join(tmpdir(), "kino-export-segments-"));
  t.after(() => rm(folder, { recursive: true, force: true }));
  return folder;
}

test("an edit in the second half draws only its segments again, and the file matches an export without the cache", { skip: skipWithoutMediaTools }, async (t) => {
  const folder = await setup(t);
  const cache = createSegmentCache({ directory: join(folder, "cache") });
  t.after(() => cache.close());
  const mediaRoot = join(folder, "media");
  await mkdir(mediaRoot);
  const sound = "00000000-0000-4000-8000-0000000000a1.wav";
  await run(ffmpeg, ["-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=5", join(mediaRoot, sound)]);
  assert.equal(exportSegmentPlan(150, 30).length, 3);
  const cold = await exportScene(scene("#FF6B4A", sound), OPTIONS, { mediaRoot, segmentCache: cache, outputPath: join(folder, "cold.mp4") });
  assert.deepEqual([cold.segments, cold.renderedFrames], [{ reused: 0, total: 3 }, 150]);

  const edited = scene("#4A6BFF", sound);
  const warm = await exportScene(edited, OPTIONS, { mediaRoot, segmentCache: cache, outputPath: join(folder, "warm.mp4") });
  // "Late" never shows in the first segment (nor a frame after it), so only that one is reused.
  assert.deepEqual([warm.segments, warm.renderedFrames], [{ reused: 1, total: 3 }, 90]);

  const plain = await exportScene(edited, OPTIONS, { mediaRoot, outputPath: join(folder, "plain.mp4") });
  assert.equal(plain.segments, undefined);
  // The sound is mixed once for the whole file, as an export in one piece mixes it.
  assert.equal(warm.hasAudio, true);
  assert.deepEqual(warm.loudness, plain.loudness);
  const audio = JSON.parse(String(await run(ffprobe, ["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=start_time,duration", "-of", "json", join(folder, "warm.mp4")]))).streams[0];
  assert.equal(Number(audio.start_time), 0);
  assert.ok(Math.abs(Number(audio.duration) - 5) < 0.05, `sound lasts ${audio.duration} s`);
  const [joined, whole] = await Promise.all([frames(join(folder, "warm.mp4")), frames(join(folder, "plain.mp4"))]);
  assert.equal(joined.length, 150);
  assert.equal(whole.length, 150);
  // Encoded apart, the frames differ only by the codec's rounding; a stale "Late" (orange instead
  // of blue on a sixth of the picture) would differ by about 20 levels on average.
  const worst = Math.max(...joined.map((frame, index) => meanDifference(frame, whole[index])));
  assert.ok(worst < 2, `frames differ by ${worst.toFixed(2)} levels on average`);
});

test("the segment cache keeps under its size limit by deleting the oldest segment first", { skip: skipWithoutMediaTools }, async (t) => {
  const folder = await setup(t);
  const cache = createSegmentCache({ directory: join(folder, "cache") });
  t.after(() => cache.close());
  await exportScene(scene("#FF6B4A"), OPTIONS, { segmentCache: cache, outputPath: join(folder, "a.mp4") });
  const all = await cache.usage();
  assert.equal(all.entries, 3);

  // One byte too small for all three: the first segment stored goes, the other two stay.
  const limit = all.bytes - 1;
  await cache.limit(limit);
  assert.equal((await cache.usage()).entries, 2);
  const again = await exportScene(scene("#FF6B4A"), OPTIONS, { segmentCache: cache, outputPath: join(folder, "b.mp4") });
  assert.deepEqual([again.segments, again.renderedFrames], [{ reused: 2, total: 3 }, 60]);
  // Keeping the first segment again made room by deleting the one used longest ago.
  assert.ok((await cache.usage()).bytes <= limit);
});
