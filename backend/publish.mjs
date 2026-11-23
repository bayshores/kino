// What in a video is someone else's, for the moment the person decides to upload it.
// Read from the credit each imported file keeps (uploader, verified, license, source), with no
// network and no decoding: classify(item) -> a kind, sourcesOf(document, media) -> the sources
// the video plays, publishLine, creditsText and optionsText say the facts. Nothing here runs
// while editing, asks, warns or refuses: a final render prints one `publish:` line and writes
// `<name>.credits.txt`, and `notes {action:"publish"}` answers when the person says they upload.
// Facts only; a label kino cannot see (a channel's real owner) is never guessed.
// Credits travel with a render: every render also writes `<name>.credits.json` (renderCreditsFile),
// importing that file stores it on the new media record as `renderCredits`, and sourcesOf lists
// those sources (marked `fromRender`) wherever the imported render plays.
import { mediaPlaybackRange } from "../engine/playback.js";
import { COMMON_PLATFORMS, PLATFORMS, platformById, platformPages, platformsNamed, unconfirmedFields } from "../engine/platforms.js";

// Kinds: own (the person's file), made (kino made it), cc0, ccby (attribution needed), song (a
// found song: a YouTube upload), studio (footage from a verified channel), fan (footage from an
// unverified channel), sfx (a short sound cut from YouTube or an edit kit), other (a license kino
// cannot sort: its text is kept).
export const THIRD_PARTY = Object.freeze(["song", "studio", "fan", "ccby", "sfx", "other"]);
export const LONG_STRETCH = 20; // seconds of official footage that count as a long stretch
const SOUND_SECONDS = 10; // a found sound this short is an effect, not a song
const NEEDS_CREDIT = /\bby\b|attribution/i; // CC BY, BY-SA, BY-NC, "Attribution 4.0"
const FREE = /\bcc0\b|\bpdm\b|public domain|zero/i;
// Fonts kino carries, all free for video (SIL OFL).
const OPEN_FONTS = new Set(["Inter", "Montserrat", "Noto Serif", "JetBrains Mono", "DM Mono", "Bricolage Grotesque"]);

const isAudio = (item) => /^audio\//.test(String(item?.mime ?? ""));

/** One media record's kind, from its stored credit: { kind, detail? }. No credit: the person's own file. */
export function classify(item) {
  const credit = item?.credit;
  if (!credit || typeof credit !== "object") return { kind: "own" };
  const license = String(credit.license ?? "");
  if (/made by kino/i.test(license)) return { kind: "made" };
  if (credit.source === "kino edit kit") return { kind: "sfx", detail: "edit kit" };
  if (credit.source === "youtube") {
    if (isAudio(item)) {
      if (Number(item.duration) > 0 && Number(item.duration) <= SOUND_SECONDS) return { kind: "sfx", detail: "YouTube" };
      return { kind: "song", detail: credit.topic ? "label's Topic channel" : credit.verified ? "verified channel" : "YouTube upload" };
    }
    return credit.verified ? { kind: "studio", detail: "verified channel" } : { kind: "fan", detail: "YouTube upload" };
  }
  if (FREE.test(license)) return { kind: "cc0" };
  if (NEEDS_CREDIT.test(license)) return { kind: "ccby", ...(/\bnc\b|non-?commercial/i.test(license) ? { detail: "non-commercial" } : {}) };
  if (credit.source === "kino library") return { kind: /^sfx:/.test(String(credit.id)) ? "cc0" : "other" };
  return { kind: "other" };
}

/**
 * The sources the document plays, each once: [{kind, detail, title, creator, license, licenseUrl,
 * page, seconds, audio, verified}], and the open fonts its text uses. `media` is the library's list.
 */
