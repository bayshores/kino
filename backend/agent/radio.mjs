// The radio edit (sound first): before any picture is cut, kino builds 2 or 3 audio-only versions
// of the video's soundtrack (the song cut and joined on the music map's phrase edges, song moves
// on the pivots, sound effects) on copies of the project, renders each once as a short audio file
// and asks the person to pick one blind (notes {action:"radio"}, a question round whose options are
// audio tiles). The pick is applied to the project: its song layers and sound effects become the
// scene's, and its cut points (cues song-*) are the picture's cut points.
//
// The versions differ in structure, never in small details: how the song is cut (one unbroken
// stretch, its own stop and the drop, or recut on bar lines), which song move sits on the drop (a
// gap, a muffled build, a stutter) and how many sound effects play (sparse, medium, dense).
// Pure functions here; the service builds the copies (documentWith) and renders the audio.
import { createHash } from "node:crypto";
import { mkdir, readdir, rm, stat, utimes } from "node:fs/promises";
import path from "node:path";
import { sectionAt, songJoins, songPieces } from "../../engine/musicMap.js";

export const RADIO_LETTERS = ["A", "B", "C"];
export const RADIO_QUESTION = "Which soundtrack?";
// A summary is read under a tile: at most as long as an option's detail (tries.mjs).
const SUMMARY_MOST = 160;

const round1 = (value) => Math.round(value * 10) / 10;

// The structures, in the order they are tried; the first three that build are shown. `sfx` is the
// effect plan: where they sit on the song's own pivots (never on a picture that does not exist yet).
export const STRUCTURES = Object.freeze([
  { key: "stretch", plan: "stretch", move: "gap", sfx: "sparse", words: "one unbroken stretch" },
  { key: "stop", plan: "stop", move: "muffle", sfx: "medium", words: "its own stop, then the drop" },
  { key: "recut", plan: "recut", move: "stutter", sfx: "dense", words: "recut on bar lines" },
  // Spare structure when the song has no stop of its own or cannot be recut: the drop earlier.
  { key: "early", plan: "stretch", payoffShare: 0.4, move: "reverse", sfx: "medium", words: "the drop early" },
]);

// The effects each density asks for, as words the sound library knows. The drop gets a riser into it
// and an impact on it in every density; the denser ones add a hit on each 4-bar edge.
const DENSITY = { sparse: { edges: 0, whoosh: false }, medium: { edges: 2, whoosh: true }, dense: { edges: 6, whoosh: true } };

/** The cues fit_music wrote (song-<kind>-<n>) as [{kind, at}] in video time, in order. */
export function songMarks(document, sceneId) {
  void sceneId;
  return (document.cues ?? []).filter((cue) => /^song-[a-z]+-\d+$/.test(String(cue.name))).map((cue) => ({ kind: cue.name.split("-")[1], at: cue.time })).sort((a, b) => a.at - b.at);
}

/**
 * The ops that follow fit_music for one structure: the song move on the drop and the sound
 * effects, read from the fitted copy. `marks` are songMarks; `seconds` the video's length.
 * [{op, ...}] each refused one is left out by the caller.
 */
export function afterFitOps(structure, { layer, scene, marks, seconds }) {
  const drop = marks.find((mark) => mark.kind === "drop") ?? null;
  const ops = [];
  const beat = 0.5;
  if (drop && drop.at > 1) {
    const move = { op: "song_move", layer, move: structure.move, at: round1(drop.at * 100) / 100 };
    ops.push(move);
  }
  const density = DENSITY[structure.sfx];
  const sounds = [];
  if (drop && drop.at > 2) {
    sounds.push({ at: drop.at, what: "riser" });
    sounds.push({ at: drop.at, what: "impact" });
  }
  // Hits on the other pivots (a section change is a place the listener expects something), spread out.
  const pivots = marks.filter((mark) => mark !== drop && mark.at > 0.5 && mark.at < seconds - 1).slice(0, density.edges);
  for (const mark of pivots) sounds.push({ at: mark.at, what: density.whoosh ? "whoosh" : "hit" });
  if (!drop && !sounds.length && seconds > 4) sounds.push({ at: round1(seconds * 0.5), what: "impact" });
  void beat;
  if (sounds.length) ops.push({ op: "place_sounds", scene, at: sounds.map((entry) => ({ at: Math.round(entry.at * 100) / 100, what: entry.what })) });
  return ops;
}

