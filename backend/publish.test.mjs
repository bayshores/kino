import assert from "node:assert/strict";
import test from "node:test";
import { classify, creditsText, platformFacts, platformsFor, publishLine, sourcesOf } from "./publish.mjs";
import { notesPublishText, swapCalls } from "./agent/publish-options.mjs";
import { PLATFORMS, platformById, platformsNamed, unconfirmedFields } from "../engine/platforms.js";

const youtube = (extra) => ({ source: "youtube", id: "abc", title: "T", creator: "C", page: "https://www.youtube.com/watch?v=abc", license: "unknown", ...extra });
const records = {
  own: { id: "own.mp4", src: "/api/media/own.mp4", mime: "video/mp4", name: "mine.mp4", duration: 5 },
  made: { id: "made.wav", src: "/api/media/made.wav", mime: "audio/wav", duration: 1, credit: { source: "kino library", license: "made by kino", title: "tick" } },
  song: { id: "song.wav", src: "/api/media/song.wav", mime: "audio/wav", duration: 180, credit: youtube({ title: "Big Song", creator: "The Artist", topic: true }) },
  studio: { id: "studio.mp4", src: "/api/media/studio.mp4", mime: "video/mp4", duration: 40, credit: youtube({ title: "Ep 1 fight", creator: "Studio", verified: true }) },
  fan: { id: "fan.mp4", src: "/api/media/fan.mp4", mime: "video/mp4", duration: 9, credit: youtube({ title: "Fan cut", creator: "A Fan" }) },
  ccby: { id: "cc.mp3", src: "/api/media/cc.mp3", mime: "audio/mpeg", duration: 170, credit: { source: "kino library", id: "music:newer-wave", title: "Newer Wave", creator: "Kevin MacLeod", page: "https://incompetech.com/x", license: "CC BY 4.0", licenseUrl: "https://creativecommons.org/licenses/by/4.0/" } },
  cc0: { id: "z.wav", src: "/api/media/z.wav", mime: "audio/wav", duration: 2, credit: { source: "openverse", title: "Zap", creator: "Z", license: "CC0 1.0" } },
  kit: { id: "kit.wav", src: "/api/media/kit.wav", mime: "audio/wav", duration: 1, credit: { source: "kino edit kit", id: "sfx:hit", title: "hit", creator: "Pack Channel", license: "unknown (YouTube)" } },
};

test("classify reads the stored credit: own, made, song, studio, fan, CC BY, CC0, kit", () => {
  const kinds = Object.fromEntries(Object.entries(records).map(([name, item]) => [name, classify(item).kind]));
  assert.deepEqual(kinds, { own: "own", made: "made", song: "song", studio: "studio", fan: "fan", ccby: "ccby", cc0: "cc0", kit: "sfx" });
  assert.equal(classify(records.song).detail, "label's Topic channel");
});

const document = (names, fonts = ["Inter"]) => ({ scenes: [{ duration: 30, layers: [
  ...names.map((name) => ({ type: records[name].mime.startsWith("audio") ? "audio" : "video", src: records[name].src })),
  ...fonts.map((fontFamily) => ({ type: "text", fontFamily }))] }] });

test("the publish line names a commercial song and official footage, with the brief's platform", () => {
  const facts = sourcesOf(document(["own", "song", "studio"]), Object.values(records));
  assert.deepEqual(facts.sources.map((entry) => entry.kind), ["song", "studio"]);
  const line = publishLine(facts, { text: "a YouTube video", quote: "for youtube" }, "x.credits.txt");
  assert.match(line, /^publish: 1 song \(label's Topic channel\), 1 clip from verified channels \(30 s, a long stretch\)\. Credits to paste: x\.credits\.txt\. YouTube: a commercial song usually gets a Content ID claim/);
  assert.match(line, /a long stretch of it is the most likely to be blocked/);
  assert.doesNotMatch(line, /TikTok|Instagram/);
  // No platform named: the three most common, one each.
  const unnamed = publishLine(facts, null);
  assert.match(unnamed, /YouTube: .* TikTok: .* Instagram: /);
  // Nothing found, nothing printed.
  assert.equal(publishLine(sourcesOf(document(["own", "made", "cc0"]), Object.values(records)), null), "");
  assert.equal(publishLine({ sources: [], fonts: [] }, null), "");
});

test("a platform is read from the person's words; every platform has its facts", () => {
  assert.deepEqual(platformsNamed("a Reel for tiktok").map((entry) => entry.id), ["tiktok", "instagram"]);
  assert.deepEqual(platformsNamed("youtube shorts").map((entry) => entry.id), ["shorts"]);
  assert.deepEqual(platformsFor(null).list.map((entry) => entry.id), ["youtube", "tiktok", "instagram"]);
  for (const platform of PLATFORMS) for (const field of ["song", "footage", "library", "limits", "credit"]) assert.ok(platform[field], `${platform.id}.${field}`);
  // A confirmed fact names the page it was read on; the others are listed as not confirmed.
  for (const platform of PLATFORMS) {
    for (const url of Object.values({ ...platform.reported, ...platform.confirmed })) assert.match(url, /^https:\/\//, platform.id);
    assert.deepEqual([...Object.keys(platform.confirmed), ...unconfirmedFields(platform)].sort(), ["footage", "library", "limits", "song"], platform.id);
    assert.doesNotMatch(["song", "footage", "library", "limits"].map((field) => platform[field]).join(" "), /rights|licens/i, `${platform.id}: receipts avoid these words`);
  }
  assert.match(platformFacts(platformById("tiktok")), /from the platform's pages: https:\/\/ads\.tiktok\.com\S+ \(not confirmed there: song, footage, limits\)\n  second-hand only: https:\/\/www\.socialmediatoday\.com/);
});

test("the credits file lists a CC BY track with title, author, license and link", () => {
  const facts = sourcesOf(document(["ccby", "studio", "kit"], ["Inter", "Arial"]), Object.values(records));
  const text = creditsText(facts);
  assert.match(text, /^Music: "Newer Wave" by Kevin MacLeod, CC BY 4\.0 \(https:\/\/creativecommons\.org\/licenses\/by\/4\.0\/\) https:\/\/incompetech\.com\/x$/m);
  assert.match(text, /^Clip: "Ep 1 fight" \(Studio\) https:\/\/www\.youtube\.com\/watch\?v=abc$/m);
  assert.match(text, /^Sound effects: Pack Channel \(YouTube\)$/m);
  assert.match(text, /^Fonts: Inter \(SIL OFL\)$/m);
  assert.equal(creditsText({ sources: [], fonts: [] }), "No third-party sources.\n");
});

test("publish options give ready swap calls and apply none", () => {
  const facts = sourcesOf(document(["song", "studio"]), Object.values(records));
  const swaps = swapCalls({ facts, layerOf: (src) => ({ name: src.split("/").pop() }), tempo: 120, music: [{ id: "newer-wave", title: "Newer Wave", bpm: 118, energy: "high" }] });
  assert.deepEqual(swaps.map((swap) => swap.calls[0].tool), ["project", "edit"]);
  assert.deepEqual(swaps[0].calls[0].input, { action: "import", file: "music:newer-wave" });
  assert.equal(swaps[1].calls[0].input.ops[0].properties.mediaDuration, 12);
  const text = notesPublishText({ facts, platforms: platformsFor({ text: "tiktok" }), swaps });
  assert.match(text, /^TikTok \(vertical 9:16\):$/m);
  assert.match(text, /none is applied until you send it/);
});
