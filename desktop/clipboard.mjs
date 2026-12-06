// Clipboard write bridge and desktop permission allowlist (frontend/dashboard/copyText.js, notify.js).
// Only the trusted main window may write plain text, and only clipboard-sanitized-write and
// notifications are allowed on the app's own local origin (clipboard read, camera, microphone,
// geolocation and foreign origins remain denied).
import { writeFileSync } from "node:fs";

export const CLIPBOARD_MAX_CHARS = 100_000;
export const ALLOWED_DESKTOP_PERMISSIONS = Object.freeze(["clipboard-sanitized-write", "notifications"]);

/** File-backed clipboard sink for isolated desktop-shell automation tests. */
export function createFileClipboard(filePath) {
  return {
    writeText(text) {
      writeFileSync(filePath, String(text), "utf8");
    },
  };
}

function sameOrigin(requestingOrigin, expectedOrigin) {
  if (!expectedOrigin || !requestingOrigin) return false;
  try {
    return new URL(requestingOrigin).origin === new URL(expectedOrigin).origin;
  } catch {
    return false;
  }
}

export function allowDesktopPermission(permission, requestingOrigin, expectedOrigin) {
  if (!ALLOWED_DESKTOP_PERMISSIONS.includes(permission)) return false;
  return sameOrigin(requestingOrigin, expectedOrigin);
}

export function allowClipboardPermission(permission, requestingOrigin, expectedOrigin) {
  if (permission !== "clipboard-sanitized-write") return false;
  return sameOrigin(requestingOrigin, expectedOrigin);
}

export function installClipboard({ ipcMain, clipboard, trustedSender, isClosing = () => false }) {
  ipcMain.handle("kino:copy-text", (event, text) => {
    if (!trustedSender(event) || isClosing()) {
      return { ok: false, error: "Clipboard write is not allowed from this window." };
    }
    if (typeof text !== "string" || text.length === 0 || text.length > CLIPBOARD_MAX_CHARS) {
      return { ok: false, error: "Clipboard text must be a non-empty string." };
    }
    clipboard.writeText(text);
    return { ok: true };
  });
}
