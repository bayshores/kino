// Try rounds (storyboard v4, "try options"): the agent asks one question about a moment of the
// video ("which cut into shot 2?") with 2 to 4 options, each a list of edit ops. kino makes the
// video once per option (the ops on a copy, nothing saved) and renders the 2 s around the moment,
// one option after another; the person plays them side by side on the dashboard and picks one,
// none of these, or skip. The answer goes to the agent's inbox with the picked option's ops, so
// the video is built up round by round from the person's picks.
//
// Rounds are kept in the project's agent state (`tries`, the last 12; `tryLater`, the topics the
// agent plans next), the clips under <agent>/try/<project>/<T1-B.mp4>.
//
// A sketch round (sketches.mjs) is a try round over a stretch (from, to: 2 to 10 s) whose options
// each show one shown treatment; its clips carry their sound, are cached by their ops, and a pick
// of one also records that treatment as the person's pick (deps.pickTreatment).
//
// A question round (notes {action:"ask"}) is a round with no video: one plain question and 2 to
// 4 answers in words, each with a line of detail, one maybe recommended. The person picks a
// letter, writes their own answer (other) or leaves it to the agent (yours). It waits at once;
// the agent waits for the answer with notes {action:"ask", id} (wait), which returns as soon as it
// is given. A call may ask up to 4 at once: they show one after another as steps. A question asked
// while others wait is queued behind them (at most QUESTIONS_WAITING_MOST wait at once, kept with
// the rounds); the app shows the first one waiting. The agent takes one back with notes
// {action:"withdraw", id}, which also ends a wait on it.
//
// A question's option may carry a clip, so the person picks a picture or a sound, not words: a
// stretch of this video ({from, to, scene?}, 0.5 to 10 s, rendered with its sound and measured as
// a sketch is), a reference kino keeps ({ref:"yt:<id>"}: its frame strips, or its sound) or a
// measured song ({song:"<key>"}). The app shows each as a tile that stays still and muted until
// the person presses play.
//
// Every answer that is a preference (a letter, none of these, their own words) is also written to
// the taste log (taste-log.mjs) through deps.label, so the pick outlives the 12 rounds kept here.
import { mkdir, readdir, rm } from "node:fs/promises";
import path from "node:path";
import { isBuiltSketch, isSketchInput, measureClipLoudness, readSketch, sketchCache, sketchCarry, sketchKey, sketchLines, treatmentOf } from "./sketches.mjs";
import { LOUDNESS_RANGE } from "../audio-levels.mjs";

export const TRY_LETTERS = ["A", "B", "C", "D"];
export const TRY_ANSWERS = ["none", "skip"];
// Seconds of the video each side of the moment.
export const TRY_AROUND = 1;
const ROUNDS_KEPT = 12;
// Sketches this close in LUFS already play at one loudness: none is rendered again.
const SAME_LOUDNESS_LU = 0.5;
const LATER_MOST = 8;
const WORDS_MOST = 120;
const OPS_MOST = 4000;
const NOTE_MOST = 500;
// A name is read whole under its video (two lines at most): as long as a treatment's move may be.
const NAME_MOST = 60;

// A question round's answers besides a letter: their own words, or "your call".
export const QUESTION_ANSWERS = ["other", "yours"];
// The states of an answered question: the person may go back and answer it again.
const QUESTION_DONE = ["picked", "answered", "yours"];
const QUESTIONS_MOST = 4;
// Questions waiting for the person at once in a project: a sixth is refused.
export const QUESTIONS_WAITING_MOST = 5;
const DETAIL_MOST = 160;
const CONTEXT_MOST = 240;
// A question option's stretch of the video: its shortest and longest, in seconds.
export const CLIP_LEAST = 0.5;
export const CLIP_MOST = 10;
const REF_ID = /^(?:yt:)?([A-Za-z0-9_-]{11})$/;
// soundtrack.mjs SONG_KEY (kept here so this module does not load the song finder).
const SONG_KEY = /^(?:yt-[A-Za-z0-9_-]{11}|ov-[0-9a-f-]{36}|ia-[A-Za-z0-9_-]{1,120})$/;
const CLIP_SHAPES = 'a stretch of this video {from:4, to:9, scene?}, a reference kino keeps {ref:"yt:<id>"} or a measured song {song:"<key>"}';

/** A question option's clip (throws its words when wrong): {kind:"stretch", scene?, from, to}, {kind:"ref", ref} or {kind:"song", song}; null without one. */
export function readClip(clip, field) {
  if (clip === undefined || clip === null) return null;
  if (typeof clip !== "object" || Array.isArray(clip)) throw new Error(`${field} is ${CLIP_SHAPES}.`);
  if (clip.ref !== undefined) {
    const match = REF_ID.exec(String(clip.ref).trim());
    if (!match) throw new Error(`${field}.ref is a reference id, "yt:" and 11 characters (library {topic:"inspire"} lists them).`);
    return { kind: "ref", ref: `yt:${match[1]}` };
  }
  if (clip.song !== undefined) {
    const song = String(clip.song).trim();
    if (!SONG_KEY.test(song)) throw new Error(`${field}.song is a measured song's key (yt-, ov- or ia-<id>, from library {topic:"soundtrack"}).`);
    return { kind: "song", song };
  }
  const from = Number(clip.from), to = Number(clip.to);
  if (!Number.isFinite(from) || !Number.isFinite(to) || from < 0 || to - from < CLIP_LEAST - 1e-9 || to - from > CLIP_MOST + 1e-9)
    throw new Error(`${field} is ${CLIP_SHAPES}; a stretch is ${CLIP_LEAST} to ${CLIP_MOST} s, from and to in seconds of its scene.`);
  return { kind: "stretch", ...(clip.scene !== undefined ? { scene: String(clip.scene) } : {}), from: sec(from), to: sec(to) };
}

