// Whether the Mac app is drawing on the CPU because its GPU process quit (desktop/gpu-fallback.mjs).
// Then every picture costs several cores until kino restarts, so the stage shows one chip with a
// restart button (panes.jsx). Outside the Mac app this is always false.
import { useEffect, useState } from "react";

/** {software, restart}: `software` true once GPU drawing was turned off; `restart` relaunches kino. */
export function useGpuFallback(desktop = globalThis.kinoDesktop) {
  const [software, setSoftware] = useState(false);
  useEffect(() => {
    let stop;
    try { stop = desktop?.onGpuState?.((state) => setSoftware(state?.software === true)); } catch { /* No Mac app: nothing to say. */ }
    return () => { if (typeof stop === "function") stop(); };
  }, [desktop]);
  return { software, restart: () => desktop?.relaunch?.() };
}
