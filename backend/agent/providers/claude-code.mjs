// Claude Code, started from the person's own install with their own login: `claude -p`.
//
// - Only kino's MCP server loads (--mcp-config with --strict-mcp-config), and only its tools are
//   allowed. `--tools ""` takes the built-in tools away (no shell, no file edits); with
//   tools "read" the file readers and the web tools stay.
// - A chat goes on with `--resume <session id>`, run in the same folder as its first turn.
// - `stream: true` prints one JSON line per event (stream-json), which readClaudeLine turns into
//   kino's turn events. Without it the answer is one JSON object whose `result` is the final message.
// - Signed in: `claude auth status` (its exit code and `loggedIn`; nothing else of its answer is
//   read or kept). kino reads no token or credential file.
import path from "node:path";
import { AGENT_APPS } from "../../../engine/agentApps.js";
import { isSignedOutText, parseJsonObject, UNKNOWN_COMMAND } from "./output.mjs";

export const READ_TOOLS = Object.freeze(["Read", "Glob", "Grep", "WebSearch", "WebFetch"]);

/** The arguments of one turn. `folder` holds mcp.json; `session` continues a chat. */
export function claudeArgs({ prompt, folder, session = null, model = null, tools = "kino", stream = false }) {
  const read = tools === "read";
  return [
    "-p", prompt,
    ...(session ? ["--resume", session] : []),
    "--mcp-config", path.join(folder, "mcp.json"), "--strict-mcp-config",
    "--tools", read ? READ_TOOLS.join(",") : "",
    "--allowedTools", ["mcp__kino", ...(read ? READ_TOOLS : [])].join(","),
    ...(model ? ["--model", model] : []),
    ...(stream ? ["--output-format", "stream-json", "--verbose", "--include-partial-messages"] : ["--output-format", "json"]),
  ];
}

const textOf = (content) => (Array.isArray(content) ? content.filter((part) => part?.type === "text").map((part) => part.text).join("") : "");

/**
 * One stream-json line (parsed) as kino turn events:
 *   {type:"session", id} · {type:"words", text} (a piece of a message) · {type:"said", text}
 *   (the finished message) · {type:"tool", name} · {type:"end", ok, text, error}
 */
export function readClaudeLine(line) {
  if (line?.type === "system" && line.subtype === "init" && line.session_id) return [{ type: "session", id: line.session_id }];
  if (line?.type === "stream_event") {
    const delta = line.event?.type === "content_block_delta" ? line.event.delta : null;
    return delta?.type === "text_delta" && delta.text ? [{ type: "words", text: delta.text }] : [];
  }
  if (line?.type === "assistant") {
    const content = line.message?.content ?? [];
    const text = textOf(content);
    return [
      ...(text.trim() ? [{ type: "said", text }] : []),
      ...content.filter((part) => part?.type === "tool_use").map((part) => ({ type: "tool", name: String(part.name ?? "") })),
    ];
  }
  if (line?.type === "result") {
    const ok = line.is_error !== true && line.subtype === "success";
    const text = typeof line.result === "string" ? line.result : "";
    return [{ type: "end", ok, text: ok ? text : "", error: ok ? null : text || String(line.subtype ?? "error").replace(/_/g, " ") }];
  }
  return [];
}

/** Signed in, from `claude auth status`: true, false, or null when it did not say. */
async function checkSignedIn({ program, env, run }) {
  const { code, out } = await run(program, ["auth", "status"], { env });
  if (UNKNOWN_COMMAND.test(out)) return null;
  const parsed = parseJsonObject(out);
  if (parsed && typeof parsed.loggedIn === "boolean") return parsed.loggedIn;
  if (isSignedOutText(out)) return false;
  if (code === 1) return false;
  if (code === 0 && /\blogged in\b|\bauthenticated\b/i.test(out)) return true;
  return null;
}

/** Claude Code behind the adapter seam (providers/index.mjs). */
export const adapter = Object.freeze({
  meta: AGENT_APPS["claude-code"],
  command: ({ program, prompt, folder, session, model, tools, stream }) => ({ program, args: claudeArgs({ prompt, folder, session, model, tools, stream }), env: {}, files: [] }),
  readLine: readClaudeLine,
  checkSignedIn,
});
