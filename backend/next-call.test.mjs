// Every answer ends with one exact next call (backend/agent/next-call.mjs): a text answer's last
// line is `next: <tool> <JSON>`, a JSON answer's last key is "next". Unit tests of the answer
// builder and of the calls the direction steps name; backend/agent-edit-repair.test.mjs follows
// a refusal's call on a live server.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createAgentService } from "./agent/service.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { openStore } from "./store.mjs";
import { createDocument, createScene } from "../engine/model.js";
import { answerText, callText, fixOpsOf, missingFieldCall, opWithName, originFootage, originFootageNext, unfilledSlot, withSuggestion } from "./agent/next-call.mjs";
import { originReferenceLine } from "./agent/seen-names.mjs";
import { briefSaysNoCaptions, materialSteps, musicFact, offeredOpen, voiceFact } from "./agent/material-steps.mjs";
import { briefText, lockCall } from "./agent/brief.mjs";
import { songListMove } from "./agent/song-step.mjs";
import { sketchTail } from "./agent/sketch-step.mjs";
import { fromAppWindow } from "./dashboard-routes.mjs";
import { statusMove } from "./stops.test.support.mjs";
import { withAsk } from "./agent-ask.test.support.mjs";

const LOOK = { tool: "look", input: { mode: "review" } };

test("answerText: a text answer ends with one next line after its inbox; a JSON one with a next key, prose moved to hint", () => {
  assert.equal(answerText({ text: "rev 3 · 0 err" }, LOOK), 'rev 3 · 0 err\nnext: look {"mode":"review"}');
  assert.equal(answerText({ text: "rev 3" }, LOOK, ["N1 note"]), 'rev 3\ninbox ◆1\n  N1 note\nnext: look {"mode":"review"}');
  const held = JSON.parse(answerText({ data: { waiting: "C1", next: "Nothing was changed." }, json: true }, LOOK, ["hold released"]));
  assert.deepEqual(held, { waiting: "C1", hint: "Nothing was changed.", inbox: ["hold released"], next: 'look {"mode":"review"}' });
  assert.deepEqual(Object.keys(held).at(-1), "next");
  // A refused edit: the fixed call carries the example, so the text does not repeat it.
  const example = { op: "add_animation", layer: "bar", preset: "preset-fade", start: 0, duration: 0.4 };
  const retry = { tool: "edit", input: { retry: "E1", fix: { 0: example } } };
  const refused = JSON.parse(answerText({ data: { error: "op_failed", reason: "no such preset", example, retry: "E1", next: "Nothing was saved. edit {retry…}" }, json: true }, retry));
  assert.deepEqual(refused, { error: "op_failed", reason: "no such preset", retry: "E1", hint: "Nothing was saved. The next call resends the edit with the fix.", next: callText(retry) });
});

test("fixOpsOf: every open error with a ready fix goes in one edit; the same target twice, a waived error, a prose fix and a warning do not", () => {
  const scene = (id, duration) => ({ severity: "error", rule: "past_scene_end", fix: { op: "update_scene", sceneId: id, properties: { duration } } });
  const findings = [
    scene("s1", 5), scene("s2", 6), scene("s1", 7),
    { severity: "error", rule: "missing_media", fix: "Import the file again." },
    { ...scene("s3", 4), waived: true },
    { severity: "warn", rule: "off_canvas", fix: { op: "update_layer", layerId: "box", properties: { x: 1 } } },
    { severity: "error", rule: "x", fix: [{ op: "update_layer", layerId: "a", properties: { x: 1 } }, { op: "update_layer", layerId: "b", properties: { x: 2 } }] },
  ];
  assert.deepEqual(fixOpsOf(findings).map((op) => op.sceneId ?? op.layerId), ["s1", "s2", "a", "b"], "one edit, 4 ops, not 4 calls");
  assert.equal(fixOpsOf(findings, 2).length, 2);
  assert.deepEqual(fixOpsOf([]), []);
});

