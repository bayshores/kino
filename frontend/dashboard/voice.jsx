// The agent's line under the frame: what it does now, as one sentence in kino's yellow, with the
// line before it in quiet text above. When something waits for you the sentence is the question
// and its answers sit beside it; on hold it is "On hold" and Release; while a render runs it is
// the frame count and Cancel. The words are plain functions in agentView.js (voiceLine).
import React, { useEffect, useMemo, useRef, useState } from "react";
import { continuing, firstOpenMode, noVideoYet, renderStageInfo, undoableTurn, voiceLine } from "./agentView.js";
import { continueAgent, frameUrl, openRender, startChatHere, stopContinued } from "./api.js";
import { copyText } from "./copyText.js";
import { openSignInTerminal, pickedApp, readinessState, useAgentApps } from "./promptBox.jsx";
import { continuePrompt } from "../../engine/continuePrompt.js";
import { clock } from "./format.js";
import { MaterialChoices } from "./live.jsx";
import { useRenderFill } from "./renderFill.js";
import { Tooltip } from "./tooltip.jsx";
import { projectStudioCapabilities } from "./studioState.js";

// One line icon per tool (16 px box, 1.4 px lines), so a line says what kind of call it was
// before it is read.
const SHAPES = {
  edit: "M10.5 2.5l3 3-8 8h-3v-3z",
  look: "M1.5 8s2.5-4.5 6.5-4.5 6.5 4.5 6.5 4.5-2.5 4.5-6.5 4.5S1.5 8 1.5 8zM8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z",
  check: "M3 8.5l3 3 7-7",
  render: "M2.5 3h11v10h-11zM5.5 3v10M10.5 3v10M2.5 6.3h3M2.5 9.7h3M10.5 6.3h3M10.5 9.7h3",
  library: "M7 12a5 5 0 1 0 0-10 5 5 0 0 0 0 10zm3.5-1.5L14 14",
  inspect: "M2 5V2h3M11 2h3v3M14 11v3h-3M5 14H2v-3M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z",
  notes: "M2.5 3h11v8h-6l-3 2.5V11h-2z",
  status: "M3 4h10M3 8h10M3 12h6",
  project: "M2 4.5V12.5h12V6H7.5L6 4.5z",
  history: "M2.5 8a5.5 5.5 0 1 0 1.6-3.9L2.5 5.7M2.5 2.7v3h3M8 5v3l2 1.3",
  lanes: "M2.5 4.5h7M5.5 8h8M2.5 11.5h5.5",
  ask: "M8 14a6 6 0 1 0 0-12 6 6 0 0 0 0 12zM6.3 6.2a1.8 1.8 0 1 1 2.6 1.6c-.6.3-.9.7-.9 1.4M8 11.3v.2",
  hold: "M5.5 3v10M10.5 3v10",
  undo: "M5.5 4 2.5 7l3 3M3 7h6.5a3.5 3.5 0 0 1 0 7H7",
  arrow: "M3 8h10M9 4l4 4-4 4",
  copy: "M5.5 5.5h8v8h-8zM2.5 10.5v-8h8",
  done: "M3 8.5l3 3 7-7",
  down: "M4 6l4 4 4-4",
  x: "M4 4l8 8M12 4l-8 8",
  up: "M8 13V3M4 7l4-4 4 4",
  pin: "M8 14s4.5-4 4.5-7.5a4.5 4.5 0 1 0-9 0C3.5 10 8 14 8 14zM8 8a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3z",
  record: "M2 4.5h8v7H2zM10 7l4-2v6l-4-2",
  plug: "M6 2v3M10 2v3M4 5h8v3a4 4 0 0 1-8 0zM8 12v2",
};

/** A tool's icon ("edit", "look", …); an unknown tool gets the plain lines of "status". */
export function ToolIcon({ name }) {
  return <svg className="tool-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={SHAPES[name] ?? SHAPES.status} /></svg>;
}

