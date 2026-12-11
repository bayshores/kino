// Pure vetting, ranking, origin analysis, rhythm/sound math, and idea validation for Inspire.
import { COPY_RUN, copiedRun } from "../engine/quality/rules/reference.js";
import { beatSecondsOf, shotStats } from "../engine/footage/refPace.js";
import { beatFit } from "./measure/beat-fit.mjs";

/** A cut is on the beat when it is at most this far from one (two frames at 24 fps). */
export const ON_BEAT_SECONDS = 0.08;
/** A Short is at most this long (s) when its link does not say it is one. */
export const SHORT_SECONDS = 60;
/** A search result under this many views is doubtful, unless its channel is verified. */
export const FEW_VIEWS = 1000;
/** A video shorter than this (seconds) is too short to learn a cut from. */
export const VERY_SHORT = 6;
/** Most results kept from one channel before the rest drop below other channels' results. */
export const PER_CHANNEL = 2;

const AI_MADE = /(?:^|[^\p{L}\p{N}])(?:#?ai[\s_-]?(?:generated|art|video|videos|animation|film|movie|music|song|voice|cinematic|short|trailer)s?|#ai|(?:made|created|generated|animated) (?:with|by|using|in) (?:an )?ai|(?:openai )?sora ?2|#sora|kling(?: ai| ?[0-9])|#kling|runway ?(?:ml|gen|ai)|midjourney|stable diffusion|veo ?[23]|#veo|hailuo|pika ?labs|luma (?:ai|dream machine)|pixverse|invideo|heygen|hedra|synthesia|suno(?: ai|\.com)|#suno|udio(?: ai|\.com)|elevenlabs)(?=$|[^\p{L}\p{N}])/iu;
const HASHTAG = /#[^\s#]+/gu;
const SEO_TITLE = /\bbest\b.*\b(?:videos?|ads?|animations?|explainers?|promos?)\b/i;
const TEMPLATE = /\b(?:templates?|mogrt|envato|videohive|motion ?array|motion ?elements|placeit|renderforest|(?:after effects|premiere pro|final cut|davinci resolve|capcut|canva) (?:project|preset|pack)|free download|download (?:link|free))\b/i;
const STOCK = /\b(?:stock (?:footage|video|animation)s?|shutterstock|pond5|storyblocks|adobe stock|istock|royalty[ -]free|no copyright)\b/i;
const TUTORIAL = /\b(?:tutorials?|how to (?:make|create|animate|edit|design|do)|step[ -]by[ -]step|for beginners|course|lesson)\b/i;

export const round = (value, places = 2) => Math.round(value * 10 ** places) / 10 ** places;

/** Why a search result is doubtful as a reference to learn from, or "" when clean. */
export function doubtOf({ title = "", description = "", views, verified = false, duration } = {}) {
  const doubts = [];
  if (AI_MADE.test(title)) doubts.push("ai title");
  else if (AI_MADE.test(description)) doubts.push("ai description");
  if ((String(title).match(HASHTAG) ?? []).length >= 4) doubts.push("hashtags");
  if (SEO_TITLE.test(title) || String(title).split("|").length >= 4) doubts.push("seo title");
  if (TUTORIAL.test(title)) doubts.push("tutorial");
  if (TEMPLATE.test(title) || TEMPLATE.test(description)) doubts.push("template");
  else if (STOCK.test(title) || STOCK.test(description)) doubts.push("stock");
  if (Number.isFinite(views) && views < FEW_VIEWS && !verified) doubts.push("few views");
  if (Number.isFinite(duration) && duration < VERY_SHORT) doubts.push("very short");
  return doubts.join(", ");
}

export const STAYS_SHARE = 0.6;
export const RAW_CUTS = 0.08;
export const RAW_SECONDS = 15;
export const PLAIN_TEXT = { share: 0.5, onPlain: 0.6 };
export const COMPILATION_SECONDS = 600;
export const SMALL_MARK = 0.1;

const isMakersTag = (item) => {
  const [x, y, w, h] = item.box ?? [];
  if (![x, y, w, h].every(Number.isFinite)) return false;
  const corner = (start, size) => start + size / 2 < 0.25 || start + size / 2 > 0.75;
  return corner(x, w) && corner(y, h) && (item.kind === "text" || w * h < SMALL_MARK);
};

/** Why a measured reference is doubtful from its own frames, or "". */
export function measuredDoubt(ref) {
  const doubts = [];
  const fp = ref?.fingerprint;
  const stays = (fp?.persistent ?? []).filter((item) => item.share >= STAYS_SHARE && !isMakersTag(item)).sort((a, b) => b.share - a.share)[0];
  if (stays) doubts.push(`${stays.kind === "text" ? `"${String(stays.text).slice(0, 20)}"` : "a patch"} stays in place ${Math.round(stays.share * 100)}% (a watermark or another app's frame?)`);
  const numbers = ref?.numbers;
  if (numbers?.seconds >= RAW_SECONDS && (numbers.shots <= 2 || numbers.cutsPerSecond < RAW_CUTS)) doubts.push("almost no cuts (a raw clip, not an edit?)");
  if (fp?.text?.share >= PLAIN_TEXT.share && fp.text.onPlain >= PLAIN_TEXT.onPlain) doubts.push("mostly text on a plain background");
  if (ref?.duration >= COMPILATION_SECONDS) doubts.push("compilation length");
  return doubts.join("; ");
}

const TYPE_LED = /\b(?:kinetic (?:type|typography|text)|typograph\w*|lyric video|(?:text|type)[- ]led|text[- ]only)\b/i;
const ONE_TAKE = /\b(?:one[- ]take|single take|long take|unbroken|uncut|raw footage|unedited)\b/i;

/** measuredDoubt's text without the doubts the message makes expected. */
export function quietDoubt(doubt, message = "") {
  const skip = [TYPE_LED.test(message) && /^mostly text/, ONE_TAKE.test(message) && /^almost no cuts/].filter(Boolean);
  return String(doubt ?? "").split("; ").filter((one) => !skip.some((pattern) => pattern.test(one))).join("; ");
}

/** "0:39", "3:12", "1:02:05" for a length in seconds. */
export function clock(seconds) {
  const whole = Math.max(0, Math.round(Number(seconds) || 0));
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const rest = String(whole % 60).padStart(2, "0");
  return hours ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

/** How a result fits the video being made (`plan`: {seconds, vertical}), or "". */
export function fitNote(ref, plan = {}) {
  const notes = [];
  const seconds = Number(plan.seconds);
  const length = Number(ref?.duration);
  if (seconds > 0 && length > 0) {
    if (length > 3 * seconds && length - seconds >= 20) notes.push(`${clock(length)} for a ${Math.round(seconds)} s edit: name the stretch you take`);
    else if (length < seconds / 3) notes.push(`${clock(length)} for a ${Math.round(seconds)} s edit: one moment, not the whole`);
  }
  if (plan.vertical === true && ref?.vertical === false) notes.push("wide for a 9:16 edit: take pacing or type, not framing");
  else if (plan.vertical === false && ref?.vertical) notes.push("9:16 for a wide edit: take pacing or type, not framing");
  return notes.join("; ");
}

/** The longest take a save keeps (characters). */
export const TAKE_LIMIT = 160;
const flatTake = (text) => String(text ?? "").replace(/\s+/g, " ").trim();
const CLOCK_TIME = "(?:\\d+:)?\\d{1,2}:\\d\\d";
const SECONDS_TIME = "\\d+(?:\\.\\d+)?\\s?s";
const JOIN = "\\s*(?:to|-|\\u2013|until)\\s*";
const RANGE = `(${CLOCK_TIME})${JOIN}(${CLOCK_TIME})|(${SECONDS_TIME})${JOIN}(${SECONDS_TIME})`;
const toSeconds = (time) => time.includes(":") ? time.split(":").reduce((sum, part) => sum * 60 + Number(part), 0) : parseFloat(time);

/** A save's take, cleaned: one line, at most TAKE_LIMIT characters, keeping any named stretch. */
export function cleanTake(text) {
  const flat = flatTake(text);
  const tidy = (value) => value.replace(/[\s.,;:!?]+$/, "");
  if (flat.length <= TAKE_LIMIT) return tidy(flat);
  const match = new RegExp(RANGE, "i").exec(flat);
  if (!match) {
    const whole = flat.slice(0, TAKE_LIMIT + 1).replace(/\s+\S*$/, "");
    return tidy(whole && whole.length <= TAKE_LIMIT ? whole : flat.slice(0, TAKE_LIMIT));
  }
  const words = tidy(`${flat.slice(0, match.index)} ${flat.slice(match.index + match[0].length)}`.replace(/(?:[\s,;]*\b(?:from|to)\b)+[\s,;.]*$/i, "").replace(/\s+/g, " ").trim());
  const stretch = `, from ${match[0]}`;
  const room = Math.max(0, TAKE_LIMIT - stretch.length);
  const head = words.length <= room ? words : words.slice(0, room).replace(/\s+\S*$/, "");
  return `${tidy(head)}${stretch}`;
}

/** What to say when cleanTake shortened a take, or "" when it fit. */
export function takeCutNote(text) {
  const length = flatTake(text).length;
  if (length <= TAKE_LIMIT) return "";
  const kept = cleanTake(text);
  return `The take was ${length} characters and the limit is ${TAKE_LIMIT}: kept "${kept}"${takeStretch(kept) ? " (the stretch it names is kept)" : ""}.`;
}

/** The stretch a take names, {from, to} in seconds, or null. */
export function takeStretch(take, duration) {
  const match = new RegExp(RANGE, "i").exec(String(take ?? ""));
  if (!match) return null;
  const [from, to] = match[1] ? [toSeconds(match[1]), toSeconds(match[2])] : [toSeconds(match[3]), toSeconds(match[4])];
  return to > from && (!(duration > 0) || to <= duration + 1) ? { from, to } : null;
}

/** A take with its slots and any stretch removed, so a retry never stacks a second one. */
export const takeWithoutStretch = (take) => String(take ?? "").replace(/<[^>]*>/g, " ").replace(new RegExp(RANGE, "gi"), " ")
  .replace(/(?:[\s,;]*\b(?:from|to)\b)+[\s,;.]*$/i, "").replace(/\s+/g, " ").trim().replace(/[\s,;:]+$/, "");

/** True when a take names one of structure, pacing, type, transitions or sound and has a few words. */
export const takeSaysWhat = (take) => /\b(?:structure|pacing|type|typography|transitions?|sound)\b/i.test(take) && String(take).trim().split(/\s+/).length >= 3;

/** Search results best first, at most `wanted`. */
export function rankResults(results, wanted = results.length) {
  const group = (result) => (/\bai\b/.test(result.doubt ?? "") ? 2 : result.doubt ? 1 : 0);
  const score = (result, place) => Math.log10((result.views ?? FEW_VIEWS) + 1) + (result.verified ? 1 : 0) - 0.15 * place;
  const order = (items) => items.sort((a, b) => a.group - b.group || b.score - a.score);
  const ranked = order(results.map((result, place) => ({ result, group: group(result), score: score(result, place) })));
  const shown = new Map();
  for (const item of ranked) {
    const key = item.result.channel || item.result.id;
    shown.set(key, (shown.get(key) ?? 0) + 1);
    if (shown.get(key) > PER_CHANNEL) item.group += 3;
  }
  return order(ranked).slice(0, Math.max(0, wanted)).map((item) => item.result);
}

export const FAR_LONGER = 10;
export const LONG_ENOUGH = 90;
const SONG_UPLOAD = /\b(?:official audio|full album)\b/i;
const EDIT_WORD = /\b(?:edits?|amv|fmv|montage|trailer|tribute|fan ?made|clips?|scenes?|shorts?|reel|moments|twixtor|transitions?)\b/i;

/** Why a search result is dropped before it is shown, or null when it stays. */
export function dropReason(result, { seconds } = {}) {
  const limit = Number.isFinite(seconds) && seconds > 0 ? Math.max(LONG_ENOUGH, Math.round(FAR_LONGER * seconds)) : null;
  if (limit && result.duration > limit) return `over ${limit} s (the video is ${Math.round(seconds)} s)`;
  const title = String(result.title ?? "");
  if (EDIT_WORD.test(title)) return null;
  if (SONG_UPLOAD.test(title) || / - topic$/i.test(String(result.channel ?? ""))) return "song uploads";
  return null;
}

/** The results that stay, how many were dropped for each reason, and the dropped ones. */
export function dropNonEdits(results, { seconds } = {}) {
  const dropped = {};
  const items = [];
  const kept = results.filter((result) => {
    const reason = dropReason(result, { seconds });
    if (reason) { dropped[reason] = (dropped[reason] ?? 0) + 1; items.push({ id: result.id, title: String(result.title ?? ""), reason }); }
    return !reason;
  });
  return { kept, dropped, items };
}

/** Summary line of dropped results, or "" when none were dropped. */
export function droppedText(dropped = {}, items = []) {
  const entries = Object.entries(dropped).filter(([, count]) => count > 0).sort((a, b) => b[1] - a[1]);
  if (!entries.length) return "";
  const first = items.slice(0, 3).map((item) => `"${item.title.slice(0, 40)}" ${item.id}`).join(", ");
  return `Dropped ${entries.reduce((sum, [, count]) => sum + count, 0)}: ${entries.map(([reason, count]) => `${count} ${reason}`).join(", ")}.${first ? ` First: ${first}.` : ""}`;
}

const COMMON_WORDS = new Set(("the and for with from this that into your you are was were his her their its our not but all can has have had out one two new how why what who when where than then them they she him very more most "
  + "just over under about after before also only like make made video videos edit edits amv fmv official full part audio lyrics lyric feat").split(" "));
const titleWords = (text) => (String(text ?? "").normalize("NFKC").toLowerCase().match(/\p{L}[\p{L}\p{N}'’]*/gu) ?? []).filter((word) => !/['’]/.test(word));

/** Words that many of the shown titles share and the search itself does not have. */
export function sharedWords(results, query = "", dropped = []) {
  const titles = [...results, ...dropped];
  if (titles.length < 3) return [];
  const own = new Set(titleWords(query));
  const counts = new Map();
  for (const result of titles) {
    for (const word of new Set(titleWords(result.title))) {
      if (word.length >= 3 && !COMMON_WORDS.has(word) && !own.has(word)) counts.set(word, (counts.get(word) ?? 0) + 1);
    }
  }
  const need = Math.max(3, Math.ceil(titles.length / 3));
  return [...counts].filter(([, count]) => count >= need).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0, 4).map(([word, count]) => ({ word, count }));
}

/** One-line summary of sharedWords, or "". */
export function sharedLine(results, query = "", dropped = []) {
  const shared = sharedWords(results, query, dropped);
  if (!shared.length) return "";
  const words = shared.map(({ word, count }, index) => `"${word}" in ${count}${index ? "" : ` of ${results.length + dropped.length} titles`}`).join(", ");
  return `shared: ${words}. If one names something you could film: library {topic:"footage", search:"<that word>"}.`;
}

export const ORIGIN_QUERY_LENGTH = 40;
export const ORIGIN_MIN_TITLES = 6;
export const ORIGIN_SHARE = 0.4;
export const ORIGIN_VIEWED = 5;
export const ORIGIN_VIEWED_IN = 3;
export const ORIGIN_VIEWED_SHARE = 0.25;
export const ORIGIN_TOP = 3;
export const ORIGIN_MAX_WORDS = 4;
const UPLOAD_WORDS = new Set("vlog playlist compilation gameplay episode season dub sub hour slowed reverb remix version".split(" "));
export const stem = (word) => (word.length > 3 && word.endsWith("s") && !word.endsWith("ss") ? word.slice(0, -1) : word);

/** The subject words as a search, at most ORIGIN_QUERY_LENGTH characters, cut between words. */
export function originQuery(text) {
  const words = String(text ?? "").replace(/\s+/g, " ").trim();
  if (words.length <= ORIGIN_QUERY_LENGTH) return words;
  const cut = words.slice(0, ORIGIN_QUERY_LENGTH);
  return (cut.includes(" ") && words[ORIGIN_QUERY_LENGTH] !== " " ? cut.slice(0, cut.lastIndexOf(" ")) : cut).trim();
}

const KIND_WORDS = new Set("trailer clip clips short shorts promo reel reels montage teaser ad ads mmv tribute".split(" "));
export const ORIGIN_PHRASE_WORDS = 6;
const CLAUSE_END = /[.!?;:,]["'”’)\]]*$/;

/** The quote with the words beside it in the person's message as a second origin search, or "". */
export function originPhrase(quote, asks = []) {
  const subject = titleWords(quote);
  if (!subject.length || subject.length >= ORIGIN_PHRASE_WORDS) return "";
  const wordOf = (token) => token.normalize("NFKC").toLowerCase().replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, "").replace(/['’]s$/, "");
  const usable = (word) => /^\p{L}+$/u.test(word) && word.length >= 3 && !COMMON_WORDS.has(word) && !UPLOAD_WORDS.has(word) && !KIND_WORDS.has(word);
  for (const ask of asks) {
    const tokens = String(ask ?? "").split(/\r?\n/).flatMap((line) => {
      const parts = line.split(/\s+/).filter(Boolean);
      return parts.map((text, k) => ({ word: wordOf(text), end: k === parts.length - 1 || CLAUSE_END.test(text) }));
    });
    const at = tokens.findIndex((_, k) => subject.every((word, j) => tokens[k + j]?.word === word));
    if (at < 0) continue;
    const room = ORIGIN_PHRASE_WORDS - subject.length;
    const after = [];
    for (let k = at + subject.length; k < tokens.length && after.length < room && tokens[k - 1].end === false && usable(tokens[k].word); k++) {
      after.push(tokens[k].word);
      if (tokens[k].end) break;
    }
    const before = [];
    if (!after.length) {
      for (let k = at - 1; k >= 0 && before.length < room && !tokens[k].end && usable(tokens[k].word); k--) before.unshift(tokens[k].word);
    }
    const phrase = [...before, ...subject, ...after];
    return phrase.length > subject.length ? originQuery(phrase.join(" ")) : "";
  }
  return "";
}

/** What the results say the subject is known for: { words, top }. */
export function originOf(results, about, { ask = [] } = {}) {
  const quote = String(about?.quote ?? about?.text ?? "");
  const subject = new Set(titleWords(quote).filter((word) => word.length >= 3 && !COMMON_WORDS.has(word)).map(stem));
  const said = new Set([...subject, ...[about?.text, ...ask].flatMap((text) => titleWords(text).map(stem))]);
  const counts = (word) => word.length >= 3 && !COMMON_WORDS.has(word) && !EDIT_WORD.test(word) && !UPLOAD_WORDS.has(word) && !said.has(word);
  const rows = results.map((result) => {
    const stems = [...new Set(titleWords(result.title).map(stem))];
    return { result, stems, hits: stems.filter((word) => subject.has(word)).length };
  });
  const need = Math.min(2, subject.size);
  const core = need ? rows.filter((row) => row.hits >= need) : [];
  const coreWords = new Set(core.flatMap((row) => row.stems.filter(counts)));
  const relevant = [...core, ...rows.filter((row) => need && row.hits >= 1 && row.hits < need && row.stems.some((word) => coreWords.has(word)))];
  const viewed = [...relevant].sort((a, b) => (b.result.views ?? 0) - (a.result.views ?? 0));
  const top = viewed.slice(0, ORIGIN_TOP)
    .map(({ result }) => ({ id: result.id, title: String(result.title ?? ""), views: result.views ?? 0, seconds: result.duration }));
  if (relevant.length < ORIGIN_MIN_TITLES) return { words: [], top };
  const found = new Map();
  for (const row of relevant) {
    for (const word of new Set(titleWords(row.result.title))) {
      if (!counts(stem(word))) continue;
      const entry = found.get(stem(word)) ?? found.set(stem(word), { titles: new Set(), forms: new Map() }).get(stem(word));
      entry.titles.add(row);
      entry.forms.set(word, (entry.forms.get(word) ?? 0) + 1);
    }
  }
  const mostViewed = new Set(viewed.slice(0, ORIGIN_VIEWED));
  const words = [...found.values()].map(({ titles, forms }) => ({
    word: [...forms].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0][0], count: titles.size, of: relevant.length,
    viewed: [...titles].filter((row) => mostViewed.has(row)).length,
  })).filter(({ count, viewed: inViewed }) => count >= 3 && (count >= ORIGIN_SHARE * relevant.length
    || (count >= ORIGIN_VIEWED_SHARE * relevant.length && inViewed >= ORIGIN_VIEWED_IN)))
    .sort((a, b) => b.viewed - a.viewed || b.count - a.count || a.word.localeCompare(b.word)).slice(0, ORIGIN_MAX_WORDS)
    .map(({ word, count, of }) => ({ word, count, of }));
  return { words, top };
}

/** The numbers kino shows for a measured video, from its cut times and beats. */
export function measureNumbers({ cuts, beats, seconds, fps = 24, flashes = 0, steady = true }) {
  const length = Math.max(0, Number(seconds) || 0);
  const times = [...new Set((cuts ?? []).filter((time) => Number.isFinite(time) && time > 0 && time < length).map((time) => round(time, 3)))].sort((a, b) => a - b);
  const edges = [0, ...times, length];
  let longest = { seconds: 0, start: 0, index: 0 };
  for (let index = 0; index + 1 < edges.length; index += 1) {
    const span = edges[index + 1] - edges[index];
    if (span > longest.seconds + 1e-9) longest = { seconds: span, start: edges[index], index };
  }
  const shots = edges.length - 1;
  const where = shots === 1 ? "the whole clip" : longest.index === 0 ? "the start" : longest.index === shots - 1 ? "the end" : null;
  const beatList = Array.isArray(beats) ? beats.filter(Number.isFinite).sort((a, b) => a - b) : [];
  let onBeat = null;
  if (beatList.length) {
    let cursor = 0;
    onBeat = times.map((time) => {
      while (cursor + 1 < beatList.length && beatList[cursor + 1] <= time) cursor += 1;
      const near = Math.min(Math.abs(beatList[cursor] - time), Math.abs((beatList[cursor + 1] ?? Infinity) - time));
      return near <= ON_BEAT_SECONDS + 1e-9;
    });
  }
  const { median, medianBeats } = shotStats(times, length, steady ? beatSecondsOf(beatList) : null);
  return {
    seconds: round(length),
    shots,
    cuts: times,
    cutsPerSecond: length > 0 ? round(times.length / length) : 0,
    median,
    medianBeats,
    longest: { seconds: round(longest.seconds, 1), start: round(longest.start, 1), where },
    onBeat,
    onBeatCount: onBeat ? onBeat.filter(Boolean).length : null,
    beatFit: beatFit(times, beatList, { fps: fps > 0 ? fps : 24 }),
    flashes,
    fps: fps > 0 ? round(fps, 3) : 24,
  };
}

/** Sound effects: results a sounds search asks for, the longest kept, the bars kept. */
export const SOUND_SEARCH_COUNT = 12;
export const MAX_SOUND_SECONDS = 60;
export const SOUND_PEAKS = 64;
const SOUND_FLOOR_DB = -45;
const SOUND_WINDOW_SECONDS = 0.01;

/** The shape of a sound effect from its mono samples (the first MAX_SOUND_SECONDS). */
export function soundShape(samples, sampleRate) {
  const total = Math.min(samples.length, Math.round(MAX_SOUND_SECONDS * sampleRate));
  const window = Math.max(1, Math.round(SOUND_WINDOW_SECONDS * sampleRate));
  const levels = [];
  for (let from = 0; from < total; from += window) {
    let sum = 0;
    const to = Math.min(total, from + window);
    for (let index = from; index < to; index += 1) sum += samples[index] * samples[index];
    levels.push(Math.sqrt(sum / (to - from)));
  }
  const loudest = Math.max(0, ...levels);
  if (!(loudest > 1e-4)) throw new Error("The sound is silent.");
  const floor = Math.max(loudest * 10 ** (SOUND_FLOOR_DB / 20), 10 ** (-60 / 20));
  const first = levels.findIndex((level) => level >= floor);
  const last = levels.length - 1 - [...levels].reverse().findIndex((level) => level >= floor);
  const start = first * window, end = Math.min(total, (last + 1) * window);
  const bars = new Array(SOUND_PEAKS).fill(0);
  let peak = 0, peakIndex = start;
  for (let index = start; index < end; index += 1) {
    const value = Math.abs(samples[index]);
    const bar = Math.min(SOUND_PEAKS - 1, Math.floor(((index - start) / (end - start)) * SOUND_PEAKS));
    if (value > bars[bar]) bars[bar] = value;
    if (value > peak) { peak = value; peakIndex = index; }
  }
  return {
    peaks: bars.map((value) => round(peak > 0 ? value / peak : 0, 3)),
    peakAt: round((peakIndex - start) / sampleRate, 2),
    start: round(start / sampleRate, 2),
    end: round(end / sampleRate, 2),
    length: round((end - start) / sampleRate, 2),
    onsets: countOnsets(levels.slice(first, last + 1), loudest),
  };
}

/** Separate hits in a sound's 10 ms levels. */
export function countOnsets(levels, loudest) {
  let onsets = 0, quiet = 5;
  for (const level of levels) {
    if (level >= loudest * 0.5) { if (quiet >= 5) onsets += 1; quiet = 0; }
    else if (level < loudest * 0.25) quiet += 1;
  }
  return onsets;
}

export const LEND_MIN_FRAMES = 6;
const LEND_PART_SECONDS = 4;
const LEND_PARTS = 4;
const LEND_DRAWS = 8;

/** The indexes of the cuts a reference lends (borrow_rhythm, the "cuts (s)" line). */
export function lentCuts(numbers) {
  const fps = numbers.fps > 0 ? numbers.fps : numbers.beatFit?.fps > 0 ? numbers.beatFit.fps : 24;
  const shortest = LEND_MIN_FRAMES / fps - 1e-6;
  let last = 0;
  return (numbers.cuts ?? []).flatMap((time, index) => (time - last >= shortest ? ((last = time), [index]) : []));
}

/** What a reference lends (borrow_rhythm): its pace per section, never its arrangement. */
export function lentSections(numbers) {
  const seconds = numbers.seconds > 0 ? numbers.seconds : 0;
  const count = Math.max(1, Math.min(LEND_PARTS, Math.floor(seconds / LEND_PART_SECONDS)));
  const starts = [0, ...lentCuts(numbers).map((index) => numbers.cuts[index])];
  const parts = Array.from({ length: count }, (_, index) => ({ from: round((index * seconds) / count), to: round(((index + 1) * seconds) / count), shots: [] }));
  starts.forEach((start, index) => {
    const part = parts[Math.min(count - 1, Math.floor((start / seconds) * count))];
    part.shots.push(round((starts[index + 1] ?? seconds) - start, 3));
  });
  for (const part of parts) part.shots.sort((a, b) => a - b);
  return parts;
}

/** "lend: 0-5 s 3 shots median 2 s · ..." (the reference answer's line). */
export function lendLine(numbers) {
  const parts = lentSections(numbers).map((part) => `${part.from}-${part.to} s ${part.shots.length} shot${part.shots.length === 1 ? "" : "s"}${part.shots.length ? ` median ${part.shots[Math.floor(part.shots.length / 2)]} s` : ""}`);
  return `lend: pace per section (${parts.join(" · ")}); avoid: its shot lengths in order (reference_closeness warns at 6 in a row)`;
}

function seeded(seed) {
  let state = (Math.floor(Math.abs(seed)) % 2147483646) + 1;
  return () => (state = (state * 48271) % 2147483647) / 2147483647;
}

function drawLentCuts(random, { at, span, scale, shortest, parts, edges, inner }) {
  const times = [];
  let time = at;
  for (let index = 0; index + 1 < edges.length; index += 1) {
    const end = edges[index + 1];
    const middle = (edges[index] + end) / 2 - at;
    const place = Math.min(parts.length - 1, Math.max(0, Math.floor((middle / Math.max(span, 1e-6)) * parts.length)));
    const part = [...parts].sort((a, b) => (a.shots.length ? 0 : 1) - (b.shots.length ? 0 : 1) || Math.abs(parts.indexOf(a) - place) - Math.abs(parts.indexOf(b) - place))[0];
    const lengths = part.shots.map((shot) => shot * scale);
    if (!lengths.length) continue;
    let bag = [];
    while (time + shortest < end) {
      if (!bag.length) {
        bag = [...lengths];
        for (let last = bag.length - 1; last > 0; last -= 1) {
          const pick = Math.floor(random() * (last + 1));
          [bag[last], bag[pick]] = [bag[pick], bag[last]];
        }
      }
      const pick = bag.findLastIndex((shot) => time + shot <= end - shortest);
      if (pick < 0) break;
      const next = time + bag.splice(pick, 1)[0];
      times.push(round(next, 3));
      time = next;
    }
    if (inner.length && index + 1 < edges.length - 1) { times.push(round(end, 3)); time = end; }
  }
  return times;
}

/** Cue marks from a reference's section statistics (lentSections). */
export function rhythmCues(numbers, { length, fit = null, at = 0, seams = [] } = {}) {
  const seconds = numbers.seconds > 0 ? numbers.seconds : 0;
  const scale = fit && seconds > 0 ? fit / seconds : 1;
  const span = seconds * scale;
  const parts = lentSections(numbers);
  const fps = numbers.fps > 0 ? numbers.fps : 24;
  const shortest = (LEND_MIN_FRAMES / fps) * scale - 1e-6;
  const inner = [...new Set(seams.filter((time) => time > at + shortest && time < at + span - shortest).map((time) => round(time, 3)))].sort((a, b) => a - b);
  const edges = inner.length ? [at, ...inner, at + span] : parts.map((part) => at + part.from * scale).concat(at + span);
  const random = seeded(Math.round(seconds * 1000) + (numbers.cuts?.length ?? 0) * 7919);
  const refCuts = lentCuts(numbers).map((index) => numbers.cuts[index]);
  const copies = (times) => refCuts.length > COPY_RUN && [24, 30, 60].some((rate) => copiedRun(times, refCuts, { tolerance: 1 / rate + 0.01 }));
  const plan = { at, span, scale, shortest, parts, edges, inner };
  let times = drawLentCuts(random, plan);
  for (let tries = 1; tries < LEND_DRAWS && copies(times); tries += 1) times = drawLentCuts(random, plan);
  const unique = [...new Set(times)];
  const kept = unique.filter((value) => value >= 0 && (!(length > 0) || value < length));
  return { cues: kept.map((value, index) => ({ name: `rhythm-${index + 1}`, time: value, kind: "marker" })), dropped: unique.length - kept.length, scale: round(scale, 3) };
}

/** Ideas an agent may propose from one reference, and the limits of their words. */
export const MAX_IDEAS = 6;
export const MAX_SKIPPED = 4;
export const IDEA_LIMITS = { title: 60, what: 160, why: 160, use: 160, skipWhy: 120, tag: 24, note: 300 };

/** An agent's ideas from one measured reference, checked and tidied: {take, skip}. */
export function cleanIdeas(input, duration) {
  const text = (value, limit, what) => {
    const words = String(value ?? "").replace(/\s+/g, " ").trim();
    if (!words) throw new Error(`each idea needs ${what}`);
    if (words.length > limit) throw new Error(`${what} is at most ${limit} characters ("${words.slice(0, 40)}…" is ${words.length})`);
    return words;
  };
  const time = (value, what) => {
    const number = Number(value);
    if (!Number.isFinite(number) || number < 0 || number > duration + 0.5) throw new Error(`${what} is a time in the reference, 0 to ${Math.round(duration)} s (got ${JSON.stringify(value)})`);
    return round(Math.min(number, duration), 1);
  };
  const take = Array.isArray(input?.take) ? input.take : [];
  const skip = Array.isArray(input?.skip) ? input.skip : [];
  if (!take.length) throw new Error("take needs at least one idea: [{title, from, to?, what, why, use}]");
  if (take.length > MAX_IDEAS) throw new Error(`at most ${MAX_IDEAS} ideas (got ${take.length}): keep the strongest`);
  if (skip.length > MAX_SKIPPED) throw new Error(`at most ${MAX_SKIPPED} skipped (got ${skip.length})`);
  const ideas = take.map((idea) => {
    const from = time(idea?.from ?? idea?.at, "from");
    const to = idea?.to == null ? null : time(idea.to, "to");
    if (to != null && to < from) throw new Error(`to (${to}) comes before from (${from})`);
    const tags = (Array.isArray(idea?.tags) ? idea.tags : []).map((tag) => String(tag).trim()).filter(Boolean).slice(0, 4);
    for (const tag of tags) if (tag.length > IDEA_LIMITS.tag) throw new Error(`a tag is at most ${IDEA_LIMITS.tag} characters ("${tag}")`);
    let place = null;
    if (idea?.place != null) {
      const at = Number(idea.place.at), end = idea.place.to == null ? null : Number(idea.place.to);
      if (!Number.isFinite(at) || at < 0 || (end != null && (!Number.isFinite(end) || end < at))) throw new Error("place is {at, to?}: seconds in your video, to after at");
      place = { at: round(at, 1), ...(end != null ? { to: round(end, 1) } : {}) };
    }
    return {
      title: text(idea?.title, IDEA_LIMITS.title, "a title"), from, ...(to != null ? { to } : {}),
      what: text(idea?.what, IDEA_LIMITS.what, "what (what happens in the reference)"),
      why: text(idea?.why, IDEA_LIMITS.why, "why (why it is good)"),
      use: text(idea?.use, IDEA_LIMITS.use, "use (what it becomes in this video)"),
      ...(place ? { place } : {}), tags, on: true,
    };
  }).sort((a, b) => a.from - b.from).map((idea, index) => ({ n: index + 1, ...idea }));
  const skipped = skip.map((item, index) => ({ n: ideas.length + index + 1, title: text(item?.title, IDEA_LIMITS.title, "a title"), why: text(item?.why, IDEA_LIMITS.skipWhy, "why (why it is skipped)"), on: false }));
  return { take: ideas, skip: skipped };
}
