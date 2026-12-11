// The preview cache on the stage: the list of a scene's preview segments (GET /api/dashboard/preview)
// and the two <video> elements that play them over the live picture (previewPick.js picks which).
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api } from "../client.js";
import { previewRate, segmentShows } from "./previewPick.js";
import { useDocumentHidden } from "./useDocumentHidden.js";

// While playing, the list is asked again this often with playing=1, so background renders wait.
const POLL_MS = 1500;
// kino draws the segments near the playhead (backend/preview-scheduler.mjs): the list is asked
// again when the paused playhead crosses into another stretch of this many seconds.
const PLAYHEAD_STEP = 2;
// A segment video further than this from the sound is seeked; a smaller drift is played away
// (previewPick.js previewRate).
const SEEK_DRIFT = 0.2;
const VIDEO_STYLE = { position: "absolute", inset: 0, width: "100%", height: "100%", objectFit: "fill", visibility: "hidden", pointerEvents: "none" };

/**
 * The scene's preview segment list at revision `rev`, with the projectId and sceneId it is for.
 * Asked again on a new revision or scene, when `bump` changes (a "preview" stream event), when the
 * paused playhead `time` moves into another PLAYHEAD_STEP, when the window hides or shows, and every
 * POLL_MS while playing. Null when kino keeps no preview cache or `off`.
 */
export function usePreviewList({ projectId, sceneId, rev, playing, bump, off, time = 0 }) {
  const [list, setList] = useState(null);
  const gone = useRef(false);
  const hidden = useDocumentHidden();
  const step = Math.max(0, Math.floor((Number(time) || 0) / PLAYHEAD_STEP));
  useEffect(() => {
    if (off || !projectId || !sceneId || !rev || gone.current) return undefined;
    let active = true;
    const ask = async (isPlaying) => {
      const query = new URLSearchParams({ project: projectId, scene: sceneId, rev: String(rev), t: String(step * PLAYHEAD_STEP) });
      if (isPlaying) query.set("playing", "1");
      if (hidden) query.set("away", "1");
      try {
        const answer = await api(`/dashboard/preview?${query}`);
        if (!active) return;
        if (answer?.on === false) {
          gone.current = true;
          setList(null);
          return;
        }
        setList({ ...answer, projectId, sceneId });
      } catch (error) {
        // Never latch off on a generic 404 (transient scene/revision switch race); only disable
        // for the session when the server explicitly reports preview caching is unavailable.
        if (error?.status === 501 || error?.code === "no_preview_cache") gone.current = true;
      }
    };
    ask(playing);
    const timer = playing ? setInterval(() => ask(true), POLL_MS) : null;
    return () => { active = false; clearInterval(timer); };
  }, [projectId, sceneId, rev, playing, bump, off, step, hidden]);
  return off ? null : list;
}

/**
 * Plays `pick.show` from scene time `time` over the stage and keeps `pick.preload` loaded at its
 * start in the other element, so the handoff at a segment's end has no gap. Calls `onCover(true)`
 * once a segment picture is on screen and `onCover(false)` when the stage is live again.
 */
export function PreviewVideos({ pick, time, soundTime, playing, onCover }) {
  const refs = [useRef(null), useRef(null)];
  const covering = useRef(false);
  useLayoutEffect(() => {
    const videos = refs.map((ref) => ref.current).filter(Boolean);
    const keyOf = (video) => video.dataset.key || null;
    const load = (video, segment, at) => {
      if (keyOf(video) !== segment.key) { video.dataset.key = segment.key; video.src = segment.url; }
      if (Math.abs(video.currentTime - at) > 0.001 && video.paused) video.currentTime = at;
    };
    const show = playing ? pick.show : null;
    let shown = null;
    let at = 0;
    if (show) {
      shown = videos.find((video) => keyOf(video) === show.key)
        ?? videos.find((video) => keyOf(video) !== pick.preload?.key) ?? videos[0];
      // Kept on the sound: the sound's own time, not the stage's. The stage's is on the frame grid
      // and runs ahead by the time a drawn frame takes to show (Dashboard.jsx createPictureClock),
      // and a video element already shows each frame at its own time. Before the sound reaches
      // this segment (the stage's time has), it waits at its start. A sound time far from the
      // segment (the sound looped first) gives way to the stage's.
      let heard = soundTime ? soundTime() - show.start : NaN;
      if (!(heard > -0.25 && heard < show.end - show.start + 0.25)) heard = time - show.start;
      at = Math.min(show.end - show.start, Math.max(0, heard));
      if (keyOf(shown) !== show.key || shown.paused) load(shown, show, at);
      // Once it plays, a large drift is seeked and a small one played away.
      if (shown.readyState >= 2 && !shown.seeking && !shown.paused) {
        const drift = shown.currentTime - at;
        if (Math.abs(drift) > SEEK_DRIFT) shown.currentTime = at;
        const rate = previewRate(drift, shown.playbackRate);
        if (shown.playbackRate !== rate) shown.playbackRate = rate;
      }
      if (shown.paused) shown.play().catch(() => {});
    }
    const others = videos.filter((video) => video !== shown);
    for (const video of others) {
      video.style.visibility = "hidden";
      if (!video.paused) video.pause();
    }
    // Playing, the next segment waits at its first frame in the other element. Paused, the one
    // under the playhead waits at the playhead, so Play starts on it.
    const next = playing ? pick.preload : pick.show;
    const nextAt = playing || !next ? 0 : Math.max(0, time - next.start);
    if (next && next.key !== show?.key) load(others.find((video) => keyOf(video) === next.key) ?? others[0], next, nextAt);
    // On screen only with a picture for this moment, never older than the live picture it covers
    // (segmentShows); until then the live stage shows.
    const ready = segmentShows(shown, at, covering.current);
    if (shown) shown.style.visibility = ready ? "visible" : "hidden";
    if (ready !== covering.current) { covering.current = ready; onCover(ready); }
  }, [pick.show?.key, pick.show?.url, pick.show?.start, pick.show?.end, pick.preload?.key, pick.preload?.url, time, playing, soundTime, onCover]);
  useEffect(() => () => {
    for (const ref of refs) ref.current?.pause();
    if (covering.current) onCover(false);
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  return <>{refs.map((ref, index) => <video key={index} ref={ref} data-preview-segment="true" muted playsInline preload="auto"
    disablePictureInPicture tabIndex={-1} aria-hidden="true" style={VIDEO_STYLE} />)}</>;
}