test("answerText early: the inbox and a short next sit at the early line; a long call is named, not printed twice", () => {
  const text = "rev 3\nadvice\ntail 1\ntail 2";
  assert.equal(answerText({ text, early: { at: 2, next: true } }, LOOK, ["N1 note"]),
    'rev 3\nadvice\ninbox ◆1\n  N1 note\nnext: look {"mode":"review"}\ntail 1\ntail 2\nnext: look {"mode":"review"}');
  const long = { tool: "edit", input: { ops: [{ op: "add_layer", layerType: "text", name: "a-very-long-layer-name", properties: { text: "a long headline that fills the call" } }] } };
  const lines = answerText({ text, early: { at: 2, next: true } }, long).split("\n");
  assert.equal(lines[2], "next: edit (the exact call is on the last line)");
  assert.equal(lines.at(-1), `next: ${callText(long)}`);
  // Without an early place, or for a JSON answer, nothing moves.
  assert.equal(answerText({ text, early: {} }, LOOK), `${text}\nnext: look {"mode":"review"}`);
  // Any text answer of 8 or more lines gets the early next after its first line, with no early place.
  const eight = Array.from({ length: 7 }, (_, index) => `line ${index + 1}`).join("\n");
  const cut = answerText({ text: eight }, LOOK).split("\n");
  assert.deepEqual([cut[1], cut.at(-1), cut.length], ['next: look {"mode":"review"}', 'next: look {"mode":"review"}', 9]);
  assert.equal(answerText({ text: "a\nb\nc\nd\ne\nf" }, LOOK).split("\n").filter((line) => line.startsWith("next:")).length, 1);
});

test("the fixed call for a refusal: the suggestion in place of the misspelled field or name; unfilled slots are found", () => {
  assert.deepEqual(withSuggestion({ mode: "sheeet", t: 2, why: "see it" }, "sheet"), { mode: "sheet", t: 2, why: "see it" });
  assert.equal(withSuggestion({ t: 2 }, "sheet"), null);
  assert.deepEqual(opWithName({ op: "update_layer", layer: "titel", properties: { x: 4 } }, "titel", "title"), { op: "update_layer", layer: "title", properties: { x: 4 } });
  assert.deepEqual(opWithName({ op: "add_animation", layers: ["titel.in"] }, "titel", "title"), { op: "add_animation", layers: ["title.in"] });
  assert.equal(opWithName({ op: "delete_layer", layer: "box" }, "titel", "title"), null);
  assert.deepEqual(unfilledSlot({ ops: [{ op: "compose", beats: [{ text: "<your headline>" }] }] }), { path: "ops[0].beats[0].text", value: "<your headline>" });
  assert.deepEqual(unfilledSlot({ fields: { "<the line they corrected>": "x" } }), { path: "fields.<the line they corrected>", value: "<the line they corrected>" });
  assert.equal(unfilledSlot({ ops: [{ op: "add_layer", properties: { text: "<3 kino" } }] }), null, "text that only starts with < is the agent's own");
  // A call refused for a field it lacks: the same call with the missing fields as slots; the
  // fields sent stay, and a call that lacks nothing gets none.
  assert.equal(callText(missingFieldCall("notes", { action: "reply", text: "fixed", why: "done" })), 'notes {"action":"reply","text":"fixed","id":"<the note\'s id, such as N2>"}');
  assert.ok(unfilledSlot(missingFieldCall("notes", { action: "set_plan" }).input), "its slots are ones kino refuses unfilled");
  assert.equal(missingFieldCall("notes", { action: "reply", id: "N2", text: "x" }), null);
});