/**
 * Stable React key for `.voice-line`: keeps the element mounted during an active render so the
 * whole yellow status line never flickers or replays its enter animation as frames tick up.
 */
export function voiceLineKey(line) {
  if (line?.state === "render") return `render:${line.render?.job?.id ?? ""}`;
  return String(line?.text ?? "");
}

/**
 * Smoothly counts up the active render's frame number (or percent) with tabular-nums, running a
 * lightweight RAF lerp ONLY while visible, `!still`, and trailing behind the latest target.
 * Stops the instant it reaches the target, the window hides, or the render ends (zero idle CPU).
 */
export function RenderVoiceText({ render, still = false }) {
  const info = renderStageInfo(render?.job);
  const jobId = render?.job?.id ?? "";
  const hasTotal = Number.isFinite(render?.total) && render.total > 0;
  const target = hasTotal ? Math.max(0, Math.min(render.total, Math.round(render.done ?? 0))) : Math.round((render?.fraction ?? 0) * 100);
  const [shown, setShown] = useState(target);
  const currentRef = useRef(target);
  const jobRef = useRef(jobId);

  useEffect(() => {
    const jobChanged = jobRef.current !== jobId;
    jobRef.current = jobId;
    if (still || jobChanged || info.stage !== "render" || target <= currentRef.current || typeof requestAnimationFrame !== "function") {
      currentRef.current = target;
      setShown(target);
      return undefined;
    }
    let frame = 0;
    let active = true;
    const step = () => {
      if (!active) return;
      if (globalThis.document?.hidden) {
        frame = 0;
        return;
      }
      const gap = target - currentRef.current;
      if (gap <= 0.5) {
        currentRef.current = target;
        setShown(target);
        frame = 0;
        return;
      }
      const next = currentRef.current + Math.max(1, gap * 0.22);
      const clamped = Math.min(target, next);
      currentRef.current = clamped;
      setShown(Math.round(clamped));
      if (Math.round(clamped) < target) frame = requestAnimationFrame(step);
      else frame = 0;
    };
    const onVisibility = () => {
      if (!active) return;
      if (globalThis.document?.hidden) {
        if (frame) { cancelAnimationFrame(frame); frame = 0; }
      } else if (currentRef.current < target && !frame) {
        frame = requestAnimationFrame(step);
      }
    };
    globalThis.document?.addEventListener?.("visibilitychange", onVisibility);
    if (!globalThis.document?.hidden) frame = requestAnimationFrame(step);
    return () => {
      active = false;
      if (frame) cancelAnimationFrame(frame);
      globalThis.document?.removeEventListener?.("visibilitychange", onVisibility);
    };
  }, [target, jobId, still, info.stage]);

  if (info.voiceText) return <span>{info.voiceText}</span>;
  if (hasTotal) return <span className="voice-num">{`Rendering frame ${shown} of ${render.total}.`}</span>;
  return <span className="voice-num">{`Rendering, ${shown}%.`}</span>;
}

const USING_STATES = new Set(["idle", "working", "said", "away"]);

/** The frame before and after an edit, small, with an arrow between them. */
function BeforeAfter({ data, scene, time, before, after }) {
  if (!data.projectId || !scene || before == null || after == null) return null;
  const url = (rev) => frameUrl({ projectId: data.projectId, sceneId: scene.id, time, width: 160, rev, low: true });
  return (
    <span className="voice-pair" aria-hidden="true">
      <img src={url(before)} alt="" draggable={false} /><ToolIcon name="arrow" /><img src={url(after)} alt="" draggable={false} />
    </span>
  );
}

/**
 * `agent` is the agent shown; `time` and `scene` what the stage shows. `onRun(action)` runs the
 * dashboard's commands ("allow", "deny", "undo", "hold"), `onAnswer(id, decision, always)` answers
 * an approval, `onMaterial(need, answer)` a material question, `onCancelRender()` stops the
 * render, `onStopRecording()` a screen recording, `onShare()` opens the share box (a finished
 * render offers it).
 */
