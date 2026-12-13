// Export sound mixing, voice leveling, loudness curves, peak measurement, and master limiter
// planning shared by backend/export.mjs, backend/dashboard-routes.mjs, and audio checks.
import { copyFile, readFile, rename, stat } from "node:fs/promises";
import { basename, join } from "node:path";
import { animatesVolume } from "../engine/animation.js";
import { exportFrameTimes } from "../engine/exportOptions.js";
import { keptRanges } from "../engine/keepLine.js";
import { MAX_VOLUME } from "../engine/mediaTime.js";
import { leveledVoice, liftCap, loudnessOver, voiceLeveling, withOwnLevel } from "../engine/mixLevels.js";
import { mediaPlaybackRange } from "../engine/playback.js";
import { audibleRanges } from "../engine/videoSound.js";
import { analyzeAudioFile, isSoundEffect, steadyBeat } from "./audio-analysis.mjs";
import {
  LIMITER_CEILING_DB,
  LOUDNESS_TARGETS,
  PEAK_METER,
  PEAK_WINDOWS,
  askedLead,
  fitGain,
  fitLimiterCeiling,
  fitLoudness,
  limiterPlaces,
  loudMixWarning,
  loudnessGain,
  masterLimiter,
  measureMixLevels,
  measureMixWindows,
  mixLead,
  peakOver,
  peaksMayHold,
  readPeakWindows,
  referenceLead,
} from "./audio-levels.mjs";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { createLoudnessCurves, readMomentary, savedWordsOf } from "./loudness-curve.mjs";
import { highpassPlan, lowpassFilters, lowpassPlan, writeLowpassPlan } from "./lowpass-track.mjs";
import { ffmpegCommand, remembered } from "./media-probe.mjs";
import { mp4AudioArgs, resolveMp4Encoder } from "./mp4-encoders.mjs";
import { remappedSoundClip } from "./sound-remap.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";
import { cleansVoice, voiceChainFilters } from "./voice-chain.mjs";
import { trackVolumeAt, volumeTrackInput, writeVolumeTrack } from "./volume-track.mjs";
import {
  aborted,
  clamp,
  finite,
  reportMissingMedia,
  resolveLocalMediaPath,
  visibleLayerIds,
} from "./export-media.mjs";

const exportCurves = createLoudnessCurves();
const cleanedLevels = new Map();
export const CLEANED_LEVELS_KEPT = 512;
const renderBeats = new Map();

// The FFmpeg filter that numbers sound timestamps from the sample count, rounded to whole ticks.
const SAMPLE_TIMES = "asetpts=round(N/SR/TB)";

// The words of `path` heard from `offset` to `offset + length` file seconds, as [{start, end}].
async function heardWordSpans(path, offset, length) {
  const words = await savedWordsOf(path);
  return (words ?? []).filter((word) => word.end > offset && word.start < offset + length && word.end > word.start)
    .map((word) => ({ start: Math.max(offset, word.start), end: Math.min(offset + length, word.end) }));
}

function clipLeveling(leveling, shift = 0) {
  if (!leveling) return null;
  if (leveling.lines) return { levelDb: leveling.gain, levelLines: leveling.lines.map((line) => ({ ...line, from: line.from - shift, to: line.to - shift })) };
  return Math.abs(leveling.gain) < 0.1 ? null : { levelDb: leveling.gain };
}

/**
 * The leveling of a clip of `path` playing `offset` to `offset + length` file seconds, or null:
 * { levelDb, levelLines? } (engine/mixLevels.js voiceLeveling).
 */
export async function voiceLevelDb(path, offset, length, { curves = exportCurves, signal, target, spans: given, own = [], maxDb } = {}) {
  const spans = given ?? await heardWordSpans(path, offset, length);
  if (!spans.length) return null;
  const curve = await curves.get(path, signal).catch(() => null);
  return clipLeveling(withOwnLevel(voiceLeveling(curve, spans, target, maxDb), own), offset);
}