test("the direction's calls: a new video's brief with every line at once, the plan once it is settled, building is the service's, a waiting stop's answer", () => {
  const unwaived = { seconds: 20, layers: 3, width: 1920, height: 1080 };
  const video = { ...unwaived, treatmentsWaived: true };
  const fresh = statusMove({}, { ...video, layers: 0 }).call;
  assert.deepEqual(Object.keys(fresh.input.fields), ["ask", "about", "message", "look_sound", "never", "plays_on", "made_from"]);
  assert.equal(statusMove({}, video).call, null, "a change to a video with layers: the build steps");
  const line = (text) => ({ text, by: "guessed" });
  const brief = { rev: 1, fields: withAsk({ about: line("a"), message: line("m"), plays_on: line("p"), made_from: line("f"), look_sound: line("l"), never: line("n") }), log: [], noPlayback: { reason: "just start", rev: 1 } };
  assert.equal(statusMove({ brief }, unwaived).step, "write 5 treatments", "the idea comes before the plan (T3)");
  const blank = statusMove({ brief }, unwaived).call.input.fields.treatments[0];
  assert.match(blank.who, /; 40 characters at most>$/, "a placeholder names its length limit, so the first save is not refused for length");
  assert.match(blank.idea, /; 120 characters at most>$/);
  const plan = statusMove({ brief }, video);
  assert.equal(plan.step, "notes set_plan, build, then ask rough");
  assert.equal(plan.call.input.action, "set_plan");
  assert.ok(plan.call.input.steps.includes("Ask rough (notes checkpoint)"));
  assert.equal(statusMove({ brief, plan: { steps: [{ text: "Build" }] } }, video).call, null);
  // Unconfirmed: play it back, until the video is built, checked and looked at without one.
  const unconfirmed = { ...brief, noPlayback: null };
  assert.equal(statusMove({ brief: unconfirmed }, video).call.input.log[0].kind, "playback");
  assert.match(statusMove({ brief: unconfirmed }, video).call.input.log[0].q, /300 characters at most>$/);
  const built = statusMove({ brief: unconfirmed, checked: { rev: 370 }, lastLook: "s1" }, video);
  assert.deepEqual([built.step, built.call], ["build on, then ask rough; play the brief back at your next ask", null]);
  assert.deepEqual(statusMove({ brief, checked: { rev: 370 }, lastLook: "s1" }, video).call, null, "settled and built: no plan to set");
  const spent = { ...unconfirmed, log: Array.from({ length: 10 }, () => ({ q: "?", a: "!" })) };
  assert.equal(statusMove({ brief: spent, checked: { rev: 370 }, lastLook: "s1" }, video).step, "build on", "out of replies: no playback to name");
  const footage = statusMove({ brief: unconfirmed, checked: { rev: 370 }, lastLook: "s1" }, { ...video, footage: true });
  assert.deepEqual([footage.step, footage.call.input], ["ask board, then build on; play the brief back then", { action: "checkpoint", id: "board" }]);
  const waiting = statusMove({ brief, stops: [{ id: "C1", kind: "rough", rev: 4, status: "waiting", askedAt: "2026-10-26T14:00:00.000Z" }] }, video);
  assert.deepEqual(waiting.call, { tool: "notes", input: { action: "answer", id: "C1", rev: 4, words: "<their reply, word for word>", read_as: "approve" } });
});

