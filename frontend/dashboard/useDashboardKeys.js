// Dashboard command-palette runner, keyboard action dispatcher, and window/Edit-menu listeners.
import { useCallback, useEffect, useMemo, useRef } from "react";
import { frameStart } from "./playbackClock.js";
import { keyTarget, movedNeedWords, needKey, noteRows, recommendedOption, seenImages, timelineRows } from "./state.js";
import { isTyping, keyAction } from "./keys.js";
import { listenForEditCommands } from "../desktopEdit.js";
import { runningRender } from "./topbar.js";
import { undoableTurn } from "./agentView.js";
import { noteCursorRows, noteGroups } from "./noteSpot.js";
import { markTimelineSeen } from "./timeline.jsx";
import { buildCommandItems, selectedProjectOf, STOP_ALWAYS_OFF } from "./dashboardCommands.js";

/**
 * Owns Cmd+K command execution, single-key dashboard actions, and global keydown / Edit-menu listeners.
 * Uses a single context ref so listeners mount once while always reading fresh closures and state.
 */
export function useDashboardKeys(ctx) {
  const ctxRef = useRef(ctx);
  ctxRef.current = ctx;

  const commandItems = useMemo(
    () => buildCommandItems({ holdOn: Boolean(ctx.data?.hold?.on), follow: ctx.follow }),
    [ctx.data?.hold?.on, ctx.follow],
  );

  const runCommand = useCallback((command) => {
    const c = ctxRef.current;
    c.setCommandOpen(false);
    switch (command.action) {
      case "shares": c.setShareOpen(true); return;
      case "projects": case "crew": case "inspire": case "library": case "settings": case "help": case "transcript": case "variants":
        c.setScreen({ name: command.action }); return;
      case "picks": c.setScreen({ name: "main" }); c.setPicksLater(null); return;
      case "try": c.setScreen({ name: "try" }); return;
      case "board": {
        const boardRound = [...(c.data?.agent?.stops?.rounds ?? [])].reverse().find((entry) => entry.kind === "board");
        c.setScreen(boardRound ? { name: "stop", id: boardRound.id } : { name: "board" });
        return;
      }
      case "turn":
        if (!c.data?.agent?.turns.some((entry) => entry.id === command.value)) { c.say(`There is no turn ${command.value}.`, true); return; }
        c.setScreen({ name: "turn", turn: command.value }); return;
      case "note": {
        const at = c.player.playing ? frameStart(c.player.time(), c.fps) : c.time;
        c.sendNote(command.value, { t: Math.round(at * 100) / 100, ...(c.scene ? { scene: c.scene.id } : {}) })
          .then((note) => c.say(`${note?.id ?? "Note"} queued.`)).catch(c.fail);
        return;
      }
      case "hold": c.toggleHold(command.value, command.note ?? ""); return;
      case "open": c.openProject(command.value); return;
      case "follow": c.setFollow((value) => !value); return;
      case "overlay": c.setOverlays((value) => ({ ...value, [command.value]: !value[command.value] })); return;
      case "boxes": c.toggleBoxes(); return;
      case "export": c.exportScene(command.value); return;
      case "cancel-render": c.cancelRender(); return;
      case "mark-seen": markTimelineSeen(); return;
      case "view": c.setAgentView(command.value); c.focusPane(2); return;
      case "theme": c.commandTheme(command.value); return;
      default: c.say("That command does nothing here.", true);
    }
  }, []);

  const run = useCallback((action) => {
    const c = ctxRef.current;
    if (action.startsWith("pane-")) {
      const rest = action.slice(5);
      c.focusPane(rest === "next" ? (c.pane % 3) + 1 : Number(rest));
      return;
    }
    if (action.startsWith("pick-")) { c.pickVariant(Number(action.slice(5)) - 1); return; }

    const screenName = c.screen.name;
    const lengths = {
      1: c.needs.length,
      3: c.data ? seenImages(c.data).length : 0,
      4: c.agentView === "log" ? c.turns.length : c.agentView === "notes" && c.data ? noteCursorRows(noteGroups(noteRows(c.data), c.data.agent?.stopped ?? [])).length : 0,
      5: timelineRows(c.scene).length,
    };
    const targetNeed = () => c.needs[keyTarget(c.needs, c.list === 1 && screenName === "main" ? c.cursors[1] : null)] ?? null;
    const undoTarget = () => {
      if (screenName === "turn") return c.screen.turn;
      if (c.list === 4 && c.agentView === "log" && c.turns[c.cursors[4]]) return c.turns[c.cursors[4]].id;
      if (c.checkpoint) return c.checkpoint.turn;
      return undoableTurn(c.data);
    };

    switch (action) {
      case "help": c.setScreen({ name: "help" }); return;
      case "stage": c.focusPane(1); return;
      case "crew": c.setScreen({ name: "crew" }); return;
      case "inspire": c.setScreen({ name: "inspire" }); return;
      case "library": c.setScreen({ name: "library" }); return;
      case "command": c.setCommandOpen(true); return;
      case "command-toggle": c.setCommandOpen((open) => !open); return;
      case "filter":
        c.setAgentView("log"); c.setFilterOpen(true); c.focusPane(c.phone ? 4 : 2);
        requestAnimationFrame(() => window.document.getElementById("log-filter")?.focus());
        return;
      case "safe": case "grid": c.setOverlays((value) => ({ ...value, [action]: !value[action] })); return;
      case "boxes": c.toggleBoxes(); return;
      case "zoom": c.setZoomed(true); return;
      case "unzoom": c.setZoomed(false); return;
      case "play":
        if (!c.scene) return;
        if (c.player.playing) c.stopPlaying(); else c.startPlaying();
        c.setCheckpoint(null); return;
      case "frame-back": case "frame-forward": {
        const stopped = c.stopPlaying();
        c.setView((value) => ({
          ...value,
          time: Math.max(0, Math.min(c.duration, Math.round(((stopped ?? Math.min(value.time, c.duration)) + (action === "frame-back" ? -1 : 1) / c.fps) * c.fps) / c.fps)),
        }));
        return;
      }
      case "mark-good": case "mark-bad": {
        if (!c.scene) return;
        const kind = action === "mark-good" ? "good" : "bad";
        const at = c.player.playing ? frameStart(c.player.time(), c.fps) : c.time;
        const entry = c.reactions.mark(kind, c.scene.id, at, c.player.playing);
        c.say(`${kind} mark at ${entry.playing ? `${entry.a} to ${entry.b}` : entry.b} s`);
        return;
      }
      case "turn-back": c.stepTurn(-1); return;
      case "turn-forward": c.stepTurn(1); return;
      case "scene-back": c.stepScene(-1); return;
      case "scene-forward": c.stepScene(1); return;
      case "note": c.startNote(); return;
      case "allow": case "allow-always": case "deny": case "deny-always": {
        if (screenName === "inspire" && c.inspireKeys.current) { c.inspireKeys.current(action.startsWith("allow") ? "allow" : "hold"); return; }
        const row = screenName === "main" ? targetNeed() : null;
        if (row && c.movedNeed.current === needKey(row) && (row.type === "approval" || action === "allow")) {
          c.movedNeed.current = null;
          c.say(movedNeedWords(row, action), true);
          return;
        }
        if (row?.type === "stop") { c.stopKeyOnMain(row.round, action); return; }
        if (row?.type === "judge") { c.setJudgeLater(null); return; }
        if (row?.type === "try") { if (action === "allow") c.setScreen({ name: "try" }); return; }
        if (row?.type === "material") {
          if (action === "allow") { c.answerMaterial(row.need, `option ${recommendedOption(row.need)}`); return; }
          c.say(`${row.need.id}: a picks option ${recommendedOption(row.need)}; the other answers are on its row in "needs you".`, true); return;
        }
        if (row?.type === "ideas") {
          if (action === "allow") { c.setScreen({ name: "inspire" }); return; }
          c.say(`${row.ideas.id} is answered on the inspire screen: press a to open it, then pick the ideas.`, true); return;
        }
        if (row?.type === "elsewhere") { c.say(`${row.round.id} waits in ${row.name}: press Enter on its row in "needs you" to open ${row.name}, then answer it there.`, true); return; }
        const approval = screenName === "approval" ? c.data?.approvals.find((entry) => entry.id === c.screen.id) : row?.approval;
        if (!approval || approval.status !== "pending") { c.say("Nothing is waiting for an answer.", true); return; }
        c.answer(approval.id, action.startsWith("allow") ? "allow" : "deny", action.endsWith("always"));
        return;
      }
      case "approval-note": c.approvalNoteRef.current?.focus(); return;
      case "stop-approve": case "stop-note": case "stop-redo": {
        if (action === "stop-note" && screenName === "main" && c.waitingStop) { c.focusStopNote(c.waitingStop.id); return; }
        if (c.waitingStop?.id !== c.screen.id) {
          c.say(c.waitingStop ? `${c.screen.id} is not waiting for an answer; ${c.waitingStop.id} waits now: press Esc, then Enter on ${c.waitingStop.id} in "needs you".` : `${c.screen.id} is not waiting for an answer.`, true);
          return;
        }
        if (action === "stop-note") c.focusStopNote(c.waitingStop.id);
        else c.pressStop(c.waitingStop, action === "stop-approve" ? "approve" : "redo");
        return;
      }
      case "stop-always-off": c.say(STOP_ALWAYS_OFF, true); return;
      case "stop-shot-note": c.openShotNote(); return;
      case "stop-shot-pick": if (c.waitingStop?.id === c.screen.id && c.waitingStop.kind === "board") c.say("Press j or k to pick a shot, then c to leave a note on it."); return;
      case "undo": { const turnId = undoTarget(); if (turnId) c.undo(turnId); else c.say("No agent turn has edits to revert.", true); return; }
      case "hold": c.toggleHold(); return;
      case "full-frame": c.setFull((value) => !value); return;
      case "export": if (runningRender(c.data)) c.setAgentView("session"); else c.exportScene(); return;
      case "transcript": c.setScreen({ name: "transcript" }); return;
      case "seen": markTimelineSeen(); return;
      case "cancel-render": c.cancelRender(); return;
      case "follow": c.setFollow((value) => { c.say(value ? "Follow agent off." : "Follow agent on: the stage goes to the agent's next edit."); return !value; }); return;
      case "duplicate": {
        const { project, inTrash } = selectedProjectOf(c.visibleProjectsRef.current, c.data?.projects, c.cursors.projects);
        if (!inTrash && project) c.projectAction("duplicate", project.id);
        return;
      }
      case "archive": {
        const { project, inTrash } = selectedProjectOf(c.visibleProjectsRef.current, c.data?.projects, c.cursors.projects);
        if (!inTrash && project) c.archive(project.id);
        return;
      }
      case "reject": c.rejectVariants(null); return;
      case "down": case "up": {
        const step = (action === "down" ? 1 : -1) * (screenName === "main" && c.list === 3 ? -1 : 1);
        if (screenName === "stop" || screenName === "board") c.stepShot(step);
        else if (screenName === "projects") c.moveCursor("projects", c.visibleProjectsRef.current?.items?.length ?? c.data?.projects.length ?? 0, step);
        else if (screenName === "variants") c.moveCursor("variants", c.choices.scenes.length, step);
        else if (screenName === "main" && c.list === 3) c.stepSeen(step);
        else if (screenName === "main" && c.list !== null && lengths[c.list] !== undefined) {
          c.moveCursor(c.list, lengths[c.list], step);
          if (c.list === 1) c.movedNeed.current = null;
        }
        return;
      }
      case "left": case "right":
        if (screenName === "main" && c.list === 3) c.stepSeen(action === "left" ? 1 : -1);
        return;
      case "open": {
        if (screenName === "projects") {
          const { project, inTrash } = selectedProjectOf(c.visibleProjectsRef.current, c.data?.projects, c.cursors.projects);
          if (!project) return;
          if (inTrash) c.restore(project.id); else c.openProject(project.id);
          return;
        }
        if (screenName === "variants") { c.pickVariant(c.cursors.variants); return; }
        if (screenName !== "main") return;
        if (c.list === 1 && c.needs[c.cursors[1]]) {
          const row = c.needs[c.cursors[1]];
          if (row.type === "stop") c.openStop(row.round);
          else if (row.type === "elsewhere") c.openProject(row.projectId);
          else if (row.type === "ideas") c.setScreen({ name: "inspire" });
          else if (row.type === "judge") c.setJudgeLater(null);
          else if (row.type === "try") c.setScreen({ name: "try" });
          else if (row.type === "material") c.say(`${row.need.id}: a picks option ${recommendedOption(row.need)}; click a chip on its row for another answer.`);
          else c.setScreen({ name: "approval", id: row.approval.id });
        }
        if (c.list === 3) { const image = c.data && seenImages(c.data)[c.cursors[3]]; if (image) c.setEnlarged((value) => (value === image.file ? null : image.file)); }
        if (c.list === 4 && c.agentView === "log" && c.turns[c.cursors[4]]) {
          const id = c.turns[c.cursors[4]].id;
          c.setExpanded((value) => (value.includes(id) ? value.filter((entry) => entry !== id) : [...value, id]));
          c.selectTurn(id);
        }
        if (c.list === 4 && c.agentView === "notes" && c.data) {
          const row = noteCursorRows(noteGroups(noteRows(c.data), c.data.agent?.stopped ?? []))[c.cursors[4]];
          if (row?.type === "note" && row.note.status === "addressed") c.noteAct({ action: "resolve", id: row.id }, `${row.id} done.`);
        }
        if (c.list === 5) { const row = timelineRows(c.scene)[c.cursors[5]]; if (row) c.selectLayer(c.selectedLayer === row.id ? null : row.id); }
        return;
      }
      case "back":
        if (c.commandOpen) { c.setCommandOpen(false); return; }
        if (c.draft && window.document.activeElement === c.noteRef.current) { c.setDraft(null); c.say("Note discarded."); c.noteRef.current.blur(); c.focusPane(c.phone ? 4 : 2); return; }
        if (isTyping(window.document.activeElement)) { window.document.activeElement.blur(); return; }
        if (c.rejecting) { c.setRejecting(false); return; }
        if (screenName !== "main") { c.setScreen({ name: "main" }); return; }
        if (c.filterOpen || c.filter) { c.setFilter(""); c.setFilterOpen(false); return; }
        if (c.enlarged) { c.setEnlarged(null); return; }
        if (c.point) { c.pointAt(null); return; }
        if (c.checkpoint) { c.setCheckpoint(null); c.say("Showing now."); return; }
        if (c.selectedLayer) { c.selectLayer(null); return; }
        if (c.listOpen && !c.phone && !c.wide) { c.setListOpen(false); c.focusPane(1); return; }
        if (c.zoomed) c.setZoomed(false);
        return;
      default:
    }
  }, []);

  useEffect(() => {
    function onKeyDown(event) {
      if (event.defaultPrevented) return;
      const c = ctxRef.current;
      const active = window.document.activeElement;
      const typing = isTyping(active);
      if (c.confirm) {
        if (typing || event.metaKey || event.ctrlKey || event.altKey) return;
        if (event.key === "Escape" || event.key === "n") { event.preventDefault(); c.setConfirm(null); }
        else if (event.key === "y") { event.preventDefault(); const { run: yes } = c.confirm; c.setConfirm(null); yes(); }
        return;
      }
      const idle = !active || active === window.document.body || Boolean(active.matches?.("section.screen"));
      const shot = Boolean(active?.closest?.("article.board-shot[data-notes]"));
      const row = Boolean(active?.matches?.("article.board-shot[data-notes]"));
      const action = keyAction(event, { screen: c.commandOpen ? "command" : c.screen.name, typing, idle, shot, row });
      if (!action) return;
      if ((action === "left" || action === "right") && !(c.screen.name === "main" && c.list === 3)) return;
      if ((event.key === "Enter" || event.key === " ") && active && active !== window.document.body && active.matches?.("button, a, summary, input, select, [role=slider], [role=tab]")) return;
      if (action === "approval-note" && !c.approvalNoteRef.current) return;
      if (action === "stop-note" && !c.stopNoteRef.current) return;
      event.preventDefault();
      run(action);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [run]);

  useEffect(() => listenForEditCommands((action) => {
    const c = ctxRef.current;
    if (c.confirm) return;
    if (c.screen.name === "settings" || c.screen.name === "projects") return;
    if (action === "undo") run("undo");
    else c.say("Redo works in text fields. To bring back a reverted turn, send the agent a note.");
  }), [run]);

  return { run, runCommand, commandItems };
}
