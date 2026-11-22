// The music map of a song file (engine/musicMap.js), kept in memory by the file's size and modified
// time. A song is analyzed at most once: songShapes.get measures it (one decode, plus whisper's vocal
// spans) and keeps the result in the .song file beside it, with the chroma per bar the key needs; this
// cache only builds the map from that result, so asking again costs one stat.
//
//   maps.saved(file, name)   the map from the kept .song result, no decode (status, receipts); null when
//                            the song is not measured yet or has no steady beat
//   maps.get(file, name)     the same, measuring the song first when it is not (look {mode:"sound"})
import { stat } from "node:fs/promises";
import { buildMusicMap } from "../engine/musicMap.js";

const LIMIT = 12; // maps kept (a few KB each); the oldest asked for goes first

export function createMusicMaps({ songShapes, beatAnalysis }) {
  const kept = new Map(); // file -> {key, hasChroma, map}
  const keyOf = async (file) => { const info = await stat(file); return `${info.size}:${Math.round(info.mtimeMs)}`; };
  const remember = (file, entry) => {
    kept.delete(file);
    kept.set(file, entry);
    while (kept.size > LIMIT) kept.delete(kept.keys().next().value);
    return entry.map;
  };
  async function build(file, name, shape, key) {
    if (!shape?.bars) return null;
    return remember(file, { key, hasChroma: Array.isArray(shape.chroma), map: buildMusicMap(shape, { name }) });
  }
  return {
    async saved(file, name = "the song") {
      const key = await keyOf(file).catch(() => null);
      if (!key) return null;
      const hit = kept.get(file);
      if (hit?.key === key) return hit.map;
      return build(file, name, (await songShapes.saved?.(file)) ?? null, key);
    },
    async get(file, name = "the song") {
      const key = await keyOf(file).catch(() => null);
      if (!key) return null;
      const hit = kept.get(file);
      if (hit?.key === key && hit.hasChroma) return hit.map;
      let shape = (await songShapes.saved?.(file)) ?? null;
      // Not measured, or measured before the map (no chroma): one measure, kept in the .song file.
      if (!shape || shape.bars === undefined || (shape.bars && !Array.isArray(shape.chroma))) {
        const analysis = await beatAnalysis.saved?.(file);
        if (analysis?.bpm > 0) shape = await songShapes.get(file, analysis);
      }
      return build(file, name, shape, key);
    },
  };
}