export function sourcesOf(document, media = [], { sceneIds, range } = {}) {
  const byUse = new Map();
  const fonts = new Set();
  for (const scene of document?.scenes ?? []) {
    // A render of some scenes, or of a stretch of one (draft from/to), plays only those.
    if (sceneIds && !sceneIds.includes(scene.id)) continue;
    for (const layer of scene.layers ?? []) {
      if (layer.type === "text" && OPEN_FONTS.has(layer.fontFamily)) fonts.add(layer.fontFamily);
      if (!["audio", "video", "image"].includes(layer.type) || !layer.src) continue;
      if (range && layer.type !== "image") {
        const plays = mediaPlaybackRange(layer, Number(scene.duration) || 0);
        if (!plays || plays.end <= range.from || plays.start >= range.to) continue;
      }
      const entry = byUse.get(layer.src) ?? { seconds: 0 };
      const length = Number(layer.mediaDuration) > 0 ? Number(layer.mediaDuration) : Number(scene.duration) || 0;
      entry.seconds += length;
      byUse.set(layer.src, entry);
    }
  }
  const sources = [];
  for (const item of media) {
    const use = byUse.get(item.src ?? `/api/media/${item.id}`);
    if (!use) continue;
    const src = item.src ?? `/api/media/${item.id}`;
    // A kino render imported here: the credits it carried (cleanRenderCredits), marked with the render.
    const made = item.renderCredits;
    for (const entry of made?.sources ?? []) {
      sources.push({ ...entry, seconds: Math.round(Math.min(use.seconds, entry.seconds || use.seconds) * 10) / 10, src, name: item.name ?? "",
        fromRender: [made.from?.project, made.from?.rev ? `rev ${made.from.rev}` : "", made.from?.render].filter(Boolean).join(" ") || item.name || "a kino render" });
    }
    const kind = classify(item);
    if (kind.kind === "own" || kind.kind === "made") continue;
    const credit = item.credit;
    sources.push({ kind: kind.kind, ...(kind.detail ? { detail: kind.detail } : {}), title: String(credit.title ?? item.name ?? "").trim(), creator: String(credit.creator ?? credit.channel ?? "").trim(),
      license: String(credit.license ?? ""), licenseUrl: credit.licenseUrl || "", page: credit.page || credit.url || "",
      seconds: Math.round(Math.min(use.seconds, Number(item.duration) || use.seconds) * 10) / 10, audio: isAudio(item), src, name: item.name ?? "" });
  }
  return { sources: sameSourceOnce(sources), fonts: [...fonts].sort() };
}

// One credit per title, creator, license and link: a clip used twice, or one credited by this
// project and again by the render it came in with, is listed once (its seconds add up).
function sameSourceOnce(sources) {
  const byKey = new Map();
  const once = [];
  for (const entry of sources) {
    const key = entry.title ? [entry.title, entry.creator, entry.license, entry.page || entry.licenseUrl].map((part) => String(part ?? "").trim().toLowerCase()).join("|") : null;
    const same = key ? byKey.get(key) : null;
    if (same) { same.seconds = Math.round((same.seconds + entry.seconds) * 10) / 10; continue; }
    const copy = { ...entry };
    once.push(copy);
    if (key) byKey.set(key, copy);
  }
  return once;
}

const CREDIT_TEXT = ["title", "creator", "license", "licenseUrl", "page"];
const MAX_RENDER_CREDITS = 60;

/**
 * The credits a kino render carries (its .credits.json): each source the render plays, as sourcesOf
 * lists it, without the local file names. `from` {project, rev, render} names the render.
 */
export function renderCreditsFile({ sources }, from) {
  const credits = sources.slice(0, MAX_RENDER_CREDITS).map(({ src, name, fromRender, ...entry }) => entry);
  return { kino: "render-credits", version: 1, ...from, credits };
}

/**
 * Credits typed by an agent or read from a render's .credits.json, made safe to keep on a media
 * record: known kinds, short strings, at most 60. Anything else is left out.
 */
