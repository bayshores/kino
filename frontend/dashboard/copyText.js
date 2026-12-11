// Copies plain text to the clipboard in the Electron desktop app and in browsers.
// Prefers the trusted desktop IPC bridge (which never loses user-activation after async calls),
// then falls back to navigator.clipboard and a temporary read-only textarea.
export async function copyText(text, env = globalThis) {
  const value = typeof text === "string" ? text : "";
  if (!value) return false;
  const desktopCopy = env?.window?.kinoDesktop?.copyText ?? env?.kinoDesktop?.copyText;
  if (typeof desktopCopy === "function") {
    try {
      const reply = await desktopCopy(value);
      if (reply?.ok === true) return true;
    } catch { /* Fall through to browser clipboard APIs. */ }
  }
  const writeText = env?.navigator?.clipboard?.writeText;
  if (typeof writeText === "function") {
    try {
      await writeText.call(env.navigator.clipboard, value);
      return true;
    } catch { /* Fall through to execCommand fallback. */ }
  }
  const doc = env?.document;
  if (doc?.body && typeof doc.createElement === "function" && typeof doc.execCommand === "function") {
    const previous = doc.activeElement;
    const area = doc.createElement("textarea");
    area.value = value;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-9999px";
    area.style.left = "-9999px";
    area.style.opacity = "0";
    doc.body.appendChild(area);
    try {
      area.focus({ preventScroll: true });
      area.select();
      if (typeof area.setSelectionRange === "function") area.setSelectionRange(0, value.length);
      return doc.execCommand("copy") === true;
    } catch {
      return false;
    } finally {
      area.remove();
      if (previous && typeof previous.focus === "function") previous.focus({ preventScroll: true });
    }
  }
  return false;
}
