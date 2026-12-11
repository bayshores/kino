// The agent apps kino starts itself (agent/providers/, agent/ready.mjs): each app's command line,
// what its printed lines become, the sentences for a failed turn, the ACP runner against a stub
// `agy acp` (crew-stub-agent.test.support.mjs), and the ready checks with stand-in programs.
// The lines below are written by hand in the shapes the real apps print; every id is made up.
// No real claude, codex or agy runs here.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { searchFolders } from "./agent/launcher.mjs";
import { mayRun } from "./agent/providers/acp.mjs";
import { adapter as agyAdapter } from "./agent/providers/agy.mjs";
import { adapter as claudeAdapter } from "./agent/providers/claude-code.mjs";
import { adapter as codexAdapter } from "./agent/providers/codex.mjs";
import { ACP_RUN, checkSignedIn, createTurnReader, failureWords, PROVIDER_KINDS, PROVIDERS, turnCommand } from "./agent/providers/index.mjs";
import { AGENT_APP_KINDS, AGENT_APPS } from "../engine/agentApps.js";
import { createReady, loginPath, versionOf } from "./agent/ready.mjs";
import { writeStubPrograms } from "./crew-stub-agent.test.support.mjs";

const lines = (...objects) => objects.map((object) => `${JSON.stringify(object)}\n`).join("");
const mcp = { command: "/usr/bin/node", args: ["/kino/backend/crew-mcp.mjs", "/data/chat/agent.json"], env: { ELECTRON_RUN_AS_NODE: "1" } };

test("every app in engine/agentApps.js has one complete adapter, and the providers are the catalog", async () => {
  const adapters = { "claude-code": claudeAdapter, codex: codexAdapter, agy: agyAdapter };
  assert.deepEqual(Object.keys(adapters), [...AGENT_APP_KINDS]);
  for (const kind of AGENT_APP_KINDS) {
    const adapter = adapters[kind];
    assert.equal(adapter.meta, AGENT_APPS[kind], `${kind} adapter meta is the catalog entry, not a copy`);
    for (const method of ["command", "readLine", "checkSignedIn"]) assert.equal(typeof adapter[method], "function", `${kind}.${method}`);
    assert.ok(Object.isFrozen(adapter));
  }
  assert.equal(PROVIDERS, AGENT_APPS);
  assert.equal(PROVIDER_KINDS, AGENT_APP_KINDS);
  // The seam: sign-in goes to the app's own adapter; Antigravity's ACP check can be replaced.
  const run = async (program, args) => ({ code: 0, out: args.join(" ") === "auth status" ? '{"loggedIn":false}' : "" });
  assert.equal(await checkSignedIn("claude-code", { program: "claude", env: {}, run }), false);
  assert.equal(await checkSignedIn("codex", { program: "codex", env: {}, run }), true);
  assert.equal(await checkSignedIn("agy", { program: "agy", env: {}, cwd: "/tmp", acp: async () => true }), true);
  assert.throws(() => checkSignedIn("evil", {}), /kino cannot check "evil"/);
  assert.throws(() => turnCommand("evil", { program: "x", prompt: "p", folder: "/f", mcp }), /kino cannot start "evil"/);
  assert.throws(() => createTurnReader("toString"), /kino cannot read "toString"/);
});

test("command lines: kino's tools only by default, reading with tools \"read\", and a chat that goes on", () => {
  const base = { program: "/bin/x", prompt: "make it", folder: "/data/chat", mcp };
  const claude = turnCommand("claude-code", { ...base, stream: true, session: "c-1", model: "sonnet" });
  assert.deepEqual(claude.args, ["-p", "make it", "--resume", "c-1", "--mcp-config", "/data/chat/mcp.json", "--strict-mcp-config", "--tools", "", "--allowedTools", "mcp__kino",
    "--model", "sonnet", "--output-format", "stream-json", "--verbose", "--include-partial-messages"]);
  const reading = turnCommand("claude-code", { ...base, tools: "read" }).args;
  assert.equal(reading[reading.indexOf("--tools") + 1], "Read,Glob,Grep,WebSearch,WebFetch");
  assert.ok(!reading.join(" ").includes("Bash"), "reading never adds the shell");

  const codex = turnCommand("codex", { ...base, stream: true }).args;
  assert.deepEqual(codex.slice(0, 3), ["exec", "-C", "/data/chat/work"]);
  assert.ok(codex.includes('sandbox_mode="read-only"') && codex.includes('mcp_servers.kino.env={ELECTRON_RUN_AS_NODE="1"}') && codex.includes("--json"));
  assert.equal(codex[codex.indexOf("--disable") + 1], "shell_tool");
  const resumed = turnCommand("codex", { ...base, session: "t-1", tools: "read" }).args;
  assert.deepEqual([resumed.slice(0, 2), resumed.slice(-2)], [["exec", "resume"], ["t-1", "make it"]]);
  assert.ok(!resumed.includes("--disable") && !resumed.includes("-C"), "resume has no -C, and reading keeps the read-only shell");

  // Antigravity: the prompt goes in a private file for the ACP runner, not on a command line.
  const agy = turnCommand("agy", { ...base, node: { command: "/app/kino", env: { ELECTRON_RUN_AS_NODE: "1" } }, session: "a-1" });
  assert.deepEqual([agy.program, agy.args, agy.env], ["/app/kino", [ACP_RUN, "/data/chat/turn.json"], { ELECTRON_RUN_AS_NODE: "1" }]);
  const turn = JSON.parse(agy.files[0].text);
  assert.deepEqual([agy.files[0].name, turn.program, turn.prompt, turn.session, turn.tools, turn.cwd], ["turn.json", "/bin/x", "make it", "a-1", "kino", "/data/chat/work"]);
});

