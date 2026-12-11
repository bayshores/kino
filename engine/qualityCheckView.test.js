// Unit tests for the unified kino Check View (engine/quality/checkView.js) and its
// compatibility re-exports (engine/quality/model.js, engine/quality/kinoTimeline.js).
import test from "node:test";
import assert from "node:assert/strict";
import { defaultFonts } from "./fonts.js";
import { createDocument, createLayer, createScene, parseDocument } from "./model.js";
import { createCheckView as indexCreateCheckView, runQuality } from "./quality/index.js";
import {
  audioLayersOf,
  clipLinksOf,
  createCheckView,
  cuesOf,
  directItemOf,
  itemById,
  layerOf,
  layersOf,
  mediaSizeOf,
  sceneOf,
  sourcesOf,
  speechMapOf,
} from "./quality/checkView.js";
import { DEFAULT_FPS, inkBox, kinoTimeline } from "./quality/kinoTimeline.js";
import { area, boxAt, frameAt, insideShare, intersection, visibleBoxAt } from "./quality/model.js";

function buildDocument({ layers = [], cues = [], clipLinks = [], sources, duration = 12 } = {}) {
  const built = layers.map((layer) => {
    const { type, animations = [], ...fields } = layer;
    const named = animations.map((animation, index) => ({
      id: `${fields.id}.${index + 1}`,
      name: `${animation.kind} ${index + 1}`,
      ...animation,
    }));
    return createLayer(type, { ...fields, animations: named });
  });
  return parseDocument(createDocument({
    scenes: [createScene({
      id: "main",
      name: "Main",
      width: 1920,
      height: 1080,
      duration,
      background: "#101418",
      layers: built,
    })],
    cues,
    clipLinks,
    ...(sources !== undefined ? { sources } : {}),
  }));
}

