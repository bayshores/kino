// Inspire (backend/inspire.mjs): parsing yt-dlp's search output, the measured numbers, the cue
// marks a borrowed rhythm makes, the one-at-a-time queue, and a whole measure of a generated
// video through a stub yt-dlp and the real shot and beat finders. Nothing here goes online.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { readReplay, replayHumps, replayLines, replayStudy } from "./measure/replay-graph.mjs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { after, before, test } from "node:test";
import {
  AUTO_MEASURE, BOT_CHECK, NO_JS_RUNTIME, NO_YTDLP, clock, createInspire, jsRuntime, toolPath, downloadArgs, inspireTools, isYouTubeUrl, measureNumbers, numbersLine, parseSearchLines, rankResults, doubtOf,
  dropNonEdits, dropReason, droppedText, originOf, originPhrase, originQuery, sharedLine, sharedWords, closedPlatform, lookupYouTube, parseVideoInfo, projectText, refId, referenceText, lentSections, rhythmCues, runYtDlp, searchText, searchYouTube, ytDlpCommand,
} from "./inspire.mjs";
import { cutsOnMarks, lendNote, lendSkeleton, referenceSkeleton, seedOf, skeletonGap, skeletonLine } from "./skeleton.mjs";
import {
  cannotPlayLine, cannotPlayReason, cleanTake, takeCutNote, fingerprintLines, fitNote, measuredDoubt, quietDoubt, takeSaysWhat, takeStretch, takeWithoutStretch, heardLinesText,
} from "./inspire.mjs";
import { botCheckError, createYouTubeGate, heavyDecodeSlot } from "./process-slots.mjs";
import { copiedRun } from "../engine/quality/rules/reference.js";
import { ffmpeg, run, skipWithoutMediaTools } from "./media.test.support.mjs";
import { encodeVector, normalize, onnxSessionOptions } from "./music-embed.mjs";
import { LOOK_MODEL, rankLooks, sameFrames, shotMiddles } from "./look-embed.mjs";
import { callStarted } from "./render-activity.mjs";

const FIXTURES = fileURLToPath(new URL("../tests/fixtures/inspire/", import.meta.url));
const STUB = path.join(FIXTURES, "stub-yt-dlp.mjs");
const RECORDED = path.join(FIXTURES, "ytsearch-fast-cut-walking-edit.jsonl");

let folder;
before(async () => { folder = await mkdtemp(path.join(tmpdir(), "kino-inspire-")); });
after(async () => { await rm(folder, { recursive: true, force: true }); });

test("a recorded yt-dlp search becomes references with a YouTube link and an i.ytimg.com thumbnail", async () => {
  const results = parseSearchLines(await readFile(RECORDED, "utf8"));
  assert.equal(results.length, 6);
  assert.deepEqual(results[0], {
    id: "yt:tgEWNHVbk3U", videoId: "tgEWNHVbk3U", title: "5 Fast Tips for Fast-Cut Editing", channel: "Brandon Li", duration: 259,
    url: "https://www.youtube.com/watch?v=tgEWNHVbk3U", thumbnail: results[0].thumbnail, views: 682054,
  });
  assert.match(results[0].thumbnail, /^https:\/\/i\.ytimg\.com\/vi\/tgEWNHVbk3U\/hq720\.jpg/);
  assert.ok(results.every((result) => isYouTubeUrl(result.url) && result.duration > 0));
});

test("live streams, premieres, bad ids, repeats and broken lines are left out", () => {
  const lines = [
    JSON.stringify({ id: "AAAAAAAAAAA", title: "live", duration: null, live_status: "is_live" }),
    JSON.stringify({ id: "BBBBBBBBBBB", title: "soon", duration: 30, live_status: "is_upcoming" }),
    JSON.stringify({ id: "short", title: "bad id", duration: 30 }),
    "{not json",
    JSON.stringify({ id: "CCCCCCCCCCC", title: "kept", duration: 12.4, uploader: "Someone", thumbnails: [{ url: "https://evil.example/x.jpg", width: 100 }] }),
    JSON.stringify({ id: "CCCCCCCCCCC", title: "again", duration: 12 }),
    JSON.stringify({ id: "DDDDDDDDDDD", title: "elsewhere", duration: 12, url: "https://example.com/watch?v=DDDDDDDDDDD" }),
  ].join("\n");
  const results = parseSearchLines(lines);
  assert.deepEqual(results.map((result) => result.title), ["kept"]);
  assert.equal(results[0].channel, "Someone");
  assert.equal(results[0].duration, 12);
  // A thumbnail elsewhere than i.ytimg.com is never used.
  assert.equal(results[0].thumbnail, "https://i.ytimg.com/vi/CCCCCCCCCCC/hqdefault.jpg");
});

