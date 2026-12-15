// The projects screen's rows (screens.jsx ProjectsScreen), as plain data so it is easy to test.

/**
 * A test fixture: the verification projects kino's own checks make ("Media verification") and
 * the seeded motion study. They fold away under "tests" so your own projects come first.
 */
export function isTestProject(project) {
  const name = String(project?.name ?? "").trim();
  return /\bverification$/i.test(name) || name === "Motion study";
}

/**
 * The projects screen's groups: mine and tests (isTestProject), each filtered by the words in
 * `filter` (name or id), with each project's index in `projects` (the dashboard's cursor).
 * { mine: [{project, index}], tests: [{project, index}] }
 */
export function projectGroups(projects, filter = "") {
  const words = filter.trim().toLowerCase();
  const rows = (projects ?? []).map((project, index) => ({ project, index }))
    .filter(({ project }) => !words || `${project.name} ${project.id}`.toLowerCase().includes(words));
  return { mine: rows.filter(({ project }) => !isTestProject(project)), tests: rows.filter(({ project }) => isTestProject(project)) };
}

/**
 * The home screen's recent videos: the person's own (not the verification ones), without the
 * open one, newest change first, `most` at the most.
 */
export function recentProjects(projects, openId = null, most = 4) {
  return projectGroups(projects).mine.map((row) => row.project).filter((project) => project.id !== openId)
    .sort((a, b) => String(b.updatedAt ?? "").localeCompare(String(a.updatedAt ?? ""))).slice(0, most);
}

/**
 * The rows of one group in the order the Projects screen shows them: videos in no folder first,
 * then each folder's videos together, folders in the order of `folders` (a folder with no video
 * here is left out). Each section is {folder: {id, name} | null, rows}, the first one the videos
 * in no folder; `rows` is every row in that same order (the cursor's order).
 */
export function folderSections(rows, folders = []) {
  const known = new Map((folders ?? []).map((folder) => [folder.id, folder]));
  const loose = rows.filter(({ project }) => !known.has(project.folderId));
  const sections = (folders ?? []).map((folder) => ({ folder, rows: rows.filter(({ project }) => project.folderId === folder.id) })).filter((section) => section.rows.length);
  const all = [{ folder: null, rows: loose }, ...sections];
  return { sections: all, rows: all.flatMap((section) => section.rows) };
}

/**
 * The scene a project's card shows: its main scene, the longest one (the first of equals), not
 * whichever scene is listed first (a short try or sketch can be). Null for no scenes.
 */
export function mainScene(scenes) {
  return (scenes ?? []).reduce((best, scene) => (!best || (Number(scene.duration) || 0) > (Number(best.duration) || 0) ? scene : best), null);
}

/** Moments of a scene a card's poster is tried at, in order: the middle first. */
export const POSTER_MOMENTS = [0.5, 0.25, 0.75, 0.1];

/**
 * Whether a picture is flat, so it makes a poor poster: `pixels` is RGBA bytes (a small copy of
 * it), and its brightest and darkest luma are less than `spread` apart (one color, a gray or black
 * frame with grain), or it is nearly black or nearly white.
 */
export function isFlat(pixels, spread = 24) {
  let low = 255; let high = 0; let total = 0; let count = 0;
  for (let at = 0; at + 3 < pixels.length; at += 4) {
    const luma = 0.2126 * pixels[at] + 0.7152 * pixels[at + 1] + 0.0722 * pixels[at + 2];
    low = Math.min(low, luma); high = Math.max(high, luma); total += luma; count += 1;
  }
  if (!count) return false;
  const mean = total / count;
  return high - low < spread || mean < 14 || mean > 241;
}
