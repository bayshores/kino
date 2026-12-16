// The dashboard (plan §5): what the agent is doing and making, live. It subscribes to
// dashboardSession.js for snapshot/stream sync, load tickets, busy guards, and server actions.
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import "./dashboard.css";
import "./panes.css";
import "./timeline.css";
import "./stage.css";
import "./page.css";
import "./tooltip.css";
import { Tooltip } from "./tooltip.jsx";
import { useDocumentHidden } from "./useDocumentHidden.js";
import { dimensionsForFormat } from "../../engine/blocks/formats.js";
import { briefRows, keyTarget, needKey, needsShift, needsYouRows, pendingApprovals, pointRange, seenImages, stopRows, turnChips, turnRows, variantChoices, videoLayers, waitingStopOf } from "./state.js";
import { otherTheme, showTheme, startTheme, switchTheme } from "./theme.js";
import { BootScreen } from "./bootScreen.jsx";
import { PageFoot, Voice } from "./voice.jsx";
import { clock } from "./format.js";
import { StatusLine } from "./panes.jsx";
import { SessionPane, useSections } from "./sessionPane.jsx";
import { StagePane } from "./stagePane.jsx";
import { lookMoment, SeenPane } from "./seenPane.jsx";
import { LogPane } from "./logPane.jsx";
import { TimelinePane } from "./timelinePane.jsx";
import { Icon as LineIcon } from "./controls.jsx";
import { usePreviewList } from "./previewCache.jsx";
import { AgentPane } from "./agentPane.jsx";
import { agentOfCalls, canWake, firstOpenMode, hasVisualScene, needWords, shownAgent, wakeFor } from "./agentView.js";
import { theAgent } from "./agentLabels.js";
import { PresenceAnnouncer } from "./presence.jsx";
import { CommandLine, ConfirmBox } from "./screens.jsx";
import { followAtStart } from "./follow.js";
import { ReferenceFrame } from "./inspireLive.jsx";
import { JudgeBox } from "./judge.jsx";
import { PickBox } from "./picks.jsx";
import { needsBar } from "./needsBar.js";
import { externalMcpSession } from "./studioState.js";
import { historyKeptOpen, keepOutlines, PHONE_QUERY, readDraft, readOutlines, saveDraft, STILL_QUERY, timelineKeptOpen, useCoarseNow, useDashboardData, useMedia, WIDE_QUERY } from "./useDashboardData.js";
import { SOUND_BLOCKED, useStagePlayback } from "./useStagePlayback.js";
import { useBackgroundChecks, useDashboardNotifications, useFollowAgent, useFrameGlide, useProjectFonts, useStageEnter } from "./useDashboardWatchers.js";
import { useStopFlow } from "./useStopFlow.js";
import { useChatAndMedia } from "./useChatAndMedia.js";
import { useDashboardKeys } from "./useDashboardKeys.js";
import { PROJECT_SCOPED_SCREENS } from "./dashboardCommands.js";
import { RecoveryBar, Topbar } from "./Topbar.jsx";
import { useAppUpdates } from "./updateState.js";
import { DashboardBoundary, FallbackMessageBox, PaneBoundary, PhoneMainStack, PhoneNoteComposer, SecondaryScreen, StageNoteField } from "./DashboardScreens.jsx";

export { PaneBoundary, DashboardBoundary };

