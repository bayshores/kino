// The files a running kino starts its helper processes from, pinned when the server starts.
//
// The server starts workers long after it started: Resvg render workers (render-pool.mjs), the
// Chromium raster and script workers (chromium-raster.mjs, still-raster.mjs, script-frames.mjs)
// and the DPDFNet voice runner (voice/isolate.mjs), and it builds its Swift helpers from source on
// first use (media-frames.mjs, measure/measure.mjs, recorder/recorder.mjs). Run from a checkout,
// those files can change while kino runs (a git pull, a merge), and a newer worker then refused
// every look and render: "The Chromium export worker is version 5, but this kino needs version 4."
//
// So the server copies each of those files, and every kino file they load by a relative path,
// into its own temporary folder when it starts (pinLaunchFiles), and each spawn takes its file from
// there (launchPath). The copy is about 0.35 MB (20 files and package.json, measured 2026-11-22),
// made in about 10 ms; the server removes it when it exits, and the temp sweep (temp-folders.mjs)
// removes one that a killed server left. Packages are not copied: the copy links to the
// checkout's node_modules. Modules the server itself imports on first use (import()) are not
// covered. When the packages or kino's own files changed
// and a worker still cannot start, explainStartFailure says so plainly and the dashboard shows
// "restart to update" (restartNeeded).
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { mkdir, readFile, realpath, symlink, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

const ROOT = fileURLToPath(new URL("..", import.meta.url));

/** The files a server starts a process from, or builds a helper from, relative to the checkout. */
export const LAUNCH_ENTRIES = Object.freeze([
  "backend/render-worker.mjs",
  "desktop/raster-worker.cjs",
  "desktop/script-worker.cjs",
  "backend/voice/dpdfnet-runner.mjs",
  "backend/frames/kino-frames.swift",
  "backend/measure/kino-measure.swift",
  "backend/recorder/kino-recorder.swift",
]);
// Not copied, but compared when a worker fails: the package list and what npm last installed.
const WATCHED = ["package.json", "node_modules/.package-lock.json"];
// A relative file an entry loads: import ... from, import(), require(), and a
// path.join(__dirname, "...") of string parts (a preload page, the script runtime).
const RELATIVE = /(?:\bfrom|\bimport|\brequire)\s*\(?\s*(["'])(\.{1,2}\/[^"'\n]+)\1/g;
const DIRNAME_JOIN = /path\.join\(\s*__dirname((?:\s*,\s*["'][^"'\n]+["'])+)\s*\)/g;
const CODE = /\.(?:mjs|cjs|js)$/;

let pinned = null;
let changed = false;
let restart = false;
let restartListener = null;

const digest = (bytes) => bytes === null ? null : createHash("sha256").update(bytes).digest("hex");
function readOrNull(file) {
  try { return readFileSync(file); } catch { return null; }
}

/** Finds the nearest existing node_modules directory at or above `root` (supporting git worktrees). */
export function resolveNodeModules(root = ROOT) {
  let directory = path.resolve(root);
  for (;;) {
    const candidate = path.join(directory, "node_modules");
    if (existsSync(candidate)) return candidate;
    const parent = path.dirname(directory);
    if (parent === directory) return path.join(root, "node_modules");
    directory = parent;
  }
}

/** Each entry and the kino files it loads by a relative path: Map<relative path, bytes>. */
export async function launchClosure(root = ROOT) {
  const files = new Map();
  const queue = [...LAUNCH_ENTRIES];
  while (queue.length) {
    const relative = queue.shift();
    if (files.has(relative)) continue;
    let bytes;
    try { bytes = await readFile(path.join(root, relative)); } catch { continue; } // a Swift source a slim copy left out
    files.set(relative, bytes);
    if (!CODE.test(relative)) continue;
    const text = bytes.toString("utf8");
    const folder = path.dirname(path.join(root, relative));
    const found = [...text.matchAll(RELATIVE)].map((match) => path.resolve(folder, match[2]));
    for (const match of text.matchAll(DIRNAME_JOIN)) {
      found.push(path.resolve(folder, ...[...match[1].matchAll(/["']([^"'\n]+)["']/g)].map((part) => part[1])));
    }
    for (const file of found) {
      const next = path.relative(root, file);
      if (CODE.test(next) && !next.startsWith("..") && !files.has(next)) queue.push(next);
    }
  }
  return files;
}

/**
 * Copies the launch files into a new temporary folder ("kino-launch-p<pid>-…") and spawns use it
 * from now on. `root`: the checkout (this one by default). Resolves to { folder, files, bytes }.
 */
export async function pinLaunchFiles({ root = ROOT, tempRoot } = {}) {
  if (pinned) return pinned.summary;
  const files = await launchClosure(root);
  const made = await makeTempFolder("kino-launch-", tempRoot ? { root: tempRoot } : {});
  let bytes = 0, folder;
  try {
    // Its real path (macOS's temp folder is behind the /var link): an Electron worker starts only
    // when the path it was given is its own __filename (desktop/raster-worker.cjs, at the end).
    folder = await realpath(made);
    for (const [relative, content] of files) {
      await mkdir(path.dirname(path.join(folder, relative)), { recursive: true });
      await writeFile(path.join(folder, relative), content);
      bytes += content.length;
    }
    // package.json makes engine's .js files ES modules; packages resolve through the link.
    const nodeModules = resolveNodeModules(root);
    await writeFile(path.join(folder, "package.json"), await readFile(path.join(root, "package.json")));
    await symlink(nodeModules, path.join(folder, "node_modules"), "dir");
  } catch (error) {
    await removeTempFolder(made);
    throw error;
  }
  const nodeModules = resolveNodeModules(root);
  const hashes = new Map([...files].map(([relative, content]) => [relative, digest(content)]));
  const watchedPaths = new Map([
    ["package.json", path.join(root, "package.json")],
    ["node_modules/.package-lock.json", path.join(nodeModules, ".package-lock.json")],
  ]);
  for (const [relative, filePath] of watchedPaths) hashes.set(relative, digest(readOrNull(filePath)));
  pinned = { root, made, folder, hashes, watchedPaths, summary: { folder, files: files.size, bytes } };
  return pinned.summary;
}

/** Removes the pinned copy; spawns use the checkout again (tests, and a server that stops). */
export async function unpinLaunchFiles() {
  const made = pinned?.made;
  pinned = null;
  changed = false;
  restart = false;
  await removeTempFolder(made);
}

/** Where to start `relative` (a LAUNCH_ENTRIES path) from: the pinned copy, or the checkout. */
export function launchPath(relative) {
  if (pinned?.hashes.has(relative) && !WATCHED.includes(relative)) return path.join(pinned.folder, relative);
  return path.join(pinned?.root ?? ROOT, relative);
}

/** True once a pinned file, package.json or the installed packages differ from the server's start. */
export function launchFilesChanged() {
  if (!pinned || changed) return changed;
  for (const [relative, hash] of pinned.hashes) {
    const filePath = pinned.watchedPaths?.get(relative) ?? path.join(pinned.root, relative);
    if (digest(readOrNull(filePath)) !== hash) return (changed = true);
  }
  return false;
}

/** True once a worker could not start because kino's files changed: the dashboard's restart chip. */
export function restartNeeded() {
  return restart;
}

/** `listener()` runs once, when restartNeeded turns true (index.mjs tells the dashboard). */
export function onRestartNeeded(listener) {
  restartListener = listener;
}

export function noteRestartNeeded() {
  if (restart) return;
  restart = true;
  try { restartListener?.(); } catch { /* the dashboard reads it on its next load */ }
}

/**
 * `error` stopped `what` (a worker) before it was ready. When kino's files changed since the server
 * started, the message says so plainly (and `filesChanged` is set, so no layer advice is added)
 * and the dashboard shows "restart to update". Answers `error`.
 */
export function explainStartFailure(error, what) {
  if (!(error instanceof Error) || !launchFilesChanged()) return error;
  noteRestartNeeded();
  error.message = `kino's files changed while it ran, so ${what} could not start. Restart kino to pick them up. (${error.message})`.slice(0, 500);
  error.filesChanged = true;
  return error;
}
