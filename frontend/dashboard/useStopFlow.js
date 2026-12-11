// Approval, stop, storyboard shot-note, and material-question state and actions for Dashboard.jsx.
import { useCallback, useRef, useState } from "react";
import * as server from "./api.js";
import { cut } from "./format.js";
import { openTryOf, stopAnswer, stopAnswered } from "./state.js";
import { directionWords } from "./boardRows.js";
import { STOP_ALWAYS_OFF } from "./dashboardCommands.js";

/** Manages waiting approvals, stop cards, storyboard notes, and material-question answers. */
export function useStopFlow({ projectId, doc, data, busy, setScreen, setConfirm, say, fail, withBusy, leftForAgent, focusStop }) {
  const [approvalNotes, setApprovalNotes] = useState({});
  const [stopNotes, setStopNotes] = useState({});
  const [shotNotes, setShotNotes] = useState({});
  const [callNos, setCallNos] = useState({});
  const approvalNoteRef = useRef(null);
  const stopNoteRef = useRef(null);

  const noteKey = (id) => `${projectId}/${id}`;
  const stopNote = (id) => stopNotes[noteKey(id)] ?? { text: "", mode: "notes" };
  const setStopNote = (id, note) => setStopNotes((value) => ({ ...value, [noteKey(id)]: note }));
  const focusNoteField = () => {
    if (stopNoteRef.current) stopNoteRef.current.focus();
    else requestAnimationFrame(() => stopNoteRef.current?.focus());
  };

  const focusStopNote = (id) => {
    setStopNotes((value) => {
      const note = value[noteKey(id)] ?? { text: "", mode: "notes" };
      return { ...value, [noteKey(id)]: { text: note.text, mode: note.text.trim() ? note.mode : "notes" } };
    });
    focusNoteField();
  };

  const answer = useCallback(async (id, decision, always = false) => {
    await withBusy("approval", async () => {
      try {
        const { approval } = await server.answerApproval(id, { decision, always, note: approvalNotes[id] ?? "" });
        setApprovalNotes((value) => ({ ...value, [id]: "" }));
        leftForAgent();
        const rule = always ? `, from now on always ${decision}` : "";
        if (approval.result?.isError) say(`${id} allowed${rule}, but the call failed: ${cut(approval.result.text, 120)}. The agent is told in its next answer.`, true);
        else say(`${id} ${approval.status}${rule}${approval.result ? `: ${cut(approval.result.text, 120)}` : ""}. The agent is told in its next answer.`);
      } catch (cause) { fail(cause); }
    });
  }, [approvalNotes, say, fail, leftForAgent, withBusy]);

  const answerMaterial = useCallback((need, value) => {
    withBusy("approval", async () => {
      try {
        const reply = await server.act("notes", { action: "needs", project: projectId, id: need.id, answer: value });
        if (reply.isError) say(reply.text, true);
        else { leftForAgent(); say(`${need.id}: ${value}. The agent is told in its next answer.`); }
      } catch (cause) { fail(cause); }
    });
  }, [projectId, say, fail, leftForAgent, withBusy]);

  const pressStop = useCallback(async (round, press) => {
    const key = `${projectId}/${round.id}`;
    const note = stopNotes[key] ?? { text: "", mode: "notes" };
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
  }, [projectId, stopNotes, shotNotes, callNos, say, fail, withBusy, focusStop]);

  const setShotNote = (id, shot, note) => setShotNotes((value) => {
    const notes = { ...(value[noteKey(id)] ?? {}) };
    if (note) notes[shot] = note; else delete notes[shot];
    return { ...value, [noteKey(id)]: notes };
  });

  const openShotNote = () => {
    const row = window.document.activeElement?.closest?.("article.board-shot[data-notes]");
    if (!row) return;
    const field = window.document.getElementById(`board-note-${row.dataset.shot}`);
    if (field) field.focus(); else row.querySelector("[data-note-open]")?.click();
  };

  const stepShot = (step) => {
    const panel = window.document.querySelector("article.board-shot");
    if (!panel) return;
    if (window.document.activeElement?.closest?.("article.board-shot")) panel.querySelector(step > 0 ? "[data-shot-next]" : "[data-shot-prev]")?.click();
    requestAnimationFrame(() => window.document.querySelector("article.board-shot")?.focus());
  };

  const openStop = (round, mode = null) => {
    if (mode) setStopNotes((value) => ({ ...value, [noteKey(round.id)]: { text: value[noteKey(round.id)]?.text ?? "", mode } }));
    setScreen({ name: "stop", id: round.id, ...(mode ? { mode } : {}) });
  };

  const stopKeyOnMain = (round, action) => {
    if (action.endsWith("always")) { say(STOP_ALWAYS_OFF, true); return; }
    if (action === "deny") { openStop(round, "redo"); return; }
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
  }, [projectId, setConfirm, say, fail, focusStop]);

  const keepAsking = useCallback(async () => {
    await withBusy("stop", async () => {
      try {
        await server.keepAsking(projectId);
        say("The rough, color and sound stops ask again for this video. The agent is told with its next call.");
      } catch (cause) { fail(cause); }
    });
  }, [projectId, say, fail, withBusy]);

  const stopCard = (round) => ({
    round, document: doc, projectId, note: stopNote(round.id), noteRef: stopNoteRef, busy: busy.stop,
    onNote: (note) => setStopNote(round.id, note), onPress: (press) => pressStop(round, press),
    shotNotes: shotNotes[noteKey(round.id)] ?? {}, onShotNote: (shot, note) => setShotNote(round.id, shot, note),
    noCalls: callNos[noteKey(round.id)] ?? [],
    trying: data ? openTryOf(data) : null, onTry: () => setScreen({ name: "try" }),
    onCallNo: (call, no) => setCallNos((value) => {
      const entries = (value[noteKey(round.id)] ?? []).filter((entry) => entry !== call);
      return { ...value, [noteKey(round.id)]: no ? [...entries, call] : entries };
    }),
  });

  return {
    approvalNotes, setApprovalNotes, approvalNoteRef, stopNoteRef,
    answer, answerMaterial, focusStopNote, pressStop,
    openShotNote, stepShot, openStop, stopKeyOnMain, reopenStop, keepAsking, stopCard,
  };
}
