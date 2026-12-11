// Notes verb, history, picks, reactions, publish, judge, try, radio, ask, always, and crew notes.
import { copyFile } from "node:fs/promises";
import path from "node:path";
import { NOTES_ACTIONS } from "./actions.mjs";
import { markReactionsRead, reactionLines, reactionMarks, recordReactions } from "./reactions.mjs";
import { parseDocument } from "../../engine/model.js";
import { mergeDocuments } from "../../engine/documentMerge.js";
import { assignCodes, closest, createResolver } from "./refs.mjs";
import { refName, sec } from "./describe.mjs";
import { stopWaitReply } from "./stops.mjs";
import { stepRows, stepsTable } from "./step-log.mjs";
import { sceneSoundClips, soundMixArgs, soundMixDuration } from "../export.mjs";
import { runExportProcess } from "../export-process.mjs";
import { buildVersions, radioCache, radioKey, radioLines, radioQuestion, songMarks } from "./radio.mjs";
import { makeTempFolder, removeTempFolder } from "../temp-folders.mjs";
import { answerText as roundAnswerText, questionAnswer, triesView } from "./tries.mjs";
import { resultText, roundView } from "./judge.mjs";
import { SITTING_PICKS } from "./picks.mjs";
import { sketchTail } from "./sketch-step.mjs";
import { platformsFor, sourcesOf } from "../publish.mjs";
import { notesPublishText, swapCalls } from "./publish-options.mjs";
import { platformsNamed } from "../../engine/platforms.js";
import { CrewError } from "./crew.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, ASK_WAIT_MS, compact, keptNames, plural, RADIO_WAIT_MS, replyHint, SKETCH_WAIT_MS } from "./service-help.mjs";

