// Music mixing, shared-bed leveling, volume shifts, and receipt updates for keep_line.
// Split out of engine/keepLine.js so keepLine.js stays focused on line matching, silencing, and subtitles.
import { mediaPlaybackRange, mediaSoundTime } from "./playback.js";
import { applyDuckAudio, DIP_FLOOR, DUCK_FADES, DUCK_NAMES, earlierDips, JOIN_MAX_GAP, LOUD_LUFS, RAMP_MIN, withoutDips } from "./audioDucking.js";
import { volumeAt } from "./animation.js";
import { FIT_NAMES } from "./fitMusic.js";
import { audibleRanges } from "./videoSound.js";
import { energyMean, GAIN_STAGE_MAX_DB, heardLoudness, liftCap, lineOverMusic, lineWays, loudestHeard, loudnessOver, MAX_LEVEL_DB, noiseUnder, sectionCues, VOICE_TARGET_LUFS, waysText, LINE_OVER_BED } from "./mixLevels.js";
import { churnRun } from "./quality/rules/sound.js";
import { barLines } from "./songBars.js";
import { round } from "./numbers.js";

// Hidden links on keep_line receipts so later keep_line calls in the same edit and the peak cap
// (backend/line-peak.mjs) rewrite earlier notes, dips, song factors, and way numbers in place.
const RETURN = Symbol("keep_line return");
const CHAIN = Symbol("keep_line dips");
const SONG = Symbol("keep_line song");
const LEVELS = Symbol("keep_line levels");

const DUCKED_AT = /ducked to [\d.]+ at [\d.]+-[\d.]+ s/;
const MIX_TAIL = /mix under the (line|sound) -?[\d.]+ vs -?[\d.]+ LUFS in the 2 s around \([+-]?[\d.]+ LU\)/;

export const db = (value) => 20 * Math.log10(Math.max(1e-6, value));
export const powerSum = (...values) => 10 * Math.log10(values.filter(Number.isFinite).reduce((sum, value) => sum + 10 ** (value / 10), 0));
export const signed = (value) => `${value >= 0 ? "+" : ""}${value}`;
const formatMixTail = (what, under, around, change) => `mix under the ${what} ${under} vs ${around} LUFS in the 2 s around (${signed(change)} LU)`;

// The song and its fit_music pieces, each with its Play range.
function songOf(scene, musicLayer) {
  const head = musicLayer.fitMusic ?? musicLayer.id;
  return scene.layers.filter((item) => item.id === head || item.fitMusic === head)
    .map((layer) => ({ layer, range: mediaPlaybackRange(layer, scene.duration) })).filter((piece) => piece.range);
}

// Each dip on `piece` as its Duck down and Duck up: [{down, up, start, end}] (end with the fade up).
function duckPairs(piece) {
  const marks = (piece.animations ?? []).filter((item) => item.name === DUCK_NAMES.down || item.name === DUCK_NAMES.up).sort((a, b) => a.start - b.start);
  const pairs = [];
  let open = null;
  for (const mark of marks) {
    if (mark.name === DUCK_NAMES.down) { if (open) pairs.push({ down: open, up: null, start: open.start, end: mark.start }); open = mark; }
    else { pairs.push({ down: open, up: mark, start: open ? open.start : 0, end: mark.start + mark.duration }); open = null; }
  }
  if (open) pairs.push({ down: open, up: null, start: open.start, end: Infinity });
  return pairs.map((pair) => ({ ...pair, level: pair.down?.to?.volume ?? pair.up?.from?.volume ?? 1 }));
}

// The dips that follow on from one another (each kept line its own level) around start..end on the
// song, as the receipt's `dips` text ("0.631 at 0.2-1.5 s · 0.562 at 1.5-3 s"); null for one dip alone.
function dipChain(scene, musicLayer, start, end) {
  const songHead = songOf(scene, musicLayer)[0]?.layer;
  const pairs = songHead ? duckPairs(songHead) : [];
  const at = pairs.findIndex((pair) => pair.start < end && pair.end > start);
  if (at < 0) return null;
  let first = at;
  let last = at;
  while (first > 0 && !pairs[first - 1].up && Math.abs(pairs[first - 1].end - pairs[first].start) < 0.01) first -= 1;
  while (last + 1 < pairs.length && !pairs[last].up && Math.abs(pairs[last].end - pairs[last + 1].start) < 0.01) last += 1;
  if (last === first) return null;
  return `${musicLayer.name} under the lines: ${pairs.slice(first, last + 1).map((pair) => `${round(pair.level)} at ${round(pair.start)}-${round(Math.min(pair.end, scene.duration))} s`).join(" · ")}`;
}

// The mix (LUFS, energy over 0.1 s steps) of the song as it plays and the line at `line.heard` over its stretch.
function mixOver(curve, pieces, line, from, to) {
  const totals = [];
  for (let time = from; time < to - 1e-9; time += 0.1) {
    let energy = 0;
    for (const { layer, range } of pieces) {
      const value = heardLoudness(curve, layer, range, time, time + 0.1);
      if (value !== null) energy += 10 ** (value / 10);
    }
    if (line && Number.isFinite(line.heard) && time + 0.05 >= line.start && time + 0.05 < line.end) energy += 10 ** (line.heard / 10);
    if (energy > 0) totals.push(10 * Math.log10(energy));
  }
  return totals.length ? round(energyMean(totals), 1) : null;
}

// A music-out line's notes once a shared dip holds the music at a bed under it: what said the music
// goes out says the bed instead (the too-quiet note keeps its measured shortfall).
function bedWording(notes, bed) {
  return notes.map((note) => note.replace("; music out under the line", `; the music at its bed (${bed}) under the line`)
    .replace(/, so the music goes out under it(;|$)/, `, so a dip cannot hold it: the music sits at a bed of ${bed} under it, shared with another line's dip$1`));
}

/**
 * Lines that share one music-out dip (a later line joined it): the music holds a low bed through the
 * dip instead of leaving silence between the lines. The bed puts the music LINE_OVER_BED LU under the
 * quietest line in it (measured), no deeper than DIP_FLOOR (-20 dB); unmeasured it is DIP_FLOOR, a
 * starting guess. `silent` (dropout:true given) keeps the music out and only reports the silence.
 * Returns {note, at, gap} or null when the line's dip holds no other line.
 */
