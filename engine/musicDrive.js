// Motion that follows the music, and the measure of how much it does.
//
// driveEnvelope: the audio behavior's envelope (behavior.js audio with hits, lead, attack or
// release) at one time. Each value of the signal (a band's hits or levels, 0..1, `rate` a
// second) is a peak: the motion starts rising `lead` frames before its time, rises for `attack`
// frames (default lead, so it peaks on the hit; an ease-in, fastest into the peak), then falls
// back to 0 over `release` frames (an ease-out, fastest right after it). Overlapping peaks keep
// the highest. Frames are the project's (fps). A pure function of the signal and time, so
// export, look and the dashboard draw the same picture.
//
// musicFollow: how a picture's motion follows a song, per band, like a human editor's bar was
// measured (motion: picture change per frame with cuts taken out; hits: each band's onsets at
// the same frames):
//   lift  motion in the AFTER frames from each strong onset (a band's top 15%, at least 0.25),
//         over the motion everywhere else: 1 means the picture ignores that band
//   lag   the frame offset (-LAGS..LAGS) where motion best correlates with the band's onsets:
//         negative when the motion builds into the hit, positive when it trails
export const DRIVE_RELEASE = 6;
export const MAX_DRIVE_FRAMES = 60;
export const FOLLOW_LAGS = 4;
const AFTER = 4;
const STRONG_SHARE = 0.85;
const STRONG_FLOOR = 0.25;

/** The envelope 0..1 of `signal` (values at `rate` a second) at `seconds` (the signal's own time). */
export function driveEnvelope(signal, rate, seconds, { lead = 0, attack = lead, release = DRIVE_RELEASE, fps = 30 } = {}) {
  if (!Array.isArray(signal) || !signal.length || !(rate > 0)) return 0;
  const frame = 1 / (fps > 0 ? fps : 30);
  const early = lead * frame, rise = Math.max(0, attack) * frame, fall = Math.max(1, release) * frame;
  // The signal's times whose peak reaches `seconds`: from (seconds + early - rise - fall) to (seconds + early).
  const first = Math.max(0, Math.ceil((seconds + early - rise - fall) * rate - 1e-9));
  const last = Math.min(signal.length - 1, Math.floor((seconds + early) * rate + 1e-9));
  let level = 0;
  for (let index = first; index <= last; index += 1) {
    const value = signal[index];
    if (!(value > level)) continue;
    // Seconds since this value's rise started; its peak is at `rise`.
    const since = seconds - (index / rate - early);
    let shape = 0;
    if (since < 0) shape = 0;
    else if (since < rise) shape = (since / rise) ** 2;
    else if (since - rise < fall) shape = (1 - (since - rise) / fall) ** 2;
    level = Math.max(level, value * shape);
  }
  return level;
}

const mean = (list) => (list.length ? list.reduce((sum, value) => sum + value, 0) / list.length : 0);

function zScores(list) {
  const average = mean(list);
  const spread = Math.sqrt(mean(list.map((value) => (value - average) ** 2)));
  return spread > 0 ? list.map((value) => (value - average) / spread) : list.map(() => 0);
}

/** The lag (-lags..lags frames) where `motion` best correlates with `hits`, and that correlation. */
export function bestLag(motion, hits, lags = FOLLOW_LAGS) {
  let best = { corr: -Infinity, lag: 0 };
  for (let lag = -lags; lag <= lags; lag += 1) {
    const count = Math.min(motion.length, hits.length) - Math.abs(lag);
    if (count < 8) continue;
    // lag >= 0: motion at i + lag beside the hit at i (the motion trails).
    const a = zScores(Array.from({ length: count }, (_, i) => motion[i + Math.max(0, lag)]));
    const b = zScores(Array.from({ length: count }, (_, i) => hits[i + Math.max(0, -lag)]));
    const corr = mean(a.map((value, i) => value * b[i]));
    // Ties go to the smaller lag (no lead or trail claimed without a reason).
    if (corr > best.corr + 1e-9 || (Math.abs(corr - best.corr) <= 1e-9 && Math.abs(lag) < Math.abs(best.lag))) best = { corr, lag };
  }
  return Number.isFinite(best.corr) ? { corr: Math.round(best.corr * 1000) / 1000, lag: best.lag } : null;
}

/**
 * Motion with its cuts taken out: a frame whose change is over 4 times the median of the 17
 * frames around it and over `cutFloor` is a cut, and counts as that median.
 */
export function withoutCuts(motion, cutFloor) {
  return motion.map((value, index) => {
    const near = motion.slice(Math.max(0, index - 8), index + 9).sort((a, b) => a - b);
    const median = near[Math.floor(near.length / 2)] ?? 0;
    return value > 4 * median + 1e-9 && value > cutFloor ? median : value;
  });
}

/**
 * How `motion` (one number a frame, cuts taken out) follows each band of `hits` ({band: list at
 * the same frames}): {band: {lift, lag, corr, strong}}, a band with under 3 strong onsets left out.
 */
export function musicFollow(motion, hits, { lags = FOLLOW_LAGS } = {}) {
  const result = {};
  for (const [band, list] of Object.entries(hits ?? {})) {
    const count = Math.min(motion.length, list?.length ?? 0);
    if (count < 16) continue;
    const values = list.slice(0, count), moving = motion.slice(0, count);
    const sorted = [...values].sort((a, b) => a - b);
    const bar = Math.max(STRONG_FLOOR, sorted[Math.floor(STRONG_SHARE * (count - 1))]);
    const after = new Array(count).fill(false);
    let strong = 0;
    for (let i = 0; i < count; i += 1) {
      if (values[i] < bar) continue;
      strong += 1;
      for (let k = i; k < Math.min(count, i + AFTER); k += 1) after[k] = true;
    }
    if (strong < 3 || after.every(Boolean)) continue;
    const inside = mean(moving.filter((_, i) => after[i])), outside = mean(moving.filter((_, i) => !after[i]));
    const lift = outside > 0 ? inside / outside : inside > 0 ? 99 : 1;
    const best = bestLag(moving, values, lags);
    result[band] = { lift: Math.round(Math.min(99, lift) * 100) / 100, lag: best?.lag ?? 0, corr: best?.corr ?? 0, strong };
  }
  return result;
}
