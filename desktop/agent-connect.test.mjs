import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { openAgentLink, openAgentSignIn, openInstallPage, openSystemSettings } from "./agent-connect.mjs";

function fakeShell(automated = false) {
  const opened = [];
  return {
    automated,
    opened,
    openExternal: async (url) => {
      if (automated) throw new Error("kino runs under automation, so nothing opens outside the app.");
      opened.push(url);
    },
  };
}

test("openInstallPage only opens official install pages for the three known agent apps", async () => {
  const shell = fakeShell();
  assert.deepEqual(await openInstallPage({ shell, trusted: true, kind: "claude-code" }), { ok: true });
  assert.deepEqual(await openInstallPage({ shell, trusted: true, kind: "codex" }), { ok: true });
  assert.deepEqual(await openInstallPage({ shell, trusted: true, kind: "agy" }), { ok: true });
  assert.deepEqual(shell.opened, [
    "https://code.claude.com/docs/en/overview",
    "https://github.com/openai/codex",
    "https://antigravity.google/download",
  ]);
  assert.equal((await openInstallPage({ shell, trusted: true, kind: "evil" })).ok, false);
  assert.equal((await openInstallPage({ shell, trusted: false, kind: "claude-code" })).ok, false);
  assert.equal((await openInstallPage({ shell: fakeShell(true), trusted: true, kind: "claude-code" })).ok, false);
});

test("openSystemSettings only opens allowlisted macOS settings panes", async () => {
  const shell = fakeShell();
  assert.deepEqual(await openSystemSettings({ shell, trusted: true, pane: "screen-recording", platform: "darwin" }), { ok: true });
  assert.deepEqual(shell.opened, ["x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"]);
  assert.equal((await openSystemSettings({ shell, trusted: true, pane: "screen-recording", platform: "linux" })).ok, false);
  assert.equal((await openSystemSettings({ shell, trusted: true, pane: "other", platform: "darwin" })).ok, false);
  assert.equal((await openSystemSettings({ shell, trusted: false, pane: "screen-recording", platform: "darwin" })).ok, false);
});

test("openAgentSignIn writes an allowlisted private command script and never runs under automation", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "kino-signin-"));
  try {
    const launched = [];
    const ok = await openAgentSignIn({
      shell: fakeShell(false),
      trusted: true,
      kind: "claude-code",
      scriptDir: dir,
      platform: "darwin",
      launchTerminal: async (scriptPath) => { launched.push(scriptPath); },
    });
    assert.deepEqual(ok, { ok: true });
    assert.equal(launched.length, 1);
    assert.equal(path.basename(launched[0]), "sign-in-claude-code.command");
    assert.equal((await stat(launched[0])).mode & 0o777, 0o700);
    const body = await readFile(launched[0], "utf8");
    assert.ok(body.includes("\nclaude auth login\n"), "runs exact allowlisted command");
    assert.equal(body.includes("\u2014"), false, "no em dashes in generated script");

    assert.equal((await openAgentSignIn({ shell: fakeShell(true), trusted: true, kind: "claude-code", scriptDir: dir, platform: "darwin" })).ok, false);
    assert.equal((await openAgentSignIn({ shell: fakeShell(false), trusted: false, kind: "claude-code", scriptDir: dir, platform: "darwin" })).ok, false);
    assert.equal((await openAgentSignIn({ shell: fakeShell(false), trusted: true, kind: "claude-code; rm -rf /", scriptDir: dir, platform: "darwin" })).ok, false);
    assert.equal((await openAgentSignIn({ shell: fakeShell(false), trusted: true, kind: "codex", scriptDir: dir, platform: "linux" })).ok, false);
    assert.equal((await openAgentLink({ shell: fakeShell(false), trusted: false, url: "cursor://anysphere.cursor-deeplink/mcp/install?x=1" })).ok, false);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
