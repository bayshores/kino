// What a sound effect sounds like, in numbers: its length, attack and decay, brightness (spectral
// centroid and bandwidth), how pitched it is (tonality) and how choppy (envelope rises a second),
// measured from mono samples. classifyEffect names the kind of effect those numbers make (whoosh,
// impact, hit, click, glitch, riser, tone), and the automatic sound pass (place_sounds at:"all")
// picks by kind, keeps pitched tones out and matches a sound's brightness to the song at the hit.
import { fft } from "./beatDetection.js";

// Spectral frames of about 23 ms (512 samples at 22.05 kHz): short enough that a laser's fast pitch
// sweep stays in a few bins, so it reads as pitched.
const FRAME_SECONDS = 0.023;
// The envelope's window (5 ms): fine enough to time a click's attack.
const ENVELOPE_SECONDS = 0.005;
// A bin this many dB over the local average of the spectrum (its 25 neighbors' log mean) is a peak:
// a sine or a harmonic. Noise almost never gets there (well under 1% of its energy).
const PEAK_DB = 12;
const NEIGHBORS = 12;
// Tonality counts only the energy over this (Hz): a boom's sub thump is a low sine, and a key clash
// is heard in the notes above it.
const TONAL_FROM = 200;
// Tonality (the share of the energy in peaks) at or over this: a pitched sound (a laser, a beep, a
// chime). Builder's choice: the edit packs' airy whooshes measured 0.03 to 0.25 and their shutters
// 0.01 to 0.26 (.scratch/sfx-kit/STUDY.md), a laser's pitch sweep 0.98.
export const TONAL = 0.35;

const round = (value, places = 3) => Math.round(value * 10 ** places) / 10 ** places;

const CHOP_SECONDS = 0.02;

/** The sound's RMS envelope in `seconds` windows, in dB. */
function envelopeDb(samples, sampleRate, seconds = ENVELOPE_SECONDS) {
  const width = Math.max(1, Math.round(sampleRate * seconds));
  const out = [];
  for (let start = 0; start < samples.length; start += width) {
    let sum = 0;
    const end = Math.min(samples.length, start + width);
    for (let i = start; i < end; i += 1) sum += samples[i] * samples[i];
    out.push(10 * Math.log10(sum / Math.max(1, end - start) + 1e-12));
  }
  return { db: out, width };
}

/**
 * {seconds, attack, decay, peakShare, chop, centroid, bandwidth, tonality, low, pitch?, peakDb}
 * of one sound: seconds from the first to the last 5 ms window within 40 dB of the loudest; attack
 * from the first window within 20 dB of the loudest to the loudest; decay from the loudest to the
 * last window within 20 dB of it; peakShare where the loudest window sits (0 start, 1 end); chop the
 * envelope's 9 dB rises a second; centroid and bandwidth (Hz), tonality (0 noise to 1 pure tone)
 * and low (the share of energy under 150 Hz) energy-weighted over the frames within 30 dB of the
 * loudest; pitch (Hz) the strongest peak of a tonal sound; fall the biggest drop of the strongest
 * frequency within 0.15 s in semitones (a laser sweeps 20 or more; 0 for noise). null for silence.
 */