function shareBed(scene, musicLayer, levels, start, end, own, silent, given, { bedLowest, sceneLines }) {
  const curve = levels?.[musicLayer.id];
  const pieces = songOf(scene, musicLayer);
  if (!pieces.length) return null;
  const head = pieces[0];
  // The music out under the line, or at its bed (one dip the lines share at one level).
  const pair = duckPairs(head.layer).find((item) => item.start < end && item.end > start && (item.level <= 0.001 || !silent));
  if (!pair) return null;
  const lines = sceneLines(scene, pieces.map((piece) => piece.layer)).filter((line) => line.start < pair.end && line.end > pair.start).sort((a, b) => a.start - b.start);
  const others = lines.filter((line) => !(own.includes(line.layer) && line.start < end + 0.01 && line.end > start - 0.01));
  if (!others.length) return null;
  // The widest stretch between two kept lines inside the dip.
  let gap = null;
  for (let index = 1; index < lines.length; index += 1) {
    const from = Math.max(...lines.slice(0, index).map((line) => line.end));
    if (lines[index].start - from > (gap ? gap.end - gap.start : 0)) gap = { start: round(from), end: round(lines[index].start) };
  }
  const bare = withoutDips(head.layer);
  const left = pair.down?.from?.volume ?? volumeAt(bare, pair.start);
  const spans = `${lines.map((line) => `${round(line.start, 1)}-${round(line.end, 1)}`).join(", ")} s`;
  if (silent) {
    return { gap, note: `the lines at ${spans} share one dip with the music out (dip:0)${gap ? `: no music in the ${round(gap.end - gap.start, 1)} s between them at ${gap.start}-${gap.end} s` : ""}; without dip:0 the music holds a measured bed there` };
  }
  // A dip given with dropout is the bed as asked: the shared dip keeps it (a measured bed is only the default).
  if (given) {
    return { gap, bed: round(pair.level), note: `the lines at ${spans} share one dip at the dip given, ${round(pair.level)}${gap ? `, through the ${round(gap.end - gap.start, 1)} s between them at ${gap.start}-${gap.end} s` : ""}; without dip the music holds a measured bed there` };
  }
  // The quietest line as the export levels it (voiceLevel, at most MAX_LEVEL_DB over the file's own
  // level), its volume applied, and the music under the dip untouched.
  const heard = lines.map((line) => {
    if (!Number.isFinite(line.layer.voiceLevel)) return null;
    const lineCurve = levels?.[line.layer.id];
    const raw = lineCurve ? loudnessOver(lineCurve, [{ start: mediaSoundTime(line.layer, line.start), end: mediaSoundTime(line.layer, line.end) }]) : null;
    return Math.min(line.layer.voiceLevel, raw === null ? Infinity : raw + liftCap(line.layer)) + db(line.layer.volume ?? 1);
  });
  const music = heardLoudness(curve, bare, head.range, Math.max(pair.start, lines[0].start), Math.min(pair.end, lines.at(-1).end));
  const measured = heard.every(Number.isFinite) && music !== null;
  // The music went out because no dip down to -20 dB put it 6 LU under the line, so the bed goes as
  // deep as the line needs (the music under the line stays LINE_OVER_BED LU under it), down to bedLowest.
  const needed = measured ? Math.min(...heard) - LINE_OVER_BED - music : null;
  const bedDb = measured ? Math.max(bedLowest, Math.min(0, needed)) : db(DIP_FLOOR);
  for (const piece of pieces) {
    const match = duckPairs(piece.layer).find((item) => Math.abs(item.start - pair.start) < 0.002 && Math.abs(item.level - pair.level) <= 0.001);
    if (!match) continue;
    const from = match.down?.from?.volume ?? volumeAt(withoutDips(piece.layer), match.start);
    const bed = round(from * 10 ** (bedDb / 20));
    if (match.down) match.down.to = { ...match.down.to, volume: bed };
    if (match.up) match.up.from = { ...match.up.from, volume: bed };
  }
  const bed = round(left * 10 ** (bedDb / 20));
  const gapLevel = gap ? mixOver(curve, songOf(scene, musicLayer), null, gap.start, gap.end) : null;
  const quietest = round(Math.min(...heard), 1);
  const how = !measured ? "not measured: a starting guess at the -20 dB floor"
    : needed < bedLowest ? `held at ${bedLowest} dB, a starting guess for the lowest bed still heard: the quietest line, ${quietest} LUFS, is ${round(quietest - music - bedDb, 1)} LU over it`
      : `${LINE_OVER_BED} LU under the quietest line, ${quietest} LUFS, measured`;
  return {
    gap, bed,
    note: `the lines at ${spans} share one dip: the music holds a bed at ${bed} (${round(bedDb, 1)} dB; ${how}) through it instead of going out`
      + (gap ? `, ${gapLevel === null ? "unmeasured" : `${gapLevel} LUFS measured`} in the ${round(gap.end - gap.start, 1)} s between them at ${gap.start}-${gap.end} s` : "")
      + "; dropout:true with dip:0 keeps the music out there",
  };
}

// The name of a sound layer other than `own` and the song heard inside `pair` (volume over 0.01
// for RAMP_MIN s or more, sampled every 0.05 s; with a measured curve in `levels`, also louder
// than LOUD_LUFS there): a duck_audio dip under a voice-over, which a lift must not take away.
function otherSoundIn(scene, song, own, pair, levels) {
  const other = scene.layers.find((item) => (item.type === "audio" || item.type === "video") && !song.includes(item) && !own.includes(item) && audibleRanges(scene.layers, item, scene.duration).some((span) => {
    const from = Math.max(span.start, pair.start);
    const to = Math.min(span.end, pair.end, scene.duration);
    let heard = 0;
    for (let time = from; time < to; time += 0.05) if (volumeAt(item, time) > 0.01) heard += 0.05;
    if (heard < RAMP_MIN - 1e-6) return false;
    const range = mediaPlaybackRange(item, scene.duration);
    const loud = levels?.[item.id] ? heardLoudness(levels[item.id], item, range, from, to) : Infinity;
    return loud !== null && loud > LOUD_LUFS;
  }));
  return other?.name ?? null;
}

/**
 * The dips on the song that cover [start, end] and hold no other kept line and no other heard sound,
 * removed (a lift replaces them): {removed: [[start, end]], kept: [{at, name}]}, with fit_music's
 * fades set back to the level they meet.
 */
function removeDips(scene, musicLayer, start, end, own, levels, sceneLines) {
  const pieces = songOf(scene, musicLayer);
  const others = sceneLines(scene, pieces.map((piece) => piece.layer)).filter((line) => !(own.includes(line.layer) && line.start < end + 0.01 && line.end > start - 0.01));
  const removed = [];
  const stays = [];
  for (const [index, { layer }] of pieces.entries()) {
    const covering = duckPairs(layer).filter((pair) => pair.start < end && pair.end > start && !others.some((line) => line.start < pair.end && line.end > pair.start));
    const drop = covering.filter((pair) => {
      const name = otherSoundIn(scene, pieces.map((piece) => piece.layer), own, pair, levels);
      if (name && index === 0) stays.push({ at: [round(pair.start), round(Math.min(pair.end, scene.duration))], name });
      return !name;
    });
    if (!drop.length) continue;
    const gone = new Set(drop.flatMap((pair) => [pair.down, pair.up]).filter(Boolean));
    const kept = layer.animations.filter((animation) => !gone.has(animation));
    const base = { ...layer, animations: kept.filter((animation) => animation.name !== FIT_NAMES.in && animation.name !== FIT_NAMES.out) };
    layer.animations = kept.map((animation) => {
      if (animation.name === FIT_NAMES.in) return { ...animation, to: { ...animation.to, volume: round(volumeAt(base, animation.start + animation.duration)) } };
      if (animation.name === FIT_NAMES.out) return { ...animation, from: { ...animation.from, volume: round(volumeAt(base, animation.start)) } };
      return animation;
    });
    if (index === 0) removed.push(...drop.map((pair) => [round(pair.start), round(Math.min(pair.end, scene.duration))]));
  }
  return { removed, stays };
}

/**
 * Writes the receipt's `song`: the music's volume factor under the line as it plays now (sampled every
 * 0.05 s inside the line, the fades at its ends left out): {under} or {low, high}, with {asked} for a
 * given dip, and a note naming what holds the song elsewhere when it is not what was asked.
 */
function songUnder(document, receipt, sceneLines) {
  const link = receipt?.[SONG];
  const scene = link && document.scenes.find((item) => item.id === link.sceneId);
  const musicLayer = scene?.layers.find((item) => item.id === link.musicId);
  if (!musicLayer) return;
  const inner = Math.min(0.1, (link.end - link.start) / 4);
  const samples = [];
  for (let time = link.start + inner; time <= link.end - inner + 1e-9; time += 0.05) samples.push(round(volumeAt(musicLayer, time)));
  if (!samples.length) samples.push(round(volumeAt(musicLayer, (link.start + link.end) / 2)));
  const low = Math.min(...samples), high = Math.max(...samples);
  const song = { layer: musicLayer.name, ...(high - low <= 0.002 ? { under: low } : { low, high }), ...(link.asked !== undefined ? { asked: link.asked } : {}) };
  if (link.asked !== undefined && (Math.abs(low - link.asked) > 0.002 || Math.abs(high - link.asked) > 0.002)) {
    // What holds the song there: a dip at another level over part of the line and the other kept lines inside it.
    const pair = duckPairs(musicLayer).find((item) => item.start < link.end && item.end > link.start && Math.abs(item.level - link.asked) > 0.002);
    const others = pair ? sceneLines(scene, [musicLayer]).filter((line) => line.layer.id !== link.layerId && line.start < pair.end && line.end > pair.start) : [];
    const names = [...new Set(others.map((line) => line.layer.name))];
    song.note = names.length
      ? `${musicLayer.name} plays x${low}${high !== low ? `-${high}` : ""} under this line, not the dip ${link.asked} asked: the dip at ${round(pair.start)}-${round(Math.min(pair.end, scene.duration))} s (x${round(pair.level)}) holds ${names.join(", ")} too; keep_line ${names[0]} with dip:${link.asked} sets that dip to it`
      : `${musicLayer.name} plays x${low}${high !== low ? `-${high}` : ""} under this line, not the dip ${link.asked} asked: a fade or another dip on ${musicLayer.name} covers it (inspect ${musicLayer.name} lists them)`;
  }
  receipt.song = song;
}

