// Cross-platform Stage Theme pack discovery, validation, installation, removal, and asset serving.
//
// Security model (modeled on godspeed's plugin installer):
// - Every pack folder has a validated manifest.json (version 1) and optional loop.mp4, poster.webp, hero.svg.
// - Folder and zip installs refuse symlinks, "..", leading "/", Windows drive letters, backslashes,
//   Windows reserved filenames, control characters, and hidden files (leading ".").
// - Strict caps: max 30 files and 25 MB per pack; max 100 user-installed packs and 500 MB total on disk.
// - Registry lists come only from raw.githubusercontent.com (no redirects, 10 s timeout, 256 KB cap),
//   and registry zips come only from codeload.github.com/<owner>/<repo>/zip/refs/tags/<tag>.
// - Registry installs write a hidden .source.json ({ repo, tag, path? }) that packs cannot supply and
//   the asset route never serves; folder installs drop .source.json.
// - Installs stage into a sibling temp folder on the same filesystem and swap into place cleanly.
// - Read-only calls never write to disk, and parsed pack metadata is cached by file mtime and size.
import { randomUUID } from "node:crypto";
import { lstat, mkdir, open, readdir, readFile, realpath, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { pipeline } from "node:stream/promises";
import { unzipSync } from "fflate";
import { DOCK_LAYOUTS, STAGE_ID_PATTERN } from "../engine/settings.js";
import { httpError } from "./http-utils.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const DEFAULT_BUILTIN_STAGE_THEMES_DIR = path.join(REPO_ROOT, "assets", "stage-themes");

export const STAGE_THEME_MAX_FILES = 30;
export const STAGE_THEME_MAX_BYTES = 25 * 1024 * 1024;
export const STAGE_THEME_MAX_INSTALLED_BYTES = 500 * 1024 * 1024;
export const STAGE_THEME_MAX_INSTALLED_PACKS = 100;
export const STAGE_THEME_MANIFEST_MAX_BYTES = 64 * 1024;
export const STAGE_THEME_LIST_MAX_BYTES = 256 * 1024;
export const STAGE_THEME_FETCH_TIMEOUT_MS = 10_000;
export const STAGE_THEME_ZIP_TIMEOUT_MS = 30_000;
export const DEFAULT_REGISTRY_LIST_URL = "https://raw.githubusercontent.com/bayshores/kino-stage-themes/HEAD/themes.json";

export const STAGE_THEME_ALLOWED_ASSETS = Object.freeze({
  "loop.mp4": "video/mp4",
  "poster.webp": "image/webp",
  "hero.svg": "image/svg+xml",
});

const ASSET_KEYS = Object.freeze({
  video: "loop.mp4",
  poster: "poster.webp",
  hero: "hero.svg",
});

const MODES = Object.freeze(["dark", "light"]);
const ALIGNMENTS = Object.freeze(["center", "left"]);
const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;
const CONTROL_CHARS = /[\u0000-\u001f\u007f]/;
const WINDOWS_RESERVED = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])$/i;
const GITHUB_REPO_PATTERN = /^[A-Za-z0-9_.-]{1,100}\/[A-Za-z0-9_.-]{1,100}$/;
const GITHUB_TAG_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;
const SUBPATH_SEGMENT = /^[a-z0-9][a-z0-9-]{0,63}$/;
const MAX_SUBPATH_SEGMENTS = 4;
const MAX_FOLDER_DEPTH = 5;
const MAX_ARCHIVE_CENTRAL_ENTRIES = 2000;
const PACK_CACHE_LIMIT = 256;

const packCache = new Map();
const dataDirLocks = new Map();
let lastGoodRegistry = [];

function serializeDataDir(dataDir, work) {
  const key = path.resolve(dataDir);
  const previous = dataDirLocks.get(key) ?? Promise.resolve();
  const next = previous.catch(() => {}).then(work);
  const marker = next.catch(() => {});
  dataDirLocks.set(key, marker);
  marker.finally(() => {
    if (dataDirLocks.get(key) === marker) dataDirLocks.delete(key);
  });
  return next;
}

function cacheSet(key, value) {
  if (packCache.has(key)) packCache.delete(key);
  packCache.set(key, value);
  while (packCache.size > PACK_CACHE_LIMIT) {
    packCache.delete(packCache.keys().next().value);
  }
}

export function clearStageThemeCache() {
  packCache.clear();
  lastGoodRegistry = [];
}

