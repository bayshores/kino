// The Move Bank: moves human editors made in studied edits (assets/move-bank.json), each traced to
// its video and second, plus the moves the person labeled in their own saved references. A cue
// (the song's section, where it falls on the beat, what the footage does) gets the nearest moves
// that differ from each other and from the moves this edit already uses: the agent adapts what an
// editor did at a moment like this one instead of kino's defaults. Facts and offers, never a gate.
//
// A record: { id, ref, at, len?, section, beat, event, sound, kino:[names], what, own? }
//   section  intro | build | drop | break | outro (the song section it sits in)
//   beat     downbeat | bar | phrase | stop | word | free (free: on action, not on the grid)
//   event    action | impact | look | reveal | text | light | shape | line | still
//   sound    hit | riser | gap | silence | word | bed
//   kino     the kino names that build it (techniques, moves, effects, made cards)
// Plain data in and out; backend/move-bank.mjs reads the file once.
import { PLAIN_TAGS } from "./techniques.js";

export const BANK_SECTIONS = Object.freeze(["intro", "build", "drop", "break", "outro"]);
export const BANK_BEATS = Object.freeze(["downbeat", "bar", "phrase", "stop", "word", "free"]);
export const BANK_EVENTS = Object.freeze(["action", "impact", "look", "reveal", "text", "light", "shape", "line", "still"]);
export const BANK_SOUNDS = Object.freeze(["hit", "riser", "gap", "silence", "word", "bed"]);

// kino's song shape (backend/song-shape.mjs) names sections and seams; each read as a bank section.
const SECTION_OF = Object.freeze({ open: "intro", intro: "intro", build: "build", drop: "drop", break: "break", outro: "outro",
  dropout: "break", return: "drop", "vocal-in": "drop", switch: "drop", verse: "drop", chorus: "drop" });
// A neighbor section counts a little: a build move can serve an intro's last bars.
const NEAR = Object.freeze({ intro: ["build"], build: ["intro", "drop"], drop: ["build"], break: ["outro", "build"], outro: ["break"] });
// Plain words an agent may write for a vocabulary word.
const WORDS = Object.freeze({
  beat: "downbeat", "on the beat": "downbeat", "bar start": "bar", phrase: "phrase", silence: "silence", stop: "stop", gap: "gap", word: "word", lyric: "word",
  cut: "action", motion: "action", hit: "hit", punch: "impact", face: "look", eyes: "look", title: "text", type: "text", light: "light", glow: "light", calm: "still",
  riser: "riser", swell: "riser", quiet: "still", said: "line", dialogue: "line",
});
const WEIGHT = { section: 3, near: 1, beat: 2, event: 2, sound: 1, own: 1 };
// The least score a pick needs: a section match, or the event with something else.
const LEAST = 2;
export const PICKS = 3;

/** The bank file's data as an index: { refs, moves, bySection }. Unknown sections fall under "". */
export function bankIndex(data, own = []) {
  const moves = [...(data?.moves ?? []), ...own];
  const bySection = new Map();
  for (const move of moves) {
    const key = move.section ?? "";
    if (!bySection.has(key)) bySection.set(key, []);
    bySection.get(key).push(move);
  }
  return { refs: data?.refs ?? {}, moves, bySection };
}

