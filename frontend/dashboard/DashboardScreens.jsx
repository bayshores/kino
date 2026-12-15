// Secondary screens router, phone stack layout, note composers, and error boundaries for Dashboard.jsx.
import React from "react";
import { Tooltip } from "./tooltip.jsx";
import { ToolIcon } from "./voice.jsx";
import { clock, cut } from "./format.js";
import { otherStops, rangeText } from "./state.js";
import { theAgent } from "./agentLabels.js";
import { noteReader, readerLine } from "./noteSpot.js";
import { askForNotifications } from "./notify.js";
import { BriefCard } from "./brief.jsx";
import { BriefScreen } from "./briefPage.jsx";
import { ApprovalCard, ApprovalScreen, HelpScreen, ProjectsScreen, TranscriptScreen, TurnScreen, VariantsScreen } from "./screens.jsx";
import { SettingsScreen } from "./settings.jsx";
import { StopCard, StopDone, StopElsewhere, StopScreen, StopsCard, StopSettings } from "./stops.jsx";
import { BoardScreen } from "./board.jsx";
import { TryScreen } from "./tries.jsx";
import { LibraryScreen } from "./library.jsx";
import { CrewScreen } from "./crew.jsx";
import { InspireScreen } from "./inspire.jsx";
import { useNow } from "./useDashboardData.js";

/** Leaf component for the message-box reader hint so relative time updates locally. */
export function MessageHint({ data }) {
  const now = useNow(10_000);
  return <p className="message-hint">{readerLine(noteReader(data, now))}</p>;
}

/** Phone note composer rendered inside the log pane's notes tab. */
export function PhoneNoteComposer({ draft, sceneLayers, noteRef, onChange, onSubmit, onDiscard }) {
  return (
    <form className="note-form" aria-label="New note" onSubmit={(event) => { event.preventDefault(); onSubmit(); }}>
      <label htmlFor="note-text">note at {clock(draft.time)}{draft.area ? `, area ${draft.area.x},${draft.area.y} ${draft.area.width}×${draft.area.height}` : ""}</label>
      <textarea id="note-text" ref={noteRef} value={draft.text} maxLength={2000} placeholder="What should the agent change? Enter sends, Shift+Enter is a new line."
        onChange={(event) => onChange({ ...draft, text: event.target.value })}
        onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); onSubmit(); } }} />
      <div className="row">
        <label><input type="checkbox" checked={draft.urgent} onChange={(event) => onChange({ ...draft, urgent: event.target.checked })} /> urgent</label>
        <label htmlFor="note-layer">layer</label>
        <select id="note-layer" value={draft.layer ?? ""} onChange={(event) => onChange({ ...draft, layer: event.target.value || null })}>
          <option value="">none</option>
          {sceneLayers.map((layer) => <option key={layer.id} value={layer.id}>{cut(layer.name || layer.id, 24)}</option>)}
        </select>
        <button type="submit" className="tb tb-box tb-accent">[<span className="key">Enter</span>] send</button>
        <button type="button" className="tb tb-box" onClick={onDiscard}>[<span className="key">Esc</span>] discard</button>
      </div>
    </form>
  );
}

/** Desktop note field under the frame, in place of the agent's voice line while drafting a note. */
export function StageNoteField({ draft, sceneLayers, noteRef, onChangeText, onSubmit, onDiscard }) {
  const layerName = (id) => sceneLayers.find((layer) => layer.id === id)?.name || id;
  const about = draft.layer ? layerName(draft.layer) : draft.area ? "this spot" : "the whole frame";
  const when = draft.range ? rangeText(draft.range) : clock(draft.time);
  return (
    <form className="note-field" aria-label="New note" onSubmit={(event) => { event.preventDefault(); onSubmit(); }}>
      <div className="note-field-box">
        <ToolIcon name="notes" />
        <textarea id="note-text" ref={noteRef} rows={1} value={draft.text} maxLength={2000} aria-label={`Note at ${when} about ${about}`} aria-describedby={draft.layer || draft.area ? undefined : "note-field-hint"}
          placeholder={draft.layer ? `What should change in ${about}?` : "What should change here?"}
          onChange={(event) => onChangeText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); onSubmit(event.metaKey || event.ctrlKey); }
            if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onDiscard(); }
          }} />
        {draft.layer || draft.area ? null : <span className="note-field-hint" id="note-field-hint">Drag on the frame to mark a spot</span>}
        <span className="note-field-at"><ToolIcon name="pin" />{when}{draft.layer ? <span className="note-field-layer">{cut(about, 18)}</span> : null}</span>
        <Tooltip label="Drop this note" shortcut="Esc">
          <button type="button" className="voice-icon" onClick={onDiscard} aria-keyshortcuts="Escape" aria-label="Drop this note"><ToolIcon name="x" /></button>
        </Tooltip>
        <Tooltip label="Send note (Cmd+Enter marks urgent)" shortcut="Enter">
          <button type="submit" className="note-field-send" aria-keyshortcuts="Enter" aria-label="Send the note"><ToolIcon name="up" /></button>
        </Tooltip>
      </div>
    </form>
  );
}

