// A stand-in for the `claude`, `codex` and `agy` programs in crew-launch.integration.test.mjs: it
// reads the command line kino's launcher (agent/launcher.mjs) gives the real program, starts
// kino's MCP server exactly as that program would (from --mcp-config, from Codex's
// -c mcp_servers.kino… settings, or from the mcpServers of an ACP session), makes kino tool calls
// chosen by the task in the prompt, and ends with a final message the way the real program
// reports one (Claude Code's JSON `result`, Codex's -o file, ACP message pieces).
// It never runs a real agent and reads nothing from the home folder.
//
// A chat turn (agent/chat.mjs) asks for events as JSON lines (`--output-format stream-json`,
// `--json`): the stubs then print their app's lines (the chat's id, a piece of a message, the
// message, the end). A continued chat (`--resume <id>`, `exec resume <id>`) says "again in <id>".
//
// `agy acp` speaks the Agent Client Protocol on stdin and stdout (runAcpStub). Two more tasks
// there need no kino: "ask permission" (asks to run a shell command, a kino tool and a file
// read, and says what kino answered) and "say hello". ACP_STUB_SIGNED_OUT=1 makes it answer
// "authentication required".
//
// Tasks (the prompt's "Task:" line):
//   look only check   status, then an edit (kino should refuse it: look and search only)
//   make a title      status, then an edit that adds a text layer "stub title"
//   spend             status four times (a budget of 2 calls holds it at the third)
//   wait forever      status, then waits until it is stopped
//   new video         status, project create "stub video", then an edit that adds a text layer
//   pause             status, then waits 600 ms
//   anything else     status, then the steps for that task in the JSON file CREW_STUB_PLAN
//                     names, if set (for a longer, realistic run of the crew screen)
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Writes stub `claude`, `codex` and `agy` programs into `folder` (made if needed). Returns the
 * env a test server needs to start them: {KINO_CLAUDE, KINO_CODEX, KINO_AGY}.
 */
export async function writeStubPrograms(folder) {
  await mkdir(folder, { recursive: true });
  // The MCP SDK's client files, found the way an import finds them (a worktree inside the
  // checkout uses the checkout's node_modules), not at a fixed node_modules path.
  const sdk = { client: import.meta.resolve("@modelcontextprotocol/sdk/client/index.js"), stdio: import.meta.resolve("@modelcontextprotocol/sdk/client/stdio.js") };
  const stub = `#!/usr/bin/env node\nimport(${JSON.stringify(fileURLToPath(import.meta.url))}).then((m) => m.runStub(${JSON.stringify(sdk)})).catch((e) => { console.error(e); process.exit(3); });\n`;
  for (const name of ["claude", "codex", "agy"]) {
    await writeFile(path.join(folder, name), stub);
    await chmod(path.join(folder, name), 0o755);
  }
  return { KINO_CLAUDE: path.join(folder, "claude"), KINO_CODEX: path.join(folder, "codex"), KINO_AGY: path.join(folder, "agy") };
}