// Rewrites the music-return note (and the mix) of each earlier keep_line receipt in `reports` whose
// music comes back at another time now that later lines are placed (a later line joined its dip).
function refreshEarlier(document, reports, current, sceneLines) {
  for (const report of reports?.values() ?? []) {
    if (report !== current) songUnder(document, report, sceneLines);
    // Each line's `dips`, as the song now plays (a later line chained on, or shared its dip).
    const chain = report?.[CHAIN];
    const chainScene = chain && document.scenes.find((item) => item.id === chain.sceneId);
    const chainMusic = chainScene?.layers.find((item) => item.id === chain.musicId);
    if (chainMusic) {
      const said = dipChain(chainScene, chainMusic, chain.start, chain.end);
      if (said) report.dips = said;
      else delete report.dips;
    }
    const link = report?.[RETURN];
    if (!link || report === current) continue;
    const scene = document.scenes.find((item) => item.id === link.sceneId);
    const musicLayer = scene?.layers.find((item) => item.id === link.musicId);
    if (!musicLayer) continue;
    const ups = (musicLayer.animations ?? []).filter((animation) => animation.name === DUCK_NAMES.up && animation.start + animation.duration >= link.end - 0.01);
    const upAt = ups.length ? round(Math.min(...ups.map((animation) => animation.start + animation.duration))) : null;
    const under = volumeAt(musicLayer, (link.start + link.end) / 2);
    if (upAt === null || (Math.abs(upAt - link.at) <= 0.02 && Math.abs(under - link.under) <= 0.001)) continue;
    // A later line's own dip follows on from this one (duck_audio chained them): this line keeps its level.
    const next = (musicLayer.animations ?? []).filter((animation) => animation.name === DUCK_NAMES.down && animation.start > link.start + 0.01 && animation.start < upAt
      && Math.abs((animation.from?.volume ?? -1) - under) <= 0.001).sort((a, b) => a.start - b.start)[0];
    if (next && Math.abs(under - link.under) <= 0.001) {
      report.notes[link.index] = `the next line's own dip follows on: the music goes from ${round(under)} to ${next.to?.volume} at ${round(next.start)}-${round(next.start + next.duration)} s instead of coming back up (each line keeps its own dip; full again by ${upAt} s)`;
      const own = duckPairs(musicLayer).find((item) => item.start < link.end && item.end > link.start);
      const said = own ? `ducked to ${round(under)} at ${round(own.start)}-${round(Math.min(own.end, scene.duration))} s` : null;
      if (said && report.duck && typeof report.duck.summary === "string") report.duck = { ...report.duck, summary: report.duck.summary.replace(DUCKED_AT, said) };
      if (said && typeof report.summary === "string") report.summary = report.summary.replace(DUCKED_AT, said);
      link.at = upAt;
      continue;
    }
    const bed = under > 0.001 && link.under <= 0.001 ? `; the music holds a bed at ${round(under)} under the lines instead of going out` : "";
    report.notes[link.index] = `a later line in this edit shares this line's dip: the music is back by ${upAt} s (${round(upAt - link.end, 1)} s after the line)${bed}`;
    // The dip as it now plays under this line (a later line moved its end or raised it to a bed).
    const pair = duckPairs(musicLayer).find((item) => item.start < link.end && item.end > link.start);
    const dipSaid = pair ? `ducked to ${round(under)} at ${round(pair.start)}-${round(Math.min(pair.end, scene.duration))} s` : null;
    const restate = (text) => (dipSaid ? text.replace(DUCKED_AT, dipSaid) : text);
    if (report.duck && typeof report.duck === "object") report.duck = { ...report.duck, to: round(under), ...(typeof report.duck.summary === "string" ? { summary: restate(report.duck.summary) } : {}) };
    if (typeof report.summary === "string") report.summary = restate(report.summary);
    if (bed) report.notes = bedWording(report.notes, round(under));
    if (report.mix && Number.isFinite(link.bedFull)) {
      const total = round(powerSum(report.mix.line, link.bedFull + db(under / link.level)), 1);
      report.mix = { ...report.mix, under: total, change: round(total - report.mix.around, 1) };
      report.summary = report.summary.replace(MIX_TAIL, () => formatMixTail("line", total, report.mix.around, report.mix.change));
    }
    link.at = upAt;
    link.under = under;
  }
}

/** Attaches hidden receipt links, fills `receipt.song`, and refreshes earlier keep_line receipts in the edit. */
export function attachAndRefreshReceipts(document, reports, receipt, { returnLink, levelsLink, chainLink, songLink }, sceneLines) {
  if (returnLink && receipt.notes?.length) Object.defineProperty(receipt, RETURN, { value: returnLink, enumerable: false });
  if (levelsLink) Object.defineProperty(receipt, LEVELS, { value: levelsLink, enumerable: false });
  if (chainLink) Object.defineProperty(receipt, CHAIN, { value: chainLink, enumerable: false });
  if (songLink) Object.defineProperty(receipt, SONG, { value: songLink, enumerable: false });
  songUnder(document, receipt, sceneLines);
  // Every line's note in one edit is written after all the lines are placed.
  refreshEarlier(document, reports, receipt, sceneLines);
}

/**
 * The line and the music around it, measured (operation.levels: {layerId: loudness curve}, put in by
 * the agent service), as lineOverMusic gives them plus {measured: {line, around, under}}; null
 * without both curves.
 */
function lineOverMusicAt(scene, owner, musicLayer, start, end, operation, around) {
  const lineCurve = operation.levels?.[owner.piece.id];
  const musicCurve = operation.levels?.[musicLayer.id];
  const range = mediaPlaybackRange(musicLayer, scene.duration);
  if (!lineCurve || !musicCurve || !range) return null;
  const raw = loudnessOver(lineCurve, [{ start: mediaSoundTime(owner.piece, start), end: mediaSoundTime(owner.piece, end) }]);
  if (raw === null) return null;
  // The music as it plays without the dips duck_audio is about to replace (fit_music's fades too,
  // which an earlier dip set to its level).
  const base = withoutDips(musicLayer);
  const sides = [heardLoudness(musicCurve, base, range, start - around, start), heardLoudness(musicCurve, base, range, end, end + around)].filter((value) => value !== null);
  const measured = {
    line: round(raw + db(owner.volume), 1),
    around: sides.length ? round(energyMean(sides), 1) : null,
    under: heardLoudness(musicCurve, base, range, start, end),
    // The song's loudest moment in the scene, untouched: the line's headroom is measured to it (lineWays).
    ceiling: loudestHeard(musicCurve, base, range),
  };
  if (measured.under !== null) measured.under = round(measured.under, 1);
  const over = lineOverMusic(measured, { dropout: operation.dropout === true });
  return over ? { ...over, measured } : null;
}

/**
 * When the music comes back after a line ending at `end` (scene seconds): {at} on the song's next
 * beat at least minRelease after it, or with `dropout` the next bar line (songBars.js barLines) after
 * the line's fade down. `analysis` is the song file's beat analysis (operation.beats, put in by the
 * agent service). Null without beats, or when that beat is past the scene's end.
 */
