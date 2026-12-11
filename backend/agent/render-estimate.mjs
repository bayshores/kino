// How long a render will take on this computer, from renders measured here.
//
// Before it starts (renderEstimate), the guess comes from the last finished renders, as wall-clock
// seconds per frame per megapixel they drew, from the first of these that has any:
// - renders of the same project drawn the same way (any quality: a draft's speed scaled to the
//   final's frames and pixels);
// - renders of the same quality drawn the same way, Chromium (effects) or Resvg;
// - renders of the same quality.
// Learning from any render of the same quality said "about 6s" for a 15 s car spot whose draft took
// 70 s (measured 2026-11-22): the renders it learned from were a podcast drawn by Resvg, about ten
// times faster a frame than the spot's Chromium effects. Before any render has finished here, a
// default is used.
//
// While a render runs (secondsLeft), the time left comes from the frames it has drawn so far.
//
// The defaults are seconds per second of video. A fixed 1.5 for final renders came out about a
// quarter of the real time on a laptop (a 25 s video said "about 38s" and took 2 minutes).
export const DEFAULT_RATES = Object.freeze({ draft: 1.2, final: 4 });
const RECENT = 5;
// A render shorter than this (cache hits, tiny clips) says more about startup than about speed.
const LEAST_SECONDS = 1;
// A running render's own speed counts once it has drawn this long (seconds) and this many frames.
const LEAST_DRAWING_SECONDS = 2;
const LEAST_FRAMES = 2;

const megapixels = (width, height) => (width > 0 && height > 0 ? (width * height) / 1e6 : null);

/** Whether a finished job's frames were drawn by Chromium (its files say what drew them). */
export const drawnByChromium = (job) => Boolean(job?.files?.some((file) => file.graphics));

/** Wall seconds per frame per megapixel of a finished job, or null when it cannot be measured. */
export function jobRate(job) {
  if (job?.status !== "done" || !Number.isFinite(job.finishedAt) || !Number.isFinite(job.startedAt)) return null;
  const drawn = Number(job.drawnSeconds);
  const size = megapixels(job.width, job.height);
  if (!(drawn >= LEAST_SECONDS) || !size) return null;
  const elapsed = (job.finishedAt - job.startedAt) / 1000;
  return elapsed > 0 ? elapsed / (drawn * (job.fps > 0 ? job.fps : 30) * size) : null;
}

/** The seconds of video a finished job drew (cached scenes are copied, not drawn). */
export function drawnSeconds(files) {
  return (files ?? []).reduce((sum, file) => sum + (file.cached || !(file.fps > 0) ? 0 : (file.renderedFrames ?? 0) / file.fps), 0);
}

/**
 * The estimate for a new render of `seconds` of video at `fps`, `width` x `height`: { seconds,
 * measured, from } where measured says it comes from renders on this computer (the median of the
 * last few that match, see above) and `from` which: "project", "drawing", "quality" or "default".
 * `chromium`: whether this render's scene draws with Chromium.
 */
export function renderEstimate(jobs, { quality, seconds, fps = 30, width, height, projectId, chromium = false }) {
  const done = [...(jobs ?? [])].map((job) => ({ job, rate: jobRate(job) })).filter((entry) => entry.rate !== null);
  const sameDrawing = (job) => drawnByChromium(job) === chromium;
  const pools = [
    ["project", done.filter(({ job }) => job.projectId === projectId && sameDrawing(job))],
    ["drawing", done.filter(({ job }) => job.quality === quality && sameDrawing(job))],
    ["quality", done.filter(({ job }) => job.quality === quality)],
  ];
  const size = megapixels(width, height);
  const [from, pool] = (size ? pools.find(([, entries]) => entries.length) : null) ?? ["default", []];
  if (!pool.length) return { seconds: Math.max(1, Math.round(seconds * (DEFAULT_RATES[quality] ?? DEFAULT_RATES.final))), measured: false, from };
  const rates = pool.slice(-RECENT).map((entry) => entry.rate).sort((a, b) => a - b);
  const rate = rates[Math.floor(rates.length / 2)];
  return { seconds: Math.max(1, Math.round(rate * seconds * fps * size)), measured: true, from };
}

/**
 * Seconds left for a running render, from the frames it has drawn since it started drawing:
 * `since` (ms) and `from` (frames done then), `completed` of `total` frames now. Null until it has
 * drawn for LEAST_DRAWING_SECONDS and LEAST_FRAMES frames; 0 once every frame is drawn.
 */
export function secondsLeft({ since, from = 0, completed, total, now }) {
  if (!(total > 0) || !Number.isFinite(completed)) return null;
  if (completed >= total) return 0;
  const elapsed = (now - since) / 1000;
  const drawn = completed - from;
  if (!(elapsed >= LEAST_DRAWING_SECONDS) || !(drawn >= LEAST_FRAMES)) return null;
  return Math.max(1, Math.round(((total - completed) * elapsed) / drawn));
}

/** "about 40s", "about 2 min" or "about 1 h 5 min". */
export function estimateWords(seconds) {
  if (seconds < 90) return `about ${seconds}s`;
  const minutes = Math.round(seconds / 60);
  return minutes < 60 ? `about ${minutes} min` : `about ${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}
