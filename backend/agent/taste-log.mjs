// The taste log: every choice the person makes in the app becomes one lasting label. A try round,
// a sketch round, a question with options (notes ask) and a blind pair (picks.mjs) each add one
// JSON line to <data>/taste/choices.jsonl when the person answers: the project and its revision,
// the options shown (enough to find each again: the ops or the revision, the stretch, the clip),
// the one picked or "none", their note, what kino measured about each option, and the date.
// It is the person's own data, kept on this computer. evals/taste/ladder.mjs reads it (fromChoice);
// nothing is trained on it yet.
//
// "skip" and "your call" are not labels (no preference was given) and are not written.
//
// Size: at most TASTE_LOG_BYTES. An append that would pass the cap first drops the oldest lines
// until the file holds at most TASTE_LOG_KEEP of it, so the rewrite happens once per quarter of
// the cap; every other append is one stat and one append.
import { createHash } from "node:crypto";
import { appendFile, mkdir, readFile, rename, stat, writeFile } from "node:fs/promises";
import path from "node:path";

export const TASTE_LOG_BYTES = 4 * 1024 * 1024;
export const TASTE_LOG_KEEP = 0.75;
export const TASTE_LOG_FILE = "choices.jsonl";
// Ops longer than this (as JSON) are kept as their hash and count: the revision and the hash find them again.
const OPS_KEPT = 4000;
const EFFECTS_MOST = 12;
const NOTE_MOST = 500;

const round2 = (value) => Math.round(value * 100) / 100;
const hashOf = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex").slice(0, 16);

/**
 * The effects an option's ops use, as names: each op's verb and every preset, effect, transition,
 * blend or easing named in it (distinct, at most EFFECTS_MOST).
 */
export function effectsOf(ops = []) {
  const found = new Set();
  const walk = (value, depth) => {
    if (found.size >= EFFECTS_MOST || depth > 4 || !value || typeof value !== "object") return;
    for (const [key, entry] of Object.entries(value)) {
      if (typeof entry === "string" && ["op", "preset", "effect", "transition", "blend", "easing", "recipe", "look"].includes(key)) found.add(key === "op" ? entry : `${key}:${entry}`);
      else if (typeof entry === "object") walk(entry, depth + 1);
      if (found.size >= EFFECTS_MOST) return;
    }
  };
  for (const op of Array.isArray(ops) ? ops : []) walk(op, 0);
  return [...found];
}

/** What kino measured about one option: pace (median shot, s), cuts per second, effects, sound and colors. Nulls where nothing was measured. */
export function optionFacts(option, length) {
  const facts = option.facts ?? null;
  const song = option.song?.src ? { song: option.song.title ?? null, src: option.song.src, from: option.song.from ?? null, to: option.song.to ?? null } : null;
  const effects = [...effectsOf(option.ops), ...(option.moveName ? [`move:${option.moveName}`] : []), ...(option.font ? [`font:${option.font}`] : [])].slice(0, EFFECTS_MOST);
  return {
    pace: facts?.shot ?? null,
    cutsPerSecond: facts && length > 0 ? round2(facts.changes / length) : null,
    effects,
    sound: facts?.lufs != null || song ? { ...(facts?.lufs != null ? { lufs: facts.lufs } : {}), ...song } : null,
    ...(facts?.lettering != null ? { lettering: facts.lettering } : {}),
    ...(facts?.colors?.length ? { colors: facts.colors.map((color) => color.hex) } : {}),
  };
}

// The ops as they were, or their hash and count when long.
function opsPart(ops) {
  if (!Array.isArray(ops) || !ops.length) return { ops: [] };
  return JSON.stringify(ops).length <= OPS_KEPT ? { ops } : { opsHash: hashOf(ops), opsCount: ops.length };
}

/** How the round's kind is named in the log: "ask", "sketch" or "try". */
const kindOf = (round) => (round.radio ? "sound" : round.kind === "question" ? "ask" : round.sketch ? "sketch" : "try");

/**
 * The log line for an answered round (tries.mjs, as kept in agent state), or null when the answer
 * is no label (skip, your call). `at` is an ISO date.
 */
