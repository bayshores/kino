// The settings schema (engine/settings.js): defaults, the strict merge, the forgiving load, the
// stop rules, and absolute folders on every platform.
import test from "node:test";
import assert from "node:assert/strict";
import { AGENT_APP_KINDS } from "./agentApps.js";
import { STANDARD_FPS } from "./frameRate.js";
import {
  APPROVAL_KINDS, DEFAULT_STOP_RULES, DOCK_LAYOUTS, defaultSettings, EXPORT_FPS, FRAMES_AT_ONCE_CHOICES,
  isAbsolutePath, loadSettings, mergeSettings, SETTING_BOUNDS, STAGE_ID_PATTERN, STAGE_MODES, STAGE_MOTIONS,
  STOP_APPROVAL_KINDS, STOP_KINDS, STOP_SKIP_FIELDS, stopRules,
} from "./settings.js";

test("defaults: every approval asks, the stops skip short videos, and each call gives a fresh copy", () => {
  const settings = defaultSettings();
  assert.deepEqual(Object.keys(settings.approvals), [...Object.keys(APPROVAL_KINDS), ...Object.keys(STOP_APPROVAL_KINDS)]);
  assert.ok(Object.values(settings.approvals).every((policy) => policy === "ask"));
  assert.deepEqual(settings.limits, { finalRenderFrames: 600, importMegabytes: 200, skipBoardUnder: 8, skipRoughUnder: 15, skipColorUnder: 15, skipSoundUnder: 15 });
  assert.deepEqual(settings.sounds, { search: false });
  assert.deepEqual(settings.agents, { app: "", tools: "kino" });
  settings.limits.finalRenderFrames = 1;
  assert.equal(defaultSettings().limits.finalRenderFrames, 600);
  assert.deepEqual(STOP_APPROVAL_KINDS, { "checkpoint-board": "the storyboard stop", "checkpoint-rough": "the rough cut stop", "checkpoint-color": "the color pass stop", "checkpoint-sound": "the sound pass stop" });
});

test("shared lists: the export rates are frameRate's, the agent apps are the catalog's, frames at once runs 1 to 8 then auto", () => {
  assert.equal(EXPORT_FPS, STANDARD_FPS);
  assert.deepEqual(FRAMES_AT_ONCE_CHOICES, [1, 2, 3, 4, 5, 6, 7, 8, "auto"]);
  assert.equal(mergeSettings(defaultSettings(), { agents: { app: AGENT_APP_KINDS.at(-1) } }).agents.app, "agy");
  assert.throws(() => mergeSettings(defaultSettings(), { agents: { app: "cursor" } }), (error) => error.status === 400 && error.message === 'agents.app is one of claude-code, codex, agy, or "" for the first one that is ready.');
  for (const bounds of Object.values(SETTING_BOUNDS)) assert.ok(Object.isFrozen(bounds) && bounds.min <= bounds.max);
});

test("merge is strict: each number stops at its bound with the same message the server always gave", () => {
  const base = defaultSettings();
  const refused = (change, message) => assert.throws(() => mergeSettings(base, change), (error) => error.status === 400 && error.message === message);
  refused({ limits: { finalRenderFrames: SETTING_BOUNDS.finalRenderFrames.max + 1 } }, "The final-render frame limit must be a whole number from 1 to 100000.");
  refused({ limits: { skipColorUnder: -1 } }, "The color pass skip-under length is a whole number of seconds from 0 to 3600.");
  refused({ compute: { keepFreePercent: 4 } }, "The memory to leave free (a percent) must be a whole number from 5 to 60.");
  refused({ compute: { framesAtOnce: 9 } }, 'Frames at once is a whole number from 1 to 8, or "auto".');
  refused({ compute: { graphics: "x".repeat(121) } }, 'The graphics card is "auto", "processor", or a card\'s name (1 to 120 characters, on one line).');
  refused({ approvals: { "checkpoint-board": "deny" } }, "A stop is ask or allow.");
  refused({ nope: 1 }, 'Unknown setting "nope".');
  refused({ sounds: { freesoundKey: "no!" } }, 'sounds.freesoundKey is a Freesound API key (letters and digits) or "" to remove it.');
  assert.equal(mergeSettings(base, { limits: { skipBoardUnder: 0 } }).limits.skipBoardUnder, 0);
  assert.equal(base.limits.skipBoardUnder, 8, "merge never changes the settings it was given");
});

test("an export folder is absolute on macOS, Linux or Windows by default; a host may pass its own rule", () => {
  for (const folder of ["/Users/me/Movies", "C:\\Videos", "d:/clips", "\\\\server\\share"]) assert.ok(isAbsolutePath(folder), folder);
  for (const folder of ["relative/path", "C:", "Videos\\out", "~/Movies", ""]) assert.ok(!isAbsolutePath(folder), folder);
  assert.equal(mergeSettings(defaultSettings(), { exports: { folder: "C:\\Videos" } }).exports.folder, "C:\\Videos");
  const posixOnly = { isAbsolute: (folder) => folder.startsWith("/") };
  assert.throws(() => mergeSettings(defaultSettings(), { exports: { folder: "C:\\Videos" } }, posixOnly), /The output folder is an absolute path/);
  assert.equal(mergeSettings(defaultSettings(), { exports: { folder: "" } }).exports.folder, "");
});

