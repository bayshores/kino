// A small client for the Agent Client Protocol (ACP): JSON-RPC 2.0, one JSON object per line,
// over an agent program's stdin and stdout. Antigravity (`agy acp`) speaks it.
//
// One turn (runAcpTurn):
//   initialize → session/new {cwd, mcpServers} (or session/resume, else session/load, for a chat
//   that goes on) → session/prompt → the agent's session/update notifications → the prompt's
//   answer {stopReason}.
// While the turn runs the agent may ask session/request_permission. kino answers by itself:
// kino's own tools are allowed, with tools "read" so are reads, searches and fetches, and
// everything else is refused (mayRun). What the person already allowed in the agent app's own
// settings is not asked here, so it still runs.
import { ACP_SERVER } from "../../../engine/agentApps.js";

/** The name kino's MCP server has in an ACP session (engine/agentApps.js): not "kino", which the person's own config may use. */
export { ACP_SERVER };
const AUTH_REQUIRED = -32000;
const METHOD_NOT_FOUND = -32601;
const CHANGING_KINDS = ["execute", "edit", "delete", "move"];
const READING_KINDS = ["read", "search", "fetch"];
const LINE_LIMIT = 8 * 1024 * 1024;

export class AcpError extends Error {
  constructor(error) {
    super(String(error?.message ?? "the agent answered with an error"));
    this.code = error?.code ?? null;
    this.data = error?.data ?? null;
  }
}

/**
 * The connection. `input` is the agent's stdin (writable), `output` its stdout (readable).
 * `onNotification(method, params)` hears what the agent tells; `onRequest(method, params)`
 * answers what it asks (return the result, or throw an AcpError).
 */