export function Voice({
  data,
  agent,
  now,
  scene,
  time,
  still,
  ask = null,
  chatOpen = false,
  busy = null,
  onRun,
  onAnswer,
  onMaterial,
  onCancelRender,
  onStopRecording,
  onShare,
  onOpenAgentSettings,
  onError,
}) {
  const nameOf = (id) => data.agents?.find((entry) => entry.id === id)?.name;
  const live = voiceLine(data, agent, now, nameOf);
  const renderStage = live.state === "render" ? renderStageInfo(live.render?.job) : null;
  // A running render's meter fills at the render's speed (renderFill.js).
  const renderFill = useRenderFill(live.state === "render" ? live.render.job : null);
  // The line a person pastes into their agent's chat to bring it back to this project.
  const [copied, setCopied] = useState(false);
  const [actionBusy, setActionBusy] = useState("");
  const projectName = data.record?.document?.name ?? data.projects?.find((entry) => entry.id === data.projectId)?.name ?? "";
  const reconnect = continuePrompt(projectName, data.projectId);
  const copyReconnect = async () => { setCopied(await copyText(reconnect)); };

  const reportError = (cause) => {
    const text = cause?.message ?? String(cause);
    setStartProblem(text);
    onError?.(text);
  };

  // Continue and its Stop: guarded against double-click and surfaces real errors instead of swallowing them.
  const startAgain = async () => {
    if (actionBusy) return;
    setActionBusy("continue");
    setStartProblem("");
    try { await continueAgent(data.projectId); } catch (cause) { reportError(cause); } finally { setActionBusy(""); }
  };
  const stopAgain = async () => {
    if (actionBusy) return;
    setActionBusy("stop");
    try { await stopContinued(data.projectId); } catch (cause) { reportError(cause); } finally { setActionBusy(""); }
  };
  // Start agent: where kino cannot continue a chat (no agent has worked here, or its own chat is
  // gone), kino starts your agent app on this project in a chat it runs (backend/agent/chat.mjs).
  // Only on your click: a note alone never starts an app you did not start here before.
  const nothingToContinue = Boolean(data.projectId) && !data.resume?.possible && !data.resume?.chat && !data.hold?.on && (live.state === "away" || (live.state === "empty" && !noVideoYet(data)));
  const [apps] = useAgentApps(nothingToContinue);
  const voiceReadiness = nothingToContinue ? readinessState(apps, { setting: data.settings?.agents?.app }) : null;
  const canStart = nothingToContinue && voiceReadiness?.kind === "ready";
  const signedOutTarget = nothingToContinue && voiceReadiness?.kind === "signed-out" ? voiceReadiness.signInTarget : null;
  const noAgentInstalled = nothingToContinue && voiceReadiness?.kind === "none";
  const [startProblem, setStartProblem] = useState("");
  const startHere = async () => {
    if (actionBusy) return;
    setActionBusy("start");
    setStartProblem("");
    try { await startChatHere(data.projectId); } catch (cause) { reportError(cause); } finally { setActionBusy(""); }
  };
  const openSignIn = async () => {
    if (signedOutTarget?.kind && globalThis.window?.kinoDesktop?.openAgentSignIn) {
      const result = await openSignInTerminal(signedOutTarget.kind);
      if (result?.ok) {
        setStartProblem(`Terminal opened for ${signedOutTarget.label}. Switch back to kino after signing in.`);
        return;
      }
    }
    onOpenAgentSettings?.();
  };
  const openFinishedRender = async (jobId) => {
    if (actionBusy) return;
    setActionBusy("open");
    try {
      const reply = await openRender(jobId);
      if (reply && reply.ok === false) throw new Error(reply.error || "Could not open the render file.");
    } catch (cause) {
      reportError(cause);
    } finally {
      setActionBusy("");
    }
  };

  // A question of the dashboard's own ("Undo this turn?") takes the line until it is answered
  // (`ask`: {text, yes, no, facts, from, to, onYes, onNo}; y and n answer it too).
  // A Start agent that failed, or a signed-out built-in agent, says so in the line's place.
  const line = ask
    ? { state: "ask", verb: "undo", text: ask.text, facts: ask.facts ?? [], before: live.before }
    : startProblem && nothingToContinue
      ? { ...live, text: startProblem }
      : signedOutTarget
        ? { ...live, text: `${signedOutTarget.label} is signed out. Sign in to continue.` }
        : live;
  const { need } = line;
  const approval = need?.row.type === "approval" ? need.row.approval : null;
  const material = need?.row.type === "material" ? need.row.need : null;
  // An edit's line shows the frame before and after it.
  const edit = line.state === "working" || line.state === "idle"
    ? (data.agent?.turns ?? []).flatMap((turn) => turn.edits ?? []).findLast((entry) => entry.after === data.record?.revision && line.verb === "edit") ?? null : null;
  const capabilities = useMemo(
    () => projectStudioCapabilities(data?.record?.document),
    [data?.record?.document],
  );
  const usingText = capabilities.length ? capabilities.map((cap) => cap.label).join(", ") : "";
  const who = need?.words.who ?? agent?.name ?? "the agent";
  // In First-Open mode (0 projects or 0-layer project), suppress Voice unless an urgent state needs action.
  if (!ask && firstOpenMode(data) && !["need", "hold", "recording"].includes(live.state)) {
    return <section className="voice is-empty" aria-hidden="true" />;
  }
  const meterStyle = renderStage?.fill === 1 ? { "--fill": 1, "--fill-ms": "120ms" } : renderFill?.style;
  return (
    <section className={`voice is-${line.state}${still ? " still" : ""}`} aria-label={need ? `${who} needs you` : `What ${who} is doing`} style={agent?.color ? { "--who": agent.color } : undefined}>
      {/* One row from the frame's left edge: the sentence, its facts in quieter text, its answers, and
          at the right edge undo and the earlier lines, as words. */}
      <div className="voice-row">
        {edit ? <BeforeAfter data={data} scene={scene} time={time} before={edit.before} after={edit.after} /> : ask?.to != null ? <BeforeAfter data={data} scene={scene} time={time} before={ask.from} after={ask.to} /> : null}
        {/* The sentence is announced when it changes (politely; a question at once). */}
        <p className="voice-line" role="status" aria-live={need || ask ? "assertive" : "polite"} key={voiceLineKey(line)} title={line.full}>
          <ToolIcon name={line.verb} />
          {line.state === "render" ? <RenderVoiceText render={line.render} still={still} /> : <span>{line.text}</span>}
        </p>
        {(line.state === "render" && renderStage?.bar) || line.facts.length || need?.more ? (
          <span className="voice-facts">
            {line.state === "render" && renderStage?.bar ? <span className="voice-meter" aria-hidden="true"><span style={meterStyle} /></span> : null}
            {line.facts.map((fact, index) => <span key={index} title={fact}>{fact}</span>)}
            {need?.more ? <span>{need.more} more waiting</span> : null}
          </span>
        ) : null}
        {line.state === "need" && need.words.allow ? (
          <span className={`voice-answers${material ? " choices" : ""}`}>
            {material ? <MaterialChoices need={material} onPick={onMaterial} className="voice-button" recommendedClass="primary" /> : approval ? <>
              <Tooltip label="Allow once" shortcut="a">
                <button type="button" className="voice-button primary" disabled={Boolean(busy?.approval)} onClick={() => onAnswer(approval.id, "allow", false)} aria-keyshortcuts="a">Allow</button>
              </Tooltip>
              <Tooltip label="Always allow this" shortcut="A">
                <button type="button" className="voice-button" disabled={Boolean(busy?.approval)} onClick={() => onAnswer(approval.id, "allow", true)} aria-keyshortcuts="Shift+A">Always</button>
              </Tooltip>
              <Tooltip label="Not yet" shortcut="d">
                <button type="button" className="voice-button" disabled={Boolean(busy?.approval)} onClick={() => onAnswer(approval.id, "deny", false)} aria-keyshortcuts="d">Not yet</button>
              </Tooltip>
            </> : <>
              <Tooltip label={capital(need.words.allow)} shortcut="a">
                <button type="button" className="voice-button primary" disabled={Boolean(busy?.stop)} onClick={() => onRun("allow")} aria-keyshortcuts="a">{capital(need.words.allow)}</button>
              </Tooltip>
              {need.words.deny ? (
                <Tooltip label={capital(need.words.deny)} shortcut="d">
                  <button type="button" className="voice-button" disabled={Boolean(busy?.stop)} onClick={() => onRun("deny")} aria-keyshortcuts="d">{capital(need.words.deny)}</button>
                </Tooltip>
              ) : null}
            </>}
          </span>
        ) : null}
        {line.state === "hold" ? (
          <span className="voice-answers">
            <Tooltip label="Release: agent writes work again" shortcut="h">
              <button type="button" className="voice-button primary" disabled={Boolean(busy?.hold)} onClick={() => onRun("hold")} aria-keyshortcuts="h">Release</button>
            </Tooltip>
          </span>
        ) : null}
        {line.state === "ask" ? (
          <span className="voice-answers">
            <Tooltip label={ask.yes} shortcut="y">
              <button type="button" className="voice-button primary" onClick={ask.onYes} aria-keyshortcuts="y">{ask.yes}</button>
            </Tooltip>
            <Tooltip label={ask.no} shortcut="n">
              <button type="button" className="voice-button" onClick={ask.onNo} aria-keyshortcuts="n">{ask.no}</button>
            </Tooltip>
          </span>
        ) : null}
        {line.state === "recording" ? (
          <span className="voice-answers">
            <Tooltip label="Stop recording (keeps footage recorded so far)">
              <button type="button" className="voice-button rec" disabled={Boolean(busy?.recording)} onClick={onStopRecording}>Stop</button>
            </Tooltip>
          </span>
        ) : null}
        {line.state === "render" && renderStage?.cancelable !== false ? (
          <span className="voice-answers">
            <Tooltip label="Cancel render" shortcut="x">
              <button type="button" className="voice-button" disabled={Boolean(busy?.cancelRender)} onClick={onCancelRender} aria-keyshortcuts="x">Cancel</button>
            </Tooltip>
          </span>
        ) : null}
        {/* Away: Continue when kino can start the agent's last chat itself, else sign in or copy the prompt. */}
        {line.state === "away" && data.projectId ? (
          <span className="voice-answers">
            {canStart ? (
              <Tooltip label={startProblem || "kino starts your agent app on this project"}>
                <button type="button" className="voice-button primary" disabled={Boolean(actionBusy)} onClick={startHere}>Start agent</button>
              </Tooltip>
            ) : signedOutTarget ? (
              <Tooltip label={`Sign in to ${signedOutTarget.label} (${signedOutTarget.signIn})`}>
                <button type="button" className="voice-button primary" onClick={openSignIn}>Sign in</button>
              </Tooltip>
            ) : noAgentInstalled && onOpenAgentSettings ? (
              <Tooltip label="Open agent setup in Settings">
                <button type="button" className="voice-button primary" onClick={onOpenAgentSettings}>Set up agent</button>
              </Tooltip>
            ) : null}
            {data.resume?.possible && !line.failed ? (
              <Tooltip label="Start your agent again in its last chat">
                <button type="button" className="voice-button primary" disabled={Boolean(actionBusy)} onClick={startAgain}>Continue</button>
              </Tooltip>
            ) : data.resume?.chat ? (
              <Tooltip label="Start your agent again in its chat">
                <button type="button" className="voice-button primary" disabled={Boolean(actionBusy)} onClick={startAgain}>Try again</button>
              </Tooltip>
            ) : (
              <Tooltip label="Copy prompt to reconnect your agent">
                <button type="button" className="voice-button" onClick={copyReconnect}><ToolIcon name={copied ? "done" : "copy"} />{copied ? "Copied. Paste it in your agent's chat" : "Copy prompt for your agent"}</button>
              </Tooltip>
            )}
          </span>
        ) : null}
        {line.state === "empty" && (canStart || signedOutTarget || (noAgentInstalled && onOpenAgentSettings)) ? (
          <span className="voice-answers">
            {canStart ? (
              <button type="button" className="voice-button primary" disabled={Boolean(actionBusy)} onClick={startHere} title={startProblem || "kino starts your agent app on this project"}>Start agent</button>
            ) : signedOutTarget ? (
              <button type="button" className="voice-button primary" onClick={openSignIn} title={`Sign in to ${signedOutTarget.label} (${signedOutTarget.signIn})`}>Sign in</button>
            ) : (
              <button type="button" className="voice-button primary" onClick={onOpenAgentSettings}>Set up agent</button>
            )}
          </span>
        ) : null}
        {/* What a background run said at the end: Reply opens the note box, and the note starts it again. */}
        {line.state === "said" ? (
          <span className="voice-answers">
            <Tooltip label="Answer with a note" shortcut="c">
              <button type="button" className="voice-button primary" onClick={() => onRun("note")} aria-keyshortcuts="c">Reply</button>
            </Tooltip>
          </span>
        ) : null}
        {/* An agent Continue started has no chat window to stop it in: Stop stays on its line (omitted when Chat's own Stop is open). */}
        {!chatOpen && (line.state === "starting" || (continuing(data) && (line.state === "working" || line.state === "idle"))) ? (
          <span className="voice-answers">
            <Tooltip label="Stop your agent">
              <button type="button" className="voice-button" disabled={Boolean(actionBusy)} onClick={stopAgain}>Stop</button>
            </Tooltip>
          </span>
        ) : null}
        {line.state === "ready" ? (
          <span className="voice-answers">
            <button type="button" className="voice-button primary" disabled={actionBusy === "open"} onClick={() => openFinishedRender(line.ready.job.id)}>Open</button>
            {onShare ? <button type="button" className="voice-button" onClick={onShare}>Make a link</button> : null}
          </span>
        ) : null}
        {usingText && USING_STATES.has(line.state) ? (
          <span className="voice-using" title={`Using: ${usingText}`}>
            <span className="voice-using-label">Using:</span> {usingText}
          </span>
        ) : null}
        {undoableTurn(data) && line.state !== "need" && line.state !== "ask" && line.state !== "render" && line.state !== "recording" ? (
          <span className="voice-tools">
            <Tooltip label="Undo the last turn" shortcut="u">
              <button type="button" className="voice-icon" onClick={() => onRun("undo")} aria-label="Undo the last turn" aria-keyshortcuts="u"><ToolIcon name="undo" />Undo</button>
            </Tooltip>
          </span>
        ) : null}
      </div>
    </section>
  );
}

/**
 * The foot line of a page that is not the stage: the frame at the playhead, small, and the
 * agent's line. A click goes back to the stage (`onStage`).
 */
export function PageFoot({ data, agent, now, scene, time, onStage }) {
  const nameOf = (id) => data.agents?.find((entry) => entry.id === id)?.name;
  const line = voiceLine(data, agent, now, nameOf);
  return (
    <Tooltip label="Back to your video" shortcut="F1" side="top">
      <button type="button" className={`page-foot is-${line.state}`} data-view="main" aria-keyshortcuts="F1" onClick={onStage} aria-label={`Back to the stage. ${line.text}`}>
        {scene && data.projectId ? <img src={frameUrl({ projectId: data.projectId, sceneId: scene.id, time, width: 192, rev: data.record?.revision, low: true })} alt="" draggable={false} /> : null}
        <span className="voice-line"><ToolIcon name={line.verb} /><span>{line.text}</span></span>
        {scene ? <span className="page-foot-time">{clock(time)}</span> : null}
      </button>
    </Tooltip>
  );
}

const capital = (words) => String(words).charAt(0).toUpperCase() + String(words).slice(1);