test("checkView exposes unified kino scene, cues, clipLinks, audioLayers, and O(1) lookups", () => {
  const document = buildDocument({
    layers: [
      { type: "video", id: "shot1", name: "Shot 1", src: "/api/media/a.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaOffset: 0, mediaDuration: 6, mediaSourceDuration: 20 },
      { type: "audio", id: "song", name: "Song", src: "/api/media/song.mp3", mediaStart: 0, mediaOffset: 0, mediaDuration: 12, mediaSourceDuration: 60 },
      { type: "audio", id: "disabled-sfx", name: "Muted", src: "/api/media/sfx.wav", enabled: false },
    ],
    cues: [
      { name: "song-drop-1", kind: "marker", time: 4, fitted: true },
      { name: "beat-1", kind: "beat", time: 2 },
      { name: "hit-1", kind: "accent", time: 6, weight: 0.9 },
      { name: "onset-1", kind: "onset", time: 8 },
    ],
    clipLinks: [{ a: "/api/media/a.mp4", b: "/api/media/b.wav", lag: 0 }],
  });

  const view = createCheckView(document, "main", { fonts: defaultFonts });
  assert.equal(indexCreateCheckView, createCheckView);
  assert.equal(kinoTimeline, createCheckView);
  assert.equal(DEFAULT_FPS, 30);
  assert.equal(typeof inkBox, "function");
  assert.equal(typeof area, "function");
  assert.equal(typeof boxAt, "function");
  assert.equal(typeof frameAt, "function");
  assert.equal(typeof insideShare, "function");
  assert.equal(typeof intersection, "function");
  assert.equal(typeof visibleBoxAt, "function");

  assert.equal(sceneOf(view, {}), document.scenes[0]);
  assert.equal(layersOf(view, {}).length, 3);
  assert.equal(layerOf(view, {}, "shot1")?.id, "shot1");
  const shotItem = directItemOf(view, "shot1");
  assert.equal(shotItem?.id, "shot1");
  assert.equal(layerOf(view, {}, shotItem)?.id, "shot1");
  assert.equal(itemById(view, "shot1"), shotItem);
  assert.deepEqual(audioLayersOf(view, {}).map((layer) => layer.id), ["song"]);
  assert.deepEqual(clipLinksOf(view, {}), document.clipLinks);

  // Cue kind filtering from view.cues without ctx overrides.
  assert.deepEqual(cuesOf(view, {}, "marker").map((cue) => cue.name), ["song-drop-1"]);
  assert.deepEqual(cuesOf(view, {}, "beat").map((cue) => cue.name), ["beat-1", "onset-1"]);
  assert.deepEqual(cuesOf(view, {}, "trigger").map((cue) => cue.name), ["beat-1", "song-drop-1", "hit-1", "onset-1"]);
  assert.deepEqual(cuesOf(view, {}, "all").map((cue) => cue.name), ["beat-1", "song-drop-1", "hit-1", "onset-1"]);

  // Explicit ctx cue overrides still win over view.cues.
  const customMarker = [{ name: "override", kind: "marker", time: 1 }];
  assert.deepEqual(cuesOf(view, { cues: customMarker }, "marker"), customMarker);

  // item.samples keeps only typed arrays or null/array sample channels (for backend byte accounting).
  for (const item of view.items) {
    for (const [key, value] of Object.entries(item.samples)) {
      if (value === null) continue;
      if (key === "subject") {
        assert.ok(ArrayBuffer.isView(value.x0));
      } else {
        assert.ok(ArrayBuffer.isView(value) || Array.isArray(value), `unexpected sample channel ${key}`);
      }
    }
  }
});

test("quality rules read scene, audioLayers, clipLinks, and cues directly from Check View without ctx shadows", async () => {
  // 1. no_music fires on a 12 s video without needing ctx.scene, and quiets once audio exists.
  const silentDoc = buildDocument({
    duration: 12,
    layers: [{ type: "video", id: "v1", name: "Clip", src: "/api/media/a.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaDuration: 12, mediaSourceDuration: 20 }],
  });
  const silentView = createCheckView(silentDoc, "main", { fonts: defaultFonts });
  const silentResult = await runQuality(silentView, { codes: ["no_music"], pixels: false });
  assert.equal(silentResult.findings.length, 1);
  assert.equal(silentResult.findings[0].rule, "no_music");

  const scoredDoc = buildDocument({
    duration: 12,
    layers: [
      { type: "video", id: "v1", name: "Clip", src: "/api/media/a.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaDuration: 12, mediaSourceDuration: 20 },
      { type: "audio", id: "bgm", name: "Music", src: "/api/media/song.mp3", mediaStart: 0, mediaDuration: 12, mediaSourceDuration: 30 },
    ],
  });
  const scoredView = createCheckView(scoredDoc, "main", { fonts: defaultFonts });
  const scoredResult = await runQuality(scoredView, { codes: ["no_music"], pixels: false });
  assert.deepEqual(scoredResult.findings, []);

  // 2. out_of_sync reads view.scene and view.clipLinks directly without ctx.scene or ctx.clipLinks.
  const driftDoc = buildDocument({
    duration: 4,
    layers: [
      { type: "video", id: "cam", name: "Camera", src: "/api/media/cam.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaOffset: 0, mediaDuration: 4, mediaSourceDuration: 20 },
      { type: "audio", id: "mic", name: "Mic", src: "/api/media/mic.wav", mediaStart: 0.4, mediaOffset: 0, mediaDuration: 3.6, mediaSourceDuration: 20 },
    ],
    clipLinks: [{ a: "/api/media/cam.mp4", b: "/api/media/mic.wav", lag: 0 }],
  });
  const driftView = createCheckView(driftDoc, "main", { fonts: defaultFonts });
  const driftResult = await runQuality(driftView, { codes: ["out_of_sync"], pixels: false });
  assert.equal(driftResult.findings.length, 1);
  assert.equal(driftResult.findings[0].rule, "out_of_sync");

  // 3. effect_fit reads view.cues (trigger cues) directly without ctx.triggerCues.
  const cueDoc = buildDocument({
    duration: 6,
    layers: [
      { type: "video", id: "v1", name: "Clip", src: "/api/media/a.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaDuration: 6, mediaSourceDuration: 20 },
      {
        type: "rectangle", id: "flash", name: "Flash", fill: "#ffffff", x: 0, y: 0, width: 1920, height: 1080,
        animations: [
          { kind: "in", start: 2.0, duration: 0.05, easing: "smooth", from: { opacity: 0 }, to: { opacity: 1 } },
          { kind: "out", start: 2.05, duration: 0.15, easing: "smooth", from: { opacity: 1 }, to: { opacity: 0 } },
        ],
      },
    ],
    cues: [{ name: "hit-1", kind: "accent", time: 4.5, weight: 0.9 }],
  });
  const cueView = createCheckView(cueDoc, "main", { fonts: defaultFonts });
  const cueResult = await runQuality(cueView, { codes: ["effect_fit"], pixels: false });
  assert.ok(cueResult.findings.some((finding) => finding.rule === "effect_fit" && finding.reason === "untriggered"));
});

test("Check View helpers degrade cleanly when called with view = null and detached ctx fields", () => {
  const detached = {
    duration: 5,
    layers: [
      { id: "a", type: "audio", src: "/api/media/song.mp3", enabled: true },
      { id: "v", type: "video", src: "/api/media/clip.mp4", enabled: true },
    ],
  };
  const ctx = {
    scene: detached,
    cues: [{ name: "m1", kind: "marker", time: 1 }],
    beatCues: [{ name: "b1", kind: "beat", time: 2 }],
    clipLinks: [{ a: "/api/media/clip.mp4", b: "/api/media/song.mp3", lag: 0 }],
    mediaSizes: { "/api/media/clip.mp4": { width: 1920, height: 1080 }, "/api/media/bad.mp4": { width: 0, height: 0 } },
    speech: [{ layer: detached.layers[0], music: true }],
  };
  assert.equal(sceneOf(null, ctx), detached);
  assert.equal(layersOf(null, ctx).length, 2);
  assert.equal(layerOf(null, ctx, "v"), detached.layers[1]);
  assert.equal(directItemOf(null, "v"), undefined);
  assert.deepEqual(audioLayersOf(null, ctx), [detached.layers[0]]);
  assert.deepEqual(cuesOf(null, ctx, "marker"), ctx.cues);
  assert.deepEqual(cuesOf(null, ctx, "beat"), ctx.beatCues);
  assert.deepEqual(cuesOf(null, ctx, "all"), [...ctx.cues, ...ctx.beatCues]);
  assert.deepEqual(clipLinksOf(null, ctx), ctx.clipLinks);
  assert.deepEqual(mediaSizeOf(ctx, detached.layers[1]), { width: 1920, height: 1080 });
  assert.equal(mediaSizeOf(ctx, "/api/media/bad.mp4"), null);
  assert.equal(speechMapOf(ctx).get("a")?.music, true);
  assert.equal(speechMapOf({}).size, 0);
  assert.equal(sourcesOf(null, {}), null);
  const customSources = [{ name: "brief", text: "Local motion studio" }];
  assert.deepEqual(sourcesOf(null, { sources: customSources }), customSources);
});

test("own_words reads document.sources through Check View and stays silent when unset", async () => {
  const titleLayer = {
    type: "text", id: "headline", name: "Headline", text: "Quantum velocity unleashed",
    fontFamily: "Noto Serif", fontSize: 72, fill: "#ffffff", textResize: "width-height", x: 200, y: 200,
  };
  // Neither document.sources nor ctx.sources set -> silent (preserves qualityRules.test.js contract).
  const withoutSources = createCheckView(buildDocument({ duration: 4, layers: [titleLayer] }), "main", { fonts: defaultFonts });
  assert.equal(sourcesOf(withoutSources, {}), null);
  const silentResult = await runQuality(withoutSources, { codes: ["own_words"], pixels: false });
  assert.deepEqual(silentResult.findings, []);

  // document.sources present -> own_words flags invented copy directly via Check View without ctx.sources.
  const withSources = createCheckView(buildDocument({
    duration: 4,
    layers: [titleLayer],
    sources: [{ name: "readme", text: "A calm local video tool for clear product demos." }],
  }), "main", { fonts: defaultFonts });
  assert.equal(sourcesOf(withSources, {})?.length, 1);
  const flagged = await runQuality(withSources, { codes: ["own_words"], pixels: false });
  assert.equal(flagged.findings.length, 1);
  assert.equal(flagged.findings[0].rule, "own_words");
});
