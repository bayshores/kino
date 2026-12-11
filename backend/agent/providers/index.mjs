// The agent apps kino can start from the person's own installs, with the person's own login.
// kino shows no login of its own and reads no token or credential file: each app is started as
// the program it is, and signs itself in the way it always does.
//
// One turn of any of them is one process that prints JSON lines:
//   turnCommand(kind, options) → {program, args, env, files} (the files go in the agent's folder)
//   createTurnReader(kind)     → turns what the process prints into kino's turn events:
//     {type:"session", id}          the chat's id at the agent app (the next turn continues it)
//     {type:"words", text}          a piece of a message, as it is written
//     {type:"said", text}           a finished message
//     {type:"tool", name}           a tool call began
//     {type:"end", ok, text, error} the turn's end: the final message, or one sentence why it failed
import path from "node:path";
import { fileURLToPath } from "node:url";
import { claudeArgs, readClaudeLine } from "./claude-code.mjs";
import { codexArgs, readCodexLine } from "./codex.mjs";
import { ACP_SERVER } from "./acp.mjs";

export const ACP_RUN = path.join(path.dirname(fileURLToPath(import.meta.url)), "acp-run.mjs");

// `tools`: how the agent is told to name kino's tools. `signIn`: the command that signs it in.
// `installUrl`: official installation page shown when the app is not installed yet.
export const PROVIDERS = Object.freeze({
  "claude-code": Object.freeze({
    kind: "claude-code",
    label: "Claude Code",
    program: "claude",
    variable: "KINO_CLAUDE",
    signIn: "claude auth login",
    installUrl: "https://code.claude.com/docs/en/overview",
    tools: "mcp__kino__*",
  }),
  codex: Object.freeze({
    kind: "codex",
    label: "Codex",
    program: "codex",
    variable: "KINO_CODEX",
    signIn: "codex login",
    installUrl: "https://github.com/openai/codex",
    tools: "the tools of the kino MCP server",
  }),
  agy: Object.freeze({
    kind: "agy",
    label: "Antigravity",
    program: "agy",
    variable: "KINO_AGY",
    signIn: "agy",
    installUrl: "https://antigravity.google/download",
    tools: `mcp_${ACP_SERVER}_*`,
  }),
});
export const PROVIDER_KINDS = Object.freeze(Object.keys(PROVIDERS));

const SIGNED_OUT_TEXT = /not (logged|signed) in|logged out|log ?in required|please (run )?.{0,40}log ?in|sign in to|unauthori[sz]ed|unauthenticated|authentication|invalid api key|no credentials|credentials?\b|\b401\b/i;

/** True when agent output indicates the app is signed out or missing authentication. */
export const isSignedOutText = (text) => SIGNED_OUT_TEXT.test(String(text ?? ""));

/**
 * The command of one turn.
 * - program: the agent app's program on this computer
 * - folder: the agent's folder (mcp.json, work/, last.txt); files this returns are written there
 * - mcp: kino's MCP server for this agent {command, args, env}
 * - node: {command, env} that runs a kino script (Electron in node mode in the desktop app)
 * - session: the chat to continue, model, tools ("kino", or "read" for files and web search too)
 * - stream: print events as they happen (a chat) instead of one answer at the end
 */
export function turnCommand(kind, { program, prompt, folder, mcp, node = { command: process.execPath, env: {} }, session = null, model = null, tools = "kino", stream = false }) {
  if (kind === "claude-code") return { program, args: claudeArgs({ prompt, folder, session, model, tools, stream }), env: {}, files: [] };
  if (kind === "codex") return { program, args: codexArgs({ prompt, folder, mcp, session, model, tools, stream }), env: {}, files: [] };
  if (kind === "agy") {
    // The prompt goes in a private file, not on a command line; acp-run.mjs talks to `agy acp`.
    const turn = { program, args: ["acp"], cwd: path.join(folder, "work"), mcp, prompt, session, model, tools, label: PROVIDERS.agy.label, last: path.join(folder, "last.txt") };
    return { program: node.command, args: [ACP_RUN, path.join(folder, "turn.json")], env: node.env ?? {}, files: [{ name: "turn.json", text: JSON.stringify(turn) }] };
  }
  throw new Error(`kino cannot start "${kind}".`);
}