/** The one-line summary of a built version, read from its copy and the music map: "A: intro 4 bars, ...; 12 sfx". */
export function radioSummary(letter, structure, { document, scene, map, moves = [], seconds }) {
  const sfx = scene.layers.filter((layer) => layer.type === "audio" && /^sfx-/.test(String(layer.id))).length;
  const maps = {};
  const song = scene.layers.find((layer) => layer.type === "audio" && !/^sfx-/.test(String(layer.id)) && layer.src);
  if (song && map) maps[song.src] = map;
  const pieces = songPieces(scene, maps);
  const first = pieces[0];
  const part = first && map ? sectionAt(map, first.from) : null;
  const bars = part && map.bar > 0 ? Math.max(1, Math.round((part.to - part.from) / map.bar)) : 0;
  const opens = !first ? "no song" : first.from < 0.3 && part ? `${part.kind} ${bars || ""}${bars ? " bars" : ""}`.trim()
    : part ? `enters at the ${part.kind}` : "opens on the song";
  const joins = first ? songJoins(scene, maps).filter((join) => join.kind === "jump" || join.kind === "gap") : [];
  const off = joins.filter((join) => join.flags.length).length;
  const cuts = joins.length ? `${joins.length} cut${joins.length === 1 ? "" : "s"}${off ? `, ${off} off the phrase` : " on phrase edges"}` : structure.words;
  const dropAt = songMarks(document).find((mark) => mark.kind === "drop")?.at;
  const how = moves.map((move) => (move.move === "gap" ? `gap before the drop${dropAt ? ` at ${round1(dropAt)} s` : ""}`
    : move.move === "muffle" ? "muffled build into the drop" : move.move === "stutter" ? "stutter into the drop" : move.move === "reverse" ? "reversed beat into the drop" : move.move));
  const line = `${letter}: ${[opens, cuts, ...how, `${Math.round(seconds)} s`].join(", ")}; ${sfx} sfx`;
  return line.length > SUMMARY_MOST ? `${line.slice(0, SUMMARY_MOST - 1)}.` : line;
}

/** The part of a version's ops that makes it differ, for a test or a log: [structure key, move, sfx plan]. */
export const versionShape = (version) => [version.key, version.move, version.sfx];

/**
 * Builds up to 3 versions (RADIO_LETTERS). `record` is the project, `scene` the video's scene,
 * `layer` the song layer's name, `map` its music map. `documentWith(record, ops)` makes the copy
 * (throws the refusal's words). A structure that refuses is left out (`skipped` says why); the
 * rest are lettered in order. Answers {versions: [{letter, key, plan, move, sfx, ops, document,
 * summary, skipped}], skipped: [why]}.
 */
export async function buildVersions({ record, scene, layer, map, seconds, documentWith, before = [] }) {
  const versions = [];
  const skipped = [];
  const drop = map?.sections.find((part) => part.kind === "drop") ?? null;
  for (const structure of STRUCTURES) {
    if (versions.length >= RADIO_LETTERS.length) break;
    const payoff = structure.payoffShare ? round1(seconds * structure.payoffShare) : null;
    const base = [
      ...before,
      { op: "detect_beats", layer },
      { op: "fit_music", layer, plan: structure.plan, ...(payoff ? { payoff } : {}) },
    ];
    let document;
    try { document = await documentWith(record, base); }
    catch (error) { skipped.push(`${structure.key}: ${String(error?.message ?? error).split("\n")[0].slice(0, 140)}`); continue; }
    const sceneOf = (doc) => doc.scenes.find((item) => item.id === scene.id) ?? doc.scenes[0];
    // The same song cut as an earlier version is no new version.
    const marks = songMarks(document);
    const signature = JSON.stringify(marks.map((mark) => [mark.kind, Math.round(mark.at * 10)]));
    const twin = versions.find((version) => version.signature === signature && version.move === structure.move);
    if (twin) { skipped.push(`${structure.key}: the same cut as ${twin.key}`); continue; }
    const ops = [...base];
    const moves = [];
    for (const op of afterFitOps(structure, { layer, scene: scene.id, marks, seconds })) {
      try {
        document = await documentWith({ ...record, document }, [op]);
        ops.push(op);
        if (op.op === "song_move") moves.push(op);
      } catch (error) { skipped.push(`${structure.key} ${op.op}: ${String(error?.message ?? error).split("\n")[0].slice(0, 140)}`); }
    }
    const letter = RADIO_LETTERS[versions.length];
    const final = sceneOf(document);
    versions.push({ letter, key: structure.key, plan: structure.plan, move: structure.move, sfx: structure.sfx, ops, document, signature,
      sfxCount: final.layers.filter((item) => item.type === "audio" && /^sfx-/.test(String(item.id))).length,
      summary: radioSummary(letter, structure, { document, scene: final, map, moves, seconds }), skipped: [] });
  }
  void drop;
  return { versions, skipped };
}