/** Fallback desktop message box shown under non-Chat history views. */
export function FallbackMessageBox({ data, messageTo, messageText, onChangeText, onSend }) {
  return (
    <form className="message-box" aria-label={`Message ${messageTo}`} onSubmit={(event) => { event.preventDefault(); onSend(); }}>
      <div className="message-field">
        <textarea id="message-text" rows={1} value={messageText} maxLength={2000} aria-label={`Message ${messageTo}`}
          placeholder="Message Agent"
          onChange={(event) => onChangeText(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); onSend(event.metaKey || event.ctrlKey); } }} />
        <Tooltip label="Send message" shortcut="Enter" side="top">
          <button type="submit" className="tb message-send" aria-label="Send">↵</button>
        </Tooltip>
      </div>
      <MessageHint data={data} />
    </form>
  );
}

/** Stacked phone layout for the main screen: waiting cards, stage, brief/stops, and log pane. */
export function PhoneMainStack({
  data, waiting, waitingStop, stopCard, recentLine, pending, approvalNotes, busy, now,
  stage, brief, stopLines, sections, log,
  onSetApprovalNote, onAnswer, onReopenStop, onKeepAsking, onDismissRecentStop, onOpenProject, onToggleSection,
}) {
  return (
    <main className="phone-stack" aria-label="Dashboard" inert={waiting}>
      {waitingStop ? <StopCard key={waitingStop.id} {...stopCard(waitingStop)} compact />
        : recentLine ? <StopDone row={recentLine} onReopen={onReopenStop} onKeepAsking={onKeepAsking} onDismiss={onDismissRecentStop} /> : null}
      {otherStops(data).map((entry) => <StopElsewhere key={`${entry.projectId}/${entry.round.id}`} entry={entry} onOpen={onOpenProject} />)}
      {pending.map((approval) => (
        <ApprovalCard key={approval.id} approval={approval} compact busy={busy.approval} now={now} note={approvalNotes[approval.id] ?? ""}
          onNote={(text) => onSetApprovalNote(approval.id, text)} onAnswer={onAnswer} />
      ))}
      {stage}
      {brief.startedWithout ? null : <BriefCard rows={brief} open={sections.brief} onToggle={() => onToggleSection("brief")} />}
      {stopLines.length ? <StopsCard rows={stopLines} open={sections.stops} onToggle={() => onToggleSection("stops")}
        onReopen={onReopenStop} onKeepAsking={onKeepAsking} /> : null}
      {log}
    </main>
  );
}

