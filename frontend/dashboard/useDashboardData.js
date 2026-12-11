// Thin React bridge over dashboardSession.js, plus browser preference storage and idle-quiet clocks.
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { tickWhileShown } from "./visibleClock.js";
import { getSetting, setSetting } from "../browserStorage.js";
import { createDashboardSession } from "./dashboardSession.js";

export const PHONE_QUERY = "(max-width: 719px)";
export const STILL_QUERY = "(prefers-reduced-motion: reduce)";
// A window this wide has room for the history beside the frame; a narrower one opens it under the frame.
export const WIDE_QUERY = "(min-width: 1160px)";
const TALL_QUERY = "(min-width: 1160px) and (min-height: 760px)";

export const HISTORY_KEY = "dashboard.history";
export const TIMELINE_KEY = "dashboard.timeline";
const OUTLINES_KEY = "dashboard.outlines";

export function readOutlines() {
  let saved = null;
  try { saved = JSON.parse(getSetting(OUTLINES_KEY) ?? "null"); } catch { /* not kept */ }
  return { findings: saved?.findings !== false, marks: saved?.marks !== false };
}

export function keepOutlines({ findings, marks }) {
  setSetting(OUTLINES_KEY, JSON.stringify({ findings, marks }));
}

export function historyKeptOpen() {
  return getSetting(HISTORY_KEY) !== "closed";
}

export function timelineKeptOpen() {
  const kept = getSetting(TIMELINE_KEY);
  if (kept === "open" || kept === "closed") return kept === "open";
  return typeof window === "undefined" || !window.matchMedia || window.matchMedia(TALL_QUERY).matches;
}

export function readDraft(projectId) {
  try { return JSON.parse(localStorage.getItem(`kino.dashboard.note.${projectId}`) ?? "null"); } catch { return null; }
}

export function saveDraft(projectId, draft) {
  try {
    if (draft) localStorage.setItem(`kino.dashboard.note.${projectId}`, JSON.stringify(draft));
    else localStorage.removeItem(`kino.dashboard.note.${projectId}`);
  } catch { /* drafts are a convenience */ }
}

export function useMedia(query) {
  const [matches, setMatches] = useState(() => typeof matchMedia === "function" && matchMedia(query).matches);
  useEffect(() => {
    if (typeof matchMedia !== "function") return undefined;
    const list = matchMedia(query);
    const change = () => setMatches(list.matches);
    change();
    list.addEventListener("change", change);
    return () => list.removeEventListener("change", change);
  }, [query]);
  return matches;
}

export function useNow(ms) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => tickWhileShown(() => setNow(Date.now()), ms), [ms]);
  return now;
}

// Root clock that stays completely quiet while idle/hidden so the dashboard does 0 full-tree
// re-renders per second at rest. Ticks every 1 s only while an unread note waits to wake an agent,
// or every 5 s while an agent was active in the last 130 s.
export function useCoarseNow(data, unread) {
  const [now, setNow] = useState(() => Date.now());
  const latestActivity = useMemo(() => {
    let newest = 0;
    for (const agent of data?.agents ?? []) {
      const at = Date.parse(agent?.lastAt ?? "");
      if (Number.isFinite(at) && at > newest) newest = at;
    }
    for (const presence of Object.values(data?.live?.latest ?? {})) {
      const at = typeof presence?.at === "number" ? presence.at : Date.parse(presence?.at ?? "");
      if (Number.isFinite(at) && at > newest) newest = at;
    }
    return newest;
  }, [data?.agents, data?.live]);
  useEffect(() => { setNow(Date.now()); }, [data]);
  const recent = latestActivity > 0 && Date.now() - latestActivity < 130_000;
  const intervalMs = unread ? 1000 : recent ? 5000 : 0;
  useEffect(() => {
    if (!intervalMs) return undefined;
    return tickWhileShown(() => setNow(Date.now()), intervalMs);
  }, [intervalMs]);
  return now;
}

/** Subscribes React to the plain-JS dashboard session store and manages its mount lifecycle. */
export function useDashboardData(adapter) {
  const [session] = useState(() => createDashboardSession(adapter ? { adapter } : undefined));
  const snapshot = useSyncExternalStore(session.subscribe, session.getState);

  useEffect(() => {
    session.start();
    return () => session.stop();
  }, [session]);

  return {
    session,
    data: snapshot.data,
    error: snapshot.error,
    connection: snapshot.connection,
    busy: snapshot.busy,
    restartingService: snapshot.restartingService,
    setData: session.patchData,
    load: session.load,
    followed: session.followed,
  };
}