/**
 * The question round for the versions (tries.mjs ask reads it): blind, so each option is named by its
 * letter alone; its detail is the summary. `recommend` is the agent's pick: the version with the
 * most distinct structure is not claimed better, so the first one is only the default for "your call".
 */
export function radioQuestion(versions, recommend = null) {
  const own = versions.find((version) => version.letter === recommend) ?? versions.find((version) => version.key === "stop") ?? versions[0];
  return { question: RADIO_QUESTION, topic: "soundtrack", context: "Audio only. The cut follows your pick.",
    options: versions.map((version) => ({ name: `Soundtrack ${version.letter}`, detail: version.summary })), recommend: own.letter };
}

// ---------------------------------------------------------------- the rendered files

/** What a version's audio is cached by: the revision, the version's ops and the video's length. */
export const radioKey = (revision, version, seconds) => createHash("sha256").update(JSON.stringify([revision, version.ops, seconds])).digest("hex").slice(0, 24);

/** At most this many rendered versions are kept per project (the oldest go first). */
export const RADIO_FILES_KEPT = 12;

/**
 * The cache of rendered versions in `directory`: take(key, to) copies a kept file to `to`
 * (answers false when none), keep(key, from) stores one and drops the oldest past RADIO_FILES_KEPT.
 */
export function radioCache(directory, { copy }) {
  const fileOf = (key) => path.join(directory, `${key}.m4a`);
  return {
    async take(key, to) {
      const file = fileOf(key);
      if (!(await stat(file).catch(() => null))) return false;
      await copy(file, to);
      await utimes(file, new Date(), new Date()).catch(() => {});
      return true;
    },
    async keep(key, from) {
      await mkdir(directory, { recursive: true, mode: 0o700 });
      await copy(from, fileOf(key));
      const names = (await readdir(directory).catch(() => [])).filter((name) => name.endsWith(".m4a"));
      const stats = await Promise.all(names.map(async (name) => ({ name, time: (await stat(path.join(directory, name)).catch(() => null))?.mtimeMs ?? 0 })));
      for (const old of stats.sort((a, b) => b.time - a.time).slice(RADIO_FILES_KEPT)) await rm(path.join(directory, old.name), { force: true });
    },
  };
}

// ---------------------------------------------------------------- the step

export const RADIO_CALL = Object.freeze({ tool: "notes", input: { action: "radio" } });

/**
 * Where the radio step stands, from the saved rounds: {phase: "ask"} (none asked yet), {phase:
 * "wait", id} (their pick waits in the app), {phase: "apply", id} (picked, or left to the agent:
 * "your call" takes the recommendation) or null (applied, or they answered in their own words).
 * A round the agent withdrew does not count: the step is to ask again.
 */
export function radioPhase(state) {
  const round = (state?.tries ?? []).findLast((entry) => entry?.radio && entry.status !== "withdrawn");
  if (!round) return { phase: "ask" };
  if (round.status === "waiting") return { phase: "wait", id: round.id };
  if (round.applied) return null;
  return /^[A-D]$/.test(String(round.pick)) || round.pick === "yours" ? { phase: "apply", id: round.id } : null;
}

/** The `step:` and call for a phase (brief.mjs puts it before the picture is cut). */
export function radioStep(radio) {
  if (radio.phase === "wait") return { step: `their soundtrack pick in the app (${radio.id}): end your turn`, call: { tool: "notes", input: { action: "ask", id: radio.id } } };
  if (radio.phase === "apply") return { step: `apply their soundtrack pick (${radio.id}); the picture follows its cuts`, call: { tool: "notes", input: { action: "radio", apply: radio.id } } };
  return { step: "sound first: 3 audio-only soundtracks, their blind pick in the app (before any picture)", call: RADIO_CALL };
}

/** The agent's answer's lines for the versions: the summaries and what was left out. */
export function radioLines(versions, skipped = []) {
  return [...versions.map((version) => version.summary), ...(skipped.length ? [`left out: ${skipped.slice(0, 3).join("; ")}`] : [])];
}