/** Renders the active full-screen view (Projects, Settings, Turn, Variants, Crew, Library, Inspire, etc.). */
export function SecondaryScreen({
  session, screen, data, projectId, doc, revision, time, now, phone, still, waiting, busy, updates = null,
  cursors, setCursors, visibleProjectsRef, notificationState, setNotificationState,
  choices, rejecting, approvalNotes, setApprovalNotes, approvalNoteRef,
  stopLines, waitingStop, stopCard, brief, inspireKeys,
  onSetScreen, onOpenProject, onNewVideo, onProjectAction, onArchive, onRestore, onSaveSettings, onThemeChange,
  onUndo, onPickVariant, onRejectVariants, onAnswer, onReopenStop, onKeepAsking, onToggleHold,
  onConfirm, say, fail, onWatchAgent, onLeftForAgent, onStartWithPrompt, onSendNote, onStartNote,
  onDropFiles, onCancelRender, onOpenRender,
}) {
  const back = () => onSetScreen({ name: "main" });
  const screens = {
    projects: () => <ProjectsScreen data={data} cursor={cursors.projects} onCursor={(index) => setCursors((value) => ({ ...value, projects: index }))} onOpen={onOpenProject}
      onNewVideo={onNewVideo} onDuplicate={(id) => onProjectAction("duplicate", id)} onArchive={onArchive} onRestore={onRestore} onBack={back} visibleRef={visibleProjectsRef} busy={busy.project} />,
    settings: () => <SettingsScreen data={data} now={now} notificationState={notificationState} phone={phone} openExternalMcp={Boolean(screen.externalMcp)} onScreen={(name) => onSetScreen({ name })} updates={updates}
      onThemeChange={onThemeChange}
      onAskNotifications={async () => setNotificationState(await askForNotifications())}
      onSave={onSaveSettings} stops={<StopSettings settings={data.settings} onSave={onSaveSettings} />}
      onClearCache={async () => { try { const value = await session.actions.clearCache(); say("Frame cache cleared."); return value; } catch (cause) { fail(cause); return null; } }}
      onClearRenderCache={async () => { try { const value = await session.actions.clearRenderCache(); say(value.inUse ? `Render cache cleared; ${value.inUse} in use now stayed.` : "Render cache cleared."); return value; } catch (cause) { fail(cause); return null; } }} />,
    turn: () => <TurnScreen data={data} turnId={screen.turn} time={time} onUndo={onUndo} />,
    variants: () => <VariantsScreen data={data} choices={choices} time={time} cursor={cursors.variants} onCursor={(index) => setCursors((value) => ({ ...value, variants: index }))}
      onPick={onPickVariant} rejecting={rejecting} onReject={onRejectVariants} />,
    approval: () => <ApprovalScreen approval={data.approvals.find((entry) => entry.id === screen.id)} now={now} busy={busy.approval} onAnswer={onAnswer}
      note={approvalNotes[screen.id] ?? ""} onNote={(text) => setApprovalNotes((value) => ({ ...value, [screen.id]: text }))} noteRef={approvalNoteRef} />,
    stop: () => <StopScreen id={screen.id} row={stopLines.find((row) => row.key === screen.id) ?? null} onReopen={onReopenStop} onKeepAsking={onKeepAsking}
      {...(waitingStop?.id === screen.id ? { ...stopCard(waitingStop), focusNote: Boolean(screen.mode) } : { round: null, projectId })} />,
    crew: () => <CrewScreen data={data} now={now} hold={Boolean(data.hold?.on)} still={still} onHold={onToggleHold} onBack={back} onHelp={() => onSetScreen({ name: "help" })}
      onInspire={() => onSetScreen({ name: "inspire" })} onConfirm={onConfirm} say={say} fail={fail} onWatch={(agent) => onWatchAgent(agent, theAgent(agent.name))} />,
    board: () => <BoardScreen projectId={projectId} document={doc} revision={revision} />,
    try: () => <TryScreen projectId={projectId} tries={data.agent?.tries ?? null} shots={doc?.board?.shots ?? []} onBack={back}
      onAnswer={(round, pick, note = "") => session.actions.act("notes", { action: "try", project: projectId, round: round.id, pick, ...(note ? { note } : {}) }).then((reply) => { if (reply.isError) say(reply.text, true); else onLeftForAgent(); }, fail)} />,
    library: () => <LibraryScreen document={doc} projectId={projectId} shots={doc?.board?.shots ?? []} onStartWithPrompt={onStartWithPrompt}
      onSend={async (text) => { try { await onSendNote(text); say("Sent to the agent."); } catch (cause) { fail(cause); throw cause; } }} />,
    inspire: () => <InspireScreen data={data} projectId={projectId} now={now} onBack={back} say={say} keysRef={inspireKeys} still={still} />,
    brief: () => <BriefScreen data={data} brief={brief} document={doc} onNote={onStartNote} onAddFiles={onDropFiles} onReopen={onReopenStop} onKeepAsking={onKeepAsking}
      onCancelRender={onCancelRender} onOpenRender={onOpenRender} busy={busy} />,
    help: () => <HelpScreen />,
    transcript: () => <TranscriptScreen data={data} />,
  };

  return (
    <main className={`screen-wrap is-${screen.name}`} style={{ minHeight: 0, overflow: "auto" }} inert={waiting}>
      <PaneBoundary name={screen.name} key={screen.name}>{(screens[screen.name] ?? screens.help)()}</PaneBoundary>
    </main>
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
