// The preload of the script worker's page (desktop/script-worker.cjs). It runs in the page's
// isolated world and passes messages between the main process and the sandboxed frames that run
// each cached script slot (engine/scriptRuntime.js). The page itself has no script, and each frame
// (an opaque origin with sandbox="allow-scripts") cannot reach this preload, its IPC channel, or
// any sibling slot's frame: it only sees postMessage answers for its own slot.
const { ipcRenderer } = require("electron");

const slots = new Map();

function slotOf(source) {
  for (const [slot, frame] of slots) {
    if (frame.contentWindow === source) return slot;
  }
  return null;
}

function removeSlot(slot) {
  const frame = slots.get(slot);
  if (!frame) return;
  slots.delete(slot);
  try {
    frame.contentWindow?.postMessage({ kino: "script", type: "unmount" }, "*");
  } catch { /* already gone */ }
  frame.remove();
}

ipcRenderer.on("kino-script:create-slot", (_event, request) => {
  const { slot, url } = request ?? {};
  if (typeof slot !== "string" || !slot || typeof url !== "string") return;
  removeSlot(slot);
  const frame = document.createElement("iframe");
  frame.setAttribute("sandbox", "allow-scripts");
  frame.src = url;
  document.body.appendChild(frame);
  slots.set(slot, frame);
});

ipcRenderer.on("kino-script:remove-slot", (_event, request) => {
  const { slot } = request ?? {};
  if (typeof slot !== "string" || !slot) return;
  removeSlot(slot);
});

ipcRenderer.on("kino-script:request", (_event, request) => {
  if (!request || typeof request.slot !== "string") return;
  const frame = slots.get(request.slot);
  if (!frame?.contentWindow) return;
  const { slot: _slot, ...payload } = request;
  let message = payload;
  const transfer = [];
  // Image and model bytes (a mount) and video frame bytes (a draw) arrive as Uint8Arrays; the frame gets each one as its own ArrayBuffer.
  for (const field of ["images", "models", "videos"]) {
    if (!message?.[field]) continue;
    const buffers = {};
    for (const [key, bytes] of Object.entries(message[field])) {
      buffers[key] = bytes ? bytes.slice().buffer : null;
      if (buffers[key]) transfer.push(buffers[key]);
    }
    message = { ...message, [field]: buffers };
  }
  frame.contentWindow.postMessage(message, "*", transfer);
});

window.addEventListener("message", (event) => {
  const slot = slotOf(event.source);
  if (slot === null) return;
  const data = event.data;
  if (!data || data.kino !== "script" || typeof data.type !== "string") return;
  if (data.type === "ready") return ipcRenderer.send("kino-script:slot-ready", slot);
  if (!Number.isSafeInteger(data.id)) return;
  if (data.type === "loaded") return ipcRenderer.send("kino-script:loaded", slot, data.id);
  if (data.type === "drew") return ipcRenderer.send("kino-script:drew", slot, data.id);
  if (data.type !== "done") return;
  // Only plain fields go on: the frame's script could have put anything in the message.
  const reply = { id: data.id, ok: data.ok === true };
  if (reply.ok) {
    reply.context = typeof data.context === "string" ? data.context.slice(0, 40) : null;
    reply.empty = data.empty === true;
    if (data.png instanceof ArrayBuffer) reply.png = new Uint8Array(data.png);
  } else {
    reply.message = String(data.message ?? "The script failed.").slice(0, 500);
    reply.phase = ["load", "setup", "draw"].includes(data.phase) ? data.phase : "draw";
    reply.time = Number.isFinite(data.time) ? data.time : 0;
    if (Number.isSafeInteger(data.line)) reply.line = data.line;
    if (Number.isSafeInteger(data.column)) reply.column = data.column;
  }
  ipcRenderer.send("kino-script:done", slot, reply);
});

function signalHostReady() {
  ipcRenderer.send("kino-script:host-ready");
}
if (document.readyState === "loading") {
  window.addEventListener("DOMContentLoaded", signalHostReady, { once: true });
} else {
  signalHostReady();
}