export function soundFeatures(samples, sampleRate) {
  if (!samples?.length || !(sampleRate > 0)) return null;
  const { db, width } = envelopeDb(samples, sampleRate);
  let loudest = 0;
  db.forEach((value, index) => { if (value > db[loudest]) loudest = index; });
  const top = db[loudest];
  if (!(top > -90)) return null;
  const window = (index) => (index * width) / sampleRate;
  const first = db.findIndex((value) => value >= top - 40);
  const last = db.length - 1 - [...db].reverse().findIndex((value) => value >= top - 40);
  let rise = loudest;
  for (let i = first; i <= loudest; i += 1) if (db[i] >= top - 20) { rise = i; break; }
  let fall = loudest;
  for (let i = last; i >= loudest; i -= 1) if (db[i] >= top - 20) { fall = i; break; }
  // Chop: on a 20 ms envelope (a low sine ripples a 5 ms one: bass whooshes read 11 to 15 there, real
  // glitches 6 to 10 here), a rise of 9 dB over the lowest of the 4 windows (80 ms) before it, within
  // 25 dB of the top, at most one per 40 ms.
  const coarse = envelopeDb(samples, sampleRate, CHOP_SECONDS).db, coarseTop = Math.max(...coarse);
  let chops = 0, lastChop = -Infinity;
  for (let i = 4; i < coarse.length; i += 1) {
    const floor = Math.min(coarse[i - 1], coarse[i - 2], coarse[i - 3], coarse[i - 4]);
    if (coarse[i] - floor >= 9 && coarse[i] >= coarseTop - 25 && i - lastChop >= 2) { chops += 1; lastChop = i; }
  }
  const seconds = window(last - first + 1);
  let peak = 0;
  for (let i = 0; i < samples.length; i += 1) peak = Math.max(peak, Math.abs(samples[i]));

  // The spectrum, frame by frame over the sounding part.
  const FRAME = 2 ** Math.round(Math.log2(sampleRate * FRAME_SECONDS)), HOP = FRAME / 2;
  const half = FRAME / 2, binHz = sampleRate / FRAME;
  const hann = new Float64Array(FRAME);
  for (let i = 0; i < FRAME; i += 1) hann[i] = 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (FRAME - 1));
  const from = first * width, to = Math.min(samples.length, (last + 1) * width);
  let weight = 0, centroid = 0, spread = 0, tonal = 0, upper = 0, low = 0;
  const strongest = new Float64Array(half);
  const frames = [];
  for (let start = from - FRAME / 2; start < to - FRAME / 4 || frames.length === 0; start += HOP) {
    const re = new Float64Array(FRAME), im = new Float64Array(FRAME);
    for (let i = 0; i < FRAME; i += 1) { const at = start + i; re[i] = at >= 0 && at < samples.length ? samples[at] * hann[i] : 0; }
    fft(re, im);
    const power = new Float64Array(half);
    let energy = 0;
    for (let k = 1; k < half; k += 1) { power[k] = re[k] * re[k] + im[k] * im[k]; energy += power[k]; }
    frames.push({ power, energy, at: (start + FRAME / 2) / sampleRate });
    if (start > to) break;
  }
  const loudestFrame = Math.max(...frames.map((frame) => frame.energy));
  // The strongest frequency of each frame within 20 dB of the loudest, when it is a clear peak:
  // the path a pitch sweep (a laser) takes. {at, hz}
  const track = [];
  for (const { power, energy, at } of frames) {
    if (!(energy > 0) || 10 * Math.log10(energy / loudestFrame) < -30) continue;
    if (10 * Math.log10(energy / loudestFrame) >= -20) {
      const lowest = Math.max(1, Math.ceil(TONAL_FROM / binHz));
      let top = lowest;
      for (let k = lowest + 1; k < half; k += 1) if (power[k] > power[top]) top = k;
      if (top < half) {
        const a = Math.max(1, top - NEIGHBORS), b = Math.min(half - 1, top + NEIGHBORS);
        let meanLog = 0;
        for (let k = a; k <= b; k += 1) meanLog += Math.log10(power[k] + 1e-20);
        if (10 * (Math.log10(power[top] + 1e-20) - meanLog / (b - a + 1)) >= PEAK_DB) track.push({ at, hz: top * binHz });
      }
    }
    let sumF = 0;
    for (let k = 1; k < half; k += 1) sumF += k * binHz * power[k];
    const c = sumF / energy;
    let sumSpread = 0, lowEnergy = 0;
    for (let k = 1; k < half; k += 1) { sumSpread += (k * binHz - c) ** 2 * power[k]; if (k * binHz < 150) lowEnergy += power[k]; }
    // Peaks: bins PEAK_DB over the mean log power of their neighbors (prefix sums keep it linear).
    const logs = new Float64Array(half + 1);
    for (let k = 1; k < half; k += 1) logs[k + 1] = logs[k] + Math.log10(power[k] + 1e-20);
    let peakEnergy = 0, upperEnergy = 0;
    for (let k = Math.max(1, Math.ceil(TONAL_FROM / binHz)); k < half; k += 1) {
      upperEnergy += power[k];
      const a = Math.max(1, k - NEIGHBORS), b = Math.min(half - 1, k + NEIGHBORS);
      const meanLog = (logs[b + 1] - logs[a]) / (b - a + 1);
      if (10 * (Math.log10(power[k] + 1e-20) - meanLog) >= PEAK_DB) { peakEnergy += power[k]; strongest[k] += power[k]; }
    }
    weight += energy;
    centroid += c * energy;
    spread += Math.sqrt(sumSpread / energy) * energy;
    tonal += peakEnergy;
    upper += upperEnergy;
    low += lowEnergy;
  }
  if (!(weight > 0)) return null;
  const tonality = upper > 0 ? tonal / upper : 0;
  let pitchBin = 1;
  for (let k = 1; k < half; k += 1) if (strongest[k] > strongest[pitchBin]) pitchBin = k;
  return {
    seconds: round(seconds), attack: round(window(loudest - rise)), decay: round(window(fall - loudest)),
    peakShare: round((loudest - first) / Math.max(1, last - first), 2), chop: round(chops / Math.max(seconds, 0.05), 1),
    centroid: Math.round(centroid / weight), bandwidth: Math.round(spread / weight), tonality: round(tonality, 2), low: round(low / weight, 2),
    ...(tonality >= TONAL ? { pitch: Math.round(pitchBin * binHz) } : {}), fall: pitchFall(track), peakDb: round(20 * Math.log10(peak + 1e-12), 1),
  };
}