function returnTime(scene, musicLayer, analysis, end, dropout, wait, sections, { downPad, minRelease, sectionReach }) {
  const range = mediaPlaybackRange(musicLayer, scene.duration);
  if (!range || range.remapped) return null;
  const open = (time) => time < Math.min(scene.duration, range.end) - 0.01;
  const hasBeats = Array.isArray(analysis?.beats) && analysis.beats.length > 0;
  const spacing = hasBeats ? analysis.beats.slice(1).map((time, index) => time - analysis.beats[index]).filter((gap) => gap > 0).sort((a, b) => a - b) : [];
  const limit = Number.isFinite(wait) ? wait : spacing.length ? 2 * spacing[Math.floor(spacing.length / 2)] : sectionReach;
  // dropout: a section cue (drop, chorus...) after the line's last word and within `wait` is where the
  // music comes back, so the song's change lands right after the line (a reference edit cut the music
  // out under one word and landed the drop 0.24 s after it).
  const cue = dropout ? sections.find((item) => item.time >= end - 0.001 && item.time - end <= limit + 1e-6 && open(item.time)) : null;
  if (cue) return { at: round(cue.time), kind: "section", name: String(cue.name) };
  if (!hasBeats) return null;
  const inScene = (time) => range.start + (time - range.offset);
  const earliest = end + (dropout ? downPad : minRelease);
  const nextBeat = analysis.beats.map(inScene).find((time) => time >= earliest);
  if (!dropout) return nextBeat !== undefined && open(nextBeat) ? { at: round(nextBeat) } : null;
  // dropout: the downbeat when it comes within `wait` of the line (default half a bar), else the next beat.
  // The silence a human cut left before the music came back was 0.22 s (a reference edit); a downbeat
  // 1.9 s later (run 8) left the line in a hole.
  const down = (barLines(analysis)?.lines ?? []).map(inScene).find((time) => time >= earliest);
  const downOk = down !== undefined && open(down);
  if (downOk && down - end <= limit + 1e-6) return { at: round(down), kind: "downbeat" };
  if (nextBeat !== undefined && open(nextBeat)) return { at: round(nextBeat), kind: "beat", downbeat: downOk ? round(down) : null };
  return downOk ? { at: round(down), kind: "downbeat" } : null;
}

// dropout: the music stays out until `at`, then comes back in hitIn seconds ending on it.
function hitBack(scene, musicLayer, end, at, { hitIn, shortest }) {
  const head = musicLayer.fitMusic ?? musicLayer.id;
  for (const piece of scene.layers.filter((item) => item.id === head || item.fitMusic === head))
    for (const animation of piece.animations ?? [])
      // A release a section cue cut short (duck_audio upBy) starts inside the line; it still ends after it.
      if (animation.name === DUCK_NAMES.up && animation.start + animation.duration >= end - 0.01 && animation.start < at) {
        animation.start = round(Math.max(animation.start, at - hitIn));
        animation.duration = Math.max(shortest, round(at - animation.start));
      }
}

/**
 * How far the music under a kept sound drops so the sound is not masked (dB, 0 or less): the
 * music LINE_OVER_BED LU under the sound as measured (the same 6 LU voice_under_bed uses), no
 * deeper than -20 dB. 0 when the sound already stands that far over it.
 */
function soundRoom({ line, under }) {
  if (!Number.isFinite(line) || !Number.isFinite(under)) return 0;
  return round(Math.max(-20, Math.min(0, line - LINE_OVER_BED - under)), 1);
}

const gainWords = (stage) => `a +${stage.db} dB gain stage on this line only (x${Math.round(10 ** (stage.db / 20) * 100) / 100}): the line ${stage.line[0]} -> ${stage.line[1]} LUFS${stage.noise ? `, the noise under it ${stage.noise[0]} -> ${stage.noise[1]} LUFS` : ""}`;

// Step 1: measure the line against the song, build the gain-stage readout, and pick the mix way and dip target.
function planMusicMix(scene, owner, music, start, end, volume, sound, operation, notes, { around, bedLowest, defaultDip }) {
  const lifting = operation.lift === true || operation.lift === "gain";
  const level = music.layer.volume ?? 1;
  // Over measured music: the line is leveled against the music around it and the dip holds the
  // mix (mixLevels.js lineOverMusic); the old fixed 0.7 dip and -16 LUFS line stay without measurements.
  let over = lineOverMusicAt(scene, owner, music.layer, start, end, operation, around);
  // A kept sound keeps its own level (no leveling to the line target); with no dip or dropout given,
  // the music makes room only as far as the measured sound would be masked (soundRoom).
  if (sound && over) {
    const room = operation.dip === undefined && operation.dropout === undefined ? soundRoom(over.measured) : null;
    over = { ...over, own: true, short: undefined, dipDb: room ?? over.dipDb };
  }
  // The line over the song each way kino can do it, measured (mixLevels.js lineWays): the song
  // untouched with the line lifted, the shallowest dip with the lift, the music out.
  const ways = over && !over.own ? lineWays(over.measured) : null;
  const asked = operation.dip !== undefined || operation.dropout !== undefined;
  // lift:true keeps the song untouched, measured or not (unmeasured, the line plays at its own level).
  const untouched = lifting && !asked;
  // The way taken: lift (song untouched) when asked, or by default when the lift alone reaches
  // the aim within the headroom; else the shallowest dip that reaches it with the lift.
  // lift:"gain" on a line the lift leaves short: the gain stage (ways.gain).
  const way = untouched ? (ways ? (operation.lift === "gain" && ways.gain ? "gain" : "lift") : null)
    : !asked && !sound && ways ? (ways.lift.short === 0 ? "lift" : ways.dip ? "dip" : null) : null;
  if (untouched && !ways) notes.push(`song untouched (lift:${JSON.stringify(operation.lift)}); the ${sound ? "sound keeps its own level" : "line or the music is not measured, so the line plays at its own level"}`);
  if (untouched && ways && operation.lift === "gain" && !ways.gain) notes.push("no gain stage: the lift alone reaches the aim, so lift:\"gain\" works as lift:true");

  // The gain stage measured on this line's own file: its level and the noise under its words, before
  // (as it plays) and after the gain. Null without a curve.
  const lineCurve = operation.levels?.[owner.piece.id];
  const lineSpan = [{ start: mediaSoundTime(owner.piece, start), end: mediaSoundTime(owner.piece, end) }];
  const noiseRaw = ways?.gain && lineCurve ? noiseUnder(lineCurve, lineSpan) : null;
  const gainStage = ways?.gain ? {
    db: ways.gain.db,
    line: [over.measured.line, ways.gain.reach],
    ...(noiseRaw !== null ? { noise: [round(noiseRaw + db(volume), 1), round(noiseRaw + db(volume) + ways.gain.db, 1)] } : {}),
  } : null;

  let out = operation.dropout === true;
  let tooQuiet = null;
  if (!way && !untouched && !out && !asked && over?.short) {
    tooQuiet = over;
    out = true;
    over = lineOverMusicAt(scene, owner, music.layer, start, end, { ...operation, dropout: true }, around) ?? over;
  }
  const wayDip = way === "dip" ? round(Math.max(0, Math.min(level, level * 10 ** (ways.dip.dipDb / 20)))) : level;
  // Music out under the line (dropout, or a line no dip can hold): a bed LINE_OVER_BED LU under the
  // line as leveled, measured, down to bedLowest; dip (0 for none) given with dropout:true sets it.
  const outBed = out && operation.dip === undefined && Number.isFinite(over?.heard) && Number.isFinite(over?.measured?.under)
    ? Math.max(bedLowest, Math.min(0, over.heard - LINE_OVER_BED - over.measured.under)) : null;
  const dip = way ? wayDip : untouched ? level : out ? (operation.dip ?? (outBed === null ? 0 : round(level * 10 ** (outBed / 20))))
    : operation.dip ?? (over ? round(Math.max(0, Math.min(level, level * 10 ** (over.dipDb / 20)))) : round(level * defaultDip));
  const outSaid = !out ? null : dip > 0.001
    ? `the music at a bed of ${dip} under the line (${round(db(dip / level), 1)} dB${outBed === null ? ", given" : `: ${outBed <= bedLowest ? `held at ${bedLowest} dB, the lowest bed still heard (a starting guess)` : `${LINE_OVER_BED} LU under the line, measured`}`}); dropout:true with dip:0 takes it out`
    : "music out under the line";
  if (dip > level) notes.push(`dip ${dip} is above the music's volume ${level}, so the music gets louder under the line`);
  return { level, over, ways, untouched, way, gainStage, out, tooQuiet, dip, outSaid };
}

