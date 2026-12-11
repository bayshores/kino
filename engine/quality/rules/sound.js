// Sound rules for what a human QC pass of a trailer heard while every check passed:
//   speech_fragment  a sound layer starts on the tail of a sentence said just before its in point
//                    ("uh, at school." after the ask was cut). speech_cut passes it: the cut falls
//                    between words, and whisper put a "?" before the tail
//   mute_word        a volume ramp that mutes or ducks a voice starts after the word it hides has
//                    begun, or comes back up before that word ends (a swear at 55.88 s, the mute at 56.06 s)
//   music_hard_stop  a song stops dead at full volume: no fade out, the music still loud there
//   no_music         a 10 s or longer video has no music (a first pass came out silent)
// And the mix, measured in LUFS once a full check has measured the files:
//   voice_under_bed     a spoken line less than 6 LU over the beds under it, or two of its words
//                       less than 3 LU over them ("your right." buried under street sound and the song)
//   bed_jump            the beds together rise more than 8 LU within 0.3 s at a cut (street sound at
//                       0.2 cut to the same street at 1.2)
//   volume_churn        a song or bed changes direction 3 times in 10 s (0.12, 0.25, 0.12, 0.25)
//   voice_level_spread  spoken lines more than 3 dB apart as heard
//   end_on_fade         the video ends on a fade while the song is still mid-phrase
// All are warnings. They read ctx.speech like the speech rules (engine/quality/rules/speech.js):
// without it (edit receipts) they do not run. music_hard_stop reads the songs' loudness
// (entries with music: true, backend/agent/quality.mjs heardSpeech).
import { animatesVolume, volumeAt } from "../../animation.js";
import { mediaPlaybackRange } from "../../playback.js";
import { cuts, sec } from "../analysis.js";
import { area, dimmedAt, intersection, visibleBoxAt } from "../model.js";
import { coveredAt, techniquesUsed } from "../techniques.js";
import { elementPlaces, SAME_PLACE } from "../returns.js";
import { ACTION_KINDS } from "../../soundActions.js";
import { blurred } from "./people.js";
import { levelBetween } from "../loudness.js";
import { SFX_SECONDS } from "./speech.js";
import { leveledVoice, sectionCues } from "../../mixLevels.js";
import { round as round3 } from "../../numbers.js";
import { HARD_STOP, volumeFall } from "../../mixReadout.js";
import {
  AUDIBLE, CHURN_SECONDS, CHURN_TURNS, DUCK_SECONDS, FADED_SHARE, FRAME, STILL_GOING,
  churnRun, measuredSongs, medianLevel,
} from "./soundMix.js";

export { speechFragment, muteWord, musicHardStop, voiceUnderBed, bedJump, volumeTurns, churnRun, voiceLevelSpread } from "./soundMix.js";

