// Codex, started from the person's own install with their own login: `codex exec`.
//
// - kino's MCP server is given for this run only (-c mcp_servers.kino…, which also replaces a
//   `kino` server in the person's own config), with its tools approved (`codex exec` cannot ask).
// - The sandbox is read-only. With tools "kino" the shell tool is off (--disable shell_tool), so
//   Codex has kino's tools and nothing that runs commands; with tools "read" the shell stays, in
//   the read-only sandbox, so it can read files.
// - A chat goes on with `codex exec resume <session id> <prompt>`.
// - `stream: true` prints one JSON line per event (--json), which readCodexLine turns into kino's
//   turn events. The final message is also written to <folder>/last.txt (-o).
// - Signed in: `codex login status` (its exit code). kino reads no token or credential file.
import path from "node:path";
import { AGENT_APPS } from "../../../engine/agentApps.js";
import { isSignedOutText, UNKNOWN_COMMAND } from "./output.mjs";

const tomlString = (text) => JSON.stringify(String(text));
const tomlTable = (values) => `{${Object.entries(values).map(([key, value]) => `${key}=${tomlString(value)}`).join(",")}}`;

/** The arguments of one turn. `mcp` is kino's MCP server {command, args, env}; `session` continues a chat. */
export function codexArgs({ prompt, folder, mcp, session = null, model = null, tools = "kino", stream = false }) {
  const settings = [
    `mcp_servers.kino.command=${tomlString(mcp.command)}`,
    `mcp_servers.kino.args=[${mcp.args.map(tomlString).join(",")}]`,
    ...(Object.keys(mcp.env ?? {}).length ? [`mcp_servers.kino.env=${tomlTable(mcp.env)}`] : []),
    'mcp_servers.kino.default_tools_approval_mode="approve"',
    'sandbox_mode="read-only"',
  ];
  const options = [
    "--skip-git-repo-check", "-o", path.join(folder, "last.txt"),
    ...settings.flatMap((setting) => ["-c", setting]),
    ...(tools === "read" ? [] : ["--disable", "shell_tool"]),
    ...(model ? ["-m", model] : []),
    ...(stream ? ["--json"] : []),
  ];
  // `resume` takes no -C: the turn runs in the folder kino starts it in (the chat's work folder).
  return session ? ["exec", "resume", ...options, session, prompt] : ["exec", "-C", path.join(folder, "work"), ...options, prompt];
}

const TOOL_NAMES = { command_execution: "shell", web_search: "web search", file_change: "file change" };

/** One --json line (parsed) as kino turn events (the shapes are listed in claude-code.mjs). */
export function readCodexLine(line) {
  if (line?.type === "thread.started" && line.thread_id) return [{ type: "session", id: line.thread_id }];
  const item = line?.item;
  if (line?.type === "item.completed" && item?.type === "agent_message" && String(item.text ?? "").trim()) return [{ type: "said", text: item.text }];
  if (line?.type === "item.started" && item?.type === "mcp_tool_call") return [{ type: "tool", name: `${item.server}.${item.tool}` }];
  if (line?.type === "item.started" && TOOL_NAMES[item?.type]) return [{ type: "tool", name: TOOL_NAMES[item.type] }];
  if (line?.type === "turn.completed") return [{ type: "end", ok: true, text: "", error: null }];
  if (line?.type === "turn.failed") return [{ type: "end", ok: false, text: "", error: String(line.error?.message ?? "the turn failed") }];
  // A top-level error line comes before the process ends with a failure code.
  if (line?.type === "error" && line.message) return [{ type: "problem", text: String(line.message) }];
  return [];
}

/** Signed in, from `codex login status`: true, false, or null when it did not say. */
async function checkSignedIn({ program, env, run }) {
  const { code, out } = await run(program, ["login", "status"], { env });
  if (code == null || UNKNOWN_COMMAND.test(out)) return null;
  if (isSignedOutText(out)) return false;
  return code === 0;
}

/** Codex behind the adapter seam (providers/index.mjs). */
export const adapter = Object.freeze({
  meta: AGENT_APPS.codex,
  command: ({ program, prompt, folder, mcp, session, model, tools, stream }) => ({ program, args: codexArgs({ prompt, folder, mcp, session, model, tools, stream }), env: {}, files: [] }),
  readLine: readCodexLine,
  checkSignedIn,
});