const sec = (value) => Math.round(value * 100) / 100;
const words = (value, most) => String(value ?? "").replace(/\s+/g, " ").trim().slice(0, most);
// A question's words are refused when too long (cut words would change what is asked).
function fit(value, most, field) {
  const text = String(value ?? "").replace(/\s+/g, " ").trim();
  if (text.length > most) throw new Error(`${field} is ${text.length} characters, at most ${most}: say it shorter${field.endsWith("question") ? " (the facts behind it go in context)" : ""}.`);
  return text;
}

/**
 * Reads notes {action:"ask"} (throws its words when a field is wrong): one question
 * {question, options:[{name, detail?, clip?}], recommend?, context?, topic?} or questions:[...] (1 to 4).
 * An option may be a plain string (its name). Answers [{question, topic, context, recommend, options:[{letter, name, detail?, clip?}]}].
 */
export function readQuestions(input) {
  const list = input.questions !== undefined ? input.questions : [input];
  if (!Array.isArray(list) || !list.length || list.length > QUESTIONS_MOST)
    throw new Error(`ask takes one question {question, options:[{name, detail}]} or questions:[...] (1 to ${QUESTIONS_MOST}), shown one after another.`);
  return list.map((entry, number) => {
    const at = list.length > 1 || input.questions !== undefined ? `questions[${number}].` : "";
    const question = fit(entry?.question, WORDS_MOST, `${at}question`);
    if (!question) throw new Error(`${at}question is what the person answers, in plain words: "How long should the trailer be?".`);
    const options = entry.options;
    if (!Array.isArray(options) || options.length < 2 || options.length > TRY_LETTERS.length)
      throw new Error(`${at}options lists 2 to 4 answers, each {name, detail?}: options:[{name:"38 s cut", detail:"keeps the edit dense"}, {name:"Full song, 77 s"}].`);
    const read = options.map((option, index) => {
      const plain = typeof option === "string";
      const name = fit(plain ? option : option?.name, NAME_MOST, `${at}options[${index}].name`);
      if (!name) throw new Error(`${at}options[${index}] needs a name: a few words the person reads.`);
      const detail = plain ? "" : fit(option?.detail, DETAIL_MOST, `${at}options[${index}].detail`);
      const clip = plain ? null : readClip(option?.clip, `${at}options[${index}].clip`);
      return { letter: TRY_LETTERS[index], name, ...(detail ? { detail } : {}), ...(clip ? { clip } : {}) };
    });
    const names = read.map((option) => option.name.toLowerCase());
    if (new Set(names).size !== names.length) throw new Error(`${at}each option needs its own name.`);
    const recommend = entry.recommend == null || entry.recommend === "" ? null : String(entry.recommend).trim().toUpperCase();
    if (recommend && !read.some((option) => option.letter === recommend)) throw new Error(`${at}recommend is the letter of one option, A to ${read.at(-1).letter}.`);
    const context = fit(entry.context, CONTEXT_MOST, `${at}context`);
    const topic = words(entry.topic, 30) || question.replace(/\?$/, "").slice(0, 30);
    return { question, topic, options: read, recommend, ...(context ? { context } : {}) };
  });
}

/** The words of a question round's answer for the agent: "A (38 s cut)", their own words, or "your call". */
export function questionAnswer(round) {
  if (round.pick === "yours") return "your call";
  if (round.pick === "other") return `"${round.words}"`;
  const option = round.options.find((entry) => entry.letter === round.pick);
  return option ? `${option.letter} (${option.name})` : String(round.pick);
}

/** The clip file of option `letter` of round `id`: "T1-B.mp4". */
export const clipName = (id, letter, ext = "mp4") => `${id}-${letter}.${ext}`;

const isWaitingQuestion = (entry) => entry?.kind === "question" && entry.status === "waiting";

/** The questions waiting for the person, in the order the app shows them (the first is on screen). */
export const waitingQuestions = (state) => (state?.tries ?? []).filter(isWaitingQuestion);

// The newest ROUNDS_KEPT rounds, never dropping a question that still waits: the oldest others go first.
function keepRounds(list) {
  const extra = list.length - ROUNDS_KEPT;
  if (extra <= 0) return list;
  const drop = new Set(list.filter((entry) => !isWaitingQuestion(entry)).slice(0, extra));
  return list.filter((entry) => !drop.has(entry));
}

/** status's line for the questions waiting in the app: the first and how many are queued behind it; "" with none. */
export function askQueueLine(state) {
  const waiting = waitingQuestions(state);
  if (!waiting.length) return "";
  const [first, ...rest] = waiting;
  const behind = rest.length ? `, ${rest.length} queued behind it (${rest.map((round) => round.id).join(", ")})` : "";
  return `asks: ${first.id} "${first.question}" is open in the app${behind}; notes {action:"ask", id:"${first.id}"} waits for its answer.`;
}

// The refusal of an ask that would put more than QUESTIONS_WAITING_MOST questions in the queue.
function queueFullText(ahead, adding) {
  const ids = ahead.map((round) => round.id);
  const room = QUESTIONS_WAITING_MOST - ids.length;
  const count = `${ids.length} question${ids.length === 1 ? "" : "s"} already wait${ids.length === 1 ? "s" : ""} for the person (${ids.join(", ")})`;
  return `${count} and at most ${QUESTIONS_WAITING_MOST} wait at once${room > 0 ? `: this ask adds ${adding}, room for ${room}` : ""}. Wait for an answer (notes {action:"ask", id:"${ids[0]}"}) or take one back (notes {action:"withdraw", id:"${ids.at(-1)}"}), then ask again.`;
}

/**
 * Reads notes {action:"try"} (throws its words when a field is wrong): {question, topic, sceneId,
 * at, from, to, options:[{letter, name, ops}], later}. `scenes` are the document's [{id, duration}];
 * the moment is `at` seconds of `scene` (the first scene when left out).
 */