export function roundChoice(projectId, round, at) {
  const pick = round.pick;
  if (!pick || pick === "skip" || pick === "yours") return null;
  const kind = kindOf(round);
  const options = round.options.map((option) => {
    // A radio edit's version (radio.mjs): its one-line summary and the ops that make it (or their hash), no picture.
    if (kind === "sound") return { letter: option.letter, name: option.name, ...(option.summary ? { summary: option.summary } : {}), ...opsPart(option.ops), clip: { kind: "radio", file: `${round.id}-${option.letter}.m4a` }, facts: optionFacts(option, 0) };
    if (kind === "ask") {
      const clip = option.clip ?? null;
      const length = clip?.kind === "stretch" ? clip.to - clip.from : 0;
      return { letter: option.letter, name: option.name, ...(option.detail ? { detail: option.detail } : {}),
        clip: clip ? { kind: clip.kind, ...(clip.kind === "stretch" ? { scene: clip.sceneId, from: clip.from, to: clip.to, file: `${round.id}-${option.letter}.mp4` } : {}),
          ...(clip.ref ? { ref: clip.ref, media: clip.media } : {}), ...(clip.song ? { song: clip.song } : {}) } : null,
        facts: optionFacts(option, length) };
    }
    return { letter: option.letter, name: option.name, scene: round.sceneId, from: round.from, to: round.to, ...opsPart(option.ops),
      clip: `${round.id}-${option.letter}.mp4`, ...(option.key ? { key: option.key } : {}), ...(option.treatment ? { treatment: option.treatment } : {}),
      facts: optionFacts(option, round.to - round.from) };
  });
  const picked = pick === "none" ? "none" : pick === "other" ? "other" : pick;
  return {
    v: 1, at, kind, project: projectId, rev: round.rev ?? null, round: round.id, question: round.question,
    options, picked, note: String(round.words ?? "").slice(0, NOTE_MOST) || null,
    ...(round.via ? { via: round.via } : {}), ...(round.changedFrom ? { changedFrom: round.changedFrom } : {}),
  };
}

/** The log line for a blind pair (picks.mjs pickRecord). Its ladder line stays in picks.jsonl. */
export function pairChoice(record) {
  return { v: 1, at: record.at, kind: "pickbox", project: null, rev: null, round: record.pair_id, question: null,
    options: [{ letter: "a", file: record.a }, { letter: "b", file: record.b }], picked: record.pick, note: record.note || null,
    words: record.words ?? [], mode: record.mode };
}

/**
 * The log in `directory`: append(line) adds one line (serialized, so two quick answers never lose
 * each other), dropping the oldest lines first when the cap would be passed. `most` is the cap in bytes.
 */
export function createTasteLog({ directory, most = TASTE_LOG_BYTES } = {}) {
  const file = path.join(directory, TASTE_LOG_FILE);
  let chain = Promise.resolve();

  async function trim(adding) {
    const text = await readFile(file, "utf8").catch(() => "");
    const lines = text.split("\n").filter(Boolean);
    let size = Buffer.byteLength(text);
    const room = Math.floor(most * TASTE_LOG_KEEP) - adding;
    let drop = 0;
    while (drop < lines.length && size > room) { size -= Buffer.byteLength(lines[drop]) + 1; drop += 1; }
    const kept = lines.slice(drop);
    await writeFile(`${file}.tmp`, kept.length ? `${kept.join("\n")}\n` : "", { mode: 0o600 });
    await rename(`${file}.tmp`, file);
  }

  function append(line) {
    if (!line) return Promise.resolve(false);
    const run = chain.then(async () => {
      const text = `${JSON.stringify(line)}\n`;
      const bytes = Buffer.byteLength(text);
      if (bytes > most) return false;
      await mkdir(directory, { recursive: true, mode: 0o700 });
      const size = (await stat(file).catch(() => null))?.size ?? 0;
      if (size + bytes > most) await trim(bytes);
      await appendFile(file, text, { mode: 0o600 });
      return true;
    });
    chain = run.catch(() => {});
    return run;
  }

  return { append, file };
}
