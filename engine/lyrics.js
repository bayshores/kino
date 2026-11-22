// The words a song sings (or a voice says) as lines, and add_captions {replace:"placeholders"}:
// those lines put on the text layers that hold a stand-in ("lyric line 1"), in the style and the
// time those layers already have. The words come from the transcript the agent service puts in
// (whisper, kept beside the file), so nothing is typed by hand and nothing is transcribed twice.
import { layoutText } from "./textLayout.js";
import { placeholdersIn } from "./placeholderText.js";
import { captionWordsFromSpeech, checkSpeechLayer, checkTranscript, speechWords } from "./speech.js";
import { round } from "./numbers.js";

const MAX_LINE_WORDS = 8;
const MAX_LINE_CHARACTERS = 44;
const MAX_LAYER_LINES = 2; // sung lines on one layer
const PAUSE = 0.7; // seconds of silence that end a line
const SMALLEST = 0.45; // a line is never set under this share of the layer's own size
const TEXT_ENDS = /[.?!]["')\]]*$/;

const fail = (message) => { throw new Error(`add_captions: ${message}`); };

// A line as it is put on screen: no closing period or comma (a lyric line is not a sentence).
// Whisper sometimes glues two sentences ("late.'Cause"): a space goes back after the full stop.
const tidy = (text) => text.replace(/([a-z][.?!])(?=['"“‘]?[A-Z])/g, "$1 ").replace(/\s+/g, " ").trim().replace(/[.,;:]+$/, "");

/**
 * Words ({text, start, end} in scene seconds) as lines, earliest first: a line ends at a sentence
 * end, a pause of 0.7 s, or at 8 words or 44 characters. {text, start, end}.
 */
export function sungLines(words) {
  const lines = [];
  let line = null;
  const close = () => { if (line) lines.push({ text: tidy(line.words.join(" ")), start: line.start, end: line.end }); line = null; };
  for (const word of words) {
    const joined = line ? `${line.words.join(" ")} ${word.text}` : word.text;
    if (line && (word.start - line.end > PAUSE || line.words.length >= MAX_LINE_WORDS || joined.length > MAX_LINE_CHARACTERS)) close();
    line ??= { words: [], start: word.start, end: word.end };
    line.words.push(word.text);
    line.end = Math.max(line.end, word.end);
    if (TEXT_ENDS.test(word.text)) close();
  }
  close();
  return lines.filter((entry) => entry.text);
}

const COLLAPSE_RUN = 7; // words looked at together
const COLLAPSE_MEDIAN = 0.1; // a run whose middle word lasts under this is not timed (whisper piles lost words up)
const LOOP_WORDS = 6; // a stretch of this many words that already came earlier word for word is a whisper loop
const TIMED = 0.2; // a word this long was timed by whisper
const SPREAD_STEP = 0.35; // seconds a sung word is given when kino has to spread them
const sameWord = (text) => text.toLowerCase().replace(/[^a-z0-9']/g, "");

/**
 * Whisper on sung audio piles words it lost into a few hundredths of a second, and sometimes loops
 * a chorus it heard before. This repairs the transcript (file seconds) before any line is made:
 * in a run of words with collapsed times, a stretch of 6+ words that came earlier word for word is
 * dropped, and the other words are spread at 0.35 s a word, ending where the run ended. Returns
 * {words, looped, spread}; the transcript's own words are not changed.
 */
export function repairSungWords(words) {
  const flagged = new Array(words.length).fill(false);
  for (let at = 0; at + COLLAPSE_RUN <= words.length; at++) {
    const lasts = words.slice(at, at + COLLAPSE_RUN).map((word) => word.end - word.start).sort((a, b) => a - b);
    if (lasts[Math.floor(COLLAPSE_RUN / 2)] < COLLAPSE_MEDIAN) for (let k = at; k < at + COLLAPSE_RUN; k++) flagged[k] = true;
  }
  const tokens = words.map((word) => sameWord(word.text));
  const earlier = (at) => {
    const wanted = tokens.slice(at, at + LOOP_WORDS).join(" ");
    for (let from = 0; from + LOOP_WORDS <= at; from++) if (tokens.slice(from, from + LOOP_WORDS).join(" ") === wanted) return true;
    return false;
  };
  const repaired = [];
  let looped = 0;
  let spread = 0;
  for (let at = 0; at < words.length;) {
    if (!flagged[at]) { repaired.push(words[at]); at++; continue; }
    let end = at;
    while (end < words.length && flagged[end]) end++;
    // A word that lasts as a sung word should, at either edge of the run, was timed and is kept as it is.
    const after = [];
    while (end - at > 1 && words[end - 1].end - words[end - 1].start >= TIMED) after.unshift(words[--end]);
    while (end - at > 1 && words[at].end - words[at].start >= TIMED) repaired.push(words[at++]);
    const loop = new Array(end - at).fill(false);
    for (let k = at; k + LOOP_WORDS <= end; k++) if (earlier(k)) for (let j = k; j < k + LOOP_WORDS; j++) loop[j - at] = true;
    const kept = words.slice(at, end).filter((_, index) => !loop[index]);
    looped += end - at - kept.length;
    const start = words[at].start;
    const finish = words[end - 1].end;
    const step = Math.min(SPREAD_STEP, (finish - start) / Math.max(kept.length, 1));
    kept.forEach((word, index) => {
      const first = finish - (kept.length - index) * step;
      repaired.push({ ...word, start: first, end: first + step, cut: first });
    });
    spread += kept.length;
    repaired.push(...after);
    at = end + after.length;
  }
  return { words: repaired, looped, spread };
}

// The seconds a text layer is on screen: from its Show to its Hide (the scene's ends when it has none).
function windowOf(layer, scene) {
  const shows = (layer.animations ?? []).filter((item) => item.kind === "show").map((item) => item.start);
  const hides = (layer.animations ?? []).filter((item) => item.kind === "hide").map((item) => item.start);
  return { start: shows.length ? Math.min(...shows) : 0, end: hides.length ? Math.max(...hides) : scene.duration };
}

// `text` set on `layer`, the size taken down (never under SMALLEST of its own) until it fits the box.
function fitted(layer, text, fonts) {
  let size = layer.fontSize;
  for (;;) {
    const natural = layoutText({ ...layer, text, fontSize: size }, fonts);
    if (natural.naturalHeight <= layer.height + 1 || size <= layer.fontSize * SMALLEST + 0.01) return { size, fits: natural.naturalHeight <= layer.height + 1 };
    size = Math.max(layer.fontSize * SMALLEST, Math.floor(size * 0.92));
  }
}

/**
 * add_captions {sceneId, speechId, replace:"placeholders", from?, to?}: each text layer in the scene
 * that holds a stand-in gets the lines sung or said by the sound layer `speechId` between `from`
 * and `to` (scene seconds; by default the stretch the stand-ins are on screen). A layer takes the
 * lines that start while it is shown (the line sung at that moment when none starts), the box and
 * style it had, and a size that fits. Returns the report.
 */
export function applyPlaceholderLyrics(document, operation, { fonts } = {}) {
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  if (operation.replace !== "placeholders") fail('replace must be "placeholders".');
  if (operation.speechId === undefined) fail("replace needs the sound that has the words: song (its layer) or speech.");
  for (const key of ["text", "words", "layerId", "file"]) if (operation[key] !== undefined) fail(`replace takes the words from the sound's transcript; leave out ${key}.`);
  const texts = scene.layers.filter((layer) => layer.type === "text" && layer.enabled !== false);
  const standIns = placeholdersIn(texts.map((layer) => ({ id: layer.id, text: layer.text })));
  if (!standIns.length) fail("no text layer in this scene holds a stand-in (lyric line 1, caption 2, lorem ipsum, your title); drop replace to add the words as new caption layers.");
  const layers = standIns.map((entry) => texts.find((layer) => layer.id === entry.id)).map((layer) => ({ layer, ...windowOf(layer, scene) }))
    .sort((a, b) => a.start - b.start || a.end - b.end);
  const pieces = checkSpeechLayer(scene, scene.layers.find((item) => item.id === operation.speechId), "add_captions");
  const transcript = checkTranscript(operation.transcript, "add_captions");
  const repair = repairSungWords(transcript.words);
  const heard = captionWordsFromSpeech(speechWords(scene, pieces, { ...transcript, words: repair.words }), {});
  const from = operation.from ?? Math.min(...layers.map((entry) => entry.start));
  const to = operation.to ?? Math.max(...layers.map((entry) => entry.end));
  for (const [key, value] of [["from", from], ["to", to]]) if (typeof value !== "number" || !Number.isFinite(value) || value < 0) fail(`${key} must be a number of seconds, 0 or more.`);
  const inside = heard.words.filter((word) => word.start >= from - 1e-6 && word.start < to - 1e-6);
  const lines = sungLines(inside);
  if (!lines.length) fail(`"${pieces[0].name}" has no sung or spoken words between ${round(from)} s and ${round(to)} s of this scene.`);
  const overlap = (entry, line) => Math.max(0, Math.min(entry.end, line.end) - Math.max(entry.start, line.start));
  const replaced = [];
  const unfilled = [];
  const used = new Set();
  let trimmed = 0;
  for (const entry of layers) {
    // Only the words sung while the layer is shown. A window with none takes the phrase sung over it (most seconds), else the layer is left.
    let mine = inside.filter((word) => !used.has(word) && word.start >= entry.start - 1e-6 && word.start < entry.end - 1e-6);
    if (!mine.length) {
      const best = lines.filter((line) => !inside.some((word) => used.has(word) && word.start >= line.start - 1e-6 && word.start <= line.end))
        .sort((a, b) => overlap(entry, b) - overlap(entry, a))[0];
      if (best && overlap(entry, best) > 0) mine = inside.filter((word) => !used.has(word) && word.start >= best.start - 1e-6 && word.start <= best.end + 1e-6);
    }
    // At most 2 sung lines; then words leave from the end until the text fits the box at its smallest size.
    const lastLine = sungLines(mine).slice(0, MAX_LAYER_LINES).at(-1);
    let take = lastLine ? mine.filter((word) => word.start <= lastLine.end + 1e-6) : [];
    trimmed += mine.length - take.length;
    const linesOf = (list) => sungLines(list).slice(0, MAX_LAYER_LINES).map((line) => line.text).join("\n");
    while (take.length > 1 && !fitted(entry.layer, linesOf(take), fonts).fits) { take = take.slice(0, -1); trimmed++; }
    if (!take.length) { unfilled.push(entry.layer.id); continue; }
    for (const word of take) used.add(word);
    const text = linesOf(take);
    const before = entry.layer.text;
    const { size } = fitted(entry.layer, text, fonts);
    entry.layer.text = text;
    if (size !== entry.layer.fontSize) entry.layer.fontSize = size;
    const made = sungLines(take).slice(0, MAX_LAYER_LINES);
    replaced.push({ layer: entry.layer.id, was: before, text, shown: `${round(entry.start)}-${round(entry.end)} s`, sung: `${round(made[0].start)}-${round(made.at(-1).end)} s` });
  }
  const outside = inside.length - used.size - trimmed;
  return {
    replaced: replaced.length,
    layers: replaced,
    ...(unfilled.length ? { unfilled: `${unfilled.length} stand-in${unfilled.length === 1 ? " has" : "s have"} no sung word while shown (${unfilled.join(", ")}): delete_layer, or write the words with update_layer` } : {}),
    source: pieces[0].name,
    from: round(from),
    to: round(to),
    lines: lines.length,
    ...(repair.looped || repair.spread ? { repaired: `whisper piled words into a few hundredths of a second: ${repair.looped} looped words dropped (a chorus heard twice), ${repair.spread} spread at ${SPREAD_STEP} s a word` } : {}),
    ...(outside > 0 || trimmed > 0 ? { notShown: `${outside + trimmed} sung words fall where no stand-in shows or do not fit its 2 lines` } : {}),
    ...(heard.left ? { leftOut: `${heard.left} filler or unclear` } : {}),
  };
}
