// The dashboard's live connection: server-sent events from GET /api/dashboard/stream.
// After a drop it reconnects with the last event number it saw (`since`) and the server's boot
// id, and the server replays exactly what was missed. When that is not possible (the server
// restarted, or too much was missed) the server says "resync" and the dashboard re-reads the
// snapshot. Either way the dashboard says what happened (plan §5.11).

import { readDocumentHidden } from "./useDocumentHidden.js";

const RETRY_MS = [500, 1000, 2000, 4000, 8000];
// Backend sends `event: ping` every 20 s; if 50 s pass with no ping or event while visible,
// treat the connection as dead and reconnect.
export const HEARTBEAT_TIMEOUT_MS = 50_000;

/** Jittered reconnect delay (+/- 25%) for retry `attempt` (0-based). */
export function nextRetryDelay(attempt, random = Math.random) {
  const base = RETRY_MS[Math.min(Math.max(0, attempt), RETRY_MS.length - 1)];
  const jitter = 0.75 + Math.max(0, Math.min(1, random())) * 0.5;
  return Math.round(base * jitter);
}

/**
 * Opens the stream. `position()` returns { seq, boot } of the data on screen.
 * Handlers: onEvent(event), onResync(), onStatus({ state, replayed? }).
 * Returns a function that closes it.
 */
export function openStream({
  position,
  onEvent,
  onResync,
  onStatus,
  EventSourceImpl = globalThis.EventSource,
  doc = globalThis.document,
  random = Math.random,
  setTimer = setTimeout,
  clearTimer = clearTimeout,
  heartbeatMs = HEARTBEAT_TIMEOUT_MS,
}) {
  let source = null;
  let closed = false;
  let attempt = 0;
  let retryTimer = null;
  let watchdogTimer = null;
  let waitingForVisible = false;

  const clearWatchdog = () => {
    if (watchdogTimer !== null) {
      clearTimer(watchdogTimer);
      watchdogTimer = null;
    }
  };
  const clearRetry = () => {
    if (retryTimer !== null) {
      clearTimer(retryTimer);
      retryTimer = null;
    }
  };

  function dropAndSchedule() {
    clearWatchdog();
    clearRetry();
    source?.close();
    source = null;
    if (closed) return;
    onStatus({ state: "reconnecting" });
    if (readDocumentHidden(doc)) {
      waitingForVisible = true;
      return;
    }
    const delay = nextRetryDelay(attempt, random);
    attempt += 1;
    retryTimer = setTimer(() => {
      retryTimer = null;
      connect();
    }, delay);
  }

  function armWatchdog() {
    clearWatchdog();
    if (closed || !source || readDocumentHidden(doc)) return;
    watchdogTimer = setTimer(() => {
      watchdogTimer = null;
      if (!closed && source && !readDocumentHidden(doc)) dropAndSchedule();
    }, heartbeatMs);
  }

  function connect() {
    if (closed) return;
    clearRetry();
    clearWatchdog();
    waitingForVisible = false;
    const { seq, boot } = position();
    const query = boot ? `?since=${seq}&boot=${encodeURIComponent(boot)}` : "";
    source = new EventSourceImpl(`/api/dashboard/stream${query}`);
    armWatchdog();
    const onAlive = () => {
      attempt = 0;
      armWatchdog();
    };
    source.addEventListener?.("ping", onAlive);
    source.onmessage = (message) => {
      let event;
      try { event = JSON.parse(message.data); } catch { return; }
      onAlive();
      if (event.type === "hello") { onStatus({ state: "live" }); if (event.boot !== position().boot) onResync(); return; }
      if (event.type === "resync") { onStatus({ state: "live", resynced: true }); onResync(); return; }
      if (event.type === "replayed") { onStatus({ state: "live", replayed: event.count }); return; }
      onEvent(event);
    };
    source.onerror = () => {
      dropAndSchedule();
    };
  }

  const onVisibility = () => {
    if (closed) return;
    if (readDocumentHidden(doc)) {
      clearWatchdog();
      if (retryTimer !== null) {
        clearRetry();
        waitingForVisible = true;
      }
      return;
    }
    if (waitingForVisible || !source) {
      waitingForVisible = false;
      attempt = 0;
      connect();
    } else {
      armWatchdog();
    }
  };

  doc?.addEventListener?.("visibilitychange", onVisibility);
  connect();
  return () => {
    closed = true;
    clearRetry();
    clearWatchdog();
    doc?.removeEventListener?.("visibilitychange", onVisibility);
    source?.close();
    source = null;
  };
}

/**
 * The status line for the Mac app's own report on its local service (window.kinoDesktop
 * .onServiceStatus: "ready", "reconnecting" or "failed"), or null to leave the line to the stream.
 * Only "failed" needs its own words: the app stopped trying to restart the service, so the
 * stream's "reconnecting…" would never end, and the person has to restart it from the View menu.
 */
export function desktopServiceLine(status) {
  return status === "failed" ? { state: "failed", text: "local service stopped · View › Restart local service" } : null;
}
