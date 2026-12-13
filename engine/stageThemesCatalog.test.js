import assert from "node:assert/strict";
import { readFileSync, statSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  BUILTIN_STAGE_THEMES,
  checkEasterEggTrigger,
  CORE_STAGE_THEME_IDS,
  CURATED_STAGE_PACKS,
  DOCK_LAYOUT_IDS,
  DOCK_LAYOUTS,
  EASTER_EGG_PILL_CLICKS,
  eligibleStageEditions,
  filterCuratedPacks,
  getDockLayoutById,
  getStageThemeById,
  KONAMI_SEQUENCE,
  nextStageEdition,
  pickPromptWhisper,
  pickStageEdition,
  scrimOpacityToPercent,
  scrimPercentToOpacity,
  SECRET_STAGE_THEME_IDS,
  validateCuratedPackEntry,
  validateStageThemeManifest,
} from "./stageThemesCatalog.js";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const EM_DASH = "\u2014";

test("DOCK_LAYOUTS exports all 5 D03-family layouts in default order", () => {
  assert.deepEqual(DOCK_LAYOUT_IDS, [
    "tahoe-glass",
    "split-islands",
    "two-tier-console",
    "sculpted-cradle",
    "whisper-rail",
  ]);
  assert.equal(DOCK_LAYOUTS.length, 5);
  assert.ok(Object.isFrozen(DOCK_LAYOUTS));
  DOCK_LAYOUTS.forEach((layout, index) => {
    assert.ok(Object.isFrozen(layout));
    assert.equal(layout.defaultOrder, index);
    assert.ok(layout.label.length > 0 && layout.description.length > 0);
    assert.ok(!layout.description.includes(EM_DASH));
    assert.equal(getDockLayoutById(layout.id), layout);
  });
  assert.equal(getDockLayoutById("unknown").id, "tahoe-glass");
});

test("BUILTIN_STAGE_THEMES exports 10 core editions + 2 secret easter-egg editions, all valid", () => {
  assert.equal(CORE_STAGE_THEME_IDS.length, 10);
  assert.deepEqual(CORE_STAGE_THEME_IDS, [
    "rain-glass",
    "long-shutter",
    "seascape",
    "concrete",
    "still-water",
    "studio-glass",
    "mist-pine",
    "silk-shadow",
    "monolith",
    "horizon",
  ]);
  assert.deepEqual(SECRET_STAGE_THEME_IDS, ["angel-hour", "late-night-cut"]);
  assert.equal(BUILTIN_STAGE_THEMES.length, 12);

  for (const theme of BUILTIN_STAGE_THEMES) {
    const res = validateStageThemeManifest(theme);
    assert.equal(res.ok, true, `built-in theme ${theme.id} failed validation: ${res.errors.join("; ")}`);
    assert.equal(getStageThemeById(theme.id)?.id, theme.id);
  }
  assert.equal(getStageThemeById("mist-pine")?.alignment, "left");
});

test("CURATED_STAGE_PACKS entries pass schema validation and support filtering", () => {
  assert.ok(CURATED_STAGE_PACKS.length >= 10);
  for (const pack of CURATED_STAGE_PACKS) {
    const res = validateCuratedPackEntry(pack);
    assert.equal(res.ok, true, `curated pack ${pack.id} failed: ${res.errors.join("; ")}`);
  }
  const rainPacks = filterCuratedPacks(CURATED_STAGE_PACKS, { tag: "rain" });
  assert.ok(rainPacks.length >= 2);
  assert.ok(rainPacks.every((pack) => pack.tags.includes("rain")));

  const darkroom = filterCuratedPacks(CURATED_STAGE_PACKS, { query: "darkroom" });
  assert.equal(darkroom.length, 1);
  assert.equal(darkroom[0].id, "cobalt-darkroom");
});

test("pickStageEdition rotates cleanly without immediate repeats and never flips dark/light theme", () => {
  let lastId = null;
  const seen = new Set();
  for (let visit = 0; visit < 24; visit += 1) {
    const uiTheme = visit % 2 === 0 ? "dark" : "light";
    const pick = pickStageEdition({
      mode: "rotate",
      lastId,
      visitCount: visit,
      uiTheme,
      easterEggs: true,
      unlockedIds: [],
      localHour: 14,
    });
    assert.equal(pick.plain, false);
    assert.equal(pick.preserveTheme, true);
    assert.equal(pick.uiTheme, uiTheme, "rotating stage edition must never flip dark/light mode");
    assert.ok(pick.edition);
    assert.equal(pick.edition.easterEgg, false, "locked secret editions stay hidden in normal rotation");
    assert.notEqual(pick.edition.id, lastId, "must never repeat the same edition twice in a row");
    seen.add(pick.edition.id);
    lastId = pick.edition.id;
  }
  assert.equal(seen.size, 10, "rotation visits all 10 core editions");

  // Randomized mode also never repeats lastId even when RNG returns constant 0.
  for (const coreId of CORE_STAGE_THEME_IDS) {
    const pick = pickStageEdition({
      mode: "rotate",
      lastId: coreId,
      random: () => 0,
      localHour: 11,
    });
    assert.notEqual(pick.edition.id, coreId);
  }
});

