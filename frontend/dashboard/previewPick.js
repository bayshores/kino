// The preview cache on the stage: while playing, a
// stretch whose 2 s segment the server has rendered (backend/preview-scheduler.mjs) plays from that
// silent video file instead of being drawn live. This picks the source for one moment.

const NONE = Object.freeze({ show: null, preload: null, liveAt: null });

/**
 * At scene time `time` (on the frame grid), given the list from GET /api/dashboard/preview (with the
 * projectId and sceneId it was asked for): `show` is the ready segment under the playhead, `preload`
 * the ready segment after it (the scene loops, so after the last comes the first), and `liveAt` the
 * end of the run of ready segments from `show` on, where live drawing takes over again (so it waits
 * there, already drawn). Nothing shows unless the list is for this project, scene and revision.
 */
export function previewPick(list, { projectId, sceneId, rev, time }) {
  if (!list?.on || !Array.isArray(list.segments) || list.projectId !== projectId || list.sceneId !== sceneId || list.rev !== rev) return NONE;
  const fps = list.fps || 30;
  // Whole frames, so 59/30 s is in the first segment and 60/30 s in the second.
  const frame = Math.round(time * fps);
  const at = (seconds) => Math.round(seconds * fps);
  const segments = list.segments;
  const index = segments.findIndex((segment) => at(segment.start) <= frame && frame < at(segment.end));
  if (index < 0) return NONE;
  const usable = (segment) => (segment?.ready && segment.url ? segment : null);
  const show = usable(segments[index]);
  const after = segments[index + 1] ?? (index > 0 ? segments[0] : null);
  let last = index;
  if (show) while (usable(segments[last + 1])) last += 1;
  return { show, preload: usable(after), liveAt: show ? segments[last].end : null };
}

export const NO_PICK = NONE;

/**
 * The stretches of the scene whose segments are ready, as [[start, end], ...] in seconds, runs of
 * ready segments joined (the timeline's preview line). Empty unless the list is for this project,
 * scene and revision.
 */
export function readyRuns(list, { projectId, sceneId, rev }) {
  if (!list?.on || !Array.isArray(list.segments) || list.projectId !== projectId || list.sceneId !== sceneId || list.rev !== rev) return [];
  const runs = [];
  for (const segment of list.segments) {
    if (!segment.ready) continue;
    const last = runs.at(-1);
    if (last && Math.abs(last[1] - segment.start) < 1e-6) last[1] = segment.end;
    else runs.push([segment.start, segment.end]);
  }
  return runs;
}

// A segment video drifting more than half a 30 fps frame from the sound is played back to it (it
// was 70 ms, so a video could stay two frames late).
const NUDGE_DRIFT = 0.015;

// How far behind the sound a segment video may be when it takes over the stage from the live
// picture: half a 30 fps frame.
const REVEAL_BEHIND = NUDGE_DRIFT;

/**
 * Whether a segment `video` (an HTMLVideoElement, or the same fields) shows on the stage, `at`
 * seconds into its segment being the sound's time there. It needs a picture for its time and no
 * seek under way. While the live picture shows (`covering` false) it takes over only when its
 * picture is no older than the sound by more than REVEAL_BEHIND. The live picture is drawn ahead
 * of the sound by the time a frame takes to show, so on screen it is at the sound's time. Before,
 * a segment showed as soon as it had a picture: when an agent's edit brought back a scene that had
 * a segment (light rays turned off and on again), that was the picture it was loaded at while the
 * sound moved on, and the stage went back 0.05 to 0.07 s (measured on a Mac; on a busy one the
 * light rays browser test saw steps back of 0.1 to 0.17 s).
 */
export function segmentShows(video, at, covering) {
  if (!video || video.readyState < 2 || video.seeking) return false;
  return covering || video.currentTime >= at - REVEAL_BEHIND;
}

/**
 * The playbackRate that brings a segment video `drift` seconds ahead (+) or behind (-) of the
 * sound back to it: 10% slower or faster past NUDGE_DRIFT, and back to 1 once it is within a third
 * of that, so it does not swing between the two.
 */
export function previewRate(drift, rate = 1) {
  if (Math.abs(drift) > NUDGE_DRIFT) return drift > 0 ? 0.9 : 1.1;
  if (rate !== 1 && Math.abs(drift) > NUDGE_DRIFT / 3 && (drift > 0) === (rate < 1)) return rate;
  return 1;
}