export function Dashboard() {
  const { session, data, setData, error, connection, busy, restartingService, load, followed } = useDashboardData();
  const appUpdates = useAppUpdates();
  const phone = useMedia(PHONE_QUERY);
  const wide = useMedia(WIDE_QUERY);
  const still = useMedia(STILL_QUERY);
  const hidden = useDocumentHidden();
  const [unread, setUnread] = useState(null);
  const now = useCoarseNow(data, unread);

  const [screen, setScreen] = useState({ name: "main" });
  const [theme, setTheme] = useState(() => startTheme());
  useLayoutEffect(() => { showTheme(theme); }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const toggleTheme = (event) => {
    const current = document.documentElement.dataset.theme === "light" ? "light" : document.documentElement.dataset.theme === "dark" ? "dark" : theme;
    const next = otherTheme(current);
    const box = event?.currentTarget?.getBoundingClientRect?.();
    switchTheme(next, { origin: box ? { x: box.left + box.width / 2, y: box.top + box.height / 2 } : null, still });
    setTheme(next);
  };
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
  const [judgeLater, setJudgeLater] = useState(null);
  const [judgeReview, setJudgeReview] = useState(null);
  const [picksLater, setPicksLater] = useState(null);
  const [picksDone, setPicksDone] = useState([]);
  const [pane, setPane] = useState(1);
  const [zoomed, setZoomed] = useState(false);
  const [cursors, setCursors] = useState({ 1: 0, 3: 0, 4: 0, 5: 0, projects: 0, variants: 0 });
  const [agentView, setAgentViewOnly] = useState("chat");
  const [listOpen, setListOpenOnly] = useState(() => wide && historyKeptOpen());
  const [stripOpen, setStripOpenOnly] = useState(timelineKeptOpen);
  const { setListOpen, setStripOpen, wideNow } = useFrameGlide({ still, wide, listOpen, stripOpen, setListOpenOnly, setStripOpenOnly });
  const setAgentView = useCallback((value) => { setAgentViewOnly(value); setListOpen(true); }, [setListOpen]);

  // Which list j and k move in now (1 session needs, 3 seen strip, 4 log/notes, 5 timeline layers).
  const list = pane === 3 ? 5 : pane === 4 ? 4 : pane === 2 ? ({ session: 1, seen: 3, log: 4, notes: 4 }[agentView] ?? null) : null;
  const [expanded, setExpanded] = useState([]);
  const [filter, setFilter] = useState("");
  const [filterOpen, setFilterOpen] = useState(false);
  const [view, setView] = useState({ sceneId: null, time: 0 });
  const [full, setFull] = useState(false);
  const [follow, setFollow] = useState(() => followAtStart(globalThis.location?.search));
  const [checkpoint, setCheckpoint] = useState(null);
  const [overlays, setOverlays] = useState(() => ({ safe: false, grid: false, ...readOutlines() }));
  useEffect(() => { keepOutlines(overlays); }, [overlays.findings, overlays.marks]);
  const [selectedLayer, setSelectedLayer] = useState(null);
  const [point, setPoint] = useState(null);
  const [draft, setDraft] = useState(null);
  const [messageText, setMessageText] = useState("");
  const [message, setMessage] = useState(null);
  const [polite, setPolite] = useState("");
  const [alert, setAlert] = useState("");
  const [shareOpen, setShareOpen] = useState(false);
  const [enlarged, setEnlarged] = useState(null);
  const [sections, setSections] = useSections();
  const [rejecting, setRejecting] = useState(false);
  const [initialPrompt, setInitialPrompt] = useState("");
  const [stageEdition, setStageEdition] = useState(null);
  const [reconnectingLong, setReconnectingLong] = useState(false);

  const handleStageEditionChange = useCallback((edition) => {
    setStageEdition(edition ?? null);
  }, []);

  const cycleStageEdition = useCallback(() => {
    if (data?.settings?.appearance?.stageMode === "plain") {
      setScreen({ name: "settings", section: "appearance" });
      return;
    }
    window.dispatchEvent(new CustomEvent("kino:stage-edition-cycle"));
  }, [data?.settings?.appearance?.stageMode]);

  const secretStageEdition = useCallback(() => {
    window.dispatchEvent(new CustomEvent("kino:stage-edition-secret"));
  }, []);

  const unlockStage = useCallback((eggId) => {
    if (!eggId) return;
    const current = Array.isArray(data?.settings?.appearance?.unlockedStages)
      ? data.settings.appearance.unlockedStages
      : [];
    if (current.includes(eggId)) return;
    session.actions.saveSettings({ appearance: { unlockedStages: [...current, eggId] } }).catch(() => {});
  }, [data?.settings?.appearance?.unlockedStages, session]);
  const visibleProjectsRef = useRef(null);
  const [notificationState, setNotificationState] = useState(() => (typeof Notification === "undefined" ? "unsupported" : Notification.permission));
  const noteRef = useRef(null);
  const inspireKeys = useRef(null);

  const projectId = data?.projectId ?? null;
  const doc = data?.record?.document ?? null;
  const scene = doc ? doc.scenes.find((entry) => entry.id === view.sceneId) ?? doc.scenes[0] : null;
  const fps = data?.settings?.exports?.fps ?? 30;
  const duration = Number(scene?.duration) || 0;
  const time = Math.min(view.time, duration);
  const revision = data?.record?.revision;
  const visualScene = Boolean(data) && hasVisualScene(data);
  const firstOpen = Boolean(data) && firstOpenMode(data);
  const projectName = data?.record?.document?.name ?? data?.projects.find((entry) => entry.id === projectId)?.name;

  const pending = useMemo(() => (data ? pendingApprovals(data) : []), [data]);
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

  const focusPane = useCallback((number) => {
    if (number === 2) setListOpen(true);
    setPane(number);
    setScreen({ name: "main" });
    requestAnimationFrame(() => window.document.querySelector(`[data-pane="${number}"]`)?.focus());
  }, [setListOpen]);

  const showChecks = useCallback(() => {
    setAgentView("checks");
    focusPane(phone ? 4 : 2);
  }, [setAgentView, focusPane, phone]);

  // Playback clock, sound mix, media keys, and reaction marks.
  const { playing, player, timeStore, soundState, mix, reactions, startPlaying, stopPlaying, showScene, resetPlayback } = useStagePlayback({
    projectId, doc, scene, duration, time, fps, revision, checkpoint,
    savedMarks: data?.agent?.marks, hidden, screenName: screen.name, setView, onError: (text) => say(text, true),
  });

  // Reactive watchers: fonts, checks, follow-the-agent, notifications, stage entrance.
  const fontVersion = useProjectFonts(doc);
  const [checks, setChecks] = useBackgroundChecks({ session, projectId, revision, visualScene, hidden });
  const { front, reading, swapFront } = useFollowAgent({
    data, doc, scene, follow, checkpoint, playing, screenName: screen.name, still, load, followed, setScreen, setView,
  });
  const { recentStop, setRecentStop, movedNeed, focusStop } = useDashboardNotifications({
    data, projectName, pending, brief, waitingStop, phone, screenName: screen.name,
    focusPane, load, say, setPolite, setAlert, setSections, setScreen,
  });
  const stageEntering = useStageEnter({ firstOpen, still, wideNow, setListOpenOnly });

  // Disconnect recovery banner and project-scoped screen guard.
  useEffect(() => {
    if (connection.state !== "reconnecting") { setReconnectingLong(false); return undefined; }
    const timer = setTimeout(() => setReconnectingLong(true), 3000);
    return () => clearTimeout(timer);
  }, [connection.state]);

  const restartService = useCallback(async () => {
    try { await session.restartService(); } catch (cause) { fail(cause); }
  }, [session, fail]);

  useEffect(() => {
    if (data && !projectId && PROJECT_SCOPED_SCREENS.has(screen.name)) setScreen({ name: "main" });
  }, [data, projectId, screen.name]);

  // Per-project resets and draft persistence.
  useEffect(() => {
    resetPlayback();
    setView({ sceneId: null, time: 0 });
    setCheckpoint(null);
    setSelectedLayer(null);
    setPoint(null);
    setChecks(null);
    setExpanded([]);
    setDraft(projectId ? readDraft(projectId) : null);
    setRecentStop(null);
  }, [projectId, resetPlayback, setChecks, setRecentStop]);
  useEffect(() => { if (projectId) saveDraft(projectId, draft); }, [projectId, draft]);

  // ---- list cursor synchronization -------------------------------------------------------------
  const pickSeen = (index, moment) => {
    setCursors((value) => ({ ...value, 3: index }));
    const target = moment?.sceneId ? doc?.scenes?.find((entry) => entry.id === moment.sceneId) : null;
    if (!target) return;
    stopPlaying();
    setView({ sceneId: target.id, time: Math.max(0, Math.min(Number(target.duration) || 0, moment.time)) });
  };
  const stepSeen = (step) => {
    const images = data ? seenImages(data) : [];
    if (!images.length) return;
    const from = Math.max(0, Math.min(images.length - 1, cursors[3] ?? 0));
    const index = Math.max(0, Math.min(images.length - 1, from + step));
    if (index !== cursors[3]) pickSeen(index, lookMoment(images[index].call, doc, data.agent?.codes ?? {}));
  };

  const seenFiles = data ? seenImages(data).map((image) => image.file) : [];
  const seenRef = useRef(seenFiles);
  useEffect(() => {
    const before = seenRef.current;
    seenRef.current = seenFiles;
    if (before[0] === seenFiles[0]) return;
    setCursors((value) => ({ ...value, 3: Math.max(0, list === 3 ? seenFiles.indexOf(before[value[3]]) : 0) }));
  }, [seenFiles[0]]); // eslint-disable-line react-hooks/exhaustive-deps

  const prevAgentView = useRef(agentView);
  useEffect(() => {
    const switchedToLog = agentView === "log" && prevAgentView.current !== "log";
    prevAgentView.current = agentView;
    if (agentView !== "log" || !turns.length) return;
    if (list === 4 && !switchedToLog) return;
    setCursors((value) => (value[4] === turns.length - 1 ? value : { ...value, 4: turns.length - 1 }));
  }, [list, agentView, turns.length]);

  const moveCursor = (key, length, step) => setCursors((value) => ({ ...value, [key]: Math.max(0, Math.min(Math.max(0, length - 1), (value[key] ?? 0) + step)) }));

  const needsRef = useRef(needs);
  useLayoutEffect(() => {
    const before = needsRef.current;
    needsRef.current = needs;
    const onCursor = list === 1 && screen.name === "main";
    const shift = needsShift(before, needs, onCursor ? cursors[1] : null);
    if (shift.moved) movedNeed.current = shift.moved;
    if (onCursor && shift.cursor !== cursors[1]) setCursors((value) => ({ ...value, 1: shift.cursor }));
  }, [needs.map(needKey).join("\n")]); // eslint-disable-line react-hooks/exhaustive-deps

  // ---- notes, agent wakeup, chat/media, stops/approvals ----------------------------------------
  const sendNote = useCallback((text, extra = {}) => session.actions.sendNote(projectId, text, extra), [session, projectId]);

  const leftForAgent = useCallback(() => setUnread({ project: projectId, at: Date.now() }), [projectId]);
  useEffect(() => {
    if (!unread) return;
    const what = unread.project === projectId ? wakeFor(data, unread.at, now) : "drop";
    if (what === "wait") return;
    setUnread(null);
    if (what === "wake") session.actions.continueAgent(projectId).catch(() => {});
  }, [session, unread, data, now, projectId]);

  const { stagedMedia, dragging, dragHandlers, sendChat, stopChat, changeVideoSpec, removeStagedMedia, dropFiles } = useChatAndMedia({
    session, data, setData, projectId, scene, follow, setFollow, load, setScreen, sendNote, say, fail,
  });

  const stops = useStopFlow({
    session, projectId, doc, data, busy, setScreen, setConfirm, say, fail, leftForAgent, focusStop,
  });

  const openProject = useCallback((id, { made = false } = {}) => {
    if (!made && !data?.projects.some((entry) => entry.id === id)) { say(`There is no project "${id}".`, true); return; }
    const away = id !== data.current && follow;
    if (away) setFollow(false);
    if (!made) say(away ? `Opened ${id}. Follow agent is off because the agent works in ${data.current ?? "no project"}; f turns it back on.` : `Opened ${id}.`);
    load(id);
    setScreen({ name: "main" });
  }, [data, follow, load, say]);

  const startNewVideo = useCallback(async () => {
    if (!(data?.projects?.length)) { setScreen({ name: "main" }); return; }
    const saved = data?.settings?.exports ?? {};
    const dims = dimensionsForFormat(saved.aspect ?? "16:9", saved.resolution ?? "1080p");
    try {
      const res = await session.actions.createProject({ width: dims.width, height: dims.height, fps: saved.fps ?? 30 });
      if (res.skipped) return;
      const reply = res.value;
      if (reply.isError || !reply.data?.project) throw new Error(reply.data?.reason ?? reply.text ?? "kino could not make a project.");
      openProject(reply.data.project, { made: true });
    } catch (cause) { fail(cause); }
  }, [session, data?.projects?.length, data?.settings?.exports, openProject, fail]);

  const startNote = useCallback((area = null, focus = true, extra = {}) => {
    if (!scene) { say("Open a project first.", true); return; }
    const at = stopPlaying() ?? time;
    const layer = extra.layer !== undefined ? extra.layer : area ? null : selectedLayer ?? null;
    // A note started while a time range is pointed at is about that range.
    const held = point && point.sceneId === scene.id ? pointRange(point) : null;
    setDraft((value) => ({ text: value?.text ?? "", urgent: false, layer, sceneId: scene.id, time: Math.round(at * 100) / 100, area, point: extra.point ?? null, range: extra.range ?? held, onStage: !phone }));
    if (phone) { setAgentView("notes"); setPane(4); }
    setScreen({ name: "main" });
    if (focus) requestAnimationFrame(() => noteRef.current?.focus());
  }, [scene, selectedLayer, time, point, say, stopPlaying, phone, setAgentView]);

  const noteAct = useCallback(async (payload, words) => {
    try {
      await session.actions.noteAct(projectId, payload);
      if (payload.action !== "resolve") leftForAgent();
      if (words) say(words);
    } catch (cause) { fail(cause); }
  }, [session, projectId, say, fail, leftForAgent]);

  const noteSent = useCallback((note) => {
    const id = note?.id ?? "Note";
    leftForAgent();
    say(canWake(data) ? `${id} sent. Starting your agent.` : `${id} queued: the agent gets it with its next call.`);
  }, [data, say, leftForAgent]);

  const submitDraft = useCallback(async (urgent = false) => {
    if (!draft?.text.trim()) { say("A note needs text.", true); return; }
    try {
      const res = await session.actions.sendNoteGuarded(projectId, draft.text.trim(), {
        t: draft.time, scene: draft.sceneId, ...(draft.area ? { area: draft.area } : {}), ...(draft.range ? { range: draft.range } : {}), ...(draft.layer ? { layer: draft.layer } : {}), ...(urgent || draft.urgent ? { urgent: true } : {}),
      });
      if (res.skipped) return;
      setDraft(null);
      noteSent(res.value);
    } catch (cause) { fail(cause); }
  }, [session, projectId, draft, noteSent, fail, say]);

  const sendMessage = useCallback(async (urgent = false) => {
    const text = messageText.trim();
    if (!text) { say("A note needs text.", true); return; }
    try {
      const res = await session.actions.sendNoteGuarded(projectId, text, urgent ? { urgent: true } : {});
      if (res.skipped) return;
      setMessageText("");
      noteSent(res.value);
    } catch (cause) { fail(cause); }
  }, [session, projectId, messageText, noteSent, fail, say]);

  // ---- undo, hold, renders, shares, pointing, variants, projects -------------------------------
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
      ask: {
        text: later.length ? `Undo ${affected[0].id} and ${later.length} later ${later.length === 1 ? "turn" : "turns"}?` : "Undo this turn?",
        yes: "Undo", no: "Keep", facts: [`Back to rev ${before}`, "The agent is told"], from: data.record?.revision ?? null, to: before,
      },
      async run() {
        try {
          const result = await session.actions.undoTurn(projectId, turnId);
          const done = result.reverted.map((entry) => entry.turn).join(", ");
          if (result.failed) say(`${done ? `Reverted ${done}. ` : ""}${result.failed.turn} could not be reverted: ${result.failed.reason}`, true);
          else say(`Reverted ${done}, now rev ${result.reverted.at(-1)?.rev}. The agent is told in its next answer.`);
          setCheckpoint(null);
        } catch (cause) { fail(cause); }
      },
    });
  }, [session, data, projectId, say, fail]);

  const toggleHold = useCallback(async (on = !data?.hold?.on, note = "") => {
    try {
      const res = await session.actions.setHold(on, note);
      if (res.skipped) return;
      const { hold } = res.value;
      say(hold.on ? "HOLD on: agent writes are paused. The agent is told when it tries to write. H releases it." : "Hold released: agent writes work again. The agent is told.");
    } catch (cause) { fail(cause); }
  }, [session, data?.hold?.on, say, fail]);

  const stopRecording = useCallback(async () => {
    try {
      const res = await session.actions.stopRecording();
      if (res.skipped) return;
      const { stopped } = res.value;
      say(stopped ? `Recording stopped: ${Math.round(stopped.seconds)} s kept. The agent is told.` : "Nothing was recording.");
    } catch (cause) { fail(cause); }
  }, [session, say, fail]);

  const exportScene = useCallback(async (options = {}) => {
    if (!projectId || !scene) { say("Open a project first.", true); return; }
    try {
      const res = await session.actions.startRender({ projectId, sceneId: scene.id, quality: options.quality ?? "final", format: options.format });
      if (res.skipped) return;
      const reply = res.value;
      say(reply.isError && reply.data?.reason ? [reply.data.reason, reply.data.next].filter(Boolean).join(" ") : reply.text.split("\n")[0].replace(/\s+render \{.*$/, ""), reply.isError);
      const job = reply.isError ? null : /^(R\d+)\b/.exec(reply.text ?? "")?.[1];
      if (job) setMessage((value) => (value ? { ...value, render: job } : value));
    } catch (cause) { fail(cause); }
  }, [session, projectId, scene, say, fail]);

  useEffect(() => {
    if (!message?.render) return;
    const job = (data?.renders ?? []).find((entry) => entry.id === message.render);
    if (job && ["done", "canceled", "failed", "error", "gone"].includes(job.status)) setMessage(null);
  }, [data?.renders, message]);

  const cancelRender = useCallback(async (jobId) => {
    const running = (data?.renders ?? []).filter((job) => !["done", "canceled", "gone", "error", "failed"].includes(job.status));
    const id = jobId ?? running.at(-1)?.id;
    if (!id) { say("No render is running.", true); return; }
    try {
      const res = await session.actions.cancelRender(id);
      if (res.skipped) return;
      say(res.value.text, res.value.isError);
    } catch (cause) { fail(cause); }
  }, [session, data?.renders, say, fail]);

  const revealRenderFile = useCallback(async (jobId) => {
    try {
      const reply = await session.actions.openRender(jobId);
      if (reply && reply.ok === false) throw new Error(reply.error || "Could not open the render file.");
    } catch (cause) { fail(cause); }
  }, [session, fail]);

  const makeLink = useCallback(async (role, label) => {
    try {
      const res = await session.actions.createShareLink(projectId, role, label);
      if (res.skipped) return null;
      const reply = res.value;
      if (reply.isError) { say(reply.text, true); return null; }
      say(`${role === "view" ? "View" : role === "comment" ? "Comment" : "Edit"} link made. Anyone with it can open the viewer${role === "view" ? "" : " and comment"}.`);
      return { url: reply.data.url, role: reply.data.role ?? role };
    } catch (cause) { fail(cause); return null; }
  }, [session, projectId, say, fail]);

  const revokeLink = useCallback((link, reload) => setConfirm({
    text: `Revoke the ${link.role} link${link.label ? ` "${link.label}"` : ""}? It stops working at once, and anyone viewing with it is shown that the link no longer works.`,
    yes: "revoke",
    async run() {
      try { await session.actions.revokeShare(projectId, link.id); say("Link revoked."); reload(); } catch (cause) { fail(cause); }
    },
  }), [session, projectId, say, fail]);

  const restore = useCallback(async (id) => {
    try {
      const res = await session.actions.restoreProject(id);
      if (res.skipped) return;
      say(`${id} restored from Trash.`);
      load();
    } catch (cause) { fail(cause); }
  }, [session, load, say, fail]);

  const selectTurn = useCallback((turnId) => {
    const index = chips.findIndex((chip) => chip.id === turnId);
    if (index < 0) return;
    const rev = [...chips.slice(0, index + 1)].reverse().find((chip) => chip.rev)?.rev ?? null;
    if (!rev) { say(`${turnId} made no edits.`); return; }
    setCheckpoint({ turn: turnId, rev });
    stopPlaying();
    say(`Showing ${turnId}'s checkpoint (rev ${rev}). Esc returns to now.`);
    session.actions.turnReview(projectId, turnId).then((review) => {
      const sceneId = review.changes?.scenes?.[0];
      if (sceneId) setView((value) => ({ ...value, sceneId }));
    }).catch(() => {});
  }, [session, chips, projectId, say, stopPlaying]);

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
    showScene(doc.scenes[(index + step + doc.scenes.length) % doc.scenes.length].id);
  };

  const pointedRange = point && point.sceneId === scene?.id ? pointRange(point) : null;
  const selectLayer = useCallback((layerId) => {
    setSelectedLayer(layerId);
    if (!projectId || !scene) return;
    const range = point && point.sceneId === scene.id ? pointRange(point) : null;
    if (point && !range) setPoint(null);
    session.sendPoint({ project: projectId, sceneId: scene.id, layerIds: layerId ? [layerId] : [], range }, fail);
  }, [session, projectId, scene, point, fail]);
  const pointAt = useCallback((next) => {
    if (!projectId || !scene) return;
    const range = next ? pointRange(next) : null;
    setPoint(range ? { sceneId: scene.id, anchor: next.anchor, end: next.end } : null);
    const layerIds = selectedLayer && scene.layers.some((layer) => layer.id === selectedLayer) ? [selectedLayer] : [];
    session.sendPoint({ project: projectId, sceneId: scene.id, layerIds, range }, fail);
    if (!range) say("The time range is let go.");
  }, [session, projectId, scene, selectedLayer, fail, say]);
  useEffect(() => {
    if (session.isPointingBusy()) return;
    const held = data?.pointing?.range;
    setPoint((current) => {
      const mine = current ? pointRange(current) : null;
      if (!held) return mine ? null : current;
      if (mine && mine[0] === held[0] && mine[1] === held[1] && current.sceneId === data.pointing.sceneId) return current;
      return { sceneId: data.pointing.sceneId, anchor: held[0], end: held[1] };
    });
  }, [session, data?.pointing]); // eslint-disable-line react-hooks/exhaustive-deps

  const pickVariant = useCallback(async (index) => {
    const chosen = choices.scenes[index];
    if (!chosen) return;
    const name = chosen.variant?.label || chosen.name || chosen.id;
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
      const note = await sendNote(`None of the ${choices.scenes.length} variants work${reason.trim() ? `: ${reason.trim()}` : "."}`);
      setRejecting(false);
      say(`${note?.id ?? "Note"}: you rejected all variants. The agent gets it with its next call.`);
    } catch (cause) { fail(cause); }
  }, [choices, sendNote, say, fail]);

  const projectAction = useCallback(async (action, id) => {
    try {
      const res = await session.actions.projectAction(action, id);
      if (res.skipped) return;
      const reply = res.value;
      if (action === "archive" && !reply.isError) {
        say(reply.text, false, { undo: { label: "Undo", run: () => restore(id) } });
        load();
      } else {
        say(reply.text, reply.isError);
      }
    } catch (cause) { fail(cause); }
  }, [session, say, fail, restore, load]);

  const archive = (id) => setConfirm({ text: `Move ${id} to Trash? It can be restored from Trash on this screen.`, yes: "move to Trash", run: () => projectAction("archive", id) });

  const forwardComment = useCallback(async ({ comment, replies, scene: sceneName }) => {
    const where = [sceneName ? `on ${sceneName}` : null, comment.time != null ? `at ${clock(comment.time)}` : null].filter(Boolean).join(" ");
    const thread = [`${comment.author || "Guest"}: ${comment.text}`, ...replies.map((reply) => `${reply.author || "Guest"}: ${reply.text}`)].join("\n");
    try {
      const note = await sendNote(`A comment from a share link${where ? ` ${where}` : ""}:\n${thread}`.slice(0, 2000), {
        comment: comment.id, ...(comment.sceneId && sceneName ? { scene: comment.sceneId } : {}), ...(comment.time != null && sceneName ? { t: comment.time } : {}),
      });
      say(`${note?.id ?? "Note"}: sent ${comment.author || "Guest"}'s comment to the agent.`);
    } catch (cause) { fail(cause); }
  }, [sendNote, say, fail]);

  const toggleBoxes = () => setOverlays((value) => { const shown = !(value.findings || value.marks); return { ...value, findings: shown, marks: shown }; });

  // Global keyboard shortcuts, Cmd+K commands, and macOS Edit-menu Undo.
  const { run, runCommand, commandItems } = useDashboardKeys({
    data, scene, duration, time, fps, phone, wide, pane, list, screen, confirm, commandOpen, follow,
    needs, turns, choices, cursors, agentView, waitingStop, checkpoint, draft, rejecting, filterOpen,
    filter, enlarged, point, selectedLayer, listOpen, zoomed, player, reactions,
    inspireKeys, movedNeed, visibleProjectsRef, noteRef, approvalNoteRef: stops.approvalNoteRef, stopNoteRef: stops.stopNoteRef,
    setScreen, setConfirm, setCommandOpen, setShareOpen, setPicksLater, setFollow, setOverlays,
    setAgentView, setFilterOpen, setFilter, setZoomed, setCheckpoint, setView, setJudgeLater, setFull,
    setEnlarged, setExpanded, setDraft, setRejecting, setListOpen,
    focusPane, toggleBoxes, toggleHold, openProject, exportScene, cancelRender, commandTheme,
    startPlaying, stopPlaying, stepTurn, stepScene, startNote, sendNote, noteAct, undo,
    pickVariant, rejectVariants, projectAction, archive, restore, moveCursor, stepSeen, selectTurn,
    selectLayer, pointAt, say, fail,
    answer: stops.answer, answerMaterial: stops.answerMaterial, focusStopNote: stops.focusStopNote,
    pressStop: stops.pressStop, openShotNote: stops.openShotNote, stepShot: stops.stepShot,
    openStop: stops.openStop, stopKeyOnMain: stops.stopKeyOnMain,
  });

  // ---- derived render state --------------------------------------------------------------------
  const previewList = usePreviewList({
    projectId: data?.projectId, sceneId: scene?.id, rev: checkpoint?.rev ?? data?.record?.revision, playing, time,
    bump: data?.previewSeq, off: Boolean(checkpoint) || data?.settings?.compute?.previewCache === false,
  });
  const codes = data?.agent?.codes ?? {};
  const findings = useMemo(() => (checks?.data?.findings ?? []).map((finding) => {
    const ref = String(finding.ref ?? "");
    const layer = scene?.layers.find((entry) => ref === entry.id || ref === codes[entry.id] || ref.startsWith(`${entry.id}.`) || (codes[entry.id] && ref.startsWith(`${codes[entry.id]}.`)));
    return { layerId: layer?.id, severity: finding.severity, text: `${finding.rule} ${finding.message}` };
  }).filter((finding) => finding.layerId), [checks, scene, codes]);

  if (!data) {
    return (
      <div className="dash">
        <BootScreen status="Loading workspace" error={error} onRetry={error ? () => load(null) : null} />
      </div>
    );
  }

  const paneProps = (number) => ({ focused: pane === number, zoomed: zoomed && pane === number, onFocus: setPane });
  const judge = data.agent?.judge ?? null;
  const judgeShown = Boolean(judge && screen.name === "main" && ((judge.status === "open" && judgeLater !== judge.id) || (judge.status === "done" && judgeReview === judge.id)));
  const picks = data.picks ? { ...data.picks, pairs: data.picks.pairs.filter((pair) => !picksDone.includes(pair.pair_id)) } : null;
  const picksShown = Boolean(picks?.pairs.length && screen.name === "main" && !judgeShown && picksLater !== picks.queued);
  const askInline = Boolean(confirm?.ask) && !phone && screen.name === "main" && !draft;
  const waiting = (Boolean(confirm) && !askInline) || judgeShown || picksShown;
  const stageRev = checkpoint?.rev ?? data.record?.revision;
  const sceneLayers = scene?.layers ?? [];
  const dropDraft = () => { setDraft(null); say("Note discarded."); };

  const nameOf = (id) => data.agents?.find((agent) => agent.id === id)?.name;
  const targetIndex = keyTarget(needs, list === 1 ? cursors[1] : null);
  const ideasRow = screen.name === "inspire" ? needs.find((row) => row.type === "ideas") ?? null : null;
  const asking = screen.name === "main" ? needsBar(needs, targetIndex, nameOf) : ideasRow ? needsBar([ideasRow], 0, nameOf, { here: true }) : null;
  const need = screen.name === "main" && needs.length ? needWords(needs[targetIndex] ?? needs[0], nameOf) : null;
  const agentShown = shownAgent(data, now);
  const externalMcp = externalMcpSession(data, agentShown, now);
  const askingAgent = ideasRow ? data.agents?.find((agent) => agent.id === ideasRow.ideas.by?.id) ?? null : need?.agentId ? data.agents?.find((agent) => agent.id === need.agentId) ?? agentOfCalls(data, need.agentId) : null;
  const showRecovery = connection.state === "failed" || reconnectingLong;
  const refFront = screen.name === "main" && !phone && front === "reference" && Boolean(reading) && !zoomed;
  const showAgentPane = listOpen && !refFront && !(firstOpen && screen.name === "main" && agentView === "chat");
  const historyShown = showAgentPane && !(zoomed && pane !== 2);
  const hasPageFoot = !phone && screen.name !== "main" && screen.name !== "try" && Boolean(projectId && doc && visualScene);

  const saveSettings = async (change) => {
    try { await session.actions.saveSettings(change); say("Saved."); return true; }
    catch (cause) { fail(cause); return false; }
  };

  const stageEditionName = data?.settings?.appearance?.stageMode === "plain"
    ? "Plain"
    : (stageEdition?.name ?? null);

  const stage = (
    <StagePane {...paneProps(1)} data={data} scene={visualScene ? scene : null} onChat={sendChat} onChatStop={stopChat}
      dragging={dragging} stagedMedia={stagedMedia} initialPrompt={initialPrompt} onInitialPromptConsumed={() => setInitialPrompt("")}
      onAttachFiles={dropFiles} onRemoveMedia={removeStagedMedia} onOpenMcpSettings={() => setScreen({ name: "settings", externalMcp: true })} onChangeVideoSpec={changeVideoSpec} onOpenProject={openProject}
      stageOffstage={screen.name !== "main"} onStageEditionChange={handleStageEditionChange} onUnlockStage={unlockStage}
      time={time} rev={stageRev} checkpoint={checkpoint?.turn ?? null} full={full} playing={playing} fps={fps} still={still} previewList={previewList}
      marks={reactions.marks} onUnmark={reactions.remove} onClearMarks={reactions.clear}
      overlays={overlays} findings={findings} selectedLayer={selectedLayer} onPin={(area, extra) => startNote(area, true, extra)} draft={draft}
      timeStore={timeStore} fontVersion={fontVersion} sound={{ state: soundState, mix: mix.state, error: mix.error, blocked: SOUND_BLOCKED }} onSoundOn={() => player.resume()} soundTime={player.time}
      onToggleOutlines={toggleBoxes} onSeek={(value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); }}
      need={need && !phone && need.allow && need.watch ? { ...need, onAllow: () => run("allow"), onDeny: () => run("deny"), onNote: () => startNote() } : null}
      onKey={run} onScene={showScene} phone={phone} onNow={() => { setCheckpoint(null); say("Showing now."); }}
      onZoomPane={() => { if (zoomed && pane === 1) setZoomed(false); else { setPane(1); setZoomed(true); } }} />
  );

  const inlineAsk = askInline
    ? { ...confirm.ask, onYes: () => { const { run: yes } = confirm; setConfirm(null); yes(); }, onNo: () => setConfirm(null) } : null;

  const composer = draft && phone ? (
    <PhoneNoteComposer draft={draft} sceneLayers={sceneLayers} noteRef={noteRef} onChange={setDraft} onSubmit={submitDraft} onDiscard={dropDraft} />
  ) : null;
  const noteField = draft && !phone ? (
    <StageNoteField draft={draft} sceneLayers={sceneLayers} noteRef={noteRef}
      onChangeText={(text) => setDraft((value) => (value ? { ...value, text } : value))} onSubmit={submitDraft} onDiscard={dropDraft} />
  ) : null;
  const noteLine = phone ? null : (
    <FallbackMessageBox data={data} messageTo={theAgent(agentShown?.name)} messageText={messageText} onChangeText={setMessageText} onSend={sendMessage} />
  );

  const logProps = {
    data, cursor: list === 4 ? cursors[4] : -1, expanded,
    onToggle: (id) => setExpanded((value) => (value.includes(id) ? value.filter((entry) => entry !== id) : [...value, id])),
    onTurn: (id) => { const index = turns.findIndex((row) => row.id === id); if (index >= 0) setCursors((value) => ({ ...value, 4: index })); selectTurn(id); },
    onReview: (id) => setScreen({ name: "turn", turn: id }), filter, onFilter: setFilter, filterOpen, checks, onCompose: () => startNote(),
    onForwardComment: forwardComment, onNote: noteAct, still, now, time,
    onSeek: (value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); },
  };
  const log = phone
    ? <LogPane {...paneProps(4)} {...logProps} tab={["log", "checks", "notes"].includes(agentView) ? agentView : "log"} onTab={setAgentView} composer={composer} />
    : <LogPane {...logProps} tab={agentView} onTab={setAgentView} composer={null} bare />;

  const sessionPane = (
    <SessionPane data={{ ...data, renders: (data.renders ?? []).filter((job) => job.projectId === projectId) }} still={still} now={now}
      sections={sections} onSections={setSections}
      cursor={list === 1 ? cursors[1] : -1} onAnswer={stops.answer} onOpenApproval={(id) => setScreen({ name: "approval", id })} onIdeas={() => setScreen({ name: "inspire" })} onJudge={() => setJudgeLater(null)} onTry={() => setScreen({ name: "try" })} onMaterial={stops.answerMaterial}
      onStop={(round, press) => (press === "approve" && round.kind !== "board" ? stops.pressStop(round, "approve") : stops.openStop(round, press === "redo" ? "redo" : null))}
      onReopen={stops.reopenStop} onKeepAsking={stops.keepAsking} onOpenProject={openProject}
      onCancelRender={cancelRender} onOpenRender={revealRenderFile} busy={busy} onAddFiles={dropFiles} bare />
  );

  const watchAgent = (agent, label) => {
    const target = data.live?.latest?.[agent.id]?.target;
    const shown = target?.sceneId ? doc?.scenes.find((entry) => entry.id === target.sceneId) : null;
    if (shown) { stopPlaying(); setView({ sceneId: shown.id, time: Math.max(0, Math.min(Number(shown.duration) || 0, target.time ?? target.range?.[0] ?? 0)) }); }
    else if (data.current && data.current !== data.projectId) load(data.current);
    setFollow(true);
    say(shown ? `Follow agent on, showing where ${label} works.` : "Follow agent on.");
    focusPane(1);
  };

  const desktopStage = !phone ? (
    <main className={`panes screening${firstOpen ? " first-open" : ""}${stageEntering ? " stage-entering" : ""}${screen.name !== "main" ? " dash-offstage" : ""}${refFront ? ` ref-front${reading.kind === "sound" ? " ref-sound" : ""}` : showAgentPane && !(zoomed && pane !== 2) ? (wide ? " side" : " list-open") : ""}${stripOpen && visualScene ? " strip-open" : ""}${zoomed ? " zoomed" : ""}${showAgentPane && agentView === "seen" && enlarged && seenFiles.includes(enlarged) ? " seen-open" : ""}`} aria-label="Dashboard" inert={waiting || screen.name !== "main"} aria-hidden={screen.name !== "main" || undefined}
      style={{ "--stage-aspect": scene?.width && scene?.height ? scene.width / scene.height : 16 / 9 }}>
      {stage}
      {refFront ? <ReferenceFrame reference={reading} live={data.inspire.live?.id === reading.id ? data.inspire.live : null} inspire={data.inspire} onAll={() => setScreen({ name: "inspire" })} /> : null}
      {refFront ? (
        <Tooltip label="Bring your video back to the front">
          <button type="button" className="ref-back" onClick={() => swapFront("main")} aria-label="Your video: bring it back to the front">
            <span className="ref-back-pill"><LineIcon name="back" />Your video</span>
          </button>
        </Tooltip>
      ) : null}
      {showAgentPane ? (
        <PaneBoundary name="Chat">
          <AgentPane {...paneProps(2)} data={data} agent={askingAgent ?? agentShown} still={still} now={now} view={agentView} onView={setAgentView} needs={needs.length} follow={follow} checks={checks} onRun={run} onAnswer={stops.answer} onUndo={undo} onError={(text) => say(text, true)} onNoteSent={noteSent} onSendChat={sendChat} onStopChat={stopChat} onMaterial={stops.answerMaterial}
            onSeek={(t, targetSceneId) => { stopPlaying(); setView((current) => ({ sceneId: targetSceneId ?? current.sceneId, time: t })); }}
            onOpenLibrary={() => setScreen({ name: "library" })}
            onOpenAgentSettings={() => setScreen({ name: "settings" })}
            underStage stageNoteOpen={Boolean(draft && !phone)} noteLine={noteLine} views={{
              session: sessionPane, log, checks: log, notes: log,
              seen: <SeenPane data={data} cursor={cursors[3]} enlarged={enlarged} onEnlarge={setEnlarged} still={still} onSelect={pickSeen} bare />,
            }} />
        </PaneBoundary>
      ) : null}
      {noteField ?? <Voice data={data} agent={askingAgent ?? agentShown} now={now} scene={visualScene ? scene : null} time={time} still={still} chatOpen={historyShown && agentView === "chat"} busy={busy}
        onRun={run} onAnswer={stops.answer} onMaterial={stops.answerMaterial} onCancelRender={() => cancelRender()} onStopRecording={stopRecording} onError={(text) => say(text, true)} ask={inlineAsk} onShare={() => setShareOpen(true)} onOpenAgentSettings={() => setScreen({ name: "settings" })} />}
      <PaneBoundary name="Timeline">
        <TimelinePane {...paneProps(3)} data={data} scene={visualScene ? scene : null} time={time} cursor={list === 5 ? cursors[5] : -1} selectedLayer={selectedLayer}
          onSeek={(value) => { stopPlaying(); setView((current) => ({ ...current, time: value })); }} onSelectLayer={selectLayer} onTurn={selectTurn} viewTurn={checkpoint?.turn ?? null}
          playing={playing} timeStore={timeStore} point={pointedRange ? point : null} onPoint={pointAt} onNoteRange={(range) => startNote(null, true, { range })} still={still} now={now}
          needAgent={need?.watch && need.key === "allow" ? need.agentId ?? null : undefined} previewList={previewList} rev={stageRev}
          strip={!stripOpen} follow={follow} />
      </PaneBoundary>
    </main>
  ) : null;

  const secondaryBody = phone && screen.name === "main" ? (
    <PhoneMainStack data={data} waiting={waiting} waitingStop={waitingStop} stopCard={stops.stopCard}
      recentLine={recentStop ? stopLines.find((row) => row.key === recentStop) ?? null : null}
      pending={pending} approvalNotes={stops.approvalNotes} busy={busy} now={now}
      stage={stage} brief={brief} stopLines={stopLines} sections={sections} log={log}
      onSetApprovalNote={(id, text) => stops.setApprovalNotes((value) => ({ ...value, [id]: text }))}
      onAnswer={stops.answer} onReopenStop={stops.reopenStop} onKeepAsking={stops.keepAsking}
      onDismissRecentStop={() => setRecentStop(null)} onOpenProject={openProject}
      onToggleSection={(key) => setSections((value) => ({ ...value, [key]: !value[key] }))} />
  ) : screen.name !== "main" ? (
    <SecondaryScreen session={session} screen={screen} data={data} projectId={projectId} doc={doc} revision={revision} time={time} now={now} phone={phone} still={still} waiting={waiting} busy={busy}
      updates={appUpdates}
      cursors={cursors} setCursors={setCursors} visibleProjectsRef={visibleProjectsRef} notificationState={notificationState} setNotificationState={setNotificationState}
      choices={choices} rejecting={rejecting} approvalNotes={stops.approvalNotes} setApprovalNotes={stops.setApprovalNotes} approvalNoteRef={stops.approvalNoteRef}
      stopLines={stopLines} waitingStop={waitingStop} stopCard={stops.stopCard} brief={brief} inspireKeys={inspireKeys}
      onSetScreen={setScreen} onOpenProject={openProject} onNewVideo={startNewVideo} onProjectAction={projectAction}
      onArchive={archive} onRestore={restore} onSaveSettings={saveSettings}
      onThemeChange={(_choice, resolved) => { if (resolved === "light" || resolved === "dark") setTheme(resolved); }}
      onUndo={undo}
      onPickVariant={pickVariant} onRejectVariants={rejectVariants} onAnswer={stops.answer} onReopenStop={stops.reopenStop}
      onKeepAsking={stops.keepAsking} onToggleHold={() => toggleHold()} onConfirm={setConfirm} say={say} fail={fail}
      onWatchAgent={watchAgent} onLeftForAgent={leftForAgent}
      onStartWithPrompt={(promptText) => { setInitialPrompt(promptText); setScreen({ name: "main" }); }}
      onSendNote={sendNote} onStartNote={() => startNote()} onDropFiles={dropFiles}
      onCancelRender={cancelRender} onOpenRender={revealRenderFile} />
  ) : null;

  return (
    <div className={`dash${phone ? " phone" : ""}${showRecovery ? " has-recovery" : ""}`} data-project={projectId ?? undefined} {...dragHandlers}>
      <Topbar data={data} projectId={projectId} projectName={projectName} doc={doc} scene={scene} visualScene={visualScene} firstOpen={firstOpen}
        screen={screen} hasPageFoot={hasPageFoot} phone={phone} still={still} now={now} waiting={waiting} theme={theme} follow={follow}
        stripOpen={stripOpen} listOpen={listOpen} refFront={refFront} historyShown={historyShown} updates={appUpdates}
        asking={asking} need={need} askingAgent={askingAgent} externalMcp={externalMcp} message={message} shareOpen={shareOpen} busy={busy}
        stageEditionName={stageEditionName} onCycleStageEdition={cycleStageEdition} onStageEditionSecretClick={secretStageEdition}
        onOpenAppearanceSettings={() => setScreen({ name: "settings", section: "appearance" })}
        onSetScreen={setScreen} onOpenProject={openProject} onNewVideo={startNewVideo} onRun={run} onClearMessage={() => setMessage(null)}
        onOpenMcpPane={() => { if (screen.name !== "main") setScreen({ name: "main" }); setAgentView(firstOpen ? "log" : "chat"); setListOpen(true); focusPane(2); }}
        onToggleStrip={() => setStripOpen(!stripOpen)}
        onToggleChat={() => { if (listOpen) { setListOpen(false); focusPane(1); } else { setAgentViewOnly("chat"); focusPane(2); } }}
        onStopRecording={stopRecording} onToggleHold={toggleHold} onSetShareOpen={setShareOpen}
        onMakeLink={makeLink} onRevokeLink={revokeLink} onToggleTheme={toggleTheme}
        onOpenRenders={() => setAgentView("session")} onExport={exportScene} onCancelRender={cancelRender} />
      {showRecovery ? <RecoveryBar connection={connection} restarting={restartingService} onRestart={restartService} /> : null}
      {desktopStage}
      {secondaryBody}
      {hasPageFoot ? <PageFoot data={data} agent={askingAgent ?? agentShown} now={now} scene={scene} time={time} onStage={() => focusPane(1)} /> : null}
      {judgeShown ? <JudgeBox key={judge.id} projectId={projectId} judge={judge}
        onPick={(pair, pick) => {
          if (judge.pairs.filter((entry) => !entry.pick && entry.n !== pair).length === 0) setJudgeReview(judge.id);
          session.actions.act("notes", { action: "judge", project: projectId, round: judge.id, pair, pick }).then((reply) => { if (reply.isError) say(reply.text, true); }, fail);
        }}
        onLater={() => { setJudgeLater(judge.id); setJudgeReview(null); }} /> : null}
      {picksShown ? <PickBox picks={picks}
        onPick={(pairId, pick, words, note) => {
          setPicksDone((value) => [...value, pairId]);
          session.actions.act("notes", { action: "judge", pair_id: pairId, pick, words, ...(note ? { note } : {}) }).then((reply) => { if (reply.isError) { setPicksDone((value) => value.filter((id) => id !== pairId)); say(reply.text, true); } }, fail);
        }}
        onLater={() => setPicksLater(picks.queued)} /> : null}
      {confirm && !inlineAsk ? <ConfirmBox text={confirm.text} yes={confirm.yes} onYes={() => { const { run: yes } = confirm; setConfirm(null); yes(); }} onNo={() => setConfirm(null)} /> : null}
      {commandOpen ? <CommandLine onRun={runCommand} onClose={() => setCommandOpen(false)} inert={waiting} items={commandItems} /> : null}
      {phone ? <StatusLine data={data} scene={scene} time={time} playing={playing} timeStore={timeStore} checks={checks} onChecks={showChecks} connection={connection} still={still} now={now} inert={waiting} /> : (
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

export default Dashboard;