test("a result keeps its views and verified channel; doubt says why it may be slop, never by language", () => {
  const line = (id, fields) => JSON.stringify({ id: id.repeat(11), duration: 30, view_count: 50_000, ...fields });
  const results = parseSearchLines([
    line("A", { title: "Neon city | AI generated short film", channel_is_verified: true }),
    line("B", { title: "Dreamscape", description: "Made with Sora 2 #aivideo" }),
    line("C", { title: "edit #a #b #c #d" }),
    line("D", { title: "first edit", view_count: 120 }),
    line("E", { title: "studio reel", view_count: 300, channel_is_verified: true }),
    line("F", { title: "モーショングラフィックス #デザイン #映像", view_count: 2_000_000 }),
    line("G", { title: "Sora and Riku | fan edit", view_count: null }),
  ].join("\n"));
  assert.deepEqual(results.map((ref) => [ref.videoId[0], ref.views, ref.verified, ref.doubt]), [
    ["A", 50_000, true, "ai title"], ["B", 50_000, undefined, "ai description"], ["C", 50_000, undefined, "hashtags"], ["D", 120, undefined, "few views"],
    ["E", 300, true, undefined], ["F", 2_000_000, undefined, undefined], ["G", undefined, undefined, undefined],
  ]);
  const text = searchText("edit", results.slice(3, 5));
  assert.match(text, /, best first \(views, verified channel, how the frames match the words and the saved references; doubt: likely slop/);
  assert.match(text, /'first edit' · \? · 0:30 · 120 views · doubt: few views ·/);
  assert.match(text, /'studio reel' · \? · 0:30 · 300 views · verified ·/);
});

test("ranking: clean results by log views, a verified channel and YouTube's place; doubtful after, made with AI last", () => {
  const ref = (id, fields) => ({ id, ...fields });
  const ranked = rankResults([
    ref("ai", { views: 9e6, doubt: "ai title" }), ref("few", { views: 200, doubt: "few views" }), ref("small", { views: 20_000 }),
    ref("big", { views: 3e6 }), ref("verified", { views: 20_000, verified: true }), ref("unknown", {}),
  ]);
  assert.deepEqual(ranked.map((item) => item.id), ["big", "verified", "small", "unknown", "few", "ai"]);
  // Asked for 4: the doubtful and the AI-made ones are dropped while clean ones fill the list.
  assert.deepEqual(rankResults(ranked, 4).map((item) => item.id), ["big", "verified", "small", "unknown"]);
  // One channel fills at most 2 places while other channels have results.
  const agency = ["a1", "a2", "a3"].map((id) => ref(id, { views: 4e5, channel: "Agency" }));
  assert.deepEqual(rankResults([...agency, ref("other", { views: 5e4, channel: "Other" })], 3).map((item) => item.id), ["a1", "a2", "other"]);
  assert.equal(doubtOf({ title: "Best SaaS Product Launch Ad Video | AcmeApp", views: 4e5 }), "seo title");
  assert.equal(doubtOf({ title: "Introducing Studio 2", views: 7e5 }), "");
  // A template shop's or stock library's upload, and one too short to learn a cut from.
  assert.equal(doubtOf({ title: "Product Promo | Video Template", views: 4e5 }), "template");
  assert.equal(doubtOf({ title: "City timelapse", description: "Royalty free stock footage", views: 4e5 }), "stock");
  assert.equal(doubtOf({ title: "logo sting", views: 4e5, duration: 4 }), "very short");
  assert.equal(doubtOf({ title: "Typography Animation - Motion Tutorial", views: 8e5 }), "tutorial");
});

test("results that are not edits to learn from are dropped and counted; the shared words of the rest are one line", () => {
  const ref = (n, title, duration, fields = {}) => ({ id: `yt:${String(n).repeat(11)}`, title, duration, channel: "Chan", views: 50_000, ...fields });
  const found = [
    ref(1, "Hero stairs climb edit", 21), ref(2, "Hero climbs the stairs | cut", 113), ref(3, "Hero stairs scene edit", 30),
    ref(4, "Song Name (Official Audio)", 100), ref(5, "Song Name 1 hour", 3600), ref(6, "Lyric video motion design", 150, { views: 90 }),
    ref(7, "Song Name slowed + reverb", 100, { channel: "Artist - Topic" }), ref(8, "Song Name edit official audio", 40), ref(9, "Hero montage", 900),
  ];
  // A 15 s video keeps the 21 s and 113 s edits; the 15 minute montage is over 150 s; only a release
  // (official audio, a Topic channel) goes by title, never a style such as lyric videos; an edit word keeps one.
  const { kept, dropped, items } = dropNonEdits(found, { seconds: 15 });
  assert.deepEqual(kept.map((item) => item.title), ["Hero stairs climb edit", "Hero climbs the stairs | cut", "Hero stairs scene edit", "Lyric video motion design", "Song Name edit official audio"]);
  assert.deepEqual(dropped, { "song uploads": 2, "over 150 s (the video is 15 s)": 2 });
  // The line names the first few dropped, so a wrong drop can be seen and opened with name:"yt:<id>".
  assert.equal(droppedText(dropped, items), `Dropped 4: 2 song uploads, 2 over 150 s (the video is 15 s). First: "Song Name (Official Audio)" ${found[3].id}, "Song Name 1 hour" ${found[4].id}, "Song Name slowed + reverb" ${found[6].id}.`);
  // Without a video length only a release drops; low views alone never do.
  assert.equal(dropNonEdits(found).kept.length, 7);
  assert.equal(dropReason(ref(0, "Hero walk", 30, { views: 3 })), null);
  for (const title of ["Interview audio", "Kinetic type lyric video", "Product ad with audio reactive visuals", "Fast cut moments lyrics"]) assert.equal(dropReason(ref(0, title, 60), { seconds: 15 }), null, title);
  // "stairs" is in 3 of 5 titles and not in the search; "hero" is in the search, so it is left out; a contraction is no word.
  assert.deepEqual(sharedWords(kept, "Hero edit"), [{ word: "stairs", count: 3 }]);
  assert.deepEqual(sharedWords(["Don't kill", "Don't kill", "Don’t kill"].map((title) => ({ title })), ""), [{ word: "kill", count: 3 }]);
  const text = searchText("Hero edit", kept.map((item) => ({ ...item, state: "found" })), { dropped, droppedItems: items, alsoTry: "Hero edit" });
  assert.match(text, /\nDropped 4: 2 song uploads, 2 over 150 s \(the video is 15 s\)\. First: "Song Name \(Official Audio\)" yt:4{11}, .*\nshared: "name" in 4 of 9 titles, "song" in 4, "stairs" in 3\. If one names something you could film: library \{topic:"footage", search:"<that word>"\}\.\nWithout the song: library \{topic:"inspire", search:"Hero edit"\}\./);
  // The dropped titles count too: 3 kept titles share nothing, the 3 dropped ones share two words.
  const plain = ["Alpha run", "Beta walk", "Gamma jog"].map((title) => ({ title }));
  const long = ["Stairs run long", "Stairs walk long", "Stairs jog long"].map((title) => ({ title }));
  assert.deepEqual(sharedWords(plain, ""), []);
  assert.deepEqual(sharedWords(plain, "", long), [{ word: "long", count: 3 }, { word: "stairs", count: 3 }]);
  assert.match(sharedLine(plain, "", long), /^shared: "long" in 3 of 6 titles, "stairs" in 3\./);
  // Under a third of the titles, or under 3, shows no line.
  assert.equal(sharedLine(kept.slice(0, 2), ""), "");
  assert.equal(sharedLine([...kept, ...kept, ...kept].slice(0, 12).map((item, k) => ({ ...item, title: k < 2 ? item.title : `${"abcdefghij"[k]}${"abcdefghij"[k]}${"abcdefghij"[k]}` })), ""), "");
});

test("origin: words many relevant titles share, the most viewed relevant results at any length, a failed search is skipped", async () => {
  const row = (n, title, duration, views) => ({ id: `yt:${String(n).repeat(11)}`, title, duration, views });
  const found = [
    row(1, "Keeper tower climb", 190, 5_000_000), row(2, "keeper tower scene edit", 20, 300_000), row(3, "Keeper at the tower", 30, 120_000),
    row(4, "The keeper in the tower AMV", 25, 90_000), row(5, "Keeper theme remix", 200, 40_000), row(6, "keeper wallpaper compilation", 60, 10_000),
    row(7, "Cooking pasta fast", 30, 9_000_000), row(8, "Tower defense gameplay", 60, 8_000_000),
  ];
  const about = { text: "the keeper", by: "you", quote: "keeper" };
  // "tower" is in 4 of the 6 titles with the subject; the unrelated hits (9M and 8M views) count for nothing,
  // and the 190 s result is a top result like any other. "keeper" is the person's word, "scene" and "amv" mark edits.
  assert.deepEqual(originOf(found, about), {
    words: [{ word: "tower", count: 4, of: 6 }],
    top: [{ id: found[0].id, title: "Keeper tower climb", views: 5_000_000, seconds: 190 }, { id: found[1].id, title: "keeper tower scene edit", views: 300_000, seconds: 20 },
      { id: found[2].id, title: "Keeper at the tower", views: 120_000, seconds: 30 }],
  });
  // Under 6 relevant titles: no words, but the top results stay.
  assert.deepEqual(originOf(found.slice(0, 5), about).words, []);
  assert.equal(originOf(found.slice(0, 5), about).top.length, 3);
  // A word the person said is not an origin; a quote of 2 words needs both in a title (only 4 titles have both).
  assert.deepEqual(originOf(found, about, { ask: ["a climb up the tower"] }).words, []);
  assert.deepEqual(originOf(found, { quote: "keeper tower" }).words, []);
  assert.deepEqual(originOf(found, { quote: "keeper tower" }).top.map((item) => item.id), found.slice(0, 3).map((item) => item.id));
  // A title with one of three subject words counts when it shares a word with a title that has two: the most
  // viewed upload often shortens the name. "ladders" is in 3 of 9 relevant titles (under 40%) but in 3 of the 5
  // most viewed, and "ladder" is the same word. The 9M festival upload shares nothing, so it is not relevant.
  const known = [
    row(1, "Keeper climbs the ladders", 190, 5_000_000), row(2, "keeper going up a ladder", 19, 1_100_000), row(3, "Marlo Keeper lantern", 57, 1_000),
    row(4, "Lantern keeper explained", 53, 300_000), row(5, "marlo keeper lantern remake", 18, 20_000), row(6, "The lantern keeper: book version", 52, 40_000),
    row(7, "Keeper lantern ladders, but real", 21, 270_000), row(8, "Lantern festival vlog", 60, 9_000_000), row(9, "keeper lantern wallpaper", 30, 5_000),
    row(0, "Lantern keeper theme", 40, 8_000),
  ];
  const three = originOf(known, { quote: "marlo keeper lantern" });
  assert.deepEqual(three.words, [{ word: "ladders", count: 3, of: 9 }]);
  assert.deepEqual(three.top.map((item) => item.id), [known[0].id, known[1].id, known[3].id]);
  assert.equal(originQuery("a very long quote about the keeper climbing the tower again"), "a very long quote about the keeper");
  assert.equal(originQuery("keeper"), "keeper");

  // inspire.origin searches the quote only, at any length, and stores nothing; an error is {skipped}.
  const asked = [];
  const inspire = createInspire({ directory: path.join(folder, "origin"), projectState: memoryProjects(), search: async (query, options) => { asked.push([query, options.count, options.dropped]); return found; } });
  assert.deepEqual(await inspire.origin(about, { ask: [] }), { query: "keeper", ...originOf(found, about) });
  assert.deepEqual(asked, [["keeper", 20, undefined]]);
  await inspire.origin(about, { ask: ["a long message about the keeper climbing the tower and nothing else"] });
  assert.deepEqual(asked.map((entry) => entry[0]), ["keeper", "keeper", "keeper climbing"], "the person's whole message is never searched, only the quote and the words beside it");

  // originPhrase: the quote and up to 6 words in all from the message, after it first, before it only when none follow.
  const phraseOf = (ask, quote = "keeper") => originPhrase(quote, [ask]);
  assert.equal(phraseOf("make a keeper lantern ladder edit please"), "keeper lantern ladder");
  assert.equal(phraseOf("a glowing keeper edit"), "glowing keeper");
  assert.equal(phraseOf("the glowing keeper ladder edit"), "keeper ladder");
  assert.equal(phraseOf("the keeper. call me later"), "", "a sentence mark stops it");
  assert.equal(phraseOf("keeper 42 elm"), "", "letters only");
  assert.equal(phraseOf("keeper trailer"), "", "a video-kind word is not a subject word");
  assert.equal(phraseOf("nothing about it"), "");
  assert.equal(phraseOf("marlo keeper lantern ladder tower climb run", "marlo keeper"), "marlo keeper lantern ladder tower climb");
  assert.deepEqual(originPhrase("keeper", ["no match here", "make a keeper lantern edit"]), "keeper lantern", "the first message that has the quote");

  // Both searches run, the phrase's words come first (with the words that found them); one failing leaves the other.
  const near = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"].map((name, k) => row(`abcdef`[k], `Keeper rooftop ${name}`, 30, 2_000_000 - k));
  const split = createInspire({ directory: path.join(folder, "origin-phrase"), projectState: memoryProjects(), search: async (query) => (query === "keeper" ? found : near) });
  const lantern = ["make a keeper lantern ladder edit please"];
  const both = await split.origin(about, { ask: lantern });
  assert.equal(both.phrase, "keeper lantern ladder");
  assert.deepEqual(both.words, [{ word: "rooftop", count: 6, of: 6, query: "keeper lantern ladder" }, { word: "tower", count: 4, of: 6 }]);
  assert.deepEqual(both.top.map((item) => item.id), [near[0].id, near[1].id, near[2].id]);
  const brokenPhrase = createInspire({ directory: path.join(folder, "origin-phrase-fail"), projectState: memoryProjects(), search: async (query) => { if (query !== "keeper") throw new Error("boom"); return found; } });
  assert.deepEqual((await brokenPhrase.origin(about, { ask: lantern })).words, originOf(found, about, { ask: lantern }).words);
  const failing = createInspire({ directory: path.join(folder, "origin-fail"), projectState: memoryProjects(), search: async () => { throw Object.assign(new Error("not found"), { code: "NO_YTDLP" }); } });
  assert.deepEqual(await failing.origin(about), { query: "keeper", skipped: "yt-dlp is not installed" });
  assert.deepEqual(await failing.origin(about, { ask: lantern }), { query: "keeper", phrase: "keeper lantern ladder", skipped: "yt-dlp is not installed" }, "a skipped search keeps its phrase");
});

test("the video's length reaches the search: far longer results are dropped and counted, and fewer than wanted asks once more", async () => {
  const log = path.join(folder, "drop.log");
  process.env.STUB_YTDLP_LOG = log;
  const inspire = createInspire({ directory: path.join(folder, "drop"), projectState: memoryProjects(), search: (words, options) => searchYouTube(words, { ...options, command: STUB }) });
  let found;
  try { found = await inspire.search("p1", "fast cut walking edit", { count: 3, seconds: 3 }); }
  finally { delete process.env.STUB_YTDLP_LOG; }
  // The recorded results are 10 s, 60 s, 114 s, 259 s, 564 s and 701 s: 90 s is the limit for a 3 s video.
  assert.deepEqual(found.results.map((ref) => ref.id).sort(), ["yt:CGzyD_54ajU", "yt:ghBpKLARE_8"]);
  assert.deepEqual(found.dropped, { "over 90 s (the video is 3 s)": 4 });
  assert.deepEqual(found.droppedItems.map((item) => item.id).sort(), ["yt:J0ydlAqg6_8", "yt:OAH0MoAv2CI", "yt:RpowN_JNIsQ", "yt:tgEWNHVbk3U"]);
  assert.deepEqual((await readFile(log, "utf8")).trim().split("\n").map((line) => JSON.parse(line).at(-1)), ["ytsearch6:fast cut walking edit", "ytsearch20:fast cut walking edit"]);
  // Without a length nothing is dropped by it, and there is no second request.
  const plain = await inspire.search("p2", "fast cut walking edit", { count: 3 });
  assert.deepEqual([plain.results.length, plain.dropped], [3, {}]);
});

// A look vector pointing mostly along one axis (dimension 8), stored as a measured record keeps it.
const axis = (k, wobble = 0) => normalize(Array.from({ length: 8 }, (_, i) => (i === k ? 1 : 0) + (i === (k + 1) % 8 ? wobble : 0)));
const looked = (id, k, fields = {}) => ({ id, title: id, duration: 30, thumbLook: { model: LOOK_MODEL, vector: encodeVector(axis(k, fields.wobble ?? 0)) }, ...fields });

test("looks: copies collapse into the most viewed, the words and taste order the rest, MMR keeps it varied", () => {
  // b is a re-upload of a (the same frames): a has more views, so b collapses into it.
  const results = [looked("b", 0, { views: 10 }), looked("a", 0, { views: 900, wobble: 0.05 }), looked("c", 1, { views: 50 }), looked("d", 2, { views: 40 })];
  const plain = rankLooks(results);
  assert.deepEqual(plain.collapsed, [{ id: "b", into: "a" }]);
  assert.deepEqual(plain.results.map((ref) => ref.id), ["a", "c", "d"]);
  // The words look like d: d comes first.
  assert.equal(rankLooks(results, { query: axis(2) }).results[0].id, "d");
  // Taste: liked like c, rejected like a.
  assert.deepEqual(rankLooks(results, { liked: [axis(1), axis(1, 0.1)], rejected: [axis(0)] }).results.map((ref) => ref.id), ["c", "d", "a"]);
  // Variety: two near-identical looks (not copies) are not picked one after the other.
  const twins = [looked("e", 3, { views: 500 }), looked("f", 3, { views: 400, wobble: 0.45 }), looked("g", 4, { views: 300 })];
  assert.deepEqual(rankLooks(twins).results.map((ref) => ref.id), ["e", "g", "f"]);
  // A doubtful one stays behind clean ones whatever its look.
  assert.equal(rankLooks([looked("h", 2, { doubt: "template" }), looked("i", 5)], { query: axis(2) }).results[0].id, "i");
  // Keyframes: the middle of each shot, at most 12; a reference that shows one picture throughout.
  assert.deepEqual(shotMiddles([2, 6], 10), [1, 4, 8]);
  assert.equal(shotMiddles(Array.from({ length: 30 }, (_, k) => k + 1), 31).length, 12);
  assert.equal(sameFrames({ vectors: [0, 0, 0, 0].map((k) => encodeVector(axis(k))) }), true);
  assert.equal(sameFrames({ vectors: [0, 1, 2, 3].map((k) => encodeVector(axis(k))) }), false);
});

test("a vetted search asks YouTube for twice as many and keeps the best", async () => {
  const log = path.join(folder, "vet.log");
  process.env.STUB_YTDLP_LOG = log;
  let results;
  try { results = await searchYouTube("fast cut walking edit", { count: 3, vet: true, command: STUB }); }
  finally { delete process.env.STUB_YTDLP_LOG; }
  assert.equal(JSON.parse((await readFile(log, "utf8")).trim()).at(-1), "ytsearch6:fast cut walking edit");
  // Cuts & Transitions 101 (4.5M views, sixth on YouTube's list) comes first.
  assert.deepEqual(results.map((ref) => ref.videoId), ["OAH0MoAv2CI", "tgEWNHVbk3U", "ghBpKLARE_8"]);
});

test("reference ids come from an id, yt:<id> or a YouTube link; open the source takes YouTube https links only", () => {
  assert.equal(refId("tgEWNHVbk3U"), "yt:tgEWNHVbk3U");
  assert.equal(refId("yt:tgEWNHVbk3U"), "yt:tgEWNHVbk3U");
  assert.equal(refId("https://www.youtube.com/watch?v=tgEWNHVbk3U&t=4"), "yt:tgEWNHVbk3U");
  assert.equal(refId("https://youtu.be/tgEWNHVbk3U"), "yt:tgEWNHVbk3U");
  assert.equal(refId("https://www.youtube.com/shorts/tgEWNHVbk3U"), "yt:tgEWNHVbk3U");
  assert.equal(refId("https://www.youtube.com/shorts/tgEWNHVbk3U/"), "yt:tgEWNHVbk3U");
  assert.equal(refId("https://example.com/watch?v=tgEWNHVbk3U"), null);
  assert.equal(refId("yt:../../etc"), null);
  assert.equal(isYouTubeUrl("http://www.youtube.com/watch?v=tgEWNHVbk3U"), false);
  assert.equal(isYouTubeUrl("https://user:pw@youtube.com/"), false);
  assert.equal(isYouTubeUrl("https://youtube.com.example.com/"), false);
  assert.equal(isYouTubeUrl("javascript:alert(1)"), false);
  // TikTok and Instagram links are refused with a plain reason (reading them needs a faked browser or a login).
  assert.equal(closedPlatform("https://www.tiktok.com/@scout2015/video/6718335390845095173"), true);
  assert.equal(closedPlatform("save https://www.instagram.com/reel/Chunk8-jurw/"), true);
  assert.equal(closedPlatform("https://www.youtube.com/shorts/tgEWNHVbk3U"), false);
  assert.equal(closedPlatform("tiktok.com style edit"), false);
  for (const link of ["www.tiktok.com/@a/video/123", "https://www.tiktok.com:443/@a/video/1", "https://instagr.am/p/x"]) assert.equal(closedPlatform(link), true, link);
});

test("a shorts search: YouTube's Shorts filter first, then a plain search's videos of 60 s or less; a Short is vertical with its /shorts/ link and a tall thumbnail", async () => {
  const log = path.join(folder, "shorts.log");
  process.env.STUB_YTDLP_LOG = log;
  let results;
  try { results = await searchYouTube("app launch animation", { shorts: true, count: 5, command: STUB }); }
  finally { delete process.env.STUB_YTDLP_LOG; }
  const runs = (await readFile(log, "utf8")).trim().split("\n").map((line) => JSON.parse(line).at(-1)).sort();
  assert.deepEqual(runs, ["https://www.youtube.com/results?search_query=app%20launch%20animation&sp=EgIQCQ%3D%3D", "ytsearch10:app launch animation shorts"]);
  assert.deepEqual(results.map((result) => [result.videoId, result.duration, Boolean(result.vertical)]),
    [["OfYFgNX5Fb4", 7, true], ["-JUdWtzC1PY", 12, true], ["BDzufeEPQl0", 12, true], ["ghBpKLARE_8", 10, false], ["CGzyD_54ajU", 60, false]]);
  assert.equal(results[0].url, "https://www.youtube.com/shorts/OfYFgNX5Fb4");
  assert.equal(results[0].thumbnail, "https://i.ytimg.com/vi/OfYFgNX5Fb4/frame0.jpg");
  // A full description says vertical by its picture; the Shorts filter failing leaves the plain search.
  assert.equal(parseVideoInfo(JSON.stringify({ id: "OfYFgNX5Fb4", duration: 7, width: 1080, height: 1920 }), "OfYFgNX5Fb4").vertical, true);
  process.env.STUB_YTDLP_FAIL = "shorts";
  try {
    assert.deepEqual((await searchYouTube("app launch animation", { shorts: true, count: 5, command: STUB })).map((result) => result.videoId), ["ghBpKLARE_8", "CGzyD_54ajU"]);
    // The other run found only long videos: the failed run's error, not a quiet "nothing found".
    process.env.STUB_YTDLP_LONG = "1";
    await assert.rejects(searchYouTube("app launch animation", { shorts: true, count: 5, command: STUB }), /HTTP Error 429/);
  } finally { delete process.env.STUB_YTDLP_FAIL; delete process.env.STUB_YTDLP_LONG; }
  // The project keeps it as a shorts search; the agent's lines mark the vertical ones.
  const asked = [];
  // One was measured square before: the download's answer stays, not the /shorts/ link's guess.
  const { mkdir, writeFile } = await import("node:fs/promises");
  await mkdir(path.join(folder, "shorts"), { recursive: true });
  await writeFile(path.join(folder, "shorts", "-JUdWtzC1PY.json"), JSON.stringify({ id: "yt:-JUdWtzC1PY", videoId: "-JUdWtzC1PY", title: "square", state: "measured", vertical: false, thumb: true, url: "https://www.youtube.com/watch?v=-JUdWtzC1PY" }));
  const inspire = createInspire({ directory: path.join(folder, "shorts"), projectState: memoryProjects(), search: async (words, options) => { asked.push(options.shorts); return results; } });
  const found = await inspire.search("p1", "app launch animation", { kind: "shorts", count: 5 });
  assert.deepEqual([asked, found.search.kind, found.results[0].vertical, found.results[3].vertical], [[true], "shorts", true, undefined]);
  assert.deepEqual([found.results[1].vertical, found.results[1].thumb], [false, true], "measured square: not vertical (known, so a 9:16 plan may call it wide), its thumbnail kept");
  const text = searchText("app launch animation", found.results, { kind: "shorts" });
  assert.match(text, /^inspire shorts "app launch animation": 5 found on YouTube \(Shorts/);
  assert.match(text, /yt:OfYFgNX5Fb4 'Sh-ort launch screen animation' · Mirko_ddd · 0:07 · Short 9:16 ·/);
  await assert.rejects(inspire.search("p1", "walk", { kind: "tiktok" }), /"videos", "shorts" or "sounds"/);
});

test("the numbers: shots, cuts a second, the longest shot and where, cuts on the beat", () => {
  const numbers = measureNumbers({ cuts: [2, 4, 4.5, 9, 0, 12], beats: [0, 1, 2.05, 3, 4, 5, 6, 7, 8, 9.1], seconds: 10 });
  assert.deepEqual(numbers.cuts, [2, 4, 4.5, 9], "cuts at 0 and past the end are not cuts");
  assert.equal(numbers.shots, 5);
  assert.equal(numbers.cutsPerSecond, 0.4);
  assert.deepEqual(numbers.longest, { seconds: 4.5, start: 4.5, where: null });
  // 2 is 0.05 from a beat (on), 4 is on one, 4.5 is half a beat off, 9 is 0.1 off (more than 0.08).
  assert.deepEqual(numbers.onBeat, [true, true, false, false]);
  assert.equal(numbers.onBeatCount, 2);
  // In frames at 24 fps: 2 is 1 early (0.05 s), 4 is on it, 9 is 2 early, 4.5 is 12 off.
  assert.deepEqual([numbers.beatFit.onBeat, numbers.beatFit.offsets, numbers.beatFit.further], [0.5, { "-3": 0, "-2": 1, "-1": 1, 0: 1, 1: 0, 2: 0, 3: 0 }, 1]);
  assert.ok(numbers.beatFit.random > 0 && numbers.beatFit.random < 0.3, "a random placement lands within a frame of a 1 s beat about 1 time in 8");
  assert.deepEqual(measureNumbers({ cuts: [2, 4, 4.5, 9, 0, 12], beats: [0, 1, 2.05, 3, 4, 5, 6, 7, 8, 9.1], seconds: 10 }).beatFit, numbers.beatFit, "the same baseline every run");
  assert.equal(measureNumbers({ cuts: [1], beats: [], seconds: 8 }).onBeat, null, "no beat: no on-the-beat count");
  assert.equal(measureNumbers({ cuts: [1], beats: [], seconds: 8 }).beatFit, null);
  assert.equal(measureNumbers({ cuts: [6], beats: [], seconds: 8 }).longest.where, "the start");
  assert.equal(measureNumbers({ cuts: [1], beats: [], seconds: 8 }).longest.where, "the end");
  assert.equal(measureNumbers({ cuts: [], beats: [], seconds: 8 }).longest.where, "the whole clip");
});

test("the median shot: one long shot moves the mean cuts a second but not the median", () => {
  // Five 1 s shots and one 25 s shot: the mean shot is 5 s (0.17 cuts/s), the usual shot is 1 s.
  const beats = Array.from({ length: 61 }, (_, index) => index * 0.5);
  const long = measureNumbers({ cuts: [1, 2, 3, 4, 5], beats, seconds: 30 });
  assert.deepEqual([long.cutsPerSecond, long.median, long.longest.seconds], [0.17, 1, 25]);
  // The reference's own beat is 0.5 s: the median is 2 beats exactly, kept unrounded beside the nearest of 1, 2, 4, 8.
  assert.deepEqual(long.medianBeats, { exact: 2, near: 2, beatSeconds: 0.5 });
  assert.equal(numbersLine({ state: "measured", numbers: long }), "0.17 cuts/s · 6 shots in 30 s · median shot 1 s · longest 25 s · on the beat 5 of 5");
  // Cuts that are not whole beats keep the exact value (1.4 s at 1 s a beat) and round by ratio.
  const odd = measureNumbers({ cuts: [1.4, 2.8, 4.2], beats: [0, 1, 2, 3, 4, 5, 6], seconds: 5.6 });
  assert.deepEqual(odd.medianBeats, { exact: 1.4, near: 1, beatSeconds: 1 });
  // No sound, no beat: seconds only. A reference saved before medians were kept still shows one.
  const quiet = measureNumbers({ cuts: [1, 2, 3, 4, 5], beats: [], seconds: 30 });
  assert.deepEqual([quiet.median, quiet.medianBeats], [1, null]);
  const { median, medianBeats, ...before } = quiet;
  assert.match(numbersLine({ state: "measured", numbers: before }), /median shot 1 s · longest 25 s · no steady beat$/);
  // An unsure beat grid (a voice gets one too) keeps the median in seconds only, never in made-up beats.
  const voice = measureNumbers({ cuts: [3, 6, 9, 12], beats, seconds: 20, steady: false });
  assert.deepEqual([voice.median, voice.medianBeats], [3, null]);
  // A saved record without a longest shot still reads: the line leaves that part out instead of throwing.
  const partial = { state: "measured", numbers: { cuts: [1, 2], seconds: 3, shots: 3, cutsPerSecond: 0.67 } };
  assert.equal(numbersLine(partial), "0.67 cuts/s · 3 shots in 3 s · median shot 1 s · no steady beat");
  assert.match(referenceText({ id: "yt:p", title: "p", duration: 3, url: "u", ...partial }), /3 shots · 0\.67 cuts\/s · median shot 1 s · no steady beat/);
});

test("a borrowed rhythm: each section's pace in a new order, scaled to fit, cut on the song's seams", () => {
  const numbers = measureNumbers({ cuts: [2, 4, 6, 8], beats: [], seconds: 10 });
  assert.deepEqual(rhythmCues(numbers, { length: 5 }).cues.map((cue) => cue.time), [2, 4]);
  assert.equal(rhythmCues(numbers, { length: 5 }).dropped, 2);
  const fitted = rhythmCues(numbers, { length: 5, fit: 5 });
  assert.deepEqual(fitted.cues, [1, 2, 3, 4].map((time, index) => ({ name: `rhythm-${index + 1}`, time, kind: "marker" })));
  assert.deepEqual(rhythmCues(numbers, { length: 20, fit: 5, at: 10 }).cues.map((cue) => cue.time), [11, 12, 13, 14]);
  // Uneven shots: the same lengths per section, never in the reference's order; the song's seams are cuts.
  const odd = measureNumbers({ cuts: [0.5, 1.7, 2.1, 3.4, 3.8, 5.3, 5.6, 7.2], beats: [], seconds: 8, fps: 24 });
  const lent = rhythmCues(odd, { length: 8 }).cues.map((cue) => cue.time);
  const gaps = (times) => times.slice(1).map((time, index) => Math.round((time - times[index]) * 100) / 100);
  assert.notDeepEqual(lent, odd.cuts, "not the reference's cut times");
  assert.deepEqual(lentSections(odd).map((part) => part.shots.length), [6, 3]);
  assert.ok(gaps([0, ...lent]).every((gap) => lentSections(odd).some((part) => part.shots.includes(gap))), "every shot length is one the reference has");
  assert.deepEqual(rhythmCues(odd, { length: 8 }).cues, rhythmCues(odd, { length: 8 }).cues, "the same order every time");
  assert.ok(rhythmCues(odd, { length: 8, seams: [4.5] }).cues.some((cue) => cue.time === 4.5));
  // A reference cut on 1 and 2 beats at 120 BPM: what it lends, fitted to 12 s, is no copy of it.
  const beat = measureNumbers({ cuts: [0.5, 1.5, 2, 3, 3.5, 4, 5, 5.5, 6.5, 7, 8, 8.5, 9.5, 10, 11, 12, 12.5, 13.5, 14, 15], beats: [], seconds: 16, fps: 24 });
  const borrowed = rhythmCues(beat, { length: 12, fit: 12 }).cues.map((cue) => cue.time);
  assert.equal(copiedRun(borrowed, beat.cuts, { tolerance: 1 / 30 + 0.01 }), null);
  // A reference cut in 2-frame shots lends no cut under 6 frames after the last one lent (25 fps: 0.24 s).
  const dense = measureNumbers({ cuts: [1, 1.08, 1.16, 1.24, 1.32, 2], beats: [], seconds: 10, fps: 25 });
  assert.deepEqual(lentSections(dense)[0].shots, [0.24, 0.76, 1, 8]);
  const text = referenceText({ id: "yt:a", title: "A", duration: 10, url: "u", numbers: dense });
  assert.match(text, /\ncuts \(s\): 1 1\.24 2 \(3 under 6 frames apart not listed or borrowed\)\n/);
  // The skeleton line (what borrow_rhythm lends) stands in place of the older per-part lend line.
  assert.match(text, /\nskeleton: 4 shots in 10 s, median 1 s; open steady 0 to 2 s \(3 shots, median 0\.76 s\); hold 8 s at 2 s \(borrow_rhythm lends it\)\n/);
  assert.doesNotMatch(text, /\nlend: /);
});

test("a reference's skeleton: shots, sections and its line; lent per project seed without a copied run; board cuts onto the marks; the gap", () => {
  // 2 s hold, 8 quick shots, a 3 s hold on the drop, then steady shots; text revealed at 2.1 s, a zoom at 6.5 s.
  const cuts = [2, 2.25, 2.6, 2.9, 3.3, 3.55, 3.9, 4.2, 4.6, 7.6, 8.3, 9.2, 10, 11, 11.7, 12.6];
  const record = { id: "yt:sk", title: "Skel", bpm: 120, numbers: measureNumbers({ cuts, beats: [], seconds: 13.5, fps: 24 }), heard: { change: { at: 4.6, kind: "drop" } },
    fingerprint: { text: { share: 0.2, examples: { whole: [2.1] }, limits: { height: 0.1 } }, camera: { examples: { "zoom-in": [6.5] } }, motion: { curve: Array(14).fill(0.3), p90: 0.6 }, persistent: [{ kind: "text", box: [0.4, 0.8, 0.2, 0.1] }] } };
  const skeleton = referenceSkeleton(record);
  assert.equal(referenceSkeleton({ numbers: { seconds: 5 } }), null, "a record with no cut list has no skeleton (borrow_rhythm lends its section pace as before)");
  assert.deepEqual(skeleton.sections.map((section) => `${section.kind}:${section.shots.length}`), ["hold:1", "fast:8", "hold:1", "steady:7"]);
  assert.deepEqual([skeleton.shots[1].text, skeleton.shots[9].motion, skeleton.shots[9].hit, skeleton.shots[1].beats], ["whole", "zoom-in", "change", 0.5]);
  assert.match(skeletonLine(skeleton), /^skeleton: 17 shots in 13.5 s, median 0\.7 s; open hold 2 s; fast run 2 to 4\.6 s \(8 shots, median 0\.35 s\); hold 3 s at 4\.6 s; hold at the drop 4\.6 s; lettering on 1 shot by reveal times \(text on 20% of frames\), low center, lines up to 10% tall/);
  assert.match(referenceText({ ...record, fingerprint: undefined, duration: 13, url: "u" }), /\nskeleton: 17 shots/);
  // Lent to a 13.5 s scene: two projects give two orders, the same project the same one; neither copies 6 shots in a row.
  const one = lendSkeleton(skeleton, { length: 13.5, fit: 13.5, seed: seedOf("project-a") });
  const two = lendSkeleton(skeleton, { length: 13.5, fit: 13.5, seed: seedOf("project-b") });
  assert.notDeepEqual(one.cues.map((cue) => cue.time), two.cues.map((cue) => cue.time));
  assert.deepEqual(one.cues, lendSkeleton(skeleton, { length: 13.5, fit: 13.5, seed: seedOf("project-a") }).cues);
  for (const lent of [one, two]) assert.equal(copiedRun([0, ...lent.cues.map((cue) => cue.time), 13.5], [0, ...cuts, 13.5], { tolerance: 1 / 24 + 0.01 }), null);
  // Asked for by name, the exact order is the reference's own cuts.
  assert.deepEqual(lendSkeleton(skeleton, { length: 13.5, fit: 13.5, order: "exact" }).cues.map((cue) => cue.time), cuts);
  // Snapped to a beat grid: a cut within reach lands on a beat.
  assert.ok(lendSkeleton(skeleton, { length: 13.5, fit: 13.5, seed: 7, beats: Array.from({ length: 27 }, (_, i) => i * 0.5) }).snapped > 0);
  assert.match(lendNote(skeleton, { ...one, seedFrom: "from the project id" }, { ref: "yt:sk" }), /^borrow_rhythm from yt:sk 'Skel': 4 sections, \d+ shots from its 17 shot lengths, seed \d{4} \(from the project id\), scaled 1x, not snapped/);
  // Squeezed into 3 s at 30 fps with a seam beside a cut: no lent shot is under 6 frames (0.2 s); the seam stays a cut.
  for (const seed of [1, 2, 3, 4, 5]) {
    const tight = lendSkeleton(skeleton, { length: 3, fit: 3, seed, fps: 30, seams: [1.05], beats: Array.from({ length: 13 }, (_, i) => i * 0.25) });
    const times = [0, ...tight.cues.map((cue) => cue.time), 3];
    assert.ok(times.slice(1).every((time, i) => time - times[i] >= 0.2 - 1e-6), `seed ${seed}: ${times.join(" ")}`);
    assert.ok(times.includes(1.05));
  }
  // The board's cuts move to the nearest mark between their neighbors; the board's end stays.
  const board = [{ cue: 0, dur: 2 }, { cue: 2, dur: 2 }, { cue: 4, dur: 2 }];
  const moved = cutsOnMarks(board, [1.8, 4.3, 9]);
  assert.deepEqual(moved.shots.map((shot) => [shot.cue, shot.dur]), [[0, 1.8], [1.8, 2.5], [4.3, 1.7]]);
  assert.match(skeletonGap(skeleton, [{ len: 2, text: true }, { len: 2, text: false }]), /^skeleton gap yt:sk: shot lengths distance [\d.]+ \(median 2 vs 0\.7 s, 2 vs 17 shots\); lettering on 50% of shots vs 6% by reveal times, text on 20% of its frames; holds of 1\.8 s or more 2 \(2 s\) vs 2 \(2 to 3 s\)$/);
  // Every hold counts, not only the first four.
  assert.match(skeletonGap(skeleton, Array(6).fill({ len: 2, text: false })), /holds of 1\.8 s or more 6 \(2 s\) vs/);
});

test("clock and the agent's lines", () => {
  assert.equal(clock(39), "0:39");
  assert.equal(clock(259), "4:19");
  assert.equal(clock(3725), "1:02:05");
  const ref = { id: "yt:tgEWNHVbk3U", title: "Fast", channel: "Brandon Li", duration: 259, url: "https://www.youtube.com/watch?v=tgEWNHVbk3U", state: "measured", bpm: 120,
    numbers: measureNumbers({ cuts: [2, 4, 4.5, 9], beats: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9], seconds: 90 }) };
  assert.equal(numbersLine(ref), "0.04 cuts/s · 5 shots in 90 s · median shot 2 s · longest 81 s · on the beat 3 of 4");
  assert.equal(numbersLine({ state: "measuring", phase: "reading cuts" }), "measuring (reading cuts)");
  assert.equal(numbersLine({ state: "queued", place: 2 }), "waiting to be measured (2 in line)");
  const text = referenceText(ref);
  assert.match(text, /measured the first 90 s of 4:19: 5 shots · 0\.04 cuts\/s · median shot 2 s \(2 beats, about 2 at 120 bpm\) · longest 81 s \(the end\) · cuts on the beat 3 of 4 \(120 bpm\)/);
  assert.match(text, /cuts \(s\): 2\* 4\* 4\.5 9\* \(\* on the beat\)/);
  assert.match(text, /\ncuts 4 · 75% within 1 frame of a beat \(random \d+%\) · frames off the beat \(- early\) 0:3 more:1\n/);
  assert.match(searchText("walk", [ref]), /^inspire "walk": 1 found on YouTube/);
  // Fit against the video being made, and doubts from kino's own measure, join the result's line.
  assert.equal(fitNote(ref, { seconds: 20, vertical: true }), "4:19 for a 20 s edit: name the stretch you take", "shape unknown (not measured): no shape note");
  assert.equal(fitNote({ ...ref, vertical: false }, { seconds: 20, vertical: true }), "4:19 for a 20 s edit: name the stretch you take; wide for a 9:16 edit: take pacing or type, not framing");
  assert.equal(fitNote({ duration: 20, vertical: true }, { seconds: 20, vertical: false }), "9:16 for a wide edit: take pacing or type, not framing");
  assert.equal(fitNote({ duration: 5 }, { seconds: 30 }), "0:05 for a 30 s edit: one moment, not the whole");
  assert.equal(fitNote(ref, {}), "", "no plan, no note");
  assert.equal(measuredDoubt(ref), "almost no cuts (a raw clip, not an edit?)");
  assert.equal(measuredDoubt({ duration: 700, fingerprint: { persistent: [{ kind: "patch", box: [0.3, 0.9], share: 1 }], text: { share: 0.7, onPlain: 0.8 } } }),
    "a patch stays in place 100% (a watermark or another app's frame?); mostly text on a plain background; compilation length");
  // A small corner mark is the maker's tag; a large patch is another app's frame; a message that expects it quiets two.
  const tagged = (box) => ({ fingerprint: { persistent: [{ kind: "patch", box, share: 0.9 }] } });
  assert.equal(measuredDoubt(tagged([0.8, 0.8, 0.15, 0.15])), "");
  assert.match(measuredDoubt(tagged([0.4, 0.2, 0.5, 0.6])), /^a patch stays in place 90%/);
  assert.equal(quietDoubt("almost no cuts (a raw clip, not an edit?); mostly text on a plain background", "a kinetic type video"), "almost no cuts (a raw clip, not an edit?)");
  assert.equal(quietDoubt("almost no cuts (a raw clip, not an edit?)", "one take, no cuts"), "");
  // A take: trailing punctuation off; a stretch is two times inside the reference (not 9:16 or 0.5s).
  assert.equal(cleanTake("pacing: long holds.. "), "pacing: long holds");
  assert.deepEqual(takeStretch("pacing, 1:02 to 1:20", 188), { from: 62, to: 80 });
  assert.deepEqual(takeStretch("type from 62s - 80s", 188), { from: 62, to: 80 });
  assert.deepEqual([takeStretch("type: 9:16 framing", 188), takeStretch("pacing: a cut every 0.5s", 188), takeStretch("pacing, 1:20 to 1:02", 188), takeStretch("pacing, 1:02 to 9:20", 188)], [null, null, null, null]);
  // Over the limit the words are cut at a whole word and the stretch it names is kept; the note says the length and the limit.
  const longTake = `pacing: ${"long holds with slow pushes ".repeat(8)}from 1:02 to 1:20`;
  assert.equal(cleanTake(longTake).length <= 160 && cleanTake(longTake).endsWith(", from 1:02 to 1:20") && /slow, from/.test(cleanTake(longTake)), true);
  assert.deepEqual(takeStretch(cleanTake(longTake), 188), { from: 62, to: 80 });
  assert.match(takeCutNote(longTake), /^The take was \d+ characters and the limit is 160: kept "pacing: .*, from 1:02 to 1:20" \(the stretch it names is kept\)\.$/);
  assert.match(takeCutNote(`pacing: ${"x ".repeat(100)}`), /^The take was 207 characters and the limit is 160: kept "pacing: x x/);
  assert.equal(takeCutNote("pacing: long holds"), "");
  // Without a stretch the cut also ends at a whole word.
  assert.equal(cleanTake(`pacing: ${"abcdefghi ".repeat(20)}`), `pacing: ${"abcdefghi ".repeat(14)}abcdefghi`);
  assert.equal(takeWithoutStretch("pacing: long holds, from <m:ss> to <m:ss>"), "pacing: long holds");
  assert.equal(takeWithoutStretch("pacing: long holds, from 1:20 to 1:02"), "pacing: long holds");
  assert.equal(takeWithoutStretch("<structure, pacing: what>"), "");
  assert.deepEqual([takeSaysWhat("x"), takeSaysWhat("cuts on every beat"), takeSaysWhat("pacing: long holds")], [false, false, true]);
  assert.equal(measuredDoubt({ duration: 30, numbers: { seconds: 30, shots: 20, cutsPerSecond: 0.6 }, fingerprint: { persistent: [{ kind: "text", text: "tag", share: 0.38 }] } }), "", "an edit with a small mark part of the time");
  const fitted = searchText("walk", [{ ...ref, measuredDoubt: measuredDoubt(ref) }], { plan: { seconds: 20 } });
  assert.match(fitted, /^1\) yt:tgEWNHVbk3U 'Fast' · Brandon Li · 4:19 · doubt: almost no cuts \(a raw clip, not an edit\?\) · fit: 4:19 for a 20 s edit: name the stretch you take · /m);
  assert.match(fitted, /^Compare before saving: read 1 \(name:"<id>"\), then save the 2 that fit, each with what this edit takes from it: library \{topic:"inspire", name:"save <id>", take:"<structure, pacing, type, transitions or sound: what, and the stretch>"\}\.$/m);
  assert.match(projectText({ searches: [{ query: "walk", state: "done", count: 6, by: { name: "juno" } }], saved: [ref.id], refs: { [ref.id]: ref }, queue: {} }), /"walk" 6 found · by juno/);
});

test("yt-dlp runs without the person's config or cookies, and says plainly when it is missing", async () => {
  assert.equal(ytDlpCommand({ KINO_YTDLP: "/x/yt-dlp" }), "/x/yt-dlp");
  assert.equal(ytDlpCommand({}, () => false), "yt-dlp");
  const log = path.join(folder, "args.log");
  process.env.STUB_YTDLP_LOG = log;
  try { await runYtDlp(["--flat-playlist", "--dump-json", "ytsearch2:walk"], { command: STUB }); }
  finally { delete process.env.STUB_YTDLP_LOG; }
  const args = JSON.parse((await readFile(log, "utf8")).trim());
  for (const flag of ["--ignore-config", "--no-cookies", "--no-cache-dir"]) assert.ok(args.includes(flag), flag);
  await assert.rejects(runYtDlp(["--version"], { command: path.join(folder, "no-such-yt-dlp") }), (error) => error.message === NO_YTDLP && error.code === "NO_YTDLP");
  // The small copy: 360p at most, the first 90 s at most.
  const download = downloadArgs("tgEWNHVbk3U", folder);
  // "res" is the short side: a tall Short comes down at 324x720 like a wide video at 640x360.
  assert.deepEqual(download.slice(download.indexOf("-f"), download.indexOf("-f") + 4), ["-f", "b/bv*+ba/w", "-S", "res:360"]);
  assert.equal(download[download.indexOf("--download-sections") + 1], "*0-90");
  assert.equal(download.at(-1), "https://www.youtube.com/watch?v=tgEWNHVbk3U");
});

test("one video's metadata from its link: the watch page, not the file's address; a private or live one is refused", async () => {
  const log = path.join(folder, "lookup.log");
  process.env.STUB_YTDLP_LOG = log;
  let found;
  try { found = await lookupYouTube("G9wj1YA0DYI", { command: STUB }); }
  finally { delete process.env.STUB_YTDLP_LOG; }
  assert.deepEqual(found, {
    id: "yt:G9wj1YA0DYI", videoId: "G9wj1YA0DYI", title: "Stub video G9wj1YA0DYI", channel: "Stub channel", duration: 57,
    url: "https://www.youtube.com/watch?v=G9wj1YA0DYI", thumbnail: "https://i.ytimg.com/vi/G9wj1YA0DYI/hqdefault.jpg",
  });
  const args = JSON.parse((await readFile(log, "utf8")).trim());
  for (const flag of ["--ignore-config", "--no-cookies", "--skip-download", "--no-playlist"]) assert.ok(args.includes(flag), flag);
  assert.equal(args.includes("--download-sections"), false, "nothing is downloaded");
  await assert.rejects(lookupYouTube("../etc", { command: STUB }), /not a YouTube video id/);
  process.env.STUB_YTDLP_FAIL = "lookup";
  try { await assert.rejects(lookupYouTube("G9wj1YA0DYI", { command: STUB }), /yt-dlp failed: \[youtube\] Video unavailable\. This video is private/); }
  finally { delete process.env.STUB_YTDLP_FAIL; }
  assert.throws(() => parseVideoInfo(JSON.stringify({ id: "G9wj1YA0DYI", title: "live", live_status: "is_live" }), "G9wj1YA0DYI"), /live stream or premiere/);
  assert.throws(() => parseVideoInfo("not json", "G9wj1YA0DYI"), /did not describe/);
});

// A project state kept in memory, as the agent state keeps it on the server.
function memoryProjects() {
  const states = new Map();
  return {
    states,
    read: async (id) => states.get(id) ?? null,
    update: async (id, change) => {
      const { state, value } = change(structuredClone(states.get(id) ?? null));
      states.set(id, state);
      return value;
    },
  };
}

test("the queue measures one reference at a time, keeps the numbers, the thumbnail and the small copy, and can be cancelled", async () => {
  const directory = path.join(folder, "queue");
  const events = [];
  let busy = 0;
  let most = 0;
  const releases = [];
  const projects = memoryProjects();
  const inspire = createInspire({
    directory,
    projectState: projects,
    publish: (event) => events.push(event),
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    async download(videoId, workFolder) {
      busy += 1;
      most = Math.max(most, busy);
      await new Promise((resolve) => releases.push(resolve));
      busy -= 1;
      const file = path.join(workFolder, "clip.mp4");
      await (await import("node:fs/promises")).writeFile(file, "not really a video");
      return file;
    },
    probe: async () => ({ duration: 30, width: 202, height: 360 }),
    // levels: every frame's brightness and hue (findShots {levels:true}); 4 stand-in frames around the cuts.
    findShots: async (file, { minShotFrames, levels }) => (minShotFrames === 2 && levels
      ? { shots: [{ start: 0 }, { start: 10 }, { start: 20 }], flashes: [{ start: 15, end: 15.08 }], fps: 25,
        levels: [{ t: 9.9, y: 50, hue: null }, { t: 10, y: 120, hue: null }, { t: 19.9, y: 120, hue: null }, { t: 20, y: 60, hue: null }] } : { shots: [] }),
    findBeats: async () => ({ beats: [0, 10, 20.5], bpm: 6 }),
    fetchThumb: async () => Buffer.from("jpeg bytes"),
  });
  const found = await inspire.search("p1", "walking tour edit", { by: { id: "a1", name: "juno", color: "#5ab0ff" }, count: 3 });
  assert.equal(found.results.length, 3);
  assert.deepEqual(found.search, { n: 1, query: "walking tour edit", kind: "videos", by: { id: "a1", name: "juno", color: "#5ab0ff" }, at: found.search.at, state: "done", wanted: 3, ids: found.results.map((ref) => ref.id), count: 3 });
  const waitFor = async (check) => { for (let tries = 0; tries < 200 && !check(); tries += 1) await new Promise((resolve) => setTimeout(resolve, 5)); assert.ok(check()); };
  await waitFor(() => releases.length === 1);
  let view = await inspire.projectView("p1");
  assert.equal(view.refs["yt:tgEWNHVbk3U"].state, "measuring");
  assert.equal(view.refs["yt:ghBpKLARE_8"].state, "queued");
  assert.equal(view.refs["yt:ghBpKLARE_8"].place, 1);
  // A saved one goes ahead of the results nobody picked.
  await inspire.setSaved("p1", "yt:J0ydlAqg6_8");
  view = await inspire.projectView("p1");
  assert.deepEqual([view.refs["yt:J0ydlAqg6_8"].place, view.refs["yt:ghBpKLARE_8"].place], [1, 2]);
  await inspire.setSaved("p1", "yt:J0ydlAqg6_8", false);
  // The third is cancelled while it waits; the first finishes.
  assert.equal(inspire.cancel("yt:J0ydlAqg6_8"), 1);
  releases.shift()();
  await waitFor(() => releases.length === 1);
  view = await inspire.projectView("p1");
  const first = view.refs["yt:tgEWNHVbk3U"];
  assert.equal(first.state, "measured");
  const { beatFit, ...numbers } = first.numbers;
  assert.deepEqual(numbers, { seconds: 30, shots: 3, cuts: [10, 20], cutsPerSecond: 0.07, median: 10, medianBeats: { exact: 0.98, near: 1, beatSeconds: 10.25 }, longest: { seconds: 10, start: 0, where: "the start" }, onBeat: [true, false], onBeatCount: 1, flashes: 1, fps: 25,
    picture: { jumps: [{ at: 10, dy: 70, dhue: null }, { at: 20, dy: -60, dhue: null }], jumpMedian: 65, hueMedian: null, big10: 0.7, sections: [{ from: 0, to: 30, low: 50, high: 120 }] } });
  assert.deepEqual([beatFit.cuts, beatFit.fps, beatFit.onBeat, beatFit.offsets["0"], beatFit.further], [2, 25, 0.5, 1, 1], "frames at the file's rate; 20 is 12 frames before 20.5");
  assert.equal(first.thumb, true);
  assert.equal(first.vertical, true, "the downloaded picture, taller than wide, says it is vertical");
  // Its small copy is kept for the inspire screen's player; one never measured has none.
  assert.equal(first.clip, true);
  assert.equal(await readFile(await inspire.clipFile("yt:tgEWNHVbk3U"), "utf8"), "not really a video");
  assert.equal(await inspire.clipFile("yt:J0ydlAqg6_8"), null);
  assert.equal(view.refs["yt:J0ydlAqg6_8"].state, "found", "a cancelled one waits to be asked again");
  // Cancelling the running one stops it.
  assert.equal(inspire.cancel(), 1);
  releases.shift()();
  await waitFor(() => !releases.length && busy === 0);
  assert.equal(most, 1, "never two at once");
  // The numbers, thumbnails and kept copies stay; the work folder is empty.
  const files = (await readdir(directory)).sort();
  assert.ok(files.includes("tgEWNHVbk3U.json") && files.includes("tgEWNHVbk3U.jpg"));
  // A cancelled measure deletes its copy as it stops: wait for that, never longer than a second.
  let left = await readdir(path.join(directory, "work"));
  for (let tries = 0; tries < 200 && left.length; tries += 1) { await new Promise((resolve) => setTimeout(resolve, 5)); left = await readdir(path.join(directory, "work")); }
  assert.deepEqual(left, []);
  assert.ok(events.some((event) => event.type === "inspire" && event.projectId === "p1"));
  assert.ok(events.some((event) => event.type === "inspire-ref" && event.ref.state === "measured"));
  // Saved references belong to the project.
  assert.equal(await inspire.setSaved("p1", "yt:tgEWNHVbk3U"), 1);
  assert.deepEqual((await inspire.projectView("p1")).saved, ["yt:tgEWNHVbk3U"]);
  // A key (save yt:<id> as phone-film) names it for a board's move.ref; unsaving drops the key.
  assert.equal(await inspire.setSaved("p1", "yt:tgEWNHVbk3U", true, { key: "Phone-Film" }), 1);
  assert.deepEqual((await inspire.projectView("p1")).keys, { "phone-film": "yt:tgEWNHVbk3U" });
  assert.equal(await inspire.setSaved("p1", "yt:tgEWNHVbk3U", false), 0);
  assert.deepEqual((await inspire.projectView("p1")).keys, {});
  await assert.rejects(inspire.setSaved("p1", "yt:zzzzzzzzzzz"), /search first/);
  // A failed search is kept with its reason.
  const failing = createInspire({ directory: path.join(folder, "failing"), projectState: projects, search: async () => { throw new Error("yt-dlp failed: HTTP Error 429"); } });
  await assert.rejects(failing.search("p2", "walk"), /429/);
  assert.deepEqual((await failing.projectView("p2")).searches.map((search) => [search.state, search.error]), [["failed", "yt-dlp failed: HTTP Error 429"]]);
});

test("a local video file is a reference: a file: id from its bytes, measured where it sits (no download, no copy), saved like any other", async () => {
  const directory = path.join(folder, "local");
  const video = path.join(folder, "local-edit.mp4");
  await writeFile(video, "not really a video");
  let downloads = 0;
  const measured = [];
  const inspire = createInspire({
    directory,
    projectState: memoryProjects(),
    download: async () => { downloads += 1; throw new Error("a local file is never downloaded"); },
    probe: async () => ({ duration: 12, width: 1920, height: 1080 }),
    findShots: async (file) => { measured.push(file); return { shots: [{ start: 0 }, { start: 4 }, { start: 8 }], flashes: [], fps: 25, levels: [] }; },
    findBeats: async () => ({ beats: [0, 4, 8], bpm: 15 }),
  });
  const added = await inspire.addFile("p1", video, { by: "you" });
  assert.match(added.id, /^file:[0-9a-f]{16}$/);
  assert.equal(refId(added.id), added.id, "refId takes it back");
  assert.equal(refId("file:xyz"), null);
  assert.deepEqual([added.title, added.local, added.vertical], ["local-edit", true, false]);
  // The same bytes from another place are the same reference (and are read from there from now on).
  const copy = path.join(folder, "local-edit-copy.mp4");
  await writeFile(copy, "not really a video");
  assert.equal((await inspire.addFile("p1", copy)).id, added.id);
  const ref = await inspire.reference(added.id, { wait: 5000 });
  assert.equal(ref.state, "measured", JSON.stringify(ref));
  assert.deepEqual([ref.numbers.shots, ref.numbers.cuts, ref.bpm], [3, [4, 8], 15]);
  assert.deepEqual([downloads, measured], [0, [copy]], "measured in place, from where the file is now");
  assert.equal(ref.clip, undefined, "no copy of the video is kept");
  assert.equal(await readFile(copy, "utf8"), "not really a video", "the person's file stays where it is");
  assert.ok((await readdir(directory)).includes(`file.${added.id.slice(5)}.json`));
  assert.ok((await inspire.cachedIds()).includes(added.id));
  assert.equal(await inspire.setSaved("p1", added.id), 1);
  assert.deepEqual((await inspire.projectView("p1")).saved, [added.id]);
});

test("while an agent call runs, measuring waits, but a ref a call waits for goes at once, with the one ahead of it", async () => {
  const ended = callStarted();
  try {
    const inspire = createInspire({
      directory: path.join(folder, "wanted"),
      projectState: memoryProjects(),
      search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
      async download(videoId, workFolder) {
        const file = path.join(workFolder, "clip.mp4");
        await (await import("node:fs/promises")).writeFile(file, "not really a video");
        return file;
      },
      probe: async () => ({ duration: 30 }),
      findShots: async () => ({ shots: [{ start: 0 }, { start: 10 }] }),
      findBeats: async () => ({ beats: [0, 10], bpm: 6 }),
      fetchThumb: async () => Buffer.from("jpeg bytes"),
    });
    const found = await inspire.search("p1", "walking tour edit", { count: 2 });
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal((await inspire.projectView("p1")).refs[found.results[0].id].state, "measuring", "the first waits for the call to end");
    // The second is behind it: the call waiting for it must not wait for quiet (it is the busy call).
    assert.equal((await inspire.reference(found.results[1].id, { wait: 3000 })).state, "measured");
  } finally { ended(); }
});

test("a measured reference keeps what was heard in it (loudest change, voice) and savedFingerprints hands it on; a failed listen leaves it out", async () => {
  const asked = [];
  const make = (name, heard) => createInspire({
    directory: path.join(folder, name), projectState: memoryProjects(),
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    async download(videoId, workFolder) {
      const file = path.join(workFolder, "clip.mp4");
      await (await import("node:fs/promises")).writeFile(file, "not really a video");
      return file;
    },
    probe: async () => ({ duration: 30 }),
    findShots: async () => ({ shots: [{ start: 0 }, { start: 10 }] }),
    findBeats: async () => ({ beats: [0, 10], bpm: 6 }),
    fingerprint: async () => ({ fingerprint: { seconds: 30, look: { brightness: 0.2, darkShare: 0.1 } }, prints: [] }),
    heard,
    fetchThumb: async () => Buffer.from("jpeg bytes"),
  });
  // The second listen (measure again) also reads the copy's integrated loudness.
  const listen = make("heard", async (file, options) => { asked.push([options.seconds, options.bpm]); return { change: { at: 12, kind: "drop" }, voice: [[0, 2]], by: "whisper", ...(asked.length > 1 ? { lufs: -11.3 } : {}) }; });
  const found = await listen.search("p1", "walking tour edit", { count: 1 });
  const id = found.results[0].id;
  assert.equal((await listen.reference(id, { wait: 3000 })).state, "measured");
  await listen.setSaved("p1", id);
  const [saved] = await listen.savedFingerprints("p1");
  assert.deepEqual(saved.heard, { change: { at: 12, kind: "drop" }, voice: [[0, 2]], by: "whisper" });
  assert.deepEqual(asked, [[30, 6]]);
  // No integrated loudness was measured with it, so render loudness "auto" has none to follow: it
  // comes as null (the receipt names the call), and measuring it again runs only the listen.
  assert.deepEqual(await listen.savedLoudness("p1"), [{ id, lufs: null }]);
  await listen.remeasure(id);
  for (let tries = 0; tries < 100 && !(await listen.savedLoudness("p1"))[0].lufs; tries += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(await listen.savedLoudness("p1"), [{ id, lufs: -11.3 }]);
  assert.deepEqual(asked, [[30, 6], [30, 6]], "one more listen");
  assert.deepEqual(saved.seen, [], "the on-screen labels (seen) travel with each saved fingerprint; none yet");
  // savedRhythms hands the pacing rules every cut and the flash count, not only the lent cuts.
  const [rhythm] = await listen.savedRhythms("p1");
  assert.deepEqual([rhythm.seconds, rhythm.allCuts, rhythm.flashes], [30, [10], 0]);
  // savedPace hands the sketch receipt each saved reference's kept median shot and cuts a second.
  assert.deepEqual(await listen.savedPace("p1"), [{ id, median: 15, cutsPerSecond: 0.03 }]);
  // A listen that measured the copy's integrated loudness hands it to the render's "auto" (savedLoudness).
  const loud = make("heard-lufs", async () => ({ change: null, voice: null, by: "none", lufs: -9.4 }));
  const loudId = (await loud.search("p2", "walking tour edit", { count: 1 })).results[0].id;
  await loud.reference(loudId, { wait: 3000 });
  await loud.setSaved("p2", loudId);
  assert.deepEqual(await loud.savedLoudness("p2"), [{ id: loudId, lufs: -9.4 }]);
  // The fingerprint text says what reference_range compares: dark share and what was heard.
  const lines = fingerprintLines({ id: "yt:x", fingerprint: { look: { brightness: 0.2, darkShare: 0.1, palette: [] } }, heard: saved.heard }).join("\n");
  assert.match(lines, /look: brightness 0\.2 · dark 10%/);
  assert.match(lines, /heard: loudest change 12 s \(drop\) · voice 0-2 s/);
  // The lines it says (heard.lines): listed with a ready footage call that names one as said:. None kept, none listed.
  assert.equal(heardLinesText({ heard: saved.heard }), "");
  const sayings = [{ at: 0, text: "No." }, { at: 3.2, text: 'I will "protect" them all' }, { at: 9, text: "Not today" }];
  const said = heardLinesText({ heard: { ...saved.heard, lines: sayings } }).split("\n");
  assert.equal(said[0], `words heard in it (a voice or the song): 0.0 "No.", 3.2 "I will 'protect' them all", 9.0 "Not today"`);
  assert.equal(said[1], `footage that says one: library {"topic":"footage","search":"<series or subject>","said":"I will 'protect' them all"}`);
  assert.match(heardLinesText({ heard: { lines: Array.from({ length: 7 }, (_, n) => ({ at: n, text: `line number ${n}` })) } }), /\(7 in all\)/);
  // The said: words are the line's first clause of 3 words or more, at most six, cut at a word with no ellipsis, so they still match.
  assert.match(heardLinesText({ heard: { lines: [{ at: 1, text: "Welcome back to the harbor, the morning boats are leaving early" }] } }), /"said":"Welcome back to the harbor"\}/);
  // A sung hook comes back again and again, or loops inside one line: shown once with its count, never offered as said:.
  const hook = "I'm going to be in love with you I'm going to be in love with you";
  const sung = heardLinesText({ heard: { lines: [0, 3.1, 5.3].map((at) => ({ at, text: hook })) } });
  assert.match(sung, /^words heard in it \(a voice or the song\): 0\.0 "I'm going to be in love with you I'm going to be in love wi…" \(3 times\)$/);
  assert.doesNotMatch(sung, /footage that says one/);
  // The project view carries a measured reference's words, each once, for the footage scan's hint (search.mjs knownEdits).
  const talker = make("heard-lines", async () => ({ change: null, voice: [[0, 2]], by: "whisper", lines: [{ at: 0.5, to: 1.5, text: "I'll just kill you." }, { at: 9, to: 10, text: "I'll just kill you." }] }));
  const talked = (await talker.search("p1", "walking tour edit", { count: 1 })).results[0].id;
  await talker.reference(talked, { wait: 3000 });
  assert.deepEqual((await talker.projectView("p1")).refs[talked].lines, [{ at: 0.5, text: "I'll just kill you.", times: 2 }]);
  let tries = 0;
  const failed = make("heard-failed", async () => { tries += 1; if (tries === 1) throw new Error("no sound"); return { change: { at: 5, kind: "drop" }, voice: [], by: "whisper" }; });
  const second = (await failed.search("p1", "walking tour edit", { count: 1 })).results[0].id;
  assert.equal((await failed.reference(second, { wait: 3000 })).state, "measured");
  await failed.setSaved("p1", second);
  const [left] = await failed.savedFingerprints("p1");
  assert.ok(left.heard === undefined && !left.heardPending, "left out, and not measured unless a full check asks");
  // A full check asks: it is measured in the background (pending until then), once.
  assert.equal((await failed.savedFingerprints("p1", { heardLater: true }))[0].heardPending, true);
  assert.match((await failed.reference(second)).state, /^(queued|measuring)$/, "it waits in the measuring queue, never beside a measure");
  let later;
  for (let wait = 0; wait < 60 && !later?.heard; wait += 1) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    [later] = await failed.savedFingerprints("p1", { heardLater: true });
  }
  assert.deepEqual(later.heard, { change: { at: 5, kind: "drop" }, voice: [], by: "whisper" });
  assert.equal(tries, 2);
  // The job ends a moment after its facts are saved (it removes its work folder first).
  let state;
  for (let wait = 0; wait < 60 && state !== "measured"; wait += 1) {
    state = (await failed.reference(second)).state;
    if (state !== "measured") await new Promise((resolve) => setTimeout(resolve, 50));
  }
  assert.equal(state, "measured", "only its voice facts were measured again");
});

