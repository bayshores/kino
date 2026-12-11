// LRCLIB lookup of a found song's synced lyrics: a stub fetch stands in for the network.
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { parseSyncedLyrics } from "../engine/lyrics.js";
import { lookupLyrics, lyricsSidecar } from "./lyrics-lookup.mjs";

const LRC = "[ar: Singer]\n[00:16.50] Say you can't sleep, baby, I know\n[00:19.90] That's that me, espresso,\n[00:23.00] ♪\n[01:02.5][01:30.25] Move it up, down";
const answer = (body, status = 200) => ({ ok: status < 300, status, text: async () => JSON.stringify(body) });

async function song(credit = { id: "yt:abc", title: "Espresso (Official Video)", creator: "Singer - Topic" }) {
  const folder = await mkdtemp(path.join(tmpdir(), "kino-lrclib-"));
  const file = path.join(folder, "a.wav");
  await writeFile(`${file}.json`, JSON.stringify({ duration: 175.4, credit }));
  return { folder, file };
}

test("parseSyncedLyrics reads LRC stamps, drops tags and notes, and orders lines", () => {
  assert.deepEqual(parseSyncedLyrics(LRC), [
    { text: "Say you can't sleep, baby, I know", start: 16.5 }, { text: "That's that me, espresso", start: 19.9 },
    { text: "Move it up, down", start: 62.5 }, { text: "Move it up, down", start: 90.25 },
  ]);
});

test("lookupLyrics sends only artist, title and length, keeps the answer beside the file, and asks once", async () => {
  const { folder, file } = await song();
  const urls = [];
  const headers = [];
  const fetchImpl = async (url, options) => { urls.push(url); headers.push(options?.headers); return answer({ artistName: "Singer", trackName: "Espresso", duration: 175, syncedLyrics: LRC }); };
  try {
    const found = await lookupLyrics(file, { fetchImpl, base: "http://stub" });
    assert.equal(found.source, "lrclib");
    assert.equal(found.lines.length, 4);
    assert.equal(urls.length, 1);
    assert.equal(urls[0], "http://stub/api/get?artist_name=Singer&track_name=Espresso&duration=175");
    assert.match(headers[0]?.["User-Agent"] ?? "", /^kino \(https:\/\/github\.com\/bayshores\/kino\)$/);
    assert.equal(JSON.parse(await readFile(lyricsSidecar(file), "utf8")).lines.length, 4);
    // Offline now: the kept answer is used, nothing is asked again.
    const again = await lookupLyrics(file, { fetchImpl: async () => { throw new Error("offline"); }, base: "http://stub" });
    assert.equal(again.lines.length, 4);
    assert.equal(urls.length, 1);
  } finally { await rm(folder, { recursive: true, force: true }); }
});

test("lookupLyrics falls back to search, remembers a miss for a week, and stays quiet offline or for a file that is not a found song", async () => {
  const { folder, file } = await song();
  const urls = [];
  let clock = 1_000;
  const fetchImpl = async (url) => {
    urls.push(url);
    if (url.includes("/api/get")) return answer({}, 404);
    return answer([{ duration: 300, syncedLyrics: LRC }, { duration: 176, artistName: "Singer", trackName: "Espresso", syncedLyrics: LRC }, { duration: 175, plainLyrics: "x", syncedLyrics: null }]);
  };
  try {
    assert.equal((await lookupLyrics(file, { fetchImpl, base: "http://stub", now: () => clock }))?.title, "Espresso");
    assert.equal(urls.length, 2, "get, then search");
    const missing = await song();
    const none = async () => answer([]);
    assert.equal(await lookupLyrics(missing.file, { fetchImpl: none, base: "http://stub", now: () => clock }), null);
    assert.equal(await lookupLyrics(missing.file, { fetchImpl: async () => assert.fail("asked twice"), base: "http://stub", now: () => clock + 1000 }), null, "a miss is remembered");
    assert.equal(await lookupLyrics(missing.file, { fetchImpl: async () => answer({ syncedLyrics: LRC }), base: "http://stub", now: () => clock + 8 * 24 * 3600_000 }) !== null, true, "and asked again after a week");
    await rm(missing.folder, { recursive: true, force: true });
    const offline = await song();
    assert.equal(await lookupLyrics(offline.file, { fetchImpl: async () => { throw new Error("offline"); }, base: "http://stub" }), null);
    await assert.rejects(readFile(lyricsSidecar(offline.file), "utf8"), "an offline try is not kept");
    await rm(offline.folder, { recursive: true, force: true });
    const sfx = await song({ id: "sfx:1", title: "Zap", creator: "Pack" });
    assert.equal(await lookupLyrics(sfx.file, { fetchImpl: async () => assert.fail("not a song"), base: "http://stub" }), null);
    await rm(sfx.folder, { recursive: true, force: true });
  } finally { await rm(folder, { recursive: true, force: true }); }
});