function keptLineLevel(layer, clip, length) {
  const offset = clip.offset ?? 0;
  const inFile = (ranges) => ranges
    .map((range) => ({ start: Math.max(offset, offset + range.start - clip.start), end: Math.min(offset + length, offset + range.end - clip.start) }))
    .filter((span) => span.end > span.start);
  const ranges = keptRanges(layer);
  const own = inFile(ranges.filter((range) => range.sound));
  const spans = Number.isFinite(layer.voiceLevel) ? inFile(ranges.filter((range) => !range.sound)) : [];
  return { ...(spans.length ? { target: layer.voiceLevel, spans, maxDb: liftCap(layer) } : {}), ...(own.length ? { own } : {}) };
}

/**
 * The leveling gain (dB) of a spoken clip after the voice cleanup chain (voice-chain.mjs), or null.
 * Returns { chain, leveling }.
 */
export async function cleanedVoiceLevel(path, offset, length, { curves = exportCurves, signal, target, spans: given, own = [], maxDb } = {}) {
  const spans = given ?? await heardWordSpans(path, offset, length);
  if (!spans.length) return null;
  const curve = await curves.get(path, signal).catch(() => null);
  const chain = voiceChainFilters(loudnessOver(curve, spans));
  const file = await stat(path).catch(() => null);
  const key = JSON.stringify([path, file?.size, file?.mtimeMs, offset, length, chain, target ?? null, given ?? null, own.length ? own : null, maxDb ?? null]);
  if (!cleanedLevels.has(key)) {
    const printed = await runProcess(ffmpegCommand(), ["-hide_banner", "-nostdin", "-loglevel", "error", "-ss", String(offset), "-t", String(length), "-i", path,
      "-map", "0:a:0", "-vn", "-af", `${chain},ebur128=metadata=1,ametadata=mode=print:file=-`, "-f", "null", "-"], signal);
    const cleaned = readMomentary(printed);
    const onClip = (list) => list.map((span) => ({ start: span.start - offset, end: span.end - offset }));
    cleanedLevels.set(key, clipLeveling(withOwnLevel(voiceLeveling(cleaned, onClip(spans), target, maxDb), onClip(own))));
    if (cleanedLevels.size > CLEANED_LEVELS_KEPT) cleanedLevels.delete(cleanedLevels.keys().next().value);
  }
  return { chain, leveling: cleanedLevels.get(key) };
}

async function isSongFile(path, { analyze = false } = {}) {
  try {
    if (await isSoundEffect(path)) return false;
    try { return steadyBeat(JSON.parse(await readFile(`${path}.beats`, "utf8"))); } catch { if (!analyze) return false; }
    if (await savedWordsOf(path)) return false;
    const file = await stat(path);
    const key = `${path}:${file.size}:${file.mtimeMs}`;
    if (!renderBeats.has(key)) {
      renderBeats.set(key, analyzeAudioFile(path).then(steadyBeat, () => false));
      if (renderBeats.size > 64) renderBeats.delete(renderBeats.keys().next().value);
    }
    return await renderBeats.get(key);
  } catch { return false; }
}

async function spokenSeconds(path, offset, length, kept) {
  const spans = kept.spans ?? await heardWordSpans(path, offset, length);
  return spans.reduce((sum, span) => sum + Math.max(0, span.end - span.start), 0);
}

async function audioSampleRate(path, signal) {
  const ffprobe = process.env.KINO_FFPROBE ?? process.env.OPEN_MOTION_FFPROBE ?? "ffprobe";
  const result = await remembered("sample-rate", path, () => runProcess(ffprobe,
    ["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=sample_rate", "-of", "csv=p=0", path], signal));
  const rate = Number.parseInt(result, 10);
  if (!(rate > 0)) throw new Error(`Could not read the sample rate of ${basename(path)}.`);
  return rate;
}

async function audioChannelCount(path, signal) {
  const ffprobe = process.env.KINO_FFPROBE ?? process.env.OPEN_MOTION_FFPROBE ?? "ffprobe";
  const result = await remembered("channels", path, () => runProcess(ffprobe,
    ["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=channels", "-of", "csv=p=0", path], signal));
  return Number.parseInt(result, 10) || 0;
}

