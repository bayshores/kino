import assert from "node:assert/strict";
import test from "node:test";
import { APP_VERSION } from "../../engine/version.js";
import { defaultUpdateState, updateStatusLabel, updateStatusNote } from "./updateState.js";

test("defaultUpdateState falls back cleanly to browser state outside Electron", () => {
  const state = defaultUpdateState(null);
  assert.equal(state.status, "browser");
  assert.equal(state.currentVersion, APP_VERSION);
  assert.equal(state.canCheck, false);
});

test("updateStatusLabel and updateStatusNote cover every updater state cleanly", () => {
  assert.equal(updateStatusLabel({ status: "idle" }), "Ready to check");
  assert.equal(updateStatusLabel({ status: "checking" }), "Checking...");
  assert.equal(updateStatusLabel({ status: "up-to-date" }), "Up to date");
  assert.equal(updateStatusLabel({ status: "available", availableVersion: "0.1.2" }), "v0.1.2 available");
  assert.equal(updateStatusLabel({ status: "downloading", percent: 55 }), "Downloading 55%");
  assert.equal(updateStatusLabel({ status: "downloaded", availableVersion: "0.1.2" }), "v0.1.2 ready to install");
  assert.equal(updateStatusLabel({ status: "error" }), "Check failed");
  assert.equal(updateStatusLabel({ status: "dev" }), "Installed Mac app only");
  assert.match(updateStatusNote({ status: "dev" }), /git pull/);
  assert.match(updateStatusNote({ status: "downloaded" }), /Restart now/);
});