/** A song cue's kind ("drop", "open", "vocal-in", "payoff (shot 3)") as a bank section, or null. */
export const bankSection = (kind) => SECTION_OF[String(kind ?? "").toLowerCase().replace(/ \(.*$/, "").trim()] ?? null;

/** A cue from free words ("drop downbeat impact"): { section, beat, event, sound }, each or null. */
export function cueOfWords(text) {
  const words = String(text ?? "").toLowerCase().replace(/[^a-z0-9-]+/g, " ").trim().split(/\s+/).filter(Boolean);
  const cue = { section: null, beat: null, event: null, sound: null };
  const take = (word) => {
    if (!cue.section && bankSection(word)) cue.section = bankSection(word);
    else if (!cue.beat && BANK_BEATS.includes(word)) cue.beat = word;
    else if (!cue.event && BANK_EVENTS.includes(word)) cue.event = word;
    else if (!cue.sound && BANK_SOUNDS.includes(word)) cue.sound = word;
    else return false;
    return true;
  };
  for (const word of words) if (!take(word) && WORDS[word]) take(WORDS[word]);
  return cue;
}

function scoreOf(move, cue) {
  let score = 0;
  if (cue.section && move.section === cue.section) score += WEIGHT.section;
  else if (cue.section && (NEAR[cue.section] ?? []).includes(move.section)) score += WEIGHT.near;
  if (cue.beat && move.beat === cue.beat) score += WEIGHT.beat;
  if (cue.event && move.event === cue.event) score += WEIGHT.event;
  if (cue.sound && move.sound === cue.sound) score += WEIGHT.sound;
  if (move.own && score > 0) score += WEIGHT.own;
  return score;
}

/**
 * The nearest moves for a cue ({section, beat, event, sound}; any may be null), at most `count`:
 * none whose main name (kino[0]) this edit already uses (`used`), no two with the same main name,
 * and from different makers while there are enough (3+ makers keeps it from copying one).
 * Reads only the cue's section and its neighbors when a section is given.
 */
export function nearestMoves(bank, cue, { used = [], count = PICKS } = {}) {
  const usedSet = new Set(used);
  const pool = cue.section ? [cue.section, ...(NEAR[cue.section] ?? []), ""].flatMap((key) => bank.bySection.get(key) ?? []) : bank.moves;
  const ranked = pool.map((move) => ({ move, score: scoreOf(move, cue) }))
    .filter((entry) => entry.score >= LEAST && !usedSet.has(entry.move.kino?.[0]))
    .sort((a, b) => b.score - a.score || a.move.id.localeCompare(b.move.id));
  const picks = [];
  const maker = (move) => bank.refs[move.ref]?.maker ?? move.ref;
  // First pass: a new main name and a new maker each; second: a new main name only.
  for (const strict of [true, false]) {
    for (const { move } of ranked) {
      if (picks.length >= count) break;
      if (picks.includes(move) || picks.some((pick) => pick.kino[0] === move.kino[0])) continue;
      if (strict && picks.some((pick) => maker(pick) === maker(move))) continue;
      picks.push(move);
    }
  }
  return picks;
}

/**
 * What an edit already uses, as the names picks stay away from: the scene's made names (moves,
 * effects, cut-outs: deck.js madeNamesIn) and the techniques check found ({tag: count}, its
 * transitions among them: fade-black, dissolve, blur-through). Plain techniques (a cut, a hold) are
 * in every edit and never count, as in the deck's own record of use.
 */
export function usedNames(made = [], techniques = {}) {
  const found = Object.keys(techniques ?? {}).filter((tag) => techniques[tag] > 0 && !PLAIN_TAGS.includes(tag));
  return [...new Set([...(made ?? []), ...found])];
}

const at = (value) => Math.round(Number(value) * 100) / 100;
/** Where a move came from: "from yt:8SPgHYG6VLM @12.25". */
export const moveSource = (move) => `from ${move.ref} @${at(move.at)}`;

/** One move in a line: names, what the editor did, its source and maker. */
export function bankMoveText(move, refs = {}) {
  const maker = refs[move.ref]?.maker;
  return `${move.kino.join(" + ")}: ${move.what} (${moveSource(move)}${maker ? `, ${maker}` : ""}${move.own ? ", your label" : ""})`;
}

/** The cue in words: "drop, downbeat, impact". */
export const cueWords = (cue) => [cue.section, cue.beat, cue.event, cue.sound].filter(Boolean).join(", ");

/** A cue's picks in one line for a look or a check: "human moves for the drop at 12.4 s: a · b · c". */
export function bankCueLine(label, picks, refs = {}) {
  if (!picks.length) return "";
  return `human moves for ${label}: ${picks.map((move) => bankMoveText(move, refs)).join(" · ")}`;
}
