// Try rounds (agent/tries.mjs): the agent's question is read and checked, each option's clip is
// rendered from the video with the option's ops, and the person's pick reaches the agent's inbox
// with the ops to apply.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { beatsIn, clipFacts, colorOverlap, cutTimes, lineEntry, lineExit, lineFixText, lineWindow, moveOps, movePlan, moveText, pickedSketch, readMove, readType, sketchKey, sketchLines, sketchOps, songEntry, treatmentDefaults, typeText } from "./agent/sketches.mjs";
import { legibleFix } from "../engine/quality/legible.js";
import { coverBox } from "../engine/footage/layout.js";
import { answerText, askQueueLine, createTries, readQuestions, readTry, triesView, waitingQuestions } from "./agent/tries.mjs";
import { createTasteLog, pairChoice, roundChoice } from "./agent/taste-log.mjs";
import { buildVersions, radioPhase, radioQuestion } from "./agent/radio.mjs";
import { createAgentService } from "./agent/service.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { openStore } from "./store.mjs";
import { createDocument, createLayer, createScene } from "../engine/model.js";
import { makeToneAfterSilence, skipWithoutMediaTools as skip, startTestServer } from "./media.test.support.mjs";
import { exportScene } from "./export.mjs";
import { remuxSceneSound } from "./export-audio.mjs";
import { measureFileLevels } from "./audio-levels.mjs";

const SCENES = [{ id: "s1", name: "Scene 1", duration: 8.8 }];
const OPTIONS = [{ name: "plain cut", ops: [] }, { name: "half faded", ops: [{ op: "update_layer", layer: "footage", properties: { opacity: 0.5 } }] }];

test("readTry: the moment and its 2 s, 2 to 4 named options, and each refusal in words", () => {
  const read = readTry({ question: "which cut into shot 2?", at: 1.25, options: OPTIONS, later: ["color", "sound"] }, SCENES);
  assert.deepEqual([read.question, read.topic, read.sceneId, read.at, read.from, read.to, read.options.map((option) => option.letter), read.later],
    ["which cut into shot 2?", "which cut into shot 2", "s1", 1.25, 0.25, 2.25, ["A", "B"], ["color", "sound"]]);
  assert.deepEqual([readTry({ question: "q", at: 0.2, options: OPTIONS }, SCENES).from, readTry({ question: "q", at: 8.7, options: OPTIONS }, SCENES).to], [0, 8.8], "kept inside the scene");
  for (const [input, words] of [
    [{ at: 1, options: OPTIONS }, /needs question/],
    [{ question: "q", at: 9, options: OPTIONS }, /at is the moment in seconds, 0 to 8.8/],
    [{ question: "q", at: 1, options: [OPTIONS[0]] }, /2 to 4 options/],
    [{ question: "q", at: 1, options: [OPTIONS[0], { name: "Plain cut", ops: [] }] }, /its own name/],
    [{ question: "q", at: 1, options: [OPTIONS[0], { ops: [] }] }, /options\[1\] needs a name/],
    [{ question: "q", at: 1, scene: "s9", options: OPTIONS }, /scene "s9" is not in this project/],
  ]) assert.throws(() => readTry(input, SCENES), words);
});

test("answerText: a pick names the option and the ops to apply; none and skip say what to do next", () => {
  const round = { id: "T2", question: "which cut into shot 2?", options: readTry({ question: "q", at: 1, options: OPTIONS }, SCENES).options };
  assert.equal(answerText({ ...round, pick: "B", words: "softer" }),
    'try T2 "which cut into shot 2?": the person picked B (half faded) (their note: "softer"). Apply it: edit {"ops":[{"op":"update_layer","layer":"footage","properties":{"opacity":0.5}}]} Then the next round starts from it.');
  assert.match(answerText({ ...round, pick: "A" }), /picked A \(plain cut\)\. It keeps the video as it is\./);
  assert.match(answerText({ ...round, pick: "none" }), /liked none of these\. Try other options/);
  assert.match(answerText({ ...round, pick: "skip" }), /skipped it\. Keep the video as it is/);
});

const LENGTHS = { question: "How long should the trailer be?", context: "The song is 77 s.", recommend: "a",
  options: [{ name: "38 s cut", detail: "Keeps the edit dense." }, "Full song, 77 s"] };

test("readQuestions: a question with 2 to 4 answers in words, 1 to 4 at once, and each refusal in words", () => {
  const [read] = readQuestions(LENGTHS);
  assert.deepEqual([read.question, read.topic, read.context, read.recommend, read.options],
    ["How long should the trailer be?", "How long should the trailer be", "The song is 77 s.", "A",
      [{ letter: "A", name: "38 s cut", detail: "Keeps the edit dense." }, { letter: "B", name: "Full song, 77 s" }]]);
  assert.equal(readQuestions({ questions: [LENGTHS, { ...LENGTHS, question: "Which ending?" }] }).length, 2);
  for (const [input, words] of [
    [{ options: LENGTHS.options }, /question is what the person answers/],
    [{ ...LENGTHS, question: "x".repeat(121) }, /question is 121 characters, at most 120: say it shorter \(the facts behind it go in context\)/],
    [{ ...LENGTHS, options: ["only one"] }, /options lists 2 to 4 answers/],
    [{ ...LENGTHS, options: ["Same", "same"] }, /its own name/],
    [{ ...LENGTHS, recommend: "C" }, /recommend is the letter of one option, A to B/],
    [{ questions: [] }, /1 to 4/],
    [{ questions: [LENGTHS, { ...LENGTHS, options: [] }] }, /questions\[1\]\.options lists 2 to 4 answers/],
  ]) assert.throws(() => readQuestions(input), words);
});

test("answerText: a question's answer is a letter, their own words or your call, and says where it was given", () => {
  const round = { kind: "question", id: "T4", question: "How long?", recommend: "A", options: readQuestions(LENGTHS)[0].options };
  assert.equal(answerText({ ...round, pick: "B", words: "it is short anyway" }), 'question T4 "How long?": the person picked B (Full song, 77 s) (their note: "it is short anyway").');
  assert.equal(answerText({ ...round, pick: "other", words: "46 s" }), 'question T4 "How long?": the person answered in their own words: "46 s".');
  assert.equal(answerText({ ...round, pick: "yours", via: "chat" }), 'question T4 "How long?": the person left it to you in the chat. Decide yourself; you recommended A.');
});