test("a sounds search keeps sound effects of 60 s or less, measures their shape, keeps a preview, imports it with credit; forget drops a search", async () => {
  const { writeFile } = await import("node:fs/promises");
  const directory = path.join(folder, "sounds");
  const projects = memoryProjects();
  const asked = [];
  const added = [];
  // 1000 samples a second: 0.5 s of silence, a 1 s burst loudest 0.8 s into it, then silence.
  const samples = new Float32Array(3000);
  for (let index = 500; index < 1500; index += 1) samples[index] = 0.2 * Math.sin(index);
  samples[1300] = 0.9;
  const inspire = createInspire({
    directory, projectState: projects,
    search: async (query, { count }) => { asked.push([query, count]); return parseSearchLines(await readFile(RECORDED, "utf8")); },
    downloadSound: async (videoId, work) => { const file = path.join(work, "sound.webm"); await writeFile(file, "audio"); return file; },
    decodeSound: async () => ({ samples, sampleRate: 1000 }),
    soundPreview: async (file, target, { start, end }) => writeFile(target, `aac ${start}-${end}`),
    soundLoudness: async () => -18.04,
    addMedia: async (file, options) => { added.push({ bytes: await readFile(file, "utf8"), ...options }); return { id: "m.m4a", src: "/api/media/m.m4a", ...options.extra }; },
    // A stub CLAP: each sound's vector from its sounding stretch's length; the words point at it.
    embedSound: async (part) => ({ model: "stub", vector: encodeVector(normalize(Float32Array.from({ length: 4 }, (_, i) => (i === 0 ? 1 : part.length / 4000)))) }),
    embedText: async (prompts) => prompts.map(() => normalize(Float32Array.from([1, 0.25, 0.25, 0.25]))),
    embedModel: "stub", soundTaste: { read: async () => ({ liked: [], rejected: [] }) },
  });
  const found = await inspire.search("p1", "whoosh", { kind: "sounds" });
  assert.deepEqual(asked, [["whoosh sound effect", 20]], "8 spare results for the junk filter");
  assert.equal(found.search.kind, "sounds");
  assert.deepEqual(found.results.map((ref) => [ref.id, ref.kind]), [["yt:ghBpKLARE_8", "sound"]], "only 60 s or less, and a 60 s upload is junk when a whoosh is asked");
  const ref = await inspire.reference("yt:ghBpKLARE_8", { wait: 2000 });
  assert.equal(ref.state, "measured");
  assert.equal(ref.sound.peaks.length, 64);
  assert.ok(ref.sound.peaks.every((value) => value >= 0 && value <= 1) && ref.sound.peaks.includes(1));
  assert.deepEqual([ref.sound.start, ref.sound.end, ref.sound.length, ref.sound.peakAt, ref.sound.loudness], [0.5, 1.5, 1, 0.8, -18]);
  assert.equal(await readFile(await inspire.soundFile("yt:ghBpKLARE_8"), "utf8"), "aac 0.5-1.5");
  assert.equal(await inspire.soundFile("yt:tgEWNHVbk3U"), null);
  // Its CLAP embedding is kept (not sent to the screen) and ranks it against the search words.
  assert.equal(ref.sound.embedded, true);
  assert.equal(ref.sound.embedding, undefined);
  const ranks = (await inspire.projectView("p1")).searches[0].ranks;
  assert.deepEqual([ranks["yt:ghBpKLARE_8"].match, ranks["yt:ghBpKLARE_8"].order], [75, 1], "a lone sound: full marks absolute, the middle of its pool");
  assert.equal((await inspire.searchView("p1", 1)).ranks["yt:ghBpKLARE_8"].order, 1);
  assert.equal((await inspire.soundTasteEntry("yt:ghBpKLARE_8")).measure.embedding.model, "stub");
  assert.match(searchText("whoosh", [ref], { kind: "sounds" }), /^1\) yt:ghBpKLARE_8 "Fast Cuts SFX[^"]*" 1 s, peak 0\.8 s, -18 LUFS/m);
  // Import: the preview with its credit (YouTube does not say its license).
  const media = await inspire.importSound("yt:ghBpKLARE_8");
  assert.equal(added[0].bytes, "aac 0.5-1.5");
  assert.equal(added[0].mime, "audio/mp4");
  assert.deepEqual([media.credit.title, media.credit.channel, media.credit.url, media.credit.license], ["Fast Cuts SFX - Cinematic Sound Effects for Fast Edit Sequences", "Lens Distortions", "https://www.youtube.com/watch?v=ghBpKLARE_8", "unknown"]);
  assert.equal(await inspire.importSound("yt:tgEWNHVbk3U"), null, "a video is never imported");
  // forget drops the search; the measured sound stays in the cache.
  await inspire.search("p1", "riser", { kind: "sounds" });
  await inspire.forget("p1", 1);
  assert.deepEqual((await inspire.projectView("p1")).searches.map((search) => search.n), [2]);
  await assert.rejects(inspire.forget("p1", 9), /no search 9/);
  assert.ok((await inspire.reference("yt:ghBpKLARE_8")).sound);
  inspire.cancel();
});