test("pickStageEdition supports pinned, plain, unlocked secrets, and rare 2am-4am surprise roll", () => {
  const plain = pickStageEdition({ mode: "plain", uiTheme: "light" });
  assert.equal(plain.plain, true);
  assert.equal(plain.edition, null);
  assert.equal(plain.uiTheme, "light");

  const pinned = pickStageEdition({ mode: "pinned", pinnedId: "mist-pine", uiTheme: "dark" });
  assert.equal(pinned.edition.id, "mist-pine");

  // Locked easter egg cannot be pinned until unlocked.
  const lockedPin = pickStageEdition({ mode: "pinned", pinnedId: "angel-hour", unlockedIds: [] });
  assert.equal(lockedPin.edition.id, "rain-glass");

  const unlockedPin = pickStageEdition({ mode: "pinned", pinnedId: "angel-hour", unlockedIds: ["angel-hour"] });
  assert.equal(unlockedPin.edition.id, "angel-hour");

  // 2am-4am rare surprise roll unlocks late-night-cut when roll < 0.18 and easterEggs is true.
  const lateSurprise = pickStageEdition({
    mode: "rotate",
    lastId: "rain-glass",
    localHour: 3,
    easterEggs: true,
    surpriseRoll: 0.05,
  });
  assert.equal(lateSurprise.edition.id, "late-night-cut");
  assert.equal(lateSurprise.surpriseUnlockedId, "late-night-cut");

  // Disabled easter eggs suppress 2am-4am surprise rolls completely.
  const suppressed = pickStageEdition({
    mode: "rotate",
    lastId: "rain-glass",
    localHour: 3,
    easterEggs: false,
    surpriseRoll: 0.01,
  });
  assert.equal(suppressed.edition.easterEgg, false);
  assert.equal(suppressed.surpriseUnlockedId, null);
});

test("nextStageEdition cycles smoothly through eligible editions and wraps", () => {
  const pool = eligibleStageEditions(BUILTIN_STAGE_THEMES, { unlockedIds: [], easterEggs: true });
  assert.equal(pool.length, 10);
  const withDisabled = eligibleStageEditions(BUILTIN_STAGE_THEMES, { disabledIds: ["long-shutter"] });
  assert.equal(withDisabled.length, 9);
  assert.equal(nextStageEdition(BUILTIN_STAGE_THEMES, "rain-glass", { disabledIds: ["long-shutter"] }).id, "seascape");
  const first = nextStageEdition(BUILTIN_STAGE_THEMES, null);
  assert.equal(first.id, "rain-glass");
  const second = nextStageEdition(BUILTIN_STAGE_THEMES, first.id);
  assert.equal(second.id, "long-shutter");
  const wrapped = nextStageEdition(BUILTIN_STAGE_THEMES, "horizon");
  assert.equal(wrapped.id, "rain-glass");
});

test("pickPromptWhisper rotates cleanly without immediate repeat and honors 3am and edition voice", () => {
  const first = pickPromptWhisper({ index: 0, localHour: 15 });
  const second = pickPromptWhisper({ lastWhisper: first, index: 0, localHour: 15 });
  assert.notEqual(first, second);

  const angel = pickPromptWhisper({ editionId: "angel-hour", index: 0 });
  assert.ok(angel.includes("sync ratio") || angel.includes("sequence") || angel.includes("frame one"));

  const late = pickPromptWhisper({ localHour: 3, index: 0, easterEggs: true });
  assert.ok(late.includes("3am") || late.includes("sunrise") || late.includes("locked") || late.includes("night") || late.includes("quiet"));

  // Disabling easterEggs keeps whispers on the calm default set even at 3am.
  const calmAt3am = pickPromptWhisper({ editionId: "angel-hour", localHour: 3, easterEggs: false, index: 0 });
  assert.equal(calmAt3am, first);
});

