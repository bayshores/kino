// Unit and service tests for the studio Library catalog and playable samples
// (backend/agent/library-catalog.mjs).
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { LIBRARY_KINDS, libraryCatalog, sampleOps } from "./agent/library-catalog.mjs";
import { createAgentService } from "./agent/service.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { loadBundledFonts } from "./fonts.mjs";
import { openStore } from "./store.mjs";

const EXPECTED_STUDIO_NAMES = [
  "3d-scene",
  "3d-model",
  "rive-animation",
  "hand-drawn-pen",
  "hatch-fill",
  "frame-poses",
  "line-art-trace",
  "subject-cutout",
  "object-tracking",
  "screen-recording",
  "optical-flow",
  "voice-and-beats",
];

test("studio is the first kind in LIBRARY_KINDS and lists all 12 studio entries in plain English", () => {
  assert.deepEqual(LIBRARY_KINDS[0], { kind: "studio", label: "studio" });
  const catalog = libraryCatalog();
  assert.equal(catalog.kinds[0].kind, "studio");
  assert.equal(catalog.kinds[0].count, EXPECTED_STUDIO_NAMES.length);
  const studio = catalog.entries.filter((entry) => entry.kind === "studio");
  assert.deepEqual(studio.map((entry) => entry.name), EXPECTED_STUDIO_NAMES);
  for (const entry of studio) {
    assert.ok(entry.words.length > 0);
    assert.ok(entry.line.length > 10);
    assert.ok(entry.fits.length > 10);
    assert.doesNotMatch(entry.line, /\u2014| · |[{}]/, `${entry.id} line stays plain English`);
    assert.doesNotMatch(entry.fits, /\u2014| · |[{}]/, `${entry.id} fits stays plain English`);
    assert.ok(sampleOps("studio", entry.name), `${entry.id} has sampleOps`);
  }
});

test("every studio catalog entry builds a valid playable sample document through librarySample", async (t) => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-lib-studio-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const store = await openStore(path.join(root, "projects"));
  const service = createAgentService({
    store,
    agentState: createAgentStateStore(root),
    agentDirectory: path.join(root, "agent"),
    mediaRoot: path.join(root, "media"),
    exportBatches: {},
    fontCatalog: { async loadInto() {} },
    loadFonts: loadBundledFonts,
    listMedia: async () => [],
    operationContext: async () => ({}),
  });

  for (const name of EXPECTED_STUDIO_NAMES) {
    const sample = await service.librarySample("studio", name);
    assert.ok(sample?.document, `studio:${name} failed to build sample: ${sample?.reason ?? "null"}`);
    assert.ok(sample.document.scenes?.[0]?.layers?.length > 0, `studio:${name} has rendered layers`);
    assert.ok(Array.isArray(sample.loop) && sample.loop.length === 2, `studio:${name} has loop range`);
  }
});