/** How many seconds of a clip play in an export `duration` seconds long. */
function clipLength(audio, duration) {
  return Math.min(audio.duration > 0 ? audio.duration : duration, duration - audio.start);
}

/** The sounds an export can hear: they start before its end and are not muted. */
export function audibleClips(audioInputs, duration, start = 0) {
  const end = start + duration;
  return audioInputs.filter((audio) => audio.start < end && audio.volume > 0 &&
    (start === 0 || audio.start + clipLength(audio, end) > start));
}

/** The FFmpeg inputs that audioMixGraph reads: every clip's file, then each clip's volume track. */
export function audioInputArgs(clips) {
  return [
    ...clips.flatMap((audio) => ["-i", audio.path]),
    ...clips.filter((audio) => audio.volumeTrack).flatMap((audio) => volumeTrackInput(audio.volumeTrack)),
  ];
}

function levelFilters(audio) {
  if (audio.levelLines?.length) {
    return audio.levelLines.map(({ from, to, gain }) => {
      const when = [Number.isFinite(from) ? `gte(t,${from})` : null, Number.isFinite(to) ? `lt(t,${to})` : null].filter(Boolean).join("*") || "1";
      return `,volume=${gain}dB:enable='${when}'`;
    }).join("");
  }
  return audio.levelDb ? `,volume=${audio.levelDb}dB` : "";
}

/**
 * The FFmpeg filter graph that sums an export's sound, from the inputs audioInputArgs lists.
 * `firstInput` is the FFmpeg input number of the first clip.
 */
export function audioMixGraph(clips, duration, format, firstInput, start = 0) {
  let nextTrack = firstInput + clips.length;
  const filters = clips.map((audio, index) => {
    const clipDuration = clipLength(audio, start + duration);
    const delay = Math.round(audio.start * 1000);
    const toStereo = format === "mp4" && audio.channels === 1;
    const channels = toStereo ? "pan=stereo|c0=c0|c1=c0," : "";
    const source = `[${index + firstInput}:a:0]${channels}atrim=start=${audio.offset ?? 0}:duration=${clipDuration},asetpts=PTS-STARTPTS` +
      (audio.voiceChain ? `,${audio.voiceChain}` : "") + levelFilters(audio) + lowpassFilters(audio.lowpass) + lowpassFilters(audio.highpass);
    const placed = `adelay=${delay}:all=1,${SAMPLE_TIMES}[a${index}]`;
    if (!audio.volumeTrack) return `${source},volume=${audio.volume},${placed}`;
    const count = toStereo ? 2 : audio.channels;
    const copies = Array.from({ length: count }, (_, channel) => `c${channel}=c0`).join("|");
    const track = `[${nextTrack++}:a:0]aresample=${audio.volumeTrack.sampleRate},pan=${count}c|${copies}[v${index}]`;
    return `${source}[s${index}];${track};[s${index}][v${index}]amultiply,${placed}`;
  });
  const sources = clips.map((_, index) => `[a${index}]`).join("");
  const trim = start > 0 ? `atrim=start=${start}:duration=${duration},asetpts=PTS-STARTPTS` : `atrim=duration=${duration}`;
  filters.push(`${sources}amix=inputs=${clips.length}:duration=longest:dropout_transition=0:normalize=0,${trim}`);
  return filters.join(";");
}

/** The FFmpeg arguments that encode an export's sound. */
export function audioCodecArgs(format, options) {
  if (format === "mp4") return mp4AudioArgs(options.mp4Encoder, options.mp4AacCodec);
  if (format === "webm") return ["-c:a", "libopus"];
  return ["-c:a", "pcm_s16le"];
}

