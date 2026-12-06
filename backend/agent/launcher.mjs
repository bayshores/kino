// Starts an agent app for the crew (crew.mjs) from the person's own install, with the person's
// own login, and with kino's MCP server configured for that agent's identity. The apps and their
// command lines are in providers/ (Claude Code `claude -p`, Codex `codex exec`, Antigravity
// `agy acp` through providers/acp-run.mjs).
//
// - Each agent gets a folder <data>/agent/crew/<id>/: `work/` is its working folder, `agent.json`
//   (private) tells its kino MCP server where kino is and which session it is (crew-mcp.mjs reads
//   it, so no secret goes on a command line), `out.log` and `err.log` hold what it printed, and
//   `last.txt` its final message (Codex and Antigravity write it there; Claude Code's is the
//   `result` of its JSON answer).
// - Only kino's tools load and are allowed: the agent cannot ask for permission in a run nobody
//   watches.
// - The agent runs with the person's environment and home (their own login), minus kino's own
//   variables (the owner token never reaches it), in its own process group, so stop ends it and
//   everything it started.
// - Where the programs are: KINO_CLAUDE / KINO_CODEX / KINO_AGY when set, else the PATH, the
//   login shell's PATH when ready.mjs has read it (KINO_LOGIN_PATH), then the usual install
//   folders (an app opened from the Finder has a short PATH).
import { spawn, execFileSync } from "node:child_process";
import { accessSync, constants, closeSync, existsSync, openSync, statSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { PROVIDERS, turnCommand } from "./providers/index.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
export const CREW_MCP = path.join(root, "backend", "crew-mcp.mjs");
const PROGRAMS = Object.freeze(Object.fromEntries(Object.values(PROVIDERS).map((provider) => [provider.kind, { name: provider.program, variable: provider.variable }])));
const FOUND_FOR_MS = 30_000;
const STOP_GRACE_MS = 3000;
const MESSAGE_LIMIT = 4000;

/** The usual folders an agent's program is installed in, after the PATH. */
export function searchFolders(env = process.env, home = env.HOME || homedir()) {
  const listed = [env.PATH, env.KINO_LOGIN_PATH].flatMap((list) => String(list ?? "").split(path.delimiter)).filter(Boolean);
  const usual = [path.join(home, ".local/bin"), path.join(home, ".claude/local"), path.join(home, ".npm-global/bin"), path.join(home, ".bun/bin"),
    path.join(home, ".volta/bin"), "/opt/homebrew/bin", "/usr/local/bin"];
  return [...new Set([...listed, ...usual])];
}

function executable(file) {
  try {
    if (!statSync(file).isFile()) return false;
    accessSync(file, constants.X_OK);
    return true;
  } catch { return false; }
}

/** The program for a kind ("claude-code", "codex" or "agy") on this computer, or null. */
export function findProgram(kind, env = process.env) {
  const program = PROGRAMS[kind];
  if (!program) return null;
  const configured = env[program.variable];
  if (configured) return executable(configured) ? configured : null;
  for (const folder of searchFolders(env)) {
    const file = path.join(folder, program.name);
    if (executable(file)) return file;
  }
  return null;
}

// The environment an agent runs with: the person's, without kino's own variables, and with the
// usual install folders on the PATH (its program may need node from there).
export function agentEnvironment(env = process.env) {
  const kept = Object.fromEntries(Object.entries(env).filter(([name]) => !/^(KINO_|MOTION_|OPEN_MOTION_|ELECTRON_RUN_AS_NODE$)/.test(name)));
  kept.PATH = searchFolders(env).join(path.delimiter);
  return kept;
}

/** The command line for an agent: providers/index.mjs turnCommand, under the name the crew's tests use. */
export const agentCommand = turnCommand;

/**
 * The program that runs a kino script (kino's MCP server, the ACP runner): the same one the app's
 * own agent connection uses, Electron in node mode in the desktop app and node otherwise.
 */
export function nodeProgram(env = process.env) {
  const extra = env.KINO_MCP_ENV ? JSON.parse(env.KINO_MCP_ENV) : {};
  return { command: env.KINO_MCP_COMMAND || process.execPath, env: extra.ELECTRON_RUN_AS_NODE ? { ELECTRON_RUN_AS_NODE: "1" } : {} };
}

/**
 * The agent's final message: last.txt (Codex, Antigravity), else the `result` of Claude Code's
 * JSON answer, else the end of what it printed.
 */
export async function finalMessage(folder) {
  const last = await readFile(path.join(folder, "last.txt"), "utf8").catch(() => "");
  if (last.trim()) return last.trim().slice(-MESSAGE_LIMIT);
  const out = (await readFile(path.join(folder, "out.log"), "utf8").catch(() => "")).trim();
  for (const line of out.split("\n").reverse()) {
    try {
      const parsed = JSON.parse(line);
      if (typeof parsed?.result === "string") return parsed.result.trim().slice(-MESSAGE_LIMIT);
    } catch { /* not the JSON answer */ }
  }
  return out.slice(-MESSAGE_LIMIT);
}

/**
 * The launcher. `directory` is <data>/agent/crew; `connection()` is {url, ownerToken} of this
 * kino; `onExit(id, {code, signal, message})` hears each agent's end.
 */
export function createLauncher({ directory, connection, onExit = () => {}, env = process.env, spawnProcess = spawn, now = Date.now }) {
  const children = new Map();
  let found = null;
  let foundAt = 0;
  let foundWith = null;

  /** Which kinds of agents this computer can start now: {"claude-code": bool, codex: bool, agy: bool}. */
  function available() {
    // Looked up again every 30 s, and at once when the login shell's PATH becomes known (ready.mjs).
    if (!found || now() - foundAt > FOUND_FOR_MS || foundWith !== env.KINO_LOGIN_PATH) {
      found = Object.fromEntries(Object.keys(PROGRAMS).map((kind) => [kind, Boolean(findProgram(kind, env))]));
      foundAt = now();
      foundWith = env.KINO_LOGIN_PATH;
    }
    return { ...found };
  }

  // kino's MCP server for the agent: the same program the app's own agent connection uses
  // (Electron in node mode in the desktop app, node otherwise), running crew-mcp.mjs.
  function mcpServer(agentFile) {
    const node = nodeProgram(env);
    return { command: node.command, args: [CREW_MCP, agentFile], env: node.env };
  }

  /** Starts the agent `member` with `prompt`. Returns its process facts {pid, folder, …}. */
  async function start(member, { binary, prompt, tools = "kino" }) {
    const folder = path.join(directory, member.id);
    await mkdir(path.join(folder, "work"), { recursive: true, mode: 0o700 });
    const { url, ownerToken } = connection();
    const agentFile = path.join(folder, "agent.json");
    await writeFile(agentFile, JSON.stringify({ version: 1, url, ownerToken: ownerToken ?? null, session: member.session }), { mode: 0o600 });
    const mcp = mcpServer(agentFile);
    await writeFile(path.join(folder, "mcp.json"), JSON.stringify({ mcpServers: { kino: mcp } }), { mode: 0o600 });
    await writeFile(path.join(folder, "last.txt"), "", { mode: 0o600 });
    const command = turnCommand(member.kind, { program: binary, prompt, folder, mcp, node: nodeProgram(env), tools });
    for (const file of command.files) await writeFile(path.join(folder, file.name), file.text, { mode: 0o600 });
    const { program, args } = command;
    const out = openSync(path.join(folder, "out.log"), "w", 0o600);
    const err = openSync(path.join(folder, "err.log"), "w", 0o600);
    let child;
    try {
      child = spawnProcess(program, args, { cwd: path.join(folder, "work"), env: { ...agentEnvironment(env), ...command.env }, detached: true, stdio: ["ignore", out, err] });
    } finally {
      closeSync(out);
      closeSync(err);
    }
    await new Promise((resolve, reject) => {
      child.once("spawn", resolve);
      child.once("error", reject);
    });
    children.set(member.id, child);
    child.once("exit", async (code, signal) => {
      children.delete(member.id);
      const message = await finalMessage(folder).catch(() => "");
      await onExit(member.id, { code, signal, message });
    });
    return { pid: child.pid, folder, log: path.join(folder, "out.log"), program: path.basename(program), startedAt: new Date(now()).toISOString(), exitedAt: null, exitCode: null };
  }

  function signalGroup(pid, signal) {
    try { process.kill(-pid, signal); return true; } catch {
      try { process.kill(pid, signal); return true; } catch { return false; }
    }
  }

  /** Ends an agent's process group: TERM, then KILL after 3 s. Resolves when it has exited. */
  async function stop(id) {
    const child = children.get(id);
    if (!child) return false;
    const exited = new Promise((resolve) => child.once("exit", resolve));
    signalGroup(child.pid, "SIGTERM");
    const timer = setTimeout(() => signalGroup(child.pid, "SIGKILL"), STOP_GRACE_MS);
    await exited;
    clearTimeout(timer);
    return true;
  }

  /**
   * An agent kino started before it restarted, recorded as still running: its process group is
   * ended when that process is still the agent (its command names the agent's own folder).
   */
  async function adopt(member) {
    const pid = member.process?.pid;
    const folder = member.process?.folder;
    if (!Number.isSafeInteger(pid) || !folder || !existsSync(folder)) return;
    let command = "";
    try { command = execFileSync("ps", ["-o", "command=", "-p", String(pid)], { encoding: "utf8", timeout: 2000, stdio: ["ignore", "pipe", "ignore"] }); } catch { return; }
    if (command.includes(folder)) signalGroup(pid, "SIGTERM");
  }

  /** Ends every agent kino started (kino is quitting). */
  function stopAll() {
    for (const child of children.values()) signalGroup(child.pid, "SIGTERM");
  }

  /** The end of an agent's output log (at most `bytes`). */
  async function log(id, bytes = 8192) {
    const text = await readFile(path.join(directory, id, "out.log"), "utf8").catch(() => "");
    const errors = await readFile(path.join(directory, id, "err.log"), "utf8").catch(() => "");
    return { out: text.slice(-bytes), err: errors.slice(-bytes) };
  }

  return { available, find: async (kind) => findProgram(kind, env), start, stop, stopAll, adopt, log, running: (id) => children.has(id) };
}