function isPlainObject(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function isSafeSegment(segment) {
  if (!segment || segment === "." || segment === "..") return false;
  if (segment.startsWith(".")) return false;
  if (segment.includes("/") || segment.includes("\\") || segment.includes(":")) return false;
  if (CONTROL_CHARS.test(segment)) return false;
  if (segment.endsWith(" ") || segment.endsWith(".")) return false;
  const base = segment.split(".")[0];
  if (WINDOWS_RESERVED.test(base)) return false;
  return true;
}

function isValidSubpath(value) {
  if (typeof value !== "string" || !value || value.length > 260) return false;
  if (value.startsWith("/") || value.endsWith("/") || value.includes("\\") || value.includes(":") || CONTROL_CHARS.test(value)) {
    return false;
  }
  const segments = value.split("/");
  if (segments.length < 1 || segments.length > MAX_SUBPATH_SEGMENTS) return false;
  return segments.every((segment) => SUBPATH_SEGMENT.test(segment) && !WINDOWS_RESERVED.test(segment));
}

export function validateThemeId(id) {
  if (typeof id !== "string" || !STAGE_ID_PATTERN.test(id) || WINDOWS_RESERVED.test(id)) {
    throw httpError(400, "Stage theme id must use lowercase letters, digits, and hyphens.");
  }
  return id;
}

function validateRelativePath(rawPath, { allowHidden = false } = {}) {
  if (typeof rawPath !== "string" || !rawPath) {
    throw httpError(400, "Stage theme pack contains an empty file path.");
  }
  if (CONTROL_CHARS.test(rawPath)) {
    throw httpError(400, "Stage theme pack contains control characters in a file path.");
  }
  if (rawPath.includes("\\")) {
    throw httpError(400, "Stage theme pack paths cannot contain backslashes.");
  }
  if (rawPath.startsWith("/") || /^[A-Za-z]:/.test(rawPath) || rawPath.includes(":")) {
    throw httpError(400, "Stage theme pack paths cannot be absolute or contain drive letters.");
  }
  const segments = rawPath.split("/");
  for (const segment of segments) {
    if (!segment || segment === "." || segment === "..") {
      throw httpError(400, `Stage theme pack path "${rawPath.slice(0, 80)}" is not allowed.`);
    }
    if (!allowHidden && segment.startsWith(".")) {
      throw httpError(400, `Stage theme pack cannot include hidden file "${segment.slice(0, 60)}".`);
    }
    if (segment.endsWith(" ") || segment.endsWith(".")) {
      throw httpError(400, `Stage theme pack filename "${segment.slice(0, 60)}" is not portable across operating systems.`);
    }
    const base = segment.split(".")[0];
    if (WINDOWS_RESERVED.test(base)) {
      throw httpError(400, `Stage theme pack filename "${segment.slice(0, 60)}" is reserved on Windows.`);
    }
  }
  return segments;
}

function cleanText(value, field, { required = false, max = 120, fallback = "" } = {}) {
  if (value === undefined || value === null) {
    if (required) throw httpError(400, `Stage theme manifest is missing "${field}".`);
    return fallback;
  }
  if (typeof value !== "string" || CONTROL_CHARS.test(value)) {
    throw httpError(400, `Stage theme manifest "${field}" must be plain text on one line.`);
  }
  const trimmed = value.trim();
  if (required && !trimmed) throw httpError(400, `Stage theme manifest "${field}" cannot be empty.`);
  if (trimmed.length > max) throw httpError(400, `Stage theme manifest "${field}" is longer than ${max} characters.`);
  return trimmed;
}

function cleanAssetFilename(value, field, expectedName) {
  if (value === undefined || value === null || value === "") return null;
  if (value !== expectedName) {
    throw httpError(400, `Stage theme manifest "${field}" must be "${expectedName}" or omitted.`);
  }
  return value;
}

/** Validates a Stage Theme v1 manifest.json object and returns a normalized copy. */
export function validateStageThemeManifest(raw) {
  if (!isPlainObject(raw)) throw httpError(400, "Stage theme manifest must be a JSON object.");
  if (raw.version !== 1) throw httpError(400, "Stage theme manifest version must be 1.");
  const id = validateThemeId(raw.id);
  const name = cleanText(raw.name, "name", { required: true, max: 80 });
  const tagline = cleanText(raw.tagline, "tagline", { required: true, max: 120 });
  const placeholder = cleanText(raw.placeholder, "placeholder", { max: 160, fallback: "Describe the video you want to make..." });
  const cta = cleanText(raw.cta, "cta", { max: 32, fallback: "Make it" });
  const mode = raw.mode === undefined ? "dark" : raw.mode;
  if (!MODES.includes(mode)) throw httpError(400, `Stage theme manifest "mode" must be ${MODES.join(" or ")}.`);
  const dock = raw.dock === undefined ? "tahoe-glass" : raw.dock;
  if (!DOCK_LAYOUTS.includes(dock)) throw httpError(400, `Stage theme manifest "dock" must be one of ${DOCK_LAYOUTS.join(", ")}.`);
  const alignment = raw.alignment === undefined ? "center" : raw.alignment;
  if (!ALIGNMENTS.includes(alignment)) throw httpError(400, `Stage theme manifest "alignment" must be ${ALIGNMENTS.join(" or ")}.`);
  const accent = raw.accent === undefined ? "#7CA6D6" : raw.accent;
  if (typeof accent !== "string" || !HEX_COLOR.test(accent)) {
    throw httpError(400, 'Stage theme manifest "accent" must be a 6-digit hex color (such as "#6B8EAE").');
  }
  let scrim = 0.22;
  if (raw.scrim !== undefined) {
    if (typeof raw.scrim !== "number" || !Number.isFinite(raw.scrim) || raw.scrim < 0 || raw.scrim > 0.7) {
      throw httpError(400, 'Stage theme manifest "scrim" must be a number from 0 to 0.7.');
    }
    scrim = Math.round(raw.scrim * 1000) / 1000;
  }
  const video = cleanAssetFilename(raw.video, "video", ASSET_KEYS.video);
  const poster = cleanAssetFilename(raw.poster, "poster", ASSET_KEYS.poster);
  const hero = cleanAssetFilename(raw.hero, "hero", ASSET_KEYS.hero);
  const author = cleanText(raw.author, "author", { max: 80, fallback: "" });
  const easterEgg = raw.easterEgg === undefined ? false : raw.easterEgg;
  if (typeof easterEgg !== "boolean") throw httpError(400, 'Stage theme manifest "easterEgg" must be true or false.');
  return {
    version: 1,
    id,
    name,
    tagline,
    placeholder,
    cta,
    mode,
    dock,
    alignment,
    accent,
    scrim,
    video,
    poster,
    hero,
    author,
    easterEgg,
  };
}

function validateSvgBytes(bytes) {
  const text = Buffer.from(bytes).toString("utf8");
  if (!/<svg[\s>]/i.test(text)) {
    throw httpError(400, "Stage theme hero.svg must be an SVG document.");
  }
  if (/<script\b/i.test(text) || /\bon[a-z]+\s*=/i.test(text) || /javascript:/i.test(text)) {
    throw httpError(400, "Stage theme hero.svg cannot contain scripts or event handlers.");
  }
}

function userThemesDir(dataDir) {
  return path.join(path.resolve(dataDir), "stage-themes");
}

async function statSafe(targetPath) {
  try {
    return await lstat(targetPath);
  } catch (error) {
    if (error.code === "ENOENT" || error.code === "ENOTDIR") return null;
    throw error;
  }
}

async function folderBytes(dirPath, depth = 0) {
  if (depth > MAX_FOLDER_DEPTH) return 0;
  const info = await statSafe(dirPath);
  if (!info || info.isSymbolicLink()) return 0;
  if (info.isFile()) return info.size;
  if (!info.isDirectory()) return 0;
  let total = 0;
  const entries = await readdir(dirPath).catch(() => []);
  for (const name of entries) {
    total += await folderBytes(path.join(dirPath, name), depth + 1);
  }
  return total;
}

async function readSourceRecord(packDir) {
  const sourcePath = path.join(packDir, ".source.json");
  const info = await statSafe(sourcePath);
  if (!info || !info.isFile() || info.isSymbolicLink() || info.size > 4096) return { sig: "none", source: null };
  return { sig: `${info.size}:${info.mtimeMs}`, path: sourcePath };
}

function parseSourceJson(text) {
  try {
    const raw = JSON.parse(text);
    if (!isPlainObject(raw)) return null;
    if (typeof raw.repo !== "string" || !GITHUB_REPO_PATTERN.test(raw.repo)) return null;
    if (typeof raw.tag !== "string" || !GITHUB_TAG_PATTERN.test(raw.tag)) return null;
    const result = { repo: raw.repo, tag: raw.tag };
    if (raw.path !== undefined) {
      if (!isValidSubpath(raw.path)) return null;
      result.path = raw.path;
    }
    return result;
  } catch {
    return null;
  }
}

function buildThemeView(manifest, { builtin, sizeBytes, source, presentFiles }) {
  const encodedId = encodeURIComponent(manifest.id);
  const hasVideo = Boolean(presentFiles.video);
  const hasPoster = Boolean(presentFiles.poster);
  const hasHero = Boolean(presentFiles.hero);
  const videoUrl = hasVideo ? `/api/stage-themes/${encodedId}/loop.mp4` : null;
  const posterUrl = hasPoster ? `/api/stage-themes/${encodedId}/poster.webp` : null;
  const heroUrl = hasHero ? `/api/stage-themes/${encodedId}/hero.svg` : null;
  return {
    id: manifest.id,
    version: manifest.version,
    name: manifest.name,
    tagline: manifest.tagline,
    placeholder: manifest.placeholder,
    cta: manifest.cta,
    mode: manifest.mode,
    dock: manifest.dock,
    alignment: manifest.alignment,
    accent: manifest.accent,
    scrim: manifest.scrim,
    author: manifest.author,
    builtin,
    easterEgg: manifest.easterEgg,
    installed: true,
    sizeBytes,
    source: builtin ? null : source,
    files: {
      video: hasVideo ? "loop.mp4" : null,
      poster: hasPoster ? "poster.webp" : null,
      hero: hasHero ? "hero.svg" : null,
    },
    urls: {
      video: videoUrl,
      poster: posterUrl,
      hero: heroUrl,
    },
    videoUrl,
    posterUrl,
    heroUrl,
  };
}

async function readPackSummary(packDir, expectedFolderId, { builtin }) {
  const manifestPath = path.join(packDir, "manifest.json");
  const manifestInfo = await statSafe(manifestPath);
  if (!manifestInfo || !manifestInfo.isFile() || manifestInfo.isSymbolicLink() || manifestInfo.size > STAGE_THEME_MANIFEST_MAX_BYTES) {
    return null;
  }
  const assetStats = {};
  let assetBytes = 0;
  for (const [key, filename] of Object.entries(ASSET_KEYS)) {
    const info = await statSafe(path.join(packDir, filename));
    if (info && info.isFile() && !info.isSymbolicLink()) {
      assetStats[key] = `${info.size}:${info.mtimeMs}`;
      assetBytes += info.size;
    } else {
      assetStats[key] = "none";
    }
  }
  const sourceMeta = builtin ? { sig: "none" } : await readSourceRecord(packDir);
  const cacheKey = `${builtin ? "b" : "u"}:${packDir}`;
  const signature = `${manifestInfo.size}:${manifestInfo.mtimeMs}|${sourceMeta.sig}|${assetStats.video}|${assetStats.poster}|${assetStats.hero}`;
  const cached = packCache.get(cacheKey);
  if (cached && cached.signature === signature) {
    return structuredClone(cached.view);
  }
  let rawManifest;
  try {
    rawManifest = JSON.parse(await readFile(manifestPath, "utf8"));
  } catch {
    return null;
  }
  let manifest;
  try {
    manifest = validateStageThemeManifest(rawManifest);
  } catch {
    return null;
  }
  if (manifest.id !== expectedFolderId) return null;
  const source = !builtin && sourceMeta.path
    ? parseSourceJson(await readFile(sourceMeta.path, "utf8").catch(() => ""))
    : null;
  const presentFiles = {
    video: assetStats.video !== "none",
    poster: assetStats.poster !== "none",
    hero: assetStats.hero !== "none",
  };
  const view = buildThemeView(manifest, {
    builtin,
    sizeBytes: manifestInfo.size + assetBytes,
    source,
    presentFiles,
  });
  cacheSet(cacheKey, { signature, view });
  return structuredClone(view);
}

async function scanThemesDir(rootDir, { builtin }) {
  const dirInfo = await statSafe(rootDir);
  if (!dirInfo || !dirInfo.isDirectory() || dirInfo.isSymbolicLink()) return [];
  const entries = await readdir(rootDir, { withFileTypes: true }).catch(() => []);
  const results = [];
  for (const entry of entries) {
    if (entry.name.startsWith(".") || !STAGE_ID_PATTERN.test(entry.name) || WINDOWS_RESERVED.test(entry.name)) continue;
    const packDir = path.join(rootDir, entry.name);
    const info = await statSafe(packDir);
    if (!info || !info.isDirectory() || info.isSymbolicLink()) continue;
    const summary = await readPackSummary(packDir, entry.name, { builtin });
    if (summary) results.push(summary);
  }
  results.sort((a, b) => a.id.localeCompare(b.id));
  return results;
}

/** Discovers built-in and user-installed Stage Themes. Read-only: never writes or creates folders. */
export async function listStageThemes(dataDir, options = {}) {
  const builtinDir = options.builtinDir ?? DEFAULT_BUILTIN_STAGE_THEMES_DIR;
  const [builtin, installed] = await Promise.all([
    scanThemesDir(builtinDir, { builtin: true }),
    dataDir ? scanThemesDir(userThemesDir(dataDir), { builtin: false }) : Promise.resolve([]),
  ]);
  const byId = new Map();
  for (const theme of builtin) byId.set(theme.id, theme);
  for (const theme of installed) {
    if (!byId.has(theme.id)) byId.set(theme.id, theme);
  }
  return [...byId.values()];
}

async function isBuiltinThemeId(id, builtinDir = DEFAULT_BUILTIN_STAGE_THEMES_DIR) {
  const packDir = path.join(builtinDir, id);
  const info = await statSafe(packDir);
  if (!info || !info.isDirectory() || info.isSymbolicLink()) return false;
  const manifestInfo = await statSafe(path.join(packDir, "manifest.json"));
  return Boolean(manifestInfo && manifestInfo.isFile() && !manifestInfo.isSymbolicLink());
}

async function assertDiskBudget(dataDir, replacingId, newBytes) {
  const rootDir = userThemesDir(dataDir);
  const info = await statSafe(rootDir);
  if (!info || !info.isDirectory()) return;
  const entries = await readdir(rootDir).catch(() => []);
  let count = 0;
  let bytes = 0;
  for (const name of entries) {
    if (name.startsWith(".") || name === replacingId || !STAGE_ID_PATTERN.test(name)) continue;
    const packDir = path.join(rootDir, name);
    const entryInfo = await statSafe(packDir);
    if (!entryInfo || !entryInfo.isDirectory() || entryInfo.isSymbolicLink()) continue;
    count += 1;
    bytes += await folderBytes(packDir);
  }
  if (count + 1 > STAGE_THEME_MAX_INSTALLED_PACKS) {
    throw httpError(400, `At most ${STAGE_THEME_MAX_INSTALLED_PACKS} custom stage theme packs can be installed.`);
  }
  if (bytes + newBytes > STAGE_THEME_MAX_INSTALLED_BYTES) {
    throw httpError(400, `Installing this pack would exceed the ${Math.round(STAGE_THEME_MAX_INSTALLED_BYTES / (1024 * 1024))} MB custom stage theme limit.`);
  }
}

async function stageAndSwapPack(dataDir, manifest, fileEntries, { source = null, builtinDir = DEFAULT_BUILTIN_STAGE_THEMES_DIR } = {}) {
  if (await isBuiltinThemeId(manifest.id, builtinDir)) {
    throw httpError(409, `Stage theme "${manifest.id}" is a built-in theme and cannot be overwritten.`);
  }
  let totalBytes = 0;
  for (const entry of fileEntries) totalBytes += entry.bytes.length;
  if (fileEntries.length > STAGE_THEME_MAX_FILES) {
    throw httpError(400, `Stage theme pack has ${fileEntries.length} files; at most ${STAGE_THEME_MAX_FILES} are allowed.`);
  }
  if (totalBytes > STAGE_THEME_MAX_BYTES) {
    throw httpError(400, `Stage theme pack exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
  }

  // Verify declared assets exist and hero.svg is clean.
  const entryMap = new Map(fileEntries.map((entry) => [entry.relPath, entry.bytes]));
  for (const [field, filename] of Object.entries(ASSET_KEYS)) {
    if (manifest[field] && !entryMap.has(filename)) {
      throw httpError(400, `Stage theme manifest names "${filename}" for "${field}", but that file is missing.`);
    }
  }
  if (entryMap.has("hero.svg")) validateSvgBytes(entryMap.get("hero.svg"));

  return serializeDataDir(dataDir, async () => {
    await assertDiskBudget(dataDir, manifest.id, totalBytes);
    const themesRoot = userThemesDir(dataDir);
    await mkdir(themesRoot, { recursive: true, mode: 0o700 });
    const stagingDir = path.join(themesRoot, `.staging-${manifest.id}-${randomUUID()}`);
    const backupDir = path.join(themesRoot, `.backup-${manifest.id}-${randomUUID()}`);
    const targetDir = path.join(themesRoot, manifest.id);
    let movedTarget = false;
    try {
      await mkdir(stagingDir, { recursive: true, mode: 0o700 });
      for (const entry of fileEntries) {
        const dest = path.join(stagingDir, ...entry.relPath.split("/"));
        const resolvedDest = path.resolve(dest);
        if (!resolvedDest.startsWith(path.resolve(stagingDir) + path.sep)) {
          throw httpError(400, "Stage theme pack file escaped its staging folder.");
        }
        await mkdir(path.dirname(resolvedDest), { recursive: true, mode: 0o700 });
        await writeFile(resolvedDest, entry.bytes, { mode: 0o600, flag: "wx" });
      }
      if (source) {
        await writeFile(path.join(stagingDir, ".source.json"), JSON.stringify(source), { mode: 0o600, flag: "wx" });
      }
      const existing = await statSafe(targetDir);
      if (existing) {
        await rename(targetDir, backupDir);
        movedTarget = true;
      }
      await rename(stagingDir, targetDir);
      if (movedTarget) {
        await rm(backupDir, { recursive: true, force: true }).catch(() => {});
      }
    } catch (error) {
      await rm(stagingDir, { recursive: true, force: true }).catch(() => {});
      if (movedTarget) {
        const stillMissing = !(await statSafe(targetDir));
        if (stillMissing) await rename(backupDir, targetDir).catch(() => {});
      }
      throw error;
    }
    packCache.delete(`u:${targetDir}`);
    const installed = await readPackSummary(targetDir, manifest.id, { builtin: false });
    if (!installed) throw httpError(500, "Stage theme pack could not be verified after installation.");
    return installed;
  });
}

async function collectFolderFiles(rootDir) {
  if (typeof rootDir !== "string" || !rootDir.trim() || CONTROL_CHARS.test(rootDir)) {
    throw httpError(400, "Choose a valid stage theme folder path.");
  }
  if (!path.isAbsolute(rootDir)) {
    throw httpError(400, "Stage theme folder path must be an absolute path.");
  }
  const resolvedRoot = path.resolve(rootDir);
  const rootInfo = await statSafe(resolvedRoot);
  if (!rootInfo) throw httpError(404, "That stage theme folder was not found.");
  if (rootInfo.isSymbolicLink()) throw httpError(400, "Stage theme folder cannot be a symbolic link.");
  if (!rootInfo.isDirectory()) throw httpError(400, "Stage theme path must be a folder.");
  const realRoot = await realpath(resolvedRoot);
  const collected = [];
  let totalBytes = 0;

  async function walk(currentDir, relPrefix, depth) {
    if (depth > MAX_FOLDER_DEPTH) {
      throw httpError(400, "Stage theme folder is nested too deeply.");
    }
    const names = await readdir(currentDir);
    names.sort();
    for (const name of names) {
      if (name.startsWith(".")) {
        throw httpError(400, `Stage theme pack cannot include hidden file "${name.slice(0, 60)}".`);
      }
      if (!isSafeSegment(name)) {
        throw httpError(400, `Stage theme pack filename "${name.slice(0, 60)}" is not allowed.`);
      }
      const fullPath = path.join(currentDir, name);
      const info = await lstat(fullPath);
      if (info.isSymbolicLink()) {
        throw httpError(400, `Stage theme pack cannot contain symbolic links ("${name.slice(0, 60)}").`);
      }
      const relPath = relPrefix ? `${relPrefix}/${name}` : name;
      if (info.isDirectory()) {
        await walk(fullPath, relPath, depth + 1);
        continue;
      }
      if (!info.isFile()) {
        throw httpError(400, `Stage theme pack can only contain regular files and folders ("${name.slice(0, 60)}").`);
      }
      const realFile = await realpath(fullPath);
      if (!realFile.startsWith(realRoot + path.sep)) {
        throw httpError(400, "Stage theme pack file points outside the pack folder.");
      }
      if (collected.length + 1 > STAGE_THEME_MAX_FILES) {
        throw httpError(400, `Stage theme pack has more than ${STAGE_THEME_MAX_FILES} files.`);
      }
      totalBytes += info.size;
      if (totalBytes > STAGE_THEME_MAX_BYTES) {
        throw httpError(400, `Stage theme pack exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
      }
      collected.push({ relPath, fullPath, size: info.size });
    }
  }

  await walk(realRoot, "", 0);
  return collected;
}