// Step 2: write voiceLevel / voiceLift onto the kept pieces and compute the initial measured mix.
function applyLineLeveling({ owner, kept, volume, level, over, ways, way, untouched, out, dip, outSaid, tooQuiet, gainStage, operation, notes, defaultDip }) {
  let gainSaid = null;
  let mix = null;
  let wayNote = -1;
  // The line leveled for the way taken (lift or dip), its mix and one note; a second call (the
  // default dip would churn) replaces the note.
  const applyWayLevel = (chosen, why = "") => {
    const taken = chosen === "dip" ? ways.dip : chosen === "gain" ? ways.gain : ways.lift;
    // A gain stage on a clip under volume 1 (a bed) levels the file past 0 LUFS before that volume.
    owner.piece.voiceLevel = round(Math.max(-60, Math.min(chosen === "gain" ? GAIN_STAGE_MAX_DB : 0, taken.reach - db(volume))), 1);
    for (const entry of kept) if (entry !== owner) entry.piece.voiceLevel = owner.piece.voiceLevel;
    // The gain stage: the export may lift these pieces' kept stretches this far (mixLevels.js liftCap);
    // one another line on the layer kept stays when it is larger.
    if (chosen === "gain") for (const entry of kept) entry.piece.voiceLift = Math.max(entry.piece.voiceLift ?? 0, Math.min(GAIN_STAGE_MAX_DB, Math.ceil(ways.gain.db * 10) / 10 + 0.1));
    const bed = over.measured.under + (chosen === "dip" ? ways.dip.dipDb : 0);
    const total = round(powerSum(taken.reach, bed), 1);
    mix = { line: taken.reach, around: over.measured.around, under: total, change: round(total - over.measured.around, 1) };
    const room = (headroom) => (headroom === null ? "" : `, ${Math.abs(headroom)} dB ${headroom >= 0 ? "under" : "over"} the song's loudest moment`);
    const text = chosen === "gain"
      ? `song untouched: ${gainWords(gainStage)}, ${signed(taken.over)} LU over the song${room(taken.headroom)}; the master limiter after it`
      : chosen === "lift"
      ? `${why || "song untouched: "}the line is lifted x${ways.lift.factor} to ${taken.reach} LUFS, ${signed(taken.over)} LU over the song${ways.lift.short > 0 ? ` (${ways.lift.short} LU short of +${LINE_OVER_BED})` : ""}${room(ways.lift.headroom)}${gainStage ? `; lift:"gain" reaches ${signed(ways.gain.over)} LU: ${gainWords(gainStage)}, the master limiter after it` : ""}`
      : `the lift alone reaches ${signed(ways.lift.over)} LU over the song (${ways.lift.short} LU short of +${LINE_OVER_BED} within the headroom), so the shallowest dip that reaches it: dip ${dip} (${ways.dip.dipDb} dB) with the line at ${taken.reach} LUFS, ${signed(taken.over)} LU over`;
    if (chosen === "gain") gainSaid = gainStage;
    if (wayNote >= 0) notes[wayNote] = text;
    else wayNote = notes.push(text) - 1;
    return { mix, gainSaid, wayNote };
  };

  if (over?.own) {
    // Both levels as heard: the sound at its own level, the music under it before and after the dip.
    // A line kept earlier on the layer keeps its level (the export levels only the line stretches).
    for (const entry of kept) if (!entry.ranges.some((item) => !item.sound)) delete entry.piece.voiceLevel;
    const { line: own, under: bed, around: aroundLevel } = over.measured;
    const dipDb = out ? -Infinity : db(dip / level);
    const total = round(powerSum(own, Number.isFinite(dipDb) ? bed + dipDb : NaN), 1);
    mix = { sound: own, music: bed, around: aroundLevel, under: total, change: round(total - aroundLevel, 1) };
    notes.push(`sound kept at its own ${own} LUFS over the music at ${bed} LUFS (${round(own - bed, 1)} LU); ${out ? "music out under it" : dip >= level ? `not masked (${LINE_OVER_BED} LU or more over it), so the music stays; dip:<0 to 1> or dropout:true makes room anyway` : `the music makes room: dip ${dip} (${round(dipDb, 1)} dB) puts it ${LINE_OVER_BED} LU under the sound`}`);
  } else if (over && way) {
    applyWayLevel(way);
  } else if (over) {
    // The export levels the kept line to this (before the layer's volume).
    owner.piece.voiceLevel = round(over.target - db(volume), 1);
    for (const entry of kept) if (entry !== owner) entry.piece.voiceLevel = owner.piece.voiceLevel;
    const given = operation.dip !== undefined && !out ? lineOverMusic(over.measured, { dropDb: db(dip / level) }) : over;
    // Music out with a bed under the line: the bed counts in the mix.
    const total = out && dip > 0.001 ? round(powerSum(given.heard, over.measured.under + db(dip / level)), 1) : given.total;
    const change = round(total - over.measured.around, 1);
    mix = { line: given.heard, around: over.measured.around, under: total, change };
    notes.push(`line leveled to ${given.heard} LUFS against the music around it (${over.measured.around}); ${out ? outSaid : `dip ${dip} (${round(given.dipDb, 1)} dB)`}`);
    if (tooQuiet) {
      // The cost of each choice, measured: the shortfall at the lift cap, and the dip that would hold the mix.
      const hold = Number.isFinite(tooQuiet.holdDb) ? round(level * 10 ** (tooQuiet.holdDb / 20), 3) : null;
      const buried = hold === null ? null : round(tooQuiet.measured.under + tooQuiet.holdDb - tooQuiet.heard, 1);
      notes.push(`the line is ${tooQuiet.short} LU short of the music at the +${MAX_LEVEL_DB} dB lift (it reaches ${tooQuiet.heard} LUFS, the music around it ${tooQuiet.measured.around}), so ${dip > 0.001 ? `a dip cannot hold it: the music sits at a bed of ${dip} under it` : "the music goes out under it"}`
        + (hold === null ? "" : `; dip:${hold} keeps the music in and holds the mix, the line ${buried} LU under the music`)
        + (gainStage ? `; lift:"gain" keeps the song untouched with ${gainWords(gainStage)}, ${signed(ways.gain.over)} LU over the song, the master limiter after it` : ""));
    }
  } else {
    for (const entry of kept) delete entry.piece.voiceLevel;
  }
  if (!over && !untouched && operation.dip === undefined && !operation.dropout) notes.push(`the music dips to ${dip} under the line (${defaultDip} of its volume ${level}, about 3 dB; not measured); dip:<0 to 1> sets it`);
  return { mix, gainSaid, wayNote, applyWayLevel };
}