export function readTry(input, scenes, { treatments = null, known = false, empty = false } = {}) {
  const sketch = isSketchInput(input);
  const built = isBuiltSketch(input, empty);
  const question = words(input.question, WORDS_MOST) || (sketch ? "Which direction?" : "");
  if (!question) throw new Error('try needs question: what the person picks, "which cut into shot 2?".');
  const scene = input.scene === undefined ? scenes[0] : scenes.find((entry) => entry.id === input.scene || entry.name === input.scene);
  if (!scene) throw new Error(`scene ${JSON.stringify(input.scene)} is not in this project.`);
  const options = input.options;
  if (!Array.isArray(options) || options.length < 2 || options.length > TRY_LETTERS.length)
    throw new Error(sketch ? 'options lists 2 to 4 sketches, each {treatment:"A", ops}: the ops that make this stretch that treatment.'
      : 'options lists 2 to 4 options, each {name, ops}: options:[{name:"plain cut", ops:[]}, {name:"whip pan", ops:[{op:"add_transition", ...}]}].');
  // A sketch round: its stretch, and the treatment each option shows (its name defaults to the treatment's move).
  const drawn = sketch ? readSketch(input, scene, treatments, known, built) : null;
  const read = options.map((option, index) => {
    const name = words(option?.name, NAME_MOST) || drawn?.names[index] || "";
    if (!name) throw new Error(`options[${index}] needs a name (a few words the person reads under the video).`);
    const ops = option?.ops ?? [];
    if (!Array.isArray(ops)) throw new Error(`options[${index}].ops is a list of edit ops ([] keeps the video as it is).`);
    // The sketch call's placeholder, sent as it came: the move is still to be written.
    if (ops.some((op) => typeof op === "string")) throw new Error(`options[${index}].ops still holds words to replace: write the edit ops that show this sketch's move on kino's layers (sketch-clip-1.., sketch-line; cues cut-2.., beat-1.., line-in, line-out; library {topic:"moves"} lists kino's moves), or [] for a sketch without its move.`);
    if (!sketch && JSON.stringify(ops).length > OPS_MOST) throw new Error(`options[${index}].ops is over ${OPS_MOST} characters: try one change at a time.`);
    return { letter: TRY_LETTERS[index], name, ops, ...(drawn?.treatments[index] ? { treatment: drawn.treatments[index], idea: drawn.ideas[index] } : {}),
      ...(drawn?.built ? { built: true, asked: drawn.built[index] } : {}) };
  });
  const names = read.map((option) => option.name.toLowerCase());
  if (new Set(names).size !== names.length) throw new Error("Each option needs its own name.");
  const later = Array.isArray(input.later) ? input.later.map((topic) => words(topic, 30)).filter(Boolean).slice(0, LATER_MOST) : null;
  const topic = words(input.topic, 30) || question.replace(/\?$/, "").slice(0, 30);
  if (drawn) return { question, topic, sceneId: scene.id, at: drawn.from, from: drawn.from, to: drawn.to, options: read, later, sketch: true, ...(drawn.built ? { built: true } : {}) };
  const at = Number(input.at);
  if (!Number.isFinite(at) || at < 0 || at > scene.duration) throw new Error(`at is the moment in seconds, 0 to ${sec(scene.duration)} (the scene's length).`);
  // 2 s around the moment, moved inside the scene near its start or end.
  const from = Math.max(0, Math.min(at - TRY_AROUND, scene.duration - TRY_AROUND * 2));
  const to = Math.min(scene.duration, from + TRY_AROUND * 2);
  return { question, topic, sceneId: scene.id, at: sec(at), from: sec(from), to: sec(to), options: read, later };
}

// A question option's clip as the dashboard plays it: a stretch by its file (once rendered), a
// reference by its 11-character id and whether it is a picture (its frame strips) or a sound, a song by its key.
function clipView(round, option) {
  const clip = option.clip;
  if (clip.kind === "stretch") return { kind: "stretch", from: clip.from, to: clip.to, ready: Boolean(clip.ready), file: clipName(round.id, option.letter), ...(clip.error ? { error: clip.error } : {}) };
  if (clip.kind === "ref") return { kind: "ref", ref: clip.ref.slice(3), media: clip.media ?? "video", ...(clip.strips?.length ? { strips: clip.strips } : {}) };
  if (clip.kind === "radio") return { kind: "radio", ready: Boolean(clip.ready), file: clipName(round.id, option.letter, "m4a"), ...(clip.error ? { error: clip.error } : {}) };
  return { kind: "song", song: clip.song };
}

/**
 * What the dashboard sees: every round kept (the clips by name, no ops) and the topics planned
 * next. `listening` holds the ids of question rounds an agent waits on now (createTries).
 */
export function triesView(state, listening = null) {
  const rounds = (state.tries ?? []).map((round) => round.kind === "question" ? {
    id: round.id, rev: round.rev, kind: "question", question: round.question, topic: round.topic, status: round.status, pick: round.pick ?? null, words: round.words ?? null,
    step: round.step ?? 1, of: round.of ?? 1, recommend: round.recommend ?? null, ...(round.context ? { context: round.context } : {}), ...(round.via ? { via: round.via } : {}),
    ...(listening?.has(round.id) ? { listening: true } : {}),
    options: round.options.map((option) => ({ letter: option.letter, name: option.name, ready: true, ...(option.detail ? { detail: option.detail } : {}),
      ...(option.clip ? { clip: clipView(round, option) } : {}) })),
  } : {
    id: round.id, rev: round.rev, question: round.question, topic: round.topic, status: round.status, sceneId: round.sceneId, at: round.at, from: round.from, to: round.to,
    pick: round.pick ?? null, words: round.words ?? null, ...(round.error ? { error: round.error } : {}), ...(round.sketch ? { sketch: true } : {}),
    options: round.options.map((option) => ({ letter: option.letter, name: option.name, ready: Boolean(option.ready), ...(option.error ? { error: option.error } : {}),
      ...(option.treatment ? { treatment: option.treatment } : {}), file: clipName(round.id, option.letter) })),
  });
  return { rounds, later: state.tryLater ?? [] };
}

