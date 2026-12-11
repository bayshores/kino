// Inspire through the agent service on a real server (POST /api/agent/<verb>) and the dashboard
// routes, with a stub yt-dlp (tests/fixtures/inspire/stub-yt-dlp.mjs) and a generated video, so
// nothing goes online: library {topic:"inspire"} searches, measures and saves; edit
// borrow_rhythm turns the cuts into cue marks; the dashboard's snapshot carries it all.
import assert from "node:assert/strict";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, test } from "node:test";
import { ffmpeg, run, skipWithoutMediaTools, startTestServer } from "./media.test.support.mjs";
import { jsonBlocks, skillSection } from "./skill.test.support.mjs";
import { REFERENCE_LOOKUP, SEEN_AS, noMakerLine, readCallFor, seenNames } from "./agent/seen-names.mjs";
import { AGENT_OPERATION_TYPES } from "./agent/translate.mjs";
import { searchGuide } from "./agent/service.mjs";

const STUB = fileURLToPath(new URL("../tests/fixtures/inspire/stub-yt-dlp.mjs", import.meta.url));
// Best first: the most viewed of the recorded search, sixth on YouTube's own list.
const FIRST = "yt:OAH0MoAv2CI";
const LAST = "yt:RpowN_JNIsQ";

let server;
let folder;
before(async () => {
  if (skipWithoutMediaTools) return;
  folder = await mkdtemp(path.join(tmpdir(), "kino-agent-inspire-"));
  // 6 s with cuts at 1, 2, 3.24 and 4.52 s and a beat every 0.5 s (see inspire.test.mjs).
  const video = path.join(folder, "generated.mp4");
  await run(ffmpeg, ["-v", "error", "-y",
    "-f", "lavfi", "-i", "testsrc2=s=320x180:r=25:d=1", "-f", "lavfi", "-i", "smptebars=s=320x180:r=25:d=1",
    "-f", "lavfi", "-i", "mandelbrot=s=320x180:r=25", "-f", "lavfi", "-i", "rgbtestsrc=s=320x180:r=25:d=1.25",
    "-f", "lavfi", "-i", "cellauto=s=320x180:r=25:rule=110",
    "-f", "lavfi", "-i", "aevalsrc='0.8*sin(2*PI*70*t)*exp(-25*mod(t,0.5))+0.3*sin(2*PI*1500*t)*exp(-80*mod(t,0.5))':s=22050:d=6",
    "-filter_complex", "[2:v]trim=duration=1.25,setpts=PTS-STARTPTS[m];[4:v]trim=duration=1.5,setpts=PTS-STARTPTS[c];[0:v][1:v][m][3:v][c]concat=n=5:v=1:a=0,format=yuv420p[v]",
    "-map", "[v]", "-map", "5:a", "-c:v", "libx264", "-preset", "veryfast", "-c:a", "aac", "-shortest", video]);
  server = await startTestServer({ env: { KINO_YTDLP: STUB, KINO_INSPIRE_THUMBS: "off", STUB_YTDLP_VIDEO: video } });
});
after(async () => {
  await server?.stop();
  if (folder) await rm(folder, { recursive: true, force: true });
});

async function agent(verb, body = {}) {
  const response = await server.api(`/api/agent/${verb}`, { method: "POST", body });
  assert.equal(response.status, 200, `${verb} answers 200`);
  return response.json();
}

async function asYou(verb, body) {
  const keyed = await server.api("/api/dashboard/review-key", { method: "POST", headers: { "sec-fetch-site": "same-origin", origin: server.baseUrl } });
  const { key } = await keyed.json();
  const response = await server.api(`/api/dashboard/act/${verb}`, { method: "POST", headers: { "x-kino-review": key }, body });
  assert.equal(response.status, 200);
  return response.json();
}

