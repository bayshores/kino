import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import { AUTO_CHECK_KEY, formatUpdateError, installUpdater } from "./updater.mjs";

function makeHarness({ isPackaged = true, disabled = false, storedAutoCheck = null, beforeInstall = async () => true, startupDelayMs = -1 } = {}) {
  const syncHandlers = new Map();
  const invokeHandlers = new Map();
  const ipcMain = {
    on(channel, fn) { syncHandlers.set(channel, fn); },
    handle(channel, fn) { invokeHandlers.set(channel, fn); },
  };
  const sent = [];
  const win = {
    isDestroyed: () => false,
    webContents: { send: (channel, payload) => sent.push({ channel, payload }) },
  };
  const store = new Map(storedAutoCheck !== null ? [[AUTO_CHECK_KEY, storedAutoCheck]] : []);
  const settings = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, value),
  };

  class FakeAutoUpdater extends EventEmitter {
    constructor() {
      super();
      this.autoDownload = true;
      this.autoInstallOnAppQuit = false;
      this.allowPrerelease = true;
      this.checks = 0;
      this.downloads = 0;
      this.installs = [];
    }
    async checkForUpdates() { this.checks += 1; }
    async downloadUpdate() { this.downloads += 1; }
    quitAndInstall(isSilent, isForceRunAfter) { this.installs.push({ isSilent, isForceRunAfter }); }
  }
  const fake = new FakeAutoUpdater();
  const dialogs = [];
  const dialog = {
    nextResponse: 0,
    async showMessageBox(_parent, options) {
      const box = options ?? _parent;
      dialogs.push(box);
      return { response: dialog.nextResponse };
    },
  };

  const controller = installUpdater({
    ipcMain,
    trustedSender: (event) => event?.trusted === true,
    windows: new Set([win]),
    settings,
    dialog,
    isPackaged,
    disabled,
    currentVersion: "0.1.1",
    beforeInstall,
    loadUpdater: async () => fake,
    startupDelayMs,
  });

  return { controller, fake, sent, store, dialogs, dialog, syncHandlers, invokeHandlers };
}

test("formatUpdateError converts raw network, 404, and signature failures into plain English", () => {
  assert.match(formatUpdateError(new Error("net::ERR_INTERNET_DISCONNECTED")), /internet connection/i);
  assert.match(formatUpdateError(new Error("HttpError: 404 Cannot find latest-mac.yml")), /No macOS update feed/i);
  assert.match(formatUpdateError(new Error("Code signature at URL did not pass validation")), /verification/i);
  assert.equal(formatUpdateError(new Error("Custom error\nsecond line")), "Custom error");
});

test("unpackaged (source) and disabled sessions report honest offline state and never call electron-updater", async () => {
  const dev = makeHarness({ isPackaged: false });
  assert.equal(dev.controller.state().status, "dev");
  assert.equal(dev.controller.state().canCheck, false);
  const devReply = await dev.controller.checkForUpdates();
  assert.equal(devReply.ok, false);
  assert.equal(dev.fake.checks, 0);

  const off = makeHarness({ isPackaged: true, disabled: true });
  assert.equal(off.controller.state().status, "disabled");
  assert.equal(off.controller.state().canCheck, false);
  const offReply = await off.controller.checkForUpdates();
  assert.equal(offReply.ok, false);
  assert.equal(off.fake.checks, 0);
});

test("packaged updater walks check -> available -> download progress -> downloaded -> beforeInstall -> quitAndInstall", async () => {
  let prepared = 0;
  const h = makeHarness({
    isPackaged: true,
    beforeInstall: async () => { prepared += 1; return true; },
  });

  h.fake.checkForUpdates = async () => {
    h.fake.checks += 1;
    h.fake.emit("checking-for-update");
    h.fake.emit("update-available", { version: "0.1.2" });
  };
  h.fake.downloadUpdate = async () => {
    h.fake.downloads += 1;
    h.fake.emit("download-progress", { percent: 42.4 });
    h.fake.emit("update-downloaded", { version: "0.1.2" });
  };

  const checked = await h.controller.checkForUpdates();
  assert.equal(checked.ok, true);
  assert.equal(h.fake.autoDownload, false, "updater must never auto-download without user consent");
  assert.equal(h.fake.autoInstallOnAppQuit, true);
  assert.equal(h.controller.state().status, "available");
  assert.equal(h.controller.state().availableVersion, "0.1.2");

  const downloaded = await h.controller.downloadUpdate();
  assert.equal(downloaded.ok, true);
  assert.equal(h.controller.state().status, "downloaded");
  assert.equal(h.controller.state().percent, 100);
  assert.ok(h.sent.some((msg) => msg.payload.status === "downloading" && msg.payload.percent === 42));

  const installed = await h.controller.installUpdate();
  assert.equal(installed.ok, true);
  assert.equal(prepared, 1, "beforeInstall must run before quitAndInstall");
  assert.deepEqual(h.fake.installs, [{ isSilent: false, isForceRunAfter: true }]);
});

test("cancelling beforeInstall aborts quitAndInstall and keeps downloaded state", async () => {
  const h = makeHarness({ isPackaged: true, beforeInstall: async () => false });
  h.fake.checkForUpdates = async () => h.fake.emit("update-available", { version: "0.1.2" });
  h.fake.downloadUpdate = async () => h.fake.emit("update-downloaded", { version: "0.1.2" });

  await h.controller.checkForUpdates();
  await h.controller.downloadUpdate();
  const result = await h.controller.installUpdate();
  assert.equal(result.ok, false);
  assert.equal(result.cancelled, true);
  assert.equal(h.fake.installs.length, 0);
  assert.equal(h.controller.state().status, "downloaded");
});

test("autoCheck preference persists to desktop settings and IPC rejects untrusted senders", async () => {
  const h = makeHarness({ isPackaged: true, storedAutoCheck: "false" });
  assert.equal(h.controller.state().autoCheck, false);

  const untrusted = await h.invokeHandlers.get("kino:update-auto-check")({ trusted: false }, true);
  assert.equal(untrusted.ok, false);
  assert.equal(h.controller.state().autoCheck, false);

  const trusted = await h.invokeHandlers.get("kino:update-auto-check")({ trusted: true }, true);
  assert.equal(trusted.ok, true);
  assert.equal(h.controller.state().autoCheck, true);
  assert.equal(h.store.get(AUTO_CHECK_KEY), "true");

  const syncEvent = { trusted: false, returnValue: undefined };
  h.syncHandlers.get("kino:update-state")(syncEvent);
  assert.equal(syncEvent.returnValue, null);
});

test("menu check shows helpful dialogs for dev mode and up-to-date packaged builds", async () => {
  const dev = makeHarness({ isPackaged: false });
  await dev.controller.checkFromMenu();
  assert.equal(dev.dialogs.length, 1);
  assert.match(dev.dialogs[0].message, /installed Mac app/i);

  const prod = makeHarness({ isPackaged: true });
  prod.fake.checkForUpdates = async () => prod.fake.emit("update-not-available");
  await prod.controller.checkFromMenu();
  assert.equal(prod.dialogs.length, 1);
  assert.match(prod.dialogs[0].message, /up to date/i);
});