export async function runStub(sdk) {
  const argv = process.argv.slice(2);
  const program = path.basename(process.argv[1]);
  // The ready checks (agent/ready.mjs): the version, and the app's own "signed in" answer.
  if (argv[0] === "--version") return void process.stdout.write(`9.9.9 (stub ${program})\n`);
  if (program === "claude" && argv.join(" ") === "auth status") return void process.stdout.write('{"loggedIn":true}\n');
  if (program === "codex" && argv.join(" ") === "login status") return void process.stdout.write("Logged in\n");
  if (program === "agy") return runAcpStub(sdk);
  let server;
  let prompt;
  let lastFile = null;
  let stream = false;
  let session = null;
  if (program === "claude") {
    prompt = argv[argv.indexOf("-p") + 1];
    stream = argv[argv.indexOf("--output-format") + 1] === "stream-json";
    session = argv.includes("--resume") ? argv[argv.indexOf("--resume") + 1] : null;
    server = JSON.parse(await readFile(argv[argv.indexOf("--mcp-config") + 1], "utf8")).mcpServers.kino;
    if (!argv.includes("--strict-mcp-config") || argv[argv.indexOf("--allowedTools") + 1] !== "mcp__kino" || argv[argv.indexOf("--tools") + 1] !== "") throw new Error("kino tools are not the only ones allowed");
  } else {
    prompt = argv.at(-1);
    lastFile = argv[argv.indexOf("-o") + 1];
    stream = argv.includes("--json");
    session = argv[1] === "resume" ? argv.at(-2) : null;
    const settings = Object.fromEntries(argv.flatMap((arg, index) => (argv[index - 1] === "-c" ? [arg.split(/=(.*)/s).slice(0, 2)] : [])));
    if (settings["mcp_servers.kino.default_tools_approval_mode"] !== '"approve"') throw new Error("kino tools are not approved");
    if (settings.sandbox_mode !== '"read-only"' || argv[argv.indexOf("--disable") + 1] !== "shell_tool") throw new Error("the shell is not off");
    const env = Object.fromEntries([...String(settings["mcp_servers.kino.env"] ?? "{}").matchAll(/([A-Z_]+)="([^"]*)"/g)].map((match) => [match[1], match[2]]));
    server = { command: JSON.parse(settings["mcp_servers.kino.command"]), args: JSON.parse(settings["mcp_servers.kino.args"]), env };
  }
  const print = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
  const chat = session ?? `stub-${program}-1`;
  if (stream && program === "claude") {
    print({ type: "system", subtype: "init", session_id: chat });
    print({ type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: "stub claude " } } });
  } else if (stream) print({ type: "thread.started", thread_id: chat });
  const message = `stub ${program} ${session ? `again in ${session}` : "done"}\n${(await work(sdk, program === "claude" ? "claude-code" : "codex-mcp-client", server, prompt)).join("\n")}`;
  if (lastFile) await writeFile(lastFile, message);
  if (!stream) process.stdout.write(program === "claude" ? `${JSON.stringify({ type: "result", result: message })}\n` : `${message}\n`);
  else if (program === "claude") {
    print({ type: "assistant", message: { content: [{ type: "text", text: message }] } });
    print({ type: "result", subtype: "success", is_error: false, result: message, session_id: chat });
  } else {
    print({ type: "item.completed", item: { type: "agent_message", text: message } });
    print({ type: "turn.completed" });
  }
}

// Does the prompt's task with kino's MCP server `server` {command, args, env}. Answers one line per call.
async function work(sdk, clientName, server, prompt, { stopped = new Promise(() => {}) } = {}) {
  const { Client } = await import(sdk.client);
  const { StdioClientTransport } = await import(sdk.stdio);
  const task = /^Task: (.*)$/m.exec(prompt)?.[1] ?? "";
  const project = /project:"([^"]+)"/.exec(prompt)?.[1];
  const client = new Client({ name: clientName, version: "0.0.0" });
  await client.connect(new StdioClientTransport({ command: server.command, args: server.args, env: { ...process.env, ...server.env }, stderr: "ignore" }));
  const call = async (name, args) => {
    const result = await client.callTool({ name, arguments: { project, ...args } });
    return result.content?.find((part) => part.type === "text")?.text ?? "";
  };
  const lines = [];
  lines.push(`status: ${(await call("status", {})).split("\n")[0]}`);
  if (task === "look only check") {
    lines.push(`edit: ${(await call("edit", { ops: [{ op: "add_layer", layerType: "text", name: "should not exist", properties: { text: "no" } }] })).split("\n")[0]}`);
  } else if (task === "make a title") {
    lines.push(`edit: ${(await call("edit", { ops: [{ op: "add_layer", layerType: "text", name: "stub title", properties: { text: "hello" } }] })).split("\n")[0]}`);
  } else if (task === "spend") {
    for (let index = 0; index < 3; index += 1) lines.push(`status: ${(await call("status", {})).split("\n")[0]}`);
  } else if (task === "wait forever") {
    await stopped;
  } else if (task === "new video") {
    lines.push(`project: ${(await call("project", { action: "create", name: "stub video", width: 640, height: 360, duration: 4 })).split("\n")[0]}`);
    lines.push(`edit: ${(await call("edit", { ops: [{ op: "add_layer", layerType: "text", name: "stub title", properties: { text: "hello" } }] })).split("\n")[0]}`);
  } else if (task === "pause") {
    await new Promise((resolve) => setTimeout(resolve, 600));
  } else if (process.env.CREW_STUB_PLAN) {
    // A plan file for a longer run (a demo of the crew screen): {"<task>": [steps]}, where a step
    // is {tool, args} (a kino call), {pause: ms}, or {loop: [steps]} (repeats until stopped).
    const plans = JSON.parse(await readFile(process.env.CREW_STUB_PLAN, "utf8"));
    const run = async (steps) => {
      for (const step of steps) {
        if (step.pause) await new Promise((resolve) => setTimeout(resolve, step.pause));
        else if (step.loop) for (;;) await run(step.loop);
        else if (step.tool) lines.push(`${step.tool}: ${(await call(step.tool, step.args ?? {})).split("\n")[0]}`);
      }
    };
    await run(plans[task] ?? []);
  }
  await client.close();
  return lines;
}

