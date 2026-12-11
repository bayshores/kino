// Antigravity, started from the person's own install with their own login: `agy acp`.
//
// - Antigravity speaks the Agent Client Protocol over stdin and stdout instead of printing one
//   JSON line per event, so a turn runs acp-run.mjs, which does the talking and prints kino's turn
//   events (claude-code.mjs lists them). The prompt goes in a private turn.json file, never on a
//   command line.
// - Signed in: an ACP session/new, which answers "authentication required" when signed out. No
//   prompt is sent, so nothing is spent. kino reads no token or credential file.
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { AGENT_APPS } from "../../../engine/agentApps.js";
import { AcpError, createAcpConnection } from "./acp.mjs";
import { isSignedOutText } from "./output.mjs";

export const ACP_RUN = path.join(path.dirname(fileURLToPath(import.meta.url)), "acp-run.mjs");

const ACP_CHECK_MS = 10_000;
const AUTH_REQUIRED = -32000;
const EVENT_TYPES = ["session", "words", "said", "tool", "problem", "end"];

/** One turn: acp-run.mjs (run by `node`) reads turn.json, written to the agent's folder. */
function command({ program, prompt, folder, mcp, node, session, model, tools }) {
  const turn = { program, args: ["acp"], cwd: path.join(folder, "work"), mcp, prompt, session, model, tools, label: AGENT_APPS.agy.label, last: path.join(folder, "last.txt") };
  return { program: node.command, args: [ACP_RUN, path.join(folder, "turn.json")], env: node.env ?? {}, files: [{ name: "turn.json", text: JSON.stringify(turn) }] };
}

// acp-run.mjs already prints kino's turn events: only those are kept.
const readLine = (line) => (EVENT_TYPES.includes(line?.type) ? [line] : []);

/** True when an ACP session opens, false when it answers "authentication required", null when it did not say. */
export function acpSignedIn(program, { env, cwd }) {
  return new Promise((resolve) => {
    let child;
    try { child = spawn(program, ["acp"], { cwd, env, stdio: ["pipe", "pipe", "pipe"] }); } catch { resolve(null); return; }
    let settled = false;
    let stderr = "";
    const done = (answer) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      connection.close();
      try { child.kill("SIGTERM"); } catch { /* already gone */ }
      resolve(answer);
    };
    const timer = setTimeout(() => done(null), ACP_CHECK_MS);
    child.stderr?.setEncoding("utf8");
    child.stderr?.on("data", (chunk) => { stderr = `${stderr}${chunk}`.slice(-4096); });
    child.once("error", () => done(null));
    child.stdin.on("error", () => {});
    const connection = createAcpConnection({ input: child.stdin, output: child.stdout });
    (async () => {
      const hello = await connection.request("initialize", { protocolVersion: 1, clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false }, clientInfo: { name: "kino", version: "1" } });
      const session = await connection.request("session/new", { cwd, mcpServers: [] });
      if (hello?.agentCapabilities?.sessionCapabilities?.close && session?.sessionId) await connection.request("session/close", { sessionId: session.sessionId }).catch(() => {});
      return true;
    })().then(done, (error) => {
      const authError = (error instanceof AcpError && (error.code === AUTH_REQUIRED || isSignedOutText(error.message)))
        || isSignedOutText(stderr);
      done(authError ? false : null);
    });
  });
}

/** Antigravity behind the adapter seam (providers/index.mjs). `acp` replaces the ACP check in tests. */
export const adapter = Object.freeze({
  meta: AGENT_APPS.agy,
  command,
  readLine,
  checkSignedIn: ({ program, env, cwd, acp = acpSignedIn }) => acp(program, { env, cwd }),
});
