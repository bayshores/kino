// What leaves the app goes through the system's shell: a reference's YouTube page
// (open-source.mjs), an install link (agent-connect.mjs), a finished render shown in Finder
// (revealRender here) and the bundled files folder. Under automation (Playwright, a recorder's
// hidden window on a temporary profile, KINO_NO_OUTSIDE=1) nothing opens outside: a test or a
// recording must never open the person's default browser or Finder.

const AUTOMATION_SWITCHES = ["remote-debugging-port", "remote-debugging-pipe", "user-data-dir"];

/** True when kino runs under automation. `hasSwitch` is app.commandLine.hasSwitch. */
export function underAutomation({ argv = [], env = {}, hasSwitch = () => false } = {}) {
  if (env.KINO_NO_OUTSIDE === "1") return true;
  if (env.KINO_NO_OUTSIDE === "0") return false;
  return AUTOMATION_SWITCHES.some((name) => hasSwitch(name) || argv.some((arg) => arg === `--${name}` || String(arg).startsWith(`--${name}=`)));
}

const REFUSED = "kino runs under automation, so nothing opens outside the app.";

/** `shell` as kino uses it (openExternal, openPath, showItemInFolder); under automation each one refuses. */
export function outsideShell(shell, automated) {
  if (!automated) return shell;
  return {
    openExternal: async () => { throw new Error(REFUSED); },
    openPath: async () => REFUSED,
    showItemInFolder: () => {},
    automated: true,
  };
}

/**
 * Shows finished render `id` (R3) in Finder. `where(id)` asks the local service for its file (the
 * page never holds it); `exists(file)` checks it is still there.
 */
export async function revealRender({ shell, trusted, id, where, exists }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  if (!/^R\d{1,9}$/.test(String(id))) return { ok: false, error: "That is not a render." };
  if (shell.automated) return { ok: false, error: REFUSED };
  let file = null;
  try { file = await where(id); } catch { /* answered below */ }
  if (!file || !exists(file)) return { ok: false, error: "The file is gone." };
  shell.showItemInFolder(file);
  return { ok: true };
}
