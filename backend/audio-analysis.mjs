// Beat and onset analysis of an uploaded audio or video file. FFmpeg decodes the first audio
// track to mono 22,050 Hz samples on the same timeline as the waveform (audio-peaks.mjs), and
// engine/beatDetection.js finds the beats. Results are saved next to the upload as a .beats file,
// so the same file is analysed once. Nothing leaves this computer.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { readFile, rename, rm, writeFile } from "node:fs/promises";
import { BEAT_ANALYSIS_VERSION, analyzeBeats } from "../engine/beatDetection.js";
import { ffmpegCommand } from "./media-probe.mjs";
import { endWithService } from "./child-exit.mjs";
import { lowerIfBackground } from "./render-activity.mjs";
import { heavyDecodeSlot } from "./process-slots.mjs";
import { MAX_TIME } from "../engine/schema.js";

export const ANALYSIS_SAMPLE_RATE = 22_050;
/** Only the first ten minutes of a file are analysed: the longest scene (MAX_TIME in engine/schema.js). */
export const MAX_ANALYSIS_SECONDS = MAX_TIME;

/**
 * Decodes the first audio track of `filename` to mono samples. Rejects with a plain reason.
 * One full decode runs at a time in this process (process-slots.mjs): beats and transcripts of
 * many files queue here instead of each starting FFmpeg.
 */
export function decodeMono(filename, options = {}) {
  return heavyDecodeSlot(() => decodeMonoNow(filename, options));
}

// mix: an FFmpeg filter that makes the mono copy first (voice/isolate.mjs monoMix, the channels'
// average); without it FFmpeg's own stereo-to-mono mix adds the channels at 71% each.
function decodeMonoNow(filename, { command = ffmpegCommand(), timeoutMs = 120_000, sampleRate = ANALYSIS_SAMPLE_RATE, mix = "" } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, [
      "-nostdin", "-hide_banner", "-loglevel", "error", "-threads", "1", "-copyts", "-start_at_zero", "-i", filename,
      "-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-map_metadata", "-1",
      "-af", `${mix ? `${mix},` : ""}aresample=${sampleRate}:async=1:first_pts=0:min_hard_comp=0.001`,
      "-t", String(MAX_ANALYSIS_SECONDS), "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1",
    ], { shell: false, stdio: ["ignore", "pipe", "pipe"] });
    endWithService(child);
    lowerIfBackground(child);
    const chunks = [];
    let stderr = "";
    let timedOut = false;
    const timeout = setTimeout(() => { timedOut = true; child.kill("SIGKILL"); }, timeoutMs);
    timeout.unref?.();
    child.stdout.on("data", (chunk) => chunks.push(chunk));
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => { stderr = `${stderr}${chunk}`.slice(-4000); });
    child.once("error", (error) => {
      clearTimeout(timeout);
      reject(new Error(error.code === "ENOENT" ? "FFmpeg is not installed, so the sound cannot be analysed." : `FFmpeg could not start: ${error.message}`));
    });
    child.once("close", (code) => {
      clearTimeout(timeout);
      if (timedOut) return reject(new Error("Analysing the sound took longer than two minutes."));
      if (code !== 0) return reject(new Error(/matches no streams|does not contain any stream/i.test(stderr) ? "The file has no sound." : "FFmpeg could not decode the sound."));
      const bytes = Buffer.concat(chunks);
      const samples = new Float32Array(Math.floor(bytes.length / 4));
      for (let i = 0; i < samples.length; i += 1) samples[i] = bytes.readFloatLE(i * 4);
      resolve({ samples, sampleRate });
    });
  });
}

/** Decodes and analyses one file (no cache). */
export async function analyzeAudioFile(filename, options = {}) {
  const { samples, sampleRate } = await decodeMono(filename, options);
  if (!samples.length) throw new Error("The file has no sound.");
  return analyzeBeats(samples, sampleRate);
}

// A layer named as music ("music", "song", "soundtrack bed") is music.
const MUSIC_NAME = /\b(music|song|soundtrack|bgm|instrumental)\b/i;
// Speech gets a beat grid too: measured 2026-10-29, voices (say, a leveled app voice) scored 0.30
// to 0.58 and songs 0.71 to 0.91, so a song needs more than the grid's own 0.5 ("check it by ear").
const SONG_CONFIDENCE = 0.65;
/** A song: a tempo the beat analysis is sure of, beyond what a speaking voice reaches. */
export const steadyBeat = (beats) => Number(beats?.bpm) > 0 && Number(beats?.confidence ?? 1) >= SONG_CONFIDENCE;