/** Installs a Stage Theme pack from a local folder after validating every file and manifest.json. */
export async function installStageThemeFromFolder(dataDir, folderPath, options = {}) {
  const discovered = await collectFolderFiles(folderPath);
  const manifestItem = discovered.find((item) => item.relPath === "manifest.json");
  if (!manifestItem) throw httpError(400, "Stage theme folder is missing manifest.json.");
  if (manifestItem.size > STAGE_THEME_MANIFEST_MAX_BYTES) {
    throw httpError(400, "Stage theme manifest.json is too large.");
  }
  const fileEntries = [];
  let manifestRaw;
  for (const item of discovered) {
    const bytes = await readFile(item.fullPath);
    if (bytes.length > STAGE_THEME_MAX_BYTES) {
      throw httpError(400, "Stage theme file exceeds the size limit.");
    }
    if (item.relPath === "manifest.json") {
      try { manifestRaw = JSON.parse(bytes.toString("utf8")); }
      catch { throw httpError(400, "Stage theme manifest.json is not valid JSON."); }
    }
    fileEntries.push({ relPath: item.relPath, bytes });
  }
  const manifest = validateStageThemeManifest(manifestRaw);
  return stageAndSwapPack(dataDir, manifest, fileEntries, { source: null, builtinDir: options.builtinDir });
}

