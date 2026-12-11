// The chats kino runs with the person's own agent app (agent/chat.mjs), with a stand-in for the
// app's process: what kino starts it with, how its printed lines become the chat, one turn at a
// time, stop, and which project a chat works on. No real agent app runs; the programs "found"
// are this node. The same through a real server and stub programs: crew-launch.integration.test.mjs.
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import { ChatError, createChats } from "./agent/chat.mjs";
import { createAgentStateStore } from "./agent/state.mjs";

async function setup(t, { settings = { agents: { app: "", tools: "kino" } }, env = {}, noteMediaUse = null, ready = null } = {}) {
  const data = await mkdtemp(path.join(tmpdir(), "kino-chat-"));
  // A chat's last save may still be writing when the test ends: the removal tries again.
  t.after(() => rm(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const started = [];
  const events = [];
  const signals = [];
  // A process that prints what the test tells it to and ends when told.
  const spawnProcess = (program, args, options) => {
    const child = Object.assign(new EventEmitter(), { pid: 990_000 + started.length, stdout: new PassThrough(), stderr: new PassThrough() });
    child.print = (line) => child.stdout.write(`${JSON.stringify(line)}\n`);
    child.end = (code = 0) => {
      child.stdout.once("end", () => child.emit("close", code));
      child.stderr.end();
      child.stdout.end();
    };
    started.push({ program, args, options, child, prompt: args[args.indexOf("-p") + 1] });
    return child;
  };
  const signal = (pid, name) => { signals.push(name); started.find((entry) => entry.child.pid === pid)?.child.end(143); };
  const agentState = createAgentStateStore(data);
  const chats = createChats({
    directory: path.join(data, "agent", "chat"), agentState, ready, connection: () => ({ url: "http://127.0.0.1:1", ownerToken: "owner" }),
    publish: (event) => events.push(event), settings: () => settings, projectName: async () => "Promo", noteMediaUse, spawnProcess, signal,
    env: { PATH: "", HOME: data, KINO_CLAUDE: process.execPath, KINO_CODEX: process.execPath, KINO_AGY: path.join(data, "no-agy"), KINO_LOGIN_PATH: path.join(data, "none"), CLAUDECODE: "1", ...env },
  });
  const until = async (check, what) => {
    for (let tries = 0; tries < 200; tries += 1) {
      const value = await check();
      if (value) return value;
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    throw new Error(`Timed out waiting for ${what}`);
  };
  // One Claude Code turn that says `text` and ends well.
  const answer = async (index, text, session = "c-1") => {
    const { child } = started[index];
    child.print({ type: "system", subtype: "init", session_id: session });
    child.print({ type: "assistant", message: { content: [{ type: "text", text }] } });
    child.print({ type: "result", subtype: "success", result: text });
    child.end(0);
    await until(() => events.some((event) => event.type === "chat" && event.message?.text === text) && events.findLast((event) => event.type === "chat").chat.state === "ended", `the turn that says ${text}`);
  };
  return { data, chats, agentState, started, events, signals, until, answer };
}

test("a message starts the person's agent app with only kino's tools, its words stream, and the next message continues the chat", async (t) => {
  const { data, chats, started, events, until, answer } = await setup(t);
  const first = await chats.send({ text: "make a promo" });
  assert.deepEqual([first.app, first.label, first.state, first.projectId], ["claude-code", "Claude Code", "starting", null]);
  assert.deepEqual(first.messages.map((message) => [message.from, message.text]), [["you", "make a promo"]]);
  const { program, args, options, prompt } = started[0];
  assert.equal(program, process.execPath);
  assert.match(prompt, /only through kino's tools \(mcp__kino__\*\)[\s\S]*no project yet[\s\S]*project \{action:"create"\}[\s\S]*no shell[\s\S]*make a promo$/);
  assert.ok(args.includes("--strict-mcp-config") && args[args.indexOf("--tools") + 1] === "" && !args.includes("--resume"));
  // It runs in the chat's own folder, without kino's variables or a parent agent app's.
  const folder = path.join(data, "agent", "chat", first.id);
  assert.equal(options.cwd, path.join(folder, "work"));
  assert.ok(options.detached && !("CLAUDECODE" in options.env) && !("KINO_CLAUDE" in options.env));
  // kino's MCP server for it: a private file with this kino's address and the chat's own session.
  const mcp = JSON.parse(await readFile(path.join(folder, "mcp.json"), "utf8")).mcpServers.kino;
  const agent = JSON.parse(await readFile(mcp.args.at(-1), "utf8"));
  assert.deepEqual([agent.url, agent.ownerToken, chats.owns(agent.session)], ["http://127.0.0.1:1", "owner", true]);
  assert.equal((await stat(mcp.args.at(-1))).mode & 0o777, 0o600);

  // A piece of a message reaches the dashboard while it is written; the message replaces it.
  started[0].child.print({ type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: "Hel" } } });
  await until(() => events.find((event) => event.type === "chat-words" && event.words === "Hel"), "the words");
  await answer(0, "Hello.");
  const after = await chats.view();
  assert.deepEqual(after.messages.map((message) => message.text), ["make a promo", "Hello."]);
  assert.deepEqual([after.state, after.words, after.error], ["ended", "", null]);

  // The next message is the same chat at the agent app: its id, and only the person's words.
  await chats.send({ text: "shorter" });
  assert.equal(started[1].args[started[1].args.indexOf("--resume") + 1], "c-1");
  assert.equal(started[1].prompt, "shorter");
});

test("a message typed during a turn waits for its end; stop ends the turn and drops what waited", async (t) => {
  const { chats, started, signals, until, answer } = await setup(t);
  await chats.send({ text: "one" });
  const waiting = await chats.send({ text: "two" });
  assert.deepEqual([waiting.waiting, started.length], [1, 1]);
  await answer(0, "Done one.");
  // A message typed right at the turn's end joins the next turn: never two turns at once.
  await chats.send({ text: "three" });
  await until(() => started.length === 2, "the next turn");
  assert.match(started[1].prompt, /^two(\n\nthree)?$/);
  await chats.send({ text: "four" });
  const stopped = await chats.stop();
  assert.deepEqual([stopped.state, stopped.stopped, stopped.error, stopped.waiting, signals[0], started.length], ["ended", true, null, 0, "SIGTERM", 2]);
});

test("a chat works on the project its agent names: that project's messages, Continue and stop go to it", async (t) => {
  const { data, chats, agentState, started, events, answer } = await setup(t);
  await agentState.update("p1", (state) => { state.appSession = { app: "codex", session: "old", folder: data }; });
  const { id } = await chats.send({ text: "make a promo" });
  const { session } = JSON.parse(await readFile(path.join(data, "agent", "chat", id, "agent.json"), "utf8"));
  await chats.heard(session, "p1");
  const state = await agentState.read("p1");
  assert.deepEqual([state.chat.id, state.appSession], [id, null]);
  assert.equal(await chats.view(), null);
  assert.equal((await chats.view("p1")).id, id);
  assert.deepEqual(events.findLast((event) => event.type === "resume"), { type: "resume", projectId: "p1", resume: (await chats.resumeView("p1")) });
  assert.deepEqual([(await chats.resumeView("p1")).possible, (await chats.resumeView("p1")).run.state, await chats.resumeView("p2")], [true, "running", null]);
  // A read of another project leaves the chat where it is.
  await chats.heard(session, "p2", { moves: false });
  assert.equal((await chats.view("p1")).projectId, "p1");
  await answer(0, "Made it.");
  // Continue (and a note that wakes the agent) is one more turn of the same chat.
  const again = await chats.again("p1");
  assert.deepEqual([again.run.state, started[1].prompt, started[1].args.includes("--resume")], ["starting", 'Continue the kino project "Promo" (p1): call kino status first.', true]);
  await answer(1, "Looked again.");
  // A message typed in that project goes on in its chat.
  assert.equal((await chats.send({ project: "p1", text: "bigger title" })).id, id);
  assert.equal(started[2].prompt, "bigger title");
  // "Start agent" on a project no chat works on: a new chat for it, told which project and to go on.
  await assert.rejects(chats.again("p3"), (error) => error.code === "no_chat");
  const begun = await chats.again("p3", { start: true });
  assert.deepEqual([begun.chat, begun.run.state, (await chats.view("p3")).projectId], [true, "starting", "p3"]);
  assert.match(started[3].prompt, /Work in kino project "p3"[\s\S]*Continue the kino project "Promo" \(p3\)/);
});

test("a turn that fails says why in one sentence, and a message without an agent app is refused", async (t) => {
  const { chats, started, events, until } = await setup(t);
  await chats.send({ text: "make a promo", app: "codex" });
  assert.deepEqual(started[0].args.slice(0, 2), ["exec", "-C"]);
  started[0].child.stderr.write("ERROR: Not logged in\n");
  started[0].child.end(1);
  await until(() => events.findLast((event) => event.type === "chat")?.chat.state === "failed", "the failed turn");
  assert.equal((await chats.view()).error, "Codex is not signed in. Run codex login in a terminal, then try again.");
  await assert.rejects(chats.send({ text: "  " }), (error) => error instanceof ChatError && error.code === "empty");
  await assert.rejects(chats.send({ text: "hi", app: "cursor" }), (error) => error.code === "unknown_app" && error.status === 400);

  const none = await setup(t, { env: { KINO_CLAUDE: "/no/claude", KINO_CODEX: "/no/codex" } });
  await assert.rejects(none.chats.send({ text: "hi" }), (error) => error.code === "no_agent_app" && error.status === 424 && /Install Claude Code, Codex or Antigravity/.test(error.message));
});

test("concurrent send and again calls serialize chat creation to one chat and one process, and mediaIds attach on heard", async (t) => {
  const noted = [];
  const { data, chats, started } = await setup(t, {
    noteMediaUse: async (projectId, ids) => noted.push({ projectId, ids }),
  });
  const [a, b] = await Promise.all([
    chats.send({ text: "first message", mediaIds: ["abc-123.mp4", "def-456.png"] }),
    chats.send({ text: "second message" }),
  ]);
  assert.equal(a.id, b.id, "concurrent sends share one newly created chat");
  assert.equal(started.length, 1, "only one agent process is spawned");
  assert.equal(b.waiting, 1, "second message queues behind the active turn");
  assert.deepEqual(noted, [], "mediaIds wait until the chat attaches to a project");

  const { session } = JSON.parse(await readFile(path.join(data, "agent", "chat", a.id, "agent.json"), "utf8"));
  await chats.heard(session, "p-attached");
  assert.deepEqual(noted, [{ projectId: "p-attached", ids: ["abc-123.mp4", "def-456.png"] }], "mediaIds attach once heard names a project");

  const [r1, r2] = await Promise.all([
    chats.again("p-concurrent", { start: true }),
    chats.again("p-concurrent", { start: true }),
  ]);
  assert.equal(r1.chat, true);
  assert.equal(r2.chat, true);
  assert.equal(started.length, 2, "concurrent again({start:true}) spawns only one chat process");
});

test("signed-out agent rechecks fresh before failing fast, publishes readiness SSE, and unblocks after sign-in", async (t) => {
  let signedIn = false;
  let freshChecks = 0;
  const fakeReady = {
    async one(kind, { fresh = false } = {}) {
      if (fresh) freshChecks += 1;
      return {
        kind,
        label: kind === "claude-code" ? "Claude Code" : "Codex",
        program: kind === "claude-code" ? "claude" : "codex",
        signIn: kind === "claude-code" ? "claude auth login" : "codex login",
        state: signedIn ? "ready" : "signed-out",
      };
    },
    async all(options = {}) {
      return [await this.one("claude-code", options)];
    },
  };
  const { chats, started, events } = await setup(t, { ready: fakeReady });

  await assert.rejects(
    chats.send({ text: "make an intro" }),
    (error) => error instanceof ChatError && error.code === "agent_signed_out" && error.status === 424 && /claude auth login/.test(error.message),
  );
  assert.equal(started.length, 0, "does not spawn a doomed process when still signed out");
  assert.ok(freshChecks >= 1, "rechecked fresh once before refusing");
  assert.ok(events.some((event) => event.type === "readiness"), "broadcasts readiness refresh event");

  // User signs in and sends again without reloading: fresh recheck lets the turn start immediately.
  signedIn = true;
  const view = await chats.send({ text: "make an intro" });
  assert.equal(view.state, "starting");
  assert.equal(started.length, 1);
});