// A file kino took from a song search (music:<id> library track, yt:<id> YouTube song) and then
// measured as a song (.song sidecar) with a beat grid is music whatever its vocals: a sung chorus
// can score a low beat confidence (Espresso: 0.4) and its transcript is the lyrics, not a voice.
const SONG_CREDIT = /^(music|yt):/;
/** Whether `beats` (the parsed .beats of `file`) plus the file's .song sidecar and credit say it is a found song. */
export async function foundSong(file, beats) {
  if (!(Number(beats?.bpm) > 0) || !existsSync(`${file}.song`)) return false;
  try { return SONG_CREDIT.test(JSON.parse(await readFile(`${file}.json`, "utf8"))?.credit?.id ?? ""); } catch { return false; }
}

/**
 * Whether `file` is a sound effect from kino's sound library (its media record's credit is
 * sfx:<id>): no words to transcribe and not a song, even when it repeats steadily (typing).
 */
export async function isSoundEffect(file) {
  try { return /^sfx:/.test(JSON.parse(await readFile(`${file}.json`, "utf8"))?.credit?.id ?? ""); } catch { return false; }
}

/**
 * Whether the sound of `layer` (playing `file`) is music, so it is never transcribed: its name says
 * so, or its saved .beats has a steady beat. With `listen` (a full check), an audio layer with no
 * .beats yet is analyzed once by `beats` (a createBeatAnalysisCache: a few seconds, kept for
 * detect_beats and fit_music), where whisper would take half a minute or more on a song.
 */
export async function soundIsMusic(layer, file, { listen = false, beats = null } = {}) {
  if (MUSIC_NAME.test(String(layer?.name ?? ""))) return true;
  if (await isSoundEffect(file)) return false;
  let saved = null;
  try { saved = JSON.parse(await readFile(`${file}.beats`, "utf8")); } catch { /* not analyzed yet */ }
  if (saved) return steadyBeat(saved) || await foundSong(file, saved);
  if (!listen || !beats || layer?.type !== "audio" || existsSync(`${file}.beats`)) return false;
  try { return steadyBeat(await beats.get(file)); } catch { return false; }
}

// How long a file the beat analysis failed on waits before it is tried again.
const FAILED_RETRY_MS = 10 * 60_000;

/** Analyses each file once and keeps the result in a .beats file beside it. */
export function createBeatAnalysisCache({ analyze = analyzeAudioFile, now = () => Date.now() } = {}) {
  const pending = new Map();
  // A file that could not be analyzed (no sound, a broken file) is not tried again for a while:
  // full checks ask for the beats of every sound over and over, and each try is an FFmpeg decode.
  const failed = new Map();
  // The kept .beats result, or null when it is missing or from an older analysis.
  async function saved(filename) {
    try {
      const result = JSON.parse(await readFile(`${filename}.beats`, "utf8"));
      if (result?.version === BEAT_ANALYSIS_VERSION && Array.isArray(result.beats)) return result;
    } catch { /* not analyzed yet */ }
    return null;
  }
  async function readOrAnalyze(filename) {
    const sidecar = `${filename}.beats`;
    const kept = await saved(filename);
    if (kept) return kept;
    const result = await analyze(filename);
    const temporary = `${sidecar}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify(result), { mode: 0o600, flag: "wx" });
      await rename(temporary, sidecar);
    } catch { /* The result still counts when the folder cannot be written. */ }
    finally { await rm(temporary, { force: true }).catch(() => {}); }
    return result;
  }
  function get(filename) {
    const failure = failed.get(filename);
    if (failure && now() - failure.at < FAILED_RETRY_MS) return Promise.reject(failure.error);
    if (!pending.has(filename)) pending.set(filename, readOrAnalyze(filename).catch((error) => {
      failed.delete(filename);
      // A missing FFmpeg is not remembered: it works as soon as it is installed.
      if (!/not installed/.test(String(error?.message))) failed.set(filename, { error, at: now() });
      if (failed.size > 512) failed.delete(failed.keys().next().value);
      throw error;
    }).finally(() => pending.delete(filename)));
    return pending.get(filename);
  }
  // saved(file) reads only the kept result: no decode, for answers that must not wait.
  return { get, saved };
}
