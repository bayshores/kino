// Reading what an agent app prints: the words that mean "not signed in", a command the app is
// too old to know, and a JSON answer with notice lines around it. Every adapter uses these.

const SIGNED_OUT_TEXT = /not (logged|signed) in|logged out|log ?in required|please (run )?.{0,40}log ?in|sign in to|unauthori[sz]ed|unauthenticated|authentication|invalid api key|no credentials|credentials?\b|\b401\b/i;

/** True when agent output indicates the app is signed out or missing authentication. */
export const isSignedOutText = (text) => SIGNED_OUT_TEXT.test(String(text ?? ""));

/** The app does not know the command or option it was given (an older version). */
export const UNKNOWN_COMMAND = /unknown (option|argument|command|subcommand)|unrecognized (option|argument|command|subcommand)/i;

/** A JSON object from command output that may have notice lines before or after it, or null. */
export function parseJsonObject(text) {
  const trimmed = String(text ?? "").trim();
  if (!trimmed) return null;
  try {
    const parsed = JSON.parse(trimmed);
    return parsed && typeof parsed === "object" ? parsed : null;
  } catch { /* fall through to the last JSON block */ }
  const start = trimmed.lastIndexOf("{");
  const end = trimmed.lastIndexOf("}");
  if (start >= 0 && end > start) {
    try {
      const parsed = JSON.parse(trimmed.slice(start, end + 1));
      return parsed && typeof parsed === "object" ? parsed : null;
    } catch { /* not JSON */ }
  }
  return null;
}
