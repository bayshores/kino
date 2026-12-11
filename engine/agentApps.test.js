// The agent app catalog (engine/agentApps.js): one list every layer reads.
import test from "node:test";
import assert from "node:assert/strict";
import { ACP_SERVER, agentApp, AGENT_APP_KINDS, AGENT_APP_LIST, AGENT_APPS, matchAgentAppKind } from "./agentApps.js";

test("the catalog lists claude-code, codex and agy in order, each with every field and frozen", () => {
  assert.deepEqual(AGENT_APP_KINDS, ["claude-code", "codex", "agy"]);
  assert.deepEqual(AGENT_APP_LIST.map((app) => app.kind), AGENT_APP_KINDS);
  for (const app of AGENT_APP_LIST) {
    assert.equal(AGENT_APPS[app.kind], app);
    for (const field of ["kind", "label", "program", "variable", "signIn", "installUrl", "tools"]) assert.equal(typeof app[field], "string", `${app.kind}.${field}`);
    assert.match(app.installUrl, /^https:\/\//);
    assert.match(app.variable, /^KINO_[A-Z]+$/);
    assert.ok(Object.isFrozen(app) && Object.isFrozen(app.clientWords));
  }
  assert.ok(Object.isFrozen(AGENT_APP_LIST) && Object.isFrozen(AGENT_APPS) && Object.isFrozen(AGENT_APP_KINDS));
  assert.equal(AGENT_APPS.agy.tools, `mcp_${ACP_SERVER}_*`);
  assert.deepEqual([AGENT_APPS["claude-code"].signIn, AGENT_APPS.codex.signIn, AGENT_APPS.agy.signIn], ["claude auth login", "codex login", "agy"]);
});

test("agentApp answers only kino's own kinds, never a prototype key", () => {
  assert.equal(agentApp("codex").label, "Codex");
  for (const kind of ["evil", "toString", "__proto__", "", null, undefined, 42]) assert.equal(agentApp(kind), null);
});

test("matchAgentAppKind reads an MCP client's name as the app it is, or null", () => {
  assert.equal(matchAgentAppKind("claude-code"), "claude-code");
  assert.equal(matchAgentAppKind("Claude Desktop"), "claude-code");
  assert.equal(matchAgentAppKind("codex-mcp-client"), "codex");
  assert.equal(matchAgentAppKind("agy"), "agy");
  assert.equal(matchAgentAppKind("Antigravity"), "agy");
  for (const name of ["cli", "cursor-vscode", "", null, undefined, "agyx"]) assert.equal(matchAgentAppKind(name), null);
});
