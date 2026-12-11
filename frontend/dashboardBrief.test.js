// Unit tests for BriefScreen "Using" studio capabilities strip (briefPage.jsx)
// and Studio catalog rows (libraryRows.js).
import assert from "node:assert/strict";
import { test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import { libraryCatalog } from "../backend/agent/library-catalog.mjs";
import { askNote, cleanLibraryText, shownEntries, withAsk } from "./dashboard/libraryRows.js";

const EMPTY_BRIEF = { lines: [], empty: "no brief: this video was started without one", replies: 0 };
const BASE_DATA = { projectId: "p1", agent: { plan: null, stops: { rounds: [] } }, renders: [] };

test("BriefScreen omits Using strip on plain projects and renders real studio capability chips when present", async () => {
  const vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  try {
    const { BriefScreen } = await vite.ssrLoadModule("/frontend/dashboard/briefPage.jsx");

    // Plain document: zero studio capabilities, so "Using" must NOT render.
    const plainDoc = {
      scenes: [{ id: "s1", width: 1920, height: 1080, duration: 5, layers: [{ id: "l1", type: "text", text: "Hello" }] }],
    };
    const plainHtml = renderToStaticMarkup(
      React.createElement(BriefScreen, {
        data: BASE_DATA,
        brief: EMPTY_BRIEF,
        document: plainDoc,
        onNote: () => {},
        onAddFiles: () => {},
        onReopen: () => {},
        onKeepAsking: () => {},
        onCancelRender: () => {},
      }),
    );
    assert.doesNotMatch(plainHtml, /brief-using/, "plain project never renders empty Using strip");

    // Studio document: 3D scene + crosshatch + beat sync.
    const studioDoc = {
      scenes: [
        {
          id: "s1",
          width: 1920,
          height: 1080,
          duration: 8,
          markers: [{ name: "song-drop-1", time: 2 }],
          layers: [
            { id: "l1", type: "script", script: 'import * as THREE from "three"; export default function setup() { return () => {}; }' },
            { id: "l2", type: "rectangle", fillStyle: "crosshatch", hatchGap: 12 },
          ],
        },
      ],
    };
    const studioHtml = renderToStaticMarkup(
      React.createElement(BriefScreen, {
        data: BASE_DATA,
        brief: { lines: [{ name: "message", label: "message", text: "Product launch reel", by: "you" }], replies: 1, confirmed: true },
        document: studioDoc,
        onNote: () => {},
        onAddFiles: () => {},
        onReopen: () => {},
        onKeepAsking: () => {},
        onCancelRender: () => {},
      }),
    );
    assert.match(studioHtml, /brief-using/);
    assert.match(studioHtml, />Using</);
    assert.match(studioHtml, />3D scene</);
    assert.match(studioHtml, />Hand-drawn</);
    assert.match(studioHtml, />Beat sync</);
    assert.match(studioHtml, />Message agent</);
    assert.doesNotMatch(studioHtml, /Note to the agent/);
    assert.doesNotMatch(studioHtml, />Rive animation</, "unused capabilities are not rendered");
  } finally {
    await vite.close();
  }
});

test("libraryRows surfaces studio entries cleanly for filtering, search, and agent notes", () => {
  const catalog = libraryCatalog();
  const studio = shownEntries(catalog, { kind: "studio" });
  assert.equal(studio.length, 12);
  assert.equal(studio[0].id, "studio:3d-scene");

  const found = shownEntries(catalog, { search: "rive" });
  assert.ok(found.some((entry) => entry.id === "studio:rive-animation"));

  const note = askNote(withAsk([], studio[0], 2), "add a subtle orbit");
  assert.equal(note, "From the library, use: studio 3d-scene on shot 2. add a subtle orbit");

  for (const entry of studio) {
    assert.equal(cleanLibraryText(entry.line), entry.line, `${entry.id} line is already clean plain English`);
    assert.equal(cleanLibraryText(entry.fits), entry.fits, `${entry.id} fits is already clean plain English`);
  }
});
