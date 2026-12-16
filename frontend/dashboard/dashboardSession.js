// Deep plain-JavaScript dashboard session module (no React or DOM dependency).
// Owns snapshot loading, load-ticket race rejection, SSE stream lifecycle, sequence/boot cursor,
// rolling event buffer, behind-revision retries, stable agent labels, synchronous busy guards,
// pointing-request coalescing, and server actions behind a pluggable adapter interface.
import * as server from "./api.js";
import { desktopServiceLine, openStream } from "./stream.js";
import { applyEvent, fromSnapshot, withBuffered, withRecord } from "./state.js";
import { withAgentLabels } from "./agentLabels.js";
import { refreshAgentApps } from "./agentApps.js";

const EVENTS_BUFFERED = 300;
const RETRY_DELAYS_MS = [500, 1500, 3500];
const RELOAD_DEBOUNCE_MS = 300;
const STATUS_SETTLE_MS = 8000;

export const INITIAL_BUSY = Object.freeze({
  cancelRender: false,
  approval: false,
  stop: false,
  hold: false,
  recording: false,
  project: false,
  note: false,
  render: false,
  share: false,
});

const desktopBridge = () => globalThis.kinoDesktop ?? globalThis.window?.kinoDesktop ?? null;

/** Production adapter backed by the live kino HTTP/SSE server and optional desktop preload bridge. */
export function createServerSessionAdapter(overrides = {}) {
  return {
    startSession: () => server.startSession(),
    snapshot: (projectId) => server.snapshot(projectId),
    projectRecord: (projectId, opts) => server.projectRecord(projectId, opts),
    openStream: (handlers) => openStream(handlers),
    onServiceStatus: (listener) => {
      try {
        return desktopBridge()?.onServiceStatus?.(listener);
      } catch {
        return undefined;
      }
    },
    restartService: async () => {
      const bridge = desktopBridge();
      if (bridge?.restartService) {
        const reply = await bridge.restartService();
        if (reply && reply.ok === false) throw new Error(reply.error || "Could not restart local service.");
        return reply;
      }
      globalThis.location?.reload?.();
      return { ok: true };
    },
    onReadiness: () => refreshAgentApps(true),
    act: (tool, input, opts) => server.act(tool, input, opts),
    answerApproval: (id, body) => server.answerApproval(id, body),
    answerStop: (projectId, body) => server.answerStop(projectId, body),
    reopenStop: (projectId, id) => server.reopenStop(projectId, id),
    keepAsking: (projectId) => server.keepAsking(projectId),
    undoTurn: (projectId, turnId) => server.undoTurn(projectId, turnId),
    setHold: (on, note) => server.setHold(on, note),
    stopRecording: () => server.stopRecording(),
    openRender: (jobId) => server.openRender(jobId),
    revokeShare: (projectId, linkId) => server.revokeShare(projectId, linkId),
    restoreProject: (id) => server.restoreProject(id),
    turnReview: (projectId, turnId) => server.turnReview(projectId, turnId),
    point: (project, sceneId, layerIds, range) => server.point(project, sceneId, layerIds, range),
    saveSettings: (change) => server.saveSettings(change),
    clearCache: () => server.clearCache(),
    clearRenderCache: () => server.clearRenderCache(),
    sendChat: (body) => server.sendChat(body),
    stopChat: (body) => server.stopChat(body),
    continueAgent: (projectId) => server.continueAgent(projectId),
    uploadMedia: (file, projectId) => server.uploadMedia(file, projectId),
    ...overrides,
  };
}

/**
 * In-memory test adapter implementing the exact same seam as createServerSessionAdapter.
 * Lets Node unit tests drive snapshot timing, out-of-order load tickets, buffered stream events,
 * resyncs, behind-revision retries, desktop service notices, and concurrent action calls directly.
 */