/** The agent's inbox line once the person answered a round. */
export function answerText(round) {
  if (round.kind === "question") {
    const head = `question ${round.id} "${round.question}"`;
    const via = round.via === "chat" ? " in the chat" : "";
    const note = round.pick !== "other" && round.words ? ` (their note: "${round.words}")` : "";
    // A changed answer says what it was, so an agent that acted on the first one can undo that.
    const who = round.changedFrom ? `the person changed their answer (it was ${round.changedFrom}) and` : "the person";
    if (round.radio && round.pick !== "other") {
      const what = round.pick === "yours" ? `${who} left it to you${via}; your recommendation ${round.recommend} is the one` : `${who} picked ${questionAnswer(round)}${via}`;
      return `${head}: ${what}${note}. Apply it: notes {action:"radio", apply:"${round.id}"}; the picture then follows its cut points (cues song-*).`;
    }
    if (round.pick === "yours") return `${head}: ${who} left it to you${via}${note}. Decide yourself${round.recommend ? `; you recommended ${round.recommend}` : ""}.`;
    if (round.pick === "other") return `${head}: ${who} answered in their own words${via}: "${round.words}".`;
    return `${head}: ${who} picked ${questionAnswer(round)}${via}${note}.`;
  }
  const head = `try ${round.id} "${round.question}"`;
  const said = round.words ? ` (their note: "${round.words}")` : "";
  if (round.pick === "skip") return `${head}: the person skipped it${said}. Keep the video as it is and go on to the next round.`;
  // Sketches of treatments: other treatments come first (sketch-step.mjs pickStep); status next has the call.
  if (round.pick === "none" && round.options.some((option) => option.treatment)) return `${head}: the person liked none of these${said}. Do not pick one of them: write 5 other treatments (notes brief fields.treatments), then show sketches of those; status next has the call.`;
  if (round.pick === "none") return `${head}: the person liked none of these${said}. Try other options: notes {action:"try"} again.`;
  const option = round.options.find((entry) => entry.letter === round.pick);
  if (option.built) {
    const song = option.song?.src ? `song "${option.song.title}" (${option.song.src}, ${option.song.from}-${option.song.to} s of the song)` : "no song";
    const used = `${song}, font ${option.font ?? "the default"}${option.line ? `, line "${option.line}"` : ""}`;
    const carried = !option.treatment || round.treatmentSaved ? `the sketch's ${used} are saved with the pick` : `the sketch used ${used}`;
    const saved = option.treatment ? (round.treatmentSaved ? `kino saved treatment ${option.treatment} as their pick (brief treatments, by them); status next names what follows`
      : `the sketch showed treatment ${option.treatment}${round.treatmentError ? `; kino did not save it as their pick: ${round.treatmentError}` : ""}`) : "";
    return `${head}: the person picked sketch ${option.letter} (${option.name})${said}; ${[saved, carried].filter(Boolean).join("; ")}.`;
  }
  if (round.sketch && option.treatment) {
    const saved = round.treatmentSaved ? `kino saved treatment ${option.treatment} as their pick (brief treatments, by them); status next names what follows`
      : round.treatmentError ? `the sketch showed treatment ${option.treatment}${option.idea ? ` ("${option.idea}")` : ""}; kino did not save it as their pick: ${round.treatmentError}`
        : `their treatment pick is ${option.treatment}: save it with notes brief fields:{treatments:{pick:"${option.treatment}", quote:"${pickQuote(round, option)}"}}`;
    return `${head}: the person picked sketch ${option.letter} (${option.name})${said}; ${saved}. The sketch's ops, if you keep them: edit {"ops":${JSON.stringify(option.ops)}}`;
  }
  const ops = option.ops.length ? `Apply it: edit {"ops":${JSON.stringify(option.ops)}}` : "It keeps the video as it is.";
  return `${head}: the person picked ${option.letter} (${option.name})${said}. ${ops} Then the next round starts from it.`;
}

/** The words a sketch pick is saved with as the treatment pick's quote (kept as said by them). */
export const pickQuote = (round, option) => `sketch ${option.letter} (${option.name}) picked on the dashboard in ${round.id}`;

/**
 * deps: agentState, directory (<agent>/try), emit(projectId, event), documentWith(record, ops) →
 * the document with the ops applied (nothing saved; throws the refusal's words), renderClip(document,
 * sceneId, from, to, outputPath, {sound}) writes that stretch of the video as an mp4 (silent unless
 * sound), now. For sketch rounds: briefOf(state) → {treatments, known} (the saved treatments and
 * whether D can be named), measureSketch(document, sceneId, from, to, file) → the clip's numbers
 * (sketches.mjs clipFacts), pickTreatment(state, round, option) saves the treatment pick on the
 * draft state (throws its words when it cannot), cacheDirectory holds the clips by key, and
 * referencePace(projectId) → the saved references' [{id, median, cutsPerSecond}] the receipt compares.
 * resolveClip(clip, field) → what a question's reference or song clip is ({media:"video"|"sound",
 * strips?}; throws its words when kino does not keep it). label(projectId, round) keeps an answered
 * round in the taste log (taste-log.mjs roundChoice).
 */