/** Builds a clip finisher with its layer's volume, filters, voice cleanup/leveling, and tracks. */
export function soundClipMaker(directory, sceneDuration, signal, { lead = true } = {}) {
  let volumeTracks = 0;
  let speedClips = 0;
  let lowpasses = 0;
  let highpasses = 0;
  return async (layer, clip) => {
    const volume = clamp(layer.volume ?? 1, 0, MAX_VOLUME);
    if (clip.remapped && (volume > 0 || animatesVolume(layer)))
      clip = await remappedSoundClip(layer, clip, { directory, index: speedClips++, sampleRate: await audioSampleRate(clip.path, signal), signal });
    clip = { ...clip, layerId: layer.id };
    const length = clipLength(clip, sceneDuration);
    const lowpass = await writeLowpassPlan(join(directory, `lowpass-${lowpasses}.txt`), lowpassPlan(layer, clip.start, length, `lp${lowpasses++}`));
    if (lowpass) clip = { ...clip, lowpass };
    const highpass = await writeLowpassPlan(join(directory, `highpass-${highpasses}.txt`), highpassPlan(layer, clip.start, length, `hp${highpasses++}`));
    if (highpass) clip = { ...clip, highpass };
    const spoken = !clip.remapped && !clip.source && leveledVoice(layer);
    const kept = spoken ? keptLineLevel(layer, clip, length) : {};
    const cleaned = spoken && cleansVoice(layer) ? await cleanedVoiceLevel(clip.path, clip.offset ?? 0, length, { signal, ...kept }) : null;
    const leveling = cleaned ? cleaned.leveling : spoken ? await voiceLevelDb(clip.path, clip.offset ?? 0, length, { signal, ...kept }) : null;
    if (cleaned) clip = { ...clip, voiceChain: cleaned.chain };
    if (leveling) clip = { ...clip, ...leveling };
    if (!lead) { /* live playback: nothing to read */ }
    else if (await isSongFile(clip.source?.path ?? clip.path, { analyze: layer.type === "audio" })) clip = { ...clip, song: true };
    else if (spoken) clip = { ...clip, voiceSeconds: await spokenSeconds(clip.path, clip.offset ?? 0, length, kept) };
    if (!animatesVolume(layer)) return { ...clip, volume };
    const track = await writeVolumeTrack(join(directory, `volume-${volumeTracks++}.f32`), layer, clip.start, length);
    return { ...clip, volume: track.peak, volumeTrack: { ...track, sampleRate: await audioSampleRate(clip.path, signal) } };
  };
}

export async function videoSoundClips(layers, layer, path, sceneDuration, { signal, soundClip, soundStart = 0 }) {
  const ranges = audibleRanges(layers, layer, sceneDuration).filter((range) => soundStart === 0 || range.end > soundStart);
  const channels = ranges.length ? await audioChannelCount(path, signal) : 0;
  const clips = [];
  if (channels)
    for (const range of ranges)
      clips.push(await soundClip(layer, { name: layer.name ?? layer.id, path, channels, ...range }));
  return clips;
}

export async function audioLayerSoundClips(layer, mediaRoot, sceneDuration, { signal, soundClip, soundStart = 0 }) {
  const source = () => resolveLocalMediaPath(layer.src, mediaRoot, `Audio layer “${layer.name ?? layer.id}”`);
  const originalPath = soundStart === 0 ? await source() : null;
  const range = mediaPlaybackRange(layer, sceneDuration);
  if (!range || (soundStart > 0 && range.end <= soundStart)) return [];
  const path = originalPath ?? await source();
  const channels = await audioChannelCount(path, signal);
  if (!channels) throw new Error(`Audio layer “${layer.name ?? layer.id}” contains no readable audio stream.`);
  return [await soundClip(layer, { name: layer.name ?? layer.id, path, channels, ...range })];
}

/**
 * The sound clips a video export of `scene` mixes, collected without preparing any pictures.
 * Used for live dashboard playback (`lead: false`), checks, and segmented MP4 exports (`lead: true`).
 */
