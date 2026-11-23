// When the GPU process quits often enough, Chromium turns GPU drawing off for the rest of the
// app's life ("disabled_software" in app.getGPUFeatureStatus). Everything is then drawn on the
// CPU: on a 40 s trailer the page went from about 1 core to 3 to 6 cores at 2 to 4 pictures a
// second, until kino was quit. Electron cannot turn the GPU back on, so the dashboard says so in
// one chip (frontend/dashboard/gpuState.js) and its button restarts kino.
//
// Only after a GPU process quit in this session: a machine that never had GPU drawing is not told.

/**
 * On a Mac, Chromium keeps drawing on the card however often its GPU process is lost: it starts a
 * new one each time instead of turning GPU drawing off after the third loss in a row. On 2026-11-22
 * the window's GPU process lost its Metal device 3 times in the first 6 minutes after a start
 * (17:27:58, 17:31:32, 17:33:04, while checks drew heavy frames), and from then on the page drew on
 * the processor: 200% CPU with nobody playing, its renderer from 824 MB to 3.4 GB in 4 minutes,
 * "tile memory limits exceeded" many times a second, until kino was quit. Measured with Electron's
 * chrome://gpucrash, 4 losses in a row: "disabled_software" without the switch, "enabled" with it.
 * Every Mac kino runs on has Metal, so a new GPU process can always start; elsewhere the default
 * stays (a computer whose card cannot start one would start it again and again). Call before ready.
 */
export function keepGpuAfterLosses({ app, platform = process.platform }) {
  if (platform !== "darwin") return false;
  app.commandLine.appendSwitch("disable-gpu-process-crash-limit");
  return true;
}

/** True when GPU feature status `status` says pictures are drawn or put together on the CPU. */
export function gpuFellBack(status) {
  return ["gpu_compositing", "rasterization"].some((key) => String(status?.[key] ?? "").startsWith("disabled_software"));
}

/**
 * Watches the GPU process (app "child-process-gone" of type GPU, then "gpu-info-update") and tells
 * every window `kino:gpu-state` ({software}). `kino:gpu-state` answers the current state;
 * `kino:relaunch` restarts kino (app.relaunch, then the usual quit, which asks windows to save).
 */
export function installGpuFallback({ app, ipcMain, trustedSender, windows, isClosing = () => false }) {
  let crashed = false;
  let software = false;
  const check = () => {
    if (!crashed) return;
    let next = false;
    try { next = gpuFellBack(app.getGPUFeatureStatus()); } catch { next = false; }
    if (next === software) return;
    software = next;
    for (const window of windows) if (!window.isDestroyed()) window.webContents.send("kino:gpu-state", { software });
  };
  app.on("child-process-gone", (_event, details) => {
    if (details?.type !== "GPU") return;
    crashed = true;
    check();
  });
  app.on("gpu-info-update", check);
  ipcMain.on("kino:gpu-state", (event) => { event.returnValue = trustedSender(event) ? { software } : null; });
  ipcMain.handle("kino:relaunch", (event) => {
    if (!trustedSender(event) || isClosing()) return { ok: false };
    app.relaunch();
    app.quit();
    return { ok: true };
  });
  return { state: () => ({ software }) };
}