// The pitch fall that marks a laser: the strongest frequency drops this many semitones within
// FALL_SECONDS (the rejected trailer's 5 laser zaps measured -59, -28, -21 and -22 st in about 0.1 s,
// .scratch/ears/RESULTS.md; a song's own onsets rarely fall that far that fast).
export const LASER_FALL = 12;
export const FALL_SECONDS = 0.15;

/** The biggest drop of the strongest frequency within FALL_SECONDS, in whole semitones (0: none, or under 3 clear peaks). */
function pitchFall(track) {
  if (track.length < 3) return 0;
  let fall = 0;
  for (let i = 0; i < track.length; i += 1) {
    for (let j = i + 1; j < track.length && track[j].at - track[i].at <= FALL_SECONDS; j += 1) fall = Math.max(fall, 12 * Math.log2(track[i].hz / track[j].hz));
  }
  return Math.round(fall);
}

/** A tonal sound whose pitch falls LASER_FALL semitones or more within FALL_SECONDS: a laser zap's signature. */
export const isLaserSweep = (features) => !!features && features.tonality >= TONAL && features.fall >= LASER_FALL;

/**
 * The kind of effect `features` (soundFeatures) make: "tone" (pitched: a laser, beep or chime),
 * "riser" (builds to its loudest), "glitch" (choppy), "impact" (instant attack with low weight or a
 * long tail: a boom), "click" (instant and short and bright: a shutter, snap or click), "hit"
 * (instant, mid: a punch or snap), "whoosh" (rises and falls: air moving), or null (too short, or none).
 */
// The rules, tried on 86 cuts of 8 popular edit packs (.scratch/sfx-kit/STUDY.md): tonality counts
// only for a sound mostly over 150 Hz (a boom's sub harmonics read as notes), a boom may swell in
// over 0.6 s and ring 1.5 s or more, and a shutter (2 or 3 bright clicks in 0.5 s) is a click before
// it could read as a glitch.
export function classifyEffect(features) {
  if (!features || features.seconds < 0.03) return null;
  const { seconds, attack, decay, centroid, low, tonality, peakShare, chop } = features;
  if (low < 0.6 && tonality >= TONAL) return "tone";
  if (attack >= 0.5 && peakShare >= 0.6) return "riser";
  if (seconds <= 0.5 && attack <= 0.09 && centroid >= 2000) return "click";
  if (attack <= 0.03 && (low >= 0.3 || (centroid < 1200 && decay >= 0.2))) return "impact";
  if (low >= 0.8 && attack <= 0.6 && decay >= 1.5) return "impact";
  if (chop >= 6 && seconds >= 0.3 && seconds <= 2) return "glitch";
  if (attack <= 0.03) return seconds <= 0.4 && centroid >= 1500 ? "click" : "hit";
  if (attack >= 0.04 && seconds >= 0.15 && seconds <= 5) return "whoosh";
  return null;
}

