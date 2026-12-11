// Live dashboard snapshot, event stream, browser preference storage, and idle-quiet clocks.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import * as server from "./api.js";
import { desktopServiceLine, openStream } from "./stream.js";
import { tickWhileShown } from "./visibleClock.js";
import { applyEvent, fromSnapshot, withBuffered, withRecord } from "./state.js";
import { getSetting, setSetting } from "../browserStorage.js";
import { withAgentLabels } from "./agentLabels.js";
import { refreshAgentApps } from "./agentApps.js";

const EVENTS_BUFFERED = 300;
export const PHONE_QUERY = "(max-width: 719px)";
export const STILL_QUERY = "(prefers-reduced-motion: reduce)";
// A window this wide has room for the history beside the frame; a narrower one opens it under the frame.
export const WIDE_QUERY = "(min-width: 1160px)";
const TALL_QUERY = "(min-width: 1160px) and (min-height: 760px)";

export const HISTORY_KEY = "dashboard.history";
export const TIMELINE_KEY = "dashboard.timeline";
const OUTLINES_KEY = "dashboard.outlines";

// Whether the stage draws its outlines: the check's boxes (findings) and the agents' marks
// (building marks, change flashes, what a call is on). Both are on until the person turns them off.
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

// Whether the timeline shows every lane ("open") or is folded to the shot strip ("closed").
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

/** The snapshot plus the live stream. Returns the data and how to reload it. */
export function useDashboardData() {
  const [data, setData] = useState(null);
  const [error, setError] = useState("");
  const [connection, setConnection] = useState({ state: "connecting", text: "connecting…" });
  const position = useRef({ seq: 0, boot: null });
  const buffer = useRef([]);
  const loading = useRef(null);
  const projectRef = useRef(null);
  const dropped = useRef(false);
  const serviceStopped = useRef(false);
  const statusTimer = useRef(null);
  const reloadTimer = useRef(null);

  // `followed`: this load follows an agent to its project (the follow effect may let it go).
  const load = useCallback(async (projectId = projectRef.current, followed = false) => {
    const ticket = { followed: followed ? projectId : null };
    loading.current = ticket;
    try {
      const value = await server.snapshot(projectId);
      if (loading.current !== ticket) return;
      position.current = { seq: value.seq, boot: value.boot };
      projectRef.current = value.projectId;
      // Events that arrived while the snapshot was on its way still count.
      setData((previous) => withBuffered(fromSnapshot(value, previous), buffer.current));
      setError("");
    } catch (cause) {
      if (loading.current === ticket) setError(cause.message);
    }
  }, []);

  const showStatus = useCallback((state, text, settle) => {
    clearTimeout(statusTimer.current);
    setConnection({ state, text });
    if (settle) statusTimer.current = setTimeout(() => setConnection({ state: "live", text: "live" }), 8000);
  }, []);

  useEffect(() => {
    let stop = () => {};
    let active = true;
    (async () => {
      try { await server.startSession(); } catch (cause) { setError(cause.message); }
      if (!active) return;
      await load(null);
      if (!active) return;
      stop = openStream({
        position: () => position.current,
        onEvent(event) {
          if (Number.isSafeInteger(event.seq) && event.seq > position.current.seq) position.current = { ...position.current, seq: event.seq };
          buffer.current.push(event);
          if (buffer.current.length > EVENTS_BUFFERED) buffer.current.shift();
          if (event.type === "projects" || event.type === "lifecycle") {
            clearTimeout(reloadTimer.current);
            reloadTimer.current = setTimeout(() => load(), 300);
          }
          if (event.type === "readiness") {
            refreshAgentApps(true);
          }
          setData((state) => (state ? applyEvent(state, event) : state));
        },
        onResync() {
          buffer.current = [];
          load().then(() => { if (dropped.current) showStatus("live", "reconnected, re-read everything", true); dropped.current = false; });
        },
        onStatus(status) {
          if (status.state === "reconnecting") {
            dropped.current = true;
            // While the Mac app says its service stopped, that message stays on the line.
            if (!serviceStopped.current) showStatus("reconnecting", "reconnecting…");
            return;
          }
          if (status.replayed !== undefined && dropped.current) { dropped.current = false; showStatus("live", `reconnected, replayed ${status.replayed} events`, true); return; }
          if (!dropped.current) showStatus("live", "live");
        },
      });
    })();
    return () => { active = false; stop(); clearTimeout(statusTimer.current); clearTimeout(reloadTimer.current); };
  }, [load, showStatus]);

  // In the Mac app, the app itself reports its local service. When it gave up restarting it, say so
  // and how to restart it; once it is back, the stream reconnects and reports that as usual.
  useEffect(() => {
    let unsubscribe;
    try {
      unsubscribe = globalThis.kinoDesktop?.onServiceStatus?.((status) => {
        const line = desktopServiceLine(status);
        const wasStopped = serviceStopped.current;
        serviceStopped.current = line !== null;
        if (line) showStatus(line.state, line.text);
        else if (wasStopped) showStatus("reconnecting", "reconnecting…");
      });
    } catch { /* The stream still reports the connection. */ }
    return () => { if (typeof unsubscribe === "function") unsubscribe(); };
  }, [showStatus]);

  // A newer document revision arrived: read it, retrying transient failures up to 3 times.
  useEffect(() => {
    if (!data?.behind || !data.projectId) return undefined;
    const controller = new AbortController();
    let timer = null;
    const delays = [500, 1500, 3500];
    const fetchWithRetry = (attempt) => {
      server.projectRecord(data.projectId, { signal: controller.signal })
        .then((record) => { if (!controller.signal.aborted) setData((state) => withRecord(state, record)); })
        .catch(() => {
          if (controller.signal.aborted || attempt >= delays.length) return;
          timer = setTimeout(() => fetchWithRetry(attempt + 1), delays[attempt]);
        });
    };
    fetchWithRetry(0);
    return () => { controller.abort(); clearTimeout(timer); };
  }, [data?.behind, data?.projectId, data?.wantRev]);

  // Every screen draws an agent by its label ("Agent", "Agent 2"), not the name kino gave it (agentLabels.js).
  // The numbers stay while the project is open: the order so far goes into the next labels.
  const agentOrder = useRef({ projectId: null, ids: [] });
  const shown = useMemo(() => {
    const known = agentOrder.current.projectId === data?.projectId ? agentOrder.current.ids : [];
    const next = withAgentLabels(data, known);
    agentOrder.current = { projectId: data?.projectId ?? null, ids: [...(next?.agentLabels?.keys() ?? [])] };
    return next;
  }, [data]);
  // The follow effect's side of a load: the project a followed load is on its way for, and letting it go.
  const followed = useMemo(() => ({ project: () => loading.current?.followed ?? null, drop: () => { loading.current = null; } }), []);
  return { data: shown, setData, error, connection, load, followed };
}