test("checkEasterEggTrigger handles 7 pill clicks, Konami code, secret phrases, 2am-4am roll, and toggle off", () => {
  // Pill clicks: 6 does not trigger, 7 triggers angel-hour, then late-night-cut once angel-hour is unlocked.
  assert.equal(checkEasterEggTrigger({ pillClicks: EASTER_EGG_PILL_CLICKS - 1 }).triggered, false);
  const pill1 = checkEasterEggTrigger({ pillClicks: EASTER_EGG_PILL_CLICKS, unlockedIds: [] });
  assert.deepEqual(pill1, { triggered: true, editionId: "angel-hour", reason: "pill-clicks", alreadyUnlocked: false });
  const pill2 = checkEasterEggTrigger({ pillClicks: EASTER_EGG_PILL_CLICKS, unlockedIds: ["angel-hour"] });
  assert.deepEqual(pill2, { triggered: true, editionId: "late-night-cut", reason: "pill-clicks", alreadyUnlocked: false });

  // Konami code (case-insensitive on b/a, works with leading noise keys).
  const konami = checkEasterEggTrigger({ keys: ["x", "y", ...KONAMI_SEQUENCE.slice(0, -2), "B", "A"] });
  assert.equal(konami.triggered, true);
  assert.equal(konami.reason, "konami");
  assert.equal(konami.editionId, "angel-hour");

  // Secret phrases.
  const phraseAngel = checkEasterEggTrigger({ phrase: "Please get in the timeline!" });
  assert.equal(phraseAngel.triggered, true);
  assert.equal(phraseAngel.editionId, "angel-hour");
  assert.equal(phraseAngel.reason, "phrase");

  const phraseLate = checkEasterEggTrigger({ phrase: "staying locked in tonight" });
  assert.equal(phraseLate.triggered, true);
  assert.equal(phraseLate.editionId, "late-night-cut");

  const phrase3am = checkEasterEggTrigger({ phrase: "editing at 3am again" });
  assert.equal(phrase3am.triggered, true);
  assert.equal(phrase3am.editionId, "late-night-cut");

  // 2am-4am local hour roll.
  assert.equal(checkEasterEggTrigger({ localHour: 2, roll: 0.1 }).editionId, "late-night-cut");
  assert.equal(checkEasterEggTrigger({ localHour: 1, roll: 0.01 }).triggered, false);
  assert.equal(checkEasterEggTrigger({ localHour: 4, roll: 0.01 }).triggered, false);
  assert.equal(checkEasterEggTrigger({ localHour: 3, roll: 0.5 }).triggered, false);

  // Disabled via Appearance settings.
  assert.equal(checkEasterEggTrigger({ easterEggs: false, pillClicks: 99, keys: KONAMI_SEQUENCE, phrase: "get in the timeline", localHour: 3, roll: 0.01 }).triggered, false);
});

test("validateStageThemeManifest enforces v1 schema, path safety, and anti-slop rules", () => {
  const valid = {
    version: 1,
    id: "custom-studio",
    name: "Custom Studio",
    tagline: "frame the moment.",
    placeholder: "describe the cut",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#8AB4F8",
    scrim: 0.24,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "studio-author",
  };
  const okRes = validateStageThemeManifest(valid);
  assert.equal(okRes.ok, true);
  assert.equal(okRes.manifest.accent, "#8ab4f8");
  assert.equal(okRes.manifest.builtin, false);
  assert.equal(okRes.manifest.easterEgg, false);

  // Rejects bad version, path traversal, em dash, "kino" in tagline, arrow in CTA, out-of-range scrim.
  const bad = {
    ...valid,
    version: 2,
    id: "../Evil",
    tagline: "welcome to kino",
    placeholder: `draft ${EM_DASH} cut`,
    cta: "Make it →",
    dock: "legacy-bar",
    scrim: 0.95,
    video: "../escape.mp4",
    poster: ".hidden.webp",
    hero: "C:\\bad.svg",
  };
  const badRes = validateStageThemeManifest(bad);
  assert.equal(badRes.ok, false);
  assert.ok(badRes.errors.length >= 8, `expected many validation errors, got ${badRes.errors.length}`);
});

test("scrim conversion helpers clamp to 0..70% cleanly", () => {
  assert.equal(scrimPercentToOpacity(22), 0.22);
  assert.equal(scrimPercentToOpacity(95), 0.7);
  assert.equal(scrimPercentToOpacity(-10), 0);
  assert.equal(scrimOpacityToPercent(0.26), 26);
  assert.equal(scrimOpacityToPercent(1.5), 70);
});

test("secret easter-egg asset folders contain valid manifests, pure vector SVGs, and compact posters", () => {
  for (const id of SECRET_STAGE_THEME_IDS) {
    const dir = path.join(ROOT, "assets/stage-themes", id);
    const manifestRaw = readFileSync(path.join(dir, "manifest.json"), "utf8");
    assert.ok(!manifestRaw.includes(EM_DASH), `${id}/manifest.json must contain no em dash`);
    const parsed = JSON.parse(manifestRaw);
    const res = validateStageThemeManifest(parsed);
    assert.equal(res.ok, true, `${id}/manifest.json invalid: ${res.errors.join("; ")}`);
    assert.equal(res.manifest.id, id);
    assert.equal(res.manifest.easterEgg, true);

    const svg = readFileSync(path.join(dir, "hero.svg"), "utf8");
    assert.ok(svg.startsWith("<svg ") && svg.includes('viewBox="0 0 960 250"'), `${id}/hero.svg viewBox`);
    assert.ok(!/<text\b/i.test(svg), `${id}/hero.svg must use pure vector paths, not <text>`);
    assert.ok(!/#3b82f6/i.test(svg), `${id}/hero.svg must have no debug strokes`);
    assert.ok(!svg.includes(EM_DASH), `${id}/hero.svg must contain no em dash`);

    const posterBytes = statSync(path.join(dir, "poster.webp")).size;
    assert.ok(posterBytes > 1000 && posterBytes < 150_000, `${id}/poster.webp size ${posterBytes} bytes`);

    const css = readFileSync(path.join(dir, "backdrop.css"), "utf8");
    assert.ok(css.includes(id) && !css.includes(EM_DASH));
  }
});