// The effect kinds each visible action's kind takes in the automatic pass, best first, from the
// study (.scratch/sfx-kit/STUDY.md): on 54 white flashes in 5 tournament edits a low hit came 1.6
// times as often as at a random moment and a bright effect no more often than chance, and no pack
// or edit measured a zap, so a flash takes a boom or nothing. A glitch takes a glitch only (a key
// click stood in on the test project). A tone never: a pitched sound clashes with the song's key.
export const EDIT_KINDS = Object.freeze({
  whip: ["whoosh"], whoosh: ["whoosh"], glitch: ["glitch"], flash: ["impact"],
  impact: ["impact", "hit"], "text-hit": ["click", "hit"], click: ["click"],
});

// The move kinds whose sound matches the song's brightness at the hit. Not an impact or a flash: a
// boom's weight is under 150 Hz whatever the song (the kit's booms measure 52 to 79 Hz), and matching
// picked the kit's two bright "impacts" over its 17 booms on the test project.
export const MATCH_BRIGHTNESS = new Set(["whoosh", "whip", "glitch", "text-hit", "click"]);

/** How far apart two brightnesses are, in octaves (0 when either is unknown). */
export const octavesApart = (a, b) => (a > 0 && b > 0 ? Math.abs(Math.log2(a / b)) : 0);

/**
 * The spectral centroid (Hz) of `samples` every `step` seconds, each over the `span` seconds
 * around it (energy-weighted, silence 0): the song's brightness at any moment, from one decode.
 */
export function centroidTrack(samples, sampleRate, { step = 0.1, span = 0.5 } = {}) {
  const size = 1024, half = size / 2, binHz = sampleRate / size;
  const hann = new Float64Array(size);
  for (let i = 0; i < size; i += 1) hann[i] = 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (size - 1));
  const hop = Math.max(1, Math.round(sampleRate * step / 2));
  const frames = [];
  for (let start = 0; start + size <= samples.length; start += hop) {
    const re = new Float64Array(size), im = new Float64Array(size);
    for (let i = 0; i < size; i += 1) re[i] = samples[start + i] * hann[i];
    fft(re, im);
    let energy = 0, sum = 0;
    for (let k = 1; k < half; k += 1) { const p = re[k] * re[k] + im[k] * im[k]; energy += p; sum += k * binHz * p; }
    frames.push({ at: (start + size / 2) / sampleRate, energy, sum });
  }
  // Frames are in time order: two pointers keep the window's sums (linear in the song's length).
  const length = samples.length / sampleRate, track = [];
  let lo = 0, hi = 0, energy = 0, sum = 0;
  for (let n = 0; n * step <= length + 1e-9; n += 1) {
    const t = n * step;
    while (hi < frames.length && frames[hi].at <= t + span / 2) { energy += frames[hi].energy; sum += frames[hi].sum; hi += 1; }
    while (lo < hi && frames[lo].at < t - span / 2) { energy -= frames[lo].energy; sum -= frames[lo].sum; lo += 1; }
    track.push(energy > 1e-9 ? Math.round(sum / energy) : 0);
  }
  return { step, centroid: track };
}

// A use of a file already in the pass counts like this many octaves of brightness off (variety).
const USE_OCTAVES = 0.5;

/**
 * The sound for one hit from `candidates` (library sounds with fx, in offer order): the one whose
 * brightness is nearest the song's there (`near`, Hz; 0 leaves the offer order), each earlier use
 * (`uses`: id → count) counting USE_OCTAVES more, never `previous` (no file twice in a row) and
 * never one used `repeats` times. null when none is left.
 */