// Step 3: apply the music dip/dropout, undo churn by sharing a nearby dip or lifting, and record beat/drop return notes.
function applyMusicDip({ document, scene, operation, kept, music, start, end, level, over, ways, way, out, dip, mix, gainSaid, wayNote, applyWayLevel, notes, config }) {
  const { bedLowest, downPad, hitIn, minRelease, riseWindow, sectionReach, shortest, sceneLines } = config;
  let bedSaid = null;
  let dropSaid = null;
  let returnLink = null;
  // This line's own dip, at its own depth: duck_audio keeps the dips earlier lines made.
  const under = kept.filter((entry) => entry.play.start < end && entry.play.end > start);
  const speech = {};
  for (const { piece, play } of under)
    speech[piece.id] = { words: [{ text: "line", start: round(mediaSoundTime(piece, Math.max(start, play.start))), end: round(mediaSoundTime(piece, Math.min(end, play.end))), p: 1 }] };
  // The release ends on the song's next beat (dropout: the music hits back on the next downbeat).
  const back = returnTime(scene, music.layer, operation.beats?.[music.layer.id], end, out, operation.wait, sectionCues(document.cues), { downPad, minRelease, sectionReach });
  const fadeUp = back ? round(back.at - end) : undefined;
  // A default dip that would make the song churn (volume_churn: 3 turns in 10 s) is undone, and
  // the line is lifted over the untouched song instead (the receipt says so).
  const head = music.layer.fitMusic ?? music.layer.id;
  const songPieces = scene.layers.filter((item) => item.id === head || item.fitMusic === head);
  const before = songPieces.map((piece) => [piece, piece.animations]);
  const churnedBefore = churnRun(music.layer, scene);
  let duck = applyDuckAudio(document, { type: "duck_audio", sceneId: scene.id, layerId: music.layer.id, under: under.map((entry) => entry.piece.id), to: dip, speech, ownLine: true, ...(operation.dip === undefined ? { payoffStop: true } : {}), ...(fadeUp !== undefined ? { fadeUp } : {}) });
  let churn = way === "dip" && !churnedBefore ? churnRun(music.layer, scene) : null;
  if (churn) {
    const spread = round(churn.at(-1).time - churn[0].time, 1);
    const turns = `a dip of its own here would turn ${music.layer.name}'s level ${churn.length} times in ${spread} s (volume_churn)`;
    // First the one dip it can share: the nearest earlier dip within JOIN_MAX_GAP joined to this
    // line's (as duck_audio's joined dip does), taken when the song then holds still.
    for (const [piece, animations] of before) piece.animations = animations;
    const near = earlierDips(songPieces.find((piece) => piece.id === head) ?? songPieces[0], scene.duration).map((entry) => ({ ...entry, gap: entry.end <= start ? start - entry.end : entry.start >= end ? entry.start - end : 0 }))
      .filter((entry) => entry.gap <= JOIN_MAX_GAP).sort((a, b) => a.gap - b.gap)[0];
    if (near) {
      duck = applyDuckAudio(document, { type: "duck_audio", sceneId: scene.id, layerId: music.layer.id, under: under.map((entry) => entry.piece.id), to: dip, speech, ownLine: true, payoffStop: true, join: round(near.gap + DUCK_FADES.down + 0.05), ...(fadeUp !== undefined ? { fadeUp } : {}) });
      churn = churnRun(music.layer, scene);
      if (churn) for (const [piece, animations] of before) piece.animations = animations;
      else {
        const shared = round(volumeAt(music.layer, (start + end) / 2));
        const overBed = round(ways.dip.reach - (over.measured.under + db(shared / level)), 1);
        notes[wayNote] = `${turns}, so the line shares the dip at ${round(near.start, 2)}-${round(near.end, 2)} s: one dip at ${shared} under both, the line at ${ways.dip.reach} LUFS, ${signed(overBed)} LU over the song there (measured)`;
        const total = round(powerSum(ways.dip.reach, over.measured.under + db(shared / level)), 1);
        mix = { ...mix, under: total, change: round(total - over.measured.around, 1) };
        way = "shared";
      }
    }
    if (churn) {
      duck = null;
      out = false;
      way = "lift";
      ({ mix, gainSaid } = applyWayLevel("lift", `${turns.replace("a dip of its own here", "a dip here")}${near ? " (and sharing the dip next to it too)" : ""}, so the song stays untouched: `));
    }
  }
  if (duck?.payoff) notes.push(duck.payoff);
  if (out && back) hitBack(scene, music.layer, end, back.at, { hitIn, shortest });
  // Lines that share one music-out dip: a low bed between them, not silence (shareBed).
  const shared = out && duck ? shareBed(scene, music.layer, operation.levels, start, end, kept.map((entry) => entry.piece), dip <= 0.001, operation.dip !== undefined, { bedLowest, sceneLines }) : null;
  if (shared) {
    notes.push(shared.note);
    if (shared.gap) bedSaid = { at: [shared.gap.start, shared.gap.end], bed: shared.bed ?? 0 };
    if (shared.bed) {
      duck = { ...duck, to: shared.bed, summary: duck.summary.replace(/ ducked to 0 at /, ` ducked to ${shared.bed} at `) };
      notes.splice(0, notes.length, ...bedWording(notes, shared.bed));
    }
    // The mix under this line with the bed in it.
    if (shared.bed && mix?.line !== undefined && Number.isFinite(over?.measured?.under)) {
      const total = round(powerSum(mix.line, over.measured.under + db(shared.bed / level)), 1);
      mix = { ...mix, under: total, change: round(total - mix.around, 1) };
    }
  }
  const musicOut = volumeAt(music.layer, (start + end) / 2) <= 0.001;
  // Where the music is back up in fact: a dip that ends by the song's drop (payoffStop) is back
  // before the beat returnTime planned, and the note says that time, not the plan.
  const ups = (music.layer.animations ?? []).filter((animation) => animation.name === DUCK_NAMES.up && animation.start + animation.duration >= end - 0.01);
  const upAt = ups.length ? round(Math.min(...ups.map((animation) => animation.start + animation.duration))) : null;
  const before0 = notes.length;
  if (back && out && back.kind === "section" && upAt !== null && Math.abs(upAt - back.at) <= 0.02) {
    // The rise the song's return makes at the cue, measured: the mix 0.4 s before and after it.
    const pieces = songOf(scene, music.layer);
    const line = mix ? { start, end, heard: mix.line ?? mix.sound } : null;
    const beforeCue = mixOver(operation.levels?.[music.layer.id], pieces, line, back.at - riseWindow, back.at);
    const afterCue = mixOver(operation.levels?.[music.layer.id], pieces, line, back.at, back.at + riseWindow);
    const rise = beforeCue !== null && afterCue !== null ? round(afterCue - beforeCue, 1) : null;
    if (rise !== null) dropSaid = { at: back.at, cue: back.name, before: beforeCue, after: afterCue, rise };
    notes.push(`the music stays ${musicOut ? "out" : "at its bed"} until the song's ${back.name} at ${back.at} s, ${round(back.at - end, 2)} s after the line's last word, and hits back on it${rise === null ? " (not measured)" : `: ${signed(rise)} LU there (${beforeCue} to ${afterCue} LUFS, ${riseWindow} s each side, measured)`}`);
  } else if (back && out && upAt !== null && upAt < back.at - 0.02) notes.push(`the music ${musicOut ? "drops out for the line" : "sits at its bed under the line"} and is back by ${upAt} s (${Math.abs(round(upAt - end, 1))} s ${upAt >= end ? "after" : "before"} the line ends): the dip ends on the song's section cue there, not on the beat at ${back.at} s`);
  else if (back && out && back.kind === "beat") notes.push(`the music ${musicOut ? "drops out for the line" : "sits at its bed under the line"} and hits back on the beat at ${back.at} s (${round(back.at - end, 1)} s after the line${back.downbeat != null ? `; the downbeat at ${back.downbeat} s is ${round(back.downbeat - end, 1)} s after${back.downbeat - end <= 4 ? `: wait:${Math.min(4, Math.ceil((back.downbeat - end) * 10) / 10)} waits for it` : ""}` : ""})`);
  // A dip joined with one under another line stays down past the beat: the note says when it is back.
  else if (back && duck && !out && upAt !== null && upAt > back.at + 0.02) notes.push(`the music stays down with the dip under the next sound and comes back up at ${upAt} s (not on the beat at ${back.at} s)`);
  else if (back && duck && !out && upAt !== null && upAt < back.at - 0.02) notes.push(`the music is back up by ${upAt} s, ${Math.abs(round(upAt - end, 1))} s ${upAt >= end ? "after" : "before"} the line ends: the dip ends on the song's section cue there, not on the beat at ${back.at} s`);
  else if (back && duck) notes.push(out ? `the music ${musicOut ? "drops out for the line" : "sits at its bed under the line"} and hits back on the downbeat at ${back.at} s (${round(back.at - end, 1)} s after the line)` : `the music comes back up on the beat at ${back.at} s`);
  else if (out) notes.push("no beats measured on the music: it comes back over 0.8 s after the line");
  // A later keep_line in this edit that joins this dip rewrites this note (refreshEarlier).
  if (notes.length > before0 && duck && upAt !== null)
    returnLink = { sceneId: scene.id, musicId: music.layer.id, start, end, at: upAt, index: before0, under: volumeAt(music.layer, (start + end) / 2), level, bedFull: over?.measured?.under };
  if (duck && !out && operation.dip === undefined && over && !over.own) notes.push("dropout:true takes the music out under the line and hits back on the next downbeat");
  // The dips that follow on from one another around this line (each kept line its own level).
  const chainSaid = dipChain(scene, music.layer, start, end);
  const chainLink = { sceneId: scene.id, musicId: music.layer.id, start, end };
  return { duck, way, out, mix, gainSaid, bedSaid, dropSaid, chainSaid, chainLink, returnLink };
}

