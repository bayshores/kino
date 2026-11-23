// A size limit for draft renders in kino's own data folder (<data>/agent/renders/<project>/).
// Agents render many drafts while iterating; without a limit the folder only grows. When the
// drafts together pass the limit, the oldest go first (by modified time) with their side files
// (.srt, .vtt, .credits.txt, .credits.json). Never deleted: final renders, the newest draft of each
// project, a render whose job has not finished, and any file whose name is not a render's.
// Files in a person's chosen output folder are outside this folder and never listed.
import { readdir, stat, unlink } from "node:fs/promises";
import path from "node:path";

// 2 GB: about forty one-minute 1080p drafts, enough to compare many tries, far under what one
// iterating trailer project filled (1.0 GB of drafts in a single project).
export const DRAFT_LIMIT_BYTES = 2 * 1024 ** 3;

// <project>-r<rev>-<draft|final>-R<job>[-<scene number>], the names finishRender gives files.
const RENDER_NAME = /^.+-r\d+-(draft|final)-(R\d+)(?:-\d+)?$/;
const SIDE_FILE = /\.(?:srt|vtt|credits\.txt|credits\.json)$/i;

// The name of the render a file belongs to, without its extension or side-file suffix.
export function renderStem(file) {
  return path.basename(file).replace(SIDE_FILE, "").replace(/\.[a-z0-9]+$/i, "");
}

/**
 * Deletes the oldest draft renders under `root` until the drafts fit in `limit` bytes.
 * `known` maps a render's stem to the quality its job record says ("draft" or "final"); the name
 * is the fallback. `busy` holds the ids (R12) of jobs not finished. Returns {count, bytes}.
 */
export async function pruneDraftRenders({ root, limit = DRAFT_LIMIT_BYTES, known = new Map(), busy = new Set() }) {
  const groups = new Map();
  let folders;
  try { folders = await readdir(root, { withFileTypes: true }); } catch { return { count: 0, bytes: 0 }; }
  for (const folder of folders) {
    if (!folder.isDirectory()) continue;
    let names;
    try { names = await readdir(path.join(root, folder.name)); } catch { continue; }
    for (const name of names) {
      if (name.endsWith(".tmp")) continue; // being written
      const stem = renderStem(name);
      const match = RENDER_NAME.exec(stem);
      if (!match) continue;
      const file = path.join(root, folder.name, name);
      let info;
      try { info = await stat(file); } catch { continue; }
      if (!info.isFile()) continue;
      const key = path.join(folder.name, stem);
      const group = groups.get(key) ?? { folder: folder.name, id: match[2], quality: known.get(stem) ?? match[1], files: [], bytes: 0, mtime: 0 };
      group.files.push(file); group.bytes += info.size; group.mtime = Math.max(group.mtime, info.mtimeMs);
      groups.set(key, group);
    }
  }
  const drafts = [...groups.values()].filter((group) => group.quality === "draft");
  let total = drafts.reduce((sum, group) => sum + group.bytes, 0);
  if (total <= limit) return { count: 0, bytes: 0 };
  const newest = new Map();
  for (const group of drafts) if (!newest.has(group.folder) || group.mtime > newest.get(group.folder).mtime) newest.set(group.folder, group);
  let count = 0; let bytes = 0;
  for (const group of drafts.sort((a, b) => a.mtime - b.mtime)) {
    if (total <= limit) break;
    if (group === newest.get(group.folder) || busy.has(group.id)) continue;
    for (const file of group.files) await unlink(file).catch(() => {});
    total -= group.bytes; bytes += group.bytes; count += 1;
  }
  return { count, bytes };
}