test("with looks, a search ranks by thumbnails, collapses copies, learns from unsaved ones, and a measure keeps one vector a shot", async () => {
  const directory = path.join(folder, "looks");
  const projects = memoryProjects();
  // Each thumbnail's bytes are its video id; the stub model gives each id a look.
  const axes = { tgEWNHVbk3U: 0, ghBpKLARE_8: 0, J0ydlAqg6_8: 1 };
  const embedded = [];
  const look = {
    model: LOOK_MODEL,
    failed: () => null,
    images: async (files) => {
      embedded.push(...files);
      return { model: LOOK_MODEL, vectors: await Promise.all(files.map(async (file) => encodeVector(axis(axes[(await readFile(file, "utf8")).trim()] ?? 4)))) };
    },
    text: async (prompts) => prompts.map(() => axis(1)),
  };
  let releaseDownload;
  const inspire = createInspire({
    directory, projectState: projects, look,
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    fetchThumb: async (url) => Buffer.from(/\/vi\/([^/]+)\//.exec(url)[1]),
    download: async (videoId, workFolder) => {
      await new Promise((resolve) => { releaseDownload = resolve; });
      const file = path.join(workFolder, "clip.mp4");
      await (await import("node:fs/promises")).writeFile(file, "clip");
      return file;
    },
    probe: async () => ({ duration: 30, width: 640, height: 360 }),
    findShots: async () => ({ shots: [{ start: 0 }, { start: 10 }, { start: 20 }] }),
    findBeats: async () => ({ beats: [], bpm: null }),
    stills: async (file, seconds, stillFolder) => {
      await (await import("node:fs/promises")).mkdir(stillFolder, { recursive: true });
      const made = [];
      for (let at = 0; at < 30; at += 1) {
        const name = `${String(at).padStart(2, "0")}.jpg`;
        await (await import("node:fs/promises")).writeFile(path.join(stillFolder, name), "J0ydlAqg6_8");
        made.push({ at, file: name });
      }
      return made;
    },
  });
  // The words look like J0ydlAqg6_8; ghBpKLARE_8 has the same thumbnail as tgEWNHVbk3U, which has fewer views.
  const found = await inspire.search("p1", "story cuts", { count: 3 });
  assert.deepEqual(found.results.map((ref) => ref.id), ["yt:J0ydlAqg6_8", "yt:ghBpKLARE_8"]);
  assert.deepEqual(found.collapsed, [{ id: "yt:tgEWNHVbk3U", into: "yt:ghBpKLARE_8" }]);
  assert.deepEqual(found.results[1].copies, ["yt:tgEWNHVbk3U"]);
  assert.deepEqual(found.search.collapsed, found.collapsed);
  assert.match(searchText("story cuts", found.results, { collapsed: found.collapsed }), /1 near-identical copy hidden \(yt:tgEWNHVbk3U = yt:ghBpKLARE_8\)/);
  // Unsaving a reference rejects its look; saving it again takes that back.
  await inspire.setSaved("p1", "yt:J0ydlAqg6_8");
  await inspire.setSaved("p1", "yt:J0ydlAqg6_8", false);
  assert.deepEqual(projects.states.get("p1").rejected, ["yt:J0ydlAqg6_8"]);
  // The measure: one vector a shot, from the still nearest each shot's middle (5, 15, 25 s).
  for (let tries = 0; tries < 200 && !releaseDownload; tries += 1) await new Promise((resolve) => setTimeout(resolve, 5));
  releaseDownload();
  await inspire.reference("yt:J0ydlAqg6_8", { wait: 2000 });
  const saved = JSON.parse(await readFile(path.join(directory, "J0ydlAqg6_8.json"), "utf8"));
  assert.deepEqual(saved.look.at, [5, 15, 25]);
  assert.equal(saved.look.vectors.length, 3);
  assert.equal(saved.same, false);
  inspire.cancel();
});

test("the embedding models run on 2 sleeping onnxruntime threads, not one spinning thread per core", () => {
  const options = onnxSessionOptions({});
  assert.equal(options.intraOpNumThreads, 2);
  assert.equal(options.interOpNumThreads, 1);
  assert.equal(options.extra.session.intra_op.allow_spinning, "0");
  assert.equal(onnxSessionOptions({ KINO_ONNX_THREADS: "4" }).intraOpNumThreads, 4);
  assert.equal(onnxSessionOptions({ KINO_ONNX_THREADS: "99" }).intraOpNumThreads, 2);
});

test("a search result measures without the whisper pass; an agent's read or save of it runs the voice pass once", async () => {
  const asked = [];
  const inspire = createInspire({
    directory: path.join(folder, "voice-later"), projectState: memoryProjects(),
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    async download(videoId, workFolder) {
      const file = path.join(workFolder, "clip.mp4");
      await (await import("node:fs/promises")).writeFile(file, "not really a video");
      return file;
    },
    probe: async () => ({ duration: 30 }),
    findShots: async () => ({ shots: [{ start: 0 }, { start: 10 }] }),
    findBeats: async () => ({ beats: [0, 10], bpm: 6 }),
    fingerprint: async () => ({ fingerprint: { seconds: 30, look: { brightness: 0.2, darkShare: 0.1 } }, prints: [] }),
    heard: async (file, options) => { asked.push(options.voice); return options.voice ? { change: null, voice: [[0, 2]], by: "whisper" } : { change: null, voice: null, by: "none", voiceLater: true }; },
    fetchThumb: async () => Buffer.from("jpeg bytes"),
  });
  const [first, second] = (await inspire.search("p1", "walking tour edit", { count: 2 })).results.map((result) => result.id);
  const settled = async (id) => { for (let tries = 0; tries < 200; tries += 1) { const state = (await inspire.reference(id)).state; if (state === "measured") return; await new Promise((resolve) => setTimeout(resolve, 20)); } };
  await settled(first);
  await settled(second);
  assert.deepEqual(asked.slice(0, 2), [false, false], "no voice pass for a search result");
  // A plain read of a measured result asks for its voice once; a save of the other does too.
  await inspire.reference(first);
  await inspire.setSaved("p1", second);
  for (let tries = 0; tries < 200 && asked.length < 4; tries += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(asked, [false, false, true, true]);
  for (let tries = 0; tries < 200 && (await inspire.reference(first, { full: true })).heard?.voiceLater; tries += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual((await inspire.reference(first, { full: true })).heard, { change: null, voice: [[0, 2]], by: "whisper" });
  await inspire.reference(first);
  assert.equal(asked.length, 4, "heard once it is not asked again");
});

test("a sound effect search waits only behind other sounds, never behind queued videos", async () => {
  const directory = path.join(folder, "sound-first");
  const releases = [];
  const inspire = createInspire({
    directory, projectState: memoryProjects(),
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    download: async () => new Promise((resolve, reject) => releases.push(reject)),
    downloadSound: async () => new Promise((resolve, reject) => releases.push(reject)),
  });
  const videos = await inspire.search("p1", "trailer");
  const sounds = await inspire.search("p1", "whoosh", { kind: "sounds" });
  const sound = await inspire.reference(sounds.results[0].id);
  const lastVideo = await inspire.reference(videos.results[AUTO_MEASURE - 1].id);
  assert.equal(sound.place, 1, "next after the video being measured");
  assert.ok(lastVideo.place > sound.place);
  // A search measures only its best AUTO_MEASURE videos by itself: the others wait to be read or saved.
  const rest = await inspire.reference(videos.results[AUTO_MEASURE].id);
  assert.equal(rest.state, "found");
  assert.equal(rest.place, undefined);
  inspire.cancel();
  for (const reject of releases) reject(new Error("stopped"));
  await new Promise((resolve) => setTimeout(resolve, 50));
});

test("a whole measure through a stub yt-dlp: the generated video's cuts and beat are found, and the copy is kept as its clip", { skip: skipWithoutMediaTools }, async () => {
  // 6 s: cuts at 1, 2, 3.24 and 4.52 s; a kick and a click every 0.5 s (120 bpm). The cuts at 1,
  // 2 and 4.5 are on the beat, the one at 3.24 is not.
  const video = path.join(folder, "generated.mp4");
  await run(ffmpeg, ["-v", "error", "-y",
    "-f", "lavfi", "-i", "testsrc2=s=320x180:r=25:d=1", "-f", "lavfi", "-i", "smptebars=s=320x180:r=25:d=1",
    "-f", "lavfi", "-i", "mandelbrot=s=320x180:r=25", "-f", "lavfi", "-i", "rgbtestsrc=s=320x180:r=25:d=1.25",
    "-f", "lavfi", "-i", "cellauto=s=320x180:r=25:rule=110",
    "-f", "lavfi", "-i", "aevalsrc='0.8*sin(2*PI*70*t)*exp(-25*mod(t,0.5))+0.3*sin(2*PI*1500*t)*exp(-80*mod(t,0.5))':s=22050:d=6",
    "-filter_complex", "[2:v]trim=duration=1.25,setpts=PTS-STARTPTS[m];[4:v]trim=duration=1.5,setpts=PTS-STARTPTS[c];[0:v][1:v][m][3:v][c]concat=n=5:v=1:a=0,format=yuv420p[v]",
    "-map", "[v]", "-map", "5:a", "-c:v", "libx264", "-preset", "veryfast", "-c:a", "aac", "-shortest", video]);
  process.env.STUB_YTDLP_VIDEO = video;
  process.env.KINO_INSPIRE_THUMBS = "off";
  try {
    const directory = path.join(folder, "whole");
    const inspire = createInspire({ directory, projectState: memoryProjects(), ...(await inspireTools({ command: STUB })) });
    const found = await inspire.search("p1", "fast cut walking edit", { by: "you", count: 1 });
    const ref = await inspire.reference(found.results[0].id, { wait: 60_000 });
    assert.equal(ref.state, "measured", JSON.stringify(ref));
    assert.equal(ref.numbers.shots, 5);
    assert.deepEqual(ref.numbers.cuts.map((time) => Math.round(time * 4) / 4), [1, 2, 3.25, 4.5]);
    assert.deepEqual(ref.numbers.onBeat, [true, true, false, true]);
    assert.equal(ref.bpm, 120);
    assert.equal(ref.thumb, false, "no thumbnail when they are off");
    // The fingerprint and the small frame strips stay (Vision numbers only where Vision runs).
    assert.equal(ref.fingerprintError, undefined);
    assert.ok(ref.print && ref.strips > 0, JSON.stringify(ref.print));
    const full = await inspire.reference(found.results[0].id, { full: true });
    assert.equal(full.fingerprint.shots.count, 5);
    // The real listen also reads the copy's integrated loudness (render loudness "auto").
    assert.ok(Number.isFinite(full.heard?.lufs) && full.heard.lufs < 0, JSON.stringify(full.heard));
    assert.deepEqual((await readdir(path.join(directory, "strips", found.results[0].id.slice(3)))).length, ref.strips);
    assert.deepEqual(await readdir(path.join(directory, "work")), [], "the work folder is empty");
    assert.ok((await inspire.clipFile(found.results[0].id))?.endsWith(`clips/${found.results[0].id.slice(3)}.mp4`), "the copy plays on the inspire screen");
    // 10 stills at the copy's own size stay for judge rounds.
    await inspire.setSaved("p1", found.results[0].id);
    const [kept] = await inspire.savedStills("p1");
    assert.equal(kept.stills.length, 10);
    const { loadImage } = await import("@napi-rs/canvas");
    const still = await loadImage(await readFile(path.join(kept.folder, kept.stills[0].file)));
    assert.deepEqual([still.width, still.height], [320, 180]);
  } finally {
    delete process.env.STUB_YTDLP_VIDEO;
    delete process.env.KINO_INSPIRE_THUMBS;
  }
});

test("a saved reference measured before stills were kept is measured again when a judge round needs them", async () => {
  const directory = path.join(folder, "stills-again");
  const projects = memoryProjects();
  const fake = {
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    download: async (videoId, workFolder) => path.join(workFolder, "clip.mp4"),
    probe: async () => ({ duration: 20 }),
    findShots: async () => ({ shots: [{ start: 0 }] }),
    findBeats: async () => ({ beats: [], bpm: null }),
  };
  const old = createInspire({ directory, projectState: projects, ...fake });
  const found = await old.search("p1", "walking tour edit", { by: "you", count: 1 });
  const id = found.results[0].id;
  assert.equal((await old.reference(id, { wait: 5000 })).state, "measured");
  await old.setSaved("p1", id);
  assert.deepEqual(await old.savedStills("p1"), [], "no stills yet");
  // bare lists it anyway (a board's ref key can match it); ids picks which saved ones are read.
  assert.deepEqual((await old.savedStills("p1", { bare: true })).map((ref) => [ref.id, ref.stills]), [[id, []]]);
  assert.deepEqual(await old.savedStills("p1", { bare: true, ids: ["yt:other"] }), []);
  const asked = [];
  const now = createInspire({ directory, projectState: projects, ...fake, stills: async (file, seconds) => { asked.push(seconds); return [{ at: 1, file: "00.jpg" }]; } });
  const [kept] = await now.savedStills("p1", { wait: 5000 });
  assert.deepEqual(asked, [20]);
  assert.deepEqual(kept.stills, [{ at: 1, file: "00.jpg" }]);
});

test("yt-dlp gets a JavaScript runtime for YouTube's challenge: deno, else node, else bun, or says plainly there is none", async () => {
  const has = (...paths) => (candidate) => paths.includes(candidate);
  assert.deepEqual(jsRuntime({ PATH: "/usr/bin" }, has("/opt/homebrew/bin/deno", "/opt/homebrew/bin/node"), null), { name: "deno", path: "/opt/homebrew/bin/deno" });
  assert.deepEqual(jsRuntime({ PATH: "/x" }, has("/x/bun", "/usr/local/bin/node"), null), { name: "node", path: "/usr/local/bin/node" });
  assert.deepEqual(jsRuntime({ PATH: "/x" }, has("/x/bun"), null), { name: "bun", path: "/x/bun" });
  assert.deepEqual(jsRuntime({ PATH: "/x" }, has(), "/kino/node"), { name: "node", path: "/kino/node" }, "kino's own node when nothing else");
  assert.equal(jsRuntime({ PATH: "/x" }, has(), null), null);
  assert.deepEqual(jsRuntime({ KINO_YTDLP_JS: "bun:/opt/bun" }, has(), null), { name: "bun", path: "/opt/bun" });
  assert.deepEqual(jsRuntime({ KINO_YTDLP_JS: "/somewhere/deno" }, has(), null), { name: "deno", path: "/somewhere/deno" });
  assert.match(NO_JS_RUNTIME, /deno, node or bun.*KINO_YTDLP_JS/);
  // The PATH yt-dlp runs with includes the usual install folders even when kino's is short.
  assert.ok(toolPath({ PATH: "/usr/bin" }).split(path.delimiter).includes("/opt/homebrew/bin"));
  // A download names the runtime.
  const log = path.join(folder, "js.log");
  process.env.STUB_YTDLP_LOG = log;
  process.env.STUB_YTDLP_FAIL = "download";
  process.env.KINO_YTDLP_JS = "node:/kino/test/node";
  try {
    const tools = await inspireTools({ command: STUB });
    await assert.rejects(tools.download("tgEWNHVbk3U", folder), /Video unavailable/);
  } finally {
    delete process.env.STUB_YTDLP_LOG;
    delete process.env.STUB_YTDLP_FAIL;
    delete process.env.KINO_YTDLP_JS;
  }
  const args = JSON.parse((await readFile(log, "utf8")).trim());
  assert.equal(args[args.indexOf("--js-runtimes") + 1], "node:/kino/test/node");
});

test("a search cut off when kino stopped shows as failed, not as searching forever", async () => {
  const projects = memoryProjects();
  projects.states.set("p1", { searches: [{ n: 1, query: "walk", by: "you", state: "searching", wanted: 8, ids: [] }], saved: [], nextSearch: 2 });
  const inspire = createInspire({ directory: path.join(folder, "restart"), projectState: projects });
  assert.deepEqual((await inspire.projectView("p1")).searches.map((search) => [search.state, search.error]), [["failed", "kino stopped before this search finished"]]);
});

test("YouTube's bot check is said plainly, and kino stops asking YouTube until told to try again", async () => {
  const log = path.join(folder, "bot.log");
  process.env.STUB_YTDLP_FAIL = "bot";
  process.env.STUB_YTDLP_LOG = log;
  process.env.KINO_INSPIRE_THUMBS = "off";
  try {
    const inspire = createInspire({ directory: path.join(folder, "bot"), projectState: memoryProjects(), ...(await inspireTools({ command: STUB })) });
    const found = await inspire.search("p1", "walk", { by: "you", count: 3 });
    const last = await inspire.reference(found.results[2].id, { wait: 20_000 });
    assert.equal(last.state, "failed");
    assert.equal(last.error, BOT_CHECK);
    for (const ref of found.results) assert.equal((await inspire.reference(ref.id)).error, BOT_CHECK);
    const downloads = () => readFile(log, "utf8").then((text) => text.trim().split("\n").filter((line) => line.includes("--download-sections")).length);
    assert.equal(await downloads(), 1, "after the bot check, the others are not asked for");
    // Asking for one again tries it at once.
    await inspire.remeasure(found.results[1].id);
    await inspire.reference(found.results[1].id, { wait: 20_000 });
    assert.equal(await downloads(), 2);
  } finally {
    delete process.env.STUB_YTDLP_FAIL;
    delete process.env.STUB_YTDLP_LOG;
    delete process.env.KINO_INSPIRE_THUMBS;
  }
});

test("a bot check in inspire pauses every YouTube download through the shared gate, footage too", async () => {
  const youtube = createYouTubeGate({ gapMs: 0 });
  const inspire = createInspire({ directory: path.join(folder, "gate"), projectState: memoryProjects(), youtube,
    search: async (query, { count }) => parseSearchLines(await readFile(RECORDED, "utf8")).slice(0, count),
    download: async () => { throw botCheckError(); }, probe: async () => ({ duration: 1 }), findShots: async () => ({ shots: [] }), findBeats: async () => ({ beats: [] }) });
  const found = await inspire.search("p1", "walk", { by: "you", count: 1 });
  assert.equal((await inspire.reference(found.results[0].id, { wait: 5000 })).error, BOT_CHECK);
  let footage = 0;
  await assert.rejects(youtube(async () => { footage += 1; }), { code: "BOT_CHECK" });
  assert.equal(footage, 0, "the footage download is not tried while the pause lasts");
  await youtube(async () => { footage += 1; }, { force: true });
  assert.equal(footage, 1);
});

test("two YouTube downloads never overlap and the next waits the gap after the last one ends", async () => {
  const spans = [];
  const slotWhileWaiting = [];
  const youtube = createYouTubeGate({ gapMs: 40, wait: (ms) => {
    slotWhileWaiting.push(heavyDecodeSlot.running());
    return new Promise((resolve) => setTimeout(resolve, ms));
  } });
  const download = () => youtube(async () => {
    const span = { start: performance.now() };
    assert.equal(heavyDecodeSlot.running(), 1, "a download holds the heavy decode slot");
    await new Promise((resolve) => setTimeout(resolve, 20));
    span.end = performance.now();
    spans.push(span);
  });
  await Promise.all([download(), download()]);
  assert.ok(spans[1].start - spans[0].end >= 35, `gap ${spans[1].start - spans[0].end} ms`);
  assert.ok(slotWhileWaiting.length > 0 && slotWhileWaiting.every((held) => held === 0), "the gap is waited out with the heavy decode slot free");
  // A download aborted before it starts never reaches YouTube, so the next one waits no new gap.
  await new Promise((resolve) => setTimeout(resolve, 45));
  const aborted = AbortSignal.abort();
  await assert.rejects(youtube(async () => { throw aborted.reason; }, { signal: aborted }));
  slotWhileWaiting.length = 0;
  await download();
  assert.equal(slotWhileWaiting.length, 0, "no gap after an aborted download");
});

test("region, members-only, age and private videos are dropped with one line, not taken for a bot check", () => {
  assert.equal(cannotPlayReason("ERROR: [youtube] abc: The uploader has not made this video available in your country"), "region");
  assert.equal(cannotPlayReason("ERROR: [youtube] abc: Join this channel to get access to members-only content like this video"), "members only");
  assert.equal(cannotPlayReason("ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users."), "age");
  assert.equal(cannotPlayReason("ERROR: [youtube] abc: Sign in to confirm you're not a bot"), null);
  assert.equal(cannotPlayLine("F3", "region", "F4"), "F3 cannot play from here (region). Dropped; F4 is next.");
});

// A made-up "most replayed" graph: 100 parts of 0.3 s, a low floor, a tall hump near 12 s, a small one
// near 21 s, and a high start that falls.
const madeUpHeatmap = (shape = {}) => Array.from({ length: 100 }, (_, i) => {
  const base = shape.flat ? 0.4 : 0.2 + (i < 6 ? 0.7 - i * 0.12 : 0) + (Math.abs(i - 40) <= 2 ? 0.8 - 0.3 * Math.abs(i - 40) : 0) + (i === 70 ? 0.3 : 0);
  return { start_time: i * 0.3, end_time: (i + 1) * 0.3, value: Math.min(1, base) };
});

test("a replay graph is read from the page's heatmap and named as humps, with the start apart and the video's own measures there", () => {
  assert.equal(readReplay(undefined), null, "most videos have none");
  assert.equal(readReplay(madeUpHeatmap().slice(0, 10)), null, "too few parts is no graph");
  assert.equal(readReplay([...madeUpHeatmap().slice(0, 99), { start_time: 29.7, end_time: 30, value: 1.5 }]), null, "a value past 1 is no graph");
  const replay = readReplay(madeUpHeatmap());
  assert.deepEqual([replay.seconds, replay.values.length, replay.values[40]], [30, 100, 1]);
  const found = replayHumps(replay);
  assert.equal(found.width, 0.3);
  assert.deepEqual(found.humps.map((hump) => [hump.start, hump.end, hump.top]), [[11.7, 12.6, 1], [21, 21.3, 0.5]]);
  assert.deepEqual([found.opening.start, found.opening.end, found.opening.top], [0, 0.9, 0.9], "the start is named apart");
  assert.equal(found.humps[0].at, 12.15);
  assert.deepEqual(replayHumps(readReplay(madeUpHeatmap({ flat: true }))).humps, [], "a flat graph has no hump");
  // The printed lines: with kino's own numbers inside the first hump only (the second is past the measured 20 s).
  const ref = { replay, duration: 30, numbers: { seconds: 20, cuts: [11.5, 11.9, 12.2, 15], onBeat: [] }, heard: { change: { at: 12, kind: "drop" }, lines: [{ at: 11.8, text: "go now" }] } };
  const [facts, caveat, extra] = replayLines(ref);
  assert.equal(extra, undefined, "two lines at most");
  assert.equal(facts, `most replayed (viewers' public graph, 100 parts of 0.3 s, graph median 0.2, a hump rises 0.1 over it (a starting guess)): 11.7-12.6 s top 1 (kino measured there: 3 shots, median 0.4 s, the loudest change (drop) at 12 s, a heard line "go now" at 11.8 s) · 21-21.3 s top 0.5 (past the 20 s kino measured) · at the start, apart: 0-0.9 s top 0.9 (kino measured there: 1 shot, median 11.5 s)`);
  assert.match(caveat, /scaled to itself.*liked or one they did not understand/);
  // A hump that runs past the measured stretch gets the facts of the part inside it.
  assert.match(replayLines({ ...ref, numbers: { ...ref.numbers, seconds: 21.1 } })[0], /21-21\.3 s top 0\.5 \(kino measured 21-21\.1 s of it: 1 shot, median 6\.1 s\)/);
  assert.deepEqual(replayLines({ ...ref, replay: undefined }), [], "no graph prints nothing");
  // A reference not measured (yet, or failed) still prints its humps, with no kino numbers.
  assert.match(referenceText({ id: "yt:u", title: "u", duration: 30, url: "u", state: "failed", error: "no copy", replay }), /\nmost replayed .*: 11\.7-12\.6 s top 1 · 21-21\.3 s top 0\.5 · at the start, apart: 0-0\.9 s top 0\.9\neach video's graph/);
  assert.match(replayLines({ ...ref, replay: readReplay(madeUpHeatmap({ flat: true })) })[0], /no part rises 0\.1 over the median/);
  // The page's description carries it: parseVideoInfo keeps it, and a page without one is as before.
  const page = { id: "G9wj1YA0DYI", title: "t", channel: "c", duration: 30, heatmap: madeUpHeatmap() };
  assert.deepEqual(parseVideoInfo(JSON.stringify(page), "G9wj1YA0DYI").replay, replay);
  assert.equal("replay" in parseVideoInfo(JSON.stringify({ ...page, heatmap: null }), "G9wj1YA0DYI"), false);
});

test("a read of a saved reference asks for its replay graph once, keeps it, and says nothing for a video that has none", async () => {
  const directory = path.join(folder, "replay-read");
  await mkdir(directory, { recursive: true });
  const saved = (videoId, extra = {}) => writeFile(path.join(directory, `${videoId}.json`), JSON.stringify({ id: `yt:${videoId}`, videoId, title: videoId, duration: 30, url: `https://www.youtube.com/watch?v=${videoId}`, state: "measured", numbers: { seconds: 30, shots: 2, cuts: [12], cutsPerSecond: 0.03, median: 12, onBeat: [] }, ...extra }));
  await saved("AAAAAAAAAAA");
  await saved("BBBBBBBBBBB");
  const asked = [];
  const inspire = createInspire({ directory, projectState: memoryProjects(), replay: async (videoId) => { asked.push(videoId); return videoId.startsWith("A") ? readReplay(madeUpHeatmap()) : null; } });
  const withGraph = await inspire.reference("yt:AAAAAAAAAAA", { full: true, replay: true });
  assert.equal(withGraph.replay.values.length, 100);
  assert.equal(referenceText(withGraph).split("\n").filter((line) => /most replayed|scaled to itself/.test(line)).length, 2);
  const without = await inspire.reference("yt:BBBBBBBBBBB", { full: true, replay: true });
  assert.equal("replay" in without, false);
  assert.doesNotMatch(referenceText(without), /replayed/);
  await inspire.reference("yt:AAAAAAAAAAA", { full: true, replay: true });
  await inspire.reference("yt:BBBBBBBBBBB", { full: true, replay: true });
  await inspire.reference("yt:AAAAAAAAAAA", { full: true });
  assert.deepEqual(asked, ["AAAAAAAAAAA", "BBBBBBBBBBB"], "one call each, only on a replay read, never again");
  const onDisk = JSON.parse(await readFile(path.join(directory, "AAAAAAAAAAA.json"), "utf8"));
  assert.ok(onDisk.replay.values.length === 100 && onDisk.replayAt, "kept on the record");
  assert.ok(JSON.parse(await readFile(path.join(directory, "BBBBBBBBBBB.json"), "utf8")).replayAt, "the asking is remembered even with no graph");
  // Two reads at once share one call, and a slow page does not hold the read: a later read has the graph.
  await saved("CCCCCCCCCCC");
  let answer;
  const slow = [];
  const later = createInspire({ directory, projectState: memoryProjects(), replayWaitMs: 20, replay: (videoId) => { slow.push(videoId); return new Promise((resolve) => { answer = resolve; }); } });
  const [first, second] = await Promise.all([later.reference("yt:CCCCCCCCCCC", { full: true, replay: true }), later.reference("yt:CCCCCCCCCCC", { full: true, replay: true })]);
  assert.deepEqual([slow, "replay" in first, "replay" in second], [["CCCCCCCCCCC"], false, false]);
  answer(readReplay(madeUpHeatmap()));
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal((await later.reference("yt:CCCCCCCCCCC", { full: true, replay: true })).replay.values.length, 100);
  assert.equal(slow.length, 1);
});

test("the replay study compares the measures at humps with random times of the same videos, with a fixed seed and a small-sample note", () => {
  // Every video: a hump at 12 s where a cut lands; random times mostly have none.
  const make = () => ({ replay: readReplay(madeUpHeatmap()), numbers: { seconds: 30, cuts: [11.5, 12.5] }, heard: { change: { at: 12, kind: "drop" } } });
  const refs = [make(), make(), make()];
  const first = replayStudy(refs, { draws: 400 });
  assert.deepEqual(replayStudy(refs, { draws: 400 }), first, "the same seed gives the same answer");
  assert.equal(first.tooSmall, true);
  assert.equal(first.n, 3);
  const cuts = first.rows.find((row) => row.measure === "cutsNear");
  assert.equal(cuts.hump, 1, "2 cuts near the first hump, none near the second");
  assert.ok(cuts.difference > 0.5 && cuts.chance < 0.05, JSON.stringify(cuts));
  assert.equal(first.rows.find((row) => row.measure === "motion").n, 0, "a measure kino did not take is not made up");
  assert.equal(replayStudy(Array.from({ length: 15 }, make), { draws: 50 }).tooSmall, false);
});