// Step 4: when lifting over untouched music, remove redundant earlier dips and report any shared dip still holding the song down.
function reconcileLiftWithEarlierDips({ scene, operation, kept, music, start, end, over, ways, way, untouched, duck, mix, notes, sceneLines }) {
  // A lift (asked, the default, or the churn fallback) replaces a dip an earlier keep_line left
  // under this line: that dip goes, unless it also holds another kept line or another heard sound
  // (a voice-over duck_audio dipped for), and the note names it.
  if ((way === "lift" || untouched) && !duck) {
    const { removed, stays } = removeDips(scene, music.layer, start, end, kept.map((entry) => entry.piece), operation.levels, sceneLines);
    for (const stay of stays) notes.push(`the dip at ${stay.at[0]}-${stay.at[1]} s under this line stays: ${stay.name} is heard in it too`);
    if (removed.length) notes.push(`the earlier dip${removed.length > 1 ? "s" : ""} at ${removed.map(([from, to]) => `${from}-${to} s`).join(", ")} under this line ${removed.length > 1 ? "are" : "is"} removed: the lift replaces ${removed.length > 1 ? "them" : "it"}`);
  }
  // The lift leaves the song as it is, but a dip an earlier line made may still hold it down under
  // this one: the ways are measured without it, so the note and the mix give the song as heard.
  if (way === "lift" && ways && mix?.line !== undefined && Number.isFinite(over?.measured?.under)) {
    const range = mediaPlaybackRange(music.layer, scene.duration);
    const heard = range ? heardLoudness(operation.levels?.[music.layer.id], music.layer, range, start, end) : null;
    if (heard !== null && heard < over.measured.under - 0.5) {
      const song = round(heard, 1);
      notes.push(`a dip already under this stretch holds ${music.layer.name} at ${song} LUFS (${round(song - over.measured.under, 1)} LU from its own ${over.measured.under}): the line is ${signed(round(mix.line - song, 1))} LU over the song as heard`);
      const total = round(powerSum(mix.line, song), 1);
      return { ...mix, under: total, change: Number.isFinite(mix.around) ? round(total - mix.around, 1) : mix.change };
    }
  }
  return mix;
}

/**
 * Levels a kept line against the music layer, ducks or drops out the music (handling volume_churn,
 * shared beds, beat returns, and earlier dips), and records receipt fields/notes.
 */
export function mixLineWithMusic({ document, scene, operation, owner, kept, start, end, volume, sound, music, notes, config }) {
  const plan = planMusicMix(scene, owner, music, start, end, volume, sound, operation, notes, config);
  let { way, out } = plan;
  const { level, over, ways, untouched, gainStage, tooQuiet, dip, outSaid } = plan;
  let { mix, gainSaid, wayNote, applyWayLevel } = applyLineLeveling({
    owner, kept, volume, level, over, ways, way, untouched, out, dip, outSaid, tooQuiet, gainStage, operation, notes, defaultDip: config.defaultDip,
  });

  let duck = null;
  let bedSaid = null;
  let dropSaid = null;
  let chainSaid = null;
  let chainLink = null;
  let returnLink = null;
  // A kept sound the music does not mask: no dip at all.
  if (way !== "lift" && !untouched && !(over?.own && !out && dip >= level)) {
    ({ duck, way, out, mix, gainSaid, bedSaid, dropSaid, chainSaid, chainLink, returnLink } = applyMusicDip({
      document, scene, operation, kept, music, start, end, level, over, ways, way, out, dip, mix, gainSaid, wayNote, applyWayLevel, notes, config,
    }));
  }

  mix = reconcileLiftWithEarlierDips({ scene, operation, kept, music, start, end, over, ways, way, untouched, duck, mix, notes, sceneLines: config.sceneLines });
  const waysSaid = ways ? { ways: waysText(ways, level), way: way ?? (out ? "out" : "dip") } : null;
  const levelsLink = ways ? { ways, level, way: waysSaid.way, note: wayNote >= 0 ? wayNote : null } : null;
  if (operation.wait !== undefined && !out) notes.push("wait is ignored without dropout:true (it is how long the music stays out for the next downbeat)");

  return { duck, mix, gainSaid, waysSaid, bedSaid, dropSaid, chainSaid, chainLink, returnLink, levelsLink };
}

/**
 * Applies `level:<dB>` (or a stored `voiceShift` from an earlier keep_line) to a kept line,
 * updating `voiceLevel`, `voiceLift`, and the measured mix.
 */