function inspectZipCentralDirectory(buffer) {
  const bytes = Buffer.isBuffer(buffer) ? buffer : Buffer.from(buffer);
  const size = bytes.length;
  if (size < 22) throw httpError(400, "Stage theme archive is too small to be a valid zip.");
  const minPos = Math.max(0, size - (22 + 0xffff));
  let eocd = -1;
  for (let at = size - 22; at >= minPos; at -= 1) {
    if (bytes.readUInt32LE(at) === 0x06054b50) {
      eocd = at;
      break;
    }
  }
  if (eocd < 0) throw httpError(400, "Stage theme archive is not a valid zip file.");
  const disk = bytes.readUInt16LE(eocd + 4);
  const startDisk = bytes.readUInt16LE(eocd + 6);
  const diskEntries = bytes.readUInt16LE(eocd + 8);
  const totalEntries = bytes.readUInt16LE(eocd + 10);
  const cdSize = bytes.readUInt32LE(eocd + 12);
  const cdOffset = bytes.readUInt32LE(eocd + 16);
  if (disk !== 0 || startDisk !== 0 || diskEntries !== totalEntries) {
    throw httpError(400, "Split zip archives are not supported.");
  }
  if (totalEntries === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    throw httpError(400, "Zip64 archives are not supported.");
  }
  if (totalEntries > MAX_ARCHIVE_CENTRAL_ENTRIES) {
    throw httpError(400, `Stage theme archive has too many entries (${totalEntries}).`);
  }
  if (cdOffset + cdSize > eocd) {
    throw httpError(400, "Stage theme archive directory is damaged.");
  }

  const entries = [];
  const seen = new Set();
  let pos = cdOffset;
  const cdEnd = cdOffset + cdSize;
  for (let index = 0; index < totalEntries; index += 1) {
    if (pos + 46 > cdEnd || bytes.readUInt32LE(pos) !== 0x02014b50) {
      throw httpError(400, "Stage theme archive directory is damaged.");
    }
    const madeBy = bytes.readUInt16LE(pos + 4);
    const flags = bytes.readUInt16LE(pos + 8);
    const method = bytes.readUInt16LE(pos + 10);
    const unpacked = bytes.readUInt32LE(pos + 24);
    const nameLen = bytes.readUInt16LE(pos + 28);
    const extraLen = bytes.readUInt16LE(pos + 30);
    const commentLen = bytes.readUInt16LE(pos + 32);
    const externalAttr = bytes.readUInt32LE(pos + 38);
    const localOffset = bytes.readUInt32LE(pos + 42);
    const nameBytes = bytes.subarray(pos + 46, pos + 46 + nameLen);
    pos += 46 + nameLen + extraLen + commentLen;
    if (pos > cdEnd) throw httpError(400, "Stage theme archive directory is damaged.");
    const name = nameBytes.toString("utf8");
    if (Buffer.from(name, "utf8").compare(nameBytes) !== 0 || !name) {
      throw httpError(400, "Stage theme archive contains an invalid entry name.");
    }
    if (flags & 1) throw httpError(400, "Encrypted stage theme archives are not supported.");
    if (method !== 0 && method !== 8) {
      throw httpError(400, "Stage theme archive uses an unsupported compression method.");
    }
    if (unpacked === 0xffffffff || localOffset === 0xffffffff) {
      throw httpError(400, "Zip64 entries are not supported.");
    }
    const isSymlink = (madeBy >> 8) === 3 && ((externalAttr >>> 16) & 0xf000) === 0xa000;
    const isDir = name.endsWith("/");
    if (seen.has(name)) throw httpError(400, `Stage theme archive contains duplicate entry "${name.slice(0, 60)}".`);
    seen.add(name);
    entries.push({ name, isDir, isSymlink, unpacked });
  }
  return entries;
}

