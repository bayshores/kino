/**
 * Whether a kino window may show `url`: pages from the local editor server (`origin`)
 * and about:blank, which the export flow opens before it knows the export page address.
 * API routes (`/api` and `/api/...`) are refused so render downloads or 404 JSON responses
 * can never spawn a blank Electron window or replace the editor. Everything else is refused
 * too, including file:// addresses from dropped files.
 */
export function isEditorUrl(url, origin) {
  if (url === "about:blank") return true;
  if (!origin || typeof url !== "string") return false;
  try {
    const parsed = new URL(url);
    if (parsed.origin !== origin) return false;
    const pathname = parsed.pathname.replace(/^\/+/, "/").toLowerCase();
    if (pathname === "/api" || pathname.startsWith("/api/")) return false;
    return true;
  } catch {
    return false;
  }
}

// During a restart the old port can be claimed by another local process. Keep
// renderer requests (including media and uploads) away from it until the app has
// authenticated its new service. Non-loopback traffic keeps the existing CSP policy.
export function serviceRequestAllowed(value, readyOrigin) {
  try {
    const url = new URL(value);
    if (!["http:", "https:", "ws:", "wss:"].includes(url.protocol) ||
        !["127.0.0.1", "localhost", "[::1]"].includes(url.hostname)) return true;
    if (url.protocol === "ws:") url.protocol = "http:";
    if (url.protocol === "wss:") url.protocol = "https:";
    return url.origin === readyOrigin;
  } catch { return false; }
}