test("readers: each app's printed lines become the same turn events, with one end", () => {
  const claude = createTurnReader("claude-code");
  const printed = lines(
    { type: "system", subtype: "init", session_id: "c-1", tools: ["mcp__kino__status"] },
    { type: "system", subtype: "hook_started", hook_name: "SessionStart" },
    { type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "hm" } } },
    { type: "assistant", message: { content: [{ type: "tool_use", id: "tu-1", name: "mcp__kino__status", input: {} }] } },
    { type: "user", message: { content: [{ type: "tool_result", tool_use_id: "tu-1", content: "ok" }] } },
    { type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Made " } } },
    { type: "stream_event", event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "it." } } },
    { type: "assistant", message: { content: [{ type: "text", text: "Made it." }] } },
    { type: "rate_limit_event", rate_limit_info: { status: "allowed" } },
    { type: "result", subtype: "success", is_error: false, result: "Made it.", session_id: "c-1" },
  );
  // The lines arrive in pieces that do not end on a line.
  const events = [...claude.push(printed.slice(0, 301)), ...claude.push(printed.slice(301)), ...claude.finish({ code: 0 })];
  assert.deepEqual(events, [
    { type: "session", id: "c-1" }, { type: "tool", name: "mcp__kino__status" }, { type: "words", text: "Made " }, { type: "words", text: "it." },
    { type: "said", text: "Made it." }, { type: "end", ok: true, text: "Made it.", error: null },
  ]);

  const codex = createTurnReader("codex");
  assert.deepEqual([...codex.push(lines(
    { type: "thread.started", thread_id: "t-1" },
    { type: "item.completed", item: { id: "item_0", type: "error", message: "a config warning" } },
    { type: "turn.started" },
    { type: "item.started", item: { id: "item_1", type: "mcp_tool_call", server: "kino", tool: "status", status: "in_progress" } },
    { type: "item.completed", item: { id: "item_2", type: "reasoning", text: "thinking" } },
    { type: "item.completed", item: { id: "item_3", type: "agent_message", text: "Looking." } },
    { type: "item.completed", item: { id: "item_4", type: "agent_message", text: "Made it." } },
    { type: "turn.completed", usage: { input_tokens: 1, output_tokens: 1 } },
  )), ...codex.finish({ code: 0 })], [
    { type: "session", id: "t-1" }, { type: "tool", name: "kino.status" }, { type: "said", text: "Looking." }, { type: "said", text: "Made it." },
    { type: "end", ok: true, text: "Made it.", error: null },
  ]);

  // A failed Codex turn, and a process that dies without a last line.
  const failed = createTurnReader("codex");
  assert.deepEqual(failed.push(lines({ type: "turn.failed", error: { message: "You've hit your usage limit." } })), [{ type: "end", ok: false, text: "", error: "Codex reached your plan's limit. Try again later." }]);
  assert.deepEqual(failed.finish({ code: 1 }), [], "one end per turn");
  const died = createTurnReader("claude-code");
  died.push("Not logged in · Please run /login\n");
  assert.deepEqual(died.finish({ code: 1 }), [{ type: "end", ok: false, text: "", error: "Claude Code is not signed in. Run claude auth login in a terminal, then try again." }]);
});

test("failureWords: one plain sentence for each way an agent app stops", () => {
  assert.equal(failureWords("codex", "error: unexpected argument '--json' found"), "Your Codex is too old for kino. Update it, then try again.");
  assert.equal(failureWords("claude-code", "No conversation found with session ID: c-9"), "Claude Code could not find this chat.");
  assert.equal(failureWords("agy", "first line\nsomething broke"), "Antigravity stopped: something broke.");
  assert.equal(failureWords("agy", "", 7), "Antigravity stopped (exit code 7).");
});