const EVENT_TYPES = ["session", "words", "said", "tool", "problem", "end"];
const READERS = { "claude-code": readClaudeLine, codex: readCodexLine, agy: (line) => (EVENT_TYPES.includes(line?.type) ? [line] : []) };
const NOISE_KEPT = 2000;

/** One plain sentence about why an agent app stopped, from what it printed last. */
export function failureWords(kind, output, code = null) {
  const { label, signIn } = PROVIDERS[kind] ?? { label: "Your agent", signIn: "" };
  const text = String(output ?? "");
  const line = text.split("\n").map((entry) => entry.trim()).filter(Boolean).at(-1) ?? "";
  if (isSignedOutText(text)) {
    return `${label} is not signed in. Run ${signIn} in a terminal, then try again.`;
  }
  if (/unknown (option|argument|flag)|unexpected argument|unrecognized (option|argument|subcommand)/i.test(text)) return `Your ${label} is too old for kino. Update it, then try again.`;
  if (/no conversation found|(session|thread|conversation).{0,40}not found/i.test(text)) return `${label} could not find this chat.`;
  if (/rate limit|usage limit|quota|\b429\b/i.test(text)) return `${label} reached your plan's limit. Try again later.`;
  const said = line.replace(/[^\p{L}\p{N}\p{P}\p{Zs}]/gu, "").slice(0, 160);
  return said ? `${label} stopped: ${said.replace(/[.!?]?$/, ".")}` : `${label} stopped${code == null ? "" : ` (exit code ${code})`}.`;
}

/**
 * Reads what one turn's process prints. push(chunk) answers the events in it; finish({code,
 * errors}) answers the events of the process's end: always exactly one "end" per turn, with the
 * final message (the last thing the agent said) or a plain sentence why it failed.
 */
export function createTurnReader(kind) {
  const read = READERS[kind];
  if (!read) throw new Error(`kino cannot read "${kind}".`);
  let buffer = "";
  let noise = "";
  let lastSaid = "";
  let problem = "";
  let ended = false;

  // Why a turn failed, as one sentence. A sentence that already names the app is kept as it is.
  function sentence(event) {
    if (event.signedOut) return failureWords(kind, "not signed in");
    const error = String(event.error || problem || "");
    return error.startsWith(PROVIDERS[kind].label) ? error : failureWords(kind, error);
  }

  function shaped(events) {
    const out = [];
    for (const event of events) {
      if (event.type === "said") lastSaid = event.text;
      if (event.type === "problem") problem = event.text;
      if (event.type !== "end") { out.push(event); continue; }
      if (ended) continue;
      ended = true;
      out.push(event.ok ? { type: "end", ok: true, text: event.text || lastSaid, error: null } : { type: "end", ok: false, text: "", error: sentence(event) });
    }
    return out;
  }

  return {
    push(chunk) {
      buffer += chunk;
      const events = [];
      for (let end = buffer.indexOf("\n"); end >= 0; end = buffer.indexOf("\n")) {
        const line = buffer.slice(0, end).trim();
        buffer = buffer.slice(end + 1);
        if (!line) continue;
        let parsed = null;
        try { parsed = JSON.parse(line); } catch { noise = `${noise}\n${line}`.slice(-NOISE_KEPT); }
        if (parsed) events.push(...read(parsed));
      }
      return shaped(events);
    },
    finish({ code = 0, errors = "" } = {}) {
      const rest = buffer.trim() ? this.push("\n") : [];
      if (ended) return rest;
      const ok = code === 0;
      return [...rest, ...shaped([{ type: "end", ok, text: lastSaid, error: ok ? null : problem || String(errors).trim() || noise.trim() || `exit code ${code}` }])];
    },
  };
}