export function pickForHit(candidates, { near = 0, uses = new Map(), previous = null, repeats = 2 } = {}) {
  let best = null, bestScore = Infinity;
  candidates.forEach((sound, order) => {
    const used = uses.get(sound.id) ?? 0;
    if (sound.id === previous || used >= repeats) return;
    const score = octavesApart(sound.fx?.centroid, near) + USE_OCTAVES * used + order * 1e-6;
    if (score < bestScore) { best = sound; bestScore = score; }
  });
  return best;
}

/** The track's centroid at `at` seconds (0 when it has none there). */
export const centroidAt = (track, at) => (track?.centroid?.[Math.round(at / (track.step || 0.1))] ?? 0);

// ---- what a sound is, in words ---------------------------------------------------------------
// Each sound is described alone, ahead of time (scripts/hear-sounds.mjs: a local audio model names
// it, CLAP labels it, soundFeatures measures it), so the agent judges fit from words, with no model
// at edit time. A record is {words, use?, family, clap: [[label, score] x3], facts}.

export const SOUND_FAMILIES = Object.freeze(["whoosh", "impact", "riser", "hit", "glitch", "ui", "foley", "tonal", "game", "sci-fi", "cartoon", "voice", "other"]);
// A voice (a laugh, words, a scream, singing) is never an effect: its measured shape can read as a
// whoosh (the AMV pack's giggle did, and the automatic pass put it on a transition). The words a
// model named a sound with say so; VOICE_TERMS are the words a voice is found by in a search.
const VOICE = /\b(laugh\w*|giggl\w*|chuckl\w*|cackl\w*|speech|speak\w*|talk\w*|voices?|vocals?|sing|singing|singer|screams?|scream\w+|shout\w*|yell\w*|shriek\w*|cry|crying|cries|sob\w*|moan\w*|groan\w*|grunt\w*|gasp\w*|whisper\w*|choir|chant\w*)\b/i;
const VOICE_TERMS = [[/laugh|giggl|chuckl|cackl/i, "laugh"], [/scream|shout|yell|shriek/i, "scream"], [/speech|speak|talk|whisper/i, "speech"], [/sing|choir|chant|vocal/i, "singing"]];
/** Whether a sound's heard record ({words, family}) is a voice: its family, or a voice in the words a model named it with. */
export const isVoiceHeard = (heard) => !!heard && (heard.family === "voice" || VOICE.test(String(heard.words ?? "")));
/** The search words of a voice: "voice", what it was heard as, and its kind of voice ("voice giggling laugh"). */
export const voiceWords = (heard) => {
  const named = String(heard?.words ?? "").toLowerCase().trim();
  return [...new Set(["voice", ...named.split(/\s+/), ...VOICE_TERMS.filter(([pattern]) => pattern.test(named)).map(([, term]) => term)].filter(Boolean))].join(" ");
};
// Families that sound like a game, a film's spaceship or a cartoon: the automatic pass never picks
// them and a placed one gets a note (the owner, 2026-11-22: a laser on every flash "sounds like a
// fucking laser gun is shooting"), unless the brief or the song calls for them.
export const THEMED_FAMILIES = Object.freeze(["game", "sci-fi", "cartoon"]);
// Words that call for a game, sci-fi or cartoon sound.
const THEME_WORDS = Object.freeze({ game: /\b(games?|gaming|arcade|8-?bit|retro|pixel)\b/i, "sci-fi": /\b(sci-?fi|science fiction|lasers?|zaps?|space|futur\w*|cyber\w*|robots?|aliens?)\b/i, cartoon: /\b(cartoons?|toons?|silly|goofy|comedy|funny|meme)\b/i });
// A clause that says no ("no game sounds", "never lasers", "without zaps") up to its end.
const NO_CLAUSE = /\b(?:no|never|without|avoid|skip|nor|not|don'?t(?: use)?|do not(?: use)?)\b[^.;,\n]*/gi;

/**
 * The themed families (THEMED_FAMILIES) that words call for and that the person refused:
 * {asked, refused}. `said` is text that may ask (a brief line, the song's name); a clause that says
 * no in it asks for nothing. `never` is the brief's never line: every family named there is refused,
 * and a refused family is not asked, whatever else says it ("no game sounds" is not a game brief).
 */
export function themesCalledFor({ said = "", never = "" } = {}) {
  const refused = Object.keys(THEME_WORDS).filter((family) => THEME_WORDS[family].test(String(never)) || [...String(said).matchAll(NO_CLAUSE)].some((match) => THEME_WORDS[family].test(match[0])));
  const asking = String(said).replace(NO_CLAUSE, " ");
  const asked = Object.keys(THEME_WORDS).filter((family) => THEME_WORDS[family].test(asking) && !refused.includes(family));
  return { asked, refused };
}
/** The family a sound is: its heard record's, else a themed one its words name (a "click laser blast" is a laser), else the one its words point to. */
export function familyOfSound(sound) {
  if (sound?.heard?.family) return sound.heard.family;
  const text = `${sound?.id ?? ""} ${sound?.words ?? ""}`;
  const themed = FAMILY_WORDS.find(([family, pattern]) => THEMED_FAMILIES.includes(family) && pattern.test(text.toLowerCase()));
  return themed ? themed[0] : soundFamily({ words: text });
}

// CLAP's closed label list for one sound, each with the family it points to.
export const SOUND_LABELS = Object.freeze([
  ["whoosh", "whoosh"], ["swish", "whoosh"], ["cinematic impact", "impact"], ["boom", "impact"], ["explosion", "impact"],
  ["drum hit", "hit"], ["punch", "hit"], ["snap", "hit"], ["riser", "riser"], ["reverse swell", "riser"],
  ["glitch noise", "glitch"], ["digital stutter", "glitch"], ["UI click", "ui"], ["notification beep", "ui"],
  ["camera shutter", "foley"], ["footsteps", "foley"], ["door", "foley"], ["cloth rustle", "foley"], ["paper rustle", "foley"],
  ["glass clink", "foley"], ["keyboard typing", "foley"], ["water splash", "foley"],
  ["plucked string", "tonal"], ["bell chime", "tonal"], ["piano note", "tonal"],
  ["video game coin", "game"], ["video game UI beep", "game"], ["8-bit power up", "game"],
  ["laser zap", "sci-fi"], ["sci-fi computer blip", "sci-fi"], ["spaceship", "sci-fi"],
  ["cartoon boing", "cartoon"], ["slide whistle", "cartoon"], ["cartoon bonk", "cartoon"],
].map(Object.freeze));
export const labelPrompt = (label) => `the sound of a ${label}`;

// The words a model's name for a sound points to a family by (first column, a pattern).
const FAMILY_WORDS = [
  ["voice", VOICE],
  ["sci-fi", /laser|\bzap|\bpew\b|blaster|sci-?fi|spaceship|space\b|alien|robot|futuristic|phaser|lightsaber/],
  ["game", /video game|arcade|8-?bit|power-?up|\bcoin\b|chiptune|retro game/],
  ["cartoon", /cartoon|boing|slide whistle|bonk|squeak|comic|\bspring\b|honk|toy\b/],
  ["whoosh", /whoosh|swoosh|swish|\bair\b|\bwind\b|swipe|transition/],
  ["impact", /impact|boom|explosion|thud|bass drop|crash|slam|thump|rumble/],
  ["hit", /punch|\bhit\b|slap|snap|knock|drum|kick|stab|\bclap/],
  ["riser", /riser|rising|build-?up|swell|crescendo/],
  ["glitch", /glitch|stutter|static|distort|digital noise/],
  ["ui", /click|beep|notification|chime|\bui\b|interface|\btap\b|button|\bpop\b|\bping\b|\bding\b|\bbing\b|bleep|blip/],
  ["foley", /footstep|\bstep|door|cloth|fabric|paper|glass|water|splash|keyboard|typing|shutter|camera|rustle|crumple|zipper/],
  ["tonal", /piano|\bnote\b|bell|pluck|string|guitar|harp|\btone\b/],
];
// How many points each source gives its family: a model's name 2, CLAP's three labels 3, 1.5 and
// 0.75 (CLAP named a lone sound 6 of 6 in the bake-off, the model got a whoosh and a glitch wrong,
// .scratch/ears/RESULTS.md), a laser's pitch fall 3, the measured kind 1.
const CLAP_POINTS = [3, 1.5, 0.75];
// A label under this score says little (a 0.05 "video game coin" on a camera click): it counts for nothing.
const CLAP_MIN = 0.2;
const KIND_FAMILY = { whoosh: "whoosh", impact: "impact", hit: "hit", click: "ui", glitch: "glitch", riser: "riser", tone: "tonal" };

/**
 * One of SOUND_FAMILIES from what a sound was called (`words`), CLAP's top labels (`clap`: [[label,
 * score]]) and the measured `facts` ({fall, tonality, kind?}): the family with the most points,
 * "other" with none.
 */
export function soundFamily({ words = "", clap = [], facts = null } = {}) {
  const points = new Map();
  const add = (family, amount) => points.set(family, (points.get(family) ?? 0) + amount);
  const text = String(words).toLowerCase();
  for (const [family, pattern] of FAMILY_WORDS) if (pattern.test(text)) add(family, 2);
  clap.slice(0, 3).forEach(([label, score], rank) => { const family = SOUND_LABELS.find(([name]) => name === label)?.[1]; if (family && score >= CLAP_MIN) add(family, CLAP_POINTS[rank]); });
  if (isLaserSweep(facts)) add("sci-fi", Math.min(3, facts.fall / 8));
  if (KIND_FAMILY[facts?.kind]) add(KIND_FAMILY[facts.kind], 1);
  const best = [...points].sort((a, b) => b[1] - a[1] || SOUND_FAMILIES.indexOf(a[0]) - SOUND_FAMILIES.indexOf(b[0]))[0];
  return best ? best[0] : "other";
}

/** A model's one-line answer as {words, use}: the name before the first sentence break or "usually ...", then what it is used for. */
export function nameAndUse(answer) {
  let text = String(answer ?? "").replace(/[*_`#]/g, "").replace(/\s+/g, " ").trim();
  // "Sound: Laser blast. Use: Sci-fi weapon effects." (the model sometimes labels its two parts)
  const labelled = text.match(/^(?:sound(?: effect)?|name)\s*:\s*(.*?)[.\s]*\buse(?:d for|s)?\s*:\s*(.*)$/i);
  const clip = (value, size) => value.replace(/[\s,.;:]+$/, "").slice(0, size).trim();
  if (labelled) return { words: clip(labelled[1].replace(/^["']|["']$/g, ""), 60), use: clip(labelled[2], 90) };
  text = text.replace(/^(?:sound(?: effect)?|name)\s*:\s*/i, "");
  const cut = text.search(/[.;:]\s|\s[-–]\s|\s(?:often|usually|commonly|typically|is used|are used|used (?:in|for|as|to))\b/i);
  if (cut < 0) return { words: clip(text, 60), use: "" };
  return { words: clip(text.slice(0, cut), 60), use: clip(text.slice(cut).replace(/^[.;:\s-]+/, ""), 90) };
}

/** The facts a record keeps from soundFeatures: {seconds, tonality, centroid, fall}. */
export const factsOf = (features, kind = null) => (features ? { seconds: features.seconds, tonality: features.tonality, centroid: features.centroid, fall: features.fall ?? 0, ...(kind ? { kind } : {}) } : null);

/** A sound's record in a few words for the agent: "whoosh: airy swish, falls 3 st" (null without a record). */
export function heardText(heard) {
  if (!heard?.family) return null;
  const name = String(heard.words ?? "").trim().replace(/\s+/g, " ");
  const cut = name.length > 60 ? `${name.slice(0, 57).replace(/\s+\S*$/, "")}...` : name;
  const short = cut.toLowerCase() === heard.family ? "" : cut;
  const falls = heard.facts?.tonality >= TONAL && heard.facts?.fall >= 3 ? `falls ${heard.facts.fall} st` : "";
  return `${heard.family}${short || falls ? ": " : ""}${[short, falls].filter(Boolean).join(", ")}`;
}