test("load is forgiving: each bad or unknown field is dropped with why, every good one is kept", () => {
  const { settings, dropped } = loadSettings({
    approvals: { "share-link": "allow", "checkpoint-rough": "deny" },
    limits: { importMegabytes: 50, mystery: 1 },
    exports: { fps: 24, folder: "relative" },
    channels: "yes",
    future: true,
  }, { isAbsolute: (folder) => folder.startsWith("/") });
  assert.equal(settings.approvals["share-link"], "allow");
  assert.equal(settings.approvals["checkpoint-rough"], "ask");
  assert.equal(settings.limits.importMegabytes, 50);
  assert.equal(settings.exports.fps, 24);
  assert.equal(settings.exports.folder, "");
  assert.deepEqual(dropped, [
    "approvals.checkpoint-rough: A stop is ask or allow",
    "limits.mystery: not a setting this version of kino knows",
    "exports.folder: The output folder is an absolute path, or empty for kino's own folder",
    "channels: channels is true or false",
    "future: not a setting this version of kino knows",
  ]);
  assert.deepEqual(loadSettings(null), { settings: defaultSettings(), dropped: [] });
  assert.deepEqual(loadSettings([]).dropped, ["settings: not a JSON object"]);
});

test("stop rules: allow passes a stop, a bad skip length takes the default", () => {
  assert.deepEqual(stopRules(), { policy: { ...DEFAULT_STOP_RULES.policy }, skipUnder: { ...DEFAULT_STOP_RULES.skipUnder } });
  const rules = stopRules({ "checkpoint-color": "allow", "checkpoint-rough": "deny" }, { [STOP_SKIP_FIELDS.board]: 0, [STOP_SKIP_FIELDS.sound]: -3 });
  assert.deepEqual(rules.policy, { board: "ask", rough: "ask", color: "allow", sound: "ask" });
  assert.deepEqual(rules.skipUnder, { board: 0, rough: 15, color: 15, sound: 15 });
  assert.deepEqual(Object.keys(rules.policy), [...STOP_KINDS]);
});

test("appearance settings: defaults, strict bounds, stage id lists, and forgiving load", () => {
  const base = defaultSettings();
  assert.deepEqual(base.appearance, {
    dockLayout: "tahoe-glass",
    stageMode: "rotate",
    pinnedStageId: "rain-glass",
    scrimOpacity: 22,
    stageMotion: "ambient",
    easterEggs: true,
    unlockedStages: [],
    disabledStages: [],
  });
  assert.deepEqual(DOCK_LAYOUTS, ["tahoe-glass", "split-islands", "two-tier-console", "sculpted-cradle", "whisper-rail"]);
  assert.deepEqual(STAGE_MODES, ["rotate", "pinned", "plain"]);
  assert.deepEqual(STAGE_MOTIONS, ["ambient", "still"]);
  assert.ok(STAGE_ID_PATTERN.test("rain-glass"));
  assert.ok(!STAGE_ID_PATTERN.test("../rain"));
  assert.deepEqual(SETTING_BOUNDS.scrimOpacity, { min: 0, max: 70 });

  const updated = mergeSettings(base, {
    appearance: {
      dockLayout: "whisper-rail",
      stageMode: "pinned",
      pinnedStageId: "mist-pine",
      scrimOpacity: 45,
      stageMotion: "still",
      easterEggs: false,
      unlockedStages: ["angel-hour", "angel-hour", "late-night-cut"],
      disabledStages: ["concrete"],
    },
  });
  assert.deepEqual(updated.appearance, {
    dockLayout: "whisper-rail",
    stageMode: "pinned",
    pinnedStageId: "mist-pine",
    scrimOpacity: 45,
    stageMotion: "still",
    easterEggs: false,
    unlockedStages: ["angel-hour", "late-night-cut"],
    disabledStages: ["concrete"],
  });

  const refused = (change, pattern) => assert.throws(
    () => mergeSettings(base, change),
    (error) => error.status === 400 && pattern.test(error.message),
  );
  refused({ appearance: { dockLayout: "floating-bar" } }, /appearance\.dockLayout is one of/);
  refused({ appearance: { stageMode: "random" } }, /appearance\.stageMode is one of/);
  refused({ appearance: { pinnedStageId: "../etc" } }, /appearance\.pinnedStageId/);
  refused({ appearance: { scrimOpacity: -1 } }, /dark layer opacity must be a whole number from 0 to 70/);
  refused({ appearance: { scrimOpacity: 71 } }, /dark layer opacity must be a whole number from 0 to 70/);
  refused({ appearance: { scrimOpacity: 22.5 } }, /dark layer opacity must be a whole number from 0 to 70/);
  refused({ appearance: { stageMotion: "fast" } }, /appearance\.stageMotion is ambient or still/);
  refused({ appearance: { easterEggs: "yes" } }, /appearance\.easterEggs is true or false/);
  refused({ appearance: { unlockedStages: ["Bad_Id"] } }, /appearance\.unlockedStages entries/);
  refused({ appearance: { disabledStages: "concrete" } }, /appearance\.disabledStages must be a list/);
  refused({ appearance: { theme: "dark" } }, /Unknown setting "appearance\.theme"/);

  const loaded = loadSettings({
    appearance: {
      dockLayout: "split-islands",
      scrimOpacity: 99,
      pinnedStageId: "seascape",
      easterEggs: "no",
      futureFlag: true,
    },
  });
  assert.equal(loaded.settings.appearance.dockLayout, "split-islands");
  assert.equal(loaded.settings.appearance.pinnedStageId, "seascape");
  assert.equal(loaded.settings.appearance.scrimOpacity, 22);
  assert.equal(loaded.settings.appearance.easterEggs, true);
  assert.deepEqual(loaded.dropped.map((entry) => entry.split(":")[0]).sort(), [
    "appearance.easterEggs",
    "appearance.futureFlag",
    "appearance.scrimOpacity",
  ]);
});
