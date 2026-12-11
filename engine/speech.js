// Cleaning up a voiceover: the words a transcript heard in a voice layer, the slips among them,
// cutting words out, and captions from what is left.
//
// The transcript (backend/speech/transcribe.mjs) is of the whole file: words [{text, start, end,
// p, cut, unclear?}] in file seconds, where `cut` is the quiet point just before the word and
// `tail` the one after the last word. The agent service reads it and hands it to the operations
// here as `transcript`, the way detect_beats gets its analysis.
//
// A speech layer is an audio or video layer at speed 1. cut_speech splits it into pieces: the
// layer itself and copies named "<name>-2", "<name>-3", … (same file, same parent), each playing
// one stretch of the file (mediaOffset, mediaStart, mediaDuration), back to back. A word keeps
// its transcript index for good, so indices from one inspect still name the same words after a
// cut. Times here are seconds on the scene's clock unless they say file.
//
//   played words  speechWords(scene, layer, transcript) → [{index, text, start, end, cut, …}]
//   flags         speechFlags(words) → {repeat, filler, maybe, low, unclear, pause}
//   inspect       speechText(…) → the paged answer of inspect {targets:["speech:<layer>"]}
//   cut_speech    applyCutSpeech(document, operation) → receipt
//   add_captions  captionWordsFromSpeech(…) → words [{text, start, end}] for captionLayers.js
import { round } from "./numbers.js";
import { FILLERS, LONG_PAUSE, plainWord, speechFail as fail } from "./speechRead.js";

export {
  FILLERS, LONG_PAUSE, LOW_CONFIDENCE, JOIN_FADE, JOIN_NAMES, plainWord,
  speechBaseName, speechPieces, checkSpeechLayer, checkTranscript, speechWords,
  fileWords, speechFlags, speechText,
} from "./speechRead.js";
export { PAUSE_PACES, shiftScene, applyCutSpeech, cutWordsOf, cutSpeechIndices } from "./speechCut.js";

// ---- captions --------------------------------------------------------------------------------

/**
 * The words for add_captions {speech}: what the scene plays, without unclear sound and fillers
 * (um, uh), with `fix` applied: {"heard": "meant"} replaces a word or a run of words (matched
 * without case or punctuation; the last word's punctuation stays), and "" leaves them out.
 * Returns {words: [{text, start, end}], fixed, left}.
 */
// A word with brackets, parentheses or a note sign is a sound tag whisper wrote ("[BLANK_AUDIO]",
// "(upbeat music)", "♪"), not something said.
export const SOUND_TAG = /[[\]()♪]/;

// ---- lines a clip says -----------------------------------------------------------------------

export const LINE_SURE = 0.5; // a line's mean word probability must reach this (a guess over loud music is under it)
const LINE_TEXT_MOST = 60;
/**
 * What the readout calls whisper's English for a line heard in another language. It is a machine
 * translation that can reverse the meaning (measured: "sin internet" came out as "on the Internet"),
 * so it is named as one wherever it is shown, and it is never used as subtitle text: keep_line and
 * add_captions show the words as said, or the `text` the agent sends.
 */
