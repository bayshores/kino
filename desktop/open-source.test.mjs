import assert from "node:assert/strict";
import test from "node:test";
import { isAllowedSourceUrl, openSource } from "./open-source.mjs";

function fakeShell() {
  const opened = [];
  return { opened, openExternal: async (url) => { opened.push(url); } };
}

test("openSource allows trusted HTTPS reference and sound source hosts", async () => {
  const shell = fakeShell();
  const allowed = [
    "https://www.youtube.com/watch?v=tgEWNHVbk3U",
    "https://youtu.be/tgEWNHVbk3U",
    "https://openverse.org/audio/7c4c9d34-1234-4567-89ab-cdef01234567",
    "https://www.openverse.org/audio/123",
    "https://freesound.org/people/creator/sounds/12345/",
    "https://www.freesound.org/s/12345/",
    "https://cdn.freesound.org/previews/12/12345_1-hq.mp3",
    "https://archive.org/details/sample-sound-effect",
    "https://www.archive.org/details/sample-sound-effect",
    "https://commons.wikimedia.org/wiki/File:Camera_shutter.ogg",
    "https://upload.wikimedia.org/wikipedia/commons/a/ab/Camera_shutter.ogg",
  ];

  for (const url of allowed) {
    assert.equal(isAllowedSourceUrl(url), true, url);
    assert.deepEqual(await openSource({ shell, trusted: true, url }), { ok: true }, url);
  }
  assert.deepEqual(shell.opened, allowed);
});

test("openSource enforces HTTPS, exact hostnames, no credentials, no custom ports, and trusted sender", async () => {
  const shell = fakeShell();
  const refused = [
    "http://openverse.org/audio/123",
    "http://freesound.org/s/12345/",
    "http://archive.org/details/sample",
    "http://commons.wikimedia.org/wiki/File:Click.ogg",
    "https://freesound.org.evil.example/s/12345/",
    "https://evilfreesound.org/s/12345/",
    "https://archive.org.evil.example/details/x",
    "https://en.wikipedia.org/wiki/Sound_effect",
    "https://user:pass@freesound.org/s/12345/",
    "https://freesound.org:8443/s/12345/",
    "file:///etc/passwd",
    "javascript:alert(1)",
    "",
    null,
    42,
  ];

  for (const url of refused) {
    assert.equal(isAllowedSourceUrl(url), false, String(url));
    assert.equal((await openSource({ shell, trusted: true, url })).ok, false, String(url));
  }

  assert.deepEqual(
    await openSource({ shell, trusted: false, url: "https://freesound.org/s/12345/" }),
    { ok: false, error: "This request is not allowed." },
  );
  assert.deepEqual(shell.opened, []);
});
