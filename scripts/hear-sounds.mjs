// Hand-run: describes every sound effect alone, ahead of time, so an agent can judge fit from words
// with no model at edit time (backend/sound-heard.mjs reads the results). For each library sound
// (assets/sound-library.json) and each edit-kit cut (backend/sound-kit.mjs: 6 packs cut at their
// silences) it writes a `heard` record:
//   words   a local audio model's short name for the sound alone, from a neutral prompt
//   use     what the model says it is usually used for
//   clap    kino's CLAP, top 3 labels from the closed list in engine/sfxFeatures.js SOUND_LABELS
//   facts   seconds, tonality, centroid (brightness), fall (pitch drop in semitones within 0.15 s)
//   family  one of SOUND_FAMILIES, decided from the words, the labels and the facts
// Library records go into each entry of assets/sound-library.json; kit records into
// assets/sound-kit-heard.json, keyed by pack and where the cut starts and ends (ms).
//
//   node scripts/hear-sounds.mjs --model <model.gguf> --mmproj <mmproj.gguf> --work <folder>
//     --clap <CLAP model folder> --packs <folder with <video id>.webm of the 6 kit packs> [--write]
//     [--only library|kit] [--labels] [--limit N]
//
// --work keeps downloads and a checkpoint (a rerun skips what is described). --clap is kino's model
// folder (<data>/models, the hf cache inside). --labels remakes assets/sound-label-vectors.json
// (CLAP text vectors for SOUND_LABELS, needs the text half). One llama-server (about 22 GB) runs
// under nice -n 10 for the whole run, one request at a time, and stops at the end. Never plays audio.
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { CATALOG_FILE, createSoundLibrary } from "../backend/sound-library.mjs";
import { decodeMono } from "../backend/audio-analysis.mjs";
import { createMusicEmbed, encodeVector } from "../backend/music-embed.mjs";
import { createSoundKit, cutAtSilences, KIT_PACKS, monoWav } from "../backend/sound-kit.mjs";
import { KIT_HEARD_FILE, LABEL_VECTORS_FILE, kitHeardKey, samplesHash, topLabels } from "../backend/sound-heard.mjs";
import { classifyEffect, factsOf, labelPrompt, nameAndUse, soundFamily, soundFeatures, SOUND_FAMILIES, SOUND_LABELS } from "../engine/sfxFeatures.js";

const args = process.argv.slice(2);
const flag = (name) => args.includes(`--${name}`);
const option = (name) => { const at = args.indexOf(`--${name}`); return at >= 0 ? args[at + 1] : undefined; };
const [model, mmproj, work, clap, packs] = ["model", "mmproj", "work", "clap", "packs"].map(option);
const only = option("only");
// --limit N: only the first N sounds of the library and of each pack (a smoke test; do not --write it).
const limit = Number(option("limit") ?? Infinity);
if (!model || !mmproj || !work || !clap) { console.error("usage: node scripts/hear-sounds.mjs --model <gguf> --mmproj <gguf> --work <folder> --clap <folder> [--packs <folder>] [--write] [--only library|kit] [--labels]"); process.exit(1); }
mkdirSync(work, { recursive: true });
const write = flag("write");

// The question: neutral, asks nothing leading.
const PROMPT = option("prompt") ?? "Name this sound effect in a few words, then say what it is usually used for. Answer in one short line.";
const MAX_SECONDS = 10;

const embed = createMusicEmbed({ modelDir: clap, download: false });