export async function sceneSoundClips(scene, { mediaRoot, directory, duration, soundStart = 0, signal, warnings = [], lead = false }) {
  const soundClip = soundClipMaker(directory, duration, signal, { lead });
  const renderedIds = visibleLayerIds(scene);
  const clips = [];
  for (const layer of scene.layers) {
    if (layer.visible === false || !renderedIds.has(layer.id) || !layer.src) continue;
    if (layer.type === "video") {
      let path;
      try {
        path = await resolveLocalMediaPath(layer.src, mediaRoot, `Video layer “${layer.name ?? layer.id}”`);
      } catch (error) {
        aborted(signal);
        if (!reportMissingMedia(layer, error, warnings)) throw error;
        continue;
      }
      clips.push(...await videoSoundClips(scene.layers, layer, path, duration, { signal, soundClip, soundStart }));
    } else if (layer.type === "audio") {
      clips.push(...await audioLayerSoundClips(layer, mediaRoot, duration, { signal, soundClip, soundStart }));
    }
  }
  return clips;
}

/** How long an MP4 export of `scene` at `fps` lasts, in seconds: its whole frames. */
export function soundMixDuration(scene, fps) {
  return exportFrameTimes(Math.max(1 / fps, finite(scene.duration, 1)), fps, { format: "mp4" }).length / fps;
}

/** FFmpeg arguments that write the MP4 export's sound mix to `output` as a 48 kHz stereo WAV. */
export function soundMixArgs(clips, duration, output) {
  const heard = audibleClips(clips, duration);
  if (!heard.length) return null;
  const graph = `${audioMixGraph(heard, duration, "mp4", 0)},${masterLimiter()},${SAMPLE_TIMES},apad=whole_dur=${duration}[sound]`;
  return ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", ...audioInputArgs(heard),
    "-filter_complex", graph, "-map", "[sound]", "-t", String(duration), "-ac", "2", "-c:a", "pcm_s16le", "-f", "wav", output];
}

/** The loudness of the MP4 export's mix every 0.1 s as [{t, m, s, tp?}]. */
export async function soundCurve(clips, duration, signal, { gainDb = null, ceiling = undefined } = {}) {
  const heard = audibleClips(clips, duration);
  if (!heard.length) return [];
  const rendered = Number.isFinite(gainDb) ? `volume=${gainDb}dB,${masterLimiter(ceiling)},` : "";
  const graph = `${audioMixGraph(heard, duration, "mp4", 0)},${rendered}${SAMPLE_TIMES},apad=whole_dur=${duration},ebur128=peak=true:metadata=1,ametadata=mode=print:file=-`;
  const printed = await runProcess(ffmpegCommand(), ["-hide_banner", "-nostdin", "-loglevel", "error", ...audioInputArgs(heard),
    "-filter_complex", graph, "-t", String(duration), "-f", "null", "-"], signal);
  const curve = [];
  let point = null;
  for (const line of printed.split("\n")) {
    const frame = /pts_time:(\S+)/.exec(line);
    if (frame) { point = { t: Number(frame[1]), m: -70, s: -70 }; curve.push(point); continue; }
    const value = /^lavfi\.r128\.([MS])=(\S+)/.exec(line);
    if (point && value) point[value[1].toLowerCase()] = Math.max(-70, Number(value[2]) || -70);
    const peak = /^lavfi\.r128\.true_peaks?(?:_ch\d+)?=(\S+)/.exec(line);
    if (point && peak && Number(peak[1]) > 0) point.tp = Math.max(point.tp ?? -Infinity, Math.round(200 * Math.log10(Number(peak[1]))) / 10);
  }
  return curve;
}

function withoutReferences(lead, refs = []) {
  const unmeasured = (refs ?? []).filter((ref) => !Number.isFinite(ref?.lufs)).map((ref) => ref.id);
  const note = !unmeasured.length ? "no saved reference with measured loudness"
    : `no saved reference with measured loudness (${unmeasured.length} saved without it; library {topic:"inspire", name:"measure ${unmeasured[0]}"} measures one)`;
  return { ...lead, why: [lead.why, note].filter(Boolean).join("; ") };
}