export function createMemorySessionAdapter({
  snapshots = {},
  records = {},
  handlers = {},
} = {}) {
  const calls = [];
  let streamHandlers = null;
  let serviceListener = null;
  let streamClosed = false;
  let readinessCalls = 0;

  const recordCall = (name, args) => { calls.push({ name, args }); };

  const adapter = {
    startSession: async () => {
      recordCall("startSession", []);
      if (handlers.startSession) return handlers.startSession();
      return { ok: true };
    },
    snapshot: async (projectId) => {
      recordCall("snapshot", [projectId]);
      if (handlers.snapshot) return handlers.snapshot(projectId);
      const key = projectId ?? "__default__";
      const snap = snapshots[key] ?? snapshots.__default__;
      if (!snap) throw new Error(`No snapshot configured for ${String(projectId)}`);
      return typeof snap === "function" ? snap(projectId) : structuredClone(snap);
    },
    projectRecord: async (projectId, opts) => {
      recordCall("projectRecord", [projectId, opts]);
      if (handlers.projectRecord) return handlers.projectRecord(projectId, opts);
      const rec = records[projectId];
      if (!rec) throw new Error(`No record configured for ${String(projectId)}`);
      return typeof rec === "function" ? rec(projectId, opts) : structuredClone(rec);
    },
    openStream: (h) => {
      recordCall("openStream", []);
      streamHandlers = h;
      streamClosed = false;
      return () => {
        streamClosed = true;
        if (streamHandlers === h) streamHandlers = null;
      };
    },
    onServiceStatus: (listener) => {
      serviceListener = listener;
      return () => {
        if (serviceListener === listener) serviceListener = null;
      };
    },
    restartService: async () => {
      recordCall("restartService", []);
      if (handlers.restartService) return handlers.restartService();
      return { ok: true };
    },
    onReadiness: () => {
      readinessCalls += 1;
      recordCall("onReadiness", []);
      if (handlers.onReadiness) handlers.onReadiness();
    },
    act: async (tool, input, opts) => {
      recordCall("act", [tool, input, opts]);
      if (handlers.act) return handlers.act(tool, input, opts);
      return { isError: false, text: `${tool} ok`, data: {} };
    },
    answerApproval: async (id, body) => {
      recordCall("answerApproval", [id, body]);
      if (handlers.answerApproval) return handlers.answerApproval(id, body);
      return { approval: { id, status: body.decision === "allow" ? "allowed" : "denied" } };
    },
    answerStop: async (projectId, body) => {
      recordCall("answerStop", [projectId, body]);
      if (handlers.answerStop) return handlers.answerStop(projectId, body);
      return { ok: true };
    },
    reopenStop: async (projectId, id) => {
      recordCall("reopenStop", [projectId, id]);
      if (handlers.reopenStop) return handlers.reopenStop(projectId, id);
      return { ok: true };
    },
    keepAsking: async (projectId) => {
      recordCall("keepAsking", [projectId]);
      if (handlers.keepAsking) return handlers.keepAsking(projectId);
      return { ok: true };
    },
    undoTurn: async (projectId, turnId) => {
      recordCall("undoTurn", [projectId, turnId]);
      if (handlers.undoTurn) return handlers.undoTurn(projectId, turnId);
      return { reverted: [{ turn: turnId, rev: 1 }] };
    },
    setHold: async (on, note) => {
      recordCall("setHold", [on, note]);
      if (handlers.setHold) return handlers.setHold(on, note);
      return { hold: { on: Boolean(on), note: note ?? "" } };
    },
    stopRecording: async () => {
      recordCall("stopRecording", []);
      if (handlers.stopRecording) return handlers.stopRecording();
      return { stopped: { seconds: 5 } };
    },
    openRender: async (jobId) => {
      recordCall("openRender", [jobId]);
      if (handlers.openRender) return handlers.openRender(jobId);
      return { ok: true };
    },
    revokeShare: async (projectId, linkId) => {
      recordCall("revokeShare", [projectId, linkId]);
      if (handlers.revokeShare) return handlers.revokeShare(projectId, linkId);
      return { ok: true };
    },
    restoreProject: async (id) => {
      recordCall("restoreProject", [id]);
      if (handlers.restoreProject) return handlers.restoreProject(id);
      return { ok: true };
    },
    turnReview: async (projectId, turnId) => {
      recordCall("turnReview", [projectId, turnId]);
      if (handlers.turnReview) return handlers.turnReview(projectId, turnId);
      return { changes: { scenes: [] } };
    },
    point: async (project, sceneId, layerIds, range) => {
      recordCall("point", [project, sceneId, layerIds, range]);
      if (handlers.point) return handlers.point(project, sceneId, layerIds, range);
      return { ok: true };
    },
    saveSettings: async (change) => {
      recordCall("saveSettings", [change]);
      if (handlers.saveSettings) return handlers.saveSettings(change);
      return { ok: true };
    },
    clearCache: async () => {
      recordCall("clearCache", []);
      if (handlers.clearCache) return handlers.clearCache();
      return { cleared: true };
    },
    clearRenderCache: async () => {
      recordCall("clearRenderCache", []);
      if (handlers.clearRenderCache) return handlers.clearRenderCache();
      return { inUse: 0 };
    },
    sendChat: async (body) => {
      recordCall("sendChat", [body]);
      if (handlers.sendChat) return handlers.sendChat(body);
      return { chat: { id: "c1", projectId: body.project ?? null, messages: [] } };
    },
    stopChat: async (body) => {
      recordCall("stopChat", [body]);
      if (handlers.stopChat) return handlers.stopChat(body);
      return { ok: true };
    },
    continueAgent: async (projectId) => {
      recordCall("continueAgent", [projectId]);
      if (handlers.continueAgent) return handlers.continueAgent(projectId);
      return { ok: true };
    },
    uploadMedia: async (file, projectId) => {
      recordCall("uploadMedia", [file, projectId]);
      if (handlers.uploadMedia) return handlers.uploadMedia(file, projectId);
      return { id: "m1", name: file?.name ?? "clip.mp4", mime: file?.type ?? "video/mp4", src: "/media/m1" };
    },
  };

  return {
    adapter,
    calls,
    get streamClosed() { return streamClosed; },
    get readinessCalls() { return readinessCalls; },
    position: () => streamHandlers?.position?.() ?? null,
    emitEvent: (event) => streamHandlers?.onEvent?.(event),
    emitResync: () => streamHandlers?.onResync?.(),
    emitStatus: (status) => streamHandlers?.onStatus?.(status),
    emitServiceStatus: (status) => serviceListener?.(status),
  };
}

