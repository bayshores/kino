import assert from "node:assert/strict";
import test from "node:test";
import { isEditorUrl, serviceRequestAllowed } from "./navigation.mjs";

const origin = "http://127.0.0.1:4781";

test("isEditorUrl rejects /api routes so downloads and 404 JSON cannot open or replace windows", () => {
  for (const url of [
    `${origin}/api`,
    `${origin}/api/`,
    `${origin}/api/health`,
    `${origin}/api/dashboard/renders/R1/file`,
    `${origin}/api/dashboard/renders/R1/file?download=1`,
    `${origin}/api/media/clip.mp4`,
    `${origin}//api/dashboard/renders/R1/file`,
    `${origin}/API/dashboard/snapshot`,
    `${origin}/projects/../api/dashboard/renders/R1/file`,
  ]) {
    assert.equal(isEditorUrl(url, origin), false, `API URL must be rejected: ${url}`);
  }
});

test("isEditorUrl keeps editor pages and about:blank allowed while blocking foreign or missing origins", () => {
  assert.equal(isEditorUrl(`${origin}/`, origin), true);
  assert.equal(isEditorUrl(`${origin}/?project=abc`, origin), true);
  assert.equal(isEditorUrl(`${origin}/?project=abc&export=scene`, origin), true);
  assert.equal(isEditorUrl("about:blank", origin), true);

  assert.equal(isEditorUrl(`${origin}/`, ""), false);
  assert.equal(isEditorUrl(`${origin}/`, undefined), false);
  assert.equal(isEditorUrl("file:///Users/someone/Desktop/clip.mp4", origin), false);
  assert.equal(isEditorUrl("http://127.0.0.1:4782/", origin), false);
  assert.equal(isEditorUrl("https://example.com/", origin), false);
});

test("serviceRequestAllowed permits local file boot shell while guarding loopback ports", () => {
  assert.equal(serviceRequestAllowed("file:///Users/someone/kino/desktop/boot.html?theme=dark", null), true);
  assert.equal(serviceRequestAllowed(`${origin}/api/health`, null), false);
  assert.equal(serviceRequestAllowed(`${origin}/api/health`, origin), true);
});