test("ACP permission answers: kino's tools yes, a shell command never, reading only with tools \"read\"", () => {
  const kinoTool = { toolCallId: "t", name: "mcp_kino_app_status", title: "Run mcp_kino_app_status", kind: "other" };
  const shell = { toolCallId: "t", title: "echo mcp_kino_app_status", kind: "execute" };
  const read = { toolCallId: "t", title: "File notes.txt", kind: "read" };
  assert.deepEqual([mayRun(kinoTool), mayRun(shell), mayRun(read)], [true, false, false]);
  assert.deepEqual([mayRun(shell, "read"), mayRun(read, "read"), mayRun({ kind: "edit", title: "notes.txt" }, "read")], [false, true, false]);
  assert.equal(mayRun({ name: "mcp_other_status", kind: "other" }), false, "another server's tool is not kino's");
});

test("ACP runner: one turn against a stub agent prints turn events, answers its asks, goes on with a chat, and says when it is signed out", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-acp-"));
  try {
    const { KINO_AGY } = await writeStubPrograms(path.join(root, "bin"));
    const runTurn = async (name, task, more = {}, env = {}) => {
      const file = path.join(root, `${name}.json`);
      await writeFile(file, JSON.stringify({ program: KINO_AGY, args: ["acp"], cwd: root, mcp, prompt: `Task: ${task}`, label: "Antigravity", last: path.join(root, `${name}.txt`), ...more }));
      const { code, out } = await new Promise((resolve) => {
        execFile(process.execPath, [ACP_RUN, file], { env: { ...process.env, ...env }, timeout: 12_000 }, (error, stdout) => resolve({ code: error ? error.code : 0, out: stdout }));
      });
      const reader = createTurnReader("agy");
      return { code, events: [...reader.push(out), ...reader.finish({ code })] };
    };
    const [asked, again, signedOut] = await Promise.all([
      runTurn("asked", "ask permission"),
      runTurn("again", "say hello", { session: "a-7" }),
      runTurn("out", "say hello", {}, { ACP_STUB_SIGNED_OUT: "1" }),
    ]);
    assert.deepEqual([asked.code, asked.events.at(0), asked.events.at(-1)], [0, { type: "session", id: "stub-session-1" }, { type: "end", ok: true, text: "shell:no kino:yes read:no", error: null }]);
    assert.ok(asked.events.some((event) => event.type === "words" && event.text === "kino:yes "), "words arrive piece by piece");
    assert.equal(await readFile(path.join(root, "asked.txt"), "utf8"), "shell:no kino:yes read:no");
    assert.deepEqual(again.events, [{ type: "session", id: "a-7" }, { type: "words", text: "hello again in a-7" }, { type: "said", text: "hello again in a-7" }, { type: "end", ok: true, text: "hello again in a-7", error: null }]);
    assert.deepEqual([signedOut.code, signedOut.events], [1, [{ type: "end", ok: false, text: "", error: "Antigravity is not signed in. Run agy in a terminal, then try again." }]]);
  } finally { await rm(root, { recursive: true, force: true }); }
});

test("ready: found, version and signed in from each app's own answer, kept a minute; a missing program asks the login shell once", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-ready-"));
  try {
    for (const name of ["claude", "agy"]) {
      await writeFile(path.join(root, name), "#!/bin/sh\n");
      await chmod(path.join(root, name), 0o755);
    }
    const env = { PATH: "", HOME: root, SHELL: "/bin/zsh", KINO_OWNER_TOKEN: "secret", KINO_CLAUDE: path.join(root, "claude"), KINO_CODEX: path.join(root, "no-codex"), KINO_AGY: path.join(root, "agy") };
    const calls = [];
    let time = 1000;
    const run = async (program, args, options) => {
      calls.push([path.basename(program), ...args].join(" "));
      assert.equal(options.env.KINO_OWNER_TOKEN, program === "/bin/zsh" ? "secret" : undefined, "an agent app never gets kino's token");
      if (program === "/bin/zsh") return { code: 0, out: "welcome banner\n__KINO_PATH__/Users/x/.local/bin:/opt/x/bin__KINO_END__" };
      if (args[0] === "--version") return { code: 0, out: "2.1.337 (Claude Code)\n" };
      return { code: 0, out: JSON.stringify({ loggedIn: false, email: "someone@example.com" }) };
    };
    const ready = createReady({ directory: path.join(root, "ready"), env, run, acp: async () => true, now: () => time });
    const [claude, codex, agy] = await ready.all();
    assert.deepEqual([claude.state, claude.version, claude.signIn, JSON.stringify(claude).includes("example.com")], ["signed-out", "2.1.337", "claude auth login", false]);
    assert.deepEqual([codex.state, codex.found, codex.path], ["missing", false, null]);
    assert.deepEqual([agy.state, agy.signedIn, agy.label], ["ready", true, "Antigravity"]);
    assert.equal(calls.filter((call) => call.startsWith("zsh")).length, 1);
    assert.ok(searchFolders(env).includes("/opt/x/bin"), "the launcher searches the login shell's folders too");
    const asked = calls.length;
    await ready.all();
    assert.equal(calls.length, asked, "kept for a minute");
    time += 61_000;
    await ready.one("claude-code");
    assert.ok(calls.length > asked, "asked again after a minute");
    assert.equal(await loginPath({ SHELL: "zsh" }, run), null, "a shell that is not a full path is not run");
    assert.deepEqual([versionOf("codex-cli 0.169.0"), versionOf("nothing")], ["0.169.0", null]);
  } finally { await rm(root, { recursive: true, force: true }); }
});

