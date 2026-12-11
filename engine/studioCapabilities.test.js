// Unit tests for engine/studioCapabilities.js: canonical studio capabilities list,
// real document detection (zero fake badges), and live studio call headlines.
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  STUDIO_CAPABILITIES,
  projectStudioCapabilities,
  studioActivityOfCall,
  studioCapabilityById,
} from "./studioCapabilities.js";

test("STUDIO_CAPABILITIES exports all 12 canonical studio superpowers in plain English", () => {
  assert.deepEqual(
    STUDIO_CAPABILITIES.map((cap) => cap.id),
    [
      "3d-scene",
      "rive",
      "hand-drawn",
      "line-art-trace",
      "cut-out",
      "object-track",
      "screen-recording",
      "optical-flow",
      "voice-isolation",
      "beat-sync",
      "color-grade",
      "particles-light",
    ],
  );
  for (const cap of STUDIO_CAPABILITIES) {
    assert.ok(cap.label && cap.shortLabel && cap.summary);
    assert.equal(studioCapabilityById(cap.id), cap);
  }
});

test("projectStudioCapabilities returns empty list for empty or plain documents (zero fake badges)", () => {
  assert.deepEqual(projectStudioCapabilities(null), []);
  assert.deepEqual(projectStudioCapabilities({}), []);
  assert.deepEqual(projectStudioCapabilities({ scenes: [] }), []);
  assert.deepEqual(
    projectStudioCapabilities({
      scenes: [
        {
          id: "s1",
          layers: [
            { id: "bg", type: "rectangle", fill: "#111111" },
            { id: "title", type: "text", text: "Hello", animations: [{ kind: "in", preset: { id: "fade", mode: "in" } }] },
          ],
        },
      ],
    }),
    [],
  );
});

test("projectStudioCapabilities detects every real studio capability and keeps canonical order", () => {
  const doc = {
    scenes: [
      {
        id: "s1",
        finish: { grain: 0.25, vignette: 0.4 },
        tracks: [{ name: "ball", layerId: "clip", samples: [[0, 100, 100, 40, 40, 0.98]] }],
        markers: [{ name: "song-drop-1", time: 2.0 }],
        layers: [
          {
            id: "three",
            type: "script",
            script: 'import * as THREE from "three"; export default function setup() { return () => {}; }',
          },
          {
            id: "mascot",
            type: "script",
            script: 'import RiveCanvas from "@rive-app/canvas-advanced-single"; export default function setup() { return () => {}; }',
            values: { rig: "/api/media/hero.riv" },
          },
          { id: "ink", type: "path", penSize: 8, penBoil: 0.5 },
          { id: "hatch", type: "rectangle", fillStyle: "crosshatch", hatchGap: 10 },
          { id: "lines", type: "image", animations: [{ kind: "effect", effect: "edge-lines" }] },
          { id: "subject", type: "video", cutoutOf: "clip" },
          { id: "badge", type: "rectangle", pin: { track: "ball", offset: [0, -20], scale: false, path: [[0, 100, 100, 40, 40, 0.98]] } },
          { id: "demo", type: "video", recording: { frame: { width: 1280, height: 720 }, events: [] } },
          { id: "slow", type: "video", mediaMotionBlur: 180, mediaFrameBlend: "optical-flow" },
          { id: "interview", type: "audio", name: "Voiceover", voiceCleanup: "apple" },
          { id: "fx", type: "image", animations: [{ kind: "effect", effect: "embers" }, { kind: "effect", effect: "color-look" }] },
        ],
      },
    ],
  };

  const detected = projectStudioCapabilities(doc).map((cap) => cap.id);
  assert.deepEqual(detected, STUDIO_CAPABILITIES.map((cap) => cap.id));
});

test("projectStudioCapabilities detects alternate signals (GLTFLoader, poses, doodle, traced group, light-rays)", () => {
  const gltfDoc = {
    scenes: [{
      layers: [
        { type: "script", script: 'import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";' },
        { type: "path", animations: [{ id: "wave-poses", name: "Poses", kind: "custom" }] },
        { id: "g1", type: "group", name: "trace" },
        { id: "p1", type: "path", parentId: "g1" },
        { type: "image", animations: [{ kind: "effect", effect: "light-rays" }] },
      ],
    }],
  };
  assert.deepEqual(
    projectStudioCapabilities(gltfDoc).map((cap) => cap.id),
    ["3d-scene", "hand-drawn", "line-art-trace", "particles-light"],
  );

  const doodleDoc = {
    scenes: [{ layers: [{ type: "path", doodle: { kind: "underline" } }] }],
  };
  assert.deepEqual(projectStudioCapabilities(doodleDoc).map((cap) => cap.id), ["hand-drawn"]);
});

