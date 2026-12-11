// Stage playback clock, audio mix fetch, media keys, and reaction-track coordination.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { accessHeaders } from "../client.js";
import { readDocumentHidden } from "./useDocumentHidden.js";
import { createPictureClock, createPlaybackClock, createTimeStore, decodeSound, frameStart } from "./playbackClock.js";
import { useReactions } from "./useReactions.js";
import { createMediaKeys } from "./mediaKeys.js";

// How long after a change the stage asks for the scene's sound mix: soon while playing, so an
// agent's edit is heard quickly, and later while paused, so a burst of edits makes one mix.
const MIX_DELAY_PLAYING_MS = 150;
const MIX_DELAY_PAUSED_MS = 600;

export const SOUND_BLOCKED = "No sound yet: the browser has not let the sound start. Click “turn sound on” (or anywhere on the page); the picture keeps playing without sound.";

// Calls `step` once a display frame while visible; pauses visual updates while hidden so a hidden
// window never drives offscreen SVG/video redraws, and resumes immediately on visibilitychange.
export function everyFrame(step) {
  let frame = 0, timer = 0, stopped = false;
  const tick = (frameMs) => {
    if (stopped) return;
    cancelAnimationFrame(frame);
    clearTimeout(timer);
    if (readDocumentHidden()) return;
    step(typeof frameMs === "number" ? frameMs : performance.now());
    frame = requestAnimationFrame(tick);
    timer = setTimeout(tick, 100);
  };
  const onVisibility = () => {
    if (stopped) return;
    if (readDocumentHidden()) {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    } else {
      tick();
    }
  };
  globalThis.document?.addEventListener?.("visibilitychange", onVisibility);
  tick();
  return () => {
    stopped = true;
    globalThis.document?.removeEventListener?.("visibilitychange", onVisibility);
    cancelAnimationFrame(frame);
    clearTimeout(timer);
  };
}