test("ready: handles noisy sign-in output, codex text checks, outdated FFmpeg filters, and login-shell tool fallback", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-ready-hard-"));
  try {
    for (const name of ["claude", "codex"]) {
      await writeFile(path.join(root, name), "#!/bin/sh\n");
      await chmod(path.join(root, name), 0o755);
    }
    const env = {
      PATH: "",
      HOME: root,
      SHELL: "/bin/zsh",
      KINO_CLAUDE: path.join(root, "claude"),
      KINO_CODEX: path.join(root, "codex"),
      KINO_AGY: path.join(root, "no-agy"),
      KINO_PLATFORM: "darwin",
    };
    let shellReads = 0;
    const run = async (program, args, options) => {
      if (program === "/bin/zsh") {
        shellReads += 1;
        return { code: 0, out: "__KINO_PATH__/opt/homebrew/bin:/usr/bin__KINO_END__" };
      }
      if (program.endsWith("claude") && args[0] === "--version") return { code: 0, out: "2.1.0 (Claude Code)" };
      if (program.endsWith("claude") && args[0] === "auth") {
        return { code: 0, out: 'Notice: plugin loaded\n{"loggedIn": false}\n' };
      }
      if (program.endsWith("codex") && args[0] === "--version") return { code: 0, out: "codex-cli 0.169.0" };
      if (program.endsWith("codex") && args[0] === "login") return { code: 0, out: "Not logged in\n" };
      if (program === "ffmpeg" && args[0] === "-version") {
        // First call before login shell PATH fails; retry after loginPath finds FFmpeg 4.4.
        if (!String(options?.env?.PATH ?? "").includes("/opt/homebrew/bin")) return { code: null, out: "" };
        return { code: 0, out: "ffmpeg version 4.4.2 Copyright (c) FFmpeg\n" };
      }
      if (program === "ffmpeg" && args.includes("-filters")) return { code: 0, out: " ... signalstats V->V stats\n" };
      if (program === "ffmpeg" && args.includes("long")) return { code: 0, out: "-vsync video sync\n" };
      if (program === "ffprobe") return { code: 0, out: "ffprobe version 4.4.2\n" };
      if (program === "gifski") return { code: 0, out: "gifski 1.32.0\n" };
      return { code: 1, out: "" };
    };
    const ready = createReady({ directory: path.join(root, "ready"), env, run, acp: async () => null });
    const [claude, codex, agy] = await ready.all({ fresh: true });
    assert.equal(claude.state, "signed-out", "leading banner before JSON loggedIn:false stays signed-out");
    assert.equal(codex.state, "signed-out", "codex exit 0 with 'Not logged in' text stays signed-out");
    assert.equal(agy.state, "missing");
    assert.ok(claude.installUrl.startsWith("https://"));

    const tools = await ready.tools({ fresh: true });
    assert.equal(tools.platform, "darwin");
    assert.equal(tools.ffmpeg.installed, true);
    assert.equal(tools.ffmpeg.ok, false, "FFmpeg missing scdet and -fps_mode is marked not ready");
    assert.deepEqual(tools.ffmpeg.missingFilters, ["scdet", "-fps_mode"]);
    assert.equal(tools.ffprobe.ok, true);
    assert.equal(tools.gifski.ok, true);
    assert.equal(tools.gifski.version, "1.32.0");
    assert.equal(shellReads, 1, "login shell PATH read at most once across agent and tool probes");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
