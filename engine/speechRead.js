// Reading and inspecting transcribed voice layers: played words, slip flags, and speech inspect text.
// Split out of engine/speech.js, which re-exports all public symbols here.
import { mediaPlaybackRange } from "./playback.js";
import { isRemapped } from "./mediaTime.js";
import { round } from "./numbers.js";

export const FILLERS = new Set(["um", "uh", "er", "erm", "ah", "hmm", "mm", "uhm", "umm"]);
// Words that are often filler but often not ("I like it"): flagged as maybe.
const MAYBE_WORDS = new Set(["like"]);
export const LONG_PAUSE = 0.6; // seconds of silence between words that inspect marks
export const LOW_CONFIDENCE = 0.4; // whisper's word probability under which a word is flagged low
// The fades at each join, so a cut never clicks: short enough not to be heard as a fade.
export const JOIN_FADE = 0.012;
export const JOIN_NAMES = Object.freeze({ in: "Join in", out: "Join out" });
const SPEECH_TYPES = new Set(["audio", "video"]);
export const plainWord = (text) => String(text).toLowerCase().replace(/[^\p{L}\p{N}']/gu, "");

export function speechFail(type, message) {
  throw new Error(`${type}: ${message}`);
}

/** The layer name without a sound or video file extension: the base of its pieces' names. */
export function speechBaseName(name) {
  return String(name).replace(/\.(?:mp4|webm|mov|m4a|mp3|wav|ogg|aac|flac)$/i, "") || String(name);
}

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/**
 * The pieces of the speech layer `layer` is part of, in the order they play: the first layer and
 * its "<name>-2", "<name>-3", ... copies with the same file and parent.
 */
export function speechPieces(scene, layer) {
  const same = scene.layers.filter((item) => SPEECH_TYPES.has(item.type) && item.src === layer.src && item.parentId === layer.parentId);
  const piecesOf = (head) => {
    const pattern = new RegExp(`^${escapeRegExp(speechBaseName(head.name))}-\\d+$`);
    return same.filter((item) => item === head || pattern.test(item.name));
  };
  // The head is the layer with the most pieces ("vo.wav" over "vo-2", whose own name is longer or shorter).
  const head = same.map((item) => ({ item, pieces: piecesOf(item) })).filter((entry) => entry.pieces.includes(layer))
    .sort((a, b) => b.pieces.length - a.pieces.length || a.item.name.length - b.item.name.length)[0]?.item ?? layer;
  return piecesOf(head).sort((a, b) => (a.mediaStart ?? 0) - (b.mediaStart ?? 0) || (a === head ? -1 : b === head ? 1 : 0));
}

/** Refuses a layer that is not a speech layer; returns its pieces. */
export function checkSpeechLayer(scene, layer, type) {
  if (!layer) speechFail(type, "the layer was not found in this scene.");
  if (!SPEECH_TYPES.has(layer.type) || !layer.src) speechFail(type, `"${layer.name}" is a ${layer.type} layer; give the audio or video layer with the voice.`);
  const pieces = speechPieces(scene, layer);
  const remapped = pieces.find((piece) => isRemapped(piece));
  if (remapped) speechFail(type, `"${remapped.name}" plays at a speed, backwards or at its own frame rate; speech works on a voice at speed 1, so set mediaSpeed 1 (and no Speed animation or mediaReverse) first.`);
  return pieces;
}

/** The transcript the agent service put in the operation, or a refusal saying what is wrong. */
export function checkTranscript(transcript, type) {
  if (!transcript || !Array.isArray(transcript.words))
    speechFail(type, "the voice has not been transcribed; send it through the agent service (edit), which transcribes it first.");
  return transcript;
}

function wordEntry(word, index, start, end, cut, piece) {
  return {
    index,
    text: word.text,
    start: round(start),
    end: round(Math.max(start, end)),
    cut: round(cut),
    p: word.p ?? 1,
    ...(word.unclear ? { unclear: true } : {}),
    piece,
  };
}

/**
 * The words the scene plays, earliest first: {index (in the transcript), text, start, end, cut
 * (scene seconds), p, unclear?, piece (the layer)}. A word plays when its start is inside a
 * piece's Play range; its end and cut are kept inside that piece.
 */
export function speechWords(scene, pieces, transcript) {
  const ranges = pieces.map((piece) => ({ piece, range: mediaPlaybackRange(piece, scene.duration) })).filter((entry) => entry.range);
  const words = [];
  for (const [index, word] of transcript.words.entries()) {
    for (const { piece, range } of ranges) {
      const fileEnd = range.offset + range.duration;
      if (word.start < range.offset - 1e-6 || word.start >= fileEnd - 1e-6) continue;
      const at = (time) => range.start + (Math.min(Math.max(time, range.offset), fileEnd) - range.offset);
      words.push(wordEntry(word, index, at(word.start), at(Math.max(word.start, word.end)), at(word.cut ?? word.start), piece));
    }
  }
  return words.sort((a, b) => a.start - b.start || a.index - b.index);
}

/** Every word of the file, in file seconds, whatever the scene plays (inspect speech:<layer>[file]). */
export function fileWords(transcript, piece = null) {
  return transcript.words.map((word, index) => wordEntry(word, index, word.start, word.end, word.cut ?? word.start, piece));
}

/**
 * The slips in played words (each a list of transcript indices, except pause):
 *   repeat  a word or a run of 2 or 3 said twice in a row (fillers between them ignored): the first saying
 *   filler  um, uh, er, ...
 *   maybe   "like" and "you know", which are filler only sometimes
 *   low     words whisper was unsure of (p under LOW_CONFIDENCE): check them, they may be misheard
 *   unclear sound with no word written (a mumble, a cough)
 *   pause   [{before: index, seconds}] silences of LONG_PAUSE or more
 */
export function speechFlags(words) {
  const flags = { repeat: [], filler: [], maybe: [], low: [], unclear: [], pause: [] };
  const spoken = [];
  for (const [position, word] of words.entries()) {
    const plain = plainWord(word.text);
    if (word.unclear) flags.unclear.push([word.index]);
    else if (FILLERS.has(plain)) flags.filler.push([word.index]);
    else {
      if (MAYBE_WORDS.has(plain)) flags.maybe.push([word.index]);
      if (plain === "you" && plainWord(words[position + 1]?.text ?? "") === "know") flags.maybe.push([word.index, words[position + 1].index]);
      if (!MAYBE_WORDS.has(plain) && word.p < LOW_CONFIDENCE) flags.low.push([word.index]);
      spoken.push({ plain, index: word.index });
    }
    const gap = position ? word.start - words[position - 1].end : 0;
    if (gap >= LONG_PAUSE) flags.pause.push({ before: word.index, seconds: round(gap) });
  }
  for (let at = 0; at < spoken.length;) {
    let found = 0;
    for (let size = 3; size >= 1 && !found; size -= 1) {
      if (at + 2 * size > spoken.length) continue;
      const first = spoken.slice(at, at + size).map((word) => word.plain).join(" ");
      const second = spoken.slice(at + size, at + 2 * size).map((word) => word.plain).join(" ");
      if (first && first === second) found = size;
    }
    if (found) {
      flags.repeat.push(spoken.slice(at, at + found).map((word) => word.index));
      at += found;
    } else at += 1;
  }
  return flags;
}

const span = (indices) => (indices.length === 1 ? `${indices[0]}` : `${indices[0]}-${indices.at(-1)}`);

/** One flags line part: `repeat 47-48 "we will", 60 "the"`; at most `max` entries. */
function flagList(name, entries, textOf, max = 25) {
  if (!entries.length) return null;
  const shown = entries.slice(0, max).map((entry) => (name === "pause"
    ? `${entry.before} (${entry.seconds}s)`
    : `${span(entry)} "${entry.map(textOf).join(" ")}"`));
  return `${name} ${shown.join(", ")}${entries.length > max ? ` +${entries.length - max} more` : ""}`;
}

/**
 * inspect {targets:["speech:<layer>"]}: the played words with their indices and scene times, the
 * slips, and how to cut them. `from` lists the words from that scene time on; one answer holds
 * about `budget` characters of words, and its last line names the target for the next ones.
 * A cut voice: `pieces` names its pieces, `voice` is the first (cut_speech's layer; it lists the
 * whole voice, another piece only its own words) and `cut` the indices cut out (restore puts them back).
 */
export function speechText({ layerName, words, transcript, from = null, budget = 10_000, how = "", voice = layerName, pieces = [], cut = [], pinned = null, file = false }) {
  const textOf = new Map(words.map((word) => [word.index, word.text]));
  const positionOf = new Map(words.map((word, index) => [word, index]));
  const flags = speechFlags(words);
  const lines = [];
  const first = words[0];
  const last = words.at(-1);
  lines.push(`speech "${layerName}": ${words.length} word${words.length === 1 ? "" : "s"}${first ? `, ${first.start}\u2013${last.end}s ${file ? "in the file" : "on the scene"}` : ""} (${transcript.model ?? "whisper"}${how ? `, ${how}` : ""})`);
  // Words the file has that this scene does not play (past its end, or before the layer's offset).
  const unplayed = file ? 0 : transcript.words.length - new Set(words.map((word) => word.index)).size;
  if (unplayed > 0 && pieces.length <= 1) lines.push(`${unplayed} more word${unplayed === 1 ? "" : "s"} in the file this scene does not play: inspect {targets:["speech:${layerName}[file]"]} lists them all in file seconds`);
  if (transcript.names?.length) lines.push(`heard with the project's names: ${transcript.names.join(", ")}`);
  // A cut voice keeps the transcript its cuts were made on while the brief names others.
  if (pinned) lines.push(`kept on the transcript its cuts were made on (the brief now names ${pinned.join(", ") || "nothing"}); to hear it with those: cut_speech {layer:"${voice}", restore:"all"}, then inspect and cut again`);
  // Unsure sentences whisper heard again alone (backend/speech/transcribe.mjs betterReadings).
  for (const entry of (transcript.reheard ?? []).slice(0, 8)) {
    lines.push(`re-heard ${entry.start}\u2013${entry.end}s of the file alone, kept the ${entry.kept} reading (confidence ${entry.p[0]} vs ${entry.p[1]}): "${entry.first}" | "${entry.second}"`);
  }
  if (pieces.length > 1) {
    lines.push(layerName === voice
      ? `pieces (cut_speech): ${pieces.map((name) => `"${name}"`).join(", ")}; this lists the whole voice, speech:<piece> one piece`
      : `piece ${pieces.indexOf(layerName) + 1} of ${pieces.length} of "${voice}": only its words; speech:${voice} lists the whole voice`);
  }
  if (cut.length) {
    const runs = [];
    for (const index of cut) {
      if (runs.at(-1)?.at(-1) === index - 1) runs.at(-1).push(index);
      else runs.push([index]);
    }
    lines.push(`${flagList("cut", runs, (index) => transcript.words[index]?.text ?? "")}; put back: cut_speech {layer:"${voice}", restore:[indices]} or restore:"all" (words and pauses)`);
  } else if (pieces.length > 1) {
    lines.push(`cut: pauses only; put back: cut_speech {layer:"${voice}", restore:"all"}`);
  }
  if (!words.length) {
    lines.push(transcript.words.length ? "No transcribed word plays in this scene: the layer's Play range is outside them." : "No words were heard in the file.");
    return lines.join("\n");
  }
  const flagParts = ["repeat", "filler", "maybe", "unclear", "low", "pause"]
    .map((name) => flagList(name, flags[name], (index) => textOf.get(index) ?? ""))
    .filter(Boolean);
  lines.push(flagParts.length ? `flags (word index): ${flagParts.join(" · ")}` : "flags: none (no repeats, fillers, unclear sound or long pauses)");
  lines.push(`cut: edit cut_speech {layer:"${voice}", words:[indices]} (pauses:"natural", "tight" or "fast" shortens long pauses); captions: add_captions {speech:"${voice}", fix:{"heard":"meant"}}`);
  lines.push(`words (index:text start; ‖ marks a pause of ${LONG_PAUSE} s or more, with its seconds):`);
  const shown = from === null ? words : words.filter((word) => word.start >= from - 1e-6);
  const parts = [];
  let used = 0;
  let stop = shown.length;
  for (const [position, word] of shown.entries()) {
    const before = words[positionOf.get(word) - 1];
    const gap = before ? word.start - before.end : 0;
    const part = `${gap >= LONG_PAUSE ? `‖${round(gap)} ` : ""}${word.index}:${word.text} ${word.start}`;
    if (used + part.length > budget && parts.length) { stop = position; break; }
    parts.push(part);
    used += part.length + 1;
  }
  // Lines of about 100 characters.
  let line = "";
  for (const part of parts) {
    if (line && line.length + part.length + 1 > 100) { lines.push(line); line = ""; }
    line = line ? `${line} ${part}` : part;
  }
  if (line) lines.push(line);
  if (stop < shown.length) lines.push(`${shown.length - stop} more from ${shown[stop].start}s: inspect {targets:["speech:${layerName}[${file ? "file," : ""}from=${shown[stop].start}]"]}`);
  return lines.join("\n");
}
