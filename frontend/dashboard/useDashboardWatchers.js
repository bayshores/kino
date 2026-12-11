// Reactive dashboard side-effect hooks: frame glide, follow-the-agent, notifications, fonts, checks.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import * as server from "./api.js";
import { loadBrowserFonts } from "../browserFonts.js";
import { defaultFonts } from "../../engine/fonts.js";
import { documentFontReferences } from "../../engine/fontDocuments.js";
import { fontGlyphReferences } from "../../engine/fontGlyphReferences.js";
import { setSetting } from "../browserStorage.js";
import { notify, showCount } from "./notify.js";
import { attention, backgroundCheckInput, needKey, openTryOf, quietToTell, stopChanges } from "./state.js";
import { followStart, newestPresence, serverNow } from "./presence.js";
import { followChange, followOpen, followProject } from "./follow.js";
import { QUESTION_HOLD_MS } from "./tries.jsx";
import { STOP_WORDS } from "./words.js";
import { HISTORY_KEY, historyKeptOpen, TIMELINE_KEY } from "./useDashboardData.js";

const CHECK_DELAY_MS = 1200;
const QUIET_CHECK_MS = 5000;

/**
 * FLIP frame-glide animation when History or Timeline opens or closes, plus wide-breakpoint sync.
 */
export function useFrameGlide({ still, wide, listOpen, stripOpen, setListOpenOnly, setStripOpenOnly }) {
  const wideNow = useRef(wide);
  wideNow.current = wide;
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
  }, [setStripOpenOnly]);

  const setListOpen = useCallback((open) => {
    setListOpenOnly((old) => {
      if (old !== open) captureFrameRect();
      return open;
    });
    if (wideNow.current) setSetting(HISTORY_KEY, open ? "open" : "closed");
  }, [setListOpenOnly]);

  // The window crossed the width where history fits beside the frame: restore persisted state.
  const wasWide = useRef(wide);
  useEffect(() => {
    if (wasWide.current === wide) return;
    wasWide.current = wide;
    setListOpenOnly(wide && historyKeptOpen());
  }, [wide, setListOpenOnly]);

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

  return { setListOpen, setStripOpen, wideNow };
}

/**
 * Smooth First-Open to Stage enter transition when the first visual layer lands.
 */
export function useStageEnter({ firstOpen, still, wideNow, setListOpenOnly }) {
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
  }, [firstOpen, still, wideNow, setListOpenOnly]);
  return stageEntering;
}

/**
 * Loads the project's fonts into the browser so the live stage matches exact frames.
 */
export function useProjectFonts(doc) {
  const [fontVersion, setFontVersion] = useState(0);
  const fontKey = useMemo(() => (doc ? JSON.stringify([doc.id, documentFontReferences(doc), fontGlyphReferences(doc)]) : ""), [doc]);
  useEffect(() => {
    if (!fontKey) return undefined;
    let active = true;
    loadBrowserFonts(doc).then(() => { if (active) setFontVersion(defaultFonts.version); }).catch(() => {});
    return () => { active = false; };
  }, [fontKey]); // eslint-disable-line react-hooks/exhaustive-deps
  return fontVersion;
}

/**
 * Background quality checks after each new revision (quiet while hidden or before frame 1).
 */
export function useBackgroundChecks({ projectId, revision, visualScene, hidden }) {
  const [checks, setChecks] = useState(null);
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
  return [checks, setChecks];
}

/**
 * Follow-the-agent orchestration: project switches, focus jumps, write starts, waiting tries, and live references.
 */
export function useFollowAgent({ data, doc, scene, follow, checkpoint, playing, screenName, still, load, followed, setScreen, setView }) {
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

  // A try round waiting for a pick opens by itself while follow is on; stage returns after answer.
  const autoTry = useRef({ seen: null, opened: null });
  const tryBack = useRef(null);
  useEffect(() => () => clearTimeout(tryBack.current), []);
  useEffect(() => {
    if (!data) return;
    const round = openTryOf(data);
    const name = followOpen(autoTry.current, { waiting: round?.status === "waiting" ? `${data.projectId}:${round.id}` : null, follow, screen: screenName }, "try");
    if (!name) return;
    clearTimeout(tryBack.current);
    if (name === "main" && data.agent?.tries?.rounds?.at(-1)?.kind === "question")
      tryBack.current = setTimeout(() => setScreen((now) => (now.name === "try" ? { name } : now)), QUESTION_HOLD_MS);
    else setScreen({ name });
  }, [data, follow, screenName, setScreen]);

  // A reference being read comes forward beside the video, until reading ends or the user returns.
  const [front, setFront] = useState("main");
  const readingId = data?.inspire?.queue?.running ?? null;
  const reading = readingId ? data.inspire.refs?.[readingId] ?? null : null;
  const autoRef = useRef({ seen: null, opened: null });
  const swapFront = useCallback((to) => {
    if (still || !window.document.startViewTransition) { setFront(to); return; }
    window.document.startViewTransition(() => flushSync(() => setFront(to)));
  }, [still]);
  useEffect(() => {
    if (!data) return;
    const to = followOpen(autoRef.current, { waiting: reading?.id ?? null, follow, screen: screenName === "main" ? front : screenName }, "reference");
    if (to) swapFront(to);
    else if (!reading && front === "reference") swapFront("main");
  }, [data, follow, screenName, front, reading?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  return { front, reading, swapFront };
}

/**
 * Window title/badge, desktop notifications, live-region announcements, stop changes, and post-answer focus restore.
 */
export function useDashboardNotifications({
  data, projectName, pending, brief, waitingStop, phone, screenName, focusPane, load, say, setPolite, setAlert, setSections, setScreen,
}) {
  const [recentStop, setRecentStop] = useState(null);
  const knownApprovals = useRef(null);
  const knownStops = useRef(null);
  const movedNeed = useRef(null);
  const focusStop = useRef(null);
  const knownRenders = useRef(null);
  const knownBrief = useRef(null);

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

  // Optional background alert when an agent goes quiet for 30 s.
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

  // Announce stop transitions before paint so rapid key presses never get overwritten.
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

  // Move focus back to the stop's line after an answer or reopen removes its card.
  useLayoutEffect(() => {
    const target = focusStop.current;
    if (!target || waitingStop?.id === target.id || (target.answered && phone && screenName === "main" && recentStop !== target.id)) return;
    const { id } = target;
    focusStop.current = null;
    const active = window.document.activeElement;
    if (active && active !== window.document.body) return;
    const line = [...window.document.querySelectorAll(`[data-stop-line="${CSS.escape(id)}"]`)].find((node) => !node.closest(".dash-offstage"));
    (line?.querySelector("button") ?? line)?.focus();
  });

  return { recentStop, setRecentStop, movedNeed, focusStop };
}