// `agy acp`: the Agent Client Protocol, one JSON object per line on stdin and stdout.
async function runAcpStub(sdk) {
  if (process.argv[2] !== "acp") throw new Error("agy was not started as an ACP server");
  const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
  const asked = new Map();
  let nextId = 1000;
  const ask = (method, params) => new Promise((resolve) => { const id = nextId++; asked.set(id, resolve); send({ id, method, params }); });
  let servers = [];
  let resumed = null;
  let cancel;
  const cancelled = new Promise((resolve) => { cancel = resolve; });

  async function prompted(id, params) {
    const sessionId = params.sessionId;
    const prompt = params.prompt.map((part) => part.text ?? "").join("");
    const task = /^Task: (.*)$/m.exec(prompt)?.[1] ?? "";
    const say = (text) => send({ method: "session/update", params: { sessionId, update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } } });
    const toolCall = (name) => send({ method: "session/update", params: { sessionId, update: { sessionUpdate: "tool_call", toolCallId: "call-1", name, kind: "other", title: `Run ${name}`, status: "in_progress" } } });
    if (task === "say hello") {
      say(resumed ? `hello again in ${resumed}` : "hello");
    } else if (task === "ask permission") {
      const options = [{ optionId: "yes", name: "Allow", kind: "allow_once" }, { optionId: "no", name: "Reject", kind: "reject_once" }];
      const answer = async (toolCall) => (await ask("session/request_permission", { sessionId, toolCall, options })).outcome.optionId;
      say(`shell:${await answer({ toolCallId: "t1", title: "echo kino_app_status", kind: "execute" })} `);
      say(`kino:${await answer({ toolCallId: "t2", name: "mcp_kino_app_status", title: "Run mcp_kino_app_status", kind: "other" })} `);
      say(`read:${await answer({ toolCallId: "t3", title: "File notes.txt", kind: "read" })}`);
    } else {
      const server = servers[0];
      if (servers.length !== 1 || server.name !== "kino_app") throw new Error("kino's MCP server is not the one given to the session");
      toolCall("mcp_kino_app_status");
      const stopped = cancelled.then(() => { send({ id, result: { stopReason: "cancelled" } }); process.exit(0); });
      const lines = await work(sdk, "antigravity", { command: server.command, args: server.args, env: Object.fromEntries(server.env.map((entry) => [entry.name, entry.value])) }, prompt, { stopped });
      say("stub agy done\n");
      say(lines.join("\n"));
    }
    send({ id, result: { stopReason: "end_turn" } });
  }

  async function received(message) {
    if (message.id != null && !message.method) { asked.get(message.id)?.(message.result); asked.delete(message.id); return; }
    const { id, method, params } = message;
    if (method === "initialize") return send({ id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {}, close: {} } }, authMethods: [] } });
    if (method === "session/new" || method === "session/resume") {
      if (process.env.ACP_STUB_SIGNED_OUT) return send({ id, error: { code: -32000, message: "Authentication required" } });
      servers = params.mcpServers ?? [];
      if (method === "session/resume") resumed = params.sessionId;
      return send({ id, result: method === "session/new" ? { sessionId: "stub-session-1" } : {} });
    }
    if (method === "session/close") return send({ id, result: {} });
    if (method === "session/cancel") return cancel();
    if (method === "session/prompt") return prompted(id, params).catch((error) => send({ id, error: { code: -32603, message: error.message } }));
    if (id != null) send({ id, error: { code: -32601, message: `unknown method ${method}` } });
  }

  let buffer = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => {
    buffer += chunk;
    for (let end = buffer.indexOf("\n"); end >= 0; end = buffer.indexOf("\n")) {
      const line = buffer.slice(0, end).trim();
      buffer = buffer.slice(end + 1);
      if (line) received(JSON.parse(line));
    }
  });
  process.stdin.on("end", () => process.exit(0));
  await new Promise(() => {});
}
