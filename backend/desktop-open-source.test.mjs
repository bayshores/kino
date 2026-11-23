// "o open the source" (desktop/open-source.mjs): only a trusted window may ask, and only a
// YouTube https page is handed to the default browser. Also the settings rows that open an
// install link or the Claude Desktop extension (desktop/agent-connect.mjs). And the chip that
// says GPU drawing was turned off after the GPU process quit (desktop/gpu-fallback.mjs). And the
// automation gate and a render's "show in Finder" (desktop/outside.mjs).
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { claudeDesktopBundle, openAgentLink } from "../desktop/agent-connect.mjs";
import { installOpenSource, openSource } from "../desktop/open-source.mjs";
import { gpuFellBack, installGpuFallback, keepGpuAfterLosses } from "../desktop/gpu-fallback.mjs";
import { outsideShell, revealRender, underAutomation } from "../desktop/outside.mjs";
import { cursorInstallLink, vscodeInstallLink } from "../engine/agentLinks.js";

function fakeShell() {
  const opened = [];
  return { opened, openExternal: async (url) => { opened.push(url); } };
}

test("a YouTube page opens in the default browser; other links and untrusted senders are refused", async () => {
  const shell = fakeShell();
  assert.deepEqual(await openSource({ shell, trusted: true, url: "https://www.youtube.com/watch?v=tgEWNHVbk3U" }), { ok: true });
  assert.deepEqual(await openSource({ shell, trusted: true, url: "https://youtu.be/tgEWNHVbk3U" }), { ok: true });
  for (const url of ["http://www.youtube.com/watch?v=x", "https://evil.example/watch", "file:///etc/passwd", "javascript:alert(1)", "https://youtube.com.evil.example/", 42]) {
    assert.equal((await openSource({ shell, trusted: true, url })).ok, false, String(url));
  }
  assert.deepEqual(await openSource({ shell, trusted: false, url: "https://www.youtube.com/watch?v=tgEWNHVbk3U" }), { ok: false, error: "This request is not allowed." });
  assert.deepEqual(shell.opened, ["https://www.youtube.com/watch?v=tgEWNHVbk3U", "https://youtu.be/tgEWNHVbk3U"]);
});

