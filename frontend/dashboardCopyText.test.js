import test from "node:test";
import assert from "node:assert/strict";
import { copyText } from "./dashboard/copyText.js";

test("copyText uses the trusted desktop bridge when available", async () => {
  const calls = [];
  const ok = await copyText("http://127.0.0.1:51905/?project=demo#share=abc", {
    window: { kinoDesktop: { copyText: async (text) => { calls.push(text); return { ok: true }; } } },
  });
  assert.equal(ok, true);
  assert.deepEqual(calls, ["http://127.0.0.1:51905/?project=demo#share=abc"]);
});

test("copyText falls back to navigator.clipboard when desktop bridge is absent or declined", async () => {
  const calls = [];
  const ok = await copyText("kino setup", {
    window: { kinoDesktop: { copyText: async () => ({ ok: false }) } },
    navigator: { clipboard: { writeText: async (text) => { calls.push(text); } } },
  });
  assert.equal(ok, true);
  assert.deepEqual(calls, ["kino setup"]);
});

test("copyText falls back to a temporary textarea and execCommand when clipboard API rejects", async () => {
  let focused = 0;
  let selected = 0;
  let removed = 0;
  let copiedValue = "";
  const previous = { focus: () => { focused += 1; } };
  const area = {
    value: "",
    style: {},
    setAttribute() {},
    focus() {},
    select() { selected += 1; },
    setSelectionRange() {},
    remove() { removed += 1; },
  };
  const ok = await copyText("fallback link", {
    navigator: { clipboard: { writeText: async () => { throw new Error("NotAllowedError"); } } },
    document: {
      activeElement: previous,
      body: { appendChild(node) { copiedValue = node.value; } },
      createElement: () => area,
      execCommand: (cmd) => cmd === "copy",
    },
  });
  assert.equal(ok, true);
  assert.equal(copiedValue, "fallback link");
  assert.equal(selected, 1);
  assert.equal(removed, 1);
  assert.equal(focused, 1);
});

test("copyText returns false for empty text or unavailable clipboard", async () => {
  assert.equal(await copyText("", {}), false);
  assert.equal(await copyText("hello", {}), false);
});