async function autoLoudness(clips, duration, start, signal) {
  const files = new Map();
  let voiceSeconds = 0;
  for (const clip of clips) {
    voiceSeconds += clip.voiceSeconds ?? 0;
    if (!clip.song) continue;
    const path = clip.source?.path ?? clip.path;
    const from = Math.max(clip.start, start);
    const to = clip.start + clipLength(clip, start + duration);
    if (!(to > from)) continue;
    const origin = (clip.source ? clip.source.offset : clip.offset) ?? 0;
    const file = files.get(path) ?? { seconds: 0, volume: 0, spans: [] };
    file.seconds += to - from;
    file.volume = Math.max(file.volume, clip.volume);
    file.spans.push({ start: origin + from - clip.start, end: origin + to - clip.start });
    files.set(path, file);
  }
  const songs = [];
  for (const [path, file] of files) {
    const curve = await exportCurves.get(path, signal).catch(() => null);
    songs.push({ seconds: file.seconds, volume: file.volume, lufs: loudnessOver(curve, file.spans) });
  }
  return mixLead({ duration, songs, voiceSeconds });
}

function shiftedLimiterSummary(windows, gainDb) {
  const shifted = limiterPlaces(windows, { ceiling: LIMITER_CEILING_DB - gainDb });
  const worst = shifted.reduce((most, place) => (!most || place.overDb > most.overDb ? place : most), null);
  return { places: shifted.length, worst: worst ? { at: worst.at, overDb: worst.overDb } : null };
}

/** Measures where the mix of `clips` passes the master limiter, plus auto-loudness and heard curve. */
export async function measureMixPeaks(clips, duration, signal, { perLayer = false, references = [], heard: readHeard = false } = {}) {
  const heard = audibleClips(clips, duration);
  if (!heard.length) return null;
  const printed = await runProcess(ffmpegCommand(), ["-hide_banner", "-nostdin", "-loglevel", "error", ...audioInputArgs(heard),
    "-filter_complex", `${audioMixGraph(heard, duration, "mp4", 0)},${PEAK_METER}`, "-f", "null", "-"], signal);
  const { integratedLufs, truePeakDbtp, windows } = readPeakWindows(printed);
  const limitedLufs = truePeakDbtp === null ? null
    : (await measureMixLevels(audioInputArgs(heard), `${audioMixGraph(heard, duration, "mp4", 0)},${masterLimiter()}`, signal)).integratedLufs;
  const places = limiterPlaces(windows).map((place) => ({ ...place,
    playing: heard.filter((clip) => clip.start < place.at + 0.1 && clip.end > place.at)
      .map((clip) => ({ name: clip.name, layerId: clip.layerId, volume: clip.volumeTrack ? trackVolumeAt(clip, place.at) : clip.volume })) }));
  if (perLayer) {
    const shared = new Set(places.filter((place) => new Set(place.playing.map((clip) => clip.layerId)).size > 1)
      .flatMap((place) => place.playing.map((clip) => clip.layerId)));
    const until = Math.min(duration, Math.max(0, ...places.map((place) => place.to)) + 0.1);
    for (const layerId of shared) {
      const own = await measurePeakWindows(heard.filter((clip) => clip.layerId === layerId), until, signal);
      for (const place of places) {
        const peak = peakOver(own, place.from, place.to);
        for (const clip of place.playing) if (clip.layerId === layerId) clip.peakDbfs = peak;
      }
    }
    const rests = new Map();
    for (const place of places) {
      const sorted = [...new Map(place.playing.map((clip) => [clip.layerId, clip.peakDbfs ?? -Infinity]))].sort((a, b) => b[1] - a[1]).map(([id]) => id);
      if (sorted.length < 3) continue;
      place.restDbfs = [];
      for (let count = 1; count <= sorted.length - 2; count += 1) {
        const out = new Set(sorted.slice(0, count));
        const key = [...out].sort().join(" ");
        if (!rests.has(key)) rests.set(key, await measurePeakWindows(heard.filter((clip) => !out.has(clip.layerId)), until, signal));
        place.restDbfs.push(peakOver(rests.get(key), place.from, place.to));
      }
    }
  }
  const lead = referenceLead(references) ?? await autoLoudness(heard, duration, 0, signal);
  const gain = loudnessGain({ integratedLufs, truePeakDbtp, loudestAt: null, windows }, lead.target, 0, lead.targetLufs, lead.why);
  let auto = gain ? {
    target: gain.target, targetLufs: gain.targetLufs, gainDb: gain.gainDb, held: gain.held,
    ...shiftedLimiterSummary(windows, gain.gainDb), ...(gain.why ? { why: gain.why } : {}),
  } : null;
  let rendered = null;
  if (readHeard && gain) {
    const directory = await makeTempFolder("kino-heard-");
    let fitted;
    try {
      const encoder = await resolveMp4Encoder(undefined, { width: 1920, height: 1080, fps: 30 }, { signal }).catch(() => null);
      const codecArgs = encoder ? mp4AudioArgs(encoder.id, encoder.aacCodec) : mp4AudioArgs("mp4.alt");
      const graph = audioMixGraph(heard, duration, "mp4", 0);
      fitted = await fitGain({ integratedLufs, truePeakDbtp, loudestAt: null, windows }, lead.target, lead,
        (loudness) => fitLimiterCeiling(audioInputArgs(heard), `${graph},${loudness.filter}`, { codecArgs, format: "mp4", directory, signal }));
    } finally { await removeTempFolder(directory); }
    const ceiling = fitted.ceiling;
    rendered = { gainDb: fitted.loudness.gainDb, first: fitted.first, trials: fitted.trials, ceiling, windows: await soundCurve(heard, duration, signal, { gainDb: fitted.loudness.gainDb, ceiling }) };
    if (auto && rendered.gainDb !== auto.gainDb) {
      auto = { ...auto, gainDb: rendered.gainDb, first: rendered.first, trials: rendered.trials, held: fitted.loudness.held, ...shiftedLimiterSummary(windows, rendered.gainDb) };
    }
  } else if (readHeard) rendered = { gainDb: 0, windows: await soundCurve(heard, duration, signal, { gainDb: 0 }) };
  return { integratedLufs, truePeakDbtp, limitedLufs, places, auto, windows, ...(rendered ? { heard: rendered } : {}) };
}