export function createTries(deps) {
  const { agentState, directory } = deps;
  const now = deps.now ?? Date.now;
  const folderOf = (projectId) => path.join(directory, encodeURIComponent(projectId));
  const cacheOf = (projectId) => sketchCache(path.join(deps.cacheDirectory ?? `${directory}-cache`, encodeURIComponent(projectId)));
  // The agents waiting on question rounds now: "<project>\n<round id>" → the wake-ups of each wait.
  const waiters = new Map();
  const listeningIn = (projectId) => new Set([...waiters.keys()].filter((key) => key.startsWith(`${projectId}\n`)).map((key) => key.slice(projectId.length + 1)));
  const publish = async (projectId) => deps.emit?.(projectId, { kind: "tries", tries: triesView(await agentState.read(projectId), listeningIn(projectId)) });
  // The saved references' median shot and cuts a second ([{id, median, cutsPerSecond}], [] without any): the receipt sets each sketch beside them.
  const referencePace = async (projectId) => (deps.referencePace ? await deps.referencePace(projectId).catch(() => []) : []) ?? [];

  async function change(projectId, id, edit) {
    const round = await agentState.update(projectId, (state) => {
      const found = (state.tries ?? []).find((entry) => entry.id === id);
      if (found) edit(found, state);
      return found ? structuredClone(found) : null;
    });
    await publish(projectId);
    return round;
  }

  /**
   * Starts a round for `record` (the project as it is now): every option's ops are tried on a
   * copy first, so a refused option refuses the whole round and nothing is kept. The clips are
   * rendered in the background. A round still waiting is replaced (its clips removed).
   */
  async function start(record, input, { by = "agent" } = {}) {
    const projectId = record.document.id;
    const brief = isSketchInput(input) ? (deps.briefOf?.(await agentState.read(projectId)) ?? {}) : {};
    const empty = record.document.scenes.every((scene) => Array.isArray(scene.layers) && !scene.layers.length);
    const read = readTry(input, record.document.scenes, { ...brief, empty });
    const documents = [];
    for (const option of read.built ? [] : read.options) {
      try { documents.push(await deps.documentWith(record, option.ops)); }
      catch (error) { throw new Error(`option ${option.letter} (${option.name}) was refused: ${String(error?.message ?? error).split("\n")[0]}`); }
    }
    const round = await agentState.update(projectId, (state) => {
      // A waiting question stays: only the round of versions still open is replaced.
      const kept = (state.tries ?? []).filter((entry) => entry.kind === "question" || (entry.status !== "rendering" && entry.status !== "waiting"));
      const number = Math.max(0, ...(state.tries ?? []).map((entry) => entry.number ?? 0)) + 1;
      const made = { id: `T${number}`, number, rev: record.revision, by, question: read.question, topic: read.topic, sceneId: read.sceneId, at: read.at, from: read.from, to: read.to,
        status: "rendering", createdAt: new Date(now()).toISOString(), options: read.options.map((option) => ({ ...option, ready: false })), pick: null, words: null,
        ...(read.sketch ? { sketch: true } : {}), ...(read.built ? { built: true } : {}) };
      state.tries = keepRounds([...kept, made]);
      if (read.later) state.tryLater = read.later;
      return structuredClone(made);
    });
    await publish(projectId);
    if (read.built) return { ...round, rendered: buildThenRender(record, round).catch(() => {}) };
    // A sketch is cached by the document before its ops, its ops and its stretch.
    const keys = read.sketch ? read.options.map((option) => sketchKey(record.document, option.ops, read.sceneId, read.from, read.to)) : null;
    const rendered = render(projectId, round, documents, keys).catch(() => {});
    return { ...round, rendered };
  }

  /**
   * Asks 1 to 4 questions (readQuestions): each a round that waits at once, shown one after
   * another. Questions still waiting from an earlier ask stay first: these are queued behind them
   * (answers `ahead`, their ids). More than QUESTIONS_WAITING_MOST waiting is refused, nothing saved.
   */
  async function ask(record, input, { by = "agent", radio = null } = {}) {
    const projectId = record.document.id;
    const read = readQuestions(input);
    if (radio && (read.length !== 1 || read[0].options.length !== radio.versions.length)) throw new Error("a radio round is one question with one option per version.");
    // Clips: a stretch is placed in its scene; a reference or song must be one kino keeps (deps.resolveClip
    // answers what it is, {media, strips?}, or throws its words).
    for (const [number, entry] of read.entries()) {
      for (const [index, option] of entry.options.entries()) {
        const clip = option.clip;
        if (!clip) continue;
        const field = `${read.length > 1 ? `questions[${number}].` : ""}options[${index}].clip`;
        if (clip.kind === "stretch") {
          const scenes = record.document.scenes;
          const scene = clip.scene === undefined ? scenes[0] : scenes.find((each) => each.id === clip.scene || each.name === clip.scene);
          if (!scene) throw new Error(`${field}.scene ${JSON.stringify(clip.scene)} is not in this project.`);
          if (clip.to > scene.duration + 1e-9) throw new Error(`${field} ends at ${clip.to} s, after the scene's end (${sec(scene.duration)} s).`);
          option.clip = { kind: "stretch", sceneId: scene.id, from: clip.from, to: clip.to, ready: false };
        } else {
          if (!deps.resolveClip) throw new Error(`${field}: references and songs cannot be shown here; use a stretch of this video {from, to}.`);
          Object.assign(clip, await deps.resolveClip(clip, field));
        }
      }
    }
    // The radio edit's options are audio tiles: each keeps the ops that make its version (applied on the pick).
    if (radio) {
      read[0].radio = true;
      if (radio.key) read[0].radioKey = radio.key;
      for (const [index, option] of read[0].options.entries()) Object.assign(option, { clip: { kind: "radio", ready: false }, ops: radio.versions[index].ops, summary: radio.versions[index].summary });
    }
    const made = await agentState.update(projectId, (state) => {
      const all = state.tries ?? [];
      const ahead = waitingQuestions(state);
      if (ahead.length + read.length > QUESTIONS_WAITING_MOST) return { full: structuredClone(ahead) };
      let number = Math.max(0, ...all.map((entry) => entry.number ?? 0));
      const createdAt = new Date(now()).toISOString();
      const rounds = read.map((entry, index) => {
        number += 1;
        return { id: `T${number}`, number, rev: record.revision, by, kind: "question", step: index + 1, of: read.length, ...entry, status: "waiting", createdAt, pick: null, words: null };
      });
      state.tries = keepRounds([...all, ...rounds]);
      return structuredClone({ rounds, ahead: ahead.map((round) => round.id) });
    });
    if (made.full) throw Object.assign(new Error(queueFullText(made.full, read.length)), { code: "queue_full" });
    await publish(projectId);
    if (made.rounds.some((round) => round.options.some((option) => option.clip?.kind === "stretch")))
      made.rendered = renderStretches(record, made.rounds).catch(() => {});
    if (radio) made.rendered = renderRadio(projectId, made.rounds[0], radio).catch(() => {});
    return made;
  }

  // The open radio round asked for the same revision, length and scene (its radioKey), still unanswered:
  // a repeat call shows it again instead of making and rendering a new one. null without one.
  async function openRadio(projectId, key) {
    const state = await agentState.read(projectId);
    const round = (state.tries ?? []).find((entry) => entry.radio && entry.status === "waiting" && entry.radioKey === key);
    return round ? structuredClone(round) : null;
  }

  // The radio edit's versions: one audio file each, rendered one after another (radio.render writes
  // the m4a, from the cache when this version was made before), each shown as soon as it is ready.
  async function renderRadio(projectId, round, radio) {
    const folder = await sweep(projectId);
    for (const [index, option] of round.options.entries()) {
      try {
        await radio.render(radio.versions[index], path.join(folder, clipName(round.id, option.letter, "m4a")));
        await change(projectId, round.id, (found) => { found.options[index].clip.ready = true; });
      } catch (error) {
        const said = String(error?.message ?? error).split("\n")[0].slice(0, 200);
        await change(projectId, round.id, (found) => { found.options[index].clip.error = said; });
      }
    }
  }

  // A question's stretches of the video: rendered one after another with their sound, each
  // measured as a sketch is (its numbers go to the taste log with the pick), and shown when ready.
  // A stretch that cannot be made says why on its tile; the question still waits.
  async function renderStretches(record, rounds) {
    const projectId = record.document.id;
    const folder = await sweep(projectId);
    const document = await deps.documentWith(record, []);
    for (const round of rounds) {
      for (const [index, option] of round.options.entries()) {
        const clip = option.clip;
        if (clip?.kind !== "stretch") continue;
        const outputPath = path.join(folder, clipName(round.id, option.letter));
        try {
          await deps.renderClip(document, clip.sceneId, clip.from, clip.to, outputPath, { sound: true });
          const facts = deps.measureSketch ? await deps.measureSketch(document, clip.sceneId, clip.from, clip.to, outputPath).catch(() => null) : null;
          await change(projectId, round.id, (found) => { found.options[index].clip.ready = true; if (facts) found.options[index].facts = facts; });
        } catch (error) {
          const said = String(error?.message ?? error).split("\n")[0].slice(0, 200);
          await change(projectId, round.id, (found) => { found.options[index].clip.error = said; });
        }
      }
    }
  }

  /**
   * Waits up to `ms` for the person to answer question round `id` and the others asked with it
   * (a withdrawn one ends the wait too). Answers {rounds, ahead} as they are then: each round with
   * status, pick and words; ahead, the ids of questions still waiting before them in the app's
   * queue. Reads the state at most once per answer given meanwhile, never polls.
   */
  async function wait(projectId, id, ms) {
    let ahead = [];
    const groupOf = (state) => {
      const found = (state.tries ?? []).find((entry) => entry.id === id);
      if (!found || found.kind !== "question") return null;
      const first = found.number - (found.step ?? 1) + 1;
      ahead = waitingQuestions(state).filter((entry) => entry.number < first).map((entry) => entry.id);
      return state.tries.filter((entry) => entry.kind === "question" && entry.number >= first && entry.number < first + (found.of ?? 1));
    };
    let rounds = groupOf(await agentState.read(projectId));
    if (!rounds) throw new Error(`No question ${id} (asked with notes {action:"ask"}).`);
    const end = now() + ms;
    while (rounds.some((round) => round.status === "waiting") && now() < end) {
      const open = rounds.filter((round) => round.status === "waiting").map((round) => `${projectId}\n${round.id}`);
      const fresh = open.some((key) => !waiters.has(key));
      let wake;
      const woken = new Promise((resolve) => { wake = resolve; });
      for (const key of open) waiters.set(key, [...(waiters.get(key) ?? []), wake]);
      if (fresh) await publish(projectId);
      const timer = setTimeout(wake, Math.max(0, end - now()));
      timer.unref?.();
      await woken;
      clearTimeout(timer);
      for (const key of open) {
        const left = (waiters.get(key) ?? []).filter((each) => each !== wake);
        if (left.length) waiters.set(key, left); else waiters.delete(key);
      }
      rounds = groupOf(await agentState.read(projectId)) ?? [];
    }
    // The person sees "your agent is waiting" until a wait ends with no other one after it: the
    // next wait of `kino notes ask id=` follows at once, so the line does not blink between them.
    if (![...waiters.keys()].some((key) => key.startsWith(`${projectId}\n`))) {
      const later = setTimeout(() => { if (!listeningIn(projectId).size) publish(projectId).catch(() => {}); }, deps.quietMs ?? 4000);
      later.unref?.();
    }
    return { rounds: structuredClone(rounds), ahead };
  }

  // A kino-built round: each sketch made on a fresh copy one after another (its song fetched,
  // its clips cut, its line set: deps.buildSketch), then all rendered. A sketch that cannot be
  // made shows its reason; the others still render.
  async function buildThenRender(record, round) {
    const projectId = record.document.id;
    const documents = [];
    const keys = [];
    for (const [index, option] of round.options.entries()) {
      try {
        const { document, basis, ...made } = await deps.buildSketch(record, round, option);
        documents[index] = document;
        keys[index] = sketchKey(basis ?? document, [], round.sceneId, round.from, round.to);
        await change(projectId, round.id, (found) => { Object.assign(found.options[index], made); });
      } catch (error) {
        documents[index] = null;
        const said = String(error?.message ?? error).split("\n")[0].slice(0, 200);
        await change(projectId, round.id, (found) => { found.options[index].error = said; });
      }
    }
    await render(projectId, round, documents, keys);
  }

  /**
   * After a sketch round's wait: the receipt lines when every sketch is done, else null and the
   * lines go to the inbox once they are (tellWhenReady), so they are told exactly once.
   */
  async function sketchReceipt(projectId, id) {
    const round = await change(projectId, id, (found) => { if (found.status === "rendering") found.tellWhenReady = true; });
    return round && round.status !== "rendering" ? sketchLines(round, await referencePace(projectId)) : null;
  }

  // The clips folder of a project, made if missing, holding only the clips of rounds still kept.
  async function sweep(projectId) {
    const folder = folderOf(projectId);
    await mkdir(folder, { recursive: true, mode: 0o700 });
    const keep = new Set((await agentState.read(projectId)).tries?.map((entry) => entry.id) ?? []);
    for (const name of await readdir(folder).catch(() => [])) if (!keep.has(name.split("-")[0])) await rm(path.join(folder, name), { force: true });
    return folder;
  }

  // One option after another (one render at a time), each clip shown as soon as it is ready.
  // Sketches with sound play at one loudness, so the louder one is not the favorite for being louder
  // (a real round played -19, -18.6 and -15.3 LUFS): the project's own target when it has one
  // (deps.sketchLoudness: the saved references' median, as a render's "auto"), else the loudest
  // sketch's own level, the quieter ones rendered again at it.
  async function render(projectId, round, documents, keys = null) {
    const folder = await sweep(projectId);
    let made = 0;
    const asked = keys && deps.sketchLoudness ? await deps.sketchLoudness(projectId).catch(() => null) : null;
    const one = async (index, target, existing = null) => {
      const option = round.options[index];
      try {
        const outputPath = path.join(folder, clipName(round.id, option.letter));
        let done = {};
        if (keys) done = await sketchClip(projectId, round, documents[index], keys[index], outputPath, target, existing);
        else await deps.renderClip(documents[index], round.sceneId, round.from, round.to, outputPath, { sound: false });
        await change(projectId, round.id, (found) => { Object.assign(found.options[index], done, { ready: true }); });
        return true;
      } catch (error) {
        const said = String(error?.message ?? error).split("\n")[0].slice(0, 200);
        await change(projectId, round.id, (found) => { found.options[index].error = said; });
        return false;
      }
    };
    for (const index of round.options.keys()) if (documents[index] && await one(index, asked?.lufs ?? null)) made += 1;
    if (keys) {
      const savedOptions = (await agentState.read(projectId)).tries?.find((entry) => entry.id === round.id)?.options ?? [];
      const heard = savedOptions.map((option) => (option.ready ? option.facts?.lufs : null));
      const loudest = Math.max(...heard.filter(Number.isFinite));
      const target = asked ?? (Number.isFinite(loudest) ? { lufs: Math.min(LOUDNESS_RANGE[1], Math.max(LOUDNESS_RANGE[0], loudest)), why: "the loudest sketch's level" } : null);
      if (!asked && target) for (const [index, lufs] of heard.entries()) {
        if (Number.isFinite(lufs) && lufs < target.lufs - SAME_LOUDNESS_LU) {
          await one(index, target.lufs, { path: path.join(folder, clipName(round.id, round.options[index].letter)), facts: savedOptions[index]?.facts ?? null });
        }
      }
      if (target && heard.some(Number.isFinite)) await change(projectId, round.id, (found) => { found.loudness = target; });
    }
    const refs = keys && made >= 2 ? await referencePace(projectId) : [];
    await change(projectId, round.id, (found, state) => {
      if (found.status !== "rendering") return;
      if (made >= 2) {
        found.status = "waiting";
        if (found.tellWhenReady) state.inbox.push({ kind: "try", text: [`sketches ${found.id} are ready on the dashboard:`, ...sketchLines(found, refs)].join("\n") });
        return;
      }
      found.status = "failed";
      found.error = "fewer than 2 options could be rendered";
      state.inbox.push({ kind: "try", text: `try ${found.id} "${found.question}" could not be shown: ${found.options.map((option) => option.error).filter(Boolean)[0] ?? found.error}.` });
    });
  }

  // One sketch: from the cache when its key was rendered before, else rendered with its sound
  // (timed) and measured, then kept. When leveling an already-rendered clip to a louder target,
  // deps.levelClip remuxes only the audio stream (-c:v copy) and re-measures LUFS instead of
  // re-rendering every video frame. Answers what the option keeps: renderSeconds, cached, facts.
  async function sketchClip(projectId, round, document, sketch, outputPath, loudness = null, existing = null) {
    const cache = cacheOf(projectId);
    // A clip leveled to a loudness is its own cache entry.
    const key = Number.isFinite(loudness) ? `${sketch}-${Math.round(loudness * 10)}` : sketch;
    const saved = await cache.take(key, outputPath);
    if (saved) return { cached: true, renderSeconds: 0, facts: saved.facts, key };
    const began = now();
    if (existing?.path && Number.isFinite(loudness) && deps.levelClip) {
      const remuxed = await deps.levelClip(document, round.sceneId, round.from, round.to, existing.path, outputPath, { loudness });
      if (remuxed !== false) {
        const renderSeconds = Math.round((now() - began) / 10) / 100;
        const lufs = await measureClipLoudness(outputPath);
        const facts = existing.facts
          ? { ...existing.facts, lufs: lufs === null ? null : Math.round(lufs * 10) / 10 }
          : await deps.measureSketch(document, round.sceneId, round.from, round.to, outputPath);
        await cache.keep(key, outputPath, { facts, renderSeconds }).catch(() => {});
        return { cached: false, renderSeconds, facts, key };
      }
    }
    await deps.renderClip(document, round.sceneId, round.from, round.to, outputPath, { sound: true, ...(Number.isFinite(loudness) ? { loudness } : {}) });
    const renderSeconds = Math.round((now() - began) / 10) / 100;
    const facts = await deps.measureSketch(document, round.sceneId, round.from, round.to, outputPath);
    await cache.keep(key, outputPath, { facts, renderSeconds }).catch(() => {});
    return { cached: false, renderSeconds, facts, key };
  }

  /**
   * The person's answer to round `id`: a letter, "none" or "skip", with optional words; to a
   * question, a letter, "other" (their own words in `note`) or "yours" (your call). `via` "chat":
   * the agent records an answer the person gave in the chat (questions only).
   */
  async function answer(projectId, { id, pick, note = "", via = null }) {
    pick = String(pick ?? "").trim();
    if (TRY_LETTERS.includes(pick.toUpperCase())) pick = pick.toUpperCase();
    let refusal = null;
    let unchanged = false;
    const round = await change(projectId, id, (found, state) => {
      const question = found.kind === "question";
      if (!question && via) { refusal = `${id} is a round of versions: only the person picks one, on the dashboard.`; return; }
      if (question ? ![...TRY_LETTERS, ...QUESTION_ANSWERS].includes(pick) : ![...TRY_LETTERS, ...TRY_ANSWERS].includes(pick)) {
        refusal = question ? `pick is a letter (A to ${found.options.at(-1).letter}), other (their own words in words) or yours (they leave it to you).` : "pick is a letter (A to D), none or skip.";
        return;
      }
      // An answered question can be answered again (the person went back to it); a round of versions cannot.
      const again = question && QUESTION_DONE.includes(found.status);
      if (found.status !== "waiting" && !again) { refusal = `${question ? "question" : "try"} ${id} is ${found.status}, not waiting.`; return; }
      const option = found.options.find((entry) => entry.letter === pick);
      if (TRY_LETTERS.includes(pick) && !option?.ready && !question) { refusal = `try ${id} has no option ${pick} to pick.`; return; }
      if (TRY_LETTERS.includes(pick) && !option) { refusal = `question ${id} has no option ${pick}: A to ${found.options.at(-1).letter}.`; return; }
      if (question && pick === "other" && !words(note, NOTE_MOST)) { refusal = `other is their own answer: put their words in ${via ? "words" : "note"}.`; return; }
      if (again) {
        if (found.pick === pick && (found.words ?? "") === (words(note, NOTE_MOST) || "")) { refusal = null; unchanged = true; return; }
        found.changedFrom = questionAnswer(found);
        // The first answer's line, if the agent has not read it yet, goes: the new one replaces it.
        state.inbox = state.inbox.filter((item) => !(item.kind === "try" && item.round === found.id));
      }
      found.pick = pick;
      found.words = words(note, NOTE_MOST) || null;
      found.status = pick === "none" ? "none" : pick === "skip" ? "skipped" : pick === "other" ? "answered" : pick === "yours" ? "yours" : "picked";
      if (via) found.via = via;
      found.answeredAt = new Date(now()).toISOString();
      // A picked sketch is the person's treatment pick, saved as their typed pick is.
      if (found.sketch && option?.treatment && deps.pickTreatment) {
        try {
          // The treatments may have been saved again since the sketch was made: the letter then names another idea.
          const current = option.idea ? deps.briefOf?.(state)?.treatments : null;
          if (current && treatmentOf(current, option.treatment)?.idea !== option.idea) throw new Error(`the treatments were saved again after ${found.id}, so ${option.treatment} now names another idea`);
          deps.pickTreatment(state, found, option);
          found.treatmentSaved = true;
          // The sketch's song, font and line go with the pick (sketches.mjs pickedSketch reads them).
          const carried = sketchCarry(found, option);
          if (carried && state.brief?.treatments?.picked) state.brief.treatments.picked.sketch = carried;
        }
        catch (error) { found.treatmentError = String(error?.message ?? error).split("\n")[0].slice(0, 160); }
      }
      // An answer the agent recorded from the chat is not news to it.
      if (via) return;
      state.turnBreak = true;
      state.inbox.push({ kind: "try", round: found.id, text: answerText(found) });
    });
    if (!round) throw new Error(`No round ${id}.`);
    if (refusal) throw new Error(refusal);
    if (unchanged) return round;
    // The pick as a lasting label (taste-log.mjs); a log that cannot be written never refuses the answer.
    if (deps.label) await Promise.resolve().then(() => deps.label(projectId, round)).catch(() => {});
    // An agent waiting on this question hears it now (wait).
    const key = `${projectId}\n${round.id}`;
    for (const wake of waiters.get(key) ?? []) wake();
    return round;
  }

  /**
   * Takes back question `id` while it waits: the app stops showing it (the next one waiting comes
   * forward) and a wait on it returns at once. Answers {round, next}: next is the id now first in
   * the app, or null. Throws its words for another round or one already answered.
   */
  async function withdraw(projectId, id) {
    let refusal = null;
    let next = null;
    const round = await change(projectId, id, (found, state) => {
      if (found.kind !== "question") { refusal = `${id} is a round of versions, not a question: only questions asked with notes {action:"ask"} are withdrawn.`; return; }
      if (found.status !== "waiting") { refusal = `question ${id} is ${found.status === "withdrawn" ? "already withdrawn" : `answered (${questionAnswer(found)})`}, not waiting.`; return; }
      found.status = "withdrawn";
      found.withdrawnAt = new Date(now()).toISOString();
      next = waitingQuestions(state)[0]?.id ?? null;
    });
    if (!round) throw new Error(`No question ${id} (asked with notes {action:"ask"}).`);
    if (refusal) throw new Error(refusal);
    for (const wake of waiters.get(`${projectId}\n${round.id}`) ?? []) wake();
    return { round, next };
  }

  /** The file of one option's clip, or null. */
  function file(projectId, name) {
    return /^T\d+-[A-D]\.(mp4|m4a)$/.test(name) ? path.join(folderOf(projectId), name) : null;
  }

  return { start, ask, openRadio, wait, answer, withdraw, file, sketchReceipt, listening: listeningIn };
}
