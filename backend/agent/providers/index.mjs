// The agent apps kino can start from the person's own installs, with the person's own login.
// kino shows no login of its own and reads no token or credential file: each app is started as
// the program it is, and signs itself in the way it always does.
//
// The apps themselves are listed once in engine/agentApps.js. Each has one adapter module here
// (claude-code.mjs, codex.mjs, agy.mjs) with the same interface:
//   meta                   its entry in engine/agentApps.js
//   command(options)       → {program, args, env, files} for one turn (the files go in the agent's folder)
//   readLine(parsed)       → kino's turn events from one JSON line the turn's process printed
//   checkSignedIn(context) → true, false, or null when the app did not say
// Adding a fourth app is one catalog entry and one adapter module.
//
// One turn of any of them is one process that prints JSON lines:
//   turnCommand(kind, options) → {program, args, env, files}
//   createTurnReader(kind)     → turns what the process prints into kino's turn events:
//     {type:"session", id}          the chat's id at the agent app (the next turn continues it)
//     {type:"words", text}          a piece of a message, as it is written
//     {type:"said", text}           a finished message
//     {type:"tool", name}           a tool call began
//     {type:"end", ok, text, error} the turn's end: the final message, or one sentence why it failed
import { AGENT_APP_KINDS, AGENT_APPS } from "../../../engine/agentApps.js";
import { adapter as claudeCode } from "./claude-code.mjs";
import { adapter as codex } from "./codex.mjs";
import { adapter as agy } from "./agy.mjs";
import { isSignedOutText } from "./output.mjs";

export { ACP_RUN } from "./agy.mjs";
export { isSignedOutText };

const ADAPTERS = Object.freeze({ [claudeCode.meta.kind]: claudeCode, [codex.meta.kind]: codex, [agy.meta.kind]: agy });
for (const kind of AGENT_APP_KINDS) if (!ADAPTERS[kind]) throw new Error(`engine/agentApps.js lists "${kind}" but no adapter starts it.`);

/** The agent apps by kind (engine/agentApps.js): label, program, variable, signIn, installUrl, tools. */
export const PROVIDERS = AGENT_APPS;
export const PROVIDER_KINDS = AGENT_APP_KINDS;

function adapterOf(kind, what) {
  const adapter = Object.hasOwn(ADAPTERS, kind) ? ADAPTERS[kind] : null;
  if (!adapter) throw new Error(`kino cannot ${what} "${kind}".`);
  return adapter;
}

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
  return adapterOf(kind, "start").command({ program, prompt, folder, mcp, node, session, model, tools, stream });
}

/**
 * Whether the app is signed in: true, false, or null when it did not say (it took too long, or is
 * too old to have the command). `context` is {program, env, cwd, run, acp}: `run(program, args,
 * {env})` answers {code, out}; `acp` replaces Antigravity's ACP check (tests).
 */
export function checkSignedIn(kind, context) {
  return adapterOf(kind, "check").checkSignedIn(context);
}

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
  const read = adapterOf(kind, "read").readLine;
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
