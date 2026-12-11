// The dashboard (plan §5): what the agent is doing and making, live. It reads one snapshot,
// then applies the event stream. People answer approvals and stops, hold agent writes, undo
// turns, leave notes, change settings and export here; they do not edit by hand.
//
// Data flow: api.snapshot() → state.fromSnapshot → stream events → state.applyEvent → panes.
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createPortal, flushSync } from "react-dom";
import "./dashboard.css";
import "./stage.css";
import "./page.css";
import "./tooltip.css";
import * as server from "./api.js";
import { accessHeaders } from "../client.js";
import { Tooltip } from "./tooltip.jsx";
import { readDocumentHidden, useDocumentHidden } from "./useDocumentHidden.js";
import { createPictureClock, createPlaybackClock, createTimeStore, decodeSound, frameStart } from "./playbackClock.js";
import { useReactions } from "./useReactions.js";
import { createMediaKeys } from "./mediaKeys.js";
import { loadBrowserFonts } from "../browserFonts.js";
import { defaultFonts } from "../../engine/fonts.js";
import { dimensionsForFormat } from "../../engine/blocks/formats.js";
import { documentFontReferences } from "../../engine/fontDocuments.js";
import { fontGlyphReferences } from "../../engine/fontGlyphReferences.js";
import { desktopServiceLine, openStream } from "./stream.js";
import { tickWhileShown } from "./visibleClock.js";
import { applyEvent, withBuffered, openTryOf, attention, backgroundCheckInput, briefRows, fromSnapshot, keyTarget, movedNeedWords, needKey, needsShift, needsYouRows, noteRows, otherStops, pendingApprovals, pointRange, quietToTell, recommendedOption, seenImages, stopAnswer, stopAnswered, stopChanges, stopRows, timelineRows, turnChips, turnRows, variantChoices, videoLayers, waitingStopOf, withRecord } from "./state.js";
import { isTyping, keyAction } from "./keys.js";
import { otherTheme, showTheme, startTheme, switchTheme } from "./theme.js";
import { getSetting, setSetting } from "../browserStorage.js";
import { BootScreen } from "./bootScreen.jsx";
import { PageFoot, ToolIcon, Voice } from "./voice.jsx";

// Whether the stage draws its outlines: the check's boxes (findings) and the agents' marks
// (building marks, change flashes, what a call is on). Both are on until the person turns them off.
const OUTLINES_KEY = "dashboard.outlines";
function readOutlines() {
  let saved = null;
  try { saved = JSON.parse(getSetting(OUTLINES_KEY) ?? "null"); } catch { /* not kept */ }
  return { findings: saved?.findings !== false, marks: saved?.marks !== false };
}
function keepOutlines({ findings, marks }) {
  setSetting(OUTLINES_KEY, JSON.stringify({ findings, marks }));
}
import { listenForEditCommands } from "../desktopEdit.js";
import { askForNotifications, notify, showCount } from "./notify.js";
import { clock, cut } from "./format.js";
import { Icon, Menu, StatusLine } from "./panes.jsx";
import { SessionPane, useSections } from "./sessionPane.jsx";
import { StagePane } from "./stagePane.jsx";
import { lookMoment, SeenPane } from "./seenPane.jsx";
import { LogPane } from "./logPane.jsx";
import { TimelinePane } from "./timelinePane.jsx";
import { Icon as LineIcon } from "./controls.jsx";
import { agentChips, idleLine, renderAgent, runningRender } from "./topbar.js";
import { useRenderFill } from "./renderFill.js";
import { usePreviewList } from "./previewCache.jsx";
import { AgentPane } from "./agentPane.jsx";
import { agentOfCalls, boxChat, canWake, firstOpenMode, formatStagedMediaPrompt, hasVisualScene, needWords, renderStageInfo, renderTooltip, shownAgent, undoableTurn, wakeFor } from "./agentView.js";
import { theAgent, withAgentLabels } from "./agentLabels.js";
import { noteCursorRows, noteGroups, noteReader, readerLine } from "./noteSpot.js";
import { AgentMark } from "./agentMark.jsx";
import { markTimelineSeen } from "./timeline.jsx";
import { PresenceAnnouncer } from "./presence.jsx";
import { followStart, newestPresence, serverNow } from "./presence.js";
import { BriefCard } from "./brief.jsx";
import { BriefScreen } from "./briefPage.jsx";
import { ShareBox } from "./shareBox.jsx";
import { copyText } from "./copyText.js";
import { ApprovalCard, ApprovalScreen, CommandLine, ConfirmBox, HelpScreen, ProjectsScreen, TranscriptScreen, TurnScreen, VariantsScreen } from "./screens.jsx";
import { SettingsScreen } from "./settings.jsx";
import { refreshAgentApps } from "./agentApps.js";
import { StopCard, StopDone, StopElsewhere, StopScreen, StopsCard, StopSettings } from "./stops.jsx";
import { BoardScreen } from "./board.jsx";
import { directionWords } from "./boardRows.js";
import { QUESTION_HOLD_MS, TryScreen } from "./tries.jsx";
import { LibraryScreen } from "./library.jsx";
import { CrewScreen } from "./crew.jsx";
import { followAtStart, followChange, followOpen, followProject } from "./follow.js";
import { InspireScreen } from "./inspire.jsx";
import { ReferenceFrame } from "./inspireLive.jsx";
import { JudgeBox } from "./judge.jsx";
import { PickBox } from "./picks.jsx";
import { STOP_WORDS } from "./words.js";
import { needsBar } from "./needsBar.js";
import { externalMcpSession } from "./studioState.js";

// A screen recording's running time: 75 000 ms → "1:15".
const recClock = (ms) => {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};
const EVENTS_BUFFERED = 300;
const CHECK_DELAY_MS = 1200;
// How often the dashboard looks for an agent that went quiet (when that notification is on).
const QUIET_CHECK_MS = 5000;
const PHONE_QUERY = "(max-width: 719px)";
const STILL_QUERY = "(prefers-reduced-motion: reduce)";
// A window this wide has room for the history beside the frame; a narrower one opens it under the frame.
const WIDE_QUERY = "(min-width: 1160px)";
// Whether the person closed the history on a wide window ("closed"); kept via browserStorage.js.
const HISTORY_KEY = "dashboard.history";
function historyKeptOpen() {
  return getSetting(HISTORY_KEY) !== "closed";
}
// Whether the timeline shows every lane ("open") or is folded to the shot strip ("closed"); kept
// via browserStorage.js. Before the person has chosen, it is open on a window wide and tall enough to
// keep the frame large above it (the history beside the frame, not under it), else the strip.
const TIMELINE_KEY = "dashboard.timeline";
const TALL_QUERY = "(min-width: 1160px) and (min-height: 760px)";
function timelineKeptOpen() {
  const kept = getSetting(TIMELINE_KEY);
  if (kept === "open" || kept === "closed") return kept === "open";
  return typeof window === "undefined" || !window.matchMedia || window.matchMedia(TALL_QUERY).matches;
}
const PROJECT_SCOPED_SCREENS = new Set(["brief", "turn", "variants", "board", "try", "approval", "stop"]);

function useMedia(query) {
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

function useNow(ms) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => tickWhileShown(() => setNow(Date.now()), ms), [ms]);
  return now;
}