/**
 * Creates a standalone dashboard session managing live snapshot/stream sync,
 * load tickets, busy guards, behind-revision retries, pointing queues, and actions.
 */
export function createDashboardSession({
  adapter = createServerSessionAdapter(),
  retryDelaysMs = RETRY_DELAYS_MS,
  reloadDebounceMs = RELOAD_DEBOUNCE_MS,
  statusSettleMs = STATUS_SETTLE_MS,
} = {}) {
  let rawData = null;
  let agentOrder = { projectId: null, ids: [] };
  let state = {
    data: null,
    error: "",
    connection: { state: "connecting", text: "connecting…" },
    busy: { ...INITIAL_BUSY },
    restartingService: false,
  };

  const listeners = new Set();
  const emit = () => {
    for (const listener of listeners) listener();
  };

  let position = { seq: 0, boot: null };
  let buffer = [];
  let loadingTicket = null;
  let activeProjectId = null;
  let dropped = false;
  let serviceStopped = false;
  let statusTimer = null;
  let reloadTimer = null;
  let started = false;
  let runId = 0;
  let stopStream = () => {};
  let unsubscribeService = null;

  // Behind-revision fetch state so duplicate/superseded fetches abort cleanly.
  let behindKey = "";
  let behindController = null;
  let behindTimer = null;

  // Pointing queue: at most one server.point request in flight; newer changes coalesce.
  const pointQueue = { busy: false, next: null };

  const labelData = (nextRaw) => {
    if (!nextRaw) {
      agentOrder = { projectId: null, ids: [] };
      return null;
    }
    const known = agentOrder.projectId === nextRaw.projectId ? agentOrder.ids : [];
    const labeled = withAgentLabels(nextRaw, known);
    agentOrder = {
      projectId: nextRaw.projectId ?? null,
      ids: [...(labeled?.agentLabels?.keys() ?? [])],
    };
    return labeled;
  };

  const cancelBehindFetch = () => {
    if (behindController) {
      behindController.abort();
      behindController = null;
    }
    clearTimeout(behindTimer);
    behindTimer = null;
    behindKey = "";
  };

  const syncBehindFetch = (nextData) => {
    if (!started || !nextData?.behind || !nextData.projectId) {
      cancelBehindFetch();
      return;
    }
    const key = `${nextData.projectId}:${nextData.wantRev ?? ""}`;
    if (key === behindKey) return;
    cancelBehindFetch();
    behindKey = key;
    const fetchRun = runId;
    const controller = new AbortController();
    behindController = controller;
    const fetchWithRetry = (attempt) => {
      adapter.projectRecord(nextData.projectId, { signal: controller.signal })
        .then((record) => {
          if (controller.signal.aborted || runId !== fetchRun) return;
          updateRawData((current) => withRecord(current, record));
        })
        .catch(() => {
          if (controller.signal.aborted || runId !== fetchRun || attempt >= retryDelaysMs.length) return;
          behindTimer = setTimeout(() => {
            if (runId === fetchRun && !controller.signal.aborted) fetchWithRetry(attempt + 1);
          }, retryDelaysMs[attempt]);
        });
    };
    fetchWithRetry(0);
  };

  const commit = (patch) => {
    state = { ...state, ...patch };
    emit();
  };

  const updateRawData = (updater, extraPatch = null) => {
    const nextRaw = typeof updater === "function" ? updater(rawData) : updater;
    if (nextRaw === rawData && !extraPatch) return;
    rawData = nextRaw;
    const labeled = labelData(rawData);
    commit({ ...(extraPatch ?? {}), data: labeled });
    syncBehindFetch(labeled);
  };

  const showStatus = (connState, text, settle = false, expectedRun = runId) => {
    clearTimeout(statusTimer);
    commit({ connection: { state: connState, text } });
    if (settle) {
      statusTimer = setTimeout(() => {
        if (runId === expectedRun && started) commit({ connection: { state: "live", text: "live" } });
      }, statusSettleMs);
    }
  };

  /** Loads a snapshot for projectId (or active project); stale tickets and stopped runs are dropped safely. */
  const load = async (projectId = activeProjectId, followed = false, expectedRun = runId) => {
    const ticket = { followed: followed ? projectId : null, projectId };
    loadingTicket = ticket;
    try {
      const value = await adapter.snapshot(projectId);
      if (runId !== expectedRun || loadingTicket !== ticket) return null;
      loadingTicket = null;
      position = { seq: value.seq, boot: value.boot };
      activeProjectId = value.projectId;
      // Events that arrived while the snapshot was on its way still count.
      updateRawData((previous) => withBuffered(fromSnapshot(value, previous), buffer), { error: "" });
      return state.data;
    } catch (cause) {
      if (runId === expectedRun && loadingTicket === ticket) {
        loadingTicket = null;
        commit({ error: cause?.message ?? String(cause) });
      }
      return null;
    }
  };

  /**
   * Reads the snapshot again by itself (the project list changed, or the stream lost its place).
   * While a switch to another project is on its way, it reads that project: re-reading the one
   * on screen would replace the switch and leave the person on the project they just left.
   */
  const reload = (expectedRun) => {
    const pending = loadingTicket;
    return load(pending?.projectId ?? activeProjectId, Boolean(pending?.followed), expectedRun);
  };

  const start = async () => {
    if (started) return;
    started = true;
    const myRun = ++runId;
    const isActive = () => started && runId === myRun;

    const unsub = adapter.onServiceStatus?.((status) => {
      if (!isActive()) return;
      const line = desktopServiceLine(status);
      const wasStopped = serviceStopped;
      serviceStopped = line !== null;
      if (line) showStatus(line.state, line.text, false, myRun);
      else if (wasStopped) showStatus("reconnecting", "reconnecting…", false, myRun);
    });
    if (typeof unsub === "function") unsubscribeService = unsub;

    try {
      await adapter.startSession();
    } catch (cause) {
      if (isActive()) commit({ error: cause?.message ?? String(cause) });
    }
    if (!isActive()) return;

    await load(null, false, myRun);
    if (!isActive()) return;

    stopStream = adapter.openStream({
      position: () => position,
      onEvent(event) {
        if (!isActive()) return;
        if (Number.isSafeInteger(event.seq) && event.seq > position.seq) {
          position = { ...position, seq: event.seq };
        }
        buffer.push(event);
        if (buffer.length > EVENTS_BUFFERED) buffer.shift();
        if (event.type === "projects" || event.type === "lifecycle") {
          clearTimeout(reloadTimer);
          reloadTimer = setTimeout(() => { if (isActive()) reload(myRun); }, reloadDebounceMs);
        }
        if (event.type === "readiness") {
          adapter.onReadiness?.();
        }
        updateRawData((current) => (current ? applyEvent(current, event) : current));
      },
      onResync() {
        if (!isActive()) return;
        buffer = [];
        reload(myRun).then((loaded) => {
          if (!isActive() || !loaded) return;
          if (dropped) showStatus("live", "reconnected, re-read everything", true, myRun);
          dropped = false;
        });
      },
      onStatus(status) {
        if (!isActive()) return;
        if (status.state === "reconnecting") {
          dropped = true;
          if (!serviceStopped) showStatus("reconnecting", "reconnecting…", false, myRun);
          return;
        }
        if (status.replayed !== undefined && dropped) {
          dropped = false;
          showStatus("live", `reconnected, replayed ${status.replayed} events`, true, myRun);
          return;
        }
        if (!dropped) showStatus("live", "live", false, myRun);
      },
    });
  };

  const stop = () => {
    runId += 1;
    started = false;
    loadingTicket = null;
    pointQueue.next = null;
    holdInFlight = null;
    stopStream();
    stopStream = () => {};
    if (typeof unsubscribeService === "function") {
      unsubscribeService();
      unsubscribeService = null;
    }
    clearTimeout(statusTimer);
    clearTimeout(reloadTimer);
    cancelBehindFetch();
  };

  /** Runs a busy-guarded action, returning { skipped: true } on concurrent double-sends. */
  const guarded = async (key, work) => {
    if (state.busy[key]) return { skipped: true, value: undefined };
    commit({ busy: { ...state.busy, [key]: true } });
    try {
      return { skipped: false, value: await work() };
    } finally {
      commit({ busy: { ...state.busy, [key]: false } });
    }
  };

  const restartService = async () => {
    if (state.restartingService) return undefined;
    commit({ restartingService: true });
    try {
      return await adapter.restartService();
    } finally {
      commit({ restartingService: false });
    }
  };

  /** Coalesces pointing requests so at most one request is in flight and latest state always lands. */
  const sendPoint = (body, onError) => {
    pointQueue.next = body;
    if (pointQueue.busy) return Promise.resolve();
    pointQueue.busy = true;
    const pointRun = runId;
    return (async () => {
      try {
        while (pointQueue.next && runId === pointRun) {
          const { project, sceneId, layerIds, range } = pointQueue.next;
          pointQueue.next = null;
          try {
            await adapter.point(project, sceneId, layerIds, range);
          } catch (cause) {
            if (runId === pointRun) onError?.(cause);
          }
        }
      } finally {
        pointQueue.busy = false;
      }
    })();
  };

  const followed = {
    project: () => loadingTicket?.followed ?? null,
    drop: () => { loadingTicket = null; },
  };

  // Hold toggle serialization: double-presses for the same target state are skipped while in
  // flight, while an opposite toggle (e.g. pressing h right after SSE shows On hold from H)
  // queues behind the in-flight request so the user's release is never dropped.
  let holdInFlight = null;
  const setHold = (on, note = "") => {
    const target = Boolean(on);
    if (holdInFlight) {
      if (holdInFlight.on === target) return Promise.resolve({ skipped: true, value: undefined });
      const holdRun = runId;
      return holdInFlight.done.catch(() => {}).then(() => (runId === holdRun ? setHold(target, note) : { skipped: true, value: undefined }));
    }
    const done = guarded("hold", () => adapter.setHold(target, note)).finally(() => {
      if (holdInFlight?.done === done) holdInFlight = null;
    });
    holdInFlight = { on: target, done };
    return done;
  };

  // High-level server actions (busy-guarded actions return { skipped, value }).
  const actions = {
    act: (tool, input, opts) => adapter.act(tool, input, opts),
    createProject: ({ width, height, fps }) => guarded("project", () => adapter.act("project", { action: "create", width, height, fps })),
    projectAction: (action, id) => guarded("project", () => adapter.act("project", { action, id })),
    restoreProject: (id) => guarded("project", () => adapter.restoreProject(id)),
    sendNote: async (projectId, text, extra = {}) => {
      const reply = await adapter.act("notes", { action: "add", project: projectId, text, ...extra });
      if (reply.isError) throw new Error(reply.text);
      return reply.data?.note;
    },
    sendNoteGuarded: (projectId, text, extra = {}) => guarded("note", () => actions.sendNote(projectId, text, extra)),
    noteAct: async (projectId, payload) => {
      const reply = await adapter.act("notes", { project: projectId, ...payload });
      if (reply.isError) throw new Error(reply.text);
      return reply;
    },
    answerApproval: (id, body) => guarded("approval", () => adapter.answerApproval(id, body)),
    answerMaterial: (projectId, id, answer) => guarded("approval", () => adapter.act("notes", { action: "needs", project: projectId, id, answer })),
    answerStop: (projectId, body) => guarded("stop", () => adapter.answerStop(projectId, body)),
    reopenStop: (projectId, id) => adapter.reopenStop(projectId, id),
    keepAsking: (projectId) => guarded("stop", () => adapter.keepAsking(projectId)),
    undoTurn: (projectId, turnId) => adapter.undoTurn(projectId, turnId),
    setHold,
    stopRecording: () => guarded("recording", () => adapter.stopRecording()),
    startRender: ({ projectId, sceneId, quality = "final", format }) => guarded("render", () => adapter.act("render", {
      project: projectId, scene: sceneId, quality, ...(format ? { format } : {}),
    })),
    cancelRender: (jobId) => guarded("cancelRender", () => adapter.act("render", { action: "cancel", job: jobId })),
    openRender: (jobId) => adapter.openRender(jobId),
    createShareLink: (projectId, role, label) => guarded("share", () => adapter.act("project", {
      action: "share", id: projectId, role, name: label || "made on the dashboard",
    })),
    revokeShare: (projectId, linkId) => adapter.revokeShare(projectId, linkId),
    turnReview: (projectId, turnId) => adapter.turnReview(projectId, turnId),
    saveSettings: (change) => adapter.saveSettings(change),
    clearCache: () => adapter.clearCache(),
    clearRenderCache: () => adapter.clearRenderCache(),
    sendChat: (body) => adapter.sendChat(body),
    stopChat: (body) => adapter.stopChat(body),
    continueAgent: (projectId) => adapter.continueAgent(projectId),
    uploadMedia: (file, projectId) => adapter.uploadMedia(file, projectId),
    editDocument: (projectId, ops) => adapter.act("edit", { project: projectId, ops }),
  };

  return {
    start,
    stop,
    load,
    followed,
    restartService,
    sendPoint,
    isPointingBusy: () => pointQueue.busy,
    patchData: (updater) => updateRawData(updater),
    getState: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    actions,
  };
}