export function applyLevelShift({ scene, operation, owner, kept, start, end, volume, sound, otherLine, music, mix, notes }) {
  let levelSaid = null;
  const storedShift = !sound && operation.level === undefined && Number.isFinite(owner.piece.voiceShift) ? owner.piece.voiceShift : null;
  if (!sound && operation.level !== undefined) for (const entry of kept) {
    if (operation.level === 0) delete entry.piece.voiceShift;
    else entry.piece.voiceShift = operation.level;
  }
  const shift = operation.level ?? storedShift ?? 0;
  if (shift === 0) return { mix, levelSaid };
  if (sound) {
    notes.push(`level:${operation.level} is set aside: a kept sound keeps its own level`);
    return { mix, levelSaid };
  }
  const rawLine = operation.levels?.[owner.piece.id] ? loudnessOver(operation.levels[owner.piece.id], [{ start: mediaSoundTime(owner.piece, start), end: mediaSoundTime(owner.piece, end) }]) : null;
  const before = Number.isFinite(owner.piece.voiceLevel) ? owner.piece.voiceLevel : VOICE_TARGET_LUFS;
  const gainStaged = Number.isFinite(owner.piece.voiceLift);
  const next = round(Math.max(-60, Math.min(36, before + shift)), 1);
  const lifted = round(next - before, 1);
  const needed = rawLine !== null ? next - rawLine : null;
  // Past 0 LUFS (before a volume under 1) or past the lift cap the file needs the gain stage.
  if (lifted > 0 && (next > 0 || gainStaged || (needed !== null && needed > liftCap(owner.piece)))) {
    const lift = needed !== null ? Math.ceil(needed * 10) / 10 + 0.1 : MAX_LEVEL_DB + lifted;
    for (const entry of kept) entry.piece.voiceLift = round(Math.max(entry.piece.voiceLift ?? 0, Math.min(GAIN_STAGE_MAX_DB, lift)), 1);
  }
  for (const entry of kept) entry.piece.voiceLevel = Math.max(-60, Math.min(Number.isFinite(entry.piece.voiceLift) ? GAIN_STAGE_MAX_DB : 0, next));
  const heard = round(next + db(volume), 1);
  let over = null;
  let bed = null;
  if (mix && Number.isFinite(mix.line) && Number.isFinite(mix.under)) {
    // The song as it plays under the line, measured on its own (the mix's rounded total minus a line
    // 20 LU over a bed reads as no music at all).
    const songCurve = music.layer ? operation.levels?.[music.layer.id] : null;
    const songLevel = songCurve ? mixOver(songCurve, songOf(scene, music.layer), null, start, end) : null;
    const bedEnergy = songCurve ? (songLevel === null ? 0 : 10 ** (songLevel / 10)) : Math.max(0, 10 ** (mix.under / 10) - 10 ** (mix.line / 10));
    bed = bedEnergy > 1e-9 ? round(10 * Math.log10(bedEnergy), 1) : null;
    const under = round(10 * Math.log10(10 ** (heard / 10) + bedEnergy), 1);
    mix = { ...mix, line: heard, under, change: Number.isFinite(mix.around) ? round(under - mix.around, 1) : mix.change };
    over = bed === null ? "music out" : round(heard - bed, 1);
  }
  levelSaid = { db: lifted, line: heard, ...(over !== null ? { over } : {}), voiceLevel: next, ...(storedShift !== null ? { kept: true } : {}) };
  notes.push(`level ${signed(lifted)} dB on this line only${storedShift !== null ? " (kept from an earlier keep_line; level:0 clears it)" : ""}: it plays at ${heard} LUFS${over === null ? " (the music is not measured under it)" : over === "music out" ? ", the music out under it" : `, ${signed(over)} LU over the song (${bed} LUFS under it)`}; stored as voiceLevel ${next}${Number.isFinite(owner.piece.voiceLift) ? ` with a ${owner.piece.voiceLift} dB gain stage` : ""}${lifted !== shift ? ` (level:${shift} was held at the limit)` : ""}`);
  if (kept.some((entry) => entry !== owner)) notes.push("the other pieces this line plays on move by the same amount");
  if (otherLine) notes.push("another line kept on this clip shares its voiceLevel and moves with it; keep_line it again with its own level to set it apart");
  return { mix, levelSaid };
}

/**
 * The receipt of a keep_line whose line came down `deltaDb` (negative) after it was placed (the peak cap):
 * mix.line, mix.under, the summary, the way taken in `ways` and the way note give the line as it now
 * plays. True when something was rewritten.
 */
export function lowerKeptLine(receipt, deltaDb) {
  if (!receipt || !(deltaDb < 0)) return false;
  let changed = false;
  if (Number.isFinite(receipt.mix?.line) && Number.isFinite(receipt.mix?.under)) {
    // The bed under the line is what the total holds besides the line; it does not move.
    const bedEnergy = Math.max(0, 10 ** (receipt.mix.under / 10) - 10 ** (receipt.mix.line / 10));
    const line = round(receipt.mix.line + deltaDb, 1);
    const under = round(10 * Math.log10(10 ** (line / 10) + bedEnergy), 1);
    const change = Number.isFinite(receipt.mix.around) ? round(under - receipt.mix.around, 1) : receipt.mix.change;
    // The leveling note gives the line as it plays: a level:<dB> moved it after the leveling, then the cap.
    const shifted = Number.isFinite(receipt.level?.db) && receipt.level.db !== 0 ? `level ${signed(receipt.level.db)} dB and ` : "";
    if (Array.isArray(receipt.notes)) receipt.notes = receipt.notes.map((note) => (typeof note === "string" ? note.replace(/^line leveled to (-?[\d.]+) LUFS/, (said, at) => (Number(at) === receipt.mix.line ? `line leveled to ${line} LUFS (the peak cap took ${round(deltaDb, 1)} dB)` : `${said} (it plays at ${line} LUFS after ${shifted}the peak cap took ${round(deltaDb, 1)} dB)`)) : note));
    receipt.mix = { ...receipt.mix, line, under, change };
    if (typeof receipt.summary === "string") receipt.summary = receipt.summary.replace(MIX_TAIL, (_, what) => formatMixTail(what, under, receipt.mix.around, change));
    changed = true;
  }
  // level:<dB> said where the line played before the cap: its numbers and note now give the line as it plays.
  if (receipt.level && Number.isFinite(receipt.level.line)) {
    const was = receipt.level;
    const now = { ...was, line: round(was.line + deltaDb, 1), voiceLevel: round(was.voiceLevel + deltaDb, 1), peakCap: round(deltaDb, 1) };
    if (typeof was.over === "number") now.over = round(was.over + deltaDb, 1);
    receipt.level = now;
    const at = (receipt.notes ?? []).findIndex((note) => typeof note === "string" && /^level [+-]?[\d.]+ dB on this line only/.test(note));
    if (at >= 0) receipt.notes[at] = receipt.notes[at].replace(`it plays at ${was.line} LUFS`, `it plays at ${now.line} LUFS after the peak cap took ${round(deltaDb, 1)} dB`)
      .replace(typeof was.over === "number" ? `${signed(was.over)} LU over the song` : /^$^/, typeof now.over === "number" ? `${signed(now.over)} LU over the song` : "")
      .replace(`stored as voiceLevel ${was.voiceLevel}`, `stored as voiceLevel ${now.voiceLevel}`);
    changed = true;
  }
  if (Number.isFinite(receipt.voiceLevel?.after)) receipt.voiceLevel = { ...receipt.voiceLevel, after: round(receipt.voiceLevel.after + deltaDb, 1) };
  const link = receipt[LEVELS];
  if (link?.ways && typeof receipt.ways === "string") {
    const key = link.way === "lift" ? "lift" : link.way === "dip" || link.way === "shared" ? "dip" : link.way === "out" ? "out" : null;
    const taken = key ? link.ways[key] : null;
    if (taken) {
      // A level:<dB> moved the line after the way was measured: the way taken gives it as it plays.
      const shift = Number.isFinite(receipt.level?.db) ? receipt.level.db : 0;
      const lowered = { ...taken, reach: round(taken.reach + shift + deltaDb, 1) };
      // Headroom is the song's loudest moment over the line and the bed together: the bed's share stays.
      const headroom = () => {
        if (taken.headroom === null || taken.headroom === undefined) return taken.headroom ?? null;
        const bed = taken.reach - taken.over; // the song under the line (LUFS)
        const before = powerSum(taken.reach, bed);
        const after = powerSum(lowered.reach, bed);
        return round(taken.headroom + before - after, 1);
      };
      if (key !== "out") Object.assign(lowered, { db: round(taken.db + shift + deltaDb, 1), over: round(taken.over + shift + deltaDb, 1), headroom: headroom() });
      if (key === "lift") Object.assign(lowered, { factor: Math.round(10 ** (lowered.db / 20) * 100) / 100, short: round(Math.max(0, LINE_OVER_BED - lowered.over), 1) });
      const note = Number.isInteger(link.note) ? receipt.notes?.[link.note] : null;
      if (typeof note === "string" && key !== "out")
        receipt.notes[link.note] = note.replace(`${taken.reach} LUFS, ${signed(taken.over)} LU over`, `${lowered.reach} LUFS, ${signed(lowered.over)} LU over`)
          .replace(`x${taken.factor} to`, `x${lowered.factor ?? taken.factor} to`)
          .replace(`the line at ${taken.reach} LUFS`, `the line at ${lowered.reach} LUFS`)
          .replace(Number.isFinite(taken.headroom) ? `, ${Math.abs(taken.headroom)} dB ${taken.headroom >= 0 ? "under" : "over"} the song's loudest moment` : /^$^/, `, ${Math.abs(lowered.headroom)} dB ${lowered.headroom >= 0 ? "under" : "over"} the song's loudest moment`);
      link.ways = { ...link.ways, [key]: lowered };
      receipt.ways = waysText(link.ways, link.level);
      changed = true;
    }
  }
  return changed;
}