test("studioActivityOfCall maps studio tool calls to vivid plain-English headlines and ignores plain calls", () => {
  const document = {
    scenes: [
      {
        id: "s1",
        name: "Intro",
        layers: [
          { id: "L1", name: "Street Clip", type: "video" },
          { id: "L2", name: "Interview", type: "audio" },
        ],
      },
    ],
  };
  const codes = { byCode: { c1: "L1", c2: "L2" } };
  const act = (verb, input) => studioActivityOfCall(verb, input, { document, codes });

  assert.deepEqual(
    act("edit", { ops: [{ op: "add_layer", layerType: "script", name: "arena", properties: { script: 'import * as THREE from "three";' } }] }),
    { id: "3d-scene", tag: "3D", headline: "Building 3D scene arena" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "add_layer", layerType: "script", name: "bot", properties: { script: 'import RiveCanvas from "@rive-app/canvas-advanced-single";' } }] }),
    { id: "rive", tag: "Rive", headline: "Adding Rive animation bot" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "add_layer", layerType: "script", name: "grid", properties: { script: "export default function setup() { return () => {}; }" } }] }),
    { id: "3d-scene", tag: "Custom", headline: "Coding custom graphic grid" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "add_layer", layerType: "path", name: "sketch", properties: { penSize: 8 } }] }),
    { id: "hand-drawn", tag: "Hand-drawn", headline: "Drawing hand-made art sketch" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "add_layer", layerType: "rectangle", name: "card", properties: { fillStyle: "crosshatch" } }] }),
    { id: "hand-drawn", tag: "Hand-drawn", headline: "Drawing hand-made art card" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "trace_image", layer: "c1" }] }),
    { id: "line-art-trace", tag: "Line art", headline: "Tracing line art from Street Clip" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "cut_out", layer: "c1" }] }),
    { id: "cut-out", tag: "Cut-out", headline: "Cutting out subject from Street Clip" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "track", layer: "c1" }] }),
    { id: "object-track", tag: "Tracking", headline: "Tracking object in Street Clip" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "stabilize", layer: "c1" }] }),
    { id: "object-track", tag: "Stabilize", headline: "Stabilizing footage Street Clip" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "isolate_voice", layer: "c2" }] }),
    { id: "voice-isolation", tag: "Audio", headline: "Isolating voice in Interview" },
  );
  assert.deepEqual(
    act("edit", { ops: [{ op: "fit_music", layer: "music" }] }),
    { id: "beat-sync", tag: "Beat sync", headline: "Syncing cuts to music" },
  );
  assert.deepEqual(
    act("project", { action: "record" }),
    { id: "screen-recording", tag: "Recording", headline: "Recording your screen" },
  );
  assert.deepEqual(
    act("project", { action: "import", file: "/Users/me/models/camera.glb" }),
    { id: "3d-scene", tag: "3D", headline: "Importing 3D model camera.glb" },
  );
  assert.deepEqual(
    act("project", { action: "import", file: "/Users/me/rigs/truck.riv" }),
    { id: "rive", tag: "Rive", headline: "Importing Rive animation truck.riv" },
  );
  assert.deepEqual(act("check", {}), { id: "check", tag: "Checking", headline: "Checking video quality" });
  assert.deepEqual(act("render", { quality: "final" }), { id: "render", tag: "Rendering", headline: "Rendering final video" });
  assert.deepEqual(act("render", {}), { id: "render", tag: "Rendering", headline: "Rendering draft video" });

  // Plain non-studio calls return null.
  assert.equal(act("edit", { ops: [{ op: "add_layer", layerType: "rectangle", name: "Box" }] }), null);
  assert.equal(act("edit", { ops: [{ op: "update_layer", layer: "c1", properties: { x: 10, y: 20 } }] }), null);
  assert.equal(act("project", { action: "import", file: "/Users/me/beach.mov" }), null);
  assert.equal(act("look", { mode: "sheet" }), null);
});