/** The peak (dBFS, 192 kHz limiter copy) of each 0.1 s of the mix over `duration` seconds. */
export async function measurePeakWindows(clips, duration, signal) {
  const heard = audibleClips(clips, duration);
  if (!heard.length) return [];
  const printed = await runProcess(ffmpegCommand(), ["-hide_banner", "-nostdin", "-loglevel", "error", ...audioInputArgs(heard),
    "-filter_complex", `${audioMixGraph(heard, duration, "mp4", 0)},${PEAK_WINDOWS}`, "-f", "null", "-"], signal);
  return readPeakWindows(printed).windows;
}

async function planMasterLimiter(audioInputs, duration, format, options, directory, signal) {
  const start = options.audioStart ?? 0;
  const clips = audibleClips(audioInputs, duration, start);
  const inputs = audioInputArgs(clips);
  const graph = audioMixGraph(clips, duration, format, 0, start);
  const levels = await measureMixLevels(inputs, graph, signal);
  const lead = typeof options.loudness === "number" ? askedLead(options.loudness)
    : options.loudness === "auto" ? referenceLead(options.referenceLoudness) ?? withoutReferences(await autoLoudness(clips, duration, start, signal), options.referenceLoudness) : null;
  if (peaksMayHold(levels, lead ? lead.targetLufs : LOUDNESS_TARGETS[options.loudness])) levels.windows = await measureMixWindows(inputs, graph, signal);
  const sound = await fitLoudness(inputs, graph, levels, lead ? lead.target : options.loudness, { codecArgs: audioCodecArgs(format, options), format, directory, signal }, lead ?? {});
  const { loudness } = sound;
  const sceneLevels = { ...levels, loudestAt: levels.loudestAt === null ? null : levels.loudestAt + start };
  const named = clips.map((clip) => clip.volumeTrack && sceneLevels.loudestAt !== null
    ? { ...clip, volume: trackVolumeAt(clip, sceneLevels.loudestAt) } : clip);
  return { ceiling: sound.ceiling, loudness, warning: loudness ? null : loudMixWarning(sceneLevels, named, sound) };
}

