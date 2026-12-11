// Unit tests for dashboard formatting (format.js), top bar agent fallback (topbar.js),
// and person-facing library descriptions (libraryRows.js).
import assert from "node:assert/strict";
import { test } from "node:test";
import { libraryCatalog } from "../backend/agent/library-catalog.mjs";
import { callLine, callSummary } from "./dashboard/format.js";
import { cleanLibraryText } from "./dashboard/libraryRows.js";
import { agentChips } from "./dashboard/topbar.js";

test("callSummary parses JSON error payloads for every verb and never leaks raw JSON", () => {
  const outOfOrder = '{"error":"out_of_order","reason":"rough refused: finish the brief first via notes {action:\\"brief\\"}"}';
  assert.equal(callSummary({ verb: "notes", isError: true, summary: outOfOrder }), "rough refused: finish the brief first via notes");
  assert.equal(callLine({ verb: "notes", label: "Asked the rough stop", isError: true, summary: outOfOrder }), "Asked the rough stop, rough refused: finish the brief first via notes");

  // Non-edit verbs with error codes only, or truncated JSON payloads.
  assert.equal(callSummary({ verb: "project", isError: true, summary: '{"error":"not_found"}' }), "not found");
  assert.equal(callSummary({ verb: "render", isError: true, summary: '{"error":"busy","reason":"Another render is running...' }), "Another render is running...");
  assert.equal(callSummary({ verb: "check", isError: true, summary: '{"error":"bad_input","message":"Missing scene id {sceneId}"}' }), "Missing scene id");
  assert.equal(callSummary({ verb: "edit", isError: true, summary: '{"error":"locked","reason":"layer is held by another agent"}' }), "layer is held by another agent");

  // Embedded JSON inside a prefixed error string is also cleaned.
  assert.equal(callSummary({ verb: "notes", isError: true, summary: 'Refused: {"error":"out_of_order","reason":"Finish the brief first"}' }), "Refused: Finish the brief first");

  // Normal edit receipts keep their concise layer + revision format.
  assert.equal(callSummary({ verb: "edit", summary: '{"rev":3,"changed":["L1"]}', input: '{"ops":[{"op":"update_layer","layer":"headline"}]}' }), "headline → rev 3");
});

test("agentChips capitalizes the default fallback to Agent", () => {
  const now = Date.parse("2026-12-06T12:00:00Z");
  const at = new Date(now - 2000).toISOString();
  const data = {
    agents: [{ id: "a1", color: "#42c0b6", lastAt: at }, { id: "a2", name: "", color: "#5b9cf5", lastAt: at }],
    live: { latest: { a1: { phase: "start", at, label: "editing headline" }, a2: { phase: "start", at, label: "looking" } } },
  };
  assert.deepEqual(agentChips(data, now).map((chip) => chip.name), ["Agent", "Agent"]);
});

test("cleanLibraryText strips agent-only syntax across the entire library catalog", () => {
  assert.equal(cleanLibraryText("pulls back; reverse:true pulls back out of a part"), "pulls back; in reverse, it pulls back out of a part");
  assert.equal(cleanLibraryText('a screen recording from project {action:"record"}: make it read well'), "a screen recording from kino: make it read well");

  const catalog = libraryCatalog();
  for (const entry of catalog.entries) {
    const line = cleanLibraryText(entry.line);
    const fits = cleanLibraryText(entry.fits);
    assert.doesNotMatch(line, /\b[a-z_]+:(?:true|false)\b|[{}]/, `${entry.id} line leaked agent syntax: ${line}`);
    assert.doesNotMatch(fits, /\b[a-z_]+:(?:true|false)\b|[{}]/, `${entry.id} fits leaked agent syntax: ${fits}`);
  }
});