// ---- the model ---------------------------------------------------------------------------------
const freePort = () => new Promise((resolve, reject) => {
  const probe = createServer();
  probe.once("error", reject);
  probe.listen(0, "127.0.0.1", () => { const { port } = probe.address(); probe.close(() => resolve(port)); });
});
let server = null;
async function startModel() {
  const port = await freePort();
  const log = path.join(work, "llama-server.log");
  server = spawn("nice", ["-n", "10", "llama-server", "-m", model, "--mmproj", mmproj, "--host", "127.0.0.1", "--port", String(port), "-c", "8192", "-ngl", "99", "--no-webui", "-np", "1"],
    { stdio: ["ignore", "ignore", "pipe"] });
  const chunks = [];
  server.stderr.on("data", (chunk) => { chunks.push(chunk); if (chunks.length > 200) chunks.shift(); });
  server.once("exit", () => writeFileSync(log, Buffer.concat(chunks)));
  for (let waited = 0; ; waited += 1) {
    if (server.exitCode !== null) throw new Error(`llama-server exited; see ${log}`);
    try { if ((await fetch(`http://127.0.0.1:${port}/health`)).ok) return port; } catch { /* not up yet */ }
    if (waited > 300) throw new Error("llama-server did not start in 5 minutes");
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
}
const stopModel = () => { if (server && server.exitCode === null) server.kill("SIGTERM"); };
process.on("SIGINT", () => { stopModel(); process.exit(130); });
process.on("exit", stopModel);

let port = 0;
async function nameSound(file) {
  const { samples, sampleRate } = await decodeMono(file, { sampleRate: 16000 });
  const wav = monoWav(samples.subarray(0, MAX_SECONDS * sampleRate), sampleRate, 0.002);
  const body = { temperature: 0, max_tokens: 80, messages: [{ role: "user", content: [
    { type: "input_audio", input_audio: { data: wav.toString("base64"), format: "wav" } }, { type: "text", text: PROMPT }] }] };
  const response = await fetch(`http://127.0.0.1:${port}/v1/chat/completions`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  if (!response.ok) throw new Error(`llama-server answered ${response.status}`);
  const answer = (await response.json()).choices[0].message.content;
  if (flag("raw")) console.log(`  raw: ${JSON.stringify(answer)}`);
  return nameAndUse(answer);
}

// ---- one record ---------------------------------------------------------------------------------
const checkpointFile = path.join(work, "heard-checkpoint.json");
const done = existsSync(checkpointFile) && !flag("fresh") ? JSON.parse(readFileSync(checkpointFile, "utf8")) : {};
let sinceSave = 0;
const save = () => { writeFileSync(checkpointFile, JSON.stringify(done)); sinceSave = 0; };

async function describe(key, file) {
  if (done[key]) return done[key];
  const { samples, sampleRate } = await decodeMono(file, { sampleRate: 44100 });
  const features = soundFeatures(samples.subarray(0, MAX_SECONDS * sampleRate), sampleRate);
  const facts = factsOf(features, classifyEffect(features));
  const embedded = await embed.audio(samples.subarray(0, MAX_SECONDS * sampleRate), sampleRate);
  const labels = embedded ? topLabels(embedded.vector) : [];
  const { words, use } = await nameSound(file);
  const record = { words, ...(use ? { use } : {}), family: soundFamily({ words: `${words} ${use}`, clap: labels, facts }), clap: labels, facts };
  done[key] = record;
  if (++sinceSave >= 20) save();
  return record;
}

// ---- CLAP's label vectors ----------------------------------------------------------------------
async function makeLabelVectors() {
  const vectors = await embed.text(SOUND_LABELS.map(([label]) => labelPrompt(label)), { waitMs: 600000 });
  if (!vectors) throw new Error(`CLAP's text half is not available: ${embed.failed() ?? "still loading"}`);
  writeFileSync(LABEL_VECTORS_FILE, `${JSON.stringify({ model: embed.model, about: "CLAP text vectors of engine/sfxFeatures.js SOUND_LABELS (base64 float16), made by scripts/hear-sounds.mjs --labels", labels: Object.fromEntries(SOUND_LABELS.map(([label], index) => [label, encodeVector(vectors[index])])) })}\n`);
  console.log(`label vectors: ${SOUND_LABELS.length} written`);
}

const started = Date.now();
const counts = {};
const tally = (record) => { counts[record.family] = (counts[record.family] ?? 0) + 1; };
let failed = 0;

try {
  if (flag("labels") || !existsSync(LABEL_VECTORS_FILE)) await makeLabelVectors();
  if (!(await embed.audio(new Float32Array(44100).fill(0.01), 44100))) throw new Error(`CLAP's audio half is not available: ${embed.failed() ?? "unknown"}`);
  port = await startModel();
  console.log(`llama-server on ${port}`);

  // ---- the library: every catalog sound, downloaded as the library does (SHA-256 checked) ----------
  if (only !== "kit") {
    const folder = path.join(work, "files");
    mkdirSync(folder, { recursive: true });
    let text = readFileSync(CATALOG_FILE, "utf8");
    const catalog = JSON.parse(text);
    const files = new Map();
    const library = createSoundLibrary({ directory: path.join(work, "sources"), catalog: structuredClone(catalog),
      addMedia: async (file, { name }) => { const kept = path.join(folder, name); writeFileSync(kept, readFileSync(file)); files.set(name, kept); return { name }; } });
    const wanted = option("ids")?.split(",");
    for (const sound of (wanted ? catalog.sounds.filter((entry) => wanted.includes(entry.id)) : catalog.sounds).slice(0, limit)) {
      try {
        const key = `library:${sound.id}`;
        const heard = done[key] ?? await describe(key, files.get((await library.importItem(`sfx:${sound.id}`)).name));
        tally(heard);
        console.log(`${sound.id}: ${heard.family} | ${heard.words} | ${heard.clap.map(([label, score]) => `${label} ${score}`).join(", ")} | fall ${heard.facts?.fall}`);
        const plain = { ...sound };
        delete plain.heard;
        const line = text.split("\n").find((entry) => entry.startsWith(`{"id":"${sound.id}",`));
        if (line) text = text.replace(line, `${JSON.stringify({ ...plain, heard })}${line.match(/\}(\]?,?)$/)?.[1] ?? ""}`);
      } catch (error) { failed += 1; console.log(`${sound.id}: FAILED ${String(error.message).split("\n")[0]}`); }
    }
    if (write) writeFileSync(CATALOG_FILE, text);
    save();
  }

  // ---- the edit kit: the 6 packs cut at silences exactly as kino cuts them --------------------------
  if (only !== "library") {
    if (!packs) throw new Error("--packs <folder with <video id>.webm> is needed for the kit");
    const directory = path.join(work, "sound-kit");
    const kit = createSoundKit({ directory, downloadAudio: async (videoId) => { const file = path.join(packs, `${videoId}.webm`); if (!existsSync(file)) throw new Error(`${file} is missing`); return file; },
      decode: (file, options) => decodeMono(file, options) });
    const { fetched, failed: lost } = await kit.ensure();
    console.log(`kit: ${fetched} packs cut${lost.length ? `, failed ${JSON.stringify(lost)}` : ""}`);
    // Cutting twice gives the same cuts and the same samples: a user's own download of a pack finds these records.
    for (const pack of KIT_PACKS) {
      const file = path.join(packs, `${pack.id}.webm`);
      const first = await decodeMono(file, { sampleRate: 44100 }), second = await decodeMono(file, { sampleRate: 44100 });
      const same = JSON.stringify(cutAtSilences(first.samples, first.sampleRate)) === JSON.stringify(cutAtSilences(second.samples, second.sampleRate));
      console.log(`kit ${pack.key}: cutting twice ${same ? "is identical" : "DIFFERS"}`);
      if (!same) throw new Error("the kit's cutting is not deterministic: records could not be matched");
    }
    const index = JSON.parse(readFileSync(path.join(directory, "kit.json"), "utf8"));
    const cuts = {};
    for (const pack of KIT_PACKS) {
      for (const cut of (index.packs?.[pack.id]?.cuts ?? []).slice(0, limit)) {
        try {
          const wavFile = path.join(directory, cut.file);
          const heard = await describe(`kit:${kitHeardKey(pack.id, cut)}`, wavFile);
          tally(heard);
          cuts[kitHeardKey(pack.id, cut)] = { ...heard, hash: samplesHash(readFileSync(wavFile)) };
          console.log(`${cut.id}: ${heard.family} | ${heard.words} | ${heard.clap.map(([label, score]) => `${label} ${score}`).join(", ")} | fall ${heard.facts?.fall}`);
        } catch (error) { failed += 1; console.log(`${cut.id}: FAILED ${String(error.message).split("\n")[0]}`); }
      }
    }
    if (write) writeFileSync(KIT_HEARD_FILE, `${JSON.stringify({ about: "What each edit-kit cut sounds like (scripts/hear-sounds.mjs, backend/sound-heard.mjs). Keyed pack:startMs:endMs of the cut in the pack's audio; hash is the cut's decoded 16-bit samples.", cuts })}\n`);
    save();
  }
} finally {
  stopModel();
}

const seconds = Math.round((Date.now() - started) / 1000);
console.log(`\nfamilies: ${SOUND_FAMILIES.filter((family) => counts[family]).map((family) => `${family} ${counts[family]}`).join(", ")}; failed ${failed}; ${Math.floor(seconds / 60)} min ${seconds % 60} s${write ? "" : " (not written: add --write)"}`);
process.exit(0);