/** Plans the master limiter and loudness gain of a movie's sound; records any warning in `warnings`. */
export async function fitSound(audio, duration, format, options, directory, signal, warnings) {
  try {
    const limiter = await planMasterLimiter(audio, duration, format, options, directory, signal);
    let loudness, loudnessFilter;
    if (limiter.loudness) {
      loudnessFilter = limiter.loudness.filter;
      const { target, targetLufs, gainDb, held, loudestAt, why, limiting, heldBy } = limiter.loudness;
      loudness = { target, targetLufs, gainDb, held, loudestAt, ...(why ? { why } : {}), ...(limiting ? { limiting } : {}), ...(heldBy ? { heldBy } : {}) };
    }
    if (limiter.warning) warnings.push(limiter.warning);
    return { limiterCeiling: limiter.ceiling, loudnessFilter, loudness };
  } catch (error) {
    aborted(signal);
    warnings.push({ code: "audio-level-unmeasured", message: `The sound mix could not be measured, so the master limiter kept its first ceiling: ${error.message.slice(0, 200)}` });
    return {};
  }
}

/**
 * Replaces the audio track of an already-rendered MP4 clip (`inputPath`) with a freshly mixed
 * scene sound track leveled to `loudness` (LUFS), copying the video stream without re-rendering
 * any video frames. Returns true when audio was remuxed, false when the clip has no audible sound.
 */
export async function remuxSceneSound(scene, { inputPath, outputPath = inputPath, from = 0, to = null, fps = 30, loudness }, { mediaRoot, signal } = {}) {
  const sceneDuration = Math.max(1 / fps, finite(scene.duration, 1));
  const allTimes = exportFrameTimes(sceneDuration, fps, { format: "mp4" });
  const first = Math.max(0, Math.round(from * fps));
  const wantedEnd = to == null ? sceneDuration : to;
  const count = Math.max(1, Math.round((wantedEnd - from) * fps));
  const frameCount = Math.max(1, allTimes.slice(first, first + count).length);
  const audioStart = first / fps;
  const clipDuration = frameCount / fps;
  const soundDuration = audioStart + clipDuration;
  const directory = await makeTempFolder("kino-remux-");
  try {
    const warnings = [];
    const clips = await sceneSoundClips(scene, { mediaRoot, directory, duration: soundDuration, soundStart: audioStart, signal, warnings });
    const audio = audibleClips(clips, clipDuration, audioStart);
    if (!audio.length) return false;
    const encoder = await resolveMp4Encoder().catch(() => null);
    const codecOptions = encoder ? { mp4Encoder: encoder.id, mp4AacCodec: encoder.aacCodec } : {};
    const fitted = await fitSound(audio, clipDuration, "mp4", { ...codecOptions, loudness, audioStart }, directory, signal, warnings);
    const gain = fitted.loudnessFilter ? `${fitted.loudnessFilter},` : "";
    const remuxed = join(directory, "leveled.mp4");
    await runProcess(ffmpegCommand(), [
      "-hide_banner", "-loglevel", "error", "-y",
      "-i", inputPath,
      ...audioInputArgs(audio),
      "-t", String(clipDuration),
      "-map", "0:v:0",
      "-filter_complex", `${audioMixGraph(audio, clipDuration, "mp4", 1, audioStart)},${gain}${masterLimiter(fitted.limiterCeiling)}[audio]`,
      "-map", "[audio]",
      "-c:v", "copy",
      ...audioCodecArgs("mp4", codecOptions),
      "-movflags", "+faststart",
      "-f", "mp4",
      remuxed,
    ], signal);
    try {
      await rename(remuxed, outputPath);
    } catch (error) {
      if (error?.code !== "EXDEV") throw error;
      await copyFile(remuxed, outputPath);
    }
    return true;
  } finally {
    await removeTempFolder(directory);
  }
}