/** volume_churn: a song or bed whose volume changes direction 3 times or more within 10 s. */
export function volumeChurn(model, ctx) {
  const scene = ctx.speechScene ?? ctx.scene;
  if (!scene) return [];
  const heard = new Map((ctx.speech ?? []).map((entry) => [entry.layer?.id, entry]));
  const findings = [];
  for (const layer of scene.layers) {
    if (!animatesVolume(layer) || !layer.src || layer.enabled === false) continue;
    const entry = heard.get(layer.id);
    const voice = !entry?.music && entry?.transcript?.words?.length && leveledVoice(layer);
    if (voice || !(isMusicLayer(layer, scene, entry) || entry)) continue;
    const worst = churnRun(layer, scene);
    if (!worst) continue;
    const path = worst.map((turn) => `${round3(turn.volume)} at ${sec(turn.time)} s`).join(", ");
    findings.push({
      rule: "volume_churn", severity: "warn", layerId: layer.id, at: sec(worst[0].time), until: sec(worst.at(-1).time),
      message: `"${layer.name ?? layer.id}" changes direction ${worst.length} times in ${sec(worst.at(-1).time - worst[0].time)} s: the level churns.`,
      measured: `turns at ${path}`,
      required: `under ${CHURN_TURNS} turns in any ${CHURN_SECONDS} s (fades in and out, and a duck of ${DUCK_SECONDS} s or less under a sound effect, aside)`,
      fix: { kind: "hint", text: "Hold one level: keep_line {lift:true} keeps the song untouched under a line and lifts the line (keep_line's default does this when its dip would churn), or duck_audio {replace:true, fadeUp:<the longest gap between the lines, s>} makes one dip under the whole spoken stretch." },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- end_on_fade

// A phrase is this many beats (4 bars of 4).
const PHRASE_BEATS = 16;
// The song's own ending: its file ends within this many seconds of the out point.
const OWN_ENDING = 1;
// A ring from the song's last hit (fitMusic.js songEnding) is at most this long.
const RING_REACH = 1.5;

/** end_on_fade: the video ends with a fade while the song is still mid-phrase. */
export function endOnFade(model, ctx) {
  const scene = ctx.speechScene;
  if (!scene) return [];
  const findings = [];
  for (const { layer, sound, range } of measuredSongs(ctx, scene)) {
    // Plays to the video's end, faded there (a dead stop is music_hard_stop's).
    if (range.end < scene.duration - 0.05) continue;
    const end = scene.duration;
    const stopping = volumeAt(layer, end - 0.01);
    let earlier = 0;
    for (let time = Math.max(range.start, end - 3); time <= end - 0.3; time += FRAME) earlier = Math.max(earlier, volumeAt(layer, time));
    if (!(earlier >= AUDIBLE && stopping <= earlier * FADED_SHARE)) continue;
    // A hard stop (the volume falls in HARD_STOP s or less) within HARD_STOP s after a song onset
    // is a cut on the hit, not a fade (mixReadout.js prints it as the ending).
    const fall = volumeFall(layer, end, range.start);
    if (fall && fall.to - fall.from <= HARD_STOP + 1e-6 && onsetJustBefore(fall.from, { model, ctx, sound, range })) continue;
    const out = range.offset + (end - range.start);
    // The song's own ending is reached, or it is quiet there by itself.
    if (sound.duration - out <= OWN_ENDING) continue;
    if (levelBetween(sound, out - 0.5, out) < medianLevel(sound) - STILL_GOING) continue;
    // On a section cue, or on a phrase line of the rhythm: a fade there closes the phrase.
    if (sectionCues(ctx.cues).some((cue) => Math.abs(cue.time - end) <= 0.25)) continue;
    // fit_music's ending: a phrase end it moved the end to (song-end), or the song's last hit
    // ringing out to the end (song-ring, the volume still full on the hit).
    if ((ctx.cues ?? []).some((cue) => (/^song-end-\d+$/.test(cue.name) && Math.abs(cue.time - end) <= FRAME)
      || (/^song-ring-\d+$/.test(cue.name) && cue.time < end && end - cue.time <= RING_REACH && volumeAt(layer, cue.time) >= earlier * 0.9))) continue;
    const bpm = model.rhythm?.bpm;
    if (bpm > 0) {
      const beat = 60 / bpm;
      const phrase = beat * PHRASE_BEATS;
      const into = (((end - (model.rhythm.offset ?? 0)) % phrase) + phrase) % phrase;
      if (Math.min(into, phrase - into) <= beat) continue;
    }
    findings.push({
      rule: "end_on_fade", severity: "warn", layerId: layer.id, at: sec(end),
      message: `The video ends on a fade of "${layer.name}" while the song is mid-phrase (${sec(sound.duration - out)} s before its own ending): the end feels cut off, not finished.`,
      measured: `the song is still loud at ${sec(out)} s in its file (within ${STILL_GOING} dB of its median); the volume falls from ${round3(earlier)} to ${round3(stopping)} at the end`,
      required: "end the video on a phrase line of the song (every 4 bars; fit_music's note names the time), on a section cue or on the song's own ending, with a fade",
    });
  }
  return findings;
}
// An onset: the file's own level rises this many dB from the 0.1 s before to the 0.05 s after.
const ONSET_RISE_DB = 6;

/**
 * Whether a song onset lies within HARD_STOP s before scene time `at`: a beat or onset cue
 * (set_cues, beats), a beat of the document's rhythm, or a jump in the song file's own level.
 */
function onsetJustBefore(at, { model, ctx, sound, range }) {
  const near = (time) => time <= at + 1e-6 && at - time <= HARD_STOP + 1e-6;
  if ((ctx.cues ?? []).some((cue) => (cue.kind === "onset" || cue.kind === "beat") && near(cue.time))) return true;
  const bpm = model.rhythm?.bpm;
  if (bpm > 0) {
    const beat = 60 / bpm, offset = model.rhythm.offset ?? 0;
    if (near(offset + Math.floor((at - offset + 1e-6) / beat) * beat)) return true;
  }
  const fileAt = range.offset + (at - range.start);
  for (let time = fileAt - HARD_STOP; time <= fileAt + 1e-6; time += 0.01) {
    if (time - 0.15 < 0) continue;
    if (levelBetween(sound, time, time + 0.05) - levelBetween(sound, time - 0.15, time - 0.05) >= ONSET_RISE_DB) return true;
  }
  return false;
}

// ---------------------------------------------------------------- no_music

// A video this long or longer wants music (a silent first pass is a choice, never an accident).
const MUSIC_FROM = 10;
// A sound layer playing under this share of the video is a sound effect or a short line.
const MUSIC_SHARE = 0.3;

/**
 * The next call for a video with no music: Creative Commons soundtrack search when web search is
 * on, or kino's built-in library and the person's own track when it is off.
 */
export function noMusicFix(songSearch) {
  return songSearch
    ? 'music: library {topic:"soundtrack", search:"<mood, tempo>"} (Creative Commons) or song:"<title> by <artist>" when the person named one; measure 2 songs (library {topic:"soundtrack", measure:"<id>"}), import the best fit'
    : 'music from kino\'s library (library {topic:"music"}) or at the sound stop ask the person to send a track, name a song, or keep it silent';
}

/**
 * Whether the scene has an audio layer that can be its music: one kino hears a steady beat in
 * (a speech entry with music: true), or one playing 30% of the scene or more that is not a
 * transcribed voice. The sound stop asks it too (backend/agent/service.mjs).
 */
export function hasMusic(scene, speech = []) {
  const heard = new Map(speech.map((entry) => [entry.layer?.id, entry]));
  return scene.layers.some((layer) => isMusicLayer(layer, scene, heard.get(layer.id)));
}

/** One layer of hasMusic: `entry` is its speech entry ({music} or {transcript}), if any. */
export function isMusicLayer(layer, scene, entry = null) {
  if (layer.type !== "audio" || !layer.src || layer.enabled === false) return false;
  if (entry?.music) return true;
  if (entry?.transcript?.words?.length) return false;
  const range = mediaPlaybackRange(layer, scene.duration);
  return Boolean(range) && range.end - range.start >= scene.duration * MUSIC_SHARE;
}

/** no_music: a video of 10 s or more with no music; ctx.soundSearch (song search is available) picks the fix. */
export function noMusic(model, ctx) {
  const scene = ctx.speechScene ?? ctx.scene;
  if (!scene || !(scene.duration >= MUSIC_FROM) || hasMusic(scene, ctx.speech ?? [])) return [];
  const sounds = scene.layers.filter((layer) => layer.type === "audio" && layer.src && layer.enabled !== false).length;
  return [{
    rule: "no_music", severity: "warn", at: 0, until: sec(scene.duration),
    message: `This ${sec(scene.duration)} s video has no music${sounds ? `: its ${sounds} sound layer${sounds > 1 ? "s are" : " is"} short or voice` : ": no sound layer at all"}.`,
    measured: `${sounds} audio layer${sounds === 1 ? "" : "s"}, none a song or ${Math.round(MUSIC_SHARE * 100)}% of the video long`,
    required: `music under a video of ${MUSIC_FROM} s or more, or the person's call to keep it silent (waive_check)`,
    fix: { kind: "hint", text: noMusicFix(ctx.soundSearch) },
  }];
}

// ---------------------------------------------------------------- sfx_restraint

// Restraint (UI sound design rules applied to video): decorative sounds tire the ear when they come often or repeat, so a sound
// effect marks a visible action that lands on the song's hits, and decorative repeats go (not a ban either way:
// a cut with none at all is silent_edit's advice). A sound effect here is a short sound layer
// (under SFX_SECONDS, from speech.js, not music, not a transcribed voice).
// More than SFX_IN_STRETCH starts in any SFX_STRETCH seconds is more than one every 4 s.
const SFX_STRETCH = 16;
const SFX_IN_STRETCH = 4;
// The same file this many times or more is one sound on a repeated motion.
const SFX_REPEATS = 3;

/** sfx_restraint: sound effects more than about one every 4 s in a stretch, or one sound repeated on repeated motions. A sound on a visible action, or one file on each return of one element, is not counted. */
/** The sound effects of the scene (sound layers under SFX_SECONDS, not music, not a voice), as [{layer, at}] by time. */
export function soundEffectsOf(ctx) {
  const scene = ctx.speechScene ?? ctx.scene;
  if (!scene) return [];
  const heard = new Map((ctx.speech ?? []).map((entry) => [entry.layer?.id, entry]));
  const effects = [];
  for (const layer of scene.layers) {
    if (layer.type !== "audio" || !layer.src || layer.enabled === false || isMusicLayer(layer, scene, heard.get(layer.id))) continue;
    if (heard.get(layer.id)?.transcript?.words?.length) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (range && range.duration < SFX_SECONDS) effects.push({ layer, at: range.start, duration: range.duration });
  }
  return effects.sort((a, b) => a.at - b.at);
}

// A sound starting this close to a visible action or to an element's place is on it: its transient
// lands a little after its start (place_sounds), or a hand-placed sound sits beside the cut (the
// returns' SAME_PLACE, a guess).
const ON_PLACE = SAME_PLACE;
// place_sounds starts a sound its transient before the action (soundPlacement), so a sound whose
// first second plays over an action is on it too (a guess: the build-up of a whoosh or riser).
const LEAD_IN = 1;

/**
 * The sound effects that mark something the viewer sees, so they are not excess: one on a visible
 * action (kino's own moves, the ones place_sounds offers), and two or more plays of one file on
 * the places of one returning element (a footstep on each cut back to the same stairs).
 */
function soundsOnPurpose(model, scene, effects) {
  const near = (at, times) => times.some((time) => Math.abs(time - at) <= ON_PLACE + 1e-6);
  const actions = Object.entries(techniquesUsed(model)).filter(([tag]) => ACTION_KINDS[tag]).flatMap(([, uses]) => uses.map((use) => use.at)).filter(Number.isFinite);
  const onAction = (item) => actions.some((time) => time - item.at >= -ON_PLACE - 1e-6 && time - item.at <= Math.max(ON_PLACE, Math.min(item.duration ?? 0, LEAD_IN)) + 1e-6);
  const kept = new Set(effects.filter(onAction));
  const returns = [...elementPlaces(scene).values()];
  const bySource = new Map();
  for (const item of effects) bySource.set(item.layer.src, [...(bySource.get(item.layer.src) ?? []), item]);
  for (const list of bySource.values()) {
    for (const places of returns) {
      const on = list.filter((item) => near(item.at, places));
      if (on.length >= 2) for (const item of on) kept.add(item);
    }
  }
  return kept;
}

export function sfxRestraint(model, ctx) {
  const scene = ctx.speechScene ?? ctx.scene;
  if (!scene) return [];
  const all = soundEffectsOf(ctx);
  const onPurpose = soundsOnPurpose(model, scene, all);
  const effects = all.filter((item) => !onPurpose.has(item));
  const findings = [];
  let worst = null;
  for (let i = 0; i < effects.length; i += 1) {
    let j = i;
    while (j + 1 < effects.length && effects[j + 1].at < effects[i].at + SFX_STRETCH) j += 1;
    if (j - i + 1 > SFX_IN_STRETCH && (!worst || j - i > worst.to - worst.from)) worst = { from: i, to: j };
  }
  if (worst) {
    const list = effects.slice(worst.from, worst.to + 1);
    findings.push({
      rule: "sfx_restraint", severity: "warn", at: sec(list[0].at), until: sec(Math.min(scene.duration, list[0].at + SFX_STRETCH)),
      measured: `${list.length} sound effects in ${SFX_STRETCH} s (${list.map((item) => `${item.layer.name ?? item.layer.id} ${sec(item.at)}s`).slice(0, 6).join(", ")})`,
      required: `at most ${SFX_IN_STRETCH} in any ${SFX_STRETCH} s (about one every 4 s), each on a visible action that matters`,
      message: `${list.length} sound effects play within ${SFX_STRETCH} s; frequent decorative sounds tire the ear and none of them lands.`,
      fix: { kind: "hint", text: "Keep the sounds on visible actions that land on the song's hits (the hook, the turn, the payoff), heard but under the song; delete the decorative ones on small or repeated motions." },
    });
  }
  const bySource = new Map();
  for (const item of effects) bySource.set(item.layer.src, [...(bySource.get(item.layer.src) ?? []), item]);
  for (const [, list] of bySource) {
    if (list.length < SFX_REPEATS) continue;
    findings.push({
      rule: "sfx_restraint", severity: "warn", at: sec(list[0].at),
      measured: `one sound ${list.length} times (${list.map((item) => `${sec(item.at)}s`).slice(0, 6).join(", ")})`,
      required: `a sound under ${SFX_REPEATS} times; a decorative repeat of a motion goes, the first or the one on the payoff stays`,
      message: `${list[0].layer.name ?? "A sound effect"} plays ${list.length} times; the same sound on each repeat of a motion reads as a loop, not a moment.`,
      fix: { kind: "hint", text: "Keep the first one (or the one on the payoff) and delete the repeats." },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- silent_edit

// A video this long with a song and this many visible actions (shot cuts and designed moves) and no
// sound effect at all plays every one of them silent under the song (a guess: an owner scored a
// 38-shot trailer with a song and 0 effects 30/100 for it, 2026-11-24). Advice, never a gate.
const SILENT_FROM = 8;
const SILENT_ACTIONS = 4;
// Two actions this close are one moment (soundActions.js MERGE); a cut this close to a song hit is on it.
const SAME_MOMENT = 0.15;
const ON_HIT_FRAMES = 3;

/** silent_edit: a video of 8 s or more with music, 4 or more visible actions (cuts and designed moves) and no sound effect. Advice. */
export function silentEdit(model, ctx) {
  const scene = ctx.speechScene ?? ctx.scene;
  if (!scene || !(scene.duration >= SILENT_FROM) || !hasMusic(scene, ctx.speech ?? []) || soundEffectsOf(ctx).length) return [];
  // The designed moves place_sounds offers (soundActions.js ACTION_KINDS) and the plain shot cuts it does not.
  const found = techniquesUsed(model);
  const moments = (tags) => {
    const times = tags.flatMap((tag) => (found[tag] ?? []).map((use) => use.at)).filter(Number.isFinite).sort((a, b) => a - b);
    return times.filter((time, index) => !index || time - times[index - 1] > SAME_MOMENT);
  };
  const moves = moments(Object.keys(ACTION_KINDS));
  const plain = moments(["cut"]).filter((time) => !moves.some((move) => Math.abs(move - time) <= SAME_MOMENT));
  const count = moves.length + plain.length;
  if (count < SILENT_ACTIONS) return [];
  // place_sounds {at:"all"} sounds only the moves (and clips' measured impacts and light); a cut-led
  // edit's plain cuts and custom position or scale moves need their times (a cut on a song hit first).
  const reach = ON_HIT_FRAMES / (model.fps > 0 ? model.fps : 30) + 1e-6;
  const hits = (ctx.cues ?? []).filter((cue) => (cue?.kind === "onset" || cue?.kind === "accent") && Number.isFinite(cue.time)).map((cue) => cue.time);
  const onHit = plain.filter((time) => hits.some((hit) => Math.abs(hit - time) <= reach));
  const picks = (onHit.length ? onHit : plain).slice(0, 4);
  const timed = picks.length ? `edit {ops:[{op:"place_sounds", at:[${picks.map((time) => `{at:${time}, what:"<the sound of what happens on screen>"}`).join(", ")}]}]}` : "";
  const how = [
    moves.length ? 'place_sounds {at:"all"} sounds the designed moves on the song\'s hits' : "",
    timed ? `place_sounds does not offer plain cuts under at:"all": give their times (${onHit.length ? "cuts on a song hit" : "cuts"}): ${timed}` : "",
  ].filter(Boolean).join("; ");
  return [{
    rule: "silent_edit", severity: "info", at: 0, until: sec(scene.duration),
    message: `${count} visible actions (${plain.length} cuts, ${moves.length} designed moves) play under the song with no sound effect.`,
    measured: `${count} actions, 0 sound effects in ${sec(scene.duration)} s with music`,
    required: "sound effects on the actions that land on the song's hits, heard but under the song (or the person's call to keep it silent: waive_check)",
    fix: { kind: "hint", text: `${how ? `${how}. ` : ""}Find more sounds with library {topic:"inspire", search:"<the action in words>", kind:"sounds"}; place them on the song's hits, 0 to 5 LU under the song by kind, not every cut.` },
  }];
}

// ---------------------------------------------------------------- music_stall
// The song is at or above its middle level while the picture holds no shot: three of eight blind
// judges marked fp-8 down for the 3.6 s of a prompt typing over a dim, blurred log right after the
// drop. A shot is a clip or picture at full strength (not blurred to a backdrop, not under a dark
// full-frame tint) filling SHOT_SHARE of the frame; a cut ends a stretch. The closing stretch is
// the end card's (template_end).
const STALL = 2.5;
const SHOT_SHARE = 0.4;

export function musicStall(model, ctx) {
  const scene = ctx.speechScene;
  if (!scene || model.duration < 8) return [];
  const songs = measuredSongs(ctx, scene);
  const count = model.times.length;
  const loud = new Uint8Array(count);
  for (const { layer, sound, range } of songs) {
    const median = medianLevel(sound);
    for (let index = 0; index < count; index += 1) {
      const time = model.times[index];
      if (time < range.start || time > range.end || volumeAt(layer, time) < AUDIBLE) continue;
      const at = range.offset + (time - range.start);
      if (levelBetween(sound, at - 0.25, at + 0.25) >= median) loud[index] = 1;
    }
  }
  if (!loud.some(Boolean)) return [];
  const frame = { x0: 0, y0: 0, x1: model.width, y1: model.height };
  const whole = model.width * model.height;
  const pictures = model.items.filter((item) => (item.kind === "video" || item.kind === "image") && !item.isMask);
  const shotAt = (index) => !dimmedAt(model, index) && pictures.some((item) => item.samples.opacity[index] >= 0.5 && !blurred(item, index) && !coveredAt(model, item, index)
    && area(intersection(visibleBoxAt(model, item, index), frame)) >= SHOT_SHARE * whole);
  const cutIndexes = new Set(cuts(model).map((time) => model.times.findIndex((each) => each >= time - 1e-6)));
  const findings = [];
  let from = -1;
  const close = (to) => {
    if (from < 0) return;
    const seconds = (to - from) / model.fps;
    // A stretch that runs to the end is the closing card's.
    if (seconds >= STALL && to < count) {
      findings.push({
        rule: "music_stall", severity: "warn", at: sec(model.times[from]), until: sec(model.times[to - 1]),
        measured: `${sec(seconds)}s with the music at or above its middle level and no shot at full strength, no cut`,
        required: `under ${STALL}s: a loud stretch of the song carries a shot or a cut`,
        message: `At ${sec(model.times[from])}s the music is loud but the picture stalls for ${sec(seconds)}s (text or a dim, blurred backdrop, no cut).`,
        fix: { kind: "hint", text: "Put a shot under it at full strength, cut on the beats, or move this beat to the song's quiet part." },
      });
    }
    from = -1;
  };
  for (let index = 0; index < count; index += 1) {
    if (cutIndexes.has(index)) close(index);
    if (loud[index] && !shotAt(index)) { if (from < 0) from = index; }
    else close(index);
  }
  close(count);
  return findings;
}

// ---------------------------------------------------------------- music_turn
// The music does nothing at the story's turn: fp-8's turn sat at the same level as the stall
// before it ("never builds", "no real peak"). At each spine beat with role turn, the heard level
// (the file's level plus the volume in dB) 2 s after is within 4 dB of the 2 s before, no song
// section that fit_music placed (a song- marker cue) is within 0.5 s, and no dip of 0.5 s comes
// just before. A drop, a hush or silence all pass. Without a turn beat it says nothing.
const TURN_SIDE = 2;
const TURN_DB = 4;
const TURN_NEAR = 0.5;
const TURN_DIP = 0.5;
const TURN_DIP_DB = 6;
const TURN_STEP = 0.05;
const SILENT_DB = -60;
// Five studied edits dipped 7 to 13 dB in all before a loud moment; a duck is suggested up to about this.
const TURN_TOTAL_DB = 10;

export function musicTurn(model, ctx) {
  const scene = ctx.speechScene;
  const turns = (ctx.style?.spine ?? []).filter((beat) => beat?.role === "turn" && Number.isFinite(beat.from));
  if (!scene || !turns.length) return [];
  const songs = measuredSongs(ctx, scene);
  if (!songs.length) return [];
  // The loudest song heard at `time`, in dB (SILENT_DB when none is).
  const heardAt = (time) => {
    let level = SILENT_DB;
    for (const { layer, sound, range } of songs) {
      if (time < range.start || time >= range.end) continue;
      const volume = volumeAt(layer, time);
      if (volume <= 0) continue;
      const at = range.offset + (time - range.start);
      if (at >= sound.duration) continue;
      level = Math.max(level, levelBetween(sound, at - 0.05, at + 0.05) + 20 * Math.log10(volume));
    }
    return level;
  };
  // How many dB the song's own file drops at `time`: its median level in the 2 s before, minus its
  // lowest 0.25 s level from 1 s before up to the turn (a dip that starts at the turn is not a dip
  // "just before" it, which is what the check counts); null when the song is not playing there.
  const ownDrop = (song, time) => {
    if (!song || time < song.range.start || time >= song.range.end) return null;
    const at = song.range.offset + (time - song.range.start);
    if (at >= song.sound.duration) return null;
    const usual = levelBetween(song.sound, at - TURN_SIDE, at);
    let low = usual;
    for (let from = at - 1; from <= at - 0.25 + 1e-9; from += TURN_STEP) low = Math.min(low, levelBetween(song.sound, from, from + 0.25));
    return usual - low;
  };
  const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
  const head = songs.find((song) => !song.layer.fitMusic)?.layer ?? songs[0].layer;
  const songCues = (ctx.cues ?? []).filter((cue) => String(cue.name ?? "").startsWith("song-") && Number.isFinite(cue.time));
  // A song fit_music already cut: running it again gives the same cut (one drop, or the turn's
  // drop on a bar line away from the turn), so the hint moves the turn to a drop instead.
  const fitted = Boolean(head.fitMusic) || scene.layers.some((other) => other.fitMusic === head.id) || songCues.length > 0;
  const drops = songCues.filter((cue) => cue.name.startsWith("song-drop-"));
  const findings = [];
  for (const beat of turns) {
    const at = beat.from;
    if (songCues.some((cue) => Math.abs(cue.time - at) <= TURN_NEAR)) continue;
    const before = [], after = [];
    for (let time = Math.max(0, at - TURN_SIDE); time < at - 1e-9; time += TURN_STEP) before.push({ time, level: heardAt(time) });
    for (let time = at; time < Math.min(model.duration, at + TURN_SIDE) - 1e-9; time += TURN_STEP) after.push({ time, level: heardAt(time) });
    if (before.length < 10 || after.length < 10) continue;
    const was = median(before.map((sample) => sample.level)), now = median(after.map((sample) => sample.level));
    // No music on either side: no_music's business, not the turn's.
    if (was <= SILENT_DB && now <= SILENT_DB) continue;
    if (Math.abs(now - was) >= TURN_DB) continue;
    // A dip just before the turn (a hush, a cut-out) is a change too.
    let run = 0, dipped = false;
    for (const sample of before.filter((each) => each.time >= at - TURN_SIDE / 2)) {
      run = sample.level <= was - TURN_DIP_DB ? run + 1 : 0;
      if (run * TURN_STEP >= TURN_DIP - 1e-9) { dipped = true; break; }
    }
    if (dipped) continue;
    const nearest = [...(drops.length ? drops : songCues)].sort((a, b) => Math.abs(a.time - at) - Math.abs(b.time - at))[0];
    // The song's own dip at the turn (its file level, volume left out), so a duck adds to it instead of stacking on it.
    const own = ownDrop(songs.find((song) => song.layer === head), at);
    const dropDb = own === null ? null : Math.round(own);
    const duck = dropDb === null ? null : Math.max(0, TURN_TOTAL_DB - dropDb);
    const volumeKeys = duck === null ? "volume keys that change it at the turn"
      : duck > 0 ? `volume keys that duck it ${duck} dB for ${TURN_DIP} s just before the turn (the song drops ${dropDb} dB there; ${TURN_TOTAL_DB} dB in all, edits measured dip 7 to 13)`
        : `no duck is needed (the song already drops ${dropDb} dB there; hold that dip ${TURN_DIP} s)`;
    const hint = !fitted ? `fit_music {layer:"${head.name}"} (its drop on the payoff; then move the turn onto the song change its note names), or ${volumeKeys}.`
      : nearest ? `move the spine's turn to ${sec(nearest.time)} s (${nearest.name}) with notes brief, or ${volumeKeys}.`
        : `${volumeKeys[0].toUpperCase()}${volumeKeys.slice(1)} (the song is already fitted).`;
    findings.push({
      rule: "music_turn", severity: "warn", layerId: head.id, at: sec(at),
      message: `The turn at ${sec(at)} s: the music does not change here (${sec(Math.abs(now - was))} dB from the 2 s before to the 2 s after, no song section, no dip).`,
      measured: `${sec(was)} dB before, ${sec(now)} dB after the turn${dropDb === null ? "" : `, the song's own dip ${dropDb} dB`}`,
      required: `at the turn a song section within ${TURN_NEAR} s, a level change of ${TURN_DB} dB either way, or a dip of ${TURN_DIP} s just before`,
      fix: { kind: "hint", text: hint },
    });
  }
  return findings;
}