export function createServiceNotes(ctx) {
  const { agentDirectory, agentState, appSeenWithin, beatAnalysis, byYou, caller, deps, judge, now, picks, store, tries } = ctx;
  // ---- approvals (plan §5.7, decision D3) --------------------------------------------------
  // `kinds` lists what this call does that may need your approval ({kind, summary, targets?}).
  // `targets` are the ids of the scenes or projects a delete removes, as the summary names them.
  // Returns null to go ahead, or the answer for the agent: {status:"awaiting_approval", id} at
  // once (the agent never waits on a blocked call). Throws when your rules deny it. Calls made
  // from the dashboard (meta.reviewed) go ahead. The approved call itself (meta.approved, with
  // the targets you saw in meta.approvedTargets) goes ahead only as far as you approved it: if
  // it would now delete a scene or project the approval did not name, it asks again.
  // `rev` is the revision a render draws. The request names it, and the approved render runs
  // only on that revision: after an edit it asks again, so it never draws one you did not see.
  // notes {action:"judge"}: the agent starts a blind round (the counts arrive in its inbox); the
  // person's picks come from the dashboard as {action:"judge", round, pair, pick}.
  async function notesJudge(record, input, meta) {
    const projectId = record.document.id;
    if (input.pick !== undefined || input.pair !== undefined) {
      if (meta.by !== "you") throw new AgentError("bad_input", "Only the person picks, on the dashboard: the round is blind. Keep working; the counts arrive in your inbox.");
      let round;
      try { round = await judge.pick(projectId, { id: String(input.round ?? ""), n: Number(input.pair), pick: input.pick }); }
      catch (error) { throw new AgentError("bad_input", error.message); }
      return ctx.done(projectId, { text: `${round.id} pair ${input.pair}: ${input.pick}${round.status === "done" ? " · done" : ""}`, data: { judge: roundView(round) } });
    }
    if (!(await judge.hasSaved(projectId)))
      throw new AgentError("bad_input", `judge needs a saved reference: ${ctx.saveReference(await ctx.findSearchFor(projectId))}.`);
    const { round, existing } = await judge.start(record, { by: meta.by === "you" ? "you" : "agent" });
    const text = existing && round.status === "done" ? resultText(round)
      : `judge ${round.id} ${existing ? "is already" : "started"} for rev ${round.rev}: the person picks blind on the dashboard; the counts arrive in your inbox. Keep working.`;
    return ctx.done(projectId, { text, data: { id: round.id, rev: round.rev, status: round.status } });
  }

  // notes {action:"try", question, at, options:[{name, ops}], scene?, topic?, later?}: the agent
  // asks the person to pick one version of a moment (tries.mjs); the person's answer comes from
  // the dashboard as {action:"try", round, pick, note?} and reaches the agent's inbox.
  async function notesTry(record, input, meta) {
    const projectId = record.document.id;
    if (input.pick !== undefined || input.round !== undefined) {
      if (meta.by !== "you") throw new AgentError("bad_input", "Only the person picks, on the dashboard. Keep working; their pick arrives in your inbox.");
      let round;
      try { round = await tries.answer(projectId, { id: String(input.round ?? ""), pick: input.pick, note: input.note }); }
      catch (error) { throw new AgentError("bad_input", error.message); }
      return ctx.done(projectId, { text: `${round.id}: ${round.pick}`, data: { tries: triesView(await agentState.read(projectId)) } });
    }
    let round;
    try { round = await tries.start(record, input, { by: meta.by === "you" ? "you" : "agent" }); }
    catch (error) { throw new AgentError("bad_input", error.message, { safeToRetry: true }); }
    if (round.sketch) {
      // Sketches render now, one after another; the receipt sets their numbers side by side.
      await Promise.race([round.rendered, new Promise((resolve) => setTimeout(resolve, SKETCH_WAIT_MS).unref())]);
      const lines = await tries.sketchReceipt(projectId, round.id);
      const head = `sketches ${round.id}: ${round.options.length} of ${round.to - round.from > 0 ? Math.round((round.to - round.from) * 100) / 100 : 0} s (${round.from} to ${round.to} s) with sound${round.options.some((option) => option.treatment) ? `, treatments ${round.options.map((option) => option.treatment).join(", ")}` : ""}`;
      const tail = sketchTail({ appSeen: appSeenWithin(), treatments: round.options.some((option) => option.treatment) });
      const text = lines ? [`${head}:`, ...lines, tail].join("\n") : `${head}: still rendering; their numbers reach your inbox when ready. ${tail}`;
      return ctx.done(projectId, { text, data: { id: round.id, rev: round.rev, sketch: true, options: round.options.map((option) => ({ letter: option.letter, treatment: option.treatment })) } });
    }
    const text = `try ${round.id} started: ${round.options.length} options of ${round.from} to ${round.to} s render one by one; the person picks on the dashboard and the pick arrives in your inbox (with the ops to apply). Keep working on other parts.`;
    return ctx.done(projectId, { text, data: { id: round.id, rev: round.rev, status: round.status, options: round.options.map((option) => option.letter) } });
  }

  // The song layer of a scene: its first audio layer that is not a sound effect (kino's own are named sfx-),
  // the board's music layer first. null without one.
  function radioSongOf(document, scene = null) {
    const scenes = scene ? [scene] : document.scenes.filter((each) => !each.isComponent);
    for (const each of scenes) {
      const audio = (each.layers ?? []).filter((layer) => layer.type === "audio" && layer.src && !/^sfx-/.test(String(layer.id)));
      const layer = audio.find((entry) => entry.id === document.board?.music) ?? audio[0];
      if (layer) return { scene: each, layer };
    }
    return null;
  }

  // One version's audio as an m4a (agent/radio.mjs): the scene's sound mixed as an export mixes it
  // (sceneSoundClips, soundMixArgs), then AAC. Kept by revision and ops in <agent>/radio-cache (12 files a project, oldest first out).
  async function renderRadioClip(record, version, seconds, sceneId, outputPath) {
    const cache = radioCache(path.join(agentDirectory, "radio-cache", encodeURIComponent(record.document.id)), { copy: copyFile });
    const key = radioKey(record.revision, version, seconds);
    if (await cache.take(key, outputPath)) return;
    const scene = version.document.scenes.find((each) => each.id === sceneId) ?? version.document.scenes[0];
    const duration = soundMixDuration(scene, 30);
    const directory = await makeTempFolder("kino-mix-");
    try {
      const clips = await sceneSoundClips(scene, { mediaRoot: deps.mediaRoot, directory, duration });
      const wav = path.join(directory, "mix.wav");
      const args = soundMixArgs(clips, duration, wav);
      if (!args) throw new Error("nothing is heard in this version");
      const ffmpeg = process.env.KINO_FFMPEG ?? process.env.OPEN_MOTION_FFMPEG ?? "ffmpeg";
      await runExportProcess(ffmpeg, args);
      await runExportProcess(ffmpeg, ["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i", wav, "-c:a", "aac", "-b:a", "160k", "-f", "ipod", outputPath]);
      await cache.keep(key, outputPath).catch(() => {});
    } finally { await removeTempFolder(directory); }
  }

  // notes {action:"radio", length?, scene?, recommend?}: the sound-first step. Builds 2 or 3 audio-only
  // versions of the soundtrack (agent/radio.mjs) on copies of the project, renders each once and asks
  // the person to pick one blind in the app (a question round of audio tiles). {apply: "T3"} applies
  // the picked version (or the recommended one under "your call") to the project: its song layers,
  // song moves and sound effects, with its cut points as the cues song-* the picture follows.
  async function notesRadio(record, input, meta) {
    if (meta.by === "you") throw new AgentError("bad_input", "The agent builds the soundtracks; the person picks one in the app.");
    const projectId = record.document.id;
    if (input.apply !== undefined) return radioApply(record, input);
    const found = radioSongOf(record.document, input.scene === undefined ? null : record.document.scenes.find((each) => each.id === input.scene || each.name === input.scene));
    if (!found) throw new AgentError("bad_input", 'radio needs a song in the video: import one first (library {topic:"soundtrack"} searches Creative Commons music, or library {topic:"music"} lists built-in tracks).', { safeToRetry: true });
    const { scene, layer } = found;
    const length = input.length === undefined ? null : Number(input.length);
    if (length !== null && !(length >= 5 && length <= 600)) throw new AgentError("bad_input", "length is the video's length in seconds, 5 to 600.");
    const seconds = length ?? scene.duration;
    // The same revision, scene, length and recommendation with the round still open: show that round again (no build, no render).
    const askKey = `${record.revision}|${scene.id}|${seconds}|${input.recommend ? String(input.recommend).toUpperCase() : ""}`;
    const open = await tries.openRadio(projectId, askKey);
    if (open) {
      const text = [`radio edit ${open.id} (already open, nothing rebuilt): ${open.options.length} audio-only soundtracks of ${Math.round(seconds)} s:`, ...open.options.map((option) => option.summary),
        `Wait for the person's pick: notes {action:"ask", id:"${open.id}"}. "Your call" takes ${open.recommend}. Then notes {action:"radio", apply:"${open.id}"}.`].join("\n");
      return ctx.done(projectId, { text, nextCall: nextOf("notes", { action: "ask", id: open.id }), data: { id: open.id, status: "waiting", reused: true } });
    }
    // fit_music measures the song and keeps what it measured (the beats, the shape), which the music map reads.
    let map = Object.values(await ctx.musicMapsFor(scene, { measure: false }))[0];
    if (!map) {
      await ctx.documentWith(record, [{ op: "detect_beats", layer: layer.name ?? layer.id }, { op: "fit_music", layer: layer.name ?? layer.id, plan: "stretch" }]).catch(() => {});
      map = Object.values(await ctx.musicMapsFor(scene, { measure: true }))[0];
    }
    if (!map) throw new AgentError("bad_input", `kino could not measure the song on ${layer.name ?? layer.id}: import it again or use another.`);
    const { versions, skipped } = await buildVersions({ record, scene, layer: layer.name ?? layer.id, map, seconds, documentWith: (rec, ops) => ctx.documentWith(rec, ops),
      before: length !== null && length !== scene.duration ? [{ op: "update_scene", scene: scene.id, properties: { duration: length } }] : [] });
    if (versions.length < 2) throw new AgentError("bad_input", `only ${versions.length} soundtrack could be built (${skipped.join("; ") || "no other structure fits this song"}): the song is too short or too even for a choice; go on with the song as it is.`);
    let made;
    const ask = radioQuestion(versions, input.recommend ? String(input.recommend).toUpperCase() : null);
    try { made = await tries.ask(record, ask, { by: "agent", radio: { versions, key: askKey, render: (version, outputPath) => renderRadioClip(record, version, seconds, scene.id, outputPath) } }); }
    catch (error) { throw error.code === "queue_full" ? new AgentError("queue_full", error.message) : new AgentError("bad_input", error.message, { safeToRetry: true }); }
    const round = made.rounds[0];
    await Promise.race([made.rendered, new Promise((resolve) => setTimeout(resolve, RADIO_WAIT_MS).unref())]);
    // A version whose audio could not be made says why on its tile and here.
    const failed = ((await agentState.read(projectId)).tries ?? []).find((entry) => entry.id === round.id)?.options.filter((option) => option.clip?.error) ?? [];
    const text = [`radio edit ${round.id}: ${versions.length} audio-only soundtracks of ${Math.round(seconds)} s, before any picture is cut (the tiles play in the kino app):`,
      ...radioLines(versions, skipped), ...failed.map((option) => `${option.letter} could not be rendered: ${option.clip.error}`), ...(made.ahead.length ? [queuedWords([round.id], made.ahead).trim()] : []),
      `Tell the person in one line that it waits for them in kino, then wait: notes {action:"ask", id:"${round.id}"}. "Your call" takes ${round.recommend}. Then notes {action:"radio", apply:"${round.id}"} puts it in the project, and the picture is cut on its cues (song-*).`].join("\n");
    return ctx.done(projectId, { text, nextCall: nextOf("notes", { action: "ask", id: round.id }), data: { id: round.id, status: "waiting", versions: versions.map((version) => ({ letter: version.letter, key: version.key, summary: version.summary })) } });
  }

  // The picked version's ops, through the agent's own edit path (one revision), then the cut points.
  async function radioApply(record, input) {
    const projectId = record.document.id;
    const id = String(input.apply).trim().toUpperCase();
    const state = await agentState.read(projectId);
    const round = (state.tries ?? []).find((entry) => entry.id === id && entry.radio);
    if (!round) throw new AgentError("not_found", `No radio edit ${id}: notes {action:"radio"} builds one.`);
    if (round.status === "waiting") throw new AgentError("bad_input", `${id} still waits for their pick in the app: notes {action:"ask", id:"${id}"} waits for it.`);
    const letter = round.pick === "yours" ? round.recommend : round.pick;
    const option = round.options.find((entry) => entry.letter === letter);
    if (!option) throw new AgentError("bad_input", `They answered ${id} in their own words ("${round.words ?? ""}"): build the soundtracks again with notes {action:"radio"} after reading it.`);
    const reply = await ctx.edit({ project: projectId, ops: option.ops, why: `soundtrack ${letter}, picked blind` });
    if (reply.isError) return reply;
    await agentState.update(projectId, (draft) => { const kept = (draft.tries ?? []).find((entry) => entry.id === id); if (kept) kept.applied = true; });
    const after = await store.getProject(projectId);
    const marks = songMarks(after.document);
    const cuts = marks.length ? `its cut points (cues): ${marks.map((mark) => `${mark.kind} ${mark.at} s`).join(", ")}. Cut the picture on these (board a move per cue)` : "it has no section cues: cut on the bar lines (look {mode:\"sound\"})";
    // Not a bare receipt: the answer's text says which soundtrack went in and where the picture cuts.
    return { ...reply, receipt: undefined, text: [`soundtrack ${letter} applied${round.pick === "yours" ? " (their call: your recommendation)" : ""}: ${option.summary ?? option.name}`, reply.text, cuts].filter(Boolean).join("\n") };
  }

  // notes {action:"ask"}: the agent asks the person a question with 2 to 4 answers in the app
  // (tries.mjs readQuestions). {id}: waits up to ASK_WAIT_MS for the answer (the CLI's `kino notes
  // ask id=` repeats it until they answer). {id, pick, words}: records an answer the person gave
  // in the chat, which closes the question in the app.
  async function notesAsk(record, input, meta) {
    const projectId = record.document.id;
    const id = input.id === undefined ? null : String(input.id).trim().toUpperCase();
    // A stop (C1, C2, ...) is waited for the same way; it is the person's to answer, never recorded here.
    if (id && /^C\d+$/.test(id)) return notesAskStop(record, id, input, meta);
    if (id && input.pick !== undefined) {
      const you = meta.by === "you";
      if (!you && !String(input.words ?? "").trim()) throw new AgentError("bad_input", `words is what the person said in the chat, as they said it: notes {action:"ask", id:"${id}", pick:"A", words:"<their words>"}.`);
      let round;
      try { round = await tries.answer(projectId, { id, pick: input.pick, note: input.words ?? input.note ?? "", via: you ? null : "chat" }); }
      catch (error) { throw new AgentError("bad_input", error.message); }
      return ctx.done(projectId, { text: `${round.id}: ${questionAnswer(round)}${you ? "" : ", recorded from the chat; the app shows it answered"}.`, data: { id: round.id, status: round.status, pick: round.pick } });
    }
    if (id) {
      let rounds, ahead;
      try { ({ rounds, ahead } = await tries.wait(projectId, id, meta.by === "you" ? 0 : deps.askWaitMs ?? ASK_WAIT_MS)); }
      catch (error) { throw new AgentError("not_found", error.message); }
      if (!rounds.length) return ctx.done(projectId, { text: `${id} is no longer kept (asked long ago): ask again if it still matters.`, data: { status: "gone", id } });
      const open = rounds.filter((round) => round.status === "waiting");
      const withdrawn = rounds.filter((round) => round.status === "withdrawn").map((round) => round.id);
      const answered = rounds.filter((round) => round.status !== "waiting" && round.status !== "withdrawn");
      // Answers given here are told here: their inbox lines would say them again.
      if (answered.length) await agentState.update(projectId, (draft) => { draft.inbox = draft.inbox.filter((item) => !(item.kind === "try" && answered.some((round) => round.id === item.round))); });
      const lines = [...answered.map((round) => roundAnswerText(round)), ...(withdrawn.length ? [`${withdrawn.join(", ")} withdrawn (notes withdraw): no answer comes.`] : [])];
      const left = { ...(withdrawn.length ? { withdrawn } : {}) };
      if (open.length) {
        const ids = open.map((round) => round.id).join(", ");
        // A wait on a question queued behind others says which one the app shows now.
        const queued = ahead?.length ? `, queued behind ${ahead.join(", ")} (${ahead.length} ahead)` : "";
        return ctx.done(projectId, { text: [...lines, `still waiting for ${ids} in the app${queued} (the person may also answer in the chat: record it with notes {action:"ask", id, pick, words}).`].join("\n"),
          nextCall: nextOf("notes", { action: "ask", id: open[0].id }), data: { status: "waiting", waiting: open.map((round) => round.id), answers: answered.map(answerData), ...left, ...(ahead?.length ? { ahead } : {}) } });
      }
      return ctx.done(projectId, { text: lines.join("\n"), data: { status: answered.length ? "answered" : "withdrawn", answers: answered.map(answerData), ...left } });
    }
    let made;
    try { made = await tries.ask(record, input, { by: meta.by === "you" ? "you" : "agent" }); }
    catch (error) { throw error.code === "queue_full" ? new AgentError("queue_full", error.message) : new AgentError("bad_input", error.message, { safeToRetry: true }); }
    const ids = made.rounds.map((round) => round.id);
    const first = ids[0];
    const queued = queuedWords(ids, made.ahead);
    const clips = made.rounds.reduce((sum, round) => sum + round.options.filter((option) => option.clip).length, 0);
    const shown = clips ? ` ${clips} option${clips === 1 ? "" : "s"} show${clips === 1 ? "s" : ""} as a tile to play${made.rendered ? " (stretches render now, one after another)" : ""}.` : "";
    const text = [
      `asked ${ids.join(", ")} in the kino app: ${made.rounds.length > 1 ? `${made.rounds.length} questions, shown one after another` : `"${made.rounds[0].question}"`}.${queued}${shown}`,
      `Tell the person in one line that it waits for them in kino (${made.ahead.length ? `after ${made.ahead.join(", ")}` : "the app opens it by itself"}), then wait: notes {action:"ask", id:"${first}"} returns as soon as they answer (up to ${Math.round((deps.askWaitMs ?? ASK_WAIT_MS) / 1000)} s a call); in a shell, \`kino notes ask id=${first}\` waits until they do (run it in the background if your app can).`,
    ].join("\n");
    return ctx.done(projectId, { text, nextCall: nextOf("notes", { action: "ask", id: first }), data: { ids, status: "waiting", ...(made.ahead.length ? { queued: true, ahead: made.ahead } : {}) } });
  }

  // notes {action:"ask", id:"C3"}: waits up to ASK_WAIT_MS for the person to answer stop C3 (a
  // checkpoint), then answers its status and their answer (read_as and words), or "waiting" with the
  // same call to repeat (the CLI's `kino notes ask id=C3` repeats it until answered). It wakes when
  // the stop changes (wakeStopWaiters), never polls the file. An answered stop returns at once.
  // Stops are the person's approval: no pick or words here (use notes answer for a chat reply).
  async function notesAskStop(record, id, input, meta) {
    const projectId = record.document.id;
    if (input.pick !== undefined) throw new AgentError("bad_input", `${id} is a stop: the person answers it in the kino app, or in the chat, where you record their reply with notes {action:"answer", id:"${id}", rev, words, read_as}.`);
    const { round, known } = await waitForStop(record, id, meta.by === "you" ? 0 : deps.askWaitMs ?? ASK_WAIT_MS);
    if (!round) throw new AgentError("not_found", `No stop ${id} in this project.${known.length ? ` Asked so far: ${known.map((entry) => `${entry.id} (${entry.kind})`).join(", ")}.` : ""} A stop is asked with notes {action:"checkpoint", id:"rough"} (or board, color, sound).`);
    // The person's dashboard answer is told here: its inbox line would say it again.
    let told = null;
    if (round.status !== "waiting") await agentState.update(projectId, (draft) => {
      const line = draft.inbox.find((item) => item.kind === "stop" && item.stopId === id);
      if (line) { told = line.text; draft.inbox = draft.inbox.filter((item) => item !== line); }
      const kept = draft.stops?.find((entry) => entry.id === id);
      if (kept?.answer && !kept.answer.heardAt) kept.answer.heardAt = new Date(now()).toISOString();
    });
    const reply = stopWaitReply(round, told);
    return ctx.done(projectId, { ...reply, ...(round.status === "waiting" ? { nextCall: nextOf("notes", { action: "ask", id }) } : {}) });
  }

  // Wakes the waits on this project's stops (notesAskStop) after anything that can change a stop:
  // the person's answer or reopen, an answer recorded from the chat, a stop that no longer stands.
  const stopWaiters = new Map();

  const wakeStopWaiters = (projectId) => { for (const wake of stopWaiters.get(projectId) ?? []) wake(); };

  // Waits up to `ms` for stop `id` to leave "waiting". Answers {round, known}: the round as it is
  // then (null when no such stop), and the stops asked so far. A waiting stop that no longer stands
  // is closed first (liveStop). Reads the state again only after a change, never polls.
  async function waitForStop(record, id, ms) {
    const projectId = record.document.id;
    await ctx.liveStop(record);
    const read = async () => { const state = await agentState.read(projectId); return { round: state.stops?.find((entry) => entry.id === id) ?? null, known: (state.stops ?? []).map(({ id: each, kind }) => ({ id: each, kind })) }; };
    let found = await read();
    // One real timer for the whole wait: a jump of the wall clock neither ends it early nor holds it.
    let over = false;
    let wake = () => {};
    const timer = setTimeout(() => { over = true; wake(); }, ms);
    timer.unref?.();
    try {
      while (found.round?.status === "waiting" && ms > 0 && !over) {
        const woken = new Promise((resolve) => { wake = resolve; });
        const mine = wake;
        stopWaiters.set(projectId, new Set([...(stopWaiters.get(projectId) ?? []), mine]));
        await woken;
        const left = stopWaiters.get(projectId);
        left?.delete(mine);
        if (!left?.size) stopWaiters.delete(projectId);
        found = await read();
      }
    } finally { clearTimeout(timer); }
    return found;
  }

  const answerData = (round) => ({ id: round.id, pick: round.pick, answer: questionAnswer(round), ...(round.words ? { words: round.words } : {}) });

  // " T4 is queued behind T3 (1 ahead): ..." for an ask made while others wait; "" when it shows at once.
  const queuedWords = (ids, ahead) => (ahead.length
    ? ` ${ids.join(", ")} ${ids.length === 1 ? "is" : "are"} queued behind ${ahead.join(", ")} (${ahead.length} ahead): the app shows ${ids.length === 1 ? "it" : "them"} once those are answered; notes {action:"withdraw", id:"${ids[0]}"} takes ${ids.length === 1 ? "it" : "one"} back.`
    : "");

  // notes {action:"withdraw", id}: takes back a question still waiting (asked or queued): the app stops
  // showing it, the next one waiting comes forward, and a wait on it returns "withdrawn".
  async function notesWithdraw(record, input) {
    const projectId = record.document.id;
    const id = String(input.id ?? "").trim().toUpperCase();
    if (!id) throw new AgentError("bad_input", 'withdraw needs id, the question to take back: notes {action:"withdraw", id:"T3"}.');
    let made;
    try { made = await tries.withdraw(projectId, id); }
    catch (error) { throw new AgentError(/^No question/.test(error.message) ? "not_found" : "bad_input", error.message); }
    const next = made.next ? ` ${made.next} is now first in the app.` : " No question waits in the app now.";
    return ctx.done(projectId, { text: `${id} withdrawn: the app no longer shows it, and a wait on it returns.${next}`, data: { id, status: "withdrawn", ...(made.next ? { next: made.next } : {}) } });
  }

  // ---- history ----------------------------------------------------------------------------
  async function history(input, meta) {
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    const action = input.action ?? "list";
    const codes = await ctx.syncCodes(projectId, record.document);
    if (action === "list") {
      const state = await agentState.read(projectId);
      const turns = state.turns.slice(-10);
      const lines = [`rev ${record.revision} · ${plural(state.turns.length, "turn")}${state.turns.length > 10 ? " (last 10)" : ""}`];
      for (const turn of turns) {
        const first = turn.edits[0]?.before, last = turn.edits.at(-1)?.after;
        const keep = first ? Boolean(await store.getProjectRevision(projectId, first)) : false;
        lines.push(`  ${turn.id} ${turn.startedAt.slice(11, 16)} ${plural(turn.calls, "call")}${turn.edits.length ? ` · ${plural(turn.edits.length, "edit")} rev ${first}→${last}${keep ? "" : " (too old to revert)"}` : " · no edits"}${turn.reverted ? ` · reverted at rev ${turn.reverted.rev}` : ""}`);
      }
      lines.push("history {action:\"revert\", turn} undoes a turn; {action:\"restore\", rev} brings back a saved version.");
      // The run's facts too: minutes and kino calls per step (step-log.mjs), with this call counted.
      const log = await ctx.stepLogNow(projectId);
      lines.push(...stepsTable(log));
      return ctx.done(projectId, { text: lines.join("\n"), data: { rev: record.revision, turns, ...(log ? { steps: stepRows(log) } : {}) } });
    }
    if (action === "revert") {
      const state = await agentState.read(projectId);
      const turn = input.turn ? state.turns.find((entry) => entry.id.toLowerCase() === String(input.turn).toLowerCase())
        : [...state.turns].reverse().find((entry) => entry.edits.length && !entry.reverted);
      if (!turn) throw new AgentError("not_found", input.turn ? `No turn ${input.turn}.` : "No turn with edits to revert.", { didYouMean: input.turn ? closest(String(input.turn), state.turns.map((entry) => entry.id)) : [] });
      if (!turn.edits.length) throw new AgentError("bad_input", `${turn.id} made no edits.`);
      if (turn.reverted) throw new AgentError("bad_input", `${turn.id} was already reverted (rev ${turn.reverted.rev}).`);
      const firstBefore = turn.edits[0].before, lastAfter = turn.edits.at(-1).after;
      const [beforeTurn, afterTurn] = await Promise.all([store.getProjectRevision(projectId, firstBefore), store.getProjectRevision(projectId, lastAfter)]);
      if (!beforeTurn || !afterTurn) throw new AgentError("too_old", `${turn.id} is older than the 50 kept versions, so it cannot be reverted. history {action:"restore", rev} brings back a kept version.`);
      // Undo only this turn: later edits (yours or the agent's) stay.
      const merged = record.revision === lastAfter ? { document: beforeTurn, conflicts: [] } : mergeDocuments(afterTurn, beforeTurn, record.document);
      const document = parseDocument(merged.document);
      const updated = await ctx.saveDocument(projectId, record.document, document, record.revision, { actor: meta.by === "you" ? "you" : "agent", resultMetadata: { revert: turn.id } });
      const changes = ctx.changedSince(record.document, updated.document, { byId: { ...codes.byId, ...assignCodes(codes, updated.document).byId } });
      const board = await ctx.settleBoardAfter(projectId, record.document, updated);
      const answer = { reverted: turn.id, rev: updated.revision, changed: changes, ...(board ? { board } : {}) };
      return ctx.done(projectId, { text: compact({ ...answer, conflicts: merged.conflicts?.length ?? 0 }), data: answer }, { shared: true, change(draft) {
        const stored = draft.turns.find((entry) => entry.id === turn.id);
        if (stored) stored.reverted = { at: new Date(now()).toISOString(), rev: updated.revision, by: meta.by === "you" ? "you" : "agent" };
        draft.turnBreak = true;
        if (meta.by === "you") draft.inbox.push({ kind: "revert", text: `you reverted ${turn.id} (rev ${firstBefore}→${lastAfter}); now rev ${updated.revision}` });
      } });
    }
    if (action === "restore") {
      if (!Number.isSafeInteger(input.rev)) throw new AgentError("bad_input", "restore needs rev.");
      const old = await store.getProjectRevision(projectId, input.rev);
      if (!old) throw new AgentError("too_old", `rev ${input.rev} is no longer kept (the last 50 versions are).`);
      const updated = await ctx.saveDocument(projectId, record.document, parseDocument(old), record.revision, { actor: meta.by === "you" ? "you" : "agent", resultMetadata: { restored: input.rev } });
      const changes = ctx.changedSince(record.document, updated.document, { byId: { ...codes.byId, ...assignCodes(codes, updated.document).byId } });
      const board = await ctx.settleBoardAfter(projectId, record.document, updated);
      const answer = { restored: input.rev, rev: updated.revision, changed: changes, ...(board ? { board } : {}) };
      return ctx.done(projectId, { text: compact(answer), data: answer }, { shared: true, change(draft) {
        draft.turnBreak = true;
        if (meta.by === "you") draft.inbox.push({ kind: "restore", text: `you restored rev ${input.rev}; now rev ${updated.revision}` });
      } });
    }
    // undo is revert: it undoes one turn.
    const undo = ["undo", "rollback", "back"].includes(String(action).toLowerCase()) ? ' history {action:"revert", turn:"T3"} undoes one turn (history lists them).' : "";
    throw new AgentError("bad_input", `Unknown history action "${action}".${undo}`, { didYouMean: closest(action, ["list", "revert", "restore"]) });
  }

  // notes {action:"judge", videos:[[a, b]], audio?|picture?}: an agent queues video pairs for the person's
  // blind picks (picks.mjs); the dashboard sends each pick as {action:"judge", pair_id, pick, words?, note?}.
  async function notesPicks(input, meta) {
    try {
      if (input.pair_id !== undefined) {
        // The app's own call (dashboard act) is the only one marked reviewed: an agent's by:"you" is not enough.
        if (meta.by !== "you" || !meta.reviewed) throw new Error("Only the person picks, in the app: the pairs are blind.");
        const record = await picks.pick({ pair_id: String(input.pair_id), side: input.pick, words: input.words ?? [], note: input.note ?? "" });
        // The answer names no file and no side, so the app's log stays blind too.
        return { project: null, text: `${record.pair_id} saved`, data: { pair_id: record.pair_id } };
      }
      const { added, queued } = await picks.queue(input.videos, { audio: input.audio === true, picture: input.picture === true });
      return { project: null, text: `queued ${added.length ? added.join(", ") : "nothing new"} · ${queued} waiting: the person picks blind in the app, ${SITTING_PICKS} a sitting; picks go to ${picks.picksFile}.`,
        data: { added, queued, file: picks.picksFile } };
    } catch (error) { throw new AgentError("bad_input", error.message); }
  }

  // notes {action:"reactions"} (reactions.mjs): from the dashboard, the person's batch of viewing
  // facts and marks ({entries, remove?, clear?}); from the agent, the fact lines. notes
  // {action:"resolve", id:"reactions"} marks them read so they stop repeating. Entries an agent
  // sends are not kept.
  async function notesReactions(record, input, meta, codes) {
    const projectId = record.document.id;
    // Only the app's own call (dashboard act, marked reviewed) is the person's viewing: an agent's by:"you" is not.
    const you = meta.by === "you" && meta.reviewed === true;
    if (you) {
      const outcome = await agentState.update(projectId, (state) => recordReactions(state, input, { document: record.document, rev: record.revision, now: now() }));
      return { project: projectId, text: outcome.cleared ? `cleared ${plural(outcome.cleared, "reaction")}` : `kept ${plural(outcome.kept, "reaction")}${outcome.removed ? `, removed ${outcome.removed}` : ""}`,
        data: { ...outcome, marks: reactionMarks(await agentState.read(projectId)) } };
    }
    const state = await agentState.read(projectId);
    const lines = reactionLines(state, record.document, record.revision, { name: (id) => refName(id, codes) });
    const read = input.read === true;
    return ctx.done(projectId, { text: [lines.length ? lines.join("\n") : "no unread reactions: the person has not watched in the app since you last read them.", ...(read && lines.length ? ["marked read."] : [])].join("\n"),
      data: { unread: lines.length > 0, read } }, read ? { change(draft) { markReactionsRead(draft); } } : undefined);
  }

  // notes {action:"publish", where}: asked for when the person says they will upload. The facts for
  // the platform (the brief's plays_on when `where` is not given), then swaps as ready calls; a swap
  // is never applied here (publish.mjs, publish-options.mjs).
  async function notesPublish(projectId, document, input, codes) {
    const facts = sourcesOf(document, (await deps.listMedia?.()) ?? []);
    const playsOn = input.where ? { text: String(input.where) } : (await agentState.read(projectId)).brief?.fields?.plays_on ?? null;
    if (input.where && !platformsNamed(String(input.where)).length) throw new AgentError("bad_input", "where is one of youtube, shorts, tiktok, instagram, facebook, x, snapchat, twitch, vimeo.");
    const platforms = platformsFor(playsOn);
    const layerOf = (src) => {
      const layer = (document.scenes ?? []).flatMap((scene) => scene.layers ?? []).find((entry) => entry.src === src);
      return layer ? { name: refName(layer.id, codes), type: layer.type } : null;
    };
    // A song's tempo from its saved beats (never a decode here); the library's nearest tracks by tempo.
    let music = [], tempo = null;
    const song = facts.sources.find((entry) => entry.kind === "song");
    const songLayer = song ? (document.scenes ?? []).flatMap((scene) => scene.layers ?? []).find((entry) => entry.src === song.src) : null;
    if (songLayer && deps.soundLibrary?.listMusic) {
      try { tempo = Math.round((await beatAnalysis.saved?.(ctx.mediaFileOf(songLayer)))?.bpm) || null; } catch { /* no saved beats: no tempo to match */ }
      if (tempo) music = deps.soundLibrary.listMusic({ bpm: `${tempo - 12} ${tempo + 12}` }, { seed: projectId }).results.sort((a, b) => Math.abs(a.bpm - tempo) - Math.abs(b.bpm - tempo));
    }
    const swaps = swapCalls({ facts, layerOf, music, tempo });
    return ctx.done(projectId, { text: notesPublishText({ facts, platforms, swaps }),
      data: { sources: facts.sources.map(({ kind, title, creator, seconds }) => ({ kind, title, creator, seconds })), platforms: platforms.list.map((entry) => entry.id), swaps: swaps.length } });
  }

  // The MCP tool schema lists `fields` and not try/ask's own keys, so flatten `fields` when callers put keys there.
  function unwrapMcpFields(input, shouldUnwrap) {
    return shouldUnwrap && input.fields && typeof input.fields === "object" && !Array.isArray(input.fields)
      ? { ...input.fields, ...input, fields: undefined }
      : input;
  }

  async function notesSetPlan(projectId, input) {
    // done:[2] (or done:2) marks steps of the saved plan done by number, without sending the list again.
    // step:"brief" (plan_done {step}) is the one saved step whose text holds that word.
    if (input.done === undefined && input.steps === undefined && typeof input.step === "string") {
      const saved = (await agentState.read(projectId)).plan?.steps ?? [];
      const found = saved.map((entry, index) => (entry.text.toLowerCase().includes(input.step.trim().toLowerCase()) ? index + 1 : 0)).filter(Boolean);
      if (found.length !== 1) throw new AgentError("bad_input", `step "${input.step}" ${found.length ? "matches several steps" : "is not a step of the plan"}: tick one by number, notes {action:"set_plan", done:[1]}.`);
      input = { ...input, done: found };
    }
    const marked = input.done === undefined ? null : [input.done].flat();
    const saved = marked && input.steps === undefined ? (await agentState.read(projectId)).plan?.steps : null;
    if (marked && input.steps === undefined && !saved?.length) throw new AgentError("bad_input", 'There is no plan yet: send notes {action:"set_plan", steps:["Build the scene", "Check", "Render"]} first.');
    const checkMarked = (count) => {
      if (marked.some((number) => !Number.isInteger(number) || number < 1 || number > count))
        throw new AgentError("bad_input", `done lists step numbers from 1 to ${count}, such as notes {action:"set_plan", done:[1]}.`);
    };
    if (saved) checkMarked(saved.length);
    // "build, check, render" is a list of three steps.
    const steps = saved ? saved.map((step, index) => ({ text: step.text, done: step.done || marked.includes(index + 1) }))
      : Array.isArray(input.steps) ? input.steps
      : typeof input.steps === "string" ? input.steps.split(/[\n,;]+/).map((step) => step.trim()).filter(Boolean) : [];
    if (!steps.length || steps.length > 12) throw new AgentError("bad_input", 'steps lists 1 to 12 steps: strings, or {text, done}, such as notes {action:"set_plan", steps:["Build the scene", "Check", "Render"]}.');
    const plan = steps.map((step) => (typeof step === "string" ? { text: step.slice(0, 120), done: false } : { text: String(step?.text ?? "").slice(0, 120), done: step?.done === true }));
    if (plan.some((step) => !step.text)) throw new AgentError("bad_input", "Every step needs text.");
    if (marked && !saved) { checkMarked(plan.length); marked.forEach((number) => { plan[number - 1].done = true; }); }
    const finished = plan.filter((step) => step.done).length;
    const next = plan.find((step) => !step.done);
    return ctx.done(projectId, { text: `plan saved: ${finished}/${plan.length} done${next ? ` · now: ${next.text}` : ""}`, data: { plan } },
      { shared: true, change(draft) { draft.plan = { steps: plan, updatedAt: new Date(now()).toISOString() }; } });
  }

  async function notesAdd(record, input, meta, resolver, codes) {
    const projectId = record.document.id;
    // A note from you to the agent (the command line or, later, the dashboard).
    const text = String(input.text ?? "").trim();
    if (!text || text.length > 2000) throw new AgentError("bad_input", "A note needs text (at most 2000 characters).");
    const layerId = input.layer ? resolver.resolve(String(input.layer), "layer") : null;
    const time = input.t == null ? null : sec(Number(input.t));
    // From the dashboard: the scene, an area of it in scene pixels, and an urgent flag.
    const sceneId = input.scene ? ctx.sceneFor(record.document, codes, input.scene).id : null;
    const area = noteArea(input.area);
    const urgent = input.urgent === true;
    const where = `${urgent ? " URGENT" : ""}${sceneId && record.document.scenes.length > 1 ? ` ${refName(sceneId, codes)}` : ""}${time != null ? ` @${time}` : ""}${layerId ? ` ${refName(layerId, codes)}` : ""}${area ? ` area ${area.x},${area.y} ${area.width}×${area.height}` : ""}`;
    const result = await agentState.update(projectId, (state) => {
      // typed: the person wrote it in the app (only the dashboard's call is marked reviewed; an
      // agent's `kino notes add --you` is not), so a brief quote may come from it.
      const note = { id: `N${state.nextNote++}`, text, layerId, time, from: "you", status: "new", replies: [], createdAt: new Date(now()).toISOString(), ...(meta.by === "you" && meta.reviewed === true ? { typed: true } : {}),
        ...(sceneId ? { sceneId } : {}), ...(area ? { area } : {}), ...(urgent ? { urgent } : {}) };
      state.notes.push(note);
      state.turnBreak = true;
      // A share-link comment the person sends on as a note (the dashboard's "send to agent",
      // comment: its thread's id): the note's line takes the place of the thread's waiting
      // comment lines (commentToAgent in index.mjs), so one comment is one line.
      if (typeof input.comment === "string") state.inbox = state.inbox.filter((item) => item.kind !== "comment" || item.threadId !== input.comment);
      state.inbox.push({ kind: "note", noteId: note.id, text: `${note.id} note${where} "${text}"${replyHint(note.id)}` });
      return note;
    });
    await deps.emit?.(projectId, { kind: "note", note: result });
    // Your note may start an agent when your rules allow it and none works here (crew.mjs).
    const started = meta.by === "you" ? await deps.crew?.noteAdded(projectId, result).catch(() => null) : null;
    return { project: projectId, text: `${result.id} saved; ${started ? `${started.name} (${started.id}) started to work on it.` : "the agent gets it with its next call."}`,
      data: { note: result, ...(started ? { started: started.id } : {}) } };
  }

  async function notesReplyOrResolve(projectId, input, meta, action, describe) {
    if (!input.id) throw new AgentError("bad_input", `${action} needs id (such as N2).`);
    const outcome = await agentState.update(projectId, (state) => {
      const note = state.notes.find((entry) => entry.id.toLowerCase() === String(input.id).toLowerCase());
      if (!note) return { missing: closest(String(input.id), state.notes.map((entry) => entry.id)) };
      if (input.text) note.replies.push({ from: meta.by === "you" ? "you" : "agent", text: String(input.text).slice(0, 2000), at: new Date(now()).toISOString() });
      if (action === "resolve") {
        note.status = "resolved";
        // You closing a note ends it, also one that held for the whole video.
        if (meta.by === "you") { delete note.always; delete note.keep; }
      }
      else if (note.status !== "resolved") note.status = "addressed";
      return { note: structuredClone(note) };
    });
    if (outcome.missing) throw new AgentError("not_found", `No note ${input.id}.`, { didYouMean: outcome.missing });
    if (action === "reply" && !input.text) throw new AgentError("bad_input", "reply needs text.");
    await deps.emit?.(projectId, { kind: "note", note: outcome.note });
    return ctx.done(projectId, { text: describe(outcome.note), data: { note: outcome.note } });
  }

  // ---- notes and the plan -----------------------------------------------------------------
  async function notes(input, meta) {
    if (input.action === "judge" && (input.videos !== undefined || input.pair_id !== undefined)) return notesPicks(input, meta);
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    // plan_done {done:[n]} or {step:n}, and plan {steps} or {done}, are set_plan; get is list.
    if (input.action === "plan_done" || (input.action === "plan" && (input.steps !== undefined || input.done !== undefined || input.step !== undefined)))
      input = { ...input, action: "set_plan", ...(input.done === undefined && input.steps === undefined && Number.isInteger(input.step) ? { done: [input.step] } : {}) };
    if (input.action === "get") input = { ...input, action: "list" };
    const action = input.action ?? "list";
    const codes = await ctx.syncCodes(projectId, record.document);
    const resolver = createResolver(record.document, codes);
    const describe = (note) => `${note.id} ${note.status}${note.always ? " always" : ""}${note.time != null ? ` @${note.time}` : ""}${note.layerId ? ` ${refName(note.layerId, codes)}` : ""} "${note.text}"${note.replies.length ? ` · reply: "${note.replies.at(-1).text}"` : ""}`;
    const alwaysHandler = () => notesAlways(projectId, input, meta, action, resolver, codes, record.document);
    const replyOrResolve = () => (action === "resolve" && input.id === "reactions"
      ? notesReactions(record, { read: true }, { ...meta, by: "agent" }, codes)
      : notesReplyOrResolve(projectId, input, meta, action, describe));

    const NOTE_HANDLERS = {
      brief: async () => ctx.notesBrief(projectId, input, meta, await ctx.directionFacts(record.document), record.document),
      deck: () => ctx.notesDeck(projectId, record.document, input),
      publish: () => notesPublish(projectId, record.document, input, codes),
      intents: () => ctx.notesIntents(record, input, codes),
      viewer: () => ctx.notesViewer(record, input, codes),
      critique: () => ctx.notesCritique(record, input, codes),
      verdict: () => ctx.notesVerdict(record, input, meta),
      needs: () => ctx.notesNeeds(record, input, meta, resolver, codes),
      checkpoint: () => ctx.notesStop(projectId, input, meta),
      answer: () => ctx.notesStop(projectId, input, meta),
      set_plan: () => notesSetPlan(projectId, input),
      add: () => notesAdd(record, input, meta, resolver, codes),
      reactions: () => notesReactions(record, input, meta, codes),
      helper: () => notesCrew(projectId, input, meta, action),
      release: () => notesCrew(projectId, input, meta, action),
      judge: () => notesJudge(record, input, meta),
      radio: () => notesRadio(record, input, meta),
      try: () => notesTry(record, unwrapMcpFields(input, input.options === undefined && input.fields?.options !== undefined), meta),
      ask: () => notesAsk(record, unwrapMcpFields(input, input.options === undefined && input.questions === undefined), meta),
      withdraw: () => notesWithdraw(record, input),
      list: async () => {
        const state = await agentState.read(projectId);
        const open = state.notes.filter((note) => note.status !== "resolved");
        const lines = [`${plural(open.length, "open note")}${state.notes.length > open.length ? ` · ${state.notes.length - open.length} resolved` : ""}`, ...open.slice(-20).map(describe)];
        return ctx.done(projectId, { text: lines.join("\n"), data: { notes: open } });
      },
      reopen: alwaysHandler,
      always: alwaysHandler,
      keep: alwaysHandler,
      stopped: alwaysHandler,
      reply: replyOrResolve,
      resolve: replyOrResolve,
    };
    if (Object.hasOwn(NOTE_HANDLERS, action)) return NOTE_HANDLERS[action]();
    throw new AgentError("bad_input", `Unknown notes action "${action}".`, { didYouMean: closest(action, NOTES_ACTIONS) });
  }

  // The person's notes that hold for the whole video, and the edits they stopped:
  // - reopen {id, text?} (you): "not fixed yet", the note is new again.
  // - always {id, on} (you): the note holds for the whole video (note.always).
  // - keep {id, layers} (agent): links layers to an always note; an agent edit that would remove
  //   one is refused (keptLayersCheck) and waits in state.stopped for the person.
  // - stopped {id:"S1", answer:"keep"|"let"} (you): answers a stopped edit.
  async function notesAlways(projectId, input, meta, action, resolver, codes, document) {
    const you = meta.by === "you";
    if (action !== "keep" && !you) throw new AgentError("bad_input", `Only the person can ${action === "stopped" ? "answer a stopped edit" : `${action} a note`} (in the kino app).`);
    if (action === "keep" && you) throw new AgentError("bad_input", "The agent links the layers an always note keeps.");
    if (!input.id) throw new AgentError("bad_input", `${action} needs id (such as ${action === "stopped" ? "S1" : "N2"}).`);
    const id = String(input.id).toUpperCase();
    const at = new Date(now()).toISOString();
    if (action === "stopped") {
      if (!["keep", "let"].includes(input.answer)) throw new AgentError("bad_input", 'answer is "keep" or "let".');
      const outcome = await agentState.update(projectId, (state) => {
        const item = (state.stopped ?? []).find((entry) => entry.id === id);
        if (!item) return { missing: closest(id, (state.stopped ?? []).map((entry) => entry.id)) };
        state.stopped = state.stopped.filter((entry) => entry !== item);
        const names = keptNames(item.layers, document, codes);
        const note = state.notes.find((entry) => entry.id === item.noteId);
        if (input.answer === "let" && note?.keep) note.keep = note.keep.filter((layerId) => !item.layers.includes(layerId));
        state.turnBreak = true;
        state.inbox.push({ kind: "stopped", text: input.answer === "keep" ? `you asked to keep ${names}: leave them` : `the person let you remove ${names}: send the edit again` });
        return { item, stopped: structuredClone(state.stopped), note: note ? structuredClone(note) : null };
      });
      if (outcome.missing) throw new AgentError("not_found", `No stopped edit ${input.id}.`, { didYouMean: outcome.missing });
      await deps.emit?.(projectId, { kind: "stopped", stopped: outcome.stopped });
      if (outcome.note) await deps.emit?.(projectId, { kind: "note", note: outcome.note });
      return ctx.done(projectId, { text: `${outcome.item.id} ${input.answer === "keep" ? "kept" : "let go"}`, data: { stopped: outcome.stopped } });
    }
    if (action === "always" && typeof input.on !== "boolean") throw new AgentError("bad_input", "always needs on: true or false.");
    const layers = action === "keep" ? [input.layers ?? input.layer].flat().filter((entry) => entry != null && entry !== "") : [];
    if (action === "keep" && !layers.length) throw new AgentError("bad_input", 'keep needs layers, such as notes {action:"keep", id:"N2", layers:["logo"]}.');
    const layerIds = layers.map((entry) => resolver.resolve(String(entry), "layer"));
    const outcome = await agentState.update(projectId, (state) => {
      const note = state.notes.find((entry) => entry.id.toUpperCase() === id);
      if (!note) return { missing: closest(id, state.notes.map((entry) => entry.id)) };
      if (action === "keep") {
        if (!note.always) return { notAlways: true };
        note.keep = [...new Set([...(note.keep ?? []), ...layerIds])];
      } else if (action === "always") {
        if (input.on) note.always = true;
        else delete note.always;
        state.turnBreak = true;
        state.inbox.push({ kind: "note", text: input.on
          ? `${note.id} "${note.text}" now holds for the whole video. Link layers to keep: notes {action:"keep", id:"${note.id}", layers:["L2"]}`
          : `${note.id} "${note.text}" no longer holds for the whole video` });
      } else {
        note.status = "new";
        const text = String(input.text ?? "").trim().slice(0, 2000);
        if (text) note.replies.push({ from: "you", text, at });
        state.turnBreak = true;
        state.inbox.push({ kind: "note", noteId: note.id, text: `${note.id} not fixed yet${text ? `: ${text}` : ""}${replyHint(note.id)}` });
      }
      return { note: structuredClone(note) };
    });
    if (outcome.missing) throw new AgentError("not_found", `No note ${input.id}.`, { didYouMean: outcome.missing });
    if (outcome.notAlways) throw new AgentError("bad_input", `${id} does not hold for the whole video: only the person turns "always" on.`);
    await deps.emit?.(projectId, { kind: "note", note: outcome.note });
    // A note sent back may start an agent, like a new one (crew.mjs).
    if (action === "reopen") await deps.crew?.noteAdded(projectId, outcome.note).catch(() => null);
    const note = outcome.note;
    const text = action === "keep" ? `${note.id} keeps ${keptNames(note.keep, document, codes)}`
      : action === "always" ? `${note.id} ${note.always ? "holds for the whole video" : "is a one-time note again"}`
      : `${note.id} is new again`;
    return ctx.done(projectId, { text, data: { note } });
  }

  // Before an agent edit is saved: the layers it removes that an always note keeps. Refuses the
  // edit (code "kept", nothing saved) and records a stopped item the person answers in the app.
  async function keptLayersCheck(projectId, before, after, codes, { dryRun }) {
    if (byYou()) return;
    const state = await agentState.read(projectId);
    const kept = state.notes.filter((note) => note.always && note.keep?.length);
    if (!kept.length) return;
    const left = new Set(after.scenes.flatMap((scene) => scene.layers.map((layer) => layer.id)));
    for (const note of kept) {
      const gone = note.keep.filter((id) => !left.has(id) && before.scenes.some((scene) => scene.layers.some((layer) => layer.id === id)));
      if (!gone.length) continue;
      const names = keptNames(gone, before, codes);
      let item = null;
      if (!dryRun) {
        const agent = caller.getStore()?.live?.agent?.name ?? null;
        item = await agentState.update(projectId, (draft) => {
          draft.stopped ??= [];
          const same = draft.stopped.find((entry) => entry.noteId === note.id && entry.layers.join() === gone.join());
          if (same) return { item: structuredClone(same), stopped: structuredClone(draft.stopped) };
          const entry = { id: `S${draft.nextStopped ?? 1}`, noteId: note.id, layers: gone, summary: `delete ${keptNames(gone, before, null)}`, at: new Date(now()).toISOString(), ...(agent ? { agent } : {}) };
          draft.nextStopped = (draft.nextStopped ?? 1) + 1;
          draft.stopped.push(entry);
          return { item: entry, stopped: structuredClone(draft.stopped) };
        });
        await deps.emit?.(projectId, { kind: "stopped", stopped: item.stopped });
      }
      throw new AgentError("kept", `Not saved: ${names} ${gone.length === 1 ? "is" : "are"} kept by ${note.id} "${note.text}", which holds for the whole video.${item ? ` The person was asked (${item.item.id}); keep working on other things, the answer arrives in your inbox.` : ""}`,
        { note: note.id, layers: gone.map((id) => refName(id, codes)), ...(item ? { stopped: item.item.id } : {}), safeToRetry: false });
    }
  }

  // notes {action:"helper", text, may?}: a lead starts a helper agent on `text` (crew.mjs, within
  // the person's start rules); its final message arrives in the lead's inbox. notes
  // {action:"release"}: the agent frees the parts of this project it holds.
  async function notesCrew(projectId, input, meta, action) {
    const agent = meta.live?.agent;
    if (meta.by === "you") throw new AgentError("bad_input", action === "helper" ? "You start agents on the dashboard's crew screen." : "You free a held part on the dashboard's crew screen.");
    if (!deps.crew || !agent) throw new AgentError("unavailable", "This kino has no crew: agents cannot be started from here.");
    if (action === "release") {
      const freed = deps.crew.release(agent, projectId);
      return ctx.done(projectId, { text: freed.length ? `released ${freed.join(", ")}` : "You hold no part of this project.", data: { released: freed } });
    }
    const text = String(input.text ?? "").trim();
    if (!text) throw new AgentError("bad_input", 'helper needs text: the task, such as notes {action:"helper", text:"find 3 fast-cut walking edits", may:"look"}.');
    if (input.may !== undefined && !["all", "look"].includes(input.may)) throw new AgentError("bad_input", 'may is "all" or "look" (look and search only).');
    let helper;
    try {
      helper = await deps.crew.requestHelper(agent, { projectId, task: text, may: input.may ?? "all" });
    } catch (error) {
      if (error instanceof CrewError) throw new AgentError(error.code, error.message);
      throw error;
    }
    const data = { helper: helper.id, name: helper.name, kind: helper.kind, may: helper.may, budget: helper.budget,
      next: `${helper.name} works on its own; its final message arrives in your inbox ("handed back"). Keep working on other parts.` };
    return ctx.done(projectId, { text: `${helper.name} (${helper.id}, ${helper.kindWords}) started: "${helper.task.slice(0, 120)}" · may ${helper.mayWords} · budget ${helper.budget.calls} calls, ${helper.budget.minutes} min\n${data.next}`, data });
  }

  // A note's area: {x, y, width, height} in scene pixels, whole numbers.
  function noteArea(value) {
    if (value == null) return null;
    const area = Object.fromEntries(["x", "y", "width", "height"].map((key) => [key, Math.round(Number(value?.[key]))]));
    if (Object.values(area).some((entry) => !Number.isFinite(entry)) || area.width < 1 || area.height < 1)
      throw new AgentError("bad_input", "area is {x, y, width, height} in scene pixels.");
    return area;
  }

  return { history, keptLayersCheck, notes, radioSongOf, wakeStopWaiters };
}
