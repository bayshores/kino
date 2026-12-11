import test from "node:test";
import assert from "node:assert/strict";
import { allowClipboardPermission, CLIPBOARD_MAX_CHARS, installClipboard } from "../desktop/clipboard.mjs";

test("clipboard bridge only writes valid text from trusted open windows", () => {
  let handler;
  let closing = false;
  const written = [];
  const clipboard = { writeText: (value) => written.push(value) };
  installClipboard({
    ipcMain: { handle: (channel, callback) => { assert.equal(channel, "kino:copy-text"); handler = callback; } },
    clipboard,
    trustedSender: (event) => event.trusted === true,
    isClosing: () => closing,
  });

  assert.equal(handler({ trusted: false }, "http://127.0.0.1:5000/?project=a").ok, false);
  assert.equal(handler({ trusted: true }, "").ok, false);
  assert.equal(handler({ trusted: true }, null).ok, false);
  assert.equal(handler({ trusted: true }, "x".repeat(CLIPBOARD_MAX_CHARS + 1)).ok, false);

  assert.equal(handler({ trusted: true }, "http://127.0.0.1:5000/?project=a#share=123").ok, true);
  closing = true;
  assert.equal(handler({ trusted: true }, "after-close").ok, false);
  assert.deepEqual(written, ["http://127.0.0.1:5000/?project=a#share=123"]);
});

test("clipboard permission allows sanitized write only for the local app origin", () => {
  const origin = "http://127.0.0.1:51905";
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", `${origin}/?project=demo`, origin), true);
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", origin, origin), true);
  assert.equal(allowClipboardPermission("clipboard-read", `${origin}/?project=demo`, origin), false);
  assert.equal(allowClipboardPermission("media", `${origin}/?project=demo`, origin), false);
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", "http://127.0.0.1:9999/", origin), false);
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", "https://example.com/", origin), false);
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", `${origin}/`, ""), false);
});