/** Owns stage playback timing, Web Audio mix synchronization, media keys, and good/bad reaction marks. */
export function useStagePlayback({
  projectId, doc, scene, duration, time, fps, revision, checkpoint, savedMarks, hidden, screenName, setView, onError,
}) {
  const [playing, setPlaying] = useState(false);
  const [player] = useState(() => createPlaybackClock());
  const [timeStore] = useState(() => createTimeStore(0));
  const [pictureClock] = useState(() => createPictureClock());
  const soundState = useSyncExternalStore(player.subscribe, player.soundState);
  const [mix, setMix] = useState({ state: "none", error: "" });
  const soundRef = useRef({ target: null, key: null });
  const playingRef = useRef(false);
  playingRef.current = playing;

  // The clock loops where the scene ends, also after an edit changes its length.
  useEffect(() => { player.setDuration(duration || 1e-3); }, [player, duration]);

  // While playing, once a display frame: the time that will be heard when this frame reaches the
  // screen (createPictureClock), on the frame grid, into the time store.
  useEffect(() => {
    if (!playing) return undefined;
    pictureClock.reset();
    return everyFrame((frameMs) => timeStore.set(frameStart(pictureClock.next(player.time(), frameMs, player.duration), fps)));
  }, [playing, fps, player, timeStore, pictureClock]);
  useEffect(() => () => player.close(), [player]);

  // The keyboard's play/pause key: runs the newest start and stop via ref.
  const mediaRun = useRef({});
  const [mediaKeys] = useState(() => createMediaKeys({ onPlay: () => mediaRun.current.play?.(), onPause: () => mediaRun.current.pause?.() }));
  useEffect(() => () => mediaKeys.close(), [mediaKeys]);

  // The reaction track (useReactions.js): what you do while watching, and your good and bad marks.
  const reactions = useReactions({ projectId, revision: checkpoint?.rev ?? revision, savedMarks, onError });
  const { track: reactionTrack, flush: flushReactions } = reactions;
  const sceneRef = useRef(null);
  sceneRef.current = scene ? { id: scene.id, duration } : null;
  useEffect(() => timeStore.subscribe(() => {
    if (playingRef.current && sceneRef.current) reactionTrack.tick(sceneRef.current.id, timeStore.get(), sceneRef.current.duration);
  }), [timeStore, reactionTrack]);

  // Plays from the time on screen. Runs inside a key press or click so the browser lets sound start.
  const startPlaying = () => {
    player.setDuration(duration || 1e-3);
    const from = time >= duration ? 0 : time;
    timeStore.set(frameStart(from, fps));
    if (scene) reactionTrack.play(scene.id, from, duration);
    player.play(from);
    mediaKeys.set(true, scene?.name ? `${scene.name}` : "kino");
    setPlaying(true);
  };

  // Stops on the frame on screen, so the exact frame the server draws next is the one you saw.
  const stopPlaying = useCallback(() => {
    mediaKeys.set(false);
    if (!player.playing) { setPlaying(false); return null; }
    const heard = frameStart(player.pause(), fps);
    const onScreen = timeStore.get();
    const stopped = Math.min(duration, onScreen >= heard && onScreen - heard < 0.25 ? onScreen : heard);
    reactionTrack.stop(stopped);
    flushReactions();
    timeStore.set(stopped);
    setView((value) => ({ ...value, time: stopped }));
    setPlaying(false);
    return stopped;
  }, [player, mediaKeys, timeStore, duration, fps, reactionTrack, flushReactions, setView]);

  mediaRun.current = { play: () => { if (scene && !player.playing) startPlaying(); }, pause: () => stopPlaying() };

  // Another scene: playing goes on from its start, without the last scene's sound.
  const showScene = (sceneId) => {
    if (player.playing) {
      const next = Number(doc?.scenes.find((entry) => entry.id === sceneId)?.duration) || 1e-3;
      reactionTrack.stop(timeStore.get());
      sceneRef.current = { id: sceneId, duration: next };
      player.seek(0); timeStore.set(0);
      reactionTrack.play(sceneId, 0, next);
    }
    setView({ sceneId, time: 0 });
  };

  const resetPlayback = useCallback(() => {
    player.pause();
    mediaKeys.set(false);
    setPlaying(false);
  }, [player, mediaKeys]);

  // Pause stage playback while another screen is active (the stage stays mounted off-stage).
  useEffect(() => {
    if (screenName !== "main" && playingRef.current) stopPlaying();
  }, [screenName, stopPlaying]);

  // Scene sound mix (GET /api/dashboard/mix), fetched again after edits. Quiet while hidden.
  useEffect(() => {
    if (!projectId || !scene?.id || !revision || hidden) return undefined;
    const target = `${projectId}\n${scene.id}\n${fps}`;
    if (soundRef.current.target !== target) {
      soundRef.current = { target, key: null, silent: false };
      player.setSound(null);
      setMix({ state: "loading", error: "" });
    }
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      const query = new URLSearchParams({ project: projectId, scene: scene.id, rev: String(revision), fps: String(fps) });
      const known = soundRef.current.key;
      try {
        const response = await fetch(`/api/dashboard/mix?${query}`, {
          headers: { ...accessHeaders(), ...(known ? { "If-None-Match": known } : {}) }, cache: "no-store", signal: controller.signal,
        });
        if (response.status === 304) { setMix({ state: soundRef.current.silent ? "none" : "ready", error: "" }); return; }
        if (response.status === 204) {
          soundRef.current = { target, key: response.headers.get("etag"), silent: true };
          player.setSound(null);
          setMix({ state: "none", error: "" });
          return;
        }
        if (!response.ok) {
          const reply = await response.json().catch(() => null);
          throw new Error(reply?.error ?? `The sound could not be loaded (${response.status}).`);
        }
        const buffer = await decodeSound(await response.arrayBuffer());
        if (controller.signal.aborted) return;
        soundRef.current = { target, key: response.headers.get("etag"), silent: false };
        player.setSound(buffer);
        setMix({ state: "ready", error: "" });
      } catch (cause) {
        if (controller.signal.aborted) return;
        soundRef.current = { target, key: null, silent: false };
        player.setSound(null);
        setMix({ state: "error", error: cause.message });
      }
    }, playingRef.current ? MIX_DELAY_PLAYING_MS : MIX_DELAY_PAUSED_MS);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [projectId, scene?.id, revision, fps, player, hidden]);

  // While the browser holds sound back, the next key press or click asks again.
  useEffect(() => {
    if (soundState !== "blocked") return undefined;
    const ask = () => player.resume();
    window.addEventListener("pointerdown", ask, true);
    window.addEventListener("keydown", ask, true);
    return () => { window.removeEventListener("pointerdown", ask, true); window.removeEventListener("keydown", ask, true); };
  }, [soundState, player]);

  return { playing, player, timeStore, soundState, mix, reactions, startPlaying, stopPlaying, showScene, resetPlayback };
}