test("a question waits at once; a wait returns the moment the person answers, and a round of versions does not replace it", async () => {
  let state = { inbox: [] };
  const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
  const events = [];
  const tries = createTries({ agentState, directory: "/nonexistent", emit: (_id, event) => events.push(event), quietMs: 0,
    documentWith: async (record) => record.document, renderClip: () => new Promise(() => {}) });
  const record = { revision: 2, document: { id: "p", scenes: SCENES } };
  const { rounds } = await tries.ask(record, { questions: [LENGTHS, { question: "Which ending?", options: ["Stop dead", "Ring out"] }] });
  assert.deepEqual(rounds.map((round) => [round.id, round.status, round.step, round.of]), [["T1", "waiting", 1, 2], ["T2", "waiting", 2, 2]]);
  assert.deepEqual((await tries.wait("p", "T1", 0)).rounds.map((round) => round.status), ["waiting", "waiting"], "a zero wait answers at once");
  await tries.start(record, { question: "which cut?", at: 1, options: OPTIONS });
  assert.deepEqual(state.tries.map((round) => round.id), ["T1", "T2", "T3"], "the versions round sits beside the questions");
  const waiting = tries.wait("p", "T2", 60_000);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(events.at(-1).tries.rounds.find((round) => round.id === "T1").listening, true, "the app sees an agent waiting");
  const began = Date.now();
  await tries.answer("p", { id: "T1", pick: "a" });
  await assert.rejects(tries.answer("p", { id: "T2", pick: "other" }), /other is their own answer: put their words in note/);
  await tries.answer("p", { id: "T2", pick: "other", note: "cut to black on the last hit" });
  const done = await waiting;
  assert.ok(Date.now() - began < 1000, "woken by the answers, not by the time limit");
  assert.deepEqual(done.rounds.map((round) => [round.status, round.pick, round.words]), [["picked", "A", null], ["answered", "other", "cut to black on the last hit"]]);
  assert.match(state.inbox.at(-1).text, /answered in their own words: "cut to black on the last hit"/);
  // The person goes back to a question and changes the answer: the agent hears the change, the first line goes.
  await tries.answer("p", { id: "T1", pick: "B" });
  const changed = state.tries.find((round) => round.id === "T1");
  assert.deepEqual([changed.status, changed.pick, /^A \(/.test(changed.changedFrom)], ["picked", "B", true]);
  assert.equal(state.inbox.filter((item) => item.round === "T1").length, 1);
  assert.match(state.inbox.at(-1).text, /T1 .*: the person changed their answer \(it was A \(.*\)\) and picked B/);
  await assert.rejects(tries.answer("p", { id: "T1", pick: "C" }), /has no option C/);
  // An answer from the chat, recorded by the agent: no inbox line, and only for questions.
  await tries.ask(record, LENGTHS);
  await tries.answer("p", { id: "T4", pick: "yours", via: "chat" });
  assert.deepEqual([state.tries.at(-1).status, state.tries.at(-1).via, state.inbox.length], ["yours", "chat", 2]);
  await assert.rejects(tries.answer("p", { id: "T3", pick: "A", via: "chat" }), /only the person picks one, on the dashboard/);
});

// Asks queue (notes ask while another waits): a question tries on a state kept in memory.
function askQueue() {
  const box = { state: { inbox: [] } };
  const agentState = { read: async () => structuredClone(box.state), update: async (_id, edit) => edit(box.state) };
  const tries = createTries({ agentState, directory: "/nonexistent", quietMs: 0, documentWith: async (record) => record.document, renderClip: () => new Promise(() => {}) });
  const record = { revision: 1, document: { id: "p", scenes: SCENES } };
  const ask = (question) => tries.ask(record, { question, options: ["Yes", "No"] });
  return { box, tries, ask };
}
const tick = () => new Promise((resolve) => setImmediate(resolve));

test("asks queue: a second ask waits behind the first instead of replacing it", async () => {
  const { box, ask } = askQueue();
  await ask("Which song?");
  const second = await ask("Which ending?");
  assert.deepEqual([second.rounds[0].id, second.ahead], ["T2", ["T1"]]);
  assert.deepEqual(box.state.tries.map((round) => [round.id, round.status]), [["T1", "waiting"], ["T2", "waiting"]]);
  assert.equal(askQueueLine(box.state), 'asks: T1 "Which song?" is open in the app, 1 queued behind it (T2); notes {action:"ask", id:"T1"} waits for its answer.');
});

test("asks queue: answering the first puts the second first in the app", async () => {
  const { box, tries, ask } = askQueue();
  await ask("Which song?");
  await ask("Which ending?");
  await tries.answer("p", { id: "T1", pick: "A" });
  assert.deepEqual(waitingQuestions(box.state).map((round) => round.id), ["T2"]);
  assert.match(askQueueLine(box.state), /^asks: T2 "Which ending\?" is open in the app; /);
});

test("asks queue: a wait on a queued ask says what is ahead and returns its own answer", async () => {
  const { tries, ask } = askQueue();
  await ask("Which song?");
  await ask("Which ending?");
  assert.deepEqual((await tries.wait("p", "T2", 0)).ahead, ["T1"]);
  const waiting = tries.wait("p", "T2", 60_000);
  await tick();
  await tries.answer("p", { id: "T1", pick: "A" });
  await tries.answer("p", { id: "T2", pick: "B" });
  const { rounds, ahead } = await waiting;
  assert.deepEqual([rounds.map((round) => [round.id, round.pick]), ahead], [[["T2", "B"]], []]);
});

test("asks queue: withdraw takes a question back and ends a wait on it", async () => {
  const { box, tries, ask } = askQueue();
  await ask("Which song?");
  await ask("Which ending?");
  const waiting = tries.wait("p", "T1", 60_000);
  await tick();
  const began = Date.now();
  assert.equal((await tries.withdraw("p", "T1")).next, "T2");
  const { rounds } = await waiting;
  assert.ok(Date.now() - began < 1000, "woken by the withdraw");
  assert.deepEqual([rounds[0].status, waitingQuestions(box.state).map((round) => round.id)], ["withdrawn", ["T2"]]);
  await assert.rejects(tries.withdraw("p", "T1"), /already withdrawn/);
  await assert.rejects(tries.answer("p", { id: "T1", pick: "A" }), /withdrawn, not waiting/);
});

test("asks queue: at most 5 questions wait at once; a sixth is refused and nothing is saved", async () => {
  const { box, ask } = askQueue();
  for (const number of [1, 2, 3, 4, 5]) await ask(`Question ${number}?`);
  await assert.rejects(ask("Question 6?"), (error) => error.code === "queue_full" && /5 questions already wait for the person \(T1, T2, T3, T4, T5\) and at most 5 wait at once\. .*notes \{action:"withdraw", id:"T5"\}/.test(error.message));
  assert.equal(box.state.tries.length, 5);
});

test("a question's options carry clips: a stretch rendered with sound and measured, a kept reference, a song; each refusal in words", async () => {
  const [read] = readQuestions({ question: "Which opening?", options: [{ name: "Cold open", clip: { from: 0, to: 4 } }, { name: "Like this ref", clip: { ref: "abcdefghijk" } }, { name: "This song", clip: { song: "yt-abcdefghijk" } }] });
  assert.deepEqual(read.options.map((option) => option.clip), [{ kind: "stretch", from: 0, to: 4 }, { kind: "ref", ref: "yt:abcdefghijk" }, { kind: "song", song: "yt-abcdefghijk" }]);
  for (const [clip, words] of [[{ from: 2, to: 2.2 }, /a stretch is 0\.5 to 10 s/], [{ from: 0, to: 11 }, /0\.5 to 10 s/], [{ ref: "nope" }, /options\[0\]\.clip\.ref is a reference id/], [{ song: "x" }, /\.song is a measured song's key/], ["4-9", /is a stretch of this video/]])
    assert.throws(() => readQuestions({ question: "Which?", options: [{ name: "a", clip }, "b"] }), words);
  let state = { inbox: [] };
  const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
  const rendered = [];
  const labels = [];
  const folder = await mkdtemp(path.join(tmpdir(), "kino-ask-clips-"));
  after(() => rm(folder, { recursive: true, force: true }));
  const tries = createTries({ agentState, directory: folder, quietMs: 0,
    documentWith: async (record) => record.document, renderClip: async (_document, sceneId, from, to, _file, { sound }) => { rendered.push([sceneId, from, to, sound]); },
    measureSketch: async () => ({ changes: 3, shot: 1.2, lettering: null, lufs: -14.2, colors: [{ hex: "#101010", share: 0.8 }] }),
    resolveClip: async (clip, field) => { if (clip.ref === "yt:zzzzzzzzzzz") throw new Error(`${field}.ref is not kept`); return { media: clip.kind === "song" ? "sound" : "video", ...(clip.kind === "ref" ? { strips: ["00.jpg"] } : {}) }; },
    label: (projectId, round) => labels.push(roundChoice(projectId, round, "2026-11-22T10:00:00.000Z")) });
  const record = { revision: 7, document: { id: "p", scenes: SCENES } };
  await assert.rejects(tries.ask(record, { question: "Which?", options: [{ name: "a", clip: { from: 6, to: 9.5 } }, "b"] }), /ends at 9\.5 s, after the scene's end \(8\.8 s\)/);
  await assert.rejects(tries.ask(record, { question: "Which?", options: [{ name: "a", clip: { ref: "zzzzzzzzzzz" } }, "b"] }), /options\[0\]\.clip\.ref is not kept/);
  const made = await tries.ask(record, { question: "Which opening?", options: [{ name: "Cold open", clip: { from: 0, to: 4 } }, { name: "Like this ref", clip: { ref: "abcdefghijk" } }, { name: "This song", clip: { song: "yt-abcdefghijk" } }] });
  await made.rendered;
  assert.deepEqual(rendered, [["s1", 0, 4, true]], "only the stretch renders, with its sound");
  const view = triesView(state).rounds[0].options.map((option) => option.clip);
  assert.deepEqual(view, [{ kind: "stretch", from: 0, to: 4, ready: true, file: "T1-A.mp4" }, { kind: "ref", ref: "abcdefghijk", media: "video", strips: ["00.jpg"] }, { kind: "song", song: "yt-abcdefghijk" }]);
  await tries.answer("p", { id: "T1", pick: "A", note: "the cold one hits" });
  assert.equal(labels.length, 1);
  const [line] = labels;
  assert.deepEqual([line.kind, line.project, line.rev, line.round, line.picked, line.note], ["ask", "p", 7, "T1", "A", "the cold one hits"]);
  assert.deepEqual(line.options[0], { letter: "A", name: "Cold open", clip: { kind: "stretch", scene: "s1", from: 0, to: 4, file: "T1-A.mp4" },
    facts: { pace: 1.2, cutsPerSecond: 0.75, effects: [], sound: { lufs: -14.2 }, colors: ["#101010"] } });
  assert.deepEqual(line.options[1].clip, { kind: "ref", ref: "yt:abcdefghijk", media: "video" });
});

// The radio edit (agent/radio.mjs): a stand-in for the edit path that makes each structure's cues and
// sound effects, so the test is about what the versions are and how the round carries them.
const RADIO_DOCUMENT = { id: "p", cues: [], scenes: [{ id: "s1", name: "Scene 1", duration: 20, layers: [{ id: "L1", name: "music", type: "audio", src: "/m.m4a", mediaStart: 0, mediaOffset: 0, mediaDuration: 20 }] }] };
const RADIO_MAP = { bar: 2, seconds: 20, sections: [{ kind: "intro", from: 0, to: 8 }, { kind: "drop", from: 8, to: 20 }] };
const DROPS = { stretch: [["intro", 0], ["drop", 8]], stop: [["intro", 0], ["break", 6], ["drop", 12]], recut: [["intro", 0], ["build", 2], ["verse", 5], ["drop", 4.5]] };
async function radioEdit(record, ops) {
  const document = structuredClone(record.document);
  const scene = document.scenes[0];
  for (const op of ops) {
    if (op.op === "fit_music") document.cues = DROPS[op.plan].map(([kind, time], index) => ({ name: `song-${kind}-${index + 1}`, time, kind: "marker" }));
    if (op.op === "place_sounds") scene.layers.push(...op.at.map((entry, index) => ({ id: `sfx-${scene.layers.length + index}`, type: "audio", src: `/${entry.what}.wav`, mediaStart: entry.at })));
  }
  return document;
}

test("radio edit: 3 audio-only versions that differ in structure, each with a one-line summary", async () => {
  const { versions } = await buildVersions({ record: { revision: 3, document: RADIO_DOCUMENT }, scene: RADIO_DOCUMENT.scenes[0], layer: "music", map: RADIO_MAP, seconds: 20, documentWith: radioEdit });
  assert.deepEqual(versions.map((version) => [version.letter, version.key, version.move]), [["A", "stretch", "gap"], ["B", "stop", "muffle"], ["C", "recut", "stutter"]]);
  assert.equal(new Set(versions.map((version) => version.signature)).size, 3, "each cuts the song at other places");
  assert.equal(new Set(versions.map((version) => JSON.stringify(version.ops))).size, 3);
  assert.ok(versions[0].sfxCount < versions[1].sfxCount && versions[1].sfxCount < versions[2].sfxCount, "sparse, medium, dense");
  assert.match(versions[0].summary, /^A: intro 4 bars, one unbroken stretch, gap before the drop at 8 s, 20 s; 2 sfx$/);
  const question = radioQuestion(versions);
  assert.deepEqual([question.options.map((option) => option.name), question.recommend, question.options[1].detail.startsWith("B: ")], [["Soundtrack A", "Soundtrack B", "Soundtrack C"], "B", true]);
});

test("radio edit: the round's options are audio tiles rendered once each, the pick is a sound label, and the answer says how to apply it", async () => {
  const { versions } = await buildVersions({ record: { revision: 3, document: RADIO_DOCUMENT }, scene: RADIO_DOCUMENT.scenes[0], layer: "music", map: RADIO_MAP, seconds: 20, documentWith: radioEdit });
  let state = { inbox: [] };
  const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
  const folder = await mkdtemp(path.join(tmpdir(), "kino-radio-"));
  after(() => rm(folder, { recursive: true, force: true }));
  const labels = [];
  const tries = createTries({ agentState, directory: folder, quietMs: 0, documentWith: radioEdit, label: (projectId, round) => labels.push(roundChoice(projectId, round, "2026-11-22T10:00:00.000Z")) });
  const made = await tries.ask({ revision: 3, document: RADIO_DOCUMENT }, radioQuestion(versions), { radio: { versions, render: async (version, file) => { await writeFile(file, version.letter); } } });
  await made.rendered;
  assert.deepEqual(triesView(state).rounds[0].options.map((option) => option.clip), ["A", "B", "C"].map((letter) => ({ kind: "radio", ready: true, file: `T1-${letter}.m4a` })));
  assert.equal(await readFile(tries.file("p", "T1-B.m4a"), "utf8"), "B", "the audio file is served by name");
  assert.deepEqual(radioPhase(state), { phase: "wait", id: "T1" });
  await tries.answer("p", { id: "T1", pick: "B" });
  assert.match(state.inbox.at(-1).text, /picked B \(Soundtrack B\)\. Apply it: notes \{action:"radio", apply:"T1"\}/);
  assert.deepEqual(radioPhase(state), { phase: "apply", id: "T1" });
  const [line] = labels;
  assert.deepEqual([line.kind, line.picked, line.options[1].summary, line.options[1].ops.map((op) => op.op), line.options[1].clip], ["sound", "B", versions[1].summary, ["detect_beats", "fit_music", "song_move", "place_sounds"], { kind: "radio", file: "T1-B.m4a" }]);
  state.tries[0].applied = true;
  assert.equal(radioPhase(state), null, "applied: the step is done");
});

// The service's radio call with a round kept in the agent's state (no song to measure, no ffmpeg).
async function radioService(t) {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-radio-svc-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const store = await openStore(dataRoot);
  const song = createLayer("audio", { id: "L1", name: "song", src: "/api/media/song.wav", mediaDuration: 20 });
  await store.createProject(createDocument({ id: "p", name: "p", scenes: [createScene({ id: "s1", name: "main", duration: 20, layers: [song] })] }));
  const agentState = createAgentStateStore(dataRoot);
  const agent = createAgentService({ store, agentState, agentDirectory: path.join(dataRoot, "agent"), mediaRoot: path.join(dataRoot, "media"), exportBatches: {}, fontCatalog: { async loadInto() {} },
    loadFonts: async () => [], listMedia: async () => [], operationContext: async () => ({}), quality: { async check() { return { findings: [], notes: [], ms: 0, unchecked: [], scenes: 1 }; } },
    saveDocument: (projectId, before, saved, revision, options) => store.updateProject(projectId, saved, revision, options) });
  return { agent, agentState, store, folder: path.join(dataRoot, "agent") };
}
const radioRound = (more) => ({ id: "T1", number: 1, rev: 1, by: "agent", kind: "question", step: 1, of: 1, radio: true, radioKey: "1|s1|20|", recommend: "B", question: "Which soundtrack?", pick: null, words: null,
  options: [{ letter: "A", name: "Soundtrack A", summary: "A: one stretch", ops: [{ op: "update_layer", layer: "song", properties: { volume: 0.5 } }], clip: { kind: "radio", ready: true } },
    { letter: "B", name: "Soundtrack B", summary: "B: stop", ops: [{ op: "update_layer", layer: "song", properties: { mediaOffset: 3 } }, { op: "add_layer", layerType: "audio", name: "sfx-hit-1", properties: { src: "/api/media/hit.wav", mediaStart: 4 } }], clip: { kind: "radio", ready: true } }], ...more });

test("radio edit: a repeat call with the same revision shows the open round and renders nothing", async (t) => {
  const { agent, agentState, folder } = await radioService(t);
  await agentState.update("p", (state) => { state.tries = [radioRound({ status: "waiting" })]; });
  const again = await agent.call("notes", { project: "p", action: "radio" });
  assert.equal(again.isError, undefined, again.text);
  assert.deepEqual([again.data.id, again.data.reused], ["T1", true]);
  assert.match(again.text, /radio edit T1 \(already open, nothing rebuilt\)[\s\S]*A: one stretch\nB: stop/);
  assert.deepEqual((await agentState.read("p")).tries.map((round) => round.id), ["T1"], "no second round");
  assert.equal(await readFile(path.join(folder, "try", "p", "T2-A.m4a")).catch(() => null), null, "no file rendered");
});

test("radio edit: applying the pick through the service makes one revision with that version's song layers and sfx", async (t) => {
  const { agent, agentState, store } = await radioService(t);
  await agentState.update("p", (state) => { state.tries = [radioRound({ status: "answered", pick: "B" })]; });
  assert.match((await agent.call("notes", { project: "p", action: "radio", apply: "T9" })).text, /No radio edit T9/);
  const before = (await store.getProject("p")).revision;
  const applied = await agent.call("notes", { project: "p", action: "radio", apply: "T1" });
  assert.equal(applied.isError, undefined, applied.text);
  const after = await store.getProject("p");
  assert.equal(after.revision, before + 1, "one revision");
  const layers = after.document.scenes[0].layers;
  assert.deepEqual([layers.find((layer) => layer.name === "song").mediaOffset, layers.some((layer) => layer.name === "sfx-hit-1")], [3, true]);
  assert.match(applied.text, /^soundtrack B applied: B: stop/);
  assert.equal(radioPhase(await agentState.read("p")), null, "applied: the step is done");
});

test("the taste log: a try pick keeps its ops, effects and stretch, none of these is a label, skip and your call are not, and the cap drops the oldest lines", async () => {
  const round = { id: "T3", rev: 4, question: "which cut?", sceneId: "s1", from: 1, to: 3, pick: "B", words: null,
    options: [{ letter: "A", name: "plain cut", ops: [] }, { letter: "B", name: "whip", ops: [{ op: "add_animation", layer: "title", preset: "preset-whip" }] }] };
  const line = roundChoice("p", round, "2026-11-22T10:00:00.000Z");
  assert.deepEqual([line.kind, line.picked, line.options[1].ops, line.options[1].clip, line.options[1].facts.effects, line.options[1].facts.pace],
    ["try", "B", round.options[1].ops, "T3-B.mp4", ["add_animation", "preset:preset-whip"], null]);
  assert.equal(roundChoice("p", { ...round, pick: "none" }, "t").picked, "none");
  assert.equal(roundChoice("p", { ...round, pick: "skip" }, "t"), null);
  assert.equal(roundChoice("p", { ...round, kind: "question", pick: "yours" }, "t"), null);
  assert.equal(pairChoice({ pair_id: "P2", a: "/a.mp4", b: "/b.mp4", pick: "b", words: ["mix"], note: "", at: "t", mode: "audio" }).kind, "pickbox");
  const directory = await mkdtemp(path.join(tmpdir(), "kino-taste-log-"));
  const log = createTasteLog({ directory, most: 1000 });
  for (let index = 0; index < 12; index += 1) await log.append({ v: 1, n: index, pad: "x".repeat(80) });
  const kept = (await readFile(log.file, "utf8")).trim().split("\n").map((each) => JSON.parse(each));
  assert.ok(Buffer.byteLength((await readFile(log.file, "utf8"))) <= 1000, "never over the cap");
  assert.equal(kept.at(-1).n, 11, "the newest line is kept");
  assert.ok(kept[0].n > 0, "the oldest lines went first");
  await rm(directory, { recursive: true, force: true });
});

// Saved treatments as treatments.mjs keeps them: 5 written, 3 shown (A = list[3], B = list[0], C = list[1]).
const TREATMENTS = { list: ["stairs of words", "threats climb", "steps count", "grin spreads", "grade switch"].map((idea, index) => ({ idea, move: `move ${index}`, p: 0.1 * index })),
  dropped: 2, shown: [3, 0, 1], picked: null };
const SKETCHES = [{ treatment: "A", ops: [] }, { treatment: "b", ops: [{ op: "update_layer", layer: "footage", properties: { opacity: 0.5 } }] }, { treatment: "move 1", ops: [] }];

test("readTry: a sketch round is a 2 to 10 s stretch whose options name shown treatments; each refusal in words", () => {
  const read = readTry({ from: 2, to: 8, options: SKETCHES }, SCENES, { treatments: TREATMENTS });
  assert.deepEqual([read.sketch, read.question, read.from, read.to, read.at, read.options.map((option) => [option.letter, option.treatment, option.name])],
    [true, "Which direction?", 2, 8, 2, [["A", "A", "move 3"], ["B", "B", "move 0"], ["C", "C", "move 1"]]], "a letter in any case or a move's words names it; the name is the move");
  for (const [input, options, words] of [
    [{ from: 2, to: 8, options: SKETCHES }, {}, /save the 5 first/],
    [{ from: 0, to: 11, options: SKETCHES }, { treatments: TREATMENTS }, /2 to 10 s long/],
    [{ from: 2, to: 8, options: [SKETCHES[0], { treatment: "D", ops: [] }] }, { treatments: TREATMENTS }, /options\[1\]\.treatment is the letter of a shown treatment \(A, B, C\)/],
    [{ from: 2, to: 8, options: [SKETCHES[0], { treatment: "a", ops: [] }] }, { treatments: TREATMENTS }, /its own treatment/],
  ]) assert.throws(() => readTry(input, SCENES, options), words);
  assert.equal(readTry({ from: 2, to: 8, options: [SKETCHES[0], { treatment: "D", ops: [] }] }, SCENES, { treatments: TREATMENTS, known: true }).options[1].treatment, "D", "D when the dropped one is listed");
  // A project with no treatments (a talking video, a product video): named sketches, no treatment pick.
  const named = readTry({ from: 2, to: 8, options: [{ name: "held", ops: [] }, { name: "cut fast", ops: [] }] }, SCENES, {});
  assert.deepEqual([named.sketch, named.options.map((option) => [option.name, option.treatment ?? null])], [true, [["held", null], ["cut fast", null]]]);
  // The person reads the name under the video: a move of the longest length a treatment allows is kept whole.
  const longMove = "full-frame canvas crop, then pull back to the whole app view";
  const long = readTry({ from: 2, to: 8, options: SKETCHES }, SCENES, { treatments: { ...TREATMENTS, list: TREATMENTS.list.map((entry, index) => (index === 3 ? { ...entry, move: longMove } : entry)) } });
  assert.deepEqual([longMove.length, long.options[0].name], [60, longMove]);
  assert.match(answerText({ ...named, id: "T1", status: "picked", pick: "B", options: named.options }), /picked B \(cut fast\)\. It keeps the video as it is/);
});

test("sketch numbers: block changes in a row count once, the closest pair is set side by side, and the key follows the ops", () => {
  const frame = (level, pixel = [10, 10, 10]) => ({ cells: new Array(144).fill(level), pixels: [pixel] });
  // 1 s at 10 a second: a cut at 0.3 s, a two-sample dissolve at 0.6 to 0.7 s, small movement elsewhere.
  const frames = [0, 0.01, 0.02, 0.5, 0.5, 0.51, 0.2, 0.9, 0.9, 0.9].map((level) => frame(level));
  const facts = clipFacts(frames, { seconds: 1, lufs: -14.04, lettering: 0.333 });
  assert.deepEqual([facts.changes, facts.shot, facts.lettering, facts.lufs, facts.colors.map((color) => color.hex)], [2, 0.3, 0.33, -14, ["#0a0a0a"]]);
  const option = (letter, changes, lufs, hex) => ({ letter, treatment: letter, name: `n${letter}`, renderSeconds: 3, cached: letter === "C", facts: { changes, shot: 1, lettering: 0.5, lufs, colors: [{ hex, share: 1 }] } });
  const lines = sketchLines({ from: 0, to: 2, options: [option("A", 2, -14, "#101010"), option("B", 8, -20, "#ff0000"), option("C", 2, -14, "#121212")] });
  assert.match(lines[0], /^A \(treatment A, nA\): rendered in 3 s, 1\.5 s per sketch second \(measured on this machine\); 2 picture changes, median shot 1 s, lettering 50% of frames, -14 LUFS, colors #101010 100%$/);
  assert.match(lines[2], /C \(treatment C, nC\): cached, not rendered again/);
  assert.match(lines[3], /^closest pair: A and C: picture changes 2 vs 2, .* colors overlap 100% of the picture$/);
  assert.equal(Math.round(colorOverlap({ colors: [{ hex: "#020302", share: 0.97 }, { hex: "#2f3138", share: 0.02 }] }, { colors: [{ hex: "#0f1514", share: 0.7 }, { hex: "#3a4444", share: 0.18 }] }) * 100), 72, "share-weighted, not a count");
  // Beside the saved references' pace: each median shot against theirs, and one line of advice when every sketch is 1.5x the slowest or more.
  const refs = [{ id: "yt:def", median: 0.55, cutsPerSecond: 1.4 }, { id: "yt:abc", median: 0.42, cutsPerSecond: 2.1 }];
  const paced = (letter, shot, changes) => ({ letter, name: `n${letter}`, renderSeconds: 3, facts: { changes, shot, lettering: null, lufs: -14, colors: [] } });
  const calm = sketchLines({ from: 0, to: 6, options: [paced("A", 1.95, 3), paced("B", 3, 1)] }, refs);
  assert.match(calm[0], /-14 LUFS; vs your references \(yt:abc 0\.42 s, yt:def 0\.55 s median shot; 1\.4 to 2\.1 cuts\/s, this sketch 0\.5\): 3\.5x slower than the slowest$/);
  assert.ok(calm.includes("All sketches cut slower than every saved reference (each median shot 1.5x the slowest reference's or more): push pace (cuts on the song's onsets) before the person picks, or save references that match the pace you want."));
  const mixed = sketchLines({ from: 0, to: 6, options: [paced("A", 0.5, 11), paced("B", 0.3, 19), paced("C", 1.95, 3)] }, refs);
  assert.deepEqual([mixed[0].split(": ").at(-1), mixed[1].split(": ").at(-1), mixed.some((line) => line.startsWith("All sketches"))], ["inside their range", "1.4x faster than the fastest", false]);
  assert.equal(sketchLines({ from: 0, to: 6, options: [paced("A", 3, 1), paced("B", 3, 1)] }, []).some((line) => /vs your references|All sketches/.test(line)), false, "no saved reference, no comparison");
  const document = { id: "p", scenes: [] };
  assert.equal(sketchKey(document, [], "s1", 0, 6), sketchKey(structuredClone(document), [], "s1", 0, 6));
  assert.notEqual(sketchKey(document, [], "s1", 0, 6), sketchKey(document, [{ op: "x" }], "s1", 0, 6));
});

test("a sketch round renders each sketch once (cached by its ops), and a pick saves the treatment and tells the agent", async () => {
  const directory = await mkdtemp(path.join(tmpdir(), "kino-sketch-"));
  let state = { inbox: [], brief: { treatments: TREATMENTS } };
  const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
  const rendered = [];
  const picks = [];
  const tries = createTries({ agentState, directory: path.join(directory, "try"), now: () => 1000 + rendered.length * 1500,
    briefOf: (saved) => ({ treatments: saved.brief.treatments }), documentWith: async (record, ops) => ({ ...record.document, ops }),
    renderClip: async (_document, _scene, _from, _to, outputPath, { sound }) => { rendered.push(sound); await writeFile(outputPath, "clip"); },
    measureSketch: async () => ({ changes: 1, shot: 3, lettering: 0, lufs: -12, colors: [] }),
    referencePace: async () => [{ id: "yt:abc", median: 0.5, cutsPerSecond: 2 }],
    pickTreatment: (draft, round, option) => { picks.push(option.treatment); draft.brief.treatments = { ...draft.brief.treatments, picked: { label: option.treatment, by: "you" } }; } });
  const record = { revision: 3, document: { id: "p", scenes: SCENES } };
  const first = await tries.start(record, { from: 1, to: 7, options: SKETCHES.slice(0, 2) });
  await first.rendered;
  assert.deepEqual(rendered, [true, true], "with sound");
  const receipt = (await tries.sketchReceipt("p", first.id)).join("\n");
  assert.match(receipt, /A \(treatment A, move 3\): rendered in 1\.5 s, 0\.25 s per sketch second/);
  assert.match(receipt, /-12 LUFS; vs your references \(yt:abc 0\.5 s median shot; 2 cuts\/s, this sketch 0\.17\): 6x slower than the slowest\n/);
  assert.match(receipt, /\nAll sketches cut slower than every saved reference/);
  const again = await tries.start(record, { from: 1, to: 7, options: SKETCHES.slice(0, 2) });
  await again.rendered;
  assert.equal(rendered.length, 2, "the same sketches are not rendered again");
  assert.match((await tries.sketchReceipt("p", again.id)).join("\n"), /cached, not rendered again/);
  await tries.answer("p", { id: again.id, pick: "B" });
  assert.deepEqual([picks, state.brief.treatments.picked.by, state.tries.at(-1).treatmentSaved], [["B"], "you", true]);
  assert.match(state.inbox.at(-1).text, /picked sketch B \(move 0\); kino saved treatment B as their pick \(brief treatments, by them\); status next names what follows\. The sketch's ops, if you keep them: edit/);
  // Treatments saved again after the sketches were made: B names another idea, so the pick is not saved as B.
  const later = await tries.start(record, { from: 1, to: 7, options: SKETCHES.slice(0, 2) });
  await later.rendered;
  state.brief.treatments = { ...TREATMENTS, shown: [3, 4, 1] };
  await tries.answer("p", { id: later.id, pick: "B" });
  assert.deepEqual([picks.length, state.tries.at(-1).treatmentSaved ?? false], [1, false]);
  assert.match(state.inbox.at(-1).text, /showed treatment B \("stairs of words"\); kino did not save it as their pick: the treatments were saved again/);
  await rm(directory, { recursive: true, force: true });
});

test("a sketch round plays at one loudness: two sketches 4 dB apart come out within 0.5 LU, at the loudest's level or the project's", { skip, timeout: 60_000 }, async (t) => {
  const directory = await mkdtemp(path.join(tmpdir(), "kino-sketch-level-"));
  after(() => rm(directory, { recursive: true, force: true }));
  await makeToneAfterSilence(path.join(directory, "tone.wav"), { silence: 0.5, tone: 1.5 });
  // Sketch A plays the tone at 0.3, B at 0.19 (4 dB under): really rendered and measured, never played.
  const rendered = [];
  const renderClip = async (document, _scene, _from, _to, outputPath, { sound, loudness }) => {
    rendered.push([document.ops.length ? "B" : "A", loudness ?? null]);
    const scene = createScene({ id: "s1", name: "Scene 1", width: 32, height: 32, duration: 2, background: "#000000",
      layers: [createLayer("audio", { id: "tone", name: "Tone", src: "/api/media/tone.wav", volume: document.ops.length ? 0.19 : 0.3 })] });
    await exportScene(scene, { profile: "mp4.alt", fps: 10, ...(Number.isFinite(loudness) ? { loudness } : {}) }, { mediaRoot: directory, outputPath, silent: !sound });
  };
  const measureSketch = async (_document, _scene, _from, _to, file) => ({ changes: 1, shot: 2, lettering: 0, lufs: (await measureFileLevels(file)).integratedLufs, colors: [] });
  const round = async (folder, extra = {}) => {
    let state = { inbox: [], brief: { treatments: TREATMENTS } };
    const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
    const tries = createTries({ agentState, directory: path.join(directory, folder), briefOf: (saved) => ({ treatments: saved.brief.treatments }),
      documentWith: async (record, ops) => ({ ...record.document, ops }), renderClip, measureSketch, referencePace: async () => [], ...extra });
    const made = await tries.start({ revision: 3, document: { id: "p", scenes: SCENES } }, { from: 0, to: 2, options: SKETCHES.slice(0, 2) });
    await made.rendered;
    return { lufs: state.tries.at(-1).options.map((option) => option.facts.lufs), receipt: (await tries.sketchReceipt("p", made.id)).join("\n") };
  };
  // No project target: B is rendered again at A's level.
  const loudest = await round("loudest");
  assert.deepEqual(rendered.map(([letter, lufs]) => [letter, lufs === null ? null : "A's"]), [["A", null], ["B", null], ["B", "A's"]]);
  assert.ok(Math.abs(loudest.lufs[0] - loudest.lufs[1]) <= 0.5, `A ${loudest.lufs[0]}, B ${loudest.lufs[1]} LUFS`);
  t.diagnostic(loudest.receipt.split("\n").find((line) => line.startsWith("Sound leveled")));
  assert.match(loudest.receipt, /\nSound leveled to one loudness, -\d+(\.\d)? LUFS \(the loudest sketch's level\): A -\d+(\.\d)?, B -\d+(\.\d)? LUFS measured\./);
  // The project's own target (its references' median): each sketch rendered once, at it.
  rendered.length = 0;
  const asked = await round("asked", { sketchLoudness: async () => ({ lufs: -20, why: "median of 1 saved reference (yt:a -20)" }) });
  assert.deepEqual(rendered, [["A", -20], ["B", -20]]);
  assert.ok(asked.lufs.every((lufs) => Math.abs(lufs + 20) <= 0.5), JSON.stringify(asked.lufs));
  // With levelClip wired (real audio-only remux via -c:v copy): B is leveled without re-rendering video or re-measuring frames.
  rendered.length = 0;
  let measures = 0;
  const leveled = [];
  const sceneFor = (document) => createScene({ id: "s1", name: "Scene 1", width: 32, height: 32, duration: 2, background: "#000000",
    layers: [createLayer("audio", { id: "tone", name: "Tone", src: "/api/media/tone.wav", volume: document.ops.length ? 0.19 : 0.3 })] });
  const remuxed = await round("remuxed", {
    measureSketch: async (...args) => { measures += 1; return measureSketch(...args); },
    levelClip: async (document, _scene, from, to, inputPath, outputPath, { loudness }) => {
      leveled.push([document.ops.length ? "B" : "A", loudness]);
      return remuxSceneSound(sceneFor(document), { inputPath, outputPath, from, to, fps: 10, loudness }, { mediaRoot: directory });
    },
  });
  assert.deepEqual(rendered, [["A", null], ["B", null]], "video is rendered only once per sketch when levelClip remuxes audio");
  assert.equal(leveled.length, 1);
  assert.equal(leveled[0][0], "B");
  assert.equal(measures, 2, "visual facts are kept from the initial render; only LUFS is re-measured");
  assert.ok(Math.abs(remuxed.lufs[0] - remuxed.lufs[1]) <= 0.5, `remuxed A ${remuxed.lufs[0]}, B ${remuxed.lufs[1]} LUFS`);
});

test("a built sketch: the song from its strongest entry, cuts on its beats, the line on a beat in the font, the treatment's files and words by default", () => {
  assert.deepEqual(songEntry({ sections: [{ at: 20, kind: "build", weight: 1 }, { at: 144, kind: "drop", weight: 1 }, { at: 193, kind: "drop", weight: 1 }], beats: [0.3], length: 196 }, 6), { from: 144, kind: "drop" }, "a drop that leaves 6 s");
  assert.deepEqual([songEntry({ beats: [0.3, 0.8], length: 60 }, 6), songEntry({}, 6)], [{ from: 0.3, kind: "first beat" }, { from: 0, kind: "start" }]);
  const beats = beatsIn([143.5, 144.5, 145, 146.5, 147, 148.1, 150.2], 144, 6);
  assert.deepEqual([beats, cutTimes(3, 6, beats), cutTimes(2, 6), lineEntry(beats)], [[0.5, 1, 2.5, 3, 4.1], [0, 2.5, 4.1], [0, 3], 0.5]);
  const ops = sketchOps({ frame: { width: 1920, height: 1080 }, seconds: 6, clips: [{ src: "a.mp4", type: "video", width: 1000, height: 1422, duration: 4, in: 3 }, { src: "b.png", type: "image", width: 1920, height: 1080 }],
    song: { src: "s.mp3", from: 144, beats }, line: "312 keyframes", font: "Archivo Black", coverBox });
  assert.deepEqual(ops.filter((op) => op.op !== "set_cue").map((op) => [op.op, op.layerType ?? op.family, op.properties?.mediaStart, op.properties?.mediaDuration]),
    [["add_layer", "video", 0, 3], ["add_layer", "image", 3, 3], ["add_layer", "audio", 0, 6], ["add_layer", "text", undefined, undefined], ["set_font", "Archivo Black", undefined, undefined]]);
  // Nothing said about the type: the line cuts on with the beat and off with one; cues for an option's own ops.
  assert.deepEqual([ops[0].properties.width >= 1920 && ops[0].properties.height >= 1080, ops[0].properties.mediaOffset, ops[0].properties.volume, ops[2].properties.mediaOffset, ops[3].animations.map((animation) => [animation.name, animation.start])],
    [true, 1, 0, 144, [["Line on", 0.5], ["Line gone", 3]]], "full frame, kept inside the file, muted under the song");
  assert.deepEqual(ops.filter((op) => op.op === "set_cue").map((op) => [op.name, op.at]), [["cut-2", 3], ["beat-1", 0.5], ["beat-2", 1], ["beat-3", 2.5], ["beat-4", 3], ["beat-5", 4.1], ["line-in", 0.5], ["line-out", 3]]);
  const files = [{ name: "01-dash-build.mp4" }, { name: "06-render.mp4" }, { name: "05-play.mp4" }];
  assert.deepEqual(treatmentDefaults({ move: "'312 keyframes' collapses to '1 sentence'", source: "01-dash-build 0.87 s cut; 06-render 1.57 s" }, files),
    { line: "312 keyframes", type: null, move: null, moveSaid: "'312 keyframes' collapses to '1 sentence'", clips: [{ file: "01-dash-build.mp4", in: 0.87 }, { file: "06-render.mp4", in: 1.57 }] });
  assert.deepEqual(treatmentDefaults({ move: "split screen", type: "giant caps, cut in whole", source: "words only" }, files), { line: null, type: "giant caps, cut in whole", move: "split-screen", moveSaid: "split screen", clips: [] });
  assert.equal(pickedSketch({ brief: { treatments: { picked: { label: "A" } } } }), null, "a typed pick carries no sketch");
  assert.throws(() => readTry({ seconds: 12, options: [{ treatment: "A", song: "x" }, { treatment: "B" }] }, SCENES, { treatments: TREATMENTS }), /seconds is the sketch length, 2 to 10/);
});

test("a built sketch's type: read from the treatment's own words, so the line of each sketch is set and arrives its own way", () => {
  assert.deepEqual(["typed grey sans with cursor, phrase by phrase", "big numerals, one word per beat", "giant condensed caps, cut in whole", "small lowercase lines, whole, on black", "small serif captions, each word cut on", "condensed caps rising through a mask", "small mono labels plus one bold line"]
    .map((words) => { const read = readType(words); return [read.appear, read.size, read.case, read.place, read.black]; }),
  [["typed", null, null, null, false], ["beat", "big", null, null, false], ["cut", "giant", "upper", null, false], ["cut", "small", "lower", null, true], ["words", "small", null, "low", false], ["mask", null, "upper", null, false], [null, "small", null, null, false]]);
  assert.equal(typeText(readType("giant condensed caps, cut in whole"), "giant condensed caps, cut in whole"), 'giant, upper case, middle, cut on whole (from "giant condensed caps, cut in whole")');
  assert.match(typeText(readType("small mono labels")), /^small, low, cut on whole \(the words name no way to appear: typed, one word a beat, /);
  const beats = [0.5, 1, 1.5, 2, 2.5, 3, 3.5, 4];
  const make = (type, line = "ten edits landed") => sketchOps({ frame: { width: 1920, height: 1080 }, seconds: 6, clips: [], song: { src: "s.mp3", from: 0, beats }, line, coverBox, type: readType(type) });
  const lineOf = (ops) => ops.find((op) => op.name === "sketch-line");
  // One word a beat: the first word, then a swap on each beat, off after the last.
  const beat = lineOf(make("big caps, one word per beat"));
  assert.deepEqual([beat.properties.text, beat.animations.map((animation) => [animation.kind ?? animation.preset, animation.start, animation.text])],
    ["TEN", [["in", 0.5, undefined], ["change-text", 1, "EDITS"], ["change-text", 1.5, "LANDED"], ["custom", 2, undefined]]]);
  assert.deepEqual(lineWindow({ beats, seconds: 6, line: "ten edits landed", type: readType("each word cut on") }), { start: 0.5, leave: 3, step: 0.5, appear: "words" });
  // Typed: kino's typing move on the line, done within the line's time and gone with it.
  assert.deepEqual(make("mono, typed with a cursor").find((op) => op.op === "move"), { op: "move", name: "type-on", id: "sketch-typed", layer: "sketch-line", at: 0.5, wait: 0, until: 3, cps: 11 });
  // Giant: a short word fills the frame's height share; a long line breaks into two even rows. Small sits low; on black dims the picture fully.
  const giant = lineOf(make("giant caps, cut in whole", "move")), rows = lineOf(make("giant caps", "made by an agent")), small = lineOf(make("small captions, fade in")), black = make("small lowercase, on black");
  assert.deepEqual([giant.properties.text, giant.properties.fontSize, rows.properties.text, rows.properties.fontSize, small.properties.fontSize, small.properties.y > 800, small.animations[0].preset, black.find((op) => op.name === "sketch-dim").properties.opacity, lineOf(black).properties.y < 600],
    ["MOVE", 367, "MADE BY\nAN AGENT", 281, 54, true, "preset-fade", 1, true]);
  // together: every clip on for the whole sketch, no cut cues.
  const together = sketchOps({ frame: { width: 1920, height: 1080 }, seconds: 6, clips: [{ src: "a.mp4", type: "video", width: 1920, height: 1080, duration: 9 }, { src: "b.mp4", type: "video", width: 1920, height: 1080, duration: 9 }], coverBox, together: true });
  assert.deepEqual(together.map((op) => [op.name, op.properties?.mediaStart, op.properties?.mediaDuration]), [["sketch-clip-1", 0, 6], ["sketch-clip-2", 0, 6]]);
  // The receipt: the type of each, the same setting said once, and whether the move is in the sketch.
  const lines = sketchLines({ from: 0, to: 6, options: ["A", "B"].map((letter) => ({ letter, name: letter, treatment: letter, built: true, facts: { changes: 2, shot: 1, lettering: 0.5, lufs: -14, colors: [{ hex: "#101010", share: 1 }] }, renderSeconds: 6, line: "x", type: 'big, middle, cut on whole (from "bold")', typeSet: "big, middle, cut on whole", move: "whip-pan (on every cut)", moveName: "whip-pan", ...(letter === "A" ? { moveOps: 2 } : {}) })) });
  assert.match(lines[0], /type big, middle, cut on whole \(from "bold"\); 0 cuts; move: whip-pan \(on every cut\), and 2 ops of yours/);
  assert.match(lines[1], /0 cuts; move: whip-pan \(on every cut\)$/);
  assert.ok(lines.includes("A and B use the same type setting (big, middle, cut on whole)."));
  assert.ok(lines.includes("A and B use the same move (whip-pan)."));
});

test("a built sketch's move: read from the treatment's own words and placed by kino on the sketch's layers", () => {
  // The move a treatment's words name: one of kino's by name, else by plain words; nothing readable is null.
  assert.deepEqual(["push in from the full app to the canvas", "reverse reveal pull-out", "split: panel left, canvas growing right", "whip-pan between spots", "edit counter ticking on every cut",
    "agent feed line, hard cut to the screen it built", "one huge verb per cut", "made titles take over the full frame"].map(readMove),
  ["push", "pull", "split-screen", "whip-pan", "count-up", "card", "fast-cuts", null]);
  assert.equal(treatmentDefaults({ idea: "x", move: "whip-pan between spots" }).move, "whip-pan");
  // How each sits in a sketch: a transition on every cut, several clips at once, clip 2 inset, the line's number counted.
  assert.deepEqual(["whip-pan", "split-screen", "picture-in-picture", "count-up", "punch-in", "fast-cuts", "nope"].map((name) => { const plan = movePlan(name); return plan && [plan.kind, plan.clips, plan.together]; }),
    [["cut", 2, false], ["all", 2, true], ["inset", 2, true], ["line", 1, false], ["clip", 1, false], ["own", 2, false], null]);
  const where = { cuts: [2, 4], count: 3, start: 0.5, leave: 3, seconds: 6, line: "made by an agent" };
  assert.deepEqual(moveOps(movePlan("whip-pan"), { smear: 0.5 }, where), [{ op: "move", name: "whip-pan", from: "sketch-clip-1", to: "sketch-clip-2", at: 2, smear: 0.5 }, { op: "move", name: "whip-pan", from: "sketch-clip-2", to: "sketch-clip-3", at: 4, smear: 0.5 }]);
  assert.deepEqual(moveOps(movePlan("split-screen"), {}, where), [{ op: "move", name: "split-screen", layers: ["sketch-clip-1", "sketch-clip-2", "sketch-clip-3"], at: 0, dur: 6 }]);
  assert.deepEqual(moveOps(movePlan("picture-in-picture"), {}, where), [{ op: "move_layers", layers: ["sketch-clip-2"], position: "bottom" }, { op: "move", name: "picture-in-picture", layer: "sketch-clip-2", at: 0.3, dur: 5.7 }]);
  // A move on the first clip lands once the line has left; count-up counts the line itself.
  assert.deepEqual([moveOps(movePlan("punch-in"), {}, where)[0].at, moveOps(movePlan("count-up"), {}, where)[0]], [3.6, { op: "move", name: "count-up", layer: "sketch-line", at: 0.5 }]);
  assert.deepEqual(moveOps(movePlan("masked-type"), {}, where)[0].text, "agent", "14 letters at most: the longest word of a longer line");
  assert.deepEqual(moveOps(movePlan("push"), {}, where), [], "the sketch's own moves are built into its clips");
  // The sketch's own: the camera grows each clip into a point, a cut lands on every beat, a card covers the picture until the line leaves.
  const clip = { src: "a.mp4", type: "video", width: 1920, height: 1080, duration: 9 };
  const sketch = (more) => sketchOps({ frame: { width: 1920, height: 1080 }, seconds: 6, clips: [clip, { ...clip, src: "b.mp4" }], line: "made by an agent", coverBox, ...more });
  const push = sketch({ camera: { dir: "push", scale: 2, point: [25, 50] } })[0];
  assert.deepEqual([push.animations[0].name, push.animations[0].from.width, push.animations[0].to, push.properties.width], ["Push in", 1920, { x: -480, y: -540, width: 3840, height: 2160 }, 1920]);
  assert.deepEqual(sketch({ camera: { dir: "pull" } })[0].properties.width, 2880, "a pull starts close (1.5 times by default)");
  const beats = sketch({ everyBeat: true }).filter((op) => /^sketch-clip-/.test(op.name ?? ""));
  assert.deepEqual([beats.length, beats.slice(0, 3).map((op) => [op.properties.src, op.properties.mediaStart, op.properties.mediaOffset])], [12, [["a.mp4", 0, 0], ["b.mp4", 0.5, 0.5], ["a.mp4", 1, 1]]]);
  const card = sketch({ card: true }).find((op) => op.name === "sketch-card");
  assert.deepEqual([card.properties.width, card.animations[0].start], [1920, lineWindow({ beats: [], seconds: 6, line: "made by an agent", type: null }).leave]);
  // The receipt's words, and an option's move: a name, {name, ...fields} or "none".
  assert.equal(moveText(movePlan("whip-pan"), "whip-pan between spots"), 'whip-pan (on every cut) (read from "whip-pan between spots")');
  assert.match(moveText(null, "made titles take over"), /^none in the sketch \(no kino move read from "made titles take over"; name one: move:"<name>"/);
  const round = (move) => readTry({ options: [{ name: "a", line: "x", move }, { name: "b", line: "y" }], seconds: 6 }, SCENES).options[0].asked.move;
  assert.deepEqual([round("push"), round({ name: "whip-pan", smear: 0.5 }), round("none")], [{ name: "push" }, { name: "whip-pan", smear: 0.5 }, { name: "none" }]);
  assert.throws(() => round("<kino move for: x>"), /options\[0\]\.move is one of kino's moves by name .*"<kino move for: x>" is not one/);
});

test("a built sketch's line: on for about 2.5 s between beats; a busy picture behind it is blurred and dimmed by the first step that passes, a calm one left as it is", async () => {
  assert.deepEqual([lineExit([0.5, 1.4, 2.1, 2.9, 3.3, 4.8], 0.5, 6), lineExit([], 0.5, 6), lineExit([4.9], 0.5, 6)], [2.9, 3, 3], "the beat nearest 2.5 s on, inside 1.5 s and 1 s before the end");
  const frame = (shade) => ({ width: 96, height: 54, pixels: Uint8ClampedArray.from({ length: 96 * 54 * 4 }, (_, index) => (index % 4 === 3 ? 255 : shade(Math.floor(index / 4) % 96))) });
  const line = { box: { x0: 200, y0: 470, x1: 1720, y1: 610 }, scene: { width: 1920, height: 1080 }, color: "#ffffff", size: 140, fontSize: 140 };
  assert.equal((await legibleFix({ ...line, frames: [frame(() => 20)] })).fix, null, "a dark calm picture keeps the line as it is");
  // Light stripes (1.7:1, every pixel an edge); the stand-in render softens them more at each step: the second passes.
  const asked = [];
  const busy = await legibleFix({ ...line, frames: [frame((x) => (x % 2 ? 200 : 150))], renderCalm: async (calm) => { asked.push(calm); return [frame((x) => (x % 2 ? 90 : 90 - (calm.blur < 20 ? 30 : 10)))]; } });
  assert.deepEqual([busy.before.busy, asked, busy.fix.kind, busy.fix.blur, busy.fix.dim, busy.fix.after.busy], [1, [{ blur: 16, dim: 0.35 }, { blur: 28, dim: 0.5 }], "picture", 28, 0.5, 0]);
  assert.match(lineFixText(busy), /^line over busy picture \(100% edge pixels\): picture blurred 28 px and dimmed 50% while the line is on \(to 0%; contrast 1\.\d+:1 to \d+\.\d+:1\)$/);
  const ops = sketchOps({ frame: line.scene, seconds: 6, clips: [{ src: "a.mp4", type: "video", width: 1920, height: 1080, duration: 9 }], line: "who made this", coverBox, calm: { blur: 28, dim: 0.5 } });
  assert.deepEqual(ops.map((op) => [op.name, op.animations?.map((animation) => [animation.kind ?? "in", animation.start, Object.keys(animation.to ?? {})[0] ?? animation.preset])]), [
    ["sketch-clip-1", [["in", 0.5, "blur"], ["custom", 3, "blur"]]], ["sketch-dim", [["in", 0.5, "opacity"], ["custom", 3, "opacity"]]],
    ["sketch-line", [["in", 0.5, "opacity"], ["custom", 3, "opacity"]]], ["line-in", undefined], ["line-out", undefined]]);
  // Calm but low contrast: the scrim order stays.
  assert.equal((await legibleFix({ ...line, frames: [frame(() => 200)] })).fix.kind, "scrim");
});

test("a built round: each sketch made by kino on a fresh copy, the receipt names its song and font, and the pick carries them", async () => {
  const directory = await mkdtemp(path.join(tmpdir(), "kino-built-"));
  const state = { inbox: [], brief: { treatments: TREATMENTS } };
  const agentState = { read: async () => structuredClone(state), update: async (_id, edit) => edit(state) };
  const built = [];
  const tries = createTries({ agentState, directory: path.join(directory, "try"), briefOf: (saved) => ({ treatments: saved.brief.treatments }),
    documentWith: async () => { throw new Error("not used"); },
    buildSketch: async (_record, round, option) => {
      built.push([option.treatment, option.asked.song, round.to]);
      const song = option.asked.song === "lost" ? { asked: "lost", error: "YouTube has no song" } : { asked: option.asked.song, title: option.asked.song, src: `/api/media/${option.asked.song}.mp3`, from: 144, to: 150, kind: "drop" };
      return { document: { id: "p", scenes: SCENES }, basis: { ops: [option.asked] }, song, font: option.asked.font ?? "Inter", line: "312 keyframes", lineFrom: "given", cuts: 2 };
    },
    renderClip: async (_document, _scene, _from, _to, outputPath) => { await writeFile(outputPath, "clip"); },
    measureSketch: async () => ({ changes: 2, shot: 2, lettering: 0.9, lufs: -14, colors: [] }),
    pickTreatment: (draft, _round, option) => { draft.brief.treatments = { ...draft.brief.treatments, picked: { label: option.treatment, by: "you" } }; } });
  const record = { revision: 1, document: { id: "p", scenes: [{ ...SCENES[0], layers: [] }] } };
  const round = await tries.start(record, { options: [{ treatment: "A", song: "voltaic", font: "Archivo Black" }, { treatment: "B", song: "lost", font: "Archivo Black" }, { treatment: "C", song: "voltaic" }] });
  await round.rendered;
  assert.deepEqual([round.from, round.to, built], [0, 6, [["A", "voltaic", 6], ["B", "lost", 6], ["C", "voltaic", 6]]], "an empty document: 6 s each, one after another");
  const lines = (await tries.sketchReceipt("p", round.id)).join("\n");
  assert.match(lines, /A \(treatment A, move 3\): .*; song "voltaic" 144-150 s of the song \(drop\); font Archivo Black; line "312 keyframes" \(given\); 2 cuts on the song's beats/);
  assert.match(lines, /B \(treatment B, move 0\): .*; silent: the song "lost" could not be fetched \(YouTube has no song\); font Archivo Black/);
  assert.match(lines, /\nA and C use the same song\.\nA and B use the same font \(Archivo Black\)\./);
  await tries.answer("p", { id: round.id, pick: "A" });
  assert.deepEqual(pickedSketch(state), { round: round.id, letter: "A", song: "/api/media/voltaic.mp3", songTitle: "voltaic", songFrom: 144, songTo: 150, font: "Archivo Black", line: "312 keyframes" });
  assert.match(state.inbox.at(-1).text, /picked sketch A \(move 3\); kino saved treatment A as their pick .*; the sketch's song "voltaic" \(\/api\/media\/voltaic\.mp3, 144-150 s of the song\), font Archivo Black, line "312 keyframes" are saved with the pick\./);
  await rm(directory, { recursive: true, force: true });
});

let server;
const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
before(async () => { if (!skip) server = await startTestServer(); });
after(async () => { await server?.stop(); });
const agent = async (verb, body) => (await server.api(`/api/agent/${verb}`, { method: "POST", body: { client: "test-agent", ...body } })).json();

test("a try round: the agent asks, kino renders each option's 2 s, the person picks on the dashboard and the agent hears it", { skip, timeout: 120_000 }, async () => {
  const uploaded = await server.api("/api/media", { method: "POST", headers: { "content-type": "video/mp4", "x-file-name": "sintel-village-dragon.mp4" },
    body: await readFile(path.join(root, "tests", "fixtures", "footage", "sintel-village-dragon.mp4")) });
  const { src } = await uploaded.json();
  const id = "try-round";
  assert.equal((await agent("project", { action: "create", id, name: id, width: 540, height: 960, duration: 4 })).isError, undefined);
  assert.equal((await agent("edit", { project: id, ops: [{ op: "add_layer", layerType: "video", name: "footage", properties: { src } }] })).isError, undefined);
  const refused = await agent("notes", { project: id, action: "try", question: "q", at: 1, options: [OPTIONS[0], { name: "bad", ops: [{ op: "update_layer", layer: "nothing here", properties: { opacity: 0.5 } }] }] });
  assert.equal(refused.isError, true);
  assert.match(refused.text, /option B \(bad\) was refused/);
  // An agent on MCP puts try's own keys inside fields (the schema lists only fields): read there.
  const started = await agent("notes", { project: id, action: "try", fields: { question: "which look for shot 1?", at: 1, options: OPTIONS, later: ["color"] } });
  assert.equal(started.isError, undefined, started.text);
  assert.deepEqual([started.data.id, started.data.status, started.data.options], ["T1", "rendering", ["A", "B"]]);
  // The clips render one after another; the dashboard sees the round wait once both are ready.
  let view;
  for (const deadline = Date.now() + 90_000; Date.now() < deadline; await new Promise((resolve) => setTimeout(resolve, 300))) {
    view = (await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries;
    if (view.rounds[0]?.status !== "rendering") break;
  }
  assert.deepEqual([view.rounds[0].status, view.rounds[0].options.map((option) => [option.letter, option.ready]), view.later], ["waiting", [["A", true], ["B", true]], ["color"]]);
  const clip = await server.api(`/api/dashboard/try/${id}/T1-B.mp4`);
  assert.deepEqual([clip.status, clip.headers.get("content-type")], [200, "video/mp4"]);
  const file = path.join(server.dataDirectory, "clip.mp4");
  await import("node:fs/promises").then(({ writeFile }) => clip.arrayBuffer().then((bytes) => writeFile(file, Buffer.from(bytes))));
  const probe = JSON.parse(execFileSync("ffprobe", ["-v", "error", "-show_entries", "stream=width,height,nb_frames,codec_type", "-of", "json", file]).toString());
  assert.deepEqual(probe.streams.map((stream) => [stream.codec_type, stream.width, stream.height, Number(stream.nb_frames)]), [["video", 540, 960, 60]], "2 s at 30 fps, silent");
  // Only the person picks; the agent hears the pick with the ops to apply.
  assert.match((await agent("notes", { project: id, action: "try", round: "T1", pick: "B" })).text, /Only the person picks/);
  const keyed = await server.api("/api/dashboard/review-key", { method: "POST", headers: { "sec-fetch-site": "same-origin", origin: server.baseUrl } });
  const { key } = await keyed.json();
  const picked = await (await server.api("/api/dashboard/act/notes", { method: "POST", headers: { "x-kino-review": key }, body: { project: id, action: "try", round: "T1", pick: "B", note: "softer" } })).json();
  assert.equal(picked.isError, undefined, picked.text);
  const status = await agent("status", { project: id });
  assert.ok(JSON.stringify(status).includes('try T1 \\"which look for shot 1?\\": the person picked B (half faded) (their note: \\"softer\\"). Apply it: edit'), status.text);
  // The pick is kept in the taste log of the data folder, with both options and their ops.
  const logged = (await readFile(path.join(server.dataDirectory, "taste", "choices.jsonl"), "utf8")).trim().split("\n").map((each) => JSON.parse(each)).filter((each) => each.project === id);
  assert.deepEqual(logged.map((each) => [each.kind, each.round, each.rev, each.picked, each.note, each.options.map((option) => [option.clip, option.ops.length, option.from, option.to])]),
    [["try", "T1", 2, "B", "softer", [["T1-A.mp4", 0, 0, 2], ["T1-B.mp4", 1, 0, 2]]]]);
  // A question whose options play: the stretch renders with its sound and is served as a try clip is.
  const asked = await agent("notes", { project: id, action: "ask", question: "Which start?", options: [{ name: "From 0", clip: { from: 0, to: 1 } }, { name: "From 2", clip: { from: 2, to: 3 } }] });
  assert.match(asked.text, /2 options show as a tile to play \(stretches render now/);
  for (const deadline = Date.now() + 60_000; Date.now() < deadline; await new Promise((resolve) => setTimeout(resolve, 300))) {
    view = (await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries.rounds.find((round) => round.id === "T2");
    if (view.options.every((option) => option.clip.ready || option.clip.error)) break;
  }
  assert.deepEqual(view.options.map((option) => [option.clip.kind, option.clip.ready, option.clip.file]), [["stretch", true, "T2-A.mp4"], ["stretch", true, "T2-B.mp4"]]);
  assert.equal((await server.api(`/api/dashboard/try/${id}/T2-B.mp4`)).status, 200);
});

test("a question: the agent asks, the app shows it, the person answers there and the agent's wait returns with it", { skip, timeout: 30_000 }, async () => {
  const id = "ask-round";
  assert.equal((await agent("project", { action: "create", id, name: id, width: 640, height: 360, duration: 4 })).isError, undefined);
  // An agent on MCP may put ask's own keys inside fields.
  const asked = await agent("notes", { project: id, action: "ask", fields: LENGTHS });
  assert.equal(asked.isError, undefined, asked.text);
  assert.match(asked.text, /asked T1 in the kino app: "How long should the trailer be\?"/);
  assert.match(asked.text, /`kino notes ask id=T1` waits until they do/);
  assert.match(asked.text, /Write the question and its lettered answers in the chat too.*A chat reply: notes \{action:"ask", id:"T1", pick:"A"/, "the person may answer in the agent's chat, not only in the app");
  const shown = (await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries.rounds[0];
  assert.deepEqual([shown.kind, shown.status, shown.recommend, shown.context, shown.options.map((option) => option.name)],
    ["question", "waiting", "A", "The song is 77 s.", ["38 s cut", "Full song, 77 s"]]);
  // The agent waits; the person picks in the app; the wait returns with the answer at once.
  const waited = agent("notes", { project: id, action: "ask", id: "T1" });
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal((await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries.rounds[0].listening, true);
  const keyed = await server.api("/api/dashboard/review-key", { method: "POST", headers: { "sec-fetch-site": "same-origin", origin: server.baseUrl } });
  const { key } = await keyed.json();
  const picked = await (await server.api("/api/dashboard/act/notes", { method: "POST", headers: { "x-kino-review": key }, body: { project: id, action: "try", round: "T1", pick: "A" } })).json();
  assert.equal(picked.isError, undefined, picked.text);
  const answer = await waited;
  assert.deepEqual([answer.data.status, answer.data.answers], ["answered", [{ id: "T1", pick: "A", answer: "A (38 s cut)" }]]);
  assert.match(answer.text, /question T1 "How long should the trailer be\?": the person picked A \(38 s cut\)\./);
  const status = await agent("status", { project: id });
  assert.ok(!JSON.stringify(status).includes("question T1"), "told once, by the wait");
  // An answer given in the chat is recorded by the agent with the person's words.
  await agent("notes", { project: id, action: "ask", question: "Which ending?", options: ["Stop dead", "Ring out"] });
  assert.match((await agent("notes", { project: id, action: "ask", id: "T2", pick: "B" })).text, /words is what the person said in the chat/);
  assert.match((await agent("notes", { project: id, action: "ask", id: "T2", pick: "B", words: "let it ring" })).text, /T2: B \(Ring out\), recorded from the chat/);
  // A second ask while one waits is queued; status names the first and the queue; a withdraw brings the next forward and ends its wait.
  await agent("notes", { project: id, action: "ask", question: "Which song?", options: ["Fast", "Slow"] });
  const queued = await agent("notes", { project: id, action: "ask", question: "Which font?", options: ["Serif", "Sans"] });
  assert.match(queued.text, /asked T4 in the kino app: "Which font\?"\. T4 is queued behind T3 \(1 ahead\): the app shows it once those are answered; notes \{action:"withdraw", id:"T4"\} takes it back\./);
  assert.match((await agent("status", { project: id })).text, /asks: T3 "Which song\?" is open in the app, 1 queued behind it \(T4\)/);
  const withdrawn = await agent("notes", { project: id, action: "withdraw", id: "T3" });
  assert.match(withdrawn.text, /^T3 withdrawn: the app no longer shows it, and a wait on it returns\. T4 is now first in the app\./);
  const ended = await agent("notes", { project: id, action: "ask", id: "T3" });
  assert.deepEqual([ended.data.status, ended.data.withdrawn], ["withdrawn", ["T3"]]);
  assert.equal((await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries.rounds.find((round) => round.status === "waiting").id, "T4");
});

test('move:"none" on a built sketch option stops kino automatic moves when ops build custom motion', { skip }, async () => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-sketch-move-none-"));
  try {
    const store = await openStore(dataRoot);
    const agentState = createAgentStateStore(dataRoot);
    await store.createProject(createDocument({ id: "p", name: "p", scenes: [createScene({ id: "s1", width: 320, height: 180, duration: 4, layers: [] })] }));
    const sampleClip = await readFile(path.join(root, "tests", "fixtures", "footage", "sintel-village-dragon.mp4"));
    const builtDocs = [];
    const look = {
      clip: async (prepared, { outputPath }) => {
        builtDocs.push(prepared.scene);
        await writeFile(outputPath, sampleClip);
      },
      frame: async () => ({ png: createCanvas(4, 4).toBuffer("image/png"), key: "k" }),
    };
    const service = createAgentService({
      store, agentState, agentDirectory: path.join(dataRoot, "agent"), mediaRoot: path.join(dataRoot, "media"),
      exportBatches: {}, fontCatalog: { async loadInto() {} }, loadFonts: async () => ({ faces: [] }), operationContext: async () => ({}),
      look,
      saveDocument: (projectId, before, document, expectedRevision, options = {}) => store.updateProject(projectId, document, expectedRevision, options),
    });
    // Save treatments whose move words name kino moves (zoom-through and punch-in).
    await agentState.update("p", (state) => {
      state.brief = {
        treatments: {
          list: [
            { idea: "hero zoom", who: "u1", move: "zoom-through between screens", type: "bold sans", source: "none", p: 0.2 },
            { idea: "hero punch", who: "u2", move: "punch-in on the screen", type: "mono", source: "none", p: 0.3 },
          ],
          shown: [0, 1],
          dropped: null,
        },
      };
    });
    const customA = [{ op: "add_layer", layerType: "rectangle", name: "custom-a", properties: { x: 0, y: 0, width: 320, height: 180, fill: "#1144ff" } }];
    const customB = [{ op: "add_layer", layerType: "rectangle", name: "custom-b", properties: { x: 0, y: 0, width: 320, height: 180, fill: "#ff3311" } }];
    // With move:"none", neither option gets an automatic move and 0-clip custom ops succeed cleanly.
    const ok = await service.call("notes", {
      project: "p", action: "try", seconds: 3,
      options: [
        { treatment: "A", move: "none", ops: customA },
        { treatment: "B", move: "none", ops: customB },
      ],
    });
    assert.equal(ok.isError, undefined, ok.text);
    assert.equal(builtDocs.length, 2, "both options built and rendered");
    for (const scene of builtDocs) assert.equal((scene.moves ?? []).length, 0, "no automatic kino move added");
    assert.deepEqual(builtDocs.map((scene) => scene.layers.map((layer) => layer.name)), [["custom-a"], ["custom-b"]]);
    assert.doesNotMatch(ok.text, /; move: (?:zoom-through|punch-in)/);
    assert.match(ok.text, /; move: 1 op of yours/);

    // Without move:"none", punch-in tries to target sketch-clip-1 and hints move:"none" in the refusal.
    const autoTried = await service.call("notes", {
      project: "p", action: "try", seconds: 3,
      options: [
        { treatment: "A", move: "none", ops: customA },
        { treatment: "B", ops: customB },
      ],
    });
    assert.match(autoTried.text, /set move:"none" to run only your ops/);
  } finally {
    await rm(dataRoot, { recursive: true, force: true });
  }
});

test('look {mode:"try", option}: inspects rendered try clips as overview, sheet, frame, times and every', { skip, timeout: 60_000 }, async () => {
  const id = "look-try-round";
  assert.equal((await agent("project", { action: "create", id, name: id, width: 320, height: 180, duration: 2 })).isError, undefined);
  // Before any try round exists, look mode:"try" refuses cleanly.
  const none = await agent("look", { project: id, mode: "try" });
  assert.equal(none.isError, true);
  assert.match(none.text, /No try round/);

  assert.equal((await agent("edit", { project: id, ops: [{ op: "add_layer", layerType: "rectangle", name: "plate", properties: { x: 0, y: 0, width: 320, height: 180, fill: "#1040e0" } }] })).isError, undefined);
  const started = await agent("notes", {
    project: id, action: "try", question: "blue or red?", at: 1,
    options: [
      { name: "blue", ops: [] },
      { name: "red", ops: [{ op: "update_layer", layer: "plate", properties: { fill: "#e02010" } }] },
    ],
  });
  assert.equal(started.isError, undefined, started.text);
  assert.match(started.text, /look \{mode:"try", option:"A"\}/);

  let view;
  for (const deadline = Date.now() + 45_000; Date.now() < deadline; await new Promise((resolve) => setTimeout(resolve, 200))) {
    view = (await (await server.api(`/api/dashboard/snapshot?project=${id}`)).json()).agent.tries;
    if (view.rounds[0]?.status !== "rendering") break;
  }
  assert.equal(view.rounds[0].status, "waiting");

  // Overview of all ready options (no option field).
  const overview = await agent("look", { project: id, mode: "try" });
  assert.equal(overview.isError, undefined, overview.text);
  assert.equal(overview.data.round, "T1");
  assert.equal(overview.images.length, 1);
  assert.match(overview.text, /A \(blue\); B \(red\)/);

  // 12-frame sheet of one option.
  const sheetA = await agent("look", { project: id, mode: "try", option: "A" });
  assert.equal(sheetA.isError, undefined, sheetA.text);
  assert.deepEqual([sheetA.data.round, sheetA.data.option, sheetA.data.times.length], ["T1", "A", 12]);
  assert.equal(sheetA.images.length, 1);

  // Single frame at t: verify actual rendered pixel colors differ between A (blue) and B (red).
  const sampleCenter = async (reply) => {
    const img = await loadImage(Buffer.from(reply.images[0].data, "base64"));
    const canvas = createCanvas(img.width, img.height);
    const ctx = canvas.getContext("2d");
    ctx.drawImage(img, 0, 0);
    const [r, g, b] = ctx.getImageData(Math.floor(img.width / 2), Math.floor(img.height / 2), 1, 1).data;
    return { width: img.width, height: img.height, r, g, b };
  };
  const frameA = await agent("look", { project: id, mode: "try", option: "A", t: 1, width: 160 });
  const frameB = await agent("look", { project: id, mode: "try", option: "B", t: 1, width: 160 });
  assert.equal(frameA.isError, undefined, frameA.text);
  assert.equal(frameB.isError, undefined, frameB.text);
  const pxA = await sampleCenter(frameA);
  const pxB = await sampleCenter(frameB);
  assert.deepEqual([pxA.width, pxA.height, pxB.width, pxB.height], [160, 90, 160, 90]);
  assert.ok(pxA.b > pxA.r + 100, `option A should be blue, got rgb(${pxA.r},${pxA.g},${pxA.b})`);
  assert.ok(pxB.r > pxB.b + 100, `option B should be red, got rgb(${pxB.r},${pxB.g},${pxB.b})`);

  // Chosen times (with "T1-B" shorthand) and stepped frames (every).
  const chosen = await agent("look", { project: id, mode: "try", option: "T1-B", times: [0.2, 1.0, 1.8] });
  assert.equal(chosen.isError, undefined, chosen.text);
  assert.deepEqual(chosen.data.times, [0.2, 1, 1.8]);
  assert.equal(chosen.images.length, 1);

  const stepped = await agent("look", { project: id, mode: "try", option: "B", from: 0.5, to: 1.0, every: 5 });
  assert.equal(stepped.isError, undefined, stepped.text);
  assert.equal(stepped.images.length, 1);
  assert.ok(stepped.data.times.length >= 3);

  // Unknown option refuses cleanly, and look try never overwrites look changed's baseline.
  const badOption = await agent("look", { project: id, mode: "try", option: "Z" });
  assert.equal(badOption.isError, true);
  assert.match(badOption.data.reason, /has no option "Z"/);
  const changed = await agent("look", { project: id, mode: "changed" });
  assert.equal(changed.isError, true);
  assert.match(changed.text, /No earlier look/);
});
