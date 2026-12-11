// Tracks whether the document is hidden (minimized, covered, or on another space) so background
// polling, checks, mixes, and lane fetches stay quiet while nobody can see the window.
import { useEffect, useState } from "react";

/** True when `doc` is currently hidden. Safe in Node/SSR where `document` is absent. */
export function readDocumentHidden(doc = globalThis.document) {
  if (!doc) return false;
  return doc.hidden === true || doc.visibilityState === "hidden";
}

/** Subscribes to `visibilitychange` on `doc` and returns true while the window is hidden. */
export function useDocumentHidden(doc = globalThis.document) {
  const [hidden, setHidden] = useState(() => readDocumentHidden(doc));
  useEffect(() => {
    if (!doc?.addEventListener) return undefined;
    const update = () => setHidden(readDocumentHidden(doc));
    update();
    doc.addEventListener("visibilitychange", update);
    return () => doc.removeEventListener("visibilitychange", update);
  }, [doc]);
  return hidden;
}