test("the pick: someone at the app gets a filled sketch round (also under just start), asked once; the song and the picked font follow", () => {
  const line = (text) => ({ text, by: "guessed" });
  const list = ["a door opens", "a city wakes", "a phone lights the room up at night", "one long breath", "the last bus"].map((idea, index) => ({ idea, move: index === 3 ? "push from the street into the door" : `move ${index}`, p: 0.1 * index, source: index === 3 ? "street.mp4 at 2.5 s" : "the screen" }));
  const treatments = { list, dropped: 2, shown: [3, 0, 1], picked: null };
  const brief = { rev: 1, fields: withAsk({ about: line("a"), message: line("m"), plays_on: line("p"), made_from: line("f"), look_sound: line(""), never: line("n") }), log: [], noPlayback: { reason: "just start", rev: 1 }, treatments };
  const video = { seconds: 40, layers: 0, width: 1920, height: 1080, files: ["street.mp4", "desk.mp4"] };
  assert.equal(statusMove({ brief }, video).step, "pick a treatment, with why", "no one at the app: the own pick, as before");
  const shown = statusMove({ brief }, { ...video, appSeen: true });
  assert.match(shown.step, /^show sketches: their pick in the app; songs: library \{topic:"soundtrack"/);
  assert.deepEqual(shown.call.input.options.map((option) => [option.treatment, option.clips[0].file, option.clips[0].in, option.line, option.song, option.font]), [
    ["A", "street.mp4", 2.5, "<the words on screen>", "<title> by <artist>", "<family>"], ["B", "desk.mp4", 0, "<the words on screen>", "<title> by <artist>", "<family>"], ["C", "street.mp4", 0, "<the words on screen>", "<title> by <artist>", "<family>"]]);
  assert.deepEqual([shown.call.input.action, shown.call.input.seconds], ["try", 6]);
  // Each sketch's move: the kino move its treatment's words name (kino places it), else a slot for the nearest one.
  assert.deepEqual(shown.call.input.options.map((option) => [option.move, option.ops]), [["push", undefined], ["<kino move for: move 0>", undefined], ["<kino move for: move 1>", undefined]]);
  assert.match(shown.step, /; move: push, pull, fast-cuts, card, or one of library \{topic:"moves"\} by name/);
  // The reply's words say the same as its step (an agent that reads "pick one yourself" skips the round).
  const said = briefText({ brief }, { ...video, appSeen: true });
  assert.match(said, /they pick from sketches[\s\S]*\nstep: show sketches/);
  assert.doesNotMatch(said, /pick one yourself|pick:"A"/);
  assert.match(briefText({ brief }, video), /pick one yourself[\s\S]*\nstep: pick a treatment, with why/, "no one at the app: as before");
  // With the song finder on and no song candidate yet, the song search is the step itself and the words agree; a candidate moves on to the round.
  const finder = { ...video, appSeen: true, songFinder: true };
  assert.deepEqual([statusMove({ brief }, finder).step, statusMove({ brief }, finder).call.input], ["find each sketch's song, then show sketches: their pick in the app", { topic: "soundtrack", search: "<this video's sound in music words: lane, mood, instruments>" }]);
  assert.match(briefText({ brief }, finder), /they pick from sketches[\s\S]*First each sketch needs its song[\s\S]*\nstep: find each sketch's song/);
  assert.match(statusMove({ brief, soundtrack: { candidates: [{ id: "yt:a" }] } }, finder).step, /^show sketches: their pick in the app/);
  const round = (status) => ({ id: "T1", sketch: true, status, options: [{ letter: "A", treatment: "A", idea: "one long breath" }, { letter: "B", treatment: "B", idea: "a door opens" }] });
  assert.match(statusMove({ brief, tries: [round("waiting")] }, { ...video, appSeen: true }).step, /their sketch pick in the app \(T1\)/);
  for (const status of ["skipped", "failed"]) assert.equal(statusMove({ brief, tries: [round(status)] }, { ...video, appSeen: true }).step, "pick a treatment, with why", `${status}: never a second round`);
  // "None of these" is their answer: other treatments, in the step and in the words; a new set gets its own round.
  const none = statusMove({ brief, tries: [round("none")] }, { ...video, appSeen: true });
  assert.deepEqual([none.step, none.call.input.fields.treatments.length], ["they liked none of the sketches: write 5 other treatments (other ideas and moves), then show sketches of those", 5]);
  // Their note, typed with the answer, is on the step and the phase stays "other".
  assert.match(statusMove({ brief, tries: [{ ...round("none"), words: "all three move the same" }] }, { ...video, appSeen: true }).step, /then show sketches of those; their note: "all three move the same"$/);
  assert.match(briefText({ brief, tries: [{ ...round("none"), words: "all three move the same" }] }, { ...video, appSeen: true }), /They liked none of the sketches of these/);
  assert.match(briefText({ brief, tries: [round("none")] }, { ...video, appSeen: true }), /They liked none of the sketches of these[\s\S]*\nstep: they liked none of the sketches/);
  const other = { ...brief, treatments: { ...treatments, list: list.map((entry) => ({ ...entry, idea: `${entry.idea}, again` })) } };
  assert.match(statusMove({ brief: other, tries: [round("none")] }, { ...video, appSeen: true }).step, /^show sketches: their pick in the app/);
  assert.equal(statusMove({ brief, tries: [round("waiting")] }, video).step, "pick a treatment, with why", "the app went away");
  // A reply in chat after the sketches were shown ends the wait, and other treatments written after it get no second round.
  const asked = { ...round("waiting"), createdAt: "2026-12-11T04:35:00.000Z" };
  const reply = (at) => ({ ...brief, log: [{ q: "Which treatment (A, B or C)?", a: "none. use real recordings", at }] });
  assert.match(statusMove({ brief: reply("2026-12-11T05:18:00.000Z"), tries: [asked] }, { ...video, appSeen: true }).step, /^they answered the sketches in chat: "none\. use real recordings": save the treatment/);
  assert.match(statusMove({ brief: reply("2026-12-11T04:00:00.000Z"), tries: [asked] }, { ...video, appSeen: true }).step, /their sketch pick in the app/, "a reply from before these sketches does not answer them");
  assert.equal(statusMove({ brief: { ...other, log: reply("2026-12-11T05:18:00.000Z").log }, tries: [asked] }, { ...video, appSeen: true }).step, "pick a treatment, with why");
  const yourCall = { ...brief, log: [{ q: "Which treatment (A, B or C)?", a: "your call" }] };
  assert.equal(statusMove({ brief: yourCall }, { ...video, appSeen: true }).step, "pick a treatment, with why");
  // The sketch round's answer ends the turn when someone is at the app; with no one there the agent goes on.
  assert.match(sketchTail({ appSeen: true, treatments: true }), /at the kino app: tell them .* then end your turn\. Their pick saves that treatment as theirs/);
  assert.match(sketchTail({ treatments: true }), /Nothing waits on it\.$/);
  // Picked, no song anywhere: search Creative Commons music before the plan, from the brief's sound line.
  const picked = { ...brief, treatments: { ...treatments, picked: { index: 3, label: "A", by: "you" } }, style: { idea: "x", signatures: [{ beat: 0 }], spine: ["problem", "turn", "payoff"].map((role) => ({ role, purpose: role })) } };
  assert.match(statusMove({ brief: picked }, { ...video, songNeeded: true }).call.input.search, /^<this video's sound in music words: lane, mood, instruments>$/);
  const sound = { ...picked, fields: { ...picked.fields, look_sound: line("slow piano") } };
  assert.match(statusMove({ brief: sound }, { ...video, songNeeded: true }).call.input.search, /^<.*\(the brief says: slow piano\)>$/, "the brief's line is a hint, the agent writes the music words");
  // Candidates found, no song in the project: list them; the list's own next measures, waits, imports or falls back.
  assert.deepEqual([statusMove({ brief: picked }, { ...video, songNeeded: "pick" }).step, statusMove({ brief: picked }, { ...video, songNeeded: "pick" }).call.input], ["pick the song: list the candidates ranked, import the best fit", { topic: "soundtrack" }]);
  // Sound first: a song in the project and someone at the app names the radio call, then the wait, then the apply.
  assert.deepEqual([statusMove({ brief: picked }, { ...video, radio: { phase: "ask" } }).call.input.action, statusMove({ brief: picked }, { ...video, radio: { phase: "ask" } }).step.startsWith("sound first")], ["radio", true]);
  assert.deepEqual(statusMove({ brief: picked }, { ...video, radio: { phase: "wait", id: "T2" } }).call.input, { action: "ask", id: "T2" });
  assert.deepEqual(statusMove({ brief: picked }, { ...video, radio: { phase: "apply", id: "T2" } }).call.input, { action: "radio", apply: "T2" });
  const song = (id, more = {}) => ({ id, title: id.toUpperCase(), ...more });
  const moves = [
    songListMove([song("a"), song("b")], []),
    songListMove([song("a", { queued: true }), song("b", { measure: {} })], [song("b", { measure: {} })]),
    songListMove([song("a", { measure: {} }), song("b", { measure: {} }), song("c", { failed: "no" })], [song("b"), song("a")]),
    songListMove([song("a", { failed: "Sign in to confirm" }), song("b", { failed: "x" })], []),
    songListMove([], []),
  ].map((move) => move?.call.input ?? null);
  assert.deepEqual(moves, [{ topic: "soundtrack", measure: "<id of the likeliest song above>" }, { topic: "soundtrack" }, { action: "import", file: "b" }, { topic: "music" }, null]);
  assert.notEqual(statusMove({ brief: picked }, video).call?.input?.topic, "soundtrack", "a song chosen: no song step");
  // The picked sketch's font fills the fonts step (lockCall).
  const withSketch = { ...picked, treatments: { ...picked.treatments, picked: { ...picked.treatments.picked, sketch: { round: "T1", letter: "A", song: "/api/media/song.m4a", font: "Space Mono", line: null } } } };
  const font = lockCall({ brief: withSketch }).input.fields.style.fonts;
  assert.equal(font?.display?.family, "Space Mono");
  assert.deepEqual([fromAppWindow({ headers: { "sec-fetch-site": "same-origin" } }), fromAppWindow({ headers: {} })], [true, false], "agent calls (Node fetch) are not the app");
});

test("origin word, no person footage: next is the footage search for the quote and the word, then a scan wanting it; with person footage or a titled find: unchanged", () => {
  const origin = { words: [{ word: "tower", count: 11, of: 15 }] };
  const about = { text: "the keeper", by: "you", quote: "the keeper" };
  const found = originFootage({ origin, about, footage: { candidates: [{ title: "Keeper at rest" }] }, personClips: 0 });
  assert.deepEqual(found, { word: "tower", query: "the keeper tower" });
  const search = { tool: "library", input: { topic: "footage", search: "the keeper tower" } };
  // After a footage search for other words, a footage scan or an inspire search: the origin search.
  assert.deepEqual(originFootageNext({ found, topic: "footage", input: { search: "keeper fight" } }), search);
  assert.deepEqual(originFootageNext({ found, topic: "footage", input: { scan: "F1" } }), search);
  assert.deepEqual(originFootageNext({ found, topic: "inspire", input: { search: "keeper edit" } }), search);
  assert.equal(originFootageNext({ found, topic: "inspire", input: { name: "yt:abc" } }), null);
  assert.equal(originFootageNext({ found, topic: "inspire", input: { search: "whoosh", kind: "sounds" } }), null);
  // The origin search itself: a scan wanting the word when it found something, else the answer's own call.
  assert.deepEqual(originFootageNext({ found, topic: "footage", input: { search: "The keeper tower" }, reply: { data: { candidates: [{ code: "F1" }] } } }),
    { tool: "library", input: { topic: "footage", scan: "top", want: "tower" } });
  assert.equal(originFootageNext({ found, topic: "footage", input: { search: "the keeper tower" }, reply: { data: { candidates: [] } } }), null);
  // A scan that wants the word is left alone: its next call is the import.
  assert.equal(originFootageNext({ found, topic: "footage", input: { scan: "top", want: "the tower" } }), null);
  // The person's own footage, or a found video whose title has the word: nothing changes.
  assert.equal(originFootage({ origin, about, footage: null, personClips: 1 }), null);
  assert.equal(originFootage({ origin, about, footage: { candidates: [{ title: "Keeper climbs the Tower" }] }, personClips: 0 }), null);
  assert.equal(originFootage({ origin: { skipped: "offline" }, about, personClips: 0 }), null);
  assert.equal(originFootageNext({ found: null, topic: "footage", input: { scan: "F1" } }), null);
  // A studied reference with the word in its title gets the lookup line.
  assert.equal(originReferenceLine(found, "Keeper tower edit"), 'to find the footage it shows: library {topic:"footage", search:"the keeper tower"}');
  assert.equal(originReferenceLine(found, "Keeper edit"), "");
});

// Steps from the material (material-steps.mjs): invented facts, no server.
const word = (index, text, start, end = start + 0.3) => ({ index, text, start, end });
const VOICE = { name: "vo", sig: "v1", cut: false, words: [word(0, "we", 0), word(1, "we", 0.4), word(2, "um", 0.8), word(3, "build", 1.2), word(4, "tools", 2.8), word(5, "fast", 3.2)] };

test("materialSteps: cut the slips, then captions, then the dip, then sounds on the actions, each a filled edit with its fact", () => {
  const facts = { scene: null, voices: [VOICE], captions: false, noCaptions: false, music: [{ name: "song", sig: "m1", start: 0, end: 10, ducked: false }], actions: [{ id: "a1", kind: "whoosh", at: 1 }, { id: "a2", kind: "impact", at: 4 }], effects: 0 };
  const steps = materialSteps(facts);
  assert.deepEqual(steps.map((step) => step.key), ["cut_speech:vo", "add_captions:vo", "duck_audio:song", "place_sounds"]);
  assert.deepEqual(steps.map((step) => step.call.input.ops[0]), [
    { op: "cut_speech", layer: "vo", words: [0, 2], pauses: "natural" },
    { op: "add_captions", speech: "vo" },
    { op: "duck_audio", layer: "song", under: ["vo"] },
    { op: "place_sounds", at: "all" },
  ]);
  assert.deepEqual(steps.map((step) => step.why), [
    "vo plays 1 repeat, 1 filler, 1 pause over 0.6 s (1.3 s)",
    "1.8 s of speech in vo, no caption layer",
    "song plays under 1.8 s of speech (vo), no dip",
    "2 visible actions (a1 whoosh 1 s, a2 impact 4 s), 0 sound effects",
  ]);
  // Done, or the person said no words on screen: no step.
  assert.deepEqual(materialSteps({ ...facts, voices: [{ ...VOICE, cut: true }], captions: true, music: [{ ...facts.music[0], ducked: true }], effects: 1 }), []);
  assert.equal(materialSteps({ ...facts, noCaptions: true }).some((step) => step.key.startsWith("add_captions")), false);
  assert.equal(briefSaysNoCaptions({ fields: { never: { text: "no captions, the picture talks", by: "you" } } }), true);
  assert.equal(briefSaysNoCaptions({ fields: { ask: [{ text: "cut my interview with captions" }] } }), false);
});

test("offeredOpen: a step is offered on one revision; an edit since that left its layers alone skips it; changed layers offer it again", () => {
  const steps = materialSteps({ voices: [VOICE], captions: false });
  const offered = { "cut_speech:vo": { sig: "v1", rev: 7 } };
  assert.equal(offeredOpen(steps, offered, 7).key, "cut_speech:vo", "the same revision says the same call");
  assert.equal(offeredOpen(steps, offered, 8).key, "add_captions:vo", "skipped: the next one");
  assert.equal(offeredOpen(steps, { "cut_speech:vo": { sig: "v0", rev: 3 } }, 8).key, "cut_speech:vo", "the voice changed since");
});

test("a call's why is printed right before next: in a text answer, and as the key before next in a JSON one", () => {
  const next = { tool: "edit", input: { ops: [{ op: "add_captions", speech: "vo" }] }, why: "14.2 s of speech in vo, no caption layer" };
  assert.equal(answerText({ text: "rev 3" }, next), `rev 3\nwhy: 14.2 s of speech in vo, no caption layer\nnext: ${callText(next)}`);
  assert.deepEqual(Object.entries(JSON.parse(answerText({ data: { rev: 3 }, json: true }, next))).slice(-2), [["why", next.why], ["next", callText(next)]]);
});

test("voiceFact and musicFact: a muted clip says no heard speech; a Duck dip counts as ducked", () => {
  const scene = createScene({ id: "s1", name: "main", width: 1920, height: 1080, duration: 10, layers: [] });
  const transcript = { words: [{ text: "hello", start: 0.5, end: 0.9 }, { text: "there", start: 1, end: 1.4 }, { text: "friend", start: 5, end: 5.4 }] };
  const vo = { id: "vo", name: "vo", type: "audio", src: "/api/media/vo.wav", volume: 1, mediaStart: 0, mediaSourceDuration: 10, animations: [] };
  scene.layers.push(vo);
  assert.deepEqual(voiceFact(scene, vo, transcript).words.map((entry) => entry.text), ["hello", "there", "friend"]);
  scene.layers[0] = { ...vo, volume: 0 };
  assert.deepEqual(voiceFact(scene, scene.layers[0], transcript).words, []);
  const song = { id: "m", name: "song", type: "audio", src: "/api/media/song.m4a", volume: 1, mediaStart: 0, mediaSourceDuration: 10, animations: [{ id: "d1", name: "Duck down", type: "volume", start: 0.3, duration: 0.15, to: { volume: 0.3 } }] };
  assert.equal(musicFact(scene, song).ducked, true);
  assert.equal(musicFact(scene, { ...song, animations: [] }).ducked, false);
});

// The sound line (silent-hits.mjs): moves this edit made or changed on the song's hits with no
// sound effect are counted in the receipt, and its next call sounds them all; status says the count.
test("an edit that adds a move on the song's hits names the silent ones and sounds them next; a rename or 'no sound effects' says nothing", async (t) => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-test-next-sound-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const store = await openStore(dataRoot);
  const agentState = createAgentStateStore(dataRoot);
  const shake = (id, start) => ({ id, name: id, kind: "effect", effect: "wiggle", start, duration: 0.1, easing: "linear", keepStill: "both", to: { wiggleX: 20, wiggleY: 0, speed: 8 } });
  // The two sounds' library records (no file is read: the check runs on saved facts only).
  const [song, hit] = ["11111111-1111-4111-8111-111111111111.mp3", "22222222-2222-4222-8222-222222222222.wav"];
  await mkdir(path.join(dataRoot, "media"), { recursive: true });
  for (const id of [song, hit]) await writeFile(path.join(dataRoot, "media", `${id}.json`), JSON.stringify({ id, name: id, kind: "audio", mime: "audio/mpeg", duration: 8 }));
  // Onsets at 1, 2, 3 and 4 s; shakes at 1, 2 and 4 (an effect plays at 4) and 5 (off the song's hits).
  await store.createProject(createDocument({ id: "p", name: "p", cues: [1, 2, 3, 4].map((time, index) => ({ name: `onset-${index + 1}`, time, kind: "onset" })), scenes: [createScene({ id: "s1", name: "main", duration: 8, layers: [
    { id: "box", name: "box", type: "rectangle", x: 0, y: 0, width: 640, height: 360, fill: "#202020", animations: [shake("w1", 1), shake("w2", 2), shake("w4", 4), shake("w5", 5)] },
    { id: "song", name: "song", type: "audio", src: `/api/media/${song}`, mediaDuration: 8 },
    { id: "sfx-hit-1", name: "sfx-hit-1", type: "audio", src: `/api/media/${hit}`, mediaStart: 3.95, mediaDuration: 0.3 },
  ] })] }));
  const service = createAgentService({ store, agentState, agentDirectory: path.join(dataRoot, "agent"), mediaRoot: path.join(dataRoot, "media"),
    exportBatches: {}, fontCatalog: { async loadInto() {} }, loadFonts: async () => [], listMedia: async () => [], operationContext: async () => ({}),
    saveDocument: (projectId, before, saved, revision, options) => store.updateProject(projectId, saved, revision, options) });
  await service.call("edit", { project: "p", ops: ["reference", "treatments"].map((code) => ({ op: "waive_check", code, target: "*", reason: "a next-call test" })) });
  await service.call("notes", { project: "p", action: "brief", fields: { message: { text: "The keeper is back", by: "guessed" } } });
  const receipt = async (ops) => { const reply = await service.call("edit", { project: "p", ops }); assert.equal(reply.isError, undefined, reply.text); return JSON.parse(reply.text); };
  const sounds = 'edit {"ops":[{"op":"place_sounds","scene":"s1","at":"all"}]}';
  // A shake at 3.03 s (1 frame from the onset at 3): 1, 2 and 3 play silent; 4 has its effect, 5 is off the hits.
  const added = await receipt([{ op: "add_animation", layer: "box", animation: shake("w3", 3.03) }]);
  assert.equal(added.sound, '3 moves on the song\'s hits play silent: edit {ops:[{op:"place_sounds", scene:"s1", at:"all"}]}');
  assert.equal(added.next, sounds, JSON.stringify(added));
  assert.match((await service.call("status", { project: "p" })).text, /^sound: 3 moves on the song's hits play silent/m);
  // A rename leaves the moves as they were: no line, and the next call is kino's own.
  const renamed = await receipt([{ op: "update_layer", layer: "box", properties: { name: "plate" } }]);
  assert.equal(renamed.sound, undefined);
  assert.notEqual(renamed.next, sounds);
  // The brief says no sound effects: a new move on a hit says nothing.
  await service.call("notes", { project: "p", action: "brief", fields: { look_sound: { text: "the song alone, no sound effects", by: "guessed" } } });
  const quiet = await receipt([{ op: "update_animation", animation: "w3", properties: { start: 3 } }]);
  assert.equal(quiet.sound, undefined);
  assert.notEqual(quiet.next, sounds);
});

// The first compose: the shape the person named, else the shape most listed clips share, else the
// scene's own ratio (a 1080x1920 scene is a guess until someone says it plays on a phone).
test("an empty portrait video with two landscape clips and no plays_on gets a 16:9 compose next; the shape the person named wins", async (t) => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-test-next-compose-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const store = await openStore(dataRoot);
  const agentState = createAgentStateStore(dataRoot);
  await store.createProject(createDocument({ id: "p", name: "p", scenes: [createScene({ id: "s1", name: "main", width: 1080, height: 1920, duration: 24, layers: [] })] }));
  const clip = (name, width, height) => ({ id: `${name}.mp4`, projectId: "p", name: `${name}.mp4`, mime: "video/mp4", kind: "video", width, height, duration: 4 });
  const clips = [clip("a", 1920, 1080), clip("b", 1920, 1080)];
  const service = createAgentService({ store, agentState, agentDirectory: path.join(dataRoot, "agent"), mediaRoot: path.join(dataRoot, "media"),
    exportBatches: {}, fontCatalog: { async loadInto() {} }, loadFonts: async () => [], listMedia: async () => clips });
  await service.call("edit", { project: "p", ops: ["reference", "treatments"].map((code) => ({ op: "waive_check", code, target: "*", reason: "a next-call test" })) });
  await service.call("notes", { project: "p", action: "brief", fields: { message: { text: "The keeper is back", by: "guessed" } } });
  const next = async () => (await service.call("check", { project: "p", pixels: false, rules: ["assertions"] })).text.match(/^next: (.*)$/m)?.[1];
  assert.equal(await next(), 'edit {"ops":[{"op":"compose","footage":["a.mp4","b.mp4"],"format":"16:9"}]}');
  // A split that is no majority, and one clip alone, keep the scene's shape.
  clips.push(clip("c", 1080, 1920), clip("d", 1080, 1920));
  assert.match(await next(), /"format":"9:16"/);
  clips.splice(1, 3);
  assert.match(await next(), /"format":"9:16"/);
  // Two landscape clips again: a guessed phone keeps their shape; the person's own phone wins.
  clips.push(clip("b", 1920, 1080));
  const playsOn = (line, more = {}) => service.call("notes", { project: "p", action: "brief", fields: { plays_on: line, ...more } });
  assert.equal((await playsOn({ text: "a phone", by: "guessed" })).isError, undefined);
  assert.match(await next(), /"format":"16:9"/);
  const yours = await playsOn({ text: "a phone", by: "you", quote: "it plays on my phone" }, { ask: "The keeper is back, it plays on my phone" });
  assert.equal(yours.isError, undefined, yours.text);
  assert.match(await next(), /"format":"9:16"/);
});
