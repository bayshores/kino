// Timed lyrics of a found song from LRCLIB (lrclib.net: free, no key). Whisper on a mixed song
// mishears and loops the words, so a song kino took from a search (credit music:<id> or yt:<id>)
// gets its sung lines from there first. Only the public artist, title and length leave this
// computer. The answer is kept beside the file (<file>.lyrics-lrclib, at most 400 lines of 200
// characters), so a song is looked up once; a song with no lyrics is asked again after a week.
import { randomUUID } from "node:crypto";
import { readFile, rename, rm, writeFile } from "node:fs/promises";
import { parseSyncedLyrics } from "../engine/lyrics.js";
import { KINO_USER_AGENT } from "./web-files.mjs";

const VERSION = 1;
const BASE = "https://lrclib.net";
const TIMEOUT_MS = 8000;
const MAX_BODY = 1_000_000; // characters of one answer
const NOT_FOUND_MS = 7 * 24 * 3600_000;
const LENGTH_SLACK = 8; // seconds a found track may differ from the file
const SONG_CREDIT = /^(music|yt):/;
const pending = new Map();

/** The lyrics sidecar of a media file. */
export const lyricsSidecar = (file) => `${file}.lyrics-lrclib`;

// "Espresso (Official Video)" is looked up as "Espresso"; "Artist - Topic" and "ArtistVEVO" as the artist.
const cleanTitle = (title) => String(title ?? "").replace(/\s*[([][^)\]]*(official|video|audio|lyric|visuali[sz]er|remaster|hd|4k)[^)\]]*[)\]]/gi, "").trim();
const cleanArtist = (name) => String(name ?? "").replace(/\s*-\s*Topic$/i, "").replace(/VEVO$/i, "").trim();

async function ask(fetchImpl, base, path, query) {
  const url = `${base}${path}?${new URLSearchParams(query)}`;
  const response = await fetchImpl(url, { headers: { "User-Agent": KINO_USER_AGENT }, signal: AbortSignal.timeout(TIMEOUT_MS) });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`LRCLIB answered ${response.status}`);
  const body = await response.text();
  if (body.length > MAX_BODY) return null;
  return JSON.parse(body);
}

const synced = (entry) => entry && !entry.instrumental && typeof entry.syncedLyrics === "string" && entry.syncedLyrics.includes("[");

async function find(fetchImpl, base, { artist, title, seconds }) {
  const exact = await ask(fetchImpl, base, "/api/get", { artist_name: artist, track_name: title, ...(seconds ? { duration: String(Math.round(seconds)) } : {}) });
  if (synced(exact)) return exact;
  const list = await ask(fetchImpl, base, "/api/search", { artist_name: artist, track_name: title });
  const near = (Array.isArray(list) ? list : []).filter(synced)
    .filter((entry) => !seconds || !(Number(entry.duration) > 0) || Math.abs(entry.duration - seconds) <= LENGTH_SLACK)
    .sort((a, b) => Math.abs((a.duration ?? seconds) - seconds) - Math.abs((b.duration ?? seconds) - seconds));
  return near[0] ?? null;
}

async function keep(file, record) {
  const temporary = `${lyricsSidecar(file)}.${randomUUID()}.tmp`;
  try {
    await writeFile(temporary, JSON.stringify(record), { mode: 0o600, flag: "wx" });
    await rename(temporary, lyricsSidecar(file));
  } catch { /* the answer still counts when the folder cannot be written */ }
  finally { await rm(temporary, { force: true }).catch(() => {}); }
}

async function lookup(file, { fetchImpl, base, now }) {
  let saved = null;
  try { saved = JSON.parse(await readFile(lyricsSidecar(file), "utf8")); } catch { /* not looked up yet */ }
  if (saved?.version === VERSION && Array.isArray(saved.lines) && saved.found) return saved;
  if (saved?.version === VERSION && saved.found === false && now() - (saved.at ?? 0) < NOT_FOUND_MS) return null;
  if (!fetchImpl) return null;
  let media = null;
  try { media = JSON.parse(await readFile(`${file}.json`, "utf8")); } catch { return null; }
  const credit = media?.credit;
  const artist = cleanArtist(credit?.creator);
  const title = cleanTitle(credit?.title);
  if (!SONG_CREDIT.test(credit?.id ?? "") || !artist || !title) return null;
  let entry;
  try { entry = await find(fetchImpl, base, { artist, title, seconds: Number(media.duration) || 0 }); } catch { return null; } // offline: whisper now, LRCLIB next time
  const lines = entry ? parseSyncedLyrics(entry.syncedLyrics) : [];
  if (lines.length < 2) {
    await keep(file, { version: VERSION, found: false, at: now() });
    return null;
  }
  const record = { version: VERSION, found: true, source: "lrclib", artist: entry.artistName ?? artist, title: entry.trackName ?? title, lines };
  await keep(file, record);
  return record;
}

/**
 * The timed lines of the song `file` ({source:"lrclib", artist, title, lines:[{text, start}]}, start
 * in file seconds), or null when it is not a found song, LRCLIB has no synced lyrics for it, or the
 * computer is offline. `fetchImpl` and `base` are for tests; KINO_LRCLIB=0 turns the lookup off and
 * KINO_LRCLIB_URL points it at another server.
 */
export function lookupLyrics(file, { fetchImpl = globalThis.fetch, base = process.env.KINO_LRCLIB_URL || BASE, now = Date.now } = {}) {
  // KINO_LRCLIB=0: no network (a kept answer still counts).
  const network = process.env.KINO_LRCLIB === "0" && fetchImpl === globalThis.fetch ? null : fetchImpl;
  if (!pending.has(file)) pending.set(file, lookup(file, { fetchImpl: network, base, now }).finally(() => pending.delete(file)));
  return pending.get(file);
}