function selectZipPackEntries(entries, { stripTopDir = false, subpath = null } = {}) {
  if (subpath !== null && subpath !== undefined) {
    if (!isValidSubpath(subpath)) {
      throw httpError(400, "Stage theme pack subpath must be 1 to 4 lowercase folder segments separated by '/'.");
    }
  }
  // Check raw archive safety on every entry first (traversal, backslashes, drive letters, roots).
  for (const entry of entries) {
    const trimmed = entry.isDir ? entry.name.slice(0, -1) : entry.name;
    if (!trimmed) throw httpError(400, "Stage theme archive contains an empty path.");
    validateRelativePath(trimmed, { allowHidden: Boolean(subpath) });
    if (!subpath && entry.isSymlink) {
      throw httpError(400, `Stage theme archive cannot contain symbolic links ("${entry.name.slice(0, 60)}").`);
    }
  }

  const fileEntries = entries.filter((entry) => !entry.isDir);
  if (!fileEntries.length) throw httpError(400, "Stage theme archive contains no files.");

  let prefix = "";
  const firstSegments = new Set(fileEntries.map((entry) => entry.name.split("/")[0]));
  const hasRootManifest = fileEntries.some((entry) => entry.name === "manifest.json");
  if (stripTopDir || (!hasRootManifest && firstSegments.size === 1)) {
    if (firstSegments.size !== 1) {
      throw httpError(400, "Stage theme archive must have a single top-level folder.");
    }
    const top = [...firstSegments][0];
    if (!isSafeSegment(top)) {
      throw httpError(400, "Stage theme archive top-level folder name is not allowed.");
    }
    prefix = `${top}/`;
  }
  if (subpath) {
    prefix = `${prefix}${subpath}/`;
  }

  const selected = [];
  let declaredBytes = 0;
  for (const entry of fileEntries) {
    if (prefix && !entry.name.startsWith(prefix)) continue;
    const relPath = prefix ? entry.name.slice(prefix.length) : entry.name;
    if (!relPath) continue;
    if (entry.isSymlink) {
      throw httpError(400, `Stage theme pack cannot contain symbolic links ("${relPath.slice(0, 60)}").`);
    }
    const segments = validateRelativePath(relPath, { allowHidden: false });
    if (segments.length > MAX_FOLDER_DEPTH + 1) {
      throw httpError(400, "Stage theme pack folder is nested too deeply.");
    }
    if (selected.length + 1 > STAGE_THEME_MAX_FILES) {
      throw httpError(400, `Stage theme pack has more than ${STAGE_THEME_MAX_FILES} files.`);
    }
    declaredBytes += entry.unpacked;
    if (declaredBytes > STAGE_THEME_MAX_BYTES) {
      throw httpError(400, `Stage theme pack exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
    }
    selected.push({ rawName: entry.name, relPath, declaredSize: entry.unpacked });
  }
  if (!selected.length) {
    throw httpError(400, subpath ? `Stage theme folder "${subpath}" was not found in the archive.` : "Stage theme archive contains no pack files.");
  }
  if (!selected.some((entry) => entry.relPath === "manifest.json")) {
    throw httpError(400, "Stage theme archive is missing manifest.json.");
  }
  return selected;
}

/** Installs a Stage Theme pack from a zip Buffer/Uint8Array or local .zip file path using fflate. */
export async function installStageThemeFromZip(dataDir, zipBufferOrPath, options = {}) {
  let zipBytes;
  if (typeof zipBufferOrPath === "string") {
    const info = await statSafe(zipBufferOrPath);
    if (!info || !info.isFile() || info.isSymbolicLink()) {
      throw httpError(400, "Stage theme zip path must be a regular file.");
    }
    if (info.size > STAGE_THEME_MAX_BYTES) {
      throw httpError(400, `Stage theme archive exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
    }
    zipBytes = await readFile(zipBufferOrPath);
  } else if (zipBufferOrPath instanceof Uint8Array || Buffer.isBuffer(zipBufferOrPath)) {
    if (zipBufferOrPath.byteLength > STAGE_THEME_MAX_BYTES) {
      throw httpError(400, `Stage theme archive exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
    }
    zipBytes = zipBufferOrPath;
  } else {
    throw httpError(400, "Stage theme zip input must be a file path or byte buffer.");
  }

  const centralEntries = inspectZipCentralDirectory(zipBytes);
  const selected = selectZipPackEntries(centralEntries, {
    stripTopDir: options.stripTopDir === true,
    subpath: options.subpath ?? null,
  });
  const wantedNames = new Set(selected.map((entry) => entry.rawName));
  let unpacked;
  try {
    unpacked = unzipSync(new Uint8Array(zipBytes.buffer, zipBytes.byteOffset, zipBytes.byteLength), {
      filter: (file) => wantedNames.has(file.name),
    });
  } catch {
    throw httpError(400, "Stage theme zip archive could not be extracted.");
  }

  const fileEntries = [];
  let actualTotalBytes = 0;
  let manifestRaw = null;
  for (const item of selected) {
    const rawBytes = unpacked[item.rawName];
    if (!rawBytes) throw httpError(400, `Stage theme archive could not extract "${item.relPath}".`);
    const buf = Buffer.from(rawBytes);
    actualTotalBytes += buf.length;
    if (actualTotalBytes > STAGE_THEME_MAX_BYTES) {
      throw httpError(400, `Stage theme pack exceeds the ${Math.round(STAGE_THEME_MAX_BYTES / (1024 * 1024))} MB size limit.`);
    }
    if (item.relPath === "manifest.json") {
      if (buf.length > STAGE_THEME_MANIFEST_MAX_BYTES) {
        throw httpError(400, "Stage theme manifest.json is too large.");
      }
      try { manifestRaw = JSON.parse(buf.toString("utf8")); }
      catch { throw httpError(400, "Stage theme manifest.json is not valid JSON."); }
    }
    fileEntries.push({ relPath: item.relPath, bytes: buf });
  }
  const manifest = validateStageThemeManifest(manifestRaw);
  if (options.expectedId && manifest.id !== options.expectedId) {
    throw httpError(400, `Stage theme manifest id "${manifest.id}" does not match expected pack "${options.expectedId}".`);
  }
  return stageAndSwapPack(dataDir, manifest, fileEntries, {
    source: options.source ?? null,
    builtinDir: options.builtinDir,
  });
}

async function readResponseWithCap(response, maxBytes) {
  if (response.status >= 300 && response.status < 400) {
    throw httpError(502, "Stage theme download refused an HTTP redirect.");
  }
  if (!response.ok) {
    throw httpError(502, `Stage theme request failed with status ${response.status}.`);
  }
  const declared = Number(response.headers?.get?.("content-length") ?? 0);
  if (Number.isFinite(declared) && declared > maxBytes) {
    throw httpError(413, `Stage theme download exceeds the ${maxBytes} byte limit.`);
  }
  if (!response.body || typeof response.body.getReader !== "function") {
    const buf = Buffer.from(await response.arrayBuffer());
    if (buf.length > maxBytes) throw httpError(413, `Stage theme download exceeds the ${maxBytes} byte limit.`);
    return buf;
  }
  const reader = response.body.getReader();
  const chunks = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => {});
        throw httpError(413, `Stage theme download exceeds the ${maxBytes} byte limit.`);
      }
      chunks.push(Buffer.from(value));
    }
  } finally {
    reader.releaseLock?.();
  }
  return Buffer.concat(chunks, total);
}

function sanitizeRegistryEntry(raw) {
  if (!isPlainObject(raw)) return null;
  if (typeof raw.id !== "string" || !STAGE_ID_PATTERN.test(raw.id) || WINDOWS_RESERVED.test(raw.id)) return null;
  if (typeof raw.repo !== "string" || !GITHUB_REPO_PATTERN.test(raw.repo)) return null;
  if (typeof raw.tag !== "string" || !GITHUB_TAG_PATTERN.test(raw.tag)) return null;
  if (raw.path !== undefined && !isValidSubpath(raw.path)) return null;
  const name = typeof raw.name === "string" && !CONTROL_CHARS.test(raw.name) ? raw.name.trim().slice(0, 80) : raw.id;
  const tagline = typeof raw.tagline === "string" && !CONTROL_CHARS.test(raw.tagline) ? raw.tagline.trim().slice(0, 120) : "";
  const dock = DOCK_LAYOUTS.includes(raw.dock) ? raw.dock : "tahoe-glass";
  const accent = typeof raw.accent === "string" && HEX_COLOR.test(raw.accent) ? raw.accent : "#7CA6D6";
  const sizeBytes = Number.isSafeInteger(raw.sizeBytes) && raw.sizeBytes >= 0 && raw.sizeBytes <= STAGE_THEME_MAX_BYTES ? raw.sizeBytes : null;
  return {
    id: raw.id,
    name: name || raw.id,
    tagline,
    repo: raw.repo,
    tag: raw.tag,
    ...(raw.path ? { path: raw.path } : {}),
    dock,
    accent,
    ...(sizeBytes !== null ? { sizeBytes } : {}),
  };
}

/**
 * Fetches the curated Stage Theme pack registry (no redirects, 10 s timeout, 256 KB cap).
 * On failure, returns the last valid list seen in this run (empty before the first).
 */
export async function fetchStageThemeRegistry(options = {}) {
  const listUrl = options.listUrl ?? DEFAULT_REGISTRY_LIST_URL;
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;
  const timeoutMs = options.timeoutMs ?? STAGE_THEME_FETCH_TIMEOUT_MS;
  try {
    const parsed = new URL(listUrl);
    if (!options.allowCustomUrl && (parsed.protocol !== "https:" || parsed.hostname !== "raw.githubusercontent.com")) {
      throw httpError(400, "Stage theme registry URL must use https://raw.githubusercontent.com.");
    }
    const response = await fetchImpl(listUrl, {
      method: "GET",
      redirect: "manual",
      signal: AbortSignal.timeout(timeoutMs),
    });
    const bytes = await readResponseWithCap(response, STAGE_THEME_LIST_MAX_BYTES);
    const data = JSON.parse(bytes.toString("utf8"));
    if (!isPlainObject(data) || data.version !== 1 || !Array.isArray(data.packs)) {
      return { packs: structuredClone(lastGoodRegistry), stale: true, error: "Registry format is not supported." };
    }
    const seen = new Set();
    const packs = [];
    for (const rawEntry of data.packs) {
      const clean = sanitizeRegistryEntry(rawEntry);
      if (!clean || seen.has(clean.id)) continue;
      seen.add(clean.id);
      packs.push(clean);
      if (packs.length >= 200) break;
    }
    lastGoodRegistry = packs;
    return { packs: structuredClone(packs), stale: false };
  } catch (error) {
    return { packs: structuredClone(lastGoodRegistry), stale: true, error: error.message || "Could not load stage theme registry." };
  }
}

/**
 * Installs a Stage Theme pack from a GitHub tagged release zip (codeload.github.com),
 * writing .source.json with { repo, tag, path? } on success.
 */
export async function installStageThemeFromPack(dataDir, spec, options = {}) {
  if (!isPlainObject(spec)) throw httpError(400, "Pack install expects a JSON object.");
  const id = validateThemeId(spec.id);
  let repo = spec.repo;
  let tag = spec.tag;
  let subpath = spec.path;

  if (!repo || !tag) {
    const cached = lastGoodRegistry.find((entry) => entry.id === id);
    const listed = cached ?? (await fetchStageThemeRegistry(options)).packs.find((entry) => entry.id === id);
    if (!listed) throw httpError(404, `Stage theme pack "${id}" was not found in the registry.`);
    repo = listed.repo;
    tag = listed.tag;
    subpath = listed.path;
  }

  if (typeof repo !== "string" || !GITHUB_REPO_PATTERN.test(repo)) {
    throw httpError(400, 'Pack "repo" must be "owner/name".');
  }
  if (typeof tag !== "string" || !GITHUB_TAG_PATTERN.test(tag)) {
    throw httpError(400, 'Pack "tag" must use letters, digits, dots, underscores, or hyphens.');
  }
  if (subpath !== undefined && subpath !== null && subpath !== "") {
    if (!isValidSubpath(subpath)) {
      throw httpError(400, 'Pack "path" must be 1 to 4 lowercase folder segments separated by "/".');
    }
  } else {
    subpath = null;
  }

  const [owner, repoName] = repo.split("/");
  const zipUrl = options.downloadUrl
    ?? `https://codeload.github.com/${encodeURIComponent(owner)}/${encodeURIComponent(repoName)}/zip/refs/tags/${encodeURIComponent(tag)}`;
  const parsedZip = new URL(zipUrl);
  if (!options.allowCustomUrl && (parsedZip.protocol !== "https:" || parsedZip.hostname !== "codeload.github.com")) {
    throw httpError(400, "Stage theme pack downloads must use https://codeload.github.com.");
  }

  const fetchImpl = options.fetchImpl ?? globalThis.fetch;
  const timeoutMs = options.timeoutMs ?? STAGE_THEME_ZIP_TIMEOUT_MS;
  const response = await fetchImpl(zipUrl, {
    method: "GET",
    redirect: "manual",
    signal: AbortSignal.timeout(timeoutMs),
  });
  const zipBytes = await readResponseWithCap(response, STAGE_THEME_MAX_BYTES);
  const source = { repo, tag, ...(subpath ? { path: subpath } : {}) };
  return installStageThemeFromZip(dataDir, zipBytes, {
    stripTopDir: true,
    subpath,
    expectedId: id,
    source,
    builtinDir: options.builtinDir,
  });
}

/** Uninstalls a user-installed Stage Theme pack. Refuses deleting built-in packs. */
export async function uninstallStageTheme(dataDir, id, options = {}) {
  const safeId = validateThemeId(id);
  const builtinDir = options.builtinDir ?? DEFAULT_BUILTIN_STAGE_THEMES_DIR;
  if (await isBuiltinThemeId(safeId, builtinDir)) {
    throw httpError(400, "Built-in stage themes cannot be uninstalled. Hide them in Appearance settings instead.");
  }
  return serializeDataDir(dataDir, async () => {
    const themesRoot = userThemesDir(dataDir);
    const targetDir = path.join(themesRoot, safeId);
    const resolvedRoot = path.resolve(themesRoot);
    const resolvedTarget = path.resolve(targetDir);
    if (!resolvedTarget.startsWith(resolvedRoot + path.sep)) {
      throw httpError(400, "Invalid stage theme path.");
    }
    const info = await statSafe(targetDir);
    if (!info) throw httpError(404, `Stage theme "${safeId}" is not installed.`);
    if (info.isSymbolicLink() || !info.isDirectory()) {
      throw httpError(400, `Stage theme "${safeId}" is not a removable pack folder.`);
    }
    await rm(targetDir, { recursive: true, force: true });
    packCache.delete(`u:${targetDir}`);
    return { removed: true, id: safeId };
  });
}

/**
 * Resolves a single allowlisted asset (loop.mp4, poster.webp, hero.svg) for a Stage Theme pack.
 * Returns { filePath, mime, builtin, size, mtimeMs, etag, cacheControl, csp } or null if missing.
 */
export async function readStageThemeAsset(dataDir, id, filename, options = {}) {
  const safeId = validateThemeId(id);
  if (typeof filename !== "string" || !Object.hasOwn(STAGE_THEME_ALLOWED_ASSETS, filename)) {
    throw httpError(404, "That stage theme asset is not available.");
  }
  const mime = STAGE_THEME_ALLOWED_ASSETS[filename];
  const builtinDir = options.builtinDir ?? DEFAULT_BUILTIN_STAGE_THEMES_DIR;
  const candidates = [{ dir: path.join(builtinDir, safeId), builtin: true }];
  if (dataDir) candidates.push({ dir: path.join(userThemesDir(dataDir), safeId), builtin: false });

  for (const candidate of candidates) {
    const dirInfo = await statSafe(candidate.dir);
    if (!dirInfo || !dirInfo.isDirectory() || dirInfo.isSymbolicLink()) continue;
    const targetPath = path.join(candidate.dir, filename);
    const info = await statSafe(targetPath);
    if (!info || !info.isFile() || info.isSymbolicLink()) continue;
    const realDir = await realpath(candidate.dir);
    const realTarget = await realpath(targetPath);
    if (!realTarget.startsWith(realDir + path.sep)) continue;
    const etag = `W/"${info.size}-${Math.trunc(info.mtimeMs)}"`;
    const cacheControl = candidate.builtin ? "private, max-age=3600" : "private, max-age=60, must-revalidate";
    const csp = filename === "hero.svg" ? "default-src 'none'; style-src 'unsafe-inline'; sandbox" : null;
    return {
      filePath: realTarget,
      mime,
      builtin: candidate.builtin,
      size: info.size,
      mtimeMs: info.mtimeMs,
      etag,
      cacheControl,
      csp,
    };
  }
  return null;
}

/**
 * Streams a Stage Theme asset over HTTP with Range support (200, 206, 416, 304, HEAD),
 * Cache-Control, ETag, nosniff, and sandboxed CSP for SVG.
 */
export async function sendStageThemeAsset(req, res, dataDir, id, filename, options = {}) {
  const asset = await readStageThemeAsset(dataDir, id, filename, options);
  if (!asset) throw httpError(404, "That stage theme asset was not found.");

  const baseHeaders = {
    "Content-Type": asset.mime,
    "Accept-Ranges": "bytes",
    "Cache-Control": asset.cacheControl,
    ETag: asset.etag,
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    ...(asset.csp ? { "Content-Security-Policy": asset.csp } : {}),
  };

  if (req.headers["if-none-match"] === asset.etag) {
    res.writeHead(304, baseHeaders);
    res.end();
    return true;
  }

  const handle = await open(asset.filePath, "r");
  try {
    const info = await handle.stat();
    const rangeMatch = req.headers.range?.match(/^bytes=(\d*)-(\d*)$/);
    if (rangeMatch && (rangeMatch[1] || rangeMatch[2])) {
      let start;
      let end;
      if (!rangeMatch[1]) {
        const suffix = Number(rangeMatch[2]);
        if (!Number.isFinite(suffix) || suffix <= 0) {
          res.writeHead(416, { "Content-Range": `bytes */${info.size}` });
          res.end();
          return true;
        }
        start = Math.max(0, info.size - suffix);
        end = info.size - 1;
      } else {
        start = Number(rangeMatch[1]);
        end = rangeMatch[2] ? Math.min(Number(rangeMatch[2]), info.size - 1) : info.size - 1;
      }
      if (!Number.isFinite(start) || !Number.isFinite(end) || start > end || start >= info.size) {
        res.writeHead(416, { "Content-Range": `bytes */${info.size}` });
        res.end();
        return true;
      }
      res.writeHead(206, {
        ...baseHeaders,
        "Content-Length": end - start + 1,
        "Content-Range": `bytes ${start}-${end}/${info.size}`,
      });
      if (req.method === "HEAD") res.end();
      else await pipeline(handle.createReadStream({ start, end, autoClose: false }), res);
      return true;
    }

    res.writeHead(200, { ...baseHeaders, "Content-Length": info.size });
    if (req.method === "HEAD") res.end();
    else await pipeline(handle.createReadStream({ autoClose: false }), res);
    return true;
  } finally {
    await handle.close();
  }
}
