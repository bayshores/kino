import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { createDesktopSettings } from "./settings.mjs";

async function makeStore(t) {
  const parent = await mkdtemp(join(tmpdir(), "kino-desktop-settings-unit-"));
  t.after(() => rm(parent, { recursive: true, force: true }));
  const directory = join(parent, "settings");
  return { directory, store: createDesktopSettings(directory) };
}

test("dashboard theme and panel preference keys persist across store restarts", async (t) => {
  const { directory, store } = await makeStore(t);
  const cases = [
    ["kino-dashboard.theme", "light"],
    ["kino-dashboard.history", "closed"],
    ["kino-dashboard.timeline", "open"],
    ["kino-dashboard.outlines", JSON.stringify({ findings: true, marks: false })],
    ["kino-dashboard.sections", JSON.stringify({ session: true, seen: false })],
  ];

  for (const [key, value] of cases) {
    store.setItem(key, value);
    assert.equal(store.getItem(key), value);
  }

  const reopened = createDesktopSettings(directory);
  for (const [key, value] of cases) {
    assert.equal(reopened.getItem(key), value, `${key} must survive relaunch`);
  }

  reopened.setItem("kino-dashboard.theme", "dark");
  assert.equal(store.getItem("kino-dashboard.theme"), "dark");
  reopened.removeItem("kino-dashboard.theme");
  assert.equal(store.getItem("kino-dashboard.theme"), null);
});

test("unknown or crafted dashboard keys remain refused", async (t) => {
  const { store } = await makeStore(t);
  for (const key of [
    "kino-dashboard.",
    "kino-dashboard.unknown",
    "kino-dashboardXtheme",
    "kino-dashboard.theme.extra",
    "kino-dashboard.theme/../outside",
    "dashboard.theme",
  ]) {
    assert.throws(() => store.setItem(key, "x"), /Unsupported setting/, key);
    assert.throws(() => store.getItem(key), /Unsupported setting/, key);
    assert.throws(() => store.removeItem(key), /Unsupported setting/, key);
  }
});
