// Hand-run: measures the built-in effects outside the game packs (engine/sfxFeatures.js
// soundFeatures and classifyEffect) and prints each one's kind and numbers; --write puts them into
// assets/sound-library.json as `fx`, which the automatic sound pass picks by. Never plays audio.
//   node scripts/sound-library-fx.mjs <folder> [--write]
// <folder> keeps the downloads (checked against the catalog's SHA-256) for the next run. One FFmpeg at a time.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { CATALOG_FILE, PASS_EXCLUDED, createSoundLibrary } from "../backend/sound-library.mjs";
import { decodeMono } from "../backend/audio-analysis.mjs";
import { classifyEffect, soundFeatures } from "../engine/sfxFeatures.js";

const [folder, ...rest] = process.argv.slice(2);
if (!folder) { console.error("usage: node scripts/sound-library-fx.mjs <folder> [--write]"); process.exit(1); }
const write = rest.includes("--write");
const out = path.join(folder, "files");
mkdirSync(out, { recursive: true });

let text = readFileSync(CATALOG_FILE, "utf8");
const catalog = JSON.parse(text);
const files = new Map();
const library = createSoundLibrary({ directory: path.join(folder, "sources"), catalog: structuredClone(catalog),
  addMedia: async (file, { name }) => { const kept = path.join(out, name); writeFileSync(kept, readFileSync(file)); files.set(name, kept); return { name }; } });
for (const sound of catalog.sounds.filter((entry) => !PASS_EXCLUDED.has(entry.source) && !entry.synth)) {
  const { name } = await library.importItem(`sfx:${sound.id}`);
  const { samples, sampleRate } = await decodeMono(files.get(name), { sampleRate: 44100 });
  const features = soundFeatures(samples, sampleRate);
  const kind = classifyEffect(features);
  console.log(`${sound.id}: ${kind ?? "none"} ${JSON.stringify(features)}`);
  const plain = { ...sound };
  delete plain.fx;
  // Each sound is one line of the catalog: only its own line changes.
  const line = text.split("\n").find((entry) => entry.startsWith(`{"id":"${sound.id}",`));
  const fx = { ...(features ?? {}) };
  delete fx.peakDb;
  const next = JSON.stringify(kind ? { ...plain, fx: { kind, ...fx } } : plain);
  // What follows the object on its line (",", or "]," on the last sound) stays.
  if (line) text = text.replace(line, `${next}${line.match(/\}(\]?,?)$/)?.[1] ?? ""}`);
}
if (write) writeFileSync(CATALOG_FILE, text);