export function createAcpConnection({ input, output, onNotification = () => {}, onRequest = async () => { throw new AcpError({ code: METHOD_NOT_FOUND, message: "not supported" }); } }) {
  const waiting = new Map();
  let nextId = 1;
  let buffer = "";
  let closed = false;

  const send = (message) => { if (!closed && input.writable) input.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`); };

  function close(reason = "the agent's connection closed") {
    if (closed) return;
    closed = true;
    for (const entry of waiting.values()) entry.reject(new AcpError({ message: reason }));
    waiting.clear();
  }

  async function received(message) {
    if (!message || typeof message !== "object") return;
    const isAnswer = message.id != null && !message.method;
    if (isAnswer) {
      const entry = waiting.get(message.id);
      waiting.delete(message.id);
      if (!entry) return;
      if (message.error) entry.reject(new AcpError(message.error));
      else entry.resolve(message.result ?? null);
      return;
    }
    if (typeof message.method !== "string") return;
    if (message.id == null) { onNotification(message.method, message.params ?? {}); return; }
    try {
      send({ id: message.id, result: (await onRequest(message.method, message.params ?? {})) ?? null });
    } catch (error) {
      send({ id: message.id, error: { code: error?.code ?? -32603, message: String(error?.message ?? error) } });
    }
  }

  output.setEncoding?.("utf8");
  output.on("data", (chunk) => {
    buffer += chunk;
    for (let end = buffer.indexOf("\n"); end >= 0; end = buffer.indexOf("\n")) {
      const line = buffer.slice(0, end).trim();
      buffer = buffer.slice(end + 1);
      if (!line) continue;
      try { received(JSON.parse(line)); } catch { /* not a protocol line (a log line on stdout) */ }
    }
    if (buffer.length > LINE_LIMIT) buffer = "";
  });
  output.on("close", () => close());

  return {
    request(method, params = {}) {
      if (closed) return Promise.reject(new AcpError({ message: "the agent's connection closed" }));
      const id = nextId++;
      return new Promise((resolve, reject) => { waiting.set(id, { resolve, reject }); send({ id, method, params }); });
    },
    notify: (method, params = {}) => send({ method, params }),
    close,
  };
}

/** True when kino lets the agent run this tool call (the `toolCall` of session/request_permission). */
export function mayRun(toolCall, tools = "kino", server = ACP_SERVER) {
  const kind = String(toolCall?.kind ?? "other");
  const ours = new RegExp(`(^|[\\s"'\`(])(mcp_{1,2})?${server}(_{1,2}|[.:/])[A-Za-z]`);
  // A command line or a file path can hold any words, so kino's name counts only on other kinds.
  if (!CHANGING_KINDS.includes(kind) && !READING_KINDS.includes(kind) && ours.test(`${toolCall?.name ?? ""} ${toolCall?.title ?? ""}`)) return true;
  return tools === "read" && READING_KINDS.includes(kind);
}

// The answer to session/request_permission: the agent's own option of the kind kino chose.
function permissionAnswer(params, tools) {
  const options = Array.isArray(params?.options) ? params.options : [];
  const wanted = mayRun(params?.toolCall, tools) ? ["allow_once", "allow_always"] : ["reject_once", "reject_always"];
  const option = wanted.map((kind) => options.find((entry) => entry?.kind === kind)).find(Boolean);
  return { outcome: option ? { outcome: "selected", optionId: option.optionId } : { outcome: "cancelled" } };
}

const STOP_WORDS = {
  cancelled: "stopped",
  refusal: "refused the request",
  max_tokens: "ran out of room in this chat",
  max_turn_requests: "reached its limit of steps for one turn",
};

/**
 * Runs one turn on `connection`. `emit(event)` gets kino's turn events (claude-code.mjs lists
 * them). Returns {ok, text, error, session, signedOut}. `control.cancel` is set to a function that
 * asks the agent to stop the turn.
 */
export async function runAcpTurn({ connection, cwd, mcp, prompt, session = null, model = null, label = "The agent", emit = () => {}, control = {} }) {
  let text = "";
  let last = "";
  let live = false;
  const flush = () => {
    if (text.trim()) { last = text; emit({ type: "said", text }); }
    text = "";
  };
  control.update = (update) => {
    // A loaded chat replays its old messages before session/load answers: those are not this turn.
    if (!live) return;
    if (update?.sessionUpdate === "agent_message_chunk" && update.content?.type === "text" && update.content.text) {
      text += update.content.text;
      emit({ type: "words", text: update.content.text });
    } else if (update?.sessionUpdate === "tool_call") {
      flush();
      emit({ type: "tool", name: String(update.name ?? update.title ?? update.kind ?? "tool") });
    }
  };
  const failed = (error, extra = {}) => ({ ok: false, text: "", error, session, ...extra });
  try {
    const hello = await connection.request("initialize", {
      protocolVersion: 1,
      clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
      clientInfo: { name: "kino", version: "1" },
    });
    const can = hello?.agentCapabilities ?? {};
    const mcpServers = [{ name: ACP_SERVER, command: mcp.command, args: mcp.args ?? [], env: Object.entries(mcp.env ?? {}).map(([name, value]) => ({ name, value: String(value) })) }];
    let opened = null;
    if (session && can.sessionCapabilities?.resume) opened = await connection.request("session/resume", { sessionId: session, cwd, mcpServers });
    else if (session && can.loadSession) opened = await connection.request("session/load", { sessionId: session, cwd, mcpServers });
    else {
      opened = await connection.request("session/new", { cwd, mcpServers });
      session = opened?.sessionId ?? null;
    }
    if (!session) return failed(`${label} gave no chat to work in.`);
    live = true;
    emit({ type: "session", id: session });
    if (model) {
      const listed = (opened?.configOptions ?? []).find((option) => option?.id === "model")?.options?.some((option) => option?.value === model);
      await connection.request(listed ? "session/set_config_option" : "session/set_model", listed ? { sessionId: session, configId: "model", value: model } : { sessionId: session, modelId: model })
        .catch((error) => emit({ type: "problem", text: `${label} did not take the model ${model}: ${error.message}` }));
    }
    control.cancel = () => connection.notify("session/cancel", { sessionId: session });
    const answer = await connection.request("session/prompt", { sessionId: session, prompt: [{ type: "text", text: prompt }] });
    flush();
    const reason = String(answer?.stopReason ?? "end_turn");
    if (reason === "end_turn") return { ok: true, text: last, error: null, session };
    return failed(`${label} ${STOP_WORDS[reason] ?? `stopped (${reason})`}.`, { text: last, stopped: reason === "cancelled" });
  } catch (error) {
    flush();
    if (error?.code === AUTH_REQUIRED || /auth|log ?in|sign ?in/i.test(String(error?.message))) return failed(`${label} is not signed in.`, { signedOut: true });
    return failed(`${label} stopped: ${String(error?.message ?? error).slice(0, 200)}`);
  }
}

/** The answers kino gives the agent's own requests during a turn. */
export function acpRequests(tools) {
  return async (method, params) => {
    if (method === "session/request_permission") return permissionAnswer(params, tools);
    throw new AcpError({ code: METHOD_NOT_FOUND, message: `kino does not offer ${method}` });
  };
}
