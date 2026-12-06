// Clipboard write bridge for the desktop app (frontend/dashboard/copyText.js).
// Only the trusted main window may write plain text, and only clipboard-sanitized-write is allowed
// on the app's own local origin (clipboard read and foreign origins remain denied).
export const CLIPBOARD_MAX_CHARS = 100_000;

export function allowClipboardPermission(permission, requestingOrigin, expectedOrigin) {
  if (!expectedOrigin || permission !== "clipboard-sanitized-write") return false;
  try {
    return new URL(requestingOrigin).origin === new URL(expectedOrigin).origin;
  } catch {
    return false;
  }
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