// Root clock that stays completely quiet while idle/hidden so the dashboard does 0 full-tree
// re-renders per second at rest. Ticks every 1 s only while an unread note waits to wake an agent,
// or every 5 s while an agent was active in the last 130 s.
function useCoarseNow(data, unread) {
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

/** Leaf component for the screen-recording timer so ticking every 1 s never re-renders Dashboard. */
function RecordingButton({ startedAt, onStop }) {
  const now = useNow(1000);
  const elapsed = recClock(now - startedAt);
  return (
    <Tooltip label="Stop recording (keeps footage recorded so far)">
      <button type="button" className="tb top-button recording" onClick={onStop}
        aria-label={`Recording the screen, ${elapsed}. Stop recording`}>
        <span className="rec-dot" aria-hidden="true" /><span className="rec-time">{elapsed}</span> Stop
      </button>
    </Tooltip>
  );
}

/**
 * Topbar Project Switcher dropdown (reusing the .menu portal pattern with GPU enter reveal):
 * lists recent projects (active project marked cleanly with check), plus quick actions:
 * "+ New video", "Brief & files", "All projects", and "Studio library".
 */
function ProjectSwitcher({ projectName, projectId, projects, currentScreen, still, onSelectProject, onNewVideo, onBrief, onAllProjects, onLibrary }) {
  const [place, setPlace] = useState(null);
  const buttonRef = useRef(null);
  const menuRef = useRef(null);
  const open = Boolean(place);

  const close = useCallback((refocus = false) => {
    setPlace(null);
    if (refocus) buttonRef.current?.focus();
  }, []);

  const toggle = () => {
    if (open) { close(false); return; }
    const rect = buttonRef.current?.getBoundingClientRect();
    if (!rect) return;
    setPlace({
      left: Math.max(8, Math.min(rect.left, window.innerWidth - 248)),
      top: rect.bottom + 4,
      minWidth: Math.max(rect.width, 232),
      maxHeight: Math.max(180, window.innerHeight - rect.bottom - 16),
    });
  };

  useEffect(() => {
    if (!open) return undefined;
    const items = [...(menuRef.current?.querySelectorAll('[role="menuitem"], [role="menuitemradio"]') ?? [])];
    (items.find((item) => item.getAttribute("aria-checked") === "true") ?? items[0])?.focus();
    const away = (event) => {
      if (!menuRef.current?.contains(event.target) && !buttonRef.current?.contains(event.target)) close(false);
    };
    const shut = () => close(false);
    const onEscape = (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close(true);
      }
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", onEscape, true);
    window.addEventListener("resize", shut);
    window.addEventListener("blur", shut);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", onEscape, true);
      window.removeEventListener("resize", shut);
      window.removeEventListener("blur", shut);
    };
  }, [open, close]);

  const onKeyDown = (event) => {
    event.stopPropagation();
    const items = [...(menuRef.current?.querySelectorAll('[role="menuitem"], [role="menuitemradio"]') ?? [])];
    const at = items.indexOf(window.document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[event.key];
    if (to !== undefined && items.length) {
      event.preventDefault();
      items[(to + items.length) % items.length]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      close(true);
    } else if (event.key === "Tab") {
      close(true);
    }
  };

  const recent = useMemo(() => {
    const list = Array.isArray(projects) ? [...projects] : [];
    list.sort((a, b) => String(b.updatedAt ?? b.createdAt ?? "").localeCompare(String(a.updatedAt ?? a.createdAt ?? "")));
    const top = list.slice(0, 6);
    if (projectId && !top.some((entry) => entry.id === projectId)) {
      const active = list.find((entry) => entry.id === projectId);
      if (active) return [active, ...top.slice(0, 5)];
    }
    return top;
  }, [projects, projectId]);

  const root = buttonRef.current?.closest(".dash") ?? (typeof window !== "undefined" ? window.document.body : null);
  const displayLabel = projectName ? cut(projectName, 28) : "New video";

  return (
    <>
      <Tooltip label="Switch project, brief, or start a new video" disabled={open}>
        <button
          ref={buttonRef}
          type="button"
          id="project-name"
          className={`project-name project-switcher-btn${currentScreen === "brief" ? " current" : ""}${open ? " open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={projectName ? `Project: ${projectName}. Switch project or open brief.` : "Switch project or start a new video."}
          onClick={toggle}
        >
          <span className="project-name-text">{displayLabel}</span>
          <Icon name="down" />
        </button>
      </Tooltip>
      {open && root ? createPortal(
        <div
          ref={menuRef}
          className={`menu project-switcher-menu${still ? " still" : ""}`}
          role="menu"
          aria-label="Projects and actions"
          style={place}
          onKeyDown={onKeyDown}
        >
          {recent.length > 0 ? (
            <>
              <p className="project-switcher-head">Recent projects</p>
              {recent.map((project) => {
                const active = project.id === projectId;
                return (
                  <button
                    key={project.id}
                    type="button"
                    role="menuitemradio"
                    aria-checked={active}
                    tabIndex={-1}
                    className={`tb menu-item project-switcher-row${active ? " is-active" : ""}`}
                    onClick={() => { close(true); if (!active) onSelectProject(project.id); }}
                  >
                    <span className="project-switcher-check" aria-hidden="true">{active ? <LineIcon name="check" /> : null}</span>
                    <span className="project-switcher-name">{cut(project.name || project.id, 30)}</span>
                  </button>
                );
              })}
              <hr className="menu-sep" />
            </>
          ) : null}
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action is-new"
            onClick={() => { close(false); onNewVideo(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><Icon name="plus" /></span>
            <span>New video</span>
          </button>
          {projectId ? (
            <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
              onClick={() => { close(false); onBrief(); }}>
              <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="status" /></span>
              <span>Brief &amp; files</span>
            </button>
          ) : null}
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
            onClick={() => { close(false); onAllProjects(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="project" /></span>
            <span>All projects</span>
          </button>
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
            onClick={() => { close(false); onLibrary(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="library" /></span>
            <span>Studio library</span>
            <span className="project-switcher-key">F4</span>
          </button>
        </div>,
        root,
      ) : null}
    </>
  );
}

/** Leaf component for the message-box reader hint so relative time updates locally. */
function MessageHint({ data }) {
  const now = useNow(10_000);
  return <p className="message-hint">{readerLine(noteReader(data, now))}</p>;
}

// Calls `step` once a display frame while visible; pauses visual updates while hidden so a hidden
// window never drives offscreen SVG/video redraws, and resumes immediately on visibilitychange.
function everyFrame(step) {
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

// How long after a change the stage asks for the scene's sound mix: soon while playing, so an
// agent's edit is heard quickly, and later while paused, so a burst of edits makes one mix.
const MIX_DELAY_PLAYING_MS = 150;
const MIX_DELAY_PAUSED_MS = 600;

const SOUND_BLOCKED = "No sound yet: the browser has not let the sound start. Click “turn sound on” (or anywhere on the page); the picture keeps playing without sound.";
// A and D on a stop: a stop is set to allow in settings, never by a key.
const STOP_ALWAYS_OFF = "A and D are off on stops: a stop is set to allow only in settings › stops.";

function readDraft(projectId) {
  try { return JSON.parse(localStorage.getItem(`kino.dashboard.note.${projectId}`) ?? "null"); } catch { return null; }
}
function saveDraft(projectId, draft) {
  try {
    if (draft) localStorage.setItem(`kino.dashboard.note.${projectId}`, JSON.stringify(draft));
    else localStorage.removeItem(`kino.dashboard.note.${projectId}`);
  } catch { /* drafts are a convenience */ }
}

/** The snapshot plus the live stream. Returns the data and how to reload it. */
function useDashboardData() {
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

export function Dashboard() {
  const { data, setData, error, connection, load, followed } = useDashboardData();
  const phone = useMedia(PHONE_QUERY);
  const wide = useMedia(WIDE_QUERY);
  const still = useMedia(STILL_QUERY);
  const hidden = useDocumentHidden();
  const [unread, setUnread] = useState(null);
  const now = useCoarseNow(data, unread);

  const [screen, setScreen] = useState({ name: "main" });
  // The theme, dark or light (theme.js): the top line's sun or moon button switches it.
  const [theme, setTheme] = useState(() => startTheme());
  useLayoutEffect(() => { showTheme(theme); }, []);
  const toggleTheme = (event) => {
    const current = document.documentElement.dataset.theme === "light" ? "light" : document.documentElement.dataset.theme === "dark" ? "dark" : theme;
    const next = otherTheme(current);
    const box = event?.currentTarget?.getBoundingClientRect?.();
    switchTheme(next, { origin: box ? { x: box.left + box.width / 2, y: box.top + box.height / 2 } : null, still });
    setTheme(next);
  };
  // The "theme" command (the command list, or typed): the same switch, opening from the middle.
  const themeNow = useRef(theme);
  themeNow.current = theme;
  const commandTheme = (wanted) => {
    const next = wanted ?? otherTheme(themeNow.current);
    if (next === themeNow.current) return;
    switchTheme(next, { origin: { x: window.innerWidth / 2, y: window.innerHeight / 2 }, still });
    setTheme(next);
  };
  const [commandOpen, setCommandOpen] = useState(false);
  const [confirm, setConfirm] = useState(null);
  // The judge round you put off (esc: later) and the done one you are looking at (judge.jsx).
  const [judgeLater, setJudgeLater] = useState(null);
  const [judgeReview, setJudgeReview] = useState(null);
  // The blind pick box (picks.jsx) put off at this many queued pairs; more pairs bring it back.
  const [picksLater, setPicksLater] = useState(null);
  const [picksDone, setPicksDone] = useState([]);
  // The F1 screen's three panes: 1 the stage, 2 the agent pane, 3 the timeline. The agent pane
  // shows one view at a time (agentPane.jsx): agent, session, log, checks, notes or seen.
  const [pane, setPane] = useState(1);
  const [zoomed, setZoomed] = useState(false);
  // The places j and k move, by list: 1 "needs you" (session view), 3 the pictures (seen view),
  // 4 the turns or the notes (log and notes views), 5 the timeline's layers.
  const [cursors, setCursors] = useState({ 1: 0, 3: 0, 4: 0, 5: 0, projects: 0, variants: 0 });
  const [agentView, setAgentViewOnly] = useState("chat");
  // The history (the agent pane's views: the earlier lines, looks, checks, notes, session). On a
  // wide window it is a column right of the frame, open unless the person closed it (kept in this
  // browser). On a narrower one it opens under the frame, which steps back to make room; picking
  // a view opens it. The strip under the stage opens to the whole timeline.
  const [listOpen, setListOpenOnly] = useState(() => wide && historyKeptOpen());
  const wideNow = useRef(wide);
  wideNow.current = wide;
  // The timeline under the frame shows every lane and layer unless the person folded it to the shot strip.
  const [stripOpen, setStripOpenOnly] = useState(timelineKeptOpen);
  // The frame glides to its new place and size when History or Timeline opens or closes: where it
  // was is noted before the change, and once layout settles it glides smoothly via FLIP.
  const frameWas = useRef(null);
  const captureFrameRect = () => {
    frameWas.current = window.document.querySelector(".screening:not(.dash-offstage) .stage")?.getBoundingClientRect() ?? null;
  };
  const setStripOpen = useCallback((open) => {
    setStripOpenOnly((old) => {
      if (old !== open) captureFrameRect();
      return open;
    });
    setSetting(TIMELINE_KEY, open ? "open" : "closed");
  }, []);
  const setListOpen = useCallback((open) => {
    setListOpenOnly((old) => {
      if (old !== open) captureFrameRect();
      return open;
    });
    if (wideNow.current) setSetting(HISTORY_KEY, open ? "open" : "closed");
  }, []);
  // The window crossed the width where the history fits beside the frame: there it shows as the
  // person left it; under the frame it starts closed.
  const wasWide = useRef(wide);
  useEffect(() => {
    if (wasWide.current === wide) return;
    wasWide.current = wide;
    setListOpenOnly(wide && historyKeptOpen());
  }, [wide]);
  useLayoutEffect(() => {
    const from = frameWas.current;
    frameWas.current = null;
    const frame = window.document.querySelector(".screening:not(.dash-offstage) .stage");
    if (still || !from?.width || !frame || typeof frame.animate !== "function") return undefined;
    const animateTo = () => {
      const to = frame.getBoundingClientRect();
      if (!to.width) return false;
      const dx = from.left - to.left;
      const dy = from.top - to.top;
      const sx = from.width / to.width;
      if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5 && Math.abs(sx - 1) < 0.002) return false;
      frame.animate([
        { transformOrigin: "0 0", transform: `translate(${dx}px, ${dy}px) scale(${sx})` },
        { transformOrigin: "0 0", transform: "none" },
      ], { duration: 260, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
      return true;
    };
    if (animateTo()) return undefined;
    if (typeof ResizeObserver !== "function") return undefined;
    const observer = new ResizeObserver(() => {
      if (animateTo()) observer.disconnect();
    });
    observer.observe(frame);
    const timer = setTimeout(() => observer.disconnect(), 400);
    return () => { clearTimeout(timer); observer.disconnect(); };
  }, [listOpen, stripOpen]); // eslint-disable-line react-hooks/exhaustive-deps
  const setAgentView = useCallback((value) => { setAgentViewOnly(value); setListOpen(true); }, []);
  // The log, checks and notes were the tabs of a pane of their own; now they are views.
  const logTab = agentView;
  const setLogTab = setAgentView;
  // Which list j and k move in now (the numbers above), or null.
  // (On a phone the log keeps a pane of its own, number 4.)
  const list = pane === 3 ? 5 : pane === 4 ? 4 : pane === 2 ? ({ session: 1, seen: 3, log: 4, notes: 4 }[agentView] ?? null) : null;
  const [expanded, setExpanded] = useState([]);
  const [filter, setFilter] = useState("");
  const [filterOpen, setFilterOpen] = useState(false);
  const [view, setView] = useState({ sceneId: null, time: 0 });
  const [playing, setPlaying] = useState(false);
  const [full, setFull] = useState(false);
  // On unless the page asks for off (?follow=off: a recording that keeps the view still).
  const [follow, setFollow] = useState(() => followAtStart(globalThis.location?.search));
  const [checkpoint, setCheckpoint] = useState(null);
  // findings: the check's boxes; marks: the agents' outlines. The stage's outlines button turns
  // both on or off; the person's choice is kept in this browser.
  const [overlays, setOverlays] = useState(() => ({ safe: false, grid: false, ...readOutlines() }));
  useEffect(() => { keepOutlines(overlays); }, [overlays.findings, overlays.marks]);
  const [selectedLayer, setSelectedLayer] = useState(null);
  // A time range the person points at on the timeline (read only): {sceneId, anchor, end}.
  const [point, setPoint] = useState(null);
  const [checks, setChecks] = useState(null);
  const [draft, setDraft] = useState(null);
  // The message box under the agent pane: a note about the whole video (no time, no place).
  const [messageText, setMessageText] = useState("");
  const [message, setMessage] = useState(null);
  const [polite, setPolite] = useState("");
  const [alert, setAlert] = useState("");
  const [approvalNotes, setApprovalNotes] = useState({});
  // The note typed on each stop card, by "<project>/<stop id>": {text, mode ("notes" or "redo")}.
  // Kept for this page only; answering sends it, and it is never dropped unsent.
  const [stopNotes, setStopNotes] = useState({});
  // The notes on single shots of a waiting storyboard (c on a shot), by "<project>/<stop id>":
  // {S2: {n, text}}. Kept for this page only, like the stop's note; answering sends them.
  const [shotNotes, setShotNotes] = useState({});
  // The agent's calls on a waiting storyboard the person said no to, by "<project>/<stop id>":
  // a list of the calls' words. Kept for this page only; answering sends them in the note.
  const [callNos, setCallNos] = useState({});
  // The stop that just stopped waiting in the open project (its id): the phone keeps its line at
  // the top of the stack, where its card was, until dismissed or the next stop waits.
  const [recentStop, setRecentStop] = useState(null);
  const [share, setShare] = useState("");
  const [shareOpen, setShareOpen] = useState(false);
  const [enlarged, setEnlarged] = useState(null);
  const [sections, setSections] = useSections();
  const [rejecting, setRejecting] = useState(false);
  const [dragging, setDragging] = useState(false);
  const dragDepthRef = useRef(0);
  const [stagedMedia, setStagedMedia] = useState([]);
  const [initialPrompt, setInitialPrompt] = useState("");
  const [reconnectingLong, setReconnectingLong] = useState(false);
  const [restartingService, setRestartingService] = useState(false);
  const [renderStarting, setRenderStarting] = useState(false);
  const renderStartingRef = useRef(false);
  const [busy, setBusy] = useState({ cancelRender: false, approval: false, stop: false, hold: false, recording: false, project: false, note: false });
  const busyRef = useRef({ cancelRender: false, approval: false, stop: false, hold: false, recording: false, project: false, note: false });
  const visibleProjectsRef = useRef(null);
  const [notificationState, setNotificationState] = useState(() => (typeof Notification === "undefined" ? "unsupported" : Notification.permission));
  const noteRef = useRef(null);
  const approvalNoteRef = useRef(null);
  const stopNoteRef = useRef(null);
  const knownApprovals = useRef(null);
  const knownStops = useRef(null);
  // The key of the "needs you" row that moved under a, d, A and D (see needsShift below), or null.
  const movedNeed = useRef(null);
  // The inspire screen's answer to its waiting ideas (allow or hold), so the top bar's a reaches it.
  const inspireKeys = useRef(null);
  // The stop whose answer or reopen just went through: the focus goes to its line once the
  // button or card that had it is gone (see the layout effect after the actions).
  const focusStop = useRef(null);
  const knownRenders = useRef(null);
  const knownBrief = useRef(null);
  // Playback: the clock (sound card or computer clock) and the time on screen while playing.
  // Only the stage, the timeline and the status line read the time store, so only they redraw
  // on each frame; `view.time` holds the paused time.
  const [player] = useState(() => createPlaybackClock());
  const [timeStore] = useState(() => createTimeStore(0));
  const soundState = useSyncExternalStore(player.subscribe, player.soundState);
  const [mix, setMix] = useState({ state: "none", error: "" });
  const soundRef = useRef({ target: null, key: null });
  const playingRef = useRef(false);
  playingRef.current = playing;

  const projectId = data?.projectId ?? null;
  const doc = data?.record?.document ?? null;
  const scene = doc ? doc.scenes.find((entry) => entry.id === view.sceneId) ?? doc.scenes[0] : null;
  const fps = data?.settings?.exports?.fps ?? 30;
  const duration = Number(scene?.duration) || 0;
  const time = Math.min(view.time, duration);
  const revision = data?.record?.revision;
  const pending = useMemo(() => (data ? pendingApprovals(data) : []), [data]);
  // "needs you": the waiting stop first, then the requests (pane 1's cursor moves over both).
  const needs = useMemo(() => (data ? needsYouRows(data) : []), [data]);
  const waitingStop = data ? waitingStopOf(data) : null;
  const stopLines = useMemo(() => (data ? stopRows(data) : []), [data]);
  const turns = useMemo(() => (data ? turnRows(data, now) : []), [data, now]);
  const choices = useMemo(() => variantChoices(doc, scene?.id), [doc, scene?.id]);
  const chips = useMemo(() => (data ? turnChips(data) : []), [data]);
  const layers = videoLayers(data);
  const brief = useMemo(() => briefRows(data?.agent, { layers }), [data?.agent, layers]);

  const say = useCallback((text, isError = false, extra = null) => {
    setMessage({ text, error: isError, at: Date.now(), ...(extra ?? {}) });
    setPolite(text);
  }, []);
  const fail = useCallback((cause) => say(cause?.message ?? String(cause), true), [say]);

  const withBusy = useCallback(async (key, work) => {
    if (busyRef.current[key]) return undefined;
    busyRef.current[key] = true;
    setBusy((value) => ({ ...value, [key]: true }));
    try { return await work(); } finally {
      busyRef.current[key] = false;
      setBusy((value) => ({ ...value, [key]: false }));
    }
  }, []);

  // Inline disconnect recovery: show recovery banner when service fails or reconnecting lasts > 3s.
  useEffect(() => {
    if (connection.state !== "reconnecting") {
      setReconnectingLong(false);
      return undefined;
    }
    const timer = setTimeout(() => setReconnectingLong(true), 3000);
    return () => clearTimeout(timer);
  }, [connection.state]);

  const restartService = useCallback(async () => {
    if (restartingService) return;
    setRestartingService(true);
    try {
      if (globalThis.window?.kinoDesktop?.restartService) {
        const reply = await globalThis.window.kinoDesktop.restartService();
        if (reply && reply.ok === false) throw new Error(reply.error || "Could not restart local service.");
      } else {
        globalThis.location?.reload?.();
      }
    } catch (cause) {
      fail(cause);
    } finally {
      setRestartingService(false);
    }
  }, [restartingService, fail]);

  // Last-project archive/delete recovery: never strand the user on a project-scoped screen when projectId becomes null.
  useEffect(() => {
    if (data && !projectId && PROJECT_SCOPED_SCREENS.has(screen.name)) {
      setScreen({ name: "main" });
    }
  }, [data, projectId, screen.name]);

  // ---- per-project resets and the note draft ------------------------------------------------
  useEffect(() => {
    player.pause();
    mediaKeys.set(false);
    setPlaying(false);
    setView({ sceneId: null, time: 0 });
    setCheckpoint(null);
    setSelectedLayer(null);
    setPoint(null);
    setChecks(null);
    setExpanded([]);
    setShare("");
    setDraft(projectId ? readDraft(projectId) : null);
    setRecentStop(null);
  }, [projectId]);
  useEffect(() => { if (projectId) saveDraft(projectId, draft); }, [projectId, draft]);

  // ---- follow the agent -----------------------------------------------------------------------
  // Only the agent's own moves move the view (follow.js followChange): turning follow on keeps the
  // view where it is until the agent's next call. A call in another project opens that project
  // (followProject: unless the agent is back before it arrived); an edit's focus brings the stage to it.
  const followedCall = useRef({ seen: null });
  const followedFocus = useRef({ seen: null });
  const agentCallAt = (data?.agents ?? []).reduce((newest, agent) => (agent.lastAt > newest ? agent.lastAt : newest), "");
  useEffect(() => {
    const to = followChange(followedCall.current, data?.current ? `${data.current} ${agentCallAt}` : null, follow);
    if (!to) return;
    const move = followProject({ current: data.current, shown: data.projectId, loading: followed.project() });
    if (move === "load") load(data.current, true);
    else if (move === "drop") followed.drop();
  }, [data?.current, agentCallAt]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const focus = followChange(followedFocus.current, data?.focus ?? null, follow && !checkpoint && !playing);
    if (focus) setView({ sceneId: focus.sceneId, time: focus.time ?? 0 });
  }, [data?.focus]); // eslint-disable-line react-hooks/exhaustive-deps
  // An agent's write that starts in a scene not on the stage brings the stage there before its
  // focus does, at most once every 2 s (followStart in presence.js). A read stays where it is.
  const startedCall = useRef(null);
  const followedAt = useRef(null);
  const newest = data?.live ? newestPresence(data.live) : null;
  useEffect(() => {
    if (!newest || newest.phase !== "start" || startedCall.current === newest.call) return;
    startedCall.current = newest.call;
    if (!follow || checkpoint || playing) return;
    const now = serverNow(data.live);
    const to = followStart(newest, { sceneId: scene?.id, sceneIds: doc?.scenes.map((entry) => entry.id) ?? [], now, lastAt: followedAt.current });
    if (!to) return;
    followedAt.current = now;
    setView(to);
  }, [newest]); // eslint-disable-line react-hooks/exhaustive-deps

  // ---- playback ---------------------------------------------------------------------------------
  // The clock loops where the scene ends, also after an edit changes its length.
  useEffect(() => { player.setDuration(duration || 1e-3); }, [player, duration]);
  // While playing, once a display frame: the time that will be heard when this frame reaches the
  // screen (createPictureClock), on the frame grid, into the time store. The store tells its
  // readers only when the frame changes, so the stage draws at most fps frames a second.
  const [pictureClock] = useState(() => createPictureClock());
  useEffect(() => {
    if (!playing) return undefined;
    pictureClock.reset();
    return everyFrame((frameMs) => timeStore.set(frameStart(pictureClock.next(player.time(), frameMs, player.duration), fps)));
  }, [playing, fps, player, timeStore, pictureClock]);
  useEffect(() => () => player.close(), [player]);
  // The keyboard's play/pause key: it runs the newest start and stop (a ref, so the handlers made
  // once still see this render's scene and time).
  const mediaRun = useRef({});
  const [mediaKeys] = useState(() => createMediaKeys({ onPlay: () => mediaRun.current.play?.(), onPause: () => mediaRun.current.pause?.() }));
  useEffect(() => () => mediaKeys.close(), [mediaKeys]);

  // The reaction track (useReactions.js): what you do while watching, and your good and bad marks.
  // Each entry carries the revision on the stage (a turn's checkpoint while one is shown).
  const reactions = useReactions({ projectId, revision: checkpoint?.rev ?? revision, savedMarks: data?.agent?.marks, onError: (text) => say(text, true) });
  const { track: reactionTrack, flush: flushReactions } = reactions;
  const sceneRef = useRef(null);
  sceneRef.current = scene ? { id: scene.id, duration } : null;
  useEffect(() => timeStore.subscribe(() => {
    if (playingRef.current && sceneRef.current) reactionTrack.tick(sceneRef.current.id, timeStore.get(), sceneRef.current.duration);
  }), [timeStore, reactionTrack]);

  // Plays from the time on screen. Runs inside your key press or click, so the browser lets the
  // sound start.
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
  // Returns that time.
  const stopPlaying = useCallback(() => {
    mediaKeys.set(false);
    if (!player.playing) { setPlaying(false); return null; }
    // The picture runs a little ahead of the sound (createPictureClock), so the frame on screen is
    // the time store's, unless a loop or seek is in between.
    const heard = frameStart(player.pause(), fps);
    const onScreen = timeStore.get();
    const stopped = Math.min(duration, onScreen >= heard && onScreen - heard < 0.25 ? onScreen : heard);
    reactionTrack.stop(stopped);
    flushReactions();
    timeStore.set(stopped);
    setView((value) => ({ ...value, time: stopped }));
    setPlaying(false);
    return stopped;
  }, [player, mediaKeys, timeStore, duration, fps, reactionTrack, flushReactions]);
  mediaRun.current = { play: () => { if (scene && !player.playing) startPlaying(); }, pause: () => stopPlaying() };
  // Another scene: playing goes on from its start, without the last scene's sound.
  const showScene = (sceneId) => {
    if (player.playing) {
      // The reaction track starts a run in the new scene (no jump, no play-through).
      const next = Number(doc?.scenes.find((entry) => entry.id === sceneId)?.duration) || 1e-3;
      reactionTrack.stop(timeStore.get());
      sceneRef.current = { id: sceneId, duration: next };
      player.seek(0); timeStore.set(0);
      reactionTrack.play(sceneId, 0, next);
    }
    setView({ sceneId, time: 0 });
  };

  // Pause stage playback while another screen is active (the stage stays mounted off-stage).
  useEffect(() => {
    if (screen.name !== "main" && playingRef.current) stopPlaying();
  }, [screen.name, stopPlaying]);

  // ---- the scene's sound: the export's own mix (GET /api/dashboard/mix), again after edits ----
  // Quiet while hidden; deferred to run once on becoming visible for the latest revision.
  useEffect(() => {
    if (!projectId || !scene?.id || !revision || hidden) return undefined;
    const target = `${projectId}\n${scene.id}\n${fps}`;
    if (soundRef.current.target !== target) {
      // Another scene or project: its sound is not this one's.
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
        // The same sound as before (only the picture changed): keep it.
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
        // No sound rather than the sound of an older revision.
        soundRef.current = { target, key: null, silent: false };
        player.setSound(null);
        setMix({ state: "error", error: cause.message });
      }
    }, playingRef.current ? MIX_DELAY_PLAYING_MS : MIX_DELAY_PAUSED_MS);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [projectId, scene?.id, revision, fps, player, hidden]);

  // While the browser holds the sound back, your next key press or click asks again.
  useEffect(() => {
    if (soundState !== "blocked") return undefined;
    const ask = () => player.resume();
    window.addEventListener("pointerdown", ask, true);
    window.addEventListener("keydown", ask, true);
    return () => { window.removeEventListener("pointerdown", ask, true); window.removeEventListener("keydown", ask, true); };
  }, [soundState, player]);

  // The live stage draws text with the project's fonts, as the exact frames do.
  const [fontVersion, setFontVersion] = useState(0);
  const fontKey = useMemo(() => (doc ? JSON.stringify([doc.id, documentFontReferences(doc), fontGlyphReferences(doc)]) : ""), [doc]);
  useEffect(() => {
    if (!fontKey) return undefined;
    let active = true;
    loadBrowserFonts(doc).then(() => { if (active) setFontVersion(defaultFonts.version); }).catch(() => {});
    return () => { active = false; };
  }, [fontKey]); // eslint-disable-line react-hooks/exhaustive-deps

  // ---- background checks: the same findings the agent gets, after each new revision ---------
  // Quiet while hidden or before the first visual layer lands; AbortController cancels superseded checks.
  const visualScene = Boolean(data) && hasVisualScene(data);
  useEffect(() => {
    if (!projectId || !revision || !visualScene || hidden) return undefined;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      server.act("check", backgroundCheckInput(projectId), { signal: controller.signal })
        .then((reply) => { if (!controller.signal.aborted) setChecks(reply.isError ? { error: reply.text } : { text: reply.text, data: reply.data }); })
        .catch((cause) => { if (!controller.signal.aborted) setChecks({ error: cause.message }); });
    }, CHECK_DELAY_MS);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [projectId, revision, visualScene, hidden]);

  // ---- notifications, title and badge (plan §5.13) --------------------------------------------
  // The open document's own name first: it follows the agent's rename_project at once, while the
  // project list only changes on a reload.
  const projectName = data?.record?.document?.name ?? data?.projects.find((entry) => entry.id === projectId)?.name;
  useEffect(() => {
    if (!data) return;
    showCount(attention(data).count, projectName);
  }, [data, projectName]);
  useEffect(() => {
    if (!data) return;
    const ids = new Set(pending.map((approval) => approval.id));
    if (knownApprovals.current) {
      for (const approval of pending) {
        if (knownApprovals.current.has(approval.id)) continue;
        const text = `${approval.id} needs you: ${approval.summary}. Press a to allow or d to deny.`;
        // A new request opens "needs you" again if it was closed, so it is seen.
        setSections((value) => (value["needs-you"] ? value : { ...value, "needs-you": true }));
        setAlert(text);
        notify("request", `${approval.id} needs you`, approval.summary, () => setScreen({ name: "approval", id: approval.id }));
      }
    }
    knownApprovals.current = ids;
    const states = new Map((data.renders ?? []).map((job) => [job.id, job.status]));
    if (knownRenders.current) {
      for (const job of data.renders ?? []) {
        const before = knownRenders.current.get(job.id);
        if (before === job.status) continue;
        if (job.status === "done" && before) setPolite(`${job.id} ${job.quality} render done.`);
        if (["error", "failed"].includes(job.status)) {
          setAlert(`${job.id} render failed${job.error ? `: ${job.error}` : ""}.`);
          notify("error", `${job.id} render failed`, job.error ?? "The render stopped.");
        }
      }
    }
    knownRenders.current = states;
  }, [data]); // eslint-disable-line react-hooks/exhaustive-deps
  // "tell me when an agent goes quiet" (Settings, off by default): every 5 s, while this window is
  // in the background, one silent notification for each agent whose last call in this turn ended
  // 30 s ago and that nothing waits for (quietAgents in state.js). Once per quiet spell: the
  // spell's key (the agent and its call) is kept.
  const quietOn = Boolean(data?.settings?.notify?.quiet);
  const quietData = useRef(data);
  quietData.current = data;
  const toldQuiet = useRef(new Set());
  useEffect(() => {
    if (!quietOn) return undefined;
    const check = () => {
      if (!quietData.current || window.document.hasFocus()) return;
      for (const row of quietToTell(quietData.current, Date.now(), toldQuiet.current)) notify("quiet", "kino", row.text, () => focusPane(2));
      while (toldQuiet.current.size > 200) toldQuiet.current.delete(toldQuiet.current.values().next().value);
    };
    const timer = setInterval(check, QUIET_CHECK_MS);
    return () => clearInterval(timer);
  }, [quietOn]); // eslint-disable-line react-hooks/exhaustive-deps
  // Only the agent changes the brief (from its chat with you): a new revision, a confirmation or
  // going on with no playback is said in the polite region, as a finished render is. The first
  // load says nothing.
  useEffect(() => {
    if (!data) return;
    const seen = { projectId: data.projectId, rev: brief.rev, confirmed: brief.confirmed, noPlayback: brief.noPlayback };
    const was = knownBrief.current;
    if (was && was.projectId === seen.projectId) {
      if (seen.rev > was.rev) setPolite(`Brief revision ${seen.rev} saved by the agent.`);
      else if (seen.confirmed && !was.confirmed) setPolite("Brief confirmed in chat.");
      else if (seen.noPlayback && !was.noPlayback) setPolite(`Brief kept with no playback: ${seen.noPlayback}.`);
    }
    knownBrief.current = seen;
  }, [data?.projectId, brief]); // eslint-disable-line react-hooks/exhaustive-deps
  // A stop that starts waiting is announced like a new request, and opens "needs you"; the stop
  // screen of an earlier round (answered, as after a redo) moves to it, so its keys answer the
  // stop that waits. An answer the agent recorded from the chat is said in the top line and the
  // polite region. A stop that starts waiting in a project that is not open is announced too. The
  // first load says nothing, and a stop already waiting is not news when its project, or another
  // one, is opened (stopChanges). Before paint, like needsShift below: as a passive effect it could
  // run after a key pressed on the changed list, and its older news would replace what the key said
  // (a pressed for C1 named the request that moved up, then "C1 approved in chat" covered it).
  useLayoutEffect(() => {
    if (!data) return;
    const changes = stopChanges(knownStops.current, data);
    knownStops.current = changes.known;
    const round = changes.asked;
    if (changes.closed) setRecentStop(changes.closed.id);
    if (round) {
      setRecentStop(null);
      setSections((value) => (value["needs-you"] ? value : { ...value, "needs-you": true }));
      setScreen((value) => (value.name === "stop" && value.id !== round.id ? { name: "stop", id: round.id } : value));
      // It took the place of a row a acted on (needsShift): the first a only says so.
      const twice = movedNeed.current === needKey({ type: "stop", projectId: data.projectId, round }) ? " twice" : "";
      setAlert(`${round.id} needs you: the ${STOP_WORDS[round.kind] ?? round.kind} is ready. Press a${twice} to approve, or d to ask for a redo with a note.`);
      notify("request", `${round.id} needs you`, String(round.ask ?? "").split("\n")[0], () => setScreen({ name: "stop", id: round.id }));
    }
    for (const { text } of changes.chat) say(text);
    for (const entry of changes.elsewhere) {
      const word = STOP_WORDS[entry.round.kind] ?? entry.round.kind;
      setSections((value) => (value["needs-you"] ? value : { ...value, "needs-you": true }));
      setAlert(`${entry.round.id} needs you in ${entry.name}: the ${word} is ready. Open ${entry.name} from "needs you" to answer it.`);
      notify("request", `${entry.round.id} needs you in ${entry.name}`, String(entry.round.ask ?? "").split("\n")[0], () => load(entry.projectId));
    }
  }, [data]); // eslint-disable-line react-hooks/exhaustive-deps

  // A round that starts waiting for a pick opens by itself, while follow is on and the person is
  // on the stage; the stage comes back when that round is answered (follow.js followOpen).
  const autoTry = useRef({ seen: null, opened: null });
  const tryBack = useRef(null);
  useEffect(() => () => clearTimeout(tryBack.current), []);
  useEffect(() => {
    if (!data) return;
    const round = openTryOf(data);
    const name = followOpen(autoTry.current, { waiting: round?.status === "waiting" ? `${data.projectId}:${round.id}` : null, follow, screen: screen.name }, "try");
    if (!name) return;
    clearTimeout(tryBack.current);
    // Back to the stage after an answered question, once its pick has been seen (tries.jsx QUESTION_HOLD_MS).
    if (name === "main" && data.agent?.tries?.rounds?.at(-1)?.kind === "question")
      tryBack.current = setTimeout(() => setScreen((now) => (now.name === "try" ? { name } : now)), QUESTION_HOLD_MS);
    else setScreen({ name });
  }, [data, follow, screen.name]);
  // A reference the agent starts to read comes forward on the stage the same way: it takes the
  // frame and the video steps back to a small frame beside it, until the reading is over or the
  // person brings the video back. `front` is what the stage's frame shows: "main" (the video) or "reference".
  const [front, setFront] = useState("main");
  const readingId = data?.inspire?.queue?.running ?? null;
  const reading = readingId ? data.inspire.refs?.[readingId] ?? null : null;
  const autoRef = useRef({ seen: null, opened: null });
  useEffect(() => {
    if (!data) return;
    const to = followOpen(autoRef.current, { waiting: reading?.id ?? null, follow, screen: screen.name === "main" ? front : screen.name }, "reference");
    if (to) swapFront(to);
    else if (!reading && front === "reference") swapFront("main");
  }, [data, follow, screen.name, front, reading?.id]); // eslint-disable-line react-hooks/exhaustive-deps
  // The two frames change places in one move, where the app can (and motion is wanted).
  const swapFront = (to) => {
    if (still || !window.document.startViewTransition) { setFront(to); return; }
    window.document.startViewTransition(() => flushSync(() => setFront(to)));
  };

  // ---- actions -------------------------------------------------------------------------------------
  const focusPane = useCallback((number) => {
    if (number === 2) setListOpen(true);
    setPane(number);
    setScreen({ name: "main" });
    requestAnimationFrame(() => window.document.querySelector(`[data-pane="${number}"]`)?.focus());
  }, []);
  // A click on the status line's "checks 1 err 2 warn" opens the checks view, which lists each
  // finding: the layer, what is wrong and the fix (on a phone, the agent pane's checks tab).
  const showChecks = useCallback(() => {
    setAgentView("checks");
    focusPane(phone ? 4 : 2);
  }, [focusPane, phone]); // eslint-disable-line react-hooks/exhaustive-deps

  // [3]: a picked picture is selected and, when it shows one moment of a scene, the stage goes there.
  const pickSeen = (index, moment) => {
    setCursors((value) => ({ ...value, 3: index }));
    const target = moment?.sceneId ? data?.record?.document?.scenes?.find((entry) => entry.id === moment.sceneId) : null;
    if (!target) return;
    stopPlaying();
    setView({ sceneId: target.id, time: Math.max(0, Math.min(Number(target.duration) || 0, moment.time)) });
  };
  // ← → and j k in [3]: the next picture `step` places on in the list (newest first) is picked as a
  // click picks it, so the stage goes to its moment too.
  const stepSeen = (step) => {
    const images = data ? seenImages(data) : [];
    if (!images.length) return;
    const from = Math.max(0, Math.min(images.length - 1, cursors[3] ?? 0));
    const index = Math.max(0, Math.min(images.length - 1, from + step));
    if (index === cursors[3]) return;
    pickSeen(index, lookMoment(images[index].call, data.record?.document, data.agent?.codes ?? {}));
  };
  // A new picture: the selection moves to it while [3] is not focused, and stays on the same
  // picture while it is (the list is newest first, so its place changes).
  const seenFiles = data ? seenImages(data).map((image) => image.file) : [];
  const seenRef = useRef(seenFiles);
  useEffect(() => {
    const before = seenRef.current;
    seenRef.current = seenFiles;
    if (before[0] === seenFiles[0]) return;
    setCursors((value) => {
      const index = list === 3 ? seenFiles.indexOf(before[value[3]]) : 0;
      return { ...value, 3: Math.max(0, index) };
    });
  }, [seenFiles[0]]); // eslint-disable-line react-hooks/exhaustive-deps
  // [4]'s log shows the newest turn at the bottom and keeps it in view. While [4] is not focused
  // its selection moves to that newest turn, so 4 then j and k start from the row on screen (the
  // log keeps the selected row in view; from the oldest turn it would jump to the top).
  useEffect(() => {
    if (list === 4 || logTab !== "log" || !turns.length) return;
    setCursors((value) => (value[4] === turns.length - 1 ? value : { ...value, 4: turns.length - 1 }));
  }, [list, logTab, turns.length]);
  // Showing the log view (its tab is in the agent pane, so the pane may have the focus already)
  // picks the newest turn too.
  useEffect(() => {
    if (logTab !== "log" || !turns.length) return;
    setCursors((value) => (value[4] === turns.length - 1 ? value : { ...value, 4: turns.length - 1 }));
  }, [logTab]); // eslint-disable-line react-hooks/exhaustive-deps

  const moveCursor = (key, length, step) => setCursors((value) => ({ ...value, [key]: Math.max(0, Math.min(Math.max(0, length - 1), (value[key] ?? 0) + step)) }));

  // "needs you" changed while the person looked (needsShift in state.js): pane 1's cursor stays on
  // its row, and when a, d, A and D would now act on a row the person did not choose (a stop
  // answered in the chat left, a new stop came first), the next of those keys only says so.
  // Before paint, so no key press comes between.
  const needsRef = useRef(needs);
  useLayoutEffect(() => {
    const before = needsRef.current;
    needsRef.current = needs;
    const onCursor = list === 1 && screen.name === "main";
    const shift = needsShift(before, needs, onCursor ? cursors[1] : null);
    if (shift.moved) movedNeed.current = shift.moved;
    if (onCursor && shift.cursor !== cursors[1]) setCursors((value) => ({ ...value, 1: shift.cursor }));
  }, [needs.map(needKey).join("\n")]); // eslint-disable-line react-hooks/exhaustive-deps

  // `made`: a project this window just made (the list of projects may not have it yet).
  const openProject = useCallback((id, { made = false } = {}) => {
    if (!made && !data?.projects.some((entry) => entry.id === id)) { say(`There is no project "${id}".`, true); return; }
    const away = id !== data.current && follow;
    if (away) setFollow(false);
    if (!made) say(away ? `Opened ${id}. Follow agent is off because the agent works in ${data.current ?? "no project"}; f turns it back on.` : `Opened ${id}.`);
    load(id);
    setScreen({ name: "main" });
  }, [data, follow, load, say]);

  const startNewVideo = useCallback(async () => {
    if (!(data?.projects?.length)) {
      setScreen({ name: "main" });
      return;
    }
    const saved = data?.settings?.exports ?? {};
    const dims = dimensionsForFormat(saved.aspect ?? "16:9", saved.resolution ?? "1080p");
    const rate = saved.fps ?? 30;
    await withBusy("project", async () => {
      try {
        const reply = await server.act("project", { action: "create", width: dims.width, height: dims.height, fps: rate });
        if (reply.isError || !reply.data?.project) throw new Error(reply.data?.reason ?? reply.text ?? "kino could not make a project.");
        openProject(reply.data.project, { made: true });
      } catch (cause) { fail(cause); }
    });
  }, [data?.projects?.length, data?.settings?.exports, withBusy, openProject, fail]);

  // A note is about the frame on screen: playing stops there. On the desktop it is written in a
  // bubble on the stage, beside the dot where the person clicked (`extra.point`), about the layer
  // the click snapped to (`extra.layer`, noteSpot.js); from a key it is about the whole frame.
  // On a phone the note form is in the log pane's notes tab.
  // `focus`: put the cursor in the note (false when the cursor is already going there).
  const startNote = useCallback((area = null, focus = true, extra = {}) => {
    if (!scene) { say("Open a project first.", true); return; }
    const at = stopPlaying() ?? time;
    const layer = extra.layer !== undefined ? extra.layer : area ? null : selectedLayer ?? null;
    setDraft((value) => ({ text: value?.text ?? "", urgent: false, layer, sceneId: scene.id, time: Math.round(at * 100) / 100, area, point: extra.point ?? null, onStage: !phone }));
    if (phone) { setLogTab("notes"); setPane(4); }
    setScreen({ name: "main" });
    if (focus) requestAnimationFrame(() => noteRef.current?.focus());
  }, [scene, selectedLayer, time, say, stopPlaying, phone]);

  const sendNote = useCallback(async (text, extra = {}) => {
    const reply = await server.act("notes", { action: "add", project: projectId, text, ...extra });
    if (reply.isError) throw new Error(reply.text);
    return reply.data?.note;
  }, [projectId]);

  // A note or an answer (a sketch pick, an approval, a button in the notes view) the agent has not
  // read yet starts your agent in the background once none is working, when kino can continue its
  // chat; an agent that calls first has read it (agentView.js wakeFor, backend/agent/resume.mjs).
  const leftForAgent = useCallback(() => setUnread({ project: projectId, at: Date.now() }), [projectId]);
  useEffect(() => {
    if (!unread) return;
    const what = unread.project === projectId ? wakeFor(data, unread.at, now) : "drop";
    if (what === "wait") return;
    setUnread(null);
    if (what === "wake") server.continueAgent(projectId).catch(() => {});
  }, [unread, data, now, projectId]);

  // The prompt box on the empty stage (promptBox.jsx): your message goes to your own agent app, in
  // a chat kino runs (backend/agent/chat.mjs). With a project open it is that project's chat.
  const sentChat = useRef(null);
  const sendChat = useCallback(async (text, app, media = stagedMedia, spec = null) => {
    const seen = boxChat(data)?.id;
    const readyMedia = (media ?? []).filter((item) => item && item.src && !item.uploading && !item.error);
    const promptText = formatStagedMediaPrompt(text, readyMedia);
    const mediaIds = readyMedia.map((item) => item.id).filter(Boolean);
    const { chat } = await server.sendChat({
      text: promptText,
      ...(projectId ? { project: projectId } : seen ? { chat: seen } : {}),
      ...(app ? { app } : {}),
      ...(mediaIds.length ? { mediaIds } : {}),
      ...(spec ? { spec } : {}),
    });
    sentChat.current = chat.id;
    if (readyMedia.length) setStagedMedia([]);
    // You asked an agent for this video: the view goes with it (opening a project may have turned that off).
    if (!follow) setFollow(true);
    setData((state) => (state ? { ...state, [chat.projectId && chat.projectId === state.projectId ? "chat" : "chatNew"]: chat } : state));
  }, [data, projectId, follow, stagedMedia]);
  // Updates First-Open format/FPS silently in settings (no topbar toast) and updates an empty project live.
  const changeVideoSpec = useCallback((next) => {
    if (!next || typeof next !== "object") return;
    const nextExports = {};
    if (next.aspect) nextExports.aspect = next.aspect;
    if (next.resolution) nextExports.resolution = next.resolution;
    if (next.fps) nextExports.fps = next.fps;
    const isEmptyOpen = Boolean(projectId && data && firstOpenMode(data));
    const targetScene = scene ?? data?.record?.document?.scenes?.[0] ?? null;
    setData((state) => {
      if (!state) return state;
      const updatedSettings = state.settings
        ? { ...state.settings, exports: { ...state.settings.exports, ...nextExports } }
        : state.settings;
      let updatedRecord = state.record;
      if (isEmptyOpen && state.record?.document?.scenes?.length) {
        const sceneId = targetScene?.id ?? state.record.document.scenes[0]?.id;
        const nextScenes = state.record.document.scenes.map((entry) => (
          entry.id === sceneId && next.width && next.height
            ? { ...entry, width: next.width, height: next.height }
            : entry
        ));
        updatedRecord = {
          ...state.record,
          document: {
            ...state.record.document,
            ...(next.fps ? { fps: next.fps } : {}),
            scenes: nextScenes,
          },
        };
      }
      return { ...state, settings: updatedSettings, record: updatedRecord };
    });
    if (Object.keys(nextExports).length) {
      server.saveSettings({ exports: nextExports }).catch(fail);
    }
    if (isEmptyOpen && targetScene) {
      const ops = [];
      if (next.width && next.height && (targetScene.width !== next.width || targetScene.height !== next.height)) {
        ops.push({ op: "update_scene", scene: targetScene.id, properties: { width: next.width, height: next.height } });
      }
      if (next.fps) {
        ops.push({ op: "update_project", properties: { fps: next.fps } });
      }
      if (ops.length) {
        server.act("edit", { project: projectId, ops }).then((reply) => {
          if (reply?.isError) fail(new Error(reply.text || "Could not update video format."));
        }).catch(fail);
      }
    }
  }, [data, projectId, scene, fail]);
  const removeStagedMedia = useCallback((id) => {
    setStagedMedia((list) => list.filter((item) => item.id !== id));
  }, []);
  const stopChat = useCallback(() => {
    server.stopChat(projectId ? { project: projectId } : { chat: boxChat(data)?.id }).catch(fail);
  }, [data, projectId, fail]);
  // The chat on the empty stage goes to the project its agent makes: open it (with a project
  // open, only for a chat this window sent).
  const chatWent = data?.chatNew?.projectId ?? null;
  useEffect(() => {
    if (!chatWent || chatWent === projectId || (projectId && data.chatNew.id !== sentChat.current)) return;
    load(chatWent);
    setScreen({ name: "main" });
  }, [chatWent]); // eslint-disable-line react-hooks/exhaustive-deps

  // A button in the notes view (Looks good, Not yet, always, Keep it, Let ...): one notes action.
  const noteAct = useCallback(async (payload, words) => {
    try {
      const reply = await server.act("notes", { project: projectId, ...payload });
      if (reply.isError) throw new Error(reply.text);
      // "Looks good" closes a note: nothing for the agent to do.
      if (payload.action !== "resolve") leftForAgent();
      if (words) say(words);
    } catch (cause) { fail(cause); }
  }, [projectId, say, fail, leftForAgent]);

  // A note typed while no agent is working starts your agent (leftForAgent). Says what happens next.
  const noteSent = useCallback((note) => {
    const id = note?.id ?? "Note";
    leftForAgent();
    say(canWake(data) ? `${id} sent. Starting your agent.` : `${id} queued: the agent gets it with its next call.`);
  }, [data, say, leftForAgent]);

  // `urgent`: ⌘Enter, or "urgent" in the bubble: the agent's inbox marks it URGENT.
  const submitDraft = useCallback(async (urgent = false) => {
    if (!draft?.text.trim()) { say("A note needs text.", true); return; }
    await withBusy("note", async () => {
      try {
        const note = await sendNote(draft.text.trim(), {
          t: draft.time, scene: draft.sceneId, ...(draft.area ? { area: draft.area } : {}), ...(draft.layer ? { layer: draft.layer } : {}), ...(urgent || draft.urgent ? { urgent: true } : {}),
        });
        setDraft(null);
        noteSent(note);
      } catch (cause) { fail(cause); }
    });
  }, [draft, sendNote, noteSent, fail, say, withBusy]);

  const sendMessage = useCallback(async (urgent = false) => {
    const text = messageText.trim();
    if (!text) { say("A note needs text.", true); return; }
    await withBusy("note", async () => {
      try {
        const note = await sendNote(text, urgent ? { urgent: true } : {});
        setMessageText("");
        noteSent(note);
      } catch (cause) { fail(cause); }
    });
  }, [messageText, sendNote, noteSent, fail, say, withBusy]);

  const answer = useCallback(async (id, decision, always = false) => {
    await withBusy("approval", async () => {
      try {
        const { approval } = await server.answerApproval(id, { decision, always, note: approvalNotes[id] ?? "" });
        setApprovalNotes((value) => ({ ...value, [id]: "" }));
        leftForAgent();
        const rule = always ? `, from now on always ${decision}` : "";
        // Allowed, but the call it let through failed: that is an error, not a success.
        if (approval.result?.isError) say(`${id} allowed${rule}, but the call failed: ${cut(approval.result.text, 120)}. The agent is told in its next answer.`, true);
        else say(`${id} ${approval.status}${rule}${approval.result ? `: ${cut(approval.result.text, 120)}` : ""}. The agent is told in its next answer.`);
      } catch (cause) { fail(cause); }
    });
  }, [approvalNotes, say, fail, leftForAgent, withBusy]);

  // A material question's answer ("option N", "have" or "drop"), saved as yours (by:"you"), the
  // same answer an agent records from the chat; the agent reads it in its inbox.
  const answerMaterial = useCallback((need, value) => {
    withBusy("approval", async () => {
      try {
        const reply = await server.act("notes", { action: "needs", project: projectId, id: need.id, answer: value });
        if (reply.isError) say(reply.text, true);
        else { leftForAgent(); say(`${need.id}: ${value}. The agent is told in its next answer.`); }
      } catch (cause) { fail(cause); }
    });
  }, [projectId, say, fail, leftForAgent, withBusy]);

  // The "needs you" row a, d, A and D act on: pane 1's cursor row, else the first that is not a
  // stop in another project (keyTarget in state.js).
  const targetNeed = () => needs[keyTarget(needs, list === 1 && screen.name === "main" ? cursors[1] : null)] ?? null;

  // ---- stops: the person's answer on the stop card, or reopening an answer -----------------
  const noteKey = (id) => `${projectId}/${id}`;
  const stopNote = (id) => stopNotes[noteKey(id)] ?? { text: "", mode: "notes" };
  const setStopNote = (id, note) => setStopNotes((value) => ({ ...value, [noteKey(id)]: note }));
  // Puts the cursor in the stop card's note: in the field there now, inside the key press or
  // tap (a phone opens its keyboard only then), else once the card is drawn.
  const focusNoteField = () => {
    if (stopNoteRef.current) stopNoteRef.current.focus();
    else requestAnimationFrame(() => stopNoteRef.current?.focus());
  };
  // Tab: the cursor goes to the note. An empty note is for approve with notes; a note already
  // typed keeps its mode, so Tab back into a redo note leaves it a redo.
  const focusStopNote = (id) => {
    setStopNotes((value) => {
      const note = value[noteKey(id)] ?? { text: "", mode: "notes" };
      return { ...value, [noteKey(id)]: { text: note.text, mode: note.text.trim() ? note.mode : "notes" } };
    });
    focusNoteField();
  };
  // A press on the waiting stop (its card, its row in "needs you", or a key): stopAnswer
  // (state.js) says whether it answers, needs the note first, or is missing something.
  const pressStop = useCallback(async (round, press) => {
    const key = `${projectId}/${round.id}`;
    const note = stopNotes[key] ?? { text: "", mode: "notes" };
    // Each shot's directions (an option, a length, remove, a note) in the words the agent reads.
    const shots = Object.entries(shotNotes[key] ?? {}).map(([id, entry]) => ({ id, words: directionWords(entry) }));
    const result = stopAnswer(round, { press, mode: note.mode, text: note.text, shots, noCalls: callNos[key] ?? [] });
    if (result.focus || result.error) {
      if (result.error) say(result.error, true);
      setStopNotes((value) => ({ ...value, [key]: { text: note.text, mode: result.focus ?? note.mode } }));
      focusNoteField();
      return;
    }
    await withBusy("stop", async () => {
      try {
        await server.answerStop(projectId, result.send);
        setStopNotes((value) => { const rest = { ...value }; delete rest[key]; return rest; });
        setShotNotes((value) => { const rest = { ...value }; delete rest[key]; return rest; });
        setCallNos((value) => { const rest = { ...value }; delete rest[key]; return rest; });
        focusStop.current = { id: round.id, answered: true };
        say(stopAnswered(result.send));
      } catch (cause) { fail(cause); }
    });
  }, [projectId, stopNotes, shotNotes, callNos, say, fail, withBusy]);
  // A note on one shot of the waiting storyboard (null removes it).
  const setShotNote = (id, shot, note) => setShotNotes((value) => {
    const notes = { ...(value[noteKey(id)] ?? {}) };
    if (note) notes[shot] = note;
    else delete notes[shot];
    return { ...value, [noteKey(id)]: notes };
  });
  // c on a focused shot row: its note field, opened by the row's own [c] button.
  const openShotNote = () => {
    const row = window.document.activeElement?.closest?.("article.board-shot[data-notes]");
    if (!row) return;
    const field = window.document.getElementById(`board-note-${row.dataset.shot}`);
    if (field) field.focus();
    else row.querySelector("[data-note-open]")?.click();
  };
  // j, k, ↓ and ↑ on a board: the shot panel takes the focus; once it has it, the next or
  // previous shot goes into it (its › and ‹ buttons).
  const stepShot = (step) => {
    const panel = window.document.querySelector("article.board-shot");
    if (!panel) return;
    if (window.document.activeElement?.closest?.("article.board-shot")) panel.querySelector(step > 0 ? "[data-shot-next]" : "[data-shot-prev]")?.click();
    requestAnimationFrame(() => window.document.querySelector("article.board-shot")?.focus());
  };
  // The stop screen; "redo" opens it with the redo note focused.
  const openStop = (round, mode = null) => {
    if (mode) setStopNotes((value) => ({ ...value, [noteKey(round.id)]: { text: value[noteKey(round.id)]?.text ?? "", mode } }));
    setScreen({ name: "stop", id: round.id, ...(mode ? { mode } : {}) });
  };
  // a, A, d and D on the main screen when the row they act on is the waiting stop. The orange top
  // line and the action strip under the stage name the row they act on, so it is always seen.
  const stopKeyOnMain = (round, action) => {
    if (action.endsWith("always")) { say(STOP_ALWAYS_OFF, true); return; }
    if (action === "deny") { openStop(round, "redo"); return; }
    // A storyboard is approved where it is shown: a opens it (the stage has nothing built yet).
    if (round.kind === "board") { openStop(round); return; }
    pressStop(round, "approve");
  };
  const reopenStop = useCallback((row) => {
    if (!row.reopen) return;
    setConfirm({
      text: row.reopen.question,
      yes: "reopen",
      async run() {
        try {
          await server.reopenStop(projectId, row.id);
          focusStop.current = { id: row.key, answered: false };
          say(`${row.id} reopened. The agent is told with its next call; tell it "go on" if it is waiting.`);
        } catch (cause) { fail(cause); }
      },
    });
  }, [projectId, say, fail]);
  // After an answer or a reopen, the card or button that had the focus is gone: the focus goes to
  // the stop's line (its reopen button when it has one), on the stop screen, in the stops section
  // or on the phone's card that took the answered card's place, so the keyboard and a screen
  // reader keep their place. Not while the stop still waits (its card is on screen), nor when the
  // focus is somewhere else already.
  useLayoutEffect(() => {
    const target = focusStop.current;
    if (!target || waitingStop?.id === target.id || (target.answered && phone && screen.name === "main" && recentStop !== target.id)) return;
    const { id } = target;
    focusStop.current = null;
    const active = window.document.activeElement;
    if (active && active !== window.document.body) return;
    const line = [...window.document.querySelectorAll(`[data-stop-line="${CSS.escape(id)}"]`)].find((node) => !node.closest(".dash-offstage"));
    (line?.querySelector("button") ?? line)?.focus();
  });
  const keepAsking = useCallback(async () => {
    await withBusy("stop", async () => {
      try {
        await server.keepAsking(projectId);
        say("The rough, color and sound stops ask again for this video. The agent is told with its next call.");
      } catch (cause) { fail(cause); }
    });
  }, [projectId, say, fail, withBusy]);

  const undo = useCallback((turnId) => {
    const index = data?.agent?.turns.findIndex((entry) => entry.id === turnId) ?? -1;
    if (index < 0) { say("Choose a turn to revert.", true); return; }
    const affected = data.agent.turns.slice(index).filter((entry) => entry.edits.length && !entry.reverted);
    if (!affected.length) { say(`${turnId} has nothing left to revert.`, true); return; }
    const later = affected.filter((entry) => entry.id !== turnId).map((entry) => entry.id);
    const before = affected[0].edits[0]?.before;
    setConfirm({
      text: `Revert ${affected[0].id}${later.length ? ` and every later turn (${later.join(", ")})` : ""}? The project goes back to how it was at rev ${before}, as a new revision. The agent is told in its next answer.`,
      yes: "revert",
      // On the stage the question is the line under the frame, not a box.
      ask: {
        text: later.length ? `Undo ${affected[0].id} and ${later.length} later ${later.length === 1 ? "turn" : "turns"}?` : "Undo this turn?",
        yes: "Undo", no: "Keep", facts: [`Back to rev ${before}`, "The agent is told"], from: data.record?.revision ?? null, to: before,
      },
      async run() {
        try {
          const result = await server.undoTurn(projectId, turnId);
          const done = result.reverted.map((entry) => entry.turn).join(", ");
          if (result.failed) say(`${done ? `Reverted ${done}. ` : ""}${result.failed.turn} could not be reverted: ${result.failed.reason}`, true);
          else say(`Reverted ${done}, now rev ${result.reverted.at(-1)?.rev}. The agent is told in its next answer.`);
          setCheckpoint(null);
        } catch (cause) { fail(cause); }
      },
    });
  }, [data, projectId, say, fail]);

  const undoTarget = () => {
    if (screen.name === "turn") return screen.turn;
    if (list === 4 && logTab === "log" && turns[cursors[4]]) return turns[cursors[4]].id;
    if (checkpoint) return checkpoint.turn;
    return undoableTurn(data);
  };

  const toggleHold = useCallback(async (on = !data?.hold?.on, note = "") => {
    await withBusy("hold", async () => {
      try {
        const { hold } = await server.setHold(on, note);
        say(hold.on ? "HOLD on: agent writes are paused. The agent is told when it tries to write. H releases it." : "Hold released: agent writes work again. The agent is told.");
      } catch (cause) { fail(cause); }
    });
  }, [data?.hold?.on, say, fail, withBusy]);

  // The person stops an agent's screen recording; the agent hears it at its next record call.
  const stopRecording = useCallback(async () => {
    await withBusy("recording", async () => {
      try {
        const { stopped } = await server.stopRecording();
        say(stopped ? `Recording stopped: ${Math.round(stopped.seconds)} s kept. The agent is told.` : "Nothing was recording.");
      } catch (cause) { fail(cause); }
    });
  }, [say, fail, withBusy]);

  const exportScene = useCallback(async (options = {}) => {
    if (!projectId || !scene) { say("Open a project first.", true); return; }
    if (renderStartingRef.current) return;
    renderStartingRef.current = true;
    setRenderStarting(true);
    try {
      const reply = await server.act("render", { project: projectId, scene: scene.id, quality: options.quality ?? "final", ...(options.format ? { format: options.format } : {}) });
      // A refusal (stops_open, check_failed) says why and what to do, not its JSON.
      say(reply.isError && reply.data?.reason ? [reply.data.reason, reply.data.next].filter(Boolean).join(" ") : reply.text.split("\n")[0].replace(/\s+render \{.*$/, ""), reply.isError);
      // "R3 queued: …" goes once R3 ends (the render's card on the frame says the rest).
      const job = reply.isError ? null : /^(R\d+)\b/.exec(reply.text ?? "")?.[1];
      if (job) setMessage((value) => (value ? { ...value, render: job } : value));
    } catch (cause) { fail(cause); } finally {
      renderStartingRef.current = false;
      setRenderStarting(false);
    }
  }, [projectId, scene, say, fail]);
  useEffect(() => {
    if (!message?.render) return;
    const job = (data?.renders ?? []).find((entry) => entry.id === message.render);
    if (job && ["done", "canceled", "failed", "error", "gone"].includes(job.status)) setMessage(null);
  }, [data?.renders, message]);

  const cancelRender = useCallback(async (jobId) => {
    const running = (data?.renders ?? []).filter((job) => !["done", "canceled", "gone", "error", "failed"].includes(job.status));
    const id = jobId ?? running.at(-1)?.id;
    if (!id) { say("No render is running.", true); return; }
    await withBusy("cancelRender", async () => {
      try { const reply = await server.act("render", { action: "cancel", job: id }); say(reply.text, reply.isError); } catch (cause) { fail(cause); }
    });
  }, [data?.renders, say, fail, withBusy]);

  const revealRenderFile = useCallback(async (jobId) => {
    try {
      const reply = await server.openRender(jobId);
      if (reply && reply.ok === false) throw new Error(reply.error || "Could not open the render file.");
    } catch (cause) { fail(cause); }
  }, [fail]);

  const shareMakingRef = useRef(false);
  const makeShare = useCallback(async () => {
    if (shareMakingRef.current) return;
    shareMakingRef.current = true;
    try {
      const reply = await server.act("project", { action: "share", id: projectId, role: "view", name: "made on the dashboard" });
      if (reply.isError) { say(reply.text, true); return; }
      setShare(reply.data.url);
      const copied = await copyText(reply.data.url);
      say(copied ? "View link made and copied. Revoke it in the share box." : "View link made. Revoke it in the share box.");
    } catch (cause) { fail(cause); } finally { shareMakingRef.current = false; }
  }, [projectId, say, fail]);

  // The share box: make a link of any access, or revoke one (asks first).
  const makeLink = useCallback(async (role, label) => {
    if (shareMakingRef.current) return null;
    shareMakingRef.current = true;
    try {
      // Without a label the server would name the link "made by an agent".
      const reply = await server.act("project", { action: "share", id: projectId, role, name: label || "made on the dashboard" });
      if (reply.isError) { say(reply.text, true); return null; }
      say(`${role === "view" ? "View" : role === "comment" ? "Comment" : "Edit"} link made. Anyone with it can open the viewer${role === "view" ? "" : " and comment"}.`);
      return { url: reply.data.url, role: reply.data.role ?? role };
    } catch (cause) { fail(cause); return null; } finally { shareMakingRef.current = false; }
  }, [projectId, say, fail]);

  const revokeLink = useCallback((link, reload) => setConfirm({
    text: `Revoke the ${link.role} link${link.label ? ` "${link.label}"` : ""}? It stops working at once, and anyone viewing with it is shown that the link no longer works.`,
    yes: "revoke",
    async run() {
      try { await server.revokeShare(projectId, link.id); say("Link revoked."); reload(); } catch (cause) { fail(cause); }
    },
  }), [projectId, say, fail]);

  const restore = useCallback(async (id) => {
    await withBusy("project", async () => {
      try { await server.restoreProject(id); say(`${id} restored from Trash.`); load(); } catch (cause) { fail(cause); }
    });
  }, [load, say, fail, withBusy]);

  const selectTurn = useCallback((turnId) => {
    const index = chips.findIndex((chip) => chip.id === turnId);
    if (index < 0) return;
    // The project as it was after this turn: its last edit, or the last edit before it.
    const rev = [...chips.slice(0, index + 1)].reverse().find((chip) => chip.rev)?.rev ?? null;
    if (!rev) { say(`${turnId} made no edits.`); return; }
    setCheckpoint({ turn: turnId, rev });
    stopPlaying();
    say(`Showing ${turnId}'s checkpoint (rev ${rev}). Esc returns to now.`);
    server.turnReview(projectId, turnId).then((review) => {
      const sceneId = review.changes?.scenes?.[0];
      if (sceneId) setView((value) => ({ ...value, sceneId }));
    }).catch(() => {});
  }, [chips, projectId, say, stopPlaying]);

  const stepTurn = (step) => {
    if (!chips.length) return;
    const index = checkpoint ? chips.findIndex((chip) => chip.id === checkpoint.turn) : chips.length;
    const next = index + step;
    if (next >= chips.length) { setCheckpoint(null); say("Showing now."); return; }
    selectTurn(chips[Math.max(0, next)].id);
  };

  const stepScene = (step) => {
    if (!doc) return;
    const index = doc.scenes.findIndex((entry) => entry.id === scene?.id);
    const next = doc.scenes[(index + step + doc.scenes.length) % doc.scenes.length];
    showScene(next.id);
  };

  // What the person points at goes to the server (F5): the selected layer and the time range.
  // One request at a time; a newer change waits and replaces the one that waits.
  const pointQueue = useRef({ busy: false, next: null });
  const sendPoint = useCallback((body) => {
    const queue = pointQueue.current;
    queue.next = body;
    if (queue.busy) return;
    queue.busy = true;
    (async () => {
      while (queue.next) {
        const { project, sceneId, layerIds, range } = queue.next;
        queue.next = null;
        try { await server.point(project, sceneId, layerIds, range); } catch (cause) { fail(cause); }
      }
      queue.busy = false;
    })();
  }, [fail]);
  const pointedRange = point && point.sceneId === scene?.id ? pointRange(point) : null;
  const selectLayer = useCallback((layerId) => {
    setSelectedLayer(layerId);
    if (!projectId || !scene) return;
    // A range in another scene is let go: the layer is in this one.
    const range = point && point.sceneId === scene.id ? pointRange(point) : null;
    if (point && !range) setPoint(null);
    sendPoint({ project: projectId, sceneId: scene.id, layerIds: layerId ? [layerId] : [], range });
  }, [projectId, scene, point, sendPoint]);
  // A range drawn on the ruler, or moved with Shift+→ and Shift+← (null lets it go).
  const pointAt = useCallback((next) => {
    if (!projectId || !scene) return;
    const range = next ? pointRange(next) : null;
    setPoint(range ? { sceneId: scene.id, anchor: next.anchor, end: next.end } : null);
    const layerIds = selectedLayer && scene.layers.some((layer) => layer.id === selectedLayer) ? [selectedLayer] : [];
    sendPoint({ project: projectId, sceneId: scene.id, layerIds, range });
    // The ruler says the range ("pointing 2.0–3.5 s") and the pointing line shows it; letting it go is said.
    if (!range) say("The time range is let go.");
  }, [projectId, scene, selectedLayer, sendPoint, say]);
  // A range the server holds (after a reload, or from another window) is drawn here too.
  useEffect(() => {
    if (pointQueue.current.busy) return;
    const held = data?.pointing?.range;
    setPoint((current) => {
      const mine = current ? pointRange(current) : null;
      if (!held) return mine ? null : current;
      if (mine && mine[0] === held[0] && mine[1] === held[1] && current.sceneId === data.pointing.sceneId) return current;
      return { sceneId: data.pointing.sceneId, anchor: held[0], end: held[1] };
    });
  }, [data?.pointing]); // eslint-disable-line react-hooks/exhaustive-deps

  const pickVariant = useCallback(async (index) => {
    const chosen = choices.scenes[index];
    if (!chosen) return;
    const name = chosen.variant?.label || chosen.name || chosen.id;
    // The pick is a note: the agent marks it with pick_variant (people do not edit by hand).
    const text = choices.set
      ? `I pick variant ${index + 1}: ${name} (${chosen.id}). Run pick_variant {scene:"${chosen.id}"} and keep this one.`
      : `I pick variant ${index + 1}: ${name} (${chosen.id}). Keep this one and drop the others.`;
    try {
      const note = await sendNote(text, { scene: chosen.id });
      say(`${note?.id ?? "Note"}: you picked ${name}. The agent gets it with its next call.`);
    } catch (cause) { fail(cause); }
  }, [choices, sendNote, say, fail]);

  const rejectVariants = useCallback(async (reason) => {
    if (reason === null) { setRejecting(true); return; }
    try {
      const count = choices.scenes.length;
      const note = await sendNote(`None of the ${count} variants work${reason.trim() ? `: ${reason.trim()}` : "."}`);
      setRejecting(false);
      say(`${note?.id ?? "Note"}: you rejected all variants. The agent gets it with its next call.`);
    } catch (cause) { fail(cause); }
  }, [choices, sendNote, say, fail]);

  const projectAction = useCallback(async (action, id) => {
    await withBusy("project", async () => {
      try {
        const reply = await server.act("project", { action, id });
        if (action === "archive" && !reply.isError) {
          say(reply.text, false, { undo: { label: "Undo", run: () => restore(id) } });
          load();
        } else {
          say(reply.text, reply.isError);
        }
      } catch (cause) { fail(cause); }
    });
  }, [say, fail, withBusy, restore, load]);

  const archive = (id) => setConfirm({ text: `Move ${id} to Trash? It can be restored from Trash on this screen.`, yes: "move to Trash", run: () => projectAction("archive", id) });

  // A viewer comment becomes a note, so the agent gets it with its next call.
  const forwardComment = useCallback(async ({ comment, replies, scene }) => {
    const where = [scene ? `on ${scene}` : null, comment.time != null ? `at ${clock(comment.time)}` : null].filter(Boolean).join(" ");
    const thread = [`${comment.author || "Guest"}: ${comment.text}`, ...replies.map((reply) => `${reply.author || "Guest"}: ${reply.text}`)].join("\n");
    try {
      // comment: the note replaces the thread's comment lines still waiting in the agent's inbox.
      const note = await sendNote(`A comment from a share link${where ? ` ${where}` : ""}:\n${thread}`.slice(0, 2000), {
        comment: comment.id, ...(comment.sceneId && scene ? { scene: comment.sceneId } : {}), ...(comment.time != null && scene ? { t: comment.time } : {}),
      });
      say(`${note?.id ?? "Note"}: sent ${comment.author || "Guest"}'s comment to the agent.`);
    } catch (cause) { fail(cause); }
  }, [sendNote, say, fail]);

  const dropFiles = useCallback(async (files) => {
    const inFirstOpen = firstOpenMode(data);
    for (const file of files) {
      if (inFirstOpen) {
        const tempId = `up-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        setStagedMedia((list) => [...list, { id: tempId, name: file.name, mime: file.type || "", src: "", uploading: true, error: "" }]);
        try {
          const media = await server.uploadMedia(file, projectId);
          setStagedMedia((list) => list.map((item) => (item.id === tempId ? {
            id: media.id || tempId,
            src: media.src,
            name: media.name || file.name,
            mime: media.mime || file.type || "",
            width: media.width,
            height: media.height,
            duration: media.duration,
            uploading: false,
            error: "",
          } : item)));
        } catch (cause) {
          setStagedMedia((list) => list.map((item) => (item.id === tempId ? { ...item, uploading: false, error: cause?.message ?? "Upload failed" } : item)));
          fail(cause);
        }
        continue;
      }
      try {
        const media = await server.uploadMedia(file, projectId);
        const size = media.width && media.height ? ` ${media.width}×${media.height}` : "";
        say(`Added ${media.name} to the media library.`);
        if (projectId) await sendNote(`I added media "${media.name}" (${media.mime}${size}): src ${media.src}. Use it if it fits.`);
      } catch (cause) { fail(cause); }
    }
  }, [data, projectId, sendNote, say, fail]);

  const runCommand = useCallback((command) => {
    setCommandOpen(false);
    switch (command.action) {
      case "shares": setShareOpen(true); return;
      case "projects": case "crew": case "inspire": case "library": case "settings": case "help": case "transcript": case "variants": setScreen({ name: command.action }); return;
      // The blind pick box comes back (put off with esc).
      case "picks": setScreen({ name: "main" }); setPicksLater(null); return;
      // Try options (tries.jsx): the open round, else the newest.
      case "try": setScreen({ name: "try" }); return;
      // The newest storyboard stop, else the board now, read only ("not asked yet").
      case "board": {
        const boardRound = [...(data?.agent?.stops?.rounds ?? [])].reverse().find((entry) => entry.kind === "board");
        setScreen(boardRound ? { name: "stop", id: boardRound.id } : { name: "board" });
        return;
      }
      case "turn":
        if (!data?.agent?.turns.some((entry) => entry.id === command.value)) { say(`There is no turn ${command.value}.`, true); return; }
        setScreen({ name: "turn", turn: command.value }); return;
      case "note": {
        // While playing, the note is about the frame on screen now.
        const at = player.playing ? frameStart(player.time(), fps) : time;
        sendNote(command.value, { t: Math.round(at * 100) / 100, ...(scene ? { scene: scene.id } : {}) }).then((note) => say(`${note?.id ?? "Note"} queued.`)).catch(fail);
        return;
      }
      case "hold": toggleHold(command.value, command.note ?? ""); return;
      case "open": openProject(command.value); return;
      case "follow": setFollow((value) => !value); return;
      case "overlay": setOverlays((value) => ({ ...value, [command.value]: !value[command.value] })); return;
      case "boxes": toggleBoxes(); return;
      case "export": exportScene(command.value); return;
      case "cancel-render": cancelRender(); return;
      case "mark-seen": markTimelineSeen(); return;
      // A view of the agent pane: the pane gets the focus with it.
      case "view": setAgentView(command.value); focusPane(2); return;
      case "theme": commandTheme(command.value); return;
      default: say("That command does nothing here.", true);
    }
  }, [data, time, fps, player, scene, sendNote, toggleHold, openProject, exportScene, cancelRender, focusPane, say, fail]); // eslint-disable-line react-hooks/exhaustive-deps

  // The boxes on the frame: the check's findings and the agents' marks, on or off together.
  const toggleBoxes = () => setOverlays((value) => { const shown = !(value.findings || value.marks); return { ...value, findings: shown, marks: shown }; });

  // The command list (⌘K): every view, screen and action by name (screens.jsx CommandLine).
  const commandItems = [
    ...[["chat", "chat with your agent and inline work steps"], ["agent", "the agent at work: its task, calls, why and next"], ["session", "needs you, agents, brief, stops, plan, media, renders"], ["log", "the agent's turns"],
      ["checks", "the quality findings"], ["notes", "notes and share-link comments"], ["seen", "the pictures the agent looked at"]]
      .map(([id, hint]) => ({ id: `view-${id}`, words: id, hint, command: { action: "view", value: id } })),
    { id: "crew", words: "crew", hint: "every agent", keys: "F2", command: { action: "crew" } },
    { id: "inspire", words: "inspire", hint: "references", keys: "F3", command: { action: "inspire" } },
    { id: "library", words: "library", hint: "everything the agent can use", keys: "F4", command: { action: "library" } },
    { id: "projects", words: "projects", hint: "open, duplicate, Trash", command: { action: "projects" } },
    { id: "theme", words: "theme", hint: "dark or light", command: { action: "theme", value: null } },
    { id: "variants", words: "variants", hint: "compare and pick a variant", command: { action: "variants" } },
    { id: "picks", words: "picks", hint: "blind A or B", command: { action: "picks" } },
    { id: "storyboard", words: "storyboard", hint: "the board, read only", command: { action: "board" } },
    { id: "try", words: "try options", hint: "versions of one moment to pick from", command: { action: "try" } },
    { id: "render", words: "render", hint: "a final render of this scene", keys: "r", command: { action: "export", value: { quality: "final" } } },
    { id: "draft", words: "export draft", hint: "a quick draft render", command: { action: "export", value: { quality: "draft" } } },
    { id: "cancel", words: "cancel render", hint: "the newest render that runs", keys: "x", command: { action: "cancel-render" } },
    { id: "shares", words: "shares", hint: "share links: make, revoke", command: { action: "shares" } },
    { id: "hold", words: data?.hold?.on ? "release" : "hold", hint: data?.hold?.on ? "agent writes work again" : "pause agent writes", keys: "h", command: { action: "hold", value: !data?.hold?.on } },
    { id: "follow", words: "follow", hint: follow ? "follow the agent: on, turn off" : "follow the agent: off, turn on", keys: "f", command: { action: "follow" } },
    { id: "safe", words: "safe", hint: "the safe area on the frame", keys: "s", command: { action: "overlay", value: "safe" } },
    { id: "grid", words: "grid", hint: "a grid on the frame", keys: "g", command: { action: "overlay", value: "grid" } },
    { id: "boxes", words: "boxes", hint: "findings and the agents' marks on the frame", keys: "b", command: { action: "boxes" } },
    { id: "mark-seen", words: "mark seen", hint: "the timeline's ▾ changes", keys: "l", command: { action: "mark-seen" } },
    { id: "transcript", words: "transcript", hint: "every call, raw", keys: "t", command: { action: "transcript" } },
    { id: "settings", words: "settings", hint: "stops, approvals, rendering, agents", command: { action: "settings" } },
    { id: "help", words: "keys", hint: "every key", keys: "?", command: { action: "help" } },
  ];

  // ---- keys ------------------------------------------------------------------------------------
  const lengths = {
    1: needs.length,
    3: data ? seenImages(data).length : 0,
    4: logTab === "log" ? turns.length : logTab === "notes" && data ? noteCursorRows(noteGroups(noteRows(data), data.agent?.stopped ?? [])).length : 0,
    5: timelineRows(scene).length,
  };

  const run = (action) => {
    if (action.startsWith("pane-")) {
      const rest = action.slice(5);
      // "next" steps through the three panes.
      if (rest === "next") focusPane((pane % 3) + 1);
      else focusPane(Number(rest));
      return;
    }
    if (action.startsWith("pick-")) { pickVariant(Number(action.slice(5)) - 1); return; }
    const screenName = screen.name;
    switch (action) {
      case "help": setScreen({ name: "help" }); return;
      case "stage": focusPane(1); return;
      case "crew": setScreen({ name: "crew" }); return;
      case "inspire": setScreen({ name: "inspire" }); return;
      case "library": setScreen({ name: "library" }); return;
      case "command": setCommandOpen(true); return;
      // ⌘K opens the command list, and closes it again when it is open.
      case "command-toggle": setCommandOpen((open) => !open); return;
      case "filter": setLogTab("log"); setFilterOpen(true); focusPane(phone ? 4 : 2); requestAnimationFrame(() => window.document.getElementById("log-filter")?.focus()); return;
      case "safe": case "grid": setOverlays((value) => ({ ...value, [action]: !value[action] })); return;
      case "boxes": toggleBoxes(); return;
      case "zoom": setZoomed(true); return;
      case "unzoom": setZoomed(false); return;
      case "play":
        if (!scene) return;
        if (player.playing) stopPlaying(); else startPlaying();
        setCheckpoint(null); return;
      case "frame-back": case "frame-forward": {
        const stopped = stopPlaying();
        setView((value) => ({ ...value, time: Math.max(0, Math.min(duration, Math.round(((stopped ?? Math.min(value.time, duration)) + (action === "frame-back" ? -1 : 1) / fps) * fps) / fps)) }));
        return;
      }
      // A good or bad mark: while playing, a range from up to 3 s before (you click after the moment).
      case "mark-good": case "mark-bad": {
        if (!scene) return;
        const kind = action === "mark-good" ? "good" : "bad";
        const at = player.playing ? frameStart(player.time(), fps) : time;
        const entry = reactions.mark(kind, scene.id, at, player.playing);
        say(`${kind} mark at ${entry.playing ? `${entry.a} to ${entry.b}` : entry.b} s`);
        return;
      }
      case "turn-back": stepTurn(-1); return;
      case "turn-forward": stepTurn(1); return;
      case "scene-back": stepScene(-1); return;
      case "scene-forward": stepScene(1); return;
      case "note": startNote(); return;
      case "allow": case "allow-always": case "deny": case "deny-always": {
        // The inspire screen answers its own ideas (the top bar's a, or a pressed outside the screen).
        if (screenName === "inspire" && inspireKeys.current) { inspireKeys.current(action.startsWith("allow") ? "allow" : "hold"); return; }
        const row = screenName === "main" ? targetNeed() : null;
        // A row that moved under the key is named first; the next press answers it.
        if (row && movedNeed.current === needKey(row) && (row.type === "approval" || action === "allow")) {
          movedNeed.current = null;
          say(movedNeedWords(row, action), true);
          return;
        }
        if (row?.type === "stop") { stopKeyOnMain(row.round, action); return; }
        if (row?.type === "judge") { setJudgeLater(null); return; }
        if (row?.type === "try") { if (action === "allow") setScreen({ name: "try" }); return; }
        // A material question: a picks the recommended option; the others are chips on its row.
        if (row?.type === "material") {
          if (action === "allow") { answerMaterial(row.need, `option ${recommendedOption(row.need)}`); return; }
          say(`${row.need.id}: a picks option ${recommendedOption(row.need)}; the other answers are on its row in "needs you".`, true); return;
        }
        // Ideas are picked where they are shown: a opens the inspire screen; nothing is allowed unseen.
        if (row?.type === "ideas") {
          if (action === "allow") { setScreen({ name: "inspire" }); return; }
          say(`${row.ideas.id} is answered on the inspire screen: press a to open it, then pick the ideas.`, true); return;
        }
        // A stop in another project is answered there, where it is shown: Enter opens it.
        if (row?.type === "elsewhere") { say(`${row.round.id} waits in ${row.name}: press Enter on its row in "needs you" to open ${row.name}, then answer it there.`, true); return; }
        const approval = screenName === "approval" ? data?.approvals.find((entry) => entry.id === screen.id) : row?.approval;
        if (!approval || approval.status !== "pending") { say("Nothing is waiting for an answer.", true); return; }
        // The request a and d answer is the one the orange top line names (and the phone shows
        // every request as a card), so nothing is allowed or denied unseen.
        answer(approval.id, action.startsWith("allow") ? "allow" : "deny", action.endsWith("always"));
        return;
      }
      case "approval-note": approvalNoteRef.current?.focus(); return;
      case "stop-approve": case "stop-note": case "stop-redo": {
        // Tab on a shot row of the phone's stack (the main screen): the waiting card's note.
        if (action === "stop-note" && screen.name === "main" && waitingStop) { focusStopNote(waitingStop.id); return; }
        if (waitingStop?.id !== screen.id) {
          say(waitingStop ? `${screen.id} is not waiting for an answer; ${waitingStop.id} waits now: press Esc, then Enter on ${waitingStop.id} in "needs you".` : `${screen.id} is not waiting for an answer.`, true);
          return;
        }
        if (action === "stop-note") focusStopNote(waitingStop.id);
        else pressStop(waitingStop, action === "stop-approve" ? "approve" : "redo");
        return;
      }
      case "stop-always-off": say(STOP_ALWAYS_OFF, true); return;
      case "stop-shot-note": openShotNote(); return;
      // c on a waiting storyboard's screen with no shot row focused: how to pick one.
      case "stop-shot-pick": if (waitingStop?.id === screen.id && waitingStop.kind === "board") say("Press j or k to pick a shot, then c to leave a note on it."); return;
      case "undo": { const turnId = undoTarget(); if (turnId) undo(turnId); else say("No agent turn has edits to revert.", true); return; }
      case "hold": toggleHold(); return;
      case "full-frame": setFull((value) => !value); return;
      case "export":
        if (runningRender(data)) setAgentView("session");
        else exportScene();
        return;
      case "transcript": setScreen({ name: "transcript" }); return;
      case "seen": markTimelineSeen(); return;
      case "cancel-render": cancelRender(); return;
      case "follow": setFollow((value) => { say(value ? "Follow agent off." : "Follow agent on: the stage goes to the agent's next edit."); return !value; }); return;
      case "duplicate": {
        const shown = visibleProjectsRef.current;
        if (shown?.view === "trash") return;
        const listItems = shown?.items ?? data?.projects ?? [];
        const project = listItems[Math.min(cursors.projects, listItems.length - 1)];
        if (project) projectAction("duplicate", project.id);
        return;
      }
      case "archive": {
        const shown = visibleProjectsRef.current;
        if (shown?.view === "trash") return;
        const listItems = shown?.items ?? data?.projects ?? [];
        const project = listItems[Math.min(cursors.projects, listItems.length - 1)];
        if (project) archive(project.id);
        return;
      }
      case "reject": rejectVariants(null); return;
      case "down": case "up": {
        // In [3] the pictures run oldest to newest from left to right, and the list is newest
        // first: j and ↓ go to the next picture to the right (newer), k and ↑ to the left.
        const step = (action === "down" ? 1 : -1) * (screenName === "main" && list === 3 ? -1 : 1);
        if (screenName === "stop" || screenName === "board") stepShot(step);
        else if (screenName === "projects") {
          const count = visibleProjectsRef.current?.items?.length ?? data?.projects.length ?? 0;
          moveCursor("projects", count, step);
        }
        else if (screenName === "variants") moveCursor("variants", choices.scenes.length, step);
        else if (screenName === "main" && list === 3) stepSeen(step);
        else if (screenName === "main" && list !== null && lengths[list] !== undefined) {
          moveCursor(list, lengths[list], step);
          if (list === 1) movedNeed.current = null;
        }
        return;
      }
      // ← and → in the seen view: the older picture (to the left), the newer one (to the right).
      case "left": case "right":
        if (screenName === "main" && list === 3) stepSeen(action === "left" ? 1 : -1);
        return;
      case "open": {
        if (screenName === "projects") {
          const shown = visibleProjectsRef.current;
          const listItems = shown?.items ?? data?.projects ?? [];
          const project = listItems[Math.min(cursors.projects, listItems.length - 1)];
          if (!project) return;
          if (shown?.view === "trash") restore(project.id);
          else openProject(project.id);
          return;
        }
        if (screenName === "variants") { pickVariant(cursors.variants); return; }
        if (screenName !== "main") return;
        if (list === 1 && needs[cursors[1]]) {
          const row = needs[cursors[1]];
          if (row.type === "stop") openStop(row.round);
          else if (row.type === "elsewhere") openProject(row.projectId);
          else if (row.type === "ideas") setScreen({ name: "inspire" });
          else if (row.type === "judge") setJudgeLater(null);
          else if (row.type === "try") setScreen({ name: "try" });
          else if (row.type === "material") say(`${row.need.id}: a picks option ${recommendedOption(row.need)}; click a chip on its row for another answer.`);
          else setScreen({ name: "approval", id: row.approval.id });
        }
        if (list === 3) { const image = data && seenImages(data)[cursors[3]]; if (image) setEnlarged((value) => (value === image.file ? null : image.file)); }
        if (list === 4 && logTab === "log" && turns[cursors[4]]) {
          const id = turns[cursors[4]].id;
          setExpanded((value) => (value.includes(id) ? value.filter((entry) => entry !== id) : [...value, id]));
          selectTurn(id);
        }
        // Enter on a fixed note: looks good.
        if (list === 4 && logTab === "notes" && data) {
          const row = noteCursorRows(noteGroups(noteRows(data), data.agent?.stopped ?? []))[cursors[4]];
          if (row?.type === "note" && row.note.status === "addressed") noteAct({ action: "resolve", id: row.id }, `${row.id} done.`);
        }
        if (list === 5) { const row = timelineRows(scene)[cursors[5]]; if (row) selectLayer(selectedLayer === row.id ? null : row.id); }
        return;
      }
      case "back":
        if (commandOpen) { setCommandOpen(false); return; }
        if (draft && window.document.activeElement === noteRef.current) { setDraft(null); say("Note discarded."); noteRef.current.blur(); focusPane(phone ? 4 : 2); return; }
        if (isTyping(window.document.activeElement)) { window.document.activeElement.blur(); return; }
        if (rejecting) { setRejecting(false); return; }
        if (screenName !== "main") { setScreen({ name: "main" }); return; }
        if (filterOpen || filter) { setFilter(""); setFilterOpen(false); return; }
        if (enlarged) { setEnlarged(null); return; }
        if (point) { pointAt(null); return; }
        if (checkpoint) { setCheckpoint(null); say("Showing now."); return; }
        if (selectedLayer) { selectLayer(null); return; }
        // Under the frame the history closes; beside the frame it stays (History on the top line hides it).
        if (listOpen && !phone && !wide) { setListOpen(false); focusPane(1); return; }
        if (zoomed) setZoomed(false);
        return;
      default:
    }
  };

  const runRef = useRef(run);
  runRef.current = run;
  const confirmRef = useRef(confirm);
  confirmRef.current = confirm;
  const screenRef = useRef(screen);
  screenRef.current = screen;
  const commandRef = useRef(commandOpen);
  commandRef.current = commandOpen;
  const listRef = useRef(list);
  listRef.current = list;

  useEffect(() => {
    function onKeyDown(event) {
      if (event.defaultPrevented) return;
      const active = window.document.activeElement;
      const typing = isTyping(active);
      if (confirmRef.current) {
        if (typing || event.metaKey || event.ctrlKey || event.altKey) return;
        if (event.key === "Escape" || event.key === "n") { event.preventDefault(); setConfirm(null); }
        else if (event.key === "y") { event.preventDefault(); const { run: yes } = confirmRef.current; setConfirm(null); yes(); }
        return;
      }
      // No control has focus: only the page, or a full screen's own container.
      const idle = !active || active === window.document.body || Boolean(active.matches?.("section.screen"));
      // A storyboard shot row that takes a note (a waiting board stop's, board.jsx): c opens it.
      const shot = Boolean(active?.closest?.("article.board-shot[data-notes]"));
      // The row itself (after Esc in its note): Tab goes to the card's note, not back into the shot's.
      const row = Boolean(active?.matches?.("article.board-shot[data-notes]"));
      const action = keyAction(event, { screen: commandRef.current ? "command" : screenRef.current.name, typing, idle, shot, row });
      if (!action) return;
      // ← and → step through the pictures of the seen view only; elsewhere they keep the browser's own job.
      if ((action === "left" || action === "right") && !(screenRef.current.name === "main" && listRef.current === 3)) return;
      // Enter and space on a focused button, link or checkbox use it; the key does not run twice.
      if ((event.key === "Enter" || event.key === " ") && active && active !== window.document.body && active.matches?.("button, a, summary, input, select, [role=slider], [role=tab]")) return;
      // An answered approval or stop has no note field, so Tab keeps its normal job there.
      if (action === "approval-note" && !approvalNoteRef.current) return;
      if (action === "stop-note" && !stopNoteRef.current) return;
      event.preventDefault();
      runRef.current(action);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // The Mac app's Edit menu: Undo (⌘Z) outside a text field is the u key (revert a turn, asks
  // first). Never trigger project undo while on Settings or Projects screens.
  useEffect(() => listenForEditCommands((action) => {
    if (confirmRef.current) return;
    if (screenRef.current.name === "settings" || screenRef.current.name === "projects") return;
    if (action === "undo") runRef.current("undo");
    else say("Redo works in text fields. To bring back a reverted turn, send the agent a note.");
  }), [say]);

  // ---- rendering ---------------------------------------------------------------------------------
  // The preview cache's segments of this scene (previewCache.jsx): the stage plays them, the
  // timeline shows which are ready. None at a checkpoint or with the setting off.
  const previewList = usePreviewList({ projectId: data?.projectId, sceneId: scene?.id, rev: checkpoint?.rev ?? data?.record?.revision, playing, time,
    bump: data?.previewSeq, off: Boolean(checkpoint) || data?.settings?.compute?.previewCache === false });
  // The render button's line fills at the render's own speed (renderFill.js).
  const renderFill = useRenderFill(runningRender(data));
  const codes = data?.agent?.codes ?? {};
  const findings = useMemo(() => (checks?.data?.findings ?? []).map((finding) => {
    const ref = String(finding.ref ?? "");
    const layer = scene?.layers.find((entry) => ref === entry.id || ref === codes[entry.id] || ref.startsWith(`${entry.id}.`) || (codes[entry.id] && ref.startsWith(`${codes[entry.id]}.`)));
    return { layerId: layer?.id, severity: finding.severity, text: `${finding.rule} ${finding.message}` };
  }).filter((finding) => finding.layerId), [checks, scene, codes]);

  // Smooth Projection Gate -> Stage handoff when frame 1 lands (hasVisualScene flips false -> true).
  const firstOpen = Boolean(data) && firstOpenMode(data);
  const wasFirstOpen = useRef(firstOpen);
  const [stageEntering, setStageEntering] = useState(false);
  useEffect(() => {
    const prev = wasFirstOpen.current;
    wasFirstOpen.current = firstOpen;
    if (!prev || firstOpen) return undefined;
    if (wideNow.current && historyKeptOpen()) setListOpenOnly(true);
    if (still) return undefined;
    setStageEntering(true);
    const timer = setTimeout(() => setStageEntering(false), 320);
    return () => clearTimeout(timer);
  }, [firstOpen, still]);

  if (!data) {
    return (
      <div className="dash">
        <BootScreen status="Loading workspace" error={error} onRetry={error ? () => load(null) : null} />
      </div>
    );
  }
  const paneProps = (number) => ({ focused: pane === number, zoomed: zoomed && pane === number, onFocus: setPane });
  // While a question (the confirm box) is open, everything behind it is inert: it cannot be
  // focused or clicked, so only the question's own buttons and y, n, Esc answer it.
  // The judge box (judge.jsx): an open round shows until esc (later); a done one while you look.
  const judge = data.agent?.judge ?? null;
  const judgeShown = Boolean(judge && screen.name === "main" && ((judge.status === "open" && judgeLater !== judge.id) || (judge.status === "done" && judgeReview === judge.id)));
  // The pick box: pairs the sitting still takes, less the ones picked here the server has not dropped yet.
  const picks = data.picks ? { ...data.picks, pairs: data.picks.pairs.filter((pair) => !picksDone.includes(pair.pair_id)) } : null;
  const picksShown = Boolean(picks?.pairs.length && screen.name === "main" && !judgeShown && picksLater !== picks.queued);
  // A question asked on the stage is the line under the frame: nothing is inert for it.
  const askInline = Boolean(confirm?.ask) && !phone && screen.name === "main" && !draft;
  const waiting = (Boolean(confirm) && !askInline) || judgeShown || picksShown;
  const stageRev = checkpoint?.rev ?? data.record?.revision;
  const sceneLayers = scene?.layers ?? [];

  // On a phone the note is written in the notes view (the desktop writes it in the stage's bubble).
  const composer = draft && phone ? (
    <form className="note-form" aria-label="New note" onSubmit={(event) => { event.preventDefault(); submitDraft(); }}>
      <label htmlFor="note-text">note at {clock(draft.time)}{draft.area ? `, area ${draft.area.x},${draft.area.y} ${draft.area.width}×${draft.area.height}` : ""}</label>
      <textarea id="note-text" ref={noteRef} value={draft.text} maxLength={2000} placeholder="What should the agent change? Enter sends, Shift+Enter is a new line."
        onChange={(event) => setDraft({ ...draft, text: event.target.value })}
        onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); submitDraft(); } }} />
      <div className="row">
        <label><input type="checkbox" checked={draft.urgent} onChange={(event) => setDraft({ ...draft, urgent: event.target.checked })} /> urgent</label>
        <label htmlFor="note-layer">layer</label>
        <select id="note-layer" value={draft.layer ?? ""} onChange={(event) => setDraft({ ...draft, layer: event.target.value || null })}>
          <option value="">none</option>
          {sceneLayers.map((layer) => <option key={layer.id} value={layer.id}>{cut(layer.name || layer.id, 24)}</option>)}
        </select>
        <button type="submit" className="tb tb-box tb-accent">[<span className="key">Enter</span>] send</button>
        <button type="button" className="tb tb-box" onClick={() => { setDraft(null); say("Note discarded."); }}>[<span className="key">Esc</span>] discard</button>
      </div>
    </form>
  ) : null;

  // The note field under the frame, in the place of the agent's line: the words, the time (and
  // the layer) the note is about, drop and send. The stage shows its dot or its area. Enter
  // sends, ⌘Enter sends it as urgent, Shift+Enter is a new line, Esc drops it.
  const layerName = (id) => sceneLayers.find((layer) => layer.id === id)?.name || id;
  const about = draft ? (draft.layer ? layerName(draft.layer) : draft.area ? "this spot" : "the whole frame") : "";
  const dropDraft = () => { setDraft(null); say("Note discarded."); };
  const noteField = draft && !phone ? (
    <form className="note-field" aria-label="New note" onSubmit={(event) => { event.preventDefault(); submitDraft(); }}>
      <div className="note-field-box">
        <ToolIcon name="notes" />
        <textarea id="note-text" ref={noteRef} rows={1} value={draft.text} maxLength={2000} aria-label={`Note at ${clock(draft.time)} about ${about}`}
          placeholder={draft.layer ? `What should change in ${about}?` : "What should change here?"}
          onChange={(event) => { const text = event.target.value; setDraft((value) => (value ? { ...value, text } : value)); }}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); submitDraft(event.metaKey || event.ctrlKey); }
            if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dropDraft(); }
          }} />
        <span className="note-field-at"><ToolIcon name="pin" />{clock(draft.time)}{draft.layer ? <span className="note-field-layer">{cut(about, 18)}</span> : null}</span>
        <Tooltip label="Drop this note" shortcut="Esc">
          <button type="button" className="voice-icon" onClick={dropDraft} aria-keyshortcuts="Escape" aria-label="Drop this note"><ToolIcon name="x" /></button>
        </Tooltip>
        <Tooltip label="Send note (Cmd+Enter marks urgent)" shortcut="Enter">
          <button type="submit" className="note-field-send" aria-keyshortcuts="Enter" aria-label="Send the note"><ToolIcon name="up" /></button>
        </Tooltip>
      </div>
    </form>
  ) : null;

  // The message box fallback for non-Chat views on desktop.
  const messageTo = theAgent(shownAgent(data, now)?.name);
  const noteLine = phone ? null : (
    <form className="message-box" aria-label={`Message ${messageTo}`} onSubmit={(event) => { event.preventDefault(); sendMessage(); }}>
      <div className="message-field">
        <textarea id="message-text" rows={1} value={messageText} maxLength={2000} aria-label={`Message ${messageTo}`}
          placeholder="Message Agent"
          onChange={(event) => setMessageText(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); sendMessage(event.metaKey || event.ctrlKey); } }} />
        <Tooltip label="Send message" shortcut="Enter" side="top">
          <button type="submit" className="tb message-send" aria-label="Send">↵</button>
        </Tooltip>
      </div>
      <MessageHint data={data} />
    </form>
  );

  // ---- the top line ----------------------------------------------------------------------------
  // kino, the project, the F1/F2(/F3) tabs, the agent at work now, ⌘K and r render. While
  // something waits for the person the whole line turns orange and says who asks and what to do.
  const nameOf = (id) => data.agents?.find((agent) => agent.id === id)?.name;
  const targetIndex = keyTarget(needs, list === 1 ? cursors[1] : null);
  // On the inspire screen the ideas waiting there are answered in place (a allow, d not yet).
  const ideasRow = screen.name === "inspire" ? needs.find((row) => row.type === "ideas") ?? null : null;
  const asking = screen.name === "main" ? needsBar(needs, targetIndex, nameOf) : ideasRow ? needsBar([ideasRow], 0, nameOf, { here: true }) : null;
  const need = screen.name === "main" && needs.length ? needWords(needs[targetIndex] ?? needs[0], nameOf) : null;
  const agentShown = shownAgent(data, now);
  const externalMcp = externalMcpSession(data, agentShown, now);
  const askingAgent = ideasRow ? data.agents?.find((agent) => agent.id === ideasRow.ideas.by?.id) ?? null : need?.agentId ? data.agents?.find((agent) => agent.id === need.agentId) ?? agentOfCalls(data, need.agentId) : null;
  const workChips = agentChips(data, now);
  const rendering = runningRender(data);
  const renderBy = rendering ? renderAgent(data, rendering) : null;
  const renderPercent = rendering ? renderFill?.percent ?? 0 : null;
  const renderStage = rendering ? renderStageInfo(rendering, renderPercent) : null;
  const renderLineStyle = renderStage?.fill === 1 ? { "--fill": 1, "--fill-ms": "120ms" } : renderFill?.style;
  const renderTip = renderTooltip(data.settings, scene ?? doc);
  // Explicit MP4 format on "Final MP4" / "Draft MP4" so Settings > Export format never contradicts the label.
  const renderOptions = [
    { value: "final", label: "Final MP4" }, { value: "draft", label: "Draft MP4" },
    { value: "gif", label: "Final GIF" }, { value: "webm", label: "Final WebM" }, { value: "mov", label: "Final MOV" },
    ...(rendering && renderStage?.cancelable !== false ? [{ value: "@cancel", label: "Cancel render" }] : []),
  ];
  const pickRender = (value) => {
    if (value === "@cancel") cancelRender();
    else if (value === "final" || value === "draft") exportScene({ quality: value, format: "mp4" });
    else exportScene({ quality: "final", format: value });
  };
  const minimalTopbar = firstOpen && !data.recording && !rendering;
  const showRecovery = connection.state === "failed" || reconnectingLong;
  const openMcpSettings = () => setScreen({ name: "settings", externalMcp: true });
  const startWithPrompt = (promptText) => {
    setInitialPrompt(promptText);
    setScreen({ name: "main" });
  };
  // The top line: kino (all projects), the project and, on any other screen, "Your video" (back to
  // the stage); at the right follow agent, hold, share, settings, the theme and render. The other
  // screens open from the settings screen, their keys (F2 to F4) and the command list. What the
  // agent does and what waits for you are under the frame, not here.
  // One chip per agent at work: its color, its name and what it does in a few words.
  const chipsAtWork = (
    <span className="agent-chips" aria-label="Agents at work">
      {workChips.map((chip) => (
        <span key={chip.id} className={`agent-chip s-${chip.status}`} style={chip.color ? { "--who": chip.color } : undefined}
          title={`${chip.name}: ${data.live?.latest?.[chip.id]?.label ?? chip.doing}`}>
          <span className="chip-dot" aria-hidden="true" /><span className="chip-name">{chip.name}</span> <span className="chip-doing">{chip.id === renderBy?.id && rendering ? `render ${renderStage?.label ?? `${renderPercent}%`}` : chip.doing}</span>
        </span>
      ))}
    </span>
  );
  // A reference being read has the frame (the stage only, never on a phone or under a pane that
  // fills the window), and the history waits until the video is back.
  const refFront = screen.name === "main" && !phone && front === "reference" && Boolean(reading) && !zoomed;
  const showAgentPane = listOpen && !refFront && !(firstOpen && screen.name === "main" && agentView === "chat");
  const historyShown = showAgentPane && !(zoomed && pane !== 2);
  const hasPageFoot = !phone && screen.name !== "main" && screen.name !== "try" && Boolean(projectId && doc && visualScene);
  const topline = (
    <header className="topline" inert={waiting}>
      <span className="title" title={projectName ? `kino: ${projectName}` : undefined}>
        <Tooltip label="All projects">
          <button type="button" className="brand" onClick={() => setScreen({ name: "projects" })} aria-label="kino: all projects">kino</button>
        </Tooltip>
        {(data.projects?.length ?? 0) > 0 ? (
          <>
            <span className="sr-only">, </span>
            <ProjectSwitcher
              projectName={projectName && projectName !== "New file" ? projectName : ""}
              projectId={projectId}
              projects={data.projects}
              currentScreen={screen.name}
              still={still}
              onSelectProject={(id) => openProject(id)}
              onNewVideo={startNewVideo}
              onBrief={() => setScreen({ name: "brief" })}
              onAllProjects={() => setScreen({ name: "projects" })}
              onLibrary={() => setScreen({ name: "library" })}
            />
          </>
        ) : null}
        {screen.name !== "main" && !hasPageFoot && screen.name !== "try" ? (
          <Tooltip label="Back to your video" shortcut="F1">
            <button type="button" className="tb top-button back-stage" data-view="main" aria-keyshortcuts="F1" onClick={() => run("stage")}>
              <LineIcon name="back" />Your video</button>
          </Tooltip>
        ) : null}
      </span>
      <div className={`topbar${asking ? " asking" : ""}`}>
        {!phone ? (
          // On a wide window the line under the frame says what the agent does and what waits for
          // you; here only several agents at work get their chips.
          workChips.length > 1 ? chipsAtWork : null
        ) : asking ? (
          // Something waits for you: one chip says who asks and what, and its answer button.
          <span className="needs-chip" role="status">
            {askingAgent ? <AgentMark color={askingAgent.color} state="wait" size={14} still={still} /> : <span className="chip-dot" aria-hidden="true" />}
            <strong>{asking.who} needs you</strong> <span className="asking-what">{need?.todo ?? asking.what}{asking.more ? `, ${asking.more} more` : ""}</span>
            {asking.keys.length ? (
              <Tooltip label={asking.keys[0][1]} shortcut="a">
                <button type="button" className="tb chip-answer" onClick={() => run("allow")} aria-keyshortcuts="a">{asking.keys[0][1]}</button>
              </Tooltip>
            ) : null}
            {phone && asking.keys[1] ? (
              <Tooltip label={asking.keys[1][1]} shortcut="d">
                <button type="button" className="tb chip-answer" onClick={() => run("deny")} aria-keyshortcuts="d">{asking.keys[1][1]}</button>
              </Tooltip>
            ) : null}
          </span>
        ) : workChips.length ? chipsAtWork : idleLine(data, now) ? <span className="idle-line">{idleLine(data, now)}</span> : <span className="idle-line">no agent yet</span>}
        {message ? (
          <span className={`message ${message.error ? "err" : "dim"}`} title={message.text}>
            <span>{message.text}</span>
            {message.undo ? (
              <button type="button" className="tb message-undo" onClick={() => { const fn = message.undo.run; setMessage(null); fn(); }}>
                {message.undo.label}
              </button>
            ) : null}
          </span>
        ) : null}
      </div>
      <span className="top-right">
        {/* External MCP indicator: shown when an external MCP client (Claude Code, Codex, etc.) is driving this project. */}
        {externalMcp.active && !phone ? (
          <Tooltip label={`${externalMcp.appLabel} is controlling this project via MCP. Press h to hold or release its edits.`}>
            <button
              type="button"
              className={`tb top-button mcp-badge${externalMcp.paused ? " is-paused" : externalMcp.working ? " is-working" : ""}`}
              aria-label={externalMcp.paused
                ? `${externalMcp.appLabel} MCP paused. Open ${firstOpen ? "activity" : "chat"}.`
                : `${externalMcp.appLabel} MCP ${externalMcp.working ? "working" : "connected"}. Open ${firstOpen ? "activity" : "chat"}.`}
              onClick={() => {
                if (screen.name !== "main") setScreen({ name: "main" });
                setAgentView(firstOpen ? "log" : "chat");
                setListOpen(true);
                focusPane(2);
              }}
            >
              <span className="mcp-dot" aria-hidden="true" />
              {externalMcp.paused ? (
                <span className="mcp-label">MCP <span className="mcp-app-word">paused</span></span>
              ) : externalMcp.appLabel === "MCP agent" ? (
                <span className="mcp-label">MCP <span className="mcp-app-word">agent</span></span>
              ) : (
                <span className="mcp-label"><span className="mcp-app-word">{externalMcp.appLabel} </span>MCP</span>
              )}
            </button>
          </Tooltip>
        ) : null}
        {/* Timeline and History: hidden in minimal first-open chrome until frame 1 lands. */}
        {!minimalTopbar && screen.name === "main" && !phone ? (
          <Tooltip label={stripOpen ? "Fold timeline to shot strip" : "Show full timeline"}>
            <button type="button" className={`tb top-button timeline-toggle${stripOpen ? " on" : ""}`} aria-pressed={stripOpen}
              aria-label={stripOpen ? "Timeline. Fold it to the shot strip" : "Timeline. Show every lane and layer"}
              onClick={() => setStripOpen(!stripOpen)}>
              <ToolIcon name="lanes" /><span className="tab-word">Timeline</span></button>
          </Tooltip>
        ) : null}
        {!minimalTopbar && screen.name === "main" && !phone ? (
          <Tooltip label={refFront ? "Chat returns after reading reference" : historyShown ? "Hide chat" : "Show chat"} shortcut={refFront ? "" : "2"}>
            <button type="button" className={`tb top-button history-toggle${historyShown ? " on" : ""}`} aria-pressed={historyShown} aria-keyshortcuts="2" disabled={refFront}
              aria-label={historyShown ? "Chat. Hide it" : "Chat. Show it"}
              onClick={() => { if (listOpen) { setListOpen(false); focusPane(1); } else { setAgentViewOnly("chat"); focusPane(2); } }}>
              <ToolIcon name="notes" /><span className="tab-word">Chat</span></button>
          </Tooltip>
        ) : null}
        {/* Follow agent (f): hidden in minimal first-open chrome until frame 1 lands. */}
        {!minimalTopbar ? (
          <Tooltip label={follow ? "Follow agent: on" : "Follow agent: off"} shortcut="f">
            <button type="button" className={`tb top-button follow${follow ? " on" : ""}`} aria-pressed={follow} aria-keyshortcuts="f" onClick={() => run("follow")}>
              <span className="follow-box" aria-hidden="true">{follow ? <LineIcon name="check" /> : null}</span>Follow agent</button>
          </Tooltip>
        ) : null}
        {data.recording ? <RecordingButton startedAt={data.recording.startedAt} onStop={stopRecording} /> : null}
        {!minimalTopbar || data.hold?.on || (externalMcp.active && Boolean(projectId)) ? (
          <Tooltip label={data.hold?.on ? "Release: agent writes work again" : "Hold: pause agent writes"} shortcut="h">
            <button type="button" className={`tb top-button${data.hold?.on ? " held" : ""}`} disabled={busy.hold} onClick={() => toggleHold()} aria-keyshortcuts="h" aria-pressed={Boolean(data.hold?.on)}>
              <Icon name="hold" /><span className="tab-word">{data.hold?.on ? "Release" : screen.name === "crew" ? "Hold all" : "Hold"}</span></button>
          </Tooltip>
        ) : null}
        {phone ? null : <>
          {!minimalTopbar ? (
            <Tooltip label="Share links" disabled={shareOpen || !projectId}>
              <button type="button" id="share-button" className={`tb top-button icon-only${shareOpen ? " open" : ""}`} onClick={() => setShareOpen((open) => !open)} disabled={!projectId}
                aria-label="Share" aria-haspopup="dialog" aria-expanded={shareOpen} aria-controls={shareOpen ? "share-box" : undefined}>
                <Icon name="link" /></button>
            </Tooltip>
          ) : null}
          {shareOpen && projectId ? <ShareBox data={data} now={now} onMake={makeLink} onRevoke={revokeLink}
            onClose={() => { setShareOpen(false); window.document.getElementById("share-button")?.focus(); }} /> : null}
          <Tooltip label="Settings">
            <button type="button" className="tb top-button icon-only" onClick={() => setScreen({ name: "settings" })} aria-label="Settings">
              <Icon name="gear" /></button>
          </Tooltip>
        </>}
        <Tooltip label={theme === "light" ? "Switch to dark theme" : "Switch to light theme"}>
          <button type="button" className="tb top-button icon-only theme-switch" onClick={toggleTheme} aria-pressed={theme === "light"}
            aria-label={theme === "light" ? "Light theme. Switch to dark" : "Dark theme. Switch to light"}>
            <Icon name={theme === "light" ? "sun" : "moon"} /></button>
        </Tooltip>
        {!minimalTopbar ? (
          <span className={`render-split${rendering ? " is-rendering" : ""}`} style={renderBy?.color ? { "--who": renderBy.color } : undefined}>
            <Tooltip label={rendering ? `${renderStage?.label ?? `${renderPercent}%`}${renderBy ? ` for ${theAgent(renderBy.name)}` : ""}` : renderTip} shortcut="r" disabled={!scene || !visualScene || renderStarting}>
              <button type="button" className="tb top-render" onClick={() => (rendering ? setAgentView("session") : exportScene())} aria-keyshortcuts="r" disabled={!scene || !visualScene || renderStarting}
                aria-label={rendering ? `Render status: ${renderStage?.label ?? `${renderPercent}%`}. Show the renders.` : renderStarting ? "Starting render" : "Render"}>
                {renderStarting ? "Starting..." : rendering ? renderStage?.label : "Render"}
                {rendering && renderStage?.bar ? <span className="render-line" style={renderLineStyle} aria-hidden="true" /> : null}
              </button>
            </Tooltip>
            <Menu id="render-menu" label="" ariaLabel="Render options" listLabel="Render" title="Render options: final, draft, format, cancel"
              value={null} options={renderOptions} onPick={pickRender} disabled={!scene || !visualScene || renderStarting} className="render-more" />
          </span>
        ) : null}
      </span>
    </header>
  );

  const recoveryBar = showRecovery ? (
    <div className={`recovery-bar is-${connection.state}`} role="alert">
      <span className="recovery-text">{connection.text || (connection.state === "failed" ? "Local service stopped." : "Reconnecting to local service...")}</span>
      <button type="button" className="recovery-btn" disabled={restartingService} onClick={restartService}>
        {restartingService ? "Restarting..." : "Restart service"}
      </button>
    </div>
  ) : null;

  const stage = (
    <StagePane {...paneProps(1)} data={data} scene={visualScene ? scene : null} onChat={sendChat} onChatStop={stopChat}
      dragging={dragging} stagedMedia={stagedMedia} initialPrompt={initialPrompt} onInitialPromptConsumed={() => setInitialPrompt("")}
      onAttachFiles={dropFiles} onRemoveMedia={removeStagedMedia} onOpenMcpSettings={openMcpSettings} onChangeVideoSpec={changeVideoSpec}
      time={time} rev={stageRev} checkpoint={checkpoint?.turn ?? null} full={full} playing={playing} fps={fps} still={still} previewList={previewList}
      marks={reactions.marks} onUnmark={reactions.remove} onClearMarks={reactions.clear}
      overlays={overlays} findings={findings} selectedLayer={selectedLayer} onPin={(area, extra) => startNote(area, true, extra)} draft={draft}
      timeStore={timeStore} fontVersion={fontVersion} sound={{ state: soundState, mix: mix.state, error: mix.error, blocked: SOUND_BLOCKED }} onSoundOn={() => player.resume()} soundTime={player.time}
      onToggleOutlines={toggleBoxes} onSeek={(value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); }}
      need={need && !phone && need.allow && need.watch ? { ...need, onAllow: () => run("allow"), onDeny: () => run("deny"), onNote: () => startNote() } : null}
      onKey={run} onScene={showScene} phone={phone} onNow={() => { setCheckpoint(null); say("Showing now."); }}
      onZoomPane={() => { if (zoomed && pane === 1) setZoomed(false); else { setPane(1); setZoomed(true); } }} />
  );
  // The stop card's data and answers (the stop screen and the phone's stack).
  const stopCard = (round) => ({
    round, document: doc, projectId, note: stopNote(round.id), noteRef: stopNoteRef, busy: busy.stop,
    onNote: (note) => setStopNote(round.id, note), onPress: (press) => pressStop(round, press),
    shotNotes: shotNotes[noteKey(round.id)] ?? {}, onShotNote: (shot, note) => setShotNote(round.id, shot, note),
    noCalls: callNos[noteKey(round.id)] ?? [],
    trying: data ? openTryOf(data) : null, onTry: () => setScreen({ name: "try" }),
    onCallNo: (call, no) => setCallNos((value) => {
      const list = (value[noteKey(round.id)] ?? []).filter((entry) => entry !== call);
      return { ...value, [noteKey(round.id)]: no ? [...list, call] : list };
    }),
  });
  const recentLine = recentStop ? stopLines.find((row) => row.key === recentStop) ?? null : null;
  const saveSettings = async (change) => {
    try { await server.saveSettings(change); say("Saved."); return true; }
    catch (cause) { fail(cause); return false; }
  };
  // The log, checks and notes: a view of the agent pane on a wide screen (bare), a pane of its
  // own with its own tabs on the phone's stack.
  const inlineAsk = askInline
    ? { ...confirm.ask, onYes: () => { const { run: yes } = confirm; setConfirm(null); yes(); }, onNo: () => setConfirm(null) } : null;
  const logProps = {
    data, cursor: list === 4 ? cursors[4] : -1, expanded,
    onToggle: (id) => setExpanded((value) => (value.includes(id) ? value.filter((entry) => entry !== id) : [...value, id])),
    onTurn: (id) => { const index = turns.findIndex((row) => row.id === id); if (index >= 0) setCursors((value) => ({ ...value, 4: index })); selectTurn(id); },
    onReview: (id) => setScreen({ name: "turn", turn: id }), filter, onFilter: setFilter, filterOpen, checks, onCompose: () => startNote(),
    onForwardComment: forwardComment, onNote: noteAct, still, now, time,
    onSeek: (value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); },
  };
  const log = phone
    ? <LogPane {...paneProps(4)} {...logProps} tab={["log", "checks", "notes"].includes(logTab) ? logTab : "log"} onTab={setLogTab} composer={composer} />
    : <LogPane {...logProps} tab={logTab} onTab={setLogTab} composer={null} bare />;
  const session = (
    <SessionPane data={{ ...data, renders: (data.renders ?? []).filter((job) => job.projectId === projectId) }} still={still} now={now}
      sections={sections} onSections={setSections}
      cursor={list === 1 ? cursors[1] : -1} onAnswer={answer} onOpenApproval={(id) => setScreen({ name: "approval", id })} onIdeas={() => setScreen({ name: "inspire" })} onJudge={() => setJudgeLater(null)} onTry={() => setScreen({ name: "try" })} onMaterial={answerMaterial}
      onStop={(round, press) => (press === "approve" && round.kind !== "board" ? pressStop(round, "approve") : openStop(round, press === "redo" ? "redo" : null))}
      onReopen={reopenStop} onKeepAsking={keepAsking} onOpenProject={openProject}
      onCancelRender={cancelRender} onOpenRender={revealRenderFile} busy={busy} onShare={makeShare} onShares={() => setShareOpen(true)} share={share} onAddFiles={dropFiles} onExport={() => exportScene()} bare />
  );

  // Keep desktop Screening stage mounted (visually hidden via .dash-offstage) while secondary
  // screens are open so returning to the stage paints the decoded frame on frame 0 with zero black flash.
  const desktopStage = !phone ? (
    <main className={`panes screening${firstOpen ? " first-open" : ""}${stageEntering ? " stage-entering" : ""}${screen.name !== "main" ? " dash-offstage" : ""}${refFront ? ` ref-front${reading.kind === "sound" ? " ref-sound" : ""}` : showAgentPane && !(zoomed && pane !== 2) ? (wide ? " side" : " list-open") : ""}${stripOpen && visualScene ? " strip-open" : ""}${zoomed ? " zoomed" : ""}${showAgentPane && agentView === "seen" && enlarged && seenFiles.includes(enlarged) ? " seen-open" : ""}`} aria-label="Dashboard" inert={waiting || screen.name !== "main"} aria-hidden={screen.name !== "main" || undefined}
      style={{ "--stage-aspect": scene?.width && scene?.height ? scene.width / scene.height : 16 / 9 }}>
      {stage}
      {/* A reference being read stands beside the video, the two filling the frame's row; a click on the video brings it back alone. */}
      {refFront ? <ReferenceFrame reference={reading} live={data.inspire.live?.id === reading.id ? data.inspire.live : null} inspire={data.inspire} onAll={() => setScreen({ name: "inspire" })} /> : null}
      {refFront ? (
        <Tooltip label="Bring your video back to the front">
          <button type="button" className="ref-back" onClick={() => swapFront("main")} aria-label="Your video: bring it back to the front">
            <span className="ref-back-pill"><LineIcon name="back" />Your video</span>
          </button>
        </Tooltip>
      ) : null}
      {/* Chat, activity, checks, and session: suppressed in First-Open mode so there is only ONE prompt/chat surface. */}
      {showAgentPane ? (
        <PaneBoundary name="Chat">
          <AgentPane {...paneProps(2)} data={data} agent={askingAgent ?? agentShown} still={still} now={now} view={agentView} onView={setAgentView} needs={needs.length} follow={follow} checks={checks} onRun={run} onAnswer={answer} onUndo={undo} onError={(text) => say(text, true)} onNoteSent={noteSent} onSendChat={sendChat} onStopChat={stopChat} onMaterial={answerMaterial}
            onSeek={(t, targetSceneId) => { stopPlaying(); setView((current) => ({ sceneId: targetSceneId ?? current.sceneId, time: t })); }}
            onOpenLibrary={() => setScreen({ name: "library" })}
            onOpenAgentSettings={() => setScreen({ name: "settings" })}
            underStage stageNoteOpen={Boolean(draft && !phone)} noteLine={noteLine} views={{
              session, log, checks: log, notes: log,
              seen: <SeenPane data={data} cursor={cursors[3]} enlarged={enlarged} onEnlarge={setEnlarged} still={still} onSelect={pickSeen} bare />,
            }} />
        </PaneBoundary>
      ) : null}
      {noteField ?? <Voice data={data} agent={askingAgent ?? agentShown} now={now} scene={visualScene ? scene : null} time={time} still={still} chatOpen={historyShown && agentView === "chat"} busy={busy}
        onRun={run} onAnswer={answer} onMaterial={answerMaterial} onCancelRender={() => cancelRender()} onStopRecording={stopRecording} onError={(text) => say(text, true)} ask={inlineAsk} onShare={() => setShareOpen(true)} onOpenAgentSettings={() => setScreen({ name: "settings" })} />}
      <PaneBoundary name="Timeline">
        <TimelinePane {...paneProps(3)} data={data} scene={visualScene ? scene : null} time={time} cursor={list === 5 ? cursors[5] : -1} selectedLayer={selectedLayer}
          onSeek={(value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); }} onSelectLayer={selectLayer} onTurn={selectTurn} viewTurn={checkpoint?.turn ?? null}
          playing={playing} timeStore={timeStore} point={pointedRange ? point : null} onPoint={pointAt} still={still} now={now}
          needAgent={need?.watch && need.key === "allow" ? need.agentId ?? null : undefined} previewList={previewList} rev={stageRev}
          strip={!stripOpen} follow={follow} />
      </PaneBoundary>
    </main>
  ) : null;

  let secondaryBody = null;
  if (phone && screen.name === "main") {
    secondaryBody = (
      <main className="phone-stack" aria-label="Dashboard" inert={waiting}>
        {waitingStop ? <StopCard key={waitingStop.id} {...stopCard(waitingStop)} compact />
          : recentLine ? <StopDone row={recentLine} onReopen={reopenStop} onKeepAsking={keepAsking} onDismiss={() => setRecentStop(null)} /> : null}
        {otherStops(data).map((entry) => <StopElsewhere key={`${entry.projectId}/${entry.round.id}`} entry={entry} onOpen={openProject} />)}
        {pending.map((approval) => (
          <ApprovalCard key={approval.id} approval={approval} compact busy={busy.approval} now={now} note={approvalNotes[approval.id] ?? ""}
            onNote={(text) => setApprovalNotes((value) => ({ ...value, [approval.id]: text }))} onAnswer={answer} />
        ))}
        {stage}
        {/* Under the stage, so the video stays on the first screen; none for a video started
            without a brief, which gets none. */}
        {brief.startedWithout ? null : <BriefCard rows={brief} open={sections.brief} onToggle={() => setSections((value) => ({ ...value, brief: !value.brief }))} />}
        {stopLines.length ? <StopsCard rows={stopLines} open={sections.stops} onToggle={() => setSections((value) => ({ ...value, stops: !value.stops }))}
          onReopen={reopenStop} onKeepAsking={keepAsking} /> : null}
        {log}
      </main>
    );
  } else if (screen.name !== "main") {
    const back = () => setScreen({ name: "main" });
    const screens = {
      projects: () => <ProjectsScreen data={data} cursor={cursors.projects} onCursor={(index) => setCursors((value) => ({ ...value, projects: index }))} onOpen={openProject}
        onNewVideo={startNewVideo} onDuplicate={(id) => projectAction("duplicate", id)} onArchive={archive} onRestore={restore} onBack={back} visibleRef={visibleProjectsRef} busy={busy.project} />,
      settings: () => <SettingsScreen data={data} now={now} notificationState={notificationState} phone={phone} openExternalMcp={Boolean(screen.externalMcp)} onScreen={(name) => setScreen({ name })}
        onAskNotifications={async () => setNotificationState(await askForNotifications())}
        onSave={saveSettings} stops={<StopSettings settings={data.settings} onSave={saveSettings} />}
        onClearCache={async () => { try { const value = await server.clearCache(); say("Frame cache cleared."); return value; } catch (cause) { fail(cause); return null; } }}
        onClearRenderCache={async () => { try { const value = await server.clearRenderCache(); say(value.inUse ? `Render cache cleared; ${value.inUse} in use now stayed.` : "Render cache cleared."); return value; } catch (cause) { fail(cause); return null; } }} />,
      turn: () => <TurnScreen data={data} turnId={screen.turn} time={time} onUndo={undo} />,
      variants: () => <VariantsScreen data={data} choices={choices} time={time} cursor={cursors.variants} onCursor={(index) => setCursors((value) => ({ ...value, variants: index }))}
        onPick={pickVariant} rejecting={rejecting} onReject={rejectVariants} />,
      approval: () => <ApprovalScreen approval={data.approvals.find((entry) => entry.id === screen.id)} now={now} busy={busy.approval} onAnswer={answer}
        note={approvalNotes[screen.id] ?? ""} onNote={(text) => setApprovalNotes((value) => ({ ...value, [screen.id]: text }))} noteRef={approvalNoteRef} />,
      stop: () => <StopScreen id={screen.id} row={stopLines.find((row) => row.key === screen.id) ?? null} onReopen={reopenStop} onKeepAsking={keepAsking}
        {...(waitingStop?.id === screen.id ? { ...stopCard(waitingStop), focusNote: Boolean(screen.mode) } : { round: null, projectId })} />,
      // Enter on an agent: back to the stage, at the place its newest call is about, with follow on.
      crew: () => <CrewScreen data={data} now={now} hold={Boolean(data.hold?.on)} still={still} onHold={() => toggleHold()} onBack={back} onHelp={() => setScreen({ name: "help" })}
        onInspire={() => setScreen({ name: "inspire" })} onConfirm={setConfirm} say={say} fail={fail} onWatch={(agent) => {
        const target = data.live?.latest?.[agent.id]?.target;
        const shown = target?.sceneId ? doc?.scenes.find((entry) => entry.id === target.sceneId) : null;
        if (shown) { stopPlaying(); setView({ sceneId: shown.id, time: Math.max(0, Math.min(Number(shown.duration) || 0, target.time ?? target.range?.[0] ?? 0)) }); }
        // Asked to watch: its project now (turning follow on alone waits for the agent's next call).
        else if (data.current && data.current !== data.projectId) load(data.current);
        setFollow(true);
        say(shown ? `Follow agent on, showing where ${theAgent(agent.name)} works.` : "Follow agent on.");
        focusPane(1);
      }} />,
      board: () => <BoardScreen projectId={projectId} document={doc} revision={revision} />,
      try: () => <TryScreen projectId={projectId} tries={data.agent?.tries ?? null} shots={doc?.board?.shots ?? []} onBack={back}
        onAnswer={(round, pick, note = "") => server.act("notes", { action: "try", project: projectId, round: round.id, pick, ...(note ? { note } : {}) }).then((reply) => { if (reply.isError) say(reply.text, true); else leftForAgent(); }, fail)} />,
      library: () => <LibraryScreen document={doc} projectId={projectId} shots={doc?.board?.shots ?? []} onStartWithPrompt={startWithPrompt}
        onSend={async (text) => { try { await sendNote(text); say("Sent to the agent."); } catch (cause) { fail(cause); throw cause; } }} />,
      inspire: () => <InspireScreen data={data} projectId={projectId} now={now} onBack={back} say={say} keysRef={inspireKeys} still={still} />,
      brief: () => <BriefScreen data={data} brief={brief} document={doc} onNote={() => startNote()} onAddFiles={dropFiles} onReopen={reopenStop} onKeepAsking={keepAsking}
        onCancelRender={cancelRender} onOpenRender={revealRenderFile} busy={busy} />,
      help: () => <HelpScreen />,
      transcript: () => <TranscriptScreen data={data} />,
    };
    secondaryBody = (
      <main className={`screen-wrap is-${screen.name}`} style={{ minHeight: 0, overflow: "auto" }} inert={waiting}>
        <PaneBoundary name={screen.name} key={screen.name}>{(screens[screen.name] ?? screens.help)()}</PaneBoundary>
      </main>
    );
  }

  return (
    <div className={`dash${phone ? " phone" : ""}${showRecovery ? " has-recovery" : ""}`} data-project={projectId ?? undefined}
      onDragEnter={(event) => {
        if (!event.dataTransfer?.types?.includes("Files")) return;
        event.preventDefault();
        dragDepthRef.current += 1;
        setDragging(true);
      }}
      onDragOver={(event) => {
        if (!event.dataTransfer?.types?.includes("Files")) return;
        event.preventDefault();
      }}
      onDragLeave={(event) => {
        if (!event.dataTransfer?.types?.includes("Files")) return;
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) setDragging(false);
      }}
      onDrop={(event) => {
        dragDepthRef.current = 0;
        setDragging(false);
        if (!event.dataTransfer?.files?.length) return;
        event.preventDefault();
        dropFiles([...event.dataTransfer.files]);
      }}>
      {topline}
      {recoveryBar}
      {desktopStage}
      {secondaryBody}
      {/* A page beside the stage keeps the cut and the agent's line in view, at its foot. */}
      {hasPageFoot ? <PageFoot data={data} agent={askingAgent ?? agentShown} now={now} scene={scene} time={time} onStage={() => focusPane(1)} /> : null}
      {judgeShown ? <JudgeBox key={judge.id} projectId={projectId} judge={judge}
        onPick={(pair, pick) => {
          if (judge.pairs.filter((entry) => !entry.pick && entry.n !== pair).length === 0) setJudgeReview(judge.id);
          server.act("notes", { action: "judge", project: projectId, round: judge.id, pair, pick }).then((reply) => { if (reply.isError) say(reply.text, true); }, fail);
        }}
        onLater={() => { setJudgeLater(judge.id); setJudgeReview(null); }} /> : null}
      {picksShown ? <PickBox picks={picks}
        onPick={(pairId, pick, words, note) => {
          setPicksDone((value) => [...value, pairId]);
          server.act("notes", { action: "judge", pair_id: pairId, pick, words, ...(note ? { note } : {}) }).then((reply) => { if (reply.isError) { setPicksDone((value) => value.filter((id) => id !== pairId)); say(reply.text, true); } }, fail);
        }}
        onLater={() => setPicksLater(picks.queued)} /> : null}
      {confirm && !inlineAsk ? <ConfirmBox text={confirm.text} yes={confirm.yes} onYes={() => { const { run: yes } = confirm; setConfirm(null); yes(); }} onNo={() => setConfirm(null)} /> : null}
      {commandOpen ? <CommandLine onRun={runCommand} onClose={() => setCommandOpen(false)} inert={waiting} items={commandItems} /> : null}
      {phone ? <StatusLine data={data} scene={scene} time={time} playing={playing} timeStore={timeStore} checks={checks} onChecks={showChecks} connection={connection} still={still} now={now} inert={waiting} /> : (
        // The bottom line: what the top line and the line under the frame do not say (tokens,
        // checks, the connection). Mouse first: no row of keys; the help screen lists them.
        <div className="bottomline">
          <StatusLine data={data} scene={scene} time={time} playing={playing} timeStore={timeStore} checks={checks} onChecks={showChecks} connection={connection} still={still} now={now} inert={waiting} compact />
        </div>
      )}
      <PresenceAnnouncer live={data.live} />
      <div className="sr-only" aria-live="polite" aria-atomic="true">{polite}</div>
      <div className="sr-only" role="alert" aria-live="assertive" aria-atomic="true">{alert}</div>
      {dragging ? <div className="drop-target" aria-hidden="true">{firstOpen ? "Drop clips, audio, images, or 3D models to attach" : "Drop to add to the media library"}</div> : null}
    </div>
  );
}

/** Isolates secondary pane or screen errors so the video stage keeps running. */
export class PaneBoundary extends React.Component {
  state = { error: null };
  static getDerivedStateFromError(error) { return { error }; }
  componentDidCatch(error, info) {
    this.props.onError?.(error, info);
    globalThis.console?.error?.(`[kino:${this.props.name || "pane"}]`, error, info?.componentStack ?? "");
  }
  render() {
    if (!this.state.error) return this.props.children;
    return (
      <section className="pane pane-error" role="alert">
        <div className="pane-body">
          <p className="err">{this.props.name ? `${this.props.name} stopped: ` : "Panel stopped: "}{this.state.error.message || "unknown error"}.</p>
          <p><button type="button" className="tb tb-box" onClick={() => this.setState({ error: null })}>try again</button></p>
        </div>
      </section>
    );
  }
}

/** Shows what went wrong instead of a blank window, with a reload button. */
export class DashboardBoundary extends React.Component {
  state = { error: null };
  static getDerivedStateFromError(error) { return { error }; }
  componentDidCatch(error, info) {
    this.props.onError?.(error, info);
    globalThis.console?.error?.("[kino:dashboard]", error, info?.componentStack ?? "");
  }
  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="dash"><main className="screen">
        <p><strong>kino</strong></p>
        <p role="alert" className="err">The dashboard stopped: {this.state.error.message || "unknown error"}. Your projects are saved.</p>
        <p><button type="button" className="tb tb-box" onClick={() => location.reload()}>reload</button></p>
      </main></div>
    );
  }
}

export default Dashboard;
