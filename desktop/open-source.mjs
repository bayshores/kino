// "o open the source" on the inspire screen (frontend/dashboard/inspire.jsx): opens a reference or
// sound source page in the person's default browser. Only HTTPS links to trusted reference/sound
// origins (YouTube, Openverse, Freesound, Internet Archive, Wikimedia Commons) are allowed;
// everything else is refused.
import { isYouTubeUrl } from "../backend/inspire.mjs";

const ALLOWED_SOUND_SOURCE_HOSTS = new Set([
  "openverse.org",
  "www.openverse.org",
  "freesound.org",
  "www.freesound.org",
  "cdn.freesound.org",
  "archive.org",
  "www.archive.org",
  "commons.wikimedia.org",
  "upload.wikimedia.org",
]);

/** True for an HTTPS URL on a trusted reference or sound source host with no userinfo or custom port. */
export function isAllowedSourceUrl(value) {
  if (typeof value !== "string" || value.length === 0 || value.length > 4096) return false;
  let parsed;
  try { parsed = new URL(value); } catch { return false; }
  if (parsed.protocol !== "https:" || parsed.username || parsed.password || parsed.port) return false;
  if (isYouTubeUrl(parsed.href)) return true;
  return ALLOWED_SOUND_SOURCE_HOSTS.has(parsed.hostname.toLowerCase());
}

export function installOpenSource({ ipcMain, shell, trustedSender, isClosing = () => false }) {
  ipcMain.handle("kino:open-source", async (event, url) => openSource({ shell, trusted: trustedSender(event) && !isClosing(), url }));
}

/** Opens `url` with shell.openExternal when the sender is trusted and the link is an allowed source. */
export async function openSource({ shell, trusted, url }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  if (!isAllowedSourceUrl(url)) return { ok: false, error: "Only supported reference or sound source pages can be opened here." };
  try {
    await shell.openExternal(new URL(url).href, { activate: true });
    return { ok: true };
  } catch (error) {
    return { ok: false, error: `The browser could not open it: ${error.message}` };
  }
}
