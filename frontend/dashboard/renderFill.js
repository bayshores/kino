// A running render's bar fills steadily: the render button's line, the render dock, the agent's
// lane, the line under the frame and the render list. The server reports a running render 4
// times a second (backend/render-watch.mjs), so a bar set to each report lands in small steps.
// Instead the bar moves at the speed the render went between its last two reports, toward the
// newest report: never past it, never back, about one report behind. The CSS transition does the
// moving (--fill-ms); reduced motion turns it off, so the bar is set to each report directly.
import { useRef } from "react";

/** A bar reaches a report in this long while no speed is measured yet: the report interval. */
export const FILL_MS = 250;
// The longest one move takes (a render that hardly moves).
const LONGEST_MS = 60_000;

/**
 * The bar after `job`'s newest report ({id, progress}: 0 to 1, or null while it encodes) at
 * `now` (ms). The bar goes linearly from `from` (at `start`) to `to` in `ms`; `value` and `at`
 * are the last report that moved it and when it came. `fill` is the bar before, or null.
 */
export function nextFill(fill, job, now) {
  const reported = Number.isFinite(job?.progress) ? Math.max(0, Math.min(1, job.progress)) : null;
  // A render seen for the first time shows where it is.
  if (!fill || fill.id !== job?.id) {
    const value = reported ?? 0;
    return { id: job?.id ?? null, from: value, to: value, start: now, ms: 0, value, at: now };
  }
  // No progress (it encodes), or none past the last report: the bar holds.
  if (reported === null || reported <= fill.value) return fill;
  const from = fillAt(fill, now);
  const elapsed = now - fill.at;
  // The speed from the last two reports; after a report of 0 none is known yet.
  const ms = fill.value > 0 && elapsed > 0 ? ((reported - from) * elapsed) / (reported - fill.value) : FILL_MS;
  return { id: fill.id, from, to: reported, start: now, ms: Math.round(Math.min(LONGEST_MS, ms)), value: reported, at: now };
}

/** Where the bar is at `now`, 0 to 1. */
export function fillAt(fill, now) {
  if (!fill) return 0;
  if (!(fill.ms > 0) || now >= fill.start + fill.ms) return fill.to;
  return fill.from + ((fill.to - fill.from) * Math.max(0, now - fill.start)) / fill.ms;
}

/**
 * A running render's bar: {style, left, percent}, or null without one. `style` sets the share the
 * bar shows (--fill, drawn as scaleX so the move needs no layout each frame) and the move's length
 * (--fill-ms); `left` is the bar's end as a CSS length; `percent` is the newest report, so it
 * never goes back either.
 */
export function useRenderFill(job) {
  const fill = useRef(null);
  fill.current = job ? nextFill(fill.current, job, Date.now()) : null;
  if (!fill.current) return null;
  const { to, ms, value } = fill.current;
  return { style: { "--fill": String(to), "--fill-ms": `${ms}ms` }, left: `${to * 100}%`, percent: Math.round(value * 100) };
}
