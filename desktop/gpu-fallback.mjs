// When the GPU process quits often enough, Chromium turns GPU drawing off for the rest of the
// app's life ("disabled_software" in app.getGPUFeatureStatus). Everything is then drawn on the
// CPU: on a 40 s trailer the page went from about 1 core to 3 to 6 cores at 2 to 4 pictures a
// second, until kino was quit. Electron cannot turn the GPU back on, so the dashboard says so in
// one chip (frontend/dashboard/gpuState.js) and its button restarts kino.
//
// Only after a GPU process quit in this session: a machine that never had GPU drawing is not told.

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