export function cleanRenderCredits(list) {
  if (!Array.isArray(list)) return [];
  const clip = (value, size = 300) => String(value ?? "").replace(/[\u0000-\u001f]+/g, " ").trim().slice(0, size);
  const clean = [];
  for (const entry of list) {
    if (!entry || typeof entry !== "object" || !THIRD_PARTY.includes(entry.kind) || !clip(entry.title)) continue;
    const kept = { kind: entry.kind, ...(entry.detail ? { detail: clip(entry.detail, 80) } : {}) };
    for (const field of CREDIT_TEXT) kept[field] = clip(entry[field], field === "title" ? 200 : 300);
    kept.seconds = Number.isFinite(Number(entry.seconds)) ? Math.max(0, Math.round(Number(entry.seconds) * 10) / 10) : 0;
    kept.audio = entry.audio === true;
    clean.push(kept);
    if (clean.length >= MAX_RENDER_CREDITS) break;
  }
  return clean;
}

/**
 * A credit set by hand on one media item ({title, creator|author, license, licenseUrl?, url|page|source?}):
 * the record a found file keeps, so the render's credits and the publish line read it as any other.
 */
export function creditFromFields(fields, was = {}) {
  const clip = (value, size = 300) => String(value ?? "").replace(/[\u0000-\u001f]+/g, " ").trim().slice(0, size);
  const given = { ...fields };
  if (given.author !== undefined && given.creator === undefined) given.creator = given.author;
  // `source` is a link here (the stored source field names where kino found a file, so it is kept apart).
  if (given.source !== undefined && given.page === undefined && given.url === undefined && /^https?:\/\//i.test(String(given.source))) given.page = given.source;
  const credit = { ...(was && typeof was === "object" ? was : {}) };
  for (const field of ["title", "creator", "license", "licenseUrl"]) if (given[field] !== undefined) credit[field] = clip(given[field], field === "title" ? 200 : 300);
  const page = given.page ?? given.url;
  if (page !== undefined) credit.page = clip(page);
  if (given.line === undefined) {
    const title = credit.title || "this file";
    credit.line = `"${title}"${credit.creator ? ` by ${credit.creator}` : ""}${credit.license ? `, ${credit.license}` : ""}${credit.page ? ` (${credit.page})` : ""}`;
  } else credit.line = clip(given.line, 500);
  credit.source ??= "set by hand";
  return credit;
}

const count = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const total = (list) => Math.round(list.reduce((sum, entry) => sum + entry.seconds, 0));

/** The sources by kind, in words: "1 song (label's Topic channel), 2 clips from verified channels (41 s)". */
export function sourceWords({ sources }) {
  const of = (kind) => sources.filter((entry) => entry.kind === kind);
  const parts = [];
  const songs = of("song");
  if (songs.length) parts.push(`${count(songs.length, "song")} (${[...new Set(songs.map((entry) => entry.detail))].join(", ")})`);
  const studio = of("studio");
  if (studio.length) parts.push(`${count(studio.length, "clip")} from verified channels (${total(studio)} s${total(studio) >= LONG_STRETCH ? ", a long stretch" : ""})`);
  const fan = of("fan");
  if (fan.length) parts.push(`${count(fan.length, "clip")} from YouTube uploads (${total(fan)} s)`);
  const ccby = of("ccby");
  if (ccby.length) parts.push(`${count(ccby.length, "CC BY item")} (credit needed)`);
  const sfx = of("sfx");
  if (sfx.length) parts.push(`${count(sfx.length, "sound effect")} cut from YouTube`);
  const other = of("other");
  if (other.length) parts.push(`${count(other.length, "item")} under another license (kept in the credits)`);
  return parts.join(", ");
}

/** The platforms to speak about: the ones the brief's plays_on names, else the 3 most common. */
export function platformsFor(playsOn) {
  const named = platformsNamed(typeof playsOn === "string" ? playsOn : [playsOn?.quote, playsOn?.text].filter(Boolean).join(" "));
  return { named: named.length > 0, list: named.length ? named : COMMON_PLATFORMS.map(platformById) };
}

/** One platform's sentence for these sources: its song text, its footage text, joined. */
export function platformWords(platform, { sources }) {
  const has = (...kinds) => sources.some((entry) => kinds.includes(entry.kind));
  const parts = [has("song") ? platform.song : "", has("studio", "fan") ? platform.footage : ""].filter(Boolean);
  return parts.length ? `${platform.name}: ${parts.join("; ")}.` : "";
}

/**
 * The one line on a final render's answer: "publish: <sources>. <platform>: <what usually happens>."
 * Empty when the video plays nothing found. Never an error, warning or gate.
 */
export function publishLine(facts, playsOn, creditsName = "") {
  const words = sourceWords(facts);
  if (!words) return "";
  const { list } = platformsFor(playsOn);
  const claimable = facts.sources.some((entry) => ["song", "studio", "fan"].includes(entry.kind));
  const platforms = claimable ? list.map((platform) => platformWords(platform, facts)).filter(Boolean) : [];
  const credit = facts.sources.some((entry) => ["ccby", "sfx", "other", "song", "studio", "fan"].includes(entry.kind)) && creditsName ? ` Credits to paste: ${creditsName}.` : "";
  return `publish: ${words}.${credit}${platforms.length ? ` ${platforms.join(" ")}` : ""} Options for a platform: notes {action:"publish", where:"<platform>"}.`;
}

const link = (entry) => entry.page || entry.licenseUrl;

/** The ready-to-paste description block: every source with the attribution it needs. */
export function creditsText({ sources, fonts }) {
  const lines = [];
  const line = (label, entry) => {
    if (entry.kind === "ccby" || entry.kind === "other") {
      return `${label}: "${entry.title}" by ${entry.creator || "unknown"}, ${entry.license || "license unknown"}${entry.licenseUrl ? ` (${entry.licenseUrl})` : ""}${entry.page ? ` ${entry.page}` : ""}`;
    }
    return `${label}: "${entry.title}" (${entry.creator || "unknown channel"})${link(entry) ? ` ${link(entry)}` : ""}`;
  };
  for (const entry of sources.filter((item) => item.kind === "song")) lines.push(line("Song", entry));
  for (const entry of sources.filter((item) => ["ccby", "other"].includes(item.kind))) lines.push(line(entry.audio ? (entry.seconds > SOUND_SECONDS ? "Music" : "Sound") : "Clip", entry));
  for (const entry of sources.filter((item) => ["studio", "fan"].includes(item.kind))) lines.push(line("Clip", entry));
  const effects = [...new Set(sources.filter((item) => item.kind === "sfx").map((item) => item.creator).filter(Boolean))];
  if (effects.length) lines.push(`Sound effects: ${effects.slice(0, 8).join(", ")}${effects.length > 8 ? ` (+${effects.length - 8} more)` : ""} (YouTube)`);
  if (fonts.length) lines.push(`Fonts: ${fonts.join(", ")} (SIL OFL)`);
  return `${lines.length ? lines.slice(0, 60).join("\n") : "No third-party sources."}\n`;
}

/** What `notes {action:"publish"}` says for one platform: its facts, then the call each swap needs. */
export function platformFacts(platform) {
  const unverified = unconfirmedFields(platform);
  const { own, secondHand } = platformPages(platform);
  return [`${platform.name} (${platform.shape === "any" ? "any shape" : platform.shape === "portrait" ? "vertical 9:16" : "16:9"}):`,
    `  music: ${platform.song}`, `  footage: ${platform.footage}`, `  its own music: ${platform.library}`, `  limits: ${platform.limits}`, `  credits go in: ${platform.credit}`,
    `  from the platform's pages: ${own.join(" ") || "none read"}${unverified.length ? ` (not confirmed there: ${unverified.join(", ")})` : ""}`,
    ...(secondHand.length ? [`  second-hand only: ${secondHand.join(" ")}`] : [])].join("\n");
}

export { PLATFORMS };