export const GLOSS_LABEL = "gloss (machine, unverified)";
// A tag glued to a word ("see.(laughs)") goes; a whole tag word ("(Door", "creaks)", "Sigh*") is not a word said.
const GLUED_TAG = /\([^)]*\)|\[[^\]]*\]/g;
const isTagWord = (text) => SOUND_TAG.test(text) || /^\*|\*$/.test(text);
/** A word without a sound tag glued to it: "see.(laughs)" is "see." (clipLines and keep_line read it so). */
export const withoutGluedTag = (text) => String(text).replace(GLUED_TAG, "").trim();
const endsLine = (text) => /[.?!…]["')]*$/.test(text);

/**
 * The lines a clip's own sound says, for the import answer and look source: [{text, start, end}]
 * in file seconds, shortest first (then earliest), at most `most`. Sound tags, unclear sound,
 * fillers and unsure guesses are left out: a line needs 2 or more words and a mean probability of
 * LINE_SURE. A line ends at a pause of LONG_PAUSE or at a full stop, "?" or "!".
 */
export function clipLines(transcript, { most = 3 } = {}) {
  return readClipSound(transcript).lines.sort((a, b) => (a.end - a.start) - (b.end - b.start) || a.start - b.start).slice(0, most);
}

// whisper's own sound tags that name a voice ("[speaking in foreign language]", "(giggles)",
// "*sobbing*"), and the ones that say the voice is in a language an English model cannot read.
// Measured on run 8's 13 clips with small.en:
// every tag whisper wrote on a voice used one of these words; "Music]" and "(upbeat music)" are not
// a voice, and neither is a tag that names the music ("*sings along to the music*" on a stairs
// clip of score and steps): that is the score's own voice, not a person's (MUSIC_TAG). Whole words only: inside a word, "sing" is "rising" or "closing", "hum" is "thump", "cry" is
// "crystal", so "(music rising)" or "(door closing)" would read as a voice.
const VOICE_TAG = /\b(speak|sings?\b|singing|sung\b|talk|language|chant|laugh|giggl|chuckl|sob|cr(y|ies|ied|ying)\b|scream|shout|yell|gasp|scoff|sigh|groan|grunt|moan|hum(s|med|ming)?\b|mumbl|murmur|whisper|breath|pant(s|ed|ing)?\b)/i;
// A tag names another language when it says so ("foreign language") or names one after speaking,
// singing or talking: a capitalized word ("Singing in Japanese)"), or in an all-capitals tag any
// word but these ("[SPEAKING IN BACKGROUND]"). "(talking in the background)" names none, so the
// English lines around it stay lines.
const NOT_A_LANGUAGE = /^(BACKGROUND|DISTANCE|UNISON|CHORUS|HARMONY|THE|A|AN|SOFTLY|QUIETLY|LOUDLY|ALONG|TO|WITH|INDISTINCTLY)$/;
function namesOtherLanguage(text) {
  if (/foreign|language/i.test(text)) return true;
  if (/[a-z]/.test(text)) return /\b(?:speak|sing|talk)\w*\s+(?:in\s+)?[A-Z][a-z]+/.test(text.replace(/\b(?:speak|sing|talk)/gi, (verb) => verb.toLowerCase()));
  const word = /\b(?:SPEAK|SING|TALK)\w*\s+(?:IN\s+)?([A-Z]+)/.exec(text)?.[1];
  return Boolean(word) && !NOT_A_LANGUAGE.test(word);
}
const MUSIC_TAG = /\b(music|song|melody|instrumental)/i;
const VOICE_JOIN = 0.7; // seconds: voice spans closer than this read as one (a guess: one breath)
// One word said over and over is a voice (a laugh, a chant) when whisper was this sure of at least
// one of them. Measured on run 8: the laugh's runs had a best word p of 0.88 to 0.97 on four runs
// ("Hey" x6, "Heh" x7, "heh" x8, "Heh, heh"), a score's "Good. Good." 0.34. A guess between them.
const REPEAT_SURE = 0.6;

/**
 * What a clip's own sound holds, from its transcript: {lines, voice, otherLanguage}.
 * lines: [{text, start, end}] a viewer could read (as clipLines). voice: [{start, end}] (file
 * seconds, joined) where whisper heard a voice it could not read as words: inside its own voice
 * tags, a line of one word said over and over ("Hey, hey, hey": a laugh, measured on run 8's clip
 * F4.7, read "Hey" x6, "Heh" x8 and "heh" x9 on three runs), and every line of a clip whisper
 * tagged as another language (an English model writes sound-alike words for it: "I see." in
 * F4.13). otherLanguage: whisper tagged one. No language is named: an English model cannot tell.
 */
export function readClipSound(transcript) {
  const words = transcript?.words ?? [];
  // Words inside a tag: from an opening bracket to its closing one; a closing bracket without its
  // opening (a transcript made before wordsFromWhisper kept it) reaches back to the pause before.
  const inTag = new Array(words.length).fill(false);
  const tags = [];
  for (let i = 0, open = -1; i < words.length; i += 1) {
    const text = String(words[i].text ?? "");
    if (words[i].unclear) { open = -1; continue; }
    if (open < 0 && /^[[(*]/.test(text)) open = i;
    // "*sobbing" opens a tag and does not close it; "*sobbing*", "sobbing*" and "Japanese)" close one.
    const closes = /[\])][.,!?]*$/.test(text) || (/\*[.,!?]*$/.test(text) && !(open === i && /^\*[^*]*$/.test(text)));
    if (!closes) continue;
    // A tag glued to a word ("see.(laughs)") is its own: the word stays a word (withoutGluedTag).
    if (open < 0 && /[[(]/.test(text)) {
      tags.push({ text, start: words[i].start, end: words[i].end });
      continue;
    }
    let from = open;
    if (from < 0) {
      from = i;
      while (from > 0 && !words[from - 1].unclear && !/[\])*][.,!?]*$/.test(words[from - 1].text) && words[from].start - words[from - 1].end < LONG_PAUSE) from -= 1;
    }
    for (let k = from; k <= i; k += 1) inTag[k] = true;
    tags.push({ text: words.slice(from, i + 1).map((word) => word.text).join(" "), start: words[from].start, end: words[i].end });
    open = -1;
  }
  // A transcript heard in its own language (backend/speech/transcribe.mjs heard): its lines are the
  // words as said, so a tag naming a language turns nothing into voice.
  const language = typeof transcript?.language === "string" && transcript.language !== "en" ? transcript.language : null;
  const noSpace = language && NO_SPACE_LANGUAGES.has(language);
  const tagged = !language && tags.some((tag) => namesOtherLanguage(tag.text));
  const otherLanguage = Boolean(language) || tagged;
  const endsSaid = (text) => endsLine(text) || (noSpace && /[。！？]["'）」』]*$/.test(text));
  const voice = tags.filter((tag) => VOICE_TAG.test(tag.text) && !MUSIC_TAG.test(tag.text)).map(({ start, end }) => ({ start, end }));
  // One word over and over ("Heh. Heh. Heh.", "Heh, heh,"), across full stops and unsure words:
  // a voice when whisper was sure of one of them (REPEAT_SURE). A line would drop it word by word.
  // Only a run that stands alone: "No, no, no, wait!" stays a line.
  const said = (k) => k >= 0 && k < words.length && !inTag[k] && !words[k].unclear && plainWord(withoutGluedTag(words[k].text));
  const joins = (a, b) => said(a) && said(b) && words[b].start - words[a].end < LONG_PAUSE && !endsLine(words[a].text);
  for (let i = 0; i < words.length;) {
    let k = i + 1;
    while (said(i) && said(k) === said(i) && words[k].start - words[k - 1].end < LONG_PAUSE) k += 1;
    const alone = !joins(i - 1, i) && !joins(k - 1, k);
    if (k - i >= 2 && alone && Math.max(...words.slice(i, k).map((word) => word.p ?? 1)) >= REPEAT_SURE) {
      voice.push({ start: round(words[i].start), end: round(words[k - 1].end) });
      for (let n = i; n < k; n += 1) inTag[n] = true;
    }
    i = k;
  }
  const lines = [];
  let line = [];
  const close = () => {
    const said = line;
    line = [];
    // A language without spaces: one segment-word can be a whole line.
    if (said.length < (noSpace ? 1 : 2)) return;
    const span = { start: round(said[0].start), end: round(Math.max(said[0].start, said.at(-1).end)) };
    // An unsure line of a clip heard in its own language is still voice (the English pass read it as voice too).
    if (said.reduce((sum, word) => sum + (word.p ?? 1), 0) / said.length < LINE_SURE) { if (language) voice.push(span); return; }
    // One word over and over is a sound (a laugh, a chant), not a line; so is any line of a clip
    // the English model tagged as another language.
    if (tagged || (said.length > 1 && new Set(said.map((word) => plainWord(word.text))).size === 1)) { voice.push(span); return; }
    const text = said.map((word) => word.text).join(noSpace ? "" : " ");
    lines.push({ text: text.length > LINE_TEXT_MOST ? `${text.slice(0, LINE_TEXT_MOST - 1).trimEnd()}…` : text, ...span });
  };
  for (const [i, word] of words.entries()) {
    const text = withoutGluedTag(word.text);
    if (inTag[i] || word.unclear || !text || isTagWord(text) || FILLERS.has(plainWord(text))) { close(); continue; }
    if (line.length && word.start - line.at(-1).end >= LONG_PAUSE) close();
    line.push({ ...word, text });
    if (endsSaid(text)) close();
  }
  close();
  // Whisper's English for each line: the segments whose largest overlap is that line.
  if (language && Array.isArray(transcript.english)) {
    const glosses = lines.map(() => []);
    for (const segment of transcript.english) {
      let best = -1, most = 0;
      for (const [index, each] of lines.entries()) {
        const overlap = Math.min(each.end, segment.end) - Math.max(each.start, segment.start);
        if (overlap > most) { most = overlap; best = index; }
      }
      if (best >= 0) glosses[best].push(String(segment.text).trim());
    }
    for (const [index, each] of lines.entries()) {
      const english = glosses[index].join(" ");
      if (english) each.english = english.length > LINE_TEXT_MOST ? `${english.slice(0, LINE_TEXT_MOST - 1).trimEnd()}…` : english;
    }
  }
  const joined = [];
  // Voice a kept line already covers (a "(laughs)" glued to its last word) is said with the line.
  const free = voice.filter((span) => !lines.some((each) => span.start < each.end && span.end > each.start));
  for (const span of free.sort((a, b) => a.start - b.start)) {
    const last = joined.at(-1);
    if (last && span.start - last.end < VOICE_JOIN) last.end = round(Math.max(last.end, span.end));
    else joined.push({ start: round(span.start), end: round(span.end) });
  }
  return { lines, voice: joined, otherLanguage, ...(language ? { language, p: transcript.languageP ?? null } : {}) };
}

// Languages written without spaces between words (whisper's codes): a whisper segment is one word,
// a line may be one word and joins without spaces.
export const NO_SPACE_LANGUAGES = new Set(["ja", "zh", "yue", "th", "lo", "my", "km", "bo"]);

// "Japanese" for "ja"; the code itself when this runtime has no names.
function languageName(code) {
  try { return new Intl.DisplayNames(["en"], { type: "language" }).of(code) ?? code; } catch { return code; }
}

// Sounds besides words, from the macOS sound classifier's 1 s windows (backend/footage/sounds.mjs).
// SOUND_SURE is a guess: on run 8's 13 clips a
// clear dog bark read 0.75 and a duck quack 0.83, while the known laugh in one clip read only 0.43
// (keep_line falls back to every listed label, SOUND_LISTED, and says how sure).
export const SOUND_SURE = 0.5;
export const SOUND_LISTED = 0.1;
// A label in this share of a clip's windows (at SOUND_LISTED or more) is its bed, named once. A
// guess: run 8's score clips list "music" in 100% of their windows, a one-off sound in 1 or 2 of 5+.
export const BED_SHARE = 0.8;
const BED_LEAST = 3; // windows (2 s): a shorter clip has no bed, every sound is an event (a guess)

/**
 * A clip's sounds from the classifier's windows ([{t, d, top: [[label, sure]], db}], file seconds):
 * {events: [{label, start, end, sure, db}], bed: [label]}. Windows that overlap and share a label
 * at `sure` or more join into one event (its best sure, its loudest db). No label is left out.
 */
export function soundEvents(windows = [], { sure = SOUND_SURE } = {}) {
  const sorted = [...windows].filter((window) => Number.isFinite(window?.t)).sort((a, b) => a.t - b.t);
  const counts = new Map();
  for (const window of sorted) for (const [label, value] of window.top ?? []) if (value >= SOUND_LISTED) counts.set(label, (counts.get(label) ?? 0) + 1);
  const bed = sorted.length >= BED_LEAST ? [...counts].filter(([, count]) => count / sorted.length >= BED_SHARE).sort((a, b) => b[1] - a[1]).map(([label]) => label) : [];
  const open = new Map();
  const events = [];
  for (const window of sorted) {
    const end = window.t + (window.d ?? 1);
    for (const [label, value] of window.top ?? []) {
      if (!(value >= sure)) continue;
      const last = open.get(label);
      if (last && window.t <= last.end + 1e-6) {
        last.end = round(Math.max(last.end, end));
        last.sure = round(Math.max(last.sure, value));
        last.db = Math.max(last.db, window.db ?? -120);
        continue;
      }
      const event = { label, start: round(window.t), end: round(end), sure: round(value), db: window.db ?? -120 };
      open.set(label, event);
      events.push(event);
    }
  }
  // The surest label under `sure` (and at SOUND_LISTED or more) that is neither the bed nor named
  // above, in its best window: the readout lists it as "maybe", so keep_line {sound} can try it
  // without guessing (run 8's laugh read 0.43 and was never named).
  let maybe = null;
  const named = new Set(events.map((event) => event.label));
  for (const window of sorted) for (const [label, value] of window.top ?? []) {
    if (!(value < sure) || value < SOUND_LISTED || named.has(label) || bed.includes(label) || (maybe && value <= maybe.sure)) continue;
    maybe = { label, start: round(window.t), end: round(window.t + (window.d ?? 1)), sure: round(value), db: window.db ?? -120 };
  }
  return { events, bed, ...(maybe ? { maybe } : {}) };
}

/**
 * Events as moments, loudest first: [{name: "mallet percussion / glockenspiel", labels, start, end, db}].
 * Surest first, an event inside an earlier moment's span joins it, so a surer label is never hidden
 * under a less sure one; a label with the very same span is named beside the first (2 at most).
 */
export function soundMoments(events = []) {
  const moments = [];
  for (const event of [...events].sort((a, b) => b.sure - a.sure)) {
    const home = moments.find((moment) => event.start >= moment.start - 1e-6 && event.end <= moment.end + 1e-6);
    const same = home && Math.abs(event.start - home.start) < 1e-6 && Math.abs(event.end - home.end) < 1e-6;
    if (home) { if (same) home.labels.push(event.label); home.db = Math.max(home.db, event.db); }
    else moments.push({ labels: [event.label], start: event.start, end: event.end, db: event.db });
  }
  return moments.sort((a, b) => b.db - a.db).map((moment) => ({ ...moment, name: moment.labels.slice(0, 2).map((label) => String(label).replaceAll("_", " ")).join(" / ") }));
}

/**
 * `sounds laughter 0.5-2.0 s (-18 dB), mallet percussion / glockenspiel 5.0-6.5 s (-27 dB), … · bed music`:
 * the loudest few moments. A less sure event inside a surer one's span is the same moment (the
 * classifier names one sound several ways, and a window's db is the whole window's), so it joins
 * that moment (a label with the very same span is shown beside the first, 2 at most) instead of taking a place: on a product clip measured in the
 * skeptic proof "mosquito buzz" and "insect"
 * windows inside the speech took 2 of the 3 places and hid the chime after it.
 */
export function clipSoundsText({ events = [], bed = [], maybe = null } = {}, most = 3) {
  const moments = soundMoments(events.filter((item) => !bed.includes(item.label)));
  const parts = [];
  if (moments.length) parts.push(`sounds ${moments.slice(0, most).map((moment) => `${moment.name} ${moment.start.toFixed(1)}-${moment.end.toFixed(1)} s (${Math.round(moment.db)} dB)`).join(", ")}${moments.length > most ? ", …" : ""}`);
  // The surest sound under SOUND_SURE (soundEvents maybe), with its score: keep_line {sound} takes it.
  if (maybe) parts.push(`maybe ${String(maybe.label).replaceAll("_", " ")} (${maybe.sure.toFixed(2)}) ${maybe.start.toFixed(1)}-${maybe.end.toFixed(1)} s`);
  if (bed.length) parts.push(`bed ${bed.slice(0, 2).map((label) => String(label).replaceAll("_", " ")).join(", ")}`);
  return parts.join(" · ");
}

/** `heard "Heh heh heh." 0.4-2.0 s, "I'm just gonna see." 7.1-9.2 s` for clipLines' answer, or "". */
export function clipLinesText(lines = [], most = 2) {
  if (!lines.length) return "";
  const shown = lines.slice(0, most).map((line) => `"${line.text.replaceAll('"', "'")}" ${line.start.toFixed(1)}-${line.end.toFixed(1)} s`);
  return `heard ${shown.join(", ")}${lines.length > most ? ", …" : ""}`;
}

/**
 * One clip's sound for the import answer and look source: its loudness, the lines it says, and
 * voice whisper heard but could not read. `-23.4 LUFS · voice heard 2.8-9.2 s, words not read`,
 * `-15.8 LUFS · heard "What are you doing here?" 0.5-1.4 s`, `-18.2 LUFS · no voice heard`.
 * sound: {lufs (integrated, null when silent), lines, voice} (readClipSound plus a level).
 */
export function clipSoundText({ lufs = null, lines = [], voice = [], language = null, p = null, sounds = null } = {}, most = 2) {
  const level = Number.isFinite(lufs) ? `${lufs.toFixed(1)} LUFS` : "";
  const parts = [];
  // Another language: `heard in Japanese (ja, p 0.76): "<as said>" [gloss (machine, unverified): "<whisper's English>"] 0.0-6.1 s`.
  if (lines.length && language && language !== "en") {
    const quote = (text) => `"${String(text).replaceAll('"', "'")}"`;
    const shown = lines.slice(0, most).map((line) => `${quote(line.text)}${line.english ? ` [${GLOSS_LABEL}: ${quote(line.english)}]` : ""} ${line.start.toFixed(1)}-${line.end.toFixed(1)} s`);
    parts.push(`heard in ${languageName(language)} (${language}${Number.isFinite(p) ? `, p ${p.toFixed(2)}` : ""}): ${shown.join(", ")}${lines.length > most ? ", …" : ""}`);
  } else if (lines.length) parts.push(clipLinesText(lines, most));
  if (voice.length) parts.push(`voice heard ${voice.slice(0, most).map((span) => `${span.start.toFixed(1)}-${span.end.toFixed(1)}`).join(", ")}${voice.length > most ? ", …" : ""} s, words not read`);
  if (!parts.length) parts.push(level ? "no voice heard" : "");
  // Sounds besides words (soundEvents), when the clip was classified; a clip that could not be
  // (sounds.why: not a Mac, no helper) reads as before.
  const heard = sounds?.events ? clipSoundsText(sounds) : "";
  return [level, ...parts, heard].filter(Boolean).join(" · ");
}

export function captionWordsFromSpeech(words, fix = {}) {
  if (fix === null || typeof fix !== "object" || Array.isArray(fix)) fail("add_captions", 'fix is an object of {"heard": "meant"}, for example {"Acmes": "Acme"}.');
  const rules = Object.entries(fix).map(([heard, meant]) => {
    if (typeof meant !== "string") fail("add_captions", `fix "${heard}" must be a string ("" leaves the words out).`);
    const parts = String(heard).split(/\s+/).map(plainWord).filter(Boolean);
    if (!parts.length) fail("add_captions", `fix key "${heard}" has no letters or digits.`);
    return { heard, parts, meant };
  }).sort((a, b) => b.parts.length - a.parts.length);
  const spoken = words.filter((word) => !word.unclear && !SOUND_TAG.test(word.text) && !FILLERS.has(plainWord(word.text)));
  const left = words.length - spoken.length;
  const out = [];
  let fixed = 0;
  const used = new Set();
  for (let at = 0; at < spoken.length;) {
    const rule = rules.find(({ parts }) => parts.every((part, offset) => plainWord(spoken[at + offset]?.text ?? "") === part));
    if (!rule) {
      out.push({ text: spoken[at].text, start: spoken[at].start, end: spoken[at].end });
      at += 1;
      continue;
    }
    const run = spoken.slice(at, at + rule.parts.length);
    used.add(rule);
    fixed += 1;
    if (rule.meant) {
      const trailing = /[^\p{L}\p{N}']+$/u.exec(run.at(-1).text)?.[0] ?? "";
      const meant = /[^\p{L}\p{N}']$/u.test(rule.meant) ? rule.meant : `${rule.meant}${trailing}`;
      out.push({ text: meant, start: run[0].start, end: run.at(-1).end });
    }
    at += rule.parts.length;
  }
  const unused = rules.filter((rule) => !used.has(rule)).map((rule) => rule.heard);
  return { words: out, fixed, left, ...(unused.length ? { unused } : {}) };
}