test("settings opens only Cursor's and VS Code's install links, and Claude Desktop's extension when it is built", async () => {
  const shell = { ...fakeShell(), shown: [], openPath: async (file) => { shell.opened.push(file); return shell.fail ? "no app" : ""; }, showItemInFolder: (file) => shell.shown.push(file) };
  const cursor = cursorInstallLink({ mcpServers: { kino: { command: "/Applications/kino.app/Contents/MacOS/kino" } } });
  const vscode = vscodeInstallLink({ mcpServers: { kino: { command: "/Applications/kino.app/Contents/MacOS/kino" } } });
  assert.deepEqual(await openAgentLink({ shell, trusted: true, url: cursor }), { ok: true });
  assert.deepEqual(await openAgentLink({ shell, trusted: true, url: vscode }), { ok: true });
  for (const url of ["https://evil.example/", "file:///etc/passwd", "cursor://other.handler/mcp/install?x=1", "vscode:extension/install?x=1", 42])
    assert.equal((await openAgentLink({ shell, trusted: true, url })).ok, false, String(url));
  assert.equal((await openAgentLink({ shell, trusted: false, url: cursor })).ok, false);
  assert.deepEqual(shell.opened, [cursor, vscode]);

  const directory = await mkdtemp(path.join(tmpdir(), "kino-claude-desktop-"));
  try {
    const bundle = path.join(directory, "kino.mcpb");
    assert.deepEqual(await claudeDesktopBundle({ shell, trusted: true, action: "status", bundle }), { ok: true, built: false });
    assert.equal((await claudeDesktopBundle({ shell, trusted: true, action: "open", bundle })).ok, false);
    await writeFile(bundle, "zip");
    assert.deepEqual(await claudeDesktopBundle({ shell, trusted: true, action: "status", bundle }), { ok: true, built: true });
    assert.deepEqual(await claudeDesktopBundle({ shell, trusted: true, action: "open", bundle }), { ok: true, built: true });
    shell.fail = true;
    assert.deepEqual(await claudeDesktopBundle({ shell, trusted: true, action: "open", bundle }), { ok: true, built: true, revealed: true });
    assert.deepEqual(shell.shown, [bundle]);
    assert.equal((await claudeDesktopBundle({ shell, trusted: false, action: "open", bundle })).ok, false);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test("the IPC handler checks the sender", async () => {
  const handlers = new Map();
  const shell = fakeShell();
  installOpenSource({ ipcMain: { handle: (name, handler) => handlers.set(name, handler) }, shell, trustedSender: (event) => event.trusted });
  const handler = handlers.get("kino:open-source");
  assert.equal((await handler({ trusted: false }, "https://www.youtube.com/watch?v=tgEWNHVbk3U")).ok, false);
  assert.equal((await handler({ trusted: true }, "https://www.youtube.com/watch?v=tgEWNHVbk3U")).ok, true);
  assert.equal(shell.opened.length, 1);
});

test("under automation (Playwright's debugging port, a temporary profile) nothing opens outside: no browser, no Finder", async () => {
  assert.equal(underAutomation({ argv: ["/electron", "/kino"], env: {} }), false);
  assert.equal(underAutomation({ hasSwitch: (name) => name === "remote-debugging-port" }), true);
  assert.equal(underAutomation({ argv: ["/electron", "/kino", "--user-data-dir=/tmp/kino-profile"] }), true);
  assert.equal(underAutomation({ env: { KINO_NO_OUTSIDE: "1" } }), true);
  assert.equal(underAutomation({ argv: ["--user-data-dir=/tmp/x"], env: { KINO_NO_OUTSIDE: "0" } }), false);
  const shell = { ...fakeShell(), shown: [], showItemInFolder: (file) => shell.shown.push(file) };
  const blocked = outsideShell(shell, true);
  assert.equal((await openSource({ shell: blocked, trusted: true, url: "https://www.youtube.com/watch?v=tgEWNHVbk3U" })).ok, false);
  const where = async (id) => (id === "R3" ? "/renders/walk-r4-draft-R3.mp4" : null);
  assert.equal((await revealRender({ shell: blocked, trusted: true, id: "R3", where, exists: () => true })).ok, false);
  assert.deepEqual([shell.opened, shell.shown], [[], []]);
  // Not automated: a finished render is shown in Finder by its id; a bad id, a gone file or an untrusted window are refused.
  const open = outsideShell(shell, false);
  assert.deepEqual(await revealRender({ shell: open, trusted: true, id: "R3", where, exists: () => true }), { ok: true });
  assert.equal((await revealRender({ shell: open, trusted: true, id: "../etc", where, exists: () => true })).ok, false);
  assert.equal((await revealRender({ shell: open, trusted: true, id: "R4", where, exists: () => true })).ok, false);
  assert.equal((await revealRender({ shell: open, trusted: false, id: "R3", where, exists: () => true })).ok, false);
  assert.deepEqual(shell.shown, ["/renders/walk-r4-draft-R3.mp4"]);
});

test("after the GPU process quits and Chromium draws on the CPU, every window is told once, and a trusted window can restart kino", async () => {
  assert.equal(gpuFellBack({ gpu_compositing: "enabled", rasterization: "enabled" }), false);
  assert.equal(gpuFellBack({ gpu_compositing: "disabled_software", rasterization: "disabled_software" }), true);
  const events = new Map(), handlers = new Map(), sync = new Map();
  let status = { gpu_compositing: "disabled_software", rasterization: "disabled_software" };
  const calls = [];
  const app = { on: (name, listener) => events.set(name, listener), getGPUFeatureStatus: () => status,
    relaunch: () => calls.push("relaunch"), quit: () => calls.push("quit") };
  const sent = [];
  const windows = new Set([{ isDestroyed: () => false, webContents: { send: (channel, value) => sent.push([channel, value]) } }]);
  installGpuFallback({ app, windows, trustedSender: (event) => event.trusted,
    ipcMain: { on: (name, listener) => sync.set(name, listener), handle: (name, handler) => handlers.set(name, handler) } });
  // Software from the start (no GPU on this machine) says nothing; a GPU process that quit does.
  events.get("gpu-info-update")();
  assert.deepEqual(sent, []);
  events.get("child-process-gone")({}, { type: "Utility", reason: "crashed" });
  assert.deepEqual(sent, []);
  events.get("child-process-gone")({}, { type: "GPU", reason: "abnormal-exit", exitCode: 8704 });
  events.get("gpu-info-update")();
  assert.deepEqual(sent, [["kino:gpu-state", { software: true }]]);
  const asked = { trusted: true };
  sync.get("kino:gpu-state")(asked);
  assert.deepEqual(asked.returnValue, { software: true });
  assert.deepEqual(await handlers.get("kino:relaunch")({ trusted: false }), { ok: false });
  assert.deepEqual(calls, []);
  assert.deepEqual(await handlers.get("kino:relaunch")({ trusted: true }), { ok: true });
  assert.deepEqual(calls, ["relaunch", "quit"]);
  status = { gpu_compositing: "enabled", rasterization: "enabled" };
  events.get("gpu-info-update")();
  assert.deepEqual(sent.at(-1), ["kino:gpu-state", { software: false }]);
});

test("on a Mac the window keeps drawing on the card however often its GPU process is lost; elsewhere Chromium's limit stays", () => {
  const switches = [];
  const app = { commandLine: { appendSwitch: (name) => switches.push(name) } };
  assert.equal(keepGpuAfterLosses({ app, platform: "linux" }), false);
  assert.equal(keepGpuAfterLosses({ app, platform: "win32" }), false);
  assert.deepEqual(switches, []);
  assert.equal(keepGpuAfterLosses({ app, platform: "darwin" }), true);
  assert.deepEqual(switches, ["disable-gpu-process-crash-limit"]);
});