test("an agent searches YouTube, reads one reference's cuts and borrows its rhythm as cue marks", { skip: skipWithoutMediaTools }, async () => {
  await agent("project", { action: "create", id: "insp", name: "Inspire", width: 640, height: 360, duration: 3 });
  const found = await agent("library", { topic: "inspire", project: "insp", search: "fast cut walking edit" });
  assert.match(found.text, /^inspire "fast cut walking edit": 6 found on YouTube/);
  assert.match(found.text, /1\) yt:OAH0MoAv2CI 'Cuts & Transitions 101' · RocketJump Film School · 11:41 · 4\.5M views/);
  assert.ok(found.text.length < 8000 * 2, "small answer");

  // The last result still waits its turn: its rhythm cannot be borrowed yet.
  const early = await agent("edit", { project: "insp", ops: [{ op: "borrow_rhythm", ref: LAST, fit: true }] });
  assert.equal(early.isError, true);
  assert.match(early.text, /not measured yet/);

  const one = await agent("library", { topic: "inspire", project: "insp", name: FIRST });
  assert.match(one.text, /measured the first 6 s of 11:41: 5 shots · 0\.67 cuts\/s · median shot 1\.2 s \(2\.48 beats, about 2 at 120 bpm\) · longest 1\.5 s \(the end\) · cuts on the beat 3 of 4 \(120 bpm\)/);
  // The cut facts saved with the numbers: the answer's data keeps their summary and a count, not each cut.
  assert.deepEqual([one.data.ref.numbers.picture.cuts, "jumps" in one.data.ref.numbers.picture], [4, false]);
  // The fingerprint and the frame strips kept around its cuts; look shows them.
  assert.match(one.text, /^fingerprint \(numbers only/m);
  assert.match(one.text, /^frame strips kept: \d+ .*look \{mode:"reference", ref:"yt:OAH0MoAv2CI", t:/m);
  const strips = await agent("look", { project: "insp", mode: "reference", ref: FIRST, t: 2 });
  assert.match(strips.text, /^reference yt:OAH0MoAv2CI strips \(nearest 2s\): .*2(\.\d+)?s cut/);
  // What the agent sees there leads to the kino names that make it.
  assert.equal(strips.text.split("\n")[1], REFERENCE_LOOKUP);
  assert.equal(strips.images.length, 1);
  assert.equal((await agent("look", { project: "insp", mode: "reference", ref: "yt:dQw4w9WgXcQ" })).isError, true);
  // No brief, so no compare step; a take that names nothing is refused with the ready call (nothing is saved).
  const vague = await agent("library", { topic: "inspire", project: "insp", name: `save ${LAST}`, take: "x" });
  assert.match(vague.data.reason, /^library \{"topic":"inspire","name":"save yt:\S+","take":"<structure, pacing, type, transitions or sound: what this edit takes>"\}: a take names one of structure, pacing/, vague.text);

  const borrowed = await agent("edit", { project: "insp", ops: [{ op: "borrow_rhythm", ref: FIRST, fit: true }] });
  assert.notEqual(borrowed.isError, true, borrowed.text);
  const record = await (await server.api("/api/projects/insp")).json();
  const cues = record.document.cues.filter((cue) => cue.name.startsWith("rhythm-"));
  assert.deepEqual(cues.map((cue) => cue.kind), ["marker", "marker", "marker", "marker"]);
  // The 6 s measured fit the 3 s scene: its shot lengths at half, in a new order seeded by the project (never its cut times).
  assert.deepEqual(cues.map((cue) => Math.round(cue.time * 8) / 8), [0.5, 1, 1.75, 2.375]);
  // Borrowing again (as measured, fit:false) replaces them: only the cuts inside the 3 s scene stay.
  await agent("edit", { project: "insp", ops: [{ op: "borrow_rhythm", ref: FIRST, fit: false }] });
  const again = (await (await server.api("/api/projects/insp")).json()).document.cues.filter((cue) => cue.name.startsWith("rhythm-"));
  assert.deepEqual(again.map((cue) => cue.time), [1, 2]);
  // The borrowed reference is saved in the project; nothing of the video is in it.
  const listed = await agent("library", { topic: "inspire", project: "insp" });
  assert.match(listed.text, /inspire searches \(name:"forget <n>" removes one\): 1\) "fast cut walking edit" 6 found · by agent/);
  assert.match(listed.text, /saved 1:\nyt:OAH0MoAv2CI/);
  assert.equal(JSON.stringify(record.document).includes("youtube"), false);
  // look reference without ref lists the saved ones; a new project copies them in one call.
  assert.match((await agent("look", { project: "insp", mode: "reference" })).text, /^saved references 1 \(.*\):\nyt:OAH0MoAv2CI "/);
  await agent("project", { action: "create", id: "insp-copy", name: "Inspire copy", width: 640, height: 360, duration: 3 });
  assert.match((await agent("look", { project: "insp-copy", mode: "reference" })).text, /^saved references: none/);
  // versus with none saved names the call that copies another project's, with a project that has some.
  const bare = await agent("look", { project: "insp-copy", mode: "versus" });
  assert.equal(bare.isError, true);
  assert.match(JSON.parse(bare.text).reason, /or copy the ones another project saved: library \{topic:"inspire", name:"copy insp"\} \(projects with saved references: insp\)/);
  const copied = await agent("library", { topic: "inspire", project: "insp-copy", name: "copy insp" });
  assert.match(copied.text, /^Copied 1 saved reference from insp to insp-copy \(1 saved\): yt:OAH0MoAv2CI\. Say what this edit takes from yt:OAH0MoAv2CI: library \{topic:"inspire", name:"save yt:OAH0MoAv2CI", take:"</, "a copied reference with no take in its source names the call that adds one");
  const help = await agent("library", { topic: "op", name: "borrow_rhythm" });
  assert.match(help.text, /^borrow_rhythm \{ref, fit\?, at\?, scene\?, seed\?, order\?\}/);
});

test("for a briefed video the search drops results far longer than it and says which; an unbriefed project drops none", { skip: skipWithoutMediaTools }, async () => {
  await agent("project", { action: "create", id: "insp-brief", name: "Inspire brief", width: 640, height: 360, duration: 3 });
  const saved = await agent("notes", { project: "insp-brief", action: "brief", fields: { message: { text: 'A "Quillby" launch for hosts', by: "guessed" } } });
  assert.equal(saved.isError, undefined, saved.text);
  const found = await agent("library", { topic: "inspire", project: "insp-brief", search: "Quillby edit", count: 3 });
  // The recorded results are 10 s to 701 s: for a 3 s video, over 90 s is dropped, and the line names them.
  assert.match(found.text, /\nDropped 4: 4 over 90 s \(the video is 3 s\)\. First: "5 Fast Tips for Fast-Cut Editing" yt:tgEWNHVbk3U, /);
  assert.deepEqual(found.data.dropped, { "over 90 s (the video is 3 s)": 4 });
  assert.equal(found.data.results.length, 2);
  // A briefed video of 5 s or more: one search compares nothing, and the same words again (any case) still none.
  await agent("project", { action: "create", id: "insp-gate", name: "Inspire gate", width: 640, height: 360, duration: 6 });
  await agent("notes", { project: "insp-gate", action: "brief", fields: { message: { text: 'A "Quillby" launch for hosts', by: "guessed" } } });
  const first = await agent("library", { topic: "inspire", project: "insp-gate", search: "Quillby edit", count: 3 });
  await agent("library", { topic: "inspire", project: "insp-gate", search: "QUILLBY  edit " });
  const unread = await agent("library", { topic: "inspire", project: "insp-gate", name: `save ${first.data.results[0].id}`, take: "pacing: short shots" });
  assert.match(unread.data.reason, /^library \{"topic":"inspire","search":"<Quillby plus other words: [^"]*>"\} first: nothing was compared yet \(0 of \d results read, and no second search with results of its own\)\. Search again with other words, or read \d of the results/, unread.text);
  // A waived reference check has no compare step, so a save is not held for it; a take for a long reference names two times of it,
  // and the retry call never grows when it is sent as written.
  const waive = await agent("edit", { project: "insp-gate", ops: [{ op: "waive_check", code: "reference", target: "*", reason: "the test saves without the order" }] });
  assert.notEqual(waive.isError, true, waive.text);
  const long = first.data.results.find((one) => one.duration >= 26);
  assert.ok(long, `a result over 26 s for the 6 s video: ${JSON.stringify(first.data.results.map((one) => one.duration))}`);
  const vague = await agent("library", { topic: "inspire", project: "insp-gate", name: `save ${long.id}`, take: "pacing: long holds" });
  assert.match(vague.data.reason, /"take":"pacing: long holds, from <m:ss> to <m:ss>"\}: .*the take names it as two times/, vague.text);
  // A take with two faults (no technique named, no stretch) is refused once, naming both, with one call.
  const both = await agent("library", { topic: "inspire", project: "insp-gate", name: `save ${long.id}`, take: "x" });
  assert.match(both.data.reason, /: a take names one of structure, pacing.*; and .*the take names it as two times.* \(2 things to fix\)\.$/, both.text);
  const sent = await agent("library", { topic: "inspire", project: "insp-gate", name: `save ${long.id}`, take: "pacing: long holds, from <m:ss> to <m:ss>" });
  assert.equal(sent.data.reason.match(/from <m:ss> to <m:ss>/g).length, 1, sent.data.reason);
  const range = await agent("library", { topic: "inspire", project: "insp-gate", name: `save ${long.id}`, take: "pacing: long holds, from 0:05 to 0:20." });
  assert.match(range.text, /^Saved yt:\S+ in insp-gate \(1 saved\)\. Takes: pacing: long holds, from 0:05 to 0:20\./, range.text);
  // No brief: only a release is dropped by its title, so all 6 show and nothing is said.
  await agent("project", { action: "create", id: "insp-plain", name: "Inspire plain", width: 640, height: 360, duration: 3 });
  const plain = await agent("library", { topic: "inspire", project: "insp-plain", search: "Quillby edit" });
  assert.doesNotMatch(plain.text, /Dropped/);
  assert.equal(plain.data.dropped, undefined);
});

test("an agent proposes ideas from a reference; only the person turns them on or off and allows them", { skip: skipWithoutMediaTools }, async () => {
  const ideas = { ref: FIRST, take: [
    { title: "a quiet ending", from: 4.6, to: 6, what: "the last shot holds", why: "the stop lands after the speed", use: "end on a 2 s hold", place: { at: 1 } },
    { title: "fast cuts", from: 1, to: 3.3, what: "3 cuts in 2.3 s", why: "it wakes you up", use: "cut the opening fast", tags: ["fast-cuts"] },
  ], skip: [{ title: "the beat", why: "only 3 of 4 cuts land on it" }] };
  // The person cannot propose ideas, and an agent cannot answer them.
  assert.match((await asYou("library", { topic: "inspire", project: "insp", ideas })).text, /come from your agent/);
  await assert.rejects(agent("library", { topic: "inspire", project: "insp", ideas: { ref: FIRST, take: [{ title: "x", from: 99, what: "a", why: "b", use: "c" }] } }).then((reply) => { if (reply.isError) throw new Error(reply.text); }), /from is a time in the reference, 0 to 6 s/);
  const proposed = await agent("library", { topic: "inspire", project: "insp", ideas });
  assert.notEqual(proposed.isError, true, proposed.text);
  assert.match(proposed.text, /^I1: 2 ideas from yt:OAH0MoAv2CI wait for the person on the inspire screen \(F3\), with 1 skipped\.$/m);
  assert.match(proposed.text, /^1\) fast cuts \(0:01 to 0:03\): cut the opening fast$/m, "numbered in time order");
  assert.match(proposed.text, /^3\) skipped: the beat: only 3 of 4 cuts land on it$/m);
  assert.equal((await agent("library", { topic: "inspire", project: "insp", name: "allow ideas" })).isError, true);
  // The dashboard snapshot carries them, with the strips the screen draws.
  const snapshot = await (await server.api("/api/dashboard/snapshot?project=insp")).json();
  assert.equal(snapshot.inspire.ideas.status, "waiting");
  assert.deepEqual(snapshot.inspire.ideas.take.map((idea) => [idea.n, idea.title, idea.on]), [[1, "fast cuts", true], [2, "a quiet ending", true]]);
  assert.ok(snapshot.inspire.ideas.strips.length > 0 && snapshot.inspire.ideas.seconds === 6);
  const strip = await server.api(`/api/dashboard/inspire/strip/OAH0MoAv2CI/${snapshot.inspire.ideas.strips[0].file}`);
  assert.equal(strip.status, 200);
  assert.equal(strip.headers.get("content-type"), "image/jpeg");
  assert.equal((await server.api("/api/dashboard/inspire/strip/OAH0MoAv2CI/..%2Fx.json")).status, 404);
  // The person turns 2 off and 3 (skipped) on, then allows.
  assert.match((await asYou("library", { topic: "inspire", project: "insp", name: "idea 2 off" })).text, /a quiet ending: off/);
  assert.match((await asYou("library", { topic: "inspire", project: "insp", name: "idea 3" })).text, /the beat: on/);
  const allowed = await asYou("library", { topic: "inspire", project: "insp", name: "allow ideas", note: "keep it short" });
  assert.match(allowed.text, /^Allowed 2 ideas/);
  assert.equal((await asYou("library", { topic: "inspire", project: "insp", name: "allow ideas" })).isError, true, "answered once");
  // The agent hears it on its next call.
  const next = await agent("status", { project: "insp" });
  assert.match(next.text, /I1 allowed by the person: use 1 "fast cuts" \(0:01 to 0:03\): cut the opening fast; 3 "the beat" \(you skipped it; the person wants it anyway\)\. Not using: 2 "a quiet ending"\. Their note: "keep it short"\./);
});

test("the person searches and unsaves from the dashboard; the snapshot carries searches, refs and numbers", { skip: skipWithoutMediaTools }, async () => {
  const searched = await asYou("library", { topic: "inspire", project: "insp", search: "vlog hyperlapse" });
  assert.match(searched.text, /"vlog hyperlapse": 6 found/);
  const unsaved = await asYou("library", { topic: "inspire", project: "insp", name: `unsave ${FIRST}` });
  assert.match(unsaved.text, /Unsaved yt:OAH0MoAv2CI in insp \(0 saved\)/);
  const snapshot = await (await server.api("/api/dashboard/snapshot?project=insp")).json();
  const { inspire } = snapshot;
  assert.deepEqual(inspire.searches.map((search) => [search.query, search.count, search.by === "you" ? "you" : search.by.name]),
    [["fast cut walking edit", 6, "agent"], ["vlog hyperlapse", 6, "you"]]);
  assert.deepEqual(inspire.saved, []);
  assert.equal(inspire.refs[FIRST].numbers.shots, 5);
  assert.equal((await server.api("/api/dashboard/inspire/thumb/OAH0MoAv2CI")).status, 404, "thumbnails are off in this test");
  assert.equal((await server.api("/api/dashboard/inspire/thumb/..%2Fx")).status, 404);
  // cancel stops what still waits; the work folder holds no video afterwards.
  const cancelled = await asYou("library", { topic: "inspire", project: "insp", name: "cancel" });
  assert.match(cancelled.text, /^(Stopped measuring|Nothing was being measured)/);
  for (let tries = 0; tries < 100; tries += 1) {
    const work = await readdir(path.join(server.dataDirectory, "inspire", "work")).catch(() => []);
    if (!work.length) break;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.deepEqual(await readdir(path.join(server.dataDirectory, "inspire", "work")).catch(() => []), []);
});

test("an agent given a YouTube link measures it directly, as name or as search, with no search first", { skip: skipWithoutMediaTools }, async () => {
  // Not in the recorded search: kino reads its title and length with yt-dlp, then measures it.
  const one = await agent("library", { topic: "inspire", project: "insp", name: "measure yt:G9wj1YA0DYI" });
  assert.notEqual(one.isError, true, one.text);
  assert.match(one.text, /^yt:G9wj1YA0DYI 'Stub video G9wj1YA0DYI' · Stub channel · 0:57 · https:\/\/www\.youtube\.com\/watch\?v=G9wj1YA0DYI/);
  assert.match(one.text, /measured the first 6 s of 0:57: 5 shots/);
  // A full link in search is that one video too (here youtu.be, and one the recorded search knows).
  const linked = await agent("library", { topic: "inspire", project: "insp", search: "https://youtu.be/ghBpKLARE_8" });
  assert.notEqual(linked.isError, true, linked.text);
  assert.match(linked.text, /^yt:ghBpKLARE_8 'Fast Cuts SFX/);
  assert.match(linked.text, /measured all 6 s|measured the first 6 s/);
  // The screen shows each as a one-video search whose query is the link.
  const { inspire } = await (await server.api("/api/dashboard/snapshot?project=insp")).json();
  const link = inspire.searches.find((search) => search.ids?.[0] === "yt:G9wj1YA0DYI");
  assert.deepEqual([link.query, link.count, link.state], ["https://www.youtube.com/watch?v=G9wj1YA0DYI", 1, "done"]);
  assert.equal(inspire.refs["yt:G9wj1YA0DYI"].numbers.shots, 5);
  // Plain words that happen to be 11 letters stay a search.
  const words = await agent("library", { topic: "inspire", project: "insp", search: "walkingtour" });
  assert.match(words.text, /^inspire "walkingtour": 6 found/);
  // kind:"shorts" finds YouTube Shorts (vertical, /shorts/ links); a TikTok link is refused plainly.
  const shorts = await agent("library", { topic: "inspire", project: "insp", search: "app launch animation", kind: "shorts", count: 2 });
  // Best first: the 618-view Short (few views) is pushed below these two.
  assert.deepEqual(shorts.data.results.map((ref) => [ref.id, ref.vertical, ref.url.startsWith("https://www.youtube.com/shorts/")]), [["yt:-JUdWtzC1PY", true, true], ["yt:BDzufeEPQl0", true, true]]);
  const tiktok = await agent("library", { topic: "inspire", project: "insp", search: "https://www.tiktok.com/@scout2015/video/6718335390845095173" });
  assert.equal(tiktok.isError, true);
  assert.match(tiktok.text, /paste a YouTube Shorts link instead/);
  await agent("library", { topic: "inspire", project: "insp", name: "cancel" });
});

test("a video file on this computer is a reference: save its path, read its strips, look versus it, and the file stays where it is", { skip: skipWithoutMediaTools }, async () => {
  const file = path.join(folder, "generated.mp4");
  const before = (await readFile(file)).length;
  await agent("project", { action: "create", id: "insp-file", name: "Inspire file", width: 640, height: 360, duration: 3 });
  const saved = await agent("library", { topic: "inspire", project: "insp-file", name: `save ${file} as local-cut`, take: "pacing: short shots" });
  assert.notEqual(saved.isError, true, saved.text);
  const id = /Saved (file:[0-9a-f]{16}) as local-cut/.exec(saved.text)?.[1];
  assert.ok(id, saved.text);
  const one = await agent("library", { topic: "inspire", project: "insp-file", name: id });
  assert.match(one.text, /^file:[0-9a-f]{16} 'generated' · local file · 0:06\n/);
  assert.match(one.text, /measured all 6 s: 5 shots/);
  const strips = await agent("look", { project: "insp-file", mode: "reference", ref: id, t: 2 });
  assert.match(strips.text, /^reference file:[0-9a-f]{16} strips \(nearest 2s\)/);
  assert.equal(strips.images.length, 1);
  // Not in kino's data as a copy: only strips, stills and numbers, and the file is as it was.
  assert.equal((await readFile(file)).length, before);
  const { inspire } = await (await server.api("/api/dashboard/snapshot?project=insp-file")).json();
  assert.deepEqual([inspire.refs[id].local, inspire.refs[id].clip], [true, undefined]);
  assert.match((await agent("library", { topic: "inspire", project: "insp-file" })).text, new RegExp(`saved 1:\\n${id}`));
  const versus = await agent("look", { project: "insp-file", mode: "versus" });
  assert.doesNotMatch(versus.text, /needs a saved reference/);
  assert.equal((await agent("library", { topic: "inspire", project: "insp-file", name: `${path.join(folder, "missing.mp4")}` })).isError, true);
});

test("sound effects: a sounds search measures each, the dashboard plays its preview, import keeps the credit, forget drops the search", { skip: skipWithoutMediaTools }, async () => {
  const found = await asYou("library", { topic: "inspire", project: "insp", search: "fast cut", kind: "sounds" });
  assert.match(found.text, /^inspire sounds "fast cut": 2 sound effects on YouTube \(60 s or less\)/);
  const SOUND = "yt:ghBpKLARE_8";
  const one = await agent("library", { topic: "inspire", project: "insp", name: SOUND });
  assert.match(one.text, /^sound effect: [\d.]+ s, peak [\d.]+ s, -?[\d.]+ LUFS · sounds from [\d.]+ s to [\d.]+ s/m, one.text);
  assert.equal(one.data.ref.kind, "sound");
  assert.equal(one.data.ref.sound.peaks.length, 64);
  const preview = await server.api("/api/dashboard/inspire/sound/ghBpKLARE_8");
  assert.equal(preview.status, 200);
  assert.equal(preview.headers.get("content-type"), "audio/mp4");
  assert.equal((await server.api("/api/dashboard/inspire/sound/OAH0MoAv2CI")).status, 404);
  const { inspire } = await (await server.api("/api/dashboard/snapshot?project=insp")).json();
  const search = inspire.searches.at(-1);
  assert.equal(search.kind, "sounds");
  // Import keeps the credit; a YouTube video stays refused.
  const imported = await agent("project", { action: "import", project: "insp", file: SOUND });
  assert.notEqual(imported.isError, true, imported.text);
  assert.equal(imported.data.media.mime, "audio/mp4");
  assert.deepEqual([imported.data.media.credit.channel, imported.data.media.credit.license], ["Lens Distortions", "unknown"]);
  const video = await agent("project", { action: "import", project: "insp", source: FIRST });
  assert.equal(video.isError, true);
  assert.match(video.text, /is not one of this video's songs yet\. As the song: .*; as footage: library \{topic/);
  const forgot = await asYou("library", { topic: "inspire", project: "insp", name: `forget ${search.n}` });
  assert.match(forgot.text, new RegExp(`^Forgot search ${search.n} \\("fast cut"\\)`));
  const after = (await (await server.api("/api/dashboard/snapshot?project=insp")).json()).inspire;
  assert.equal(after.searches.some((entry) => entry.n === search.n), false);
  await agent("library", { topic: "inspire", project: "insp", name: "cancel" });
});

test("without yt-dlp the search says how to install it",{ skip: skipWithoutMediaTools }, async () => {
  const missing = await startTestServer({ env: { KINO_YTDLP: path.join(folder, "no-yt-dlp"), KINO_INSPIRE_THUMBS: "off" } });
  try {
    const response = await missing.api("/api/agent/project", { method: "POST", body: { action: "create", id: "p", name: "p", width: 64, height: 64, duration: 1 } });
    assert.equal(response.status, 200);
    const answer = await (await missing.api("/api/agent/library", { method: "POST", body: { topic: "inspire", project: "p", search: "walk" } })).json();
    assert.equal(answer.isError, true);
    assert.match(answer.text, /yt-dlp is not installed, so kino cannot search YouTube\. Install it \(brew install yt-dlp\) or set KINO_YTDLP/);
    const link = await (await missing.api("/api/agent/library", { method: "POST", body: { topic: "inspire", project: "p", name: "measure yt:G9wj1YA0DYI" } })).json();
    assert.equal(link.isError, true);
    assert.match(link.text, /kino could not read yt:G9wj1YA0DYI from YouTube: yt-dlp is not installed/);
  } finally { await missing.stop(); }
});

test("the skill's inspire example runs as written (references/inspire.md)", { skip: skipWithoutMediaTools }, async () => {
  await agent("project", { action: "create", id: "skill-inspire", name: "Skill inspire", width: 1920, height: 1080, duration: 6, background: "#0b1020" });
  for (const { tool, ...call } of jsonBlocks(skillSection("Borrowing a rhythm from YouTube")).flat()) {
    const reply = await agent(tool, { project: "skill-inspire", ...call });
    assert.notEqual(reply.isError, true, `${tool} ${JSON.stringify(call)}: ${reply.text}`);
    if (tool === "edit") assert.equal(reply.data?.fixed, undefined, `kino had to fix ${JSON.stringify(call)}`);
  }
  const record = await (await server.api("/api/projects/skill-inspire")).json();
  assert.ok(record.document.cues.some((cue) => cue.name === "rhythm-3"));
  for (const { tool, ...call } of jsonBlocks(skillSection("Short vertical edits (YouTube Shorts)")).flat()) {
    const reply = await agent(tool, { project: "skill-inspire", ...call });
    assert.notEqual(reply.isError, true, `${tool} ${JSON.stringify(call)}: ${reply.text}`);
    assert.equal(reply.data.results[0].vertical, true, "the Shorts filter comes first");
  }
  for (const { tool, ...call } of jsonBlocks(skillSection("Fingerprint and frame strips")).flat()) {
    const reply = await agent(tool, { project: "skill-inspire", ...call });
    assert.notEqual(reply.isError, true, `${tool} ${JSON.stringify(call)}: ${reply.text}`);
  }
  for (const { tool, ...call } of jsonBlocks(skillSection("Proposing ideas to the person")).flat()) {
    const reply = await agent(tool, { project: "skill-inspire", ...call });
    assert.notEqual(reply.isError, true, `${tool} ${JSON.stringify(call)}: ${reply.text}`);
  }
});

// The brief's about line (written here straight into the saved state, so this test does not depend on
// how the brief tool saves it): the next brief save searches its quote, and the quote with the words
// after it in the person's message, once and keeps state.origin.
test("saving the brief with an about line searches the quote and the quote with the words beside it, never the message; a failing search keeps skipped and the save is unchanged", async () => {
  const data = await mkdtemp(path.join(tmpdir(), "kino-origin-"));
  const log = path.join(data, "yt.log");
  const stateFile = path.join(data, "agent", "projects", "orig.json");
  const boot = (env = {}) => startTestServer({ env: { MOTION_DATA_DIR: data, KINO_YTDLP: STUB, KINO_INSPIRE_THUMBS: "off", STUB_YTDLP_LOG: log, ...env } });
  const call = async (srv, verb, body) => (await srv.api(`/api/agent/${verb}`, { method: "POST", body })).json();
  const readState = async () => JSON.parse(await readFile(stateFile, "utf8"));
  const searches = async () => (await readFile(log, "utf8").catch(() => "")).split("\n").filter((line) => line.includes("ytsearch")).map((line) => JSON.parse(line).at(-1));
  const never = (text) => ({ project: "orig", action: "brief", fields: { never: { text, by: "guessed" } } });
  let srv;
  try {
    srv = await boot();
    await call(srv, "project", { action: "create", id: "orig", name: "Origin", width: 640, height: 360, duration: 3 });
    await call(srv, "notes", never("no stock music"));
    await srv.stop();
    // The person's about line, quoted from their message, and the message itself.
    const state = await readState();
    assert.equal(state.origin, undefined, "no about line, no search");
    state.brief.fields.about = { text: "fast cut editing", by: "you", quote: "fast cut editing", rev: 1 };
    state.brief.fields.ask = [{ text: "make a fast cut editing tower video about the city at night", at: "2026-11-11T00:00:00.000Z" }];
    await writeFile(stateFile, JSON.stringify(state));

    srv = await boot();
    const saved = await call(srv, "notes", never("no meme text"));
    assert.equal(saved.isError, undefined, saved.text);
    assert.deepEqual((await searches()).sort(), ["ytsearch20:fast cut editing", "ytsearch20:fast cut editing tower"], "the quote, and the quote with the word after it up to a video word; as many results as YouTube gives");
    // Only the two results with 2 or more of the quote's words count ("cuts" is "cut"); one is 259 s, still a top result. Under 6: no words.
    assert.deepEqual((await readState()).origin, { query: "fast cut editing", phrase: "fast cut editing tower", words: [], top: [
      { id: "yt:ghBpKLARE_8", title: "Fast Cuts SFX - Cinematic Sound Effects for Fast Edit Sequences", views: 781869, seconds: 10 },
      { id: "yt:tgEWNHVbk3U", title: "5 Fast Tips for Fast-Cut Editing", views: 682054, seconds: 259 }] });
    await call(srv, "notes", never("no logos"));
    assert.equal((await searches()).length, 2, "the same about line is not searched again");
    await srv.stop();

    // A changed quote with a search that fails: {query, phrase, skipped}, and the brief save answers as before.
    const changed = await readState();
    changed.brief.fields.about = { text: "walking tour", by: "you", quote: "walking tour", rev: 2 };
    changed.brief.fields.ask = [{ text: "a walking tour lantern video", at: "2026-11-11T00:00:00.000Z" }];
    await writeFile(stateFile, JSON.stringify(changed));
    srv = await boot({ STUB_YTDLP_FAIL: "search" });
    const failed = await call(srv, "notes", never("no jump scares"));
    assert.equal(failed.isError, undefined, failed.text);
    assert.match(failed.text, /^brief r\d+ saved: never \(guessed\)/);
    assert.equal(failed.text.split("\n").at(-1), saved.text.split("\n").at(-1), "the next: line is the same as after a search that worked");
    const { origin } = await readState();
    assert.equal(origin.query, "walking tour");
    assert.equal(origin.phrase, "walking tour lantern");
    assert.match(origin.skipped, /^the search failed: /);
    assert.equal(origin.words, undefined);
    // Not again within minutes in the same run; the next run (after a restart) tries again.
    const afterFailed = (await searches()).length;
    await call(srv, "notes", never("no stock logos"));
    assert.equal((await searches()).length, afterFailed, "a skipped search is not retried on every save");
    await srv.stop();
    srv = await boot();
    const retried = await call(srv, "notes", never("no jump cuts"));
    assert.equal(retried.isError, undefined, retried.text);
    assert.equal((await searches()).length, afterFailed + 2, "a later run searches the same quote (and its phrase) again");
    const kept = (await readState()).origin;
    assert.equal(kept.skipped, undefined);
    assert.equal(kept.query, "walking tour");
  } finally {
    await srv?.stop();
    await rm(data, { recursive: true, force: true });
  }
});

test("every look word an agent can search names an effect, move or op that exists; a look with no maker says so", () => {
  const ops = [...AGENT_OPERATION_TYPES];
  for (const [word, names] of Object.entries(SEEN_AS)) for (const name of names) assert.ok(readCallFor(name, { ops }), `"${word}" maps to ${name}, which kino does not have`);
  assert.match(seenNames("typeface", { ops })[0], /^set_font \(op: library \{topic:"fonts", search:/);
  assert.ok(seenNames("split screen", { ops }).some((line) => line.startsWith("split-screen (")));
  assert.ok(seenNames("duotone", { ops }).some((line) => line.startsWith("duotone (effect")));
  assert.match(seenNames("two-color split", { ops })[0], /^split-fields \(move/);
  assert.match(seenNames("rough brush edge mask", { ops })[0], /^shape-modifiers \(topic: layer properties roughenSize/);
  assert.match(seenNames("torn paper edge texture", { ops })[0], /^shape-modifiers \(.*"torn"/);
  assert.match(seenNames("paint splatter splash shapes", { ops })[0], /^splatter \(topic: add_layer \{layerType:"path"/);
  assert.match(seenNames("hand-drawn circle", { ops })[0], /^doodle \(topic: add_layer \{layerType:"path", properties:\{doodle:/);
  assert.equal(noMakerLine("Dirt texture!"), 'no kino name for "dirt texture" yet: build it from shapes and draw-on, or say it is missing');
  assert.equal(searchGuide("dirt texture").split("\n")[0], noMakerLine("dirt texture"));
  for (const word of ["halftone dots", "screen tone", "comic dots"]) assert.match(seenNames(word, { ops })[0], /^dot-grid \(effect/, word);
  assert.equal(noMakerLine("halftone"), "", "halftone is dot-grid now");
  assert.ok(seenNames("speed lines", { ops }).some((line) => line.startsWith("speed-lines (")));
  // A whole-frame look names the scene field that makes it in one op.
  for (const word of ["letterbox", "black bars", "vignette", "film grain"]) assert.ok(seenNames(word, { ops }).some((line) => line.startsWith("scene-background (topic:") && line.includes('properties:{finish:true, letterbox:2.35}')), word);
  assert.match(seenNames("code rain", { ops })[0], /^streaks \(effect/);
  assert.match(seenNames("light streak", { ops })[0], /^lens-flare \(effect/);
  assert.equal(noMakerLine("glow"), "");
  // A clip's own non-speech sound: keep_line {sound}.
  for (const word of ["keep the laugh in the clip", "scene sound"]) assert.match(seenNames(word, { ops })[0], /^keep_line \(op.*sound:"laughter"/, word);
});
