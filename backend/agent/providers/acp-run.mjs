#!/usr/bin/env node
// One turn of an ACP agent (Antigravity's `agy acp`), as a program: `node acp-run.mjs <turn.json>`.
//
// kino starts Claude Code and Codex as one process per turn that prints JSON lines. An ACP agent
// has to be talked to over its stdin and stdout instead, so this program does the talking and
// prints kino's turn events, one JSON object per line (claude-code.mjs lists them). The launcher
// and the chats can then treat all three agent apps the same way: start, read lines, stop.
//
// turn.json (private, written by kino): {program, args, cwd, mcp: {command, args, env}, prompt,
// session, model, tools, label, last}. `last` is the file that gets the final message.
// A TERM or INT signal asks the agent to stop its turn, then ends it.
import { spawn } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import { acpRequests, createAcpConnection, runAcpTurn } from "./acp.mjs";

const CANCEL_GRACE_MS = 1500;
const config = JSON.parse(await readFile(process.argv[2], "utf8"));
const label = config.label ?? "The agent";
const emit = (event) => process.stdout.write(`${JSON.stringify(event)}\n`);

// The agent runs with the person's environment (its own login), not as an Electron helper.
const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
const child = spawn(config.program, config.args ?? ["acp"], { cwd: config.cwd, env, stdio: ["pipe", "pipe", "inherit"] });
const control = {};
const connection = createAcpConnection({
  input: child.stdin,
  output: child.stdout,
  onNotification: (method, params) => { if (method === "session/update") control.update?.(params.update); },
  onRequest: acpRequests(config.tools ?? "kino"),
});
child.stdin.on("error", () => {});

let done = false;
async function finish(result) {
  if (done) return;
  done = true;
  if (config.last && result.text) await writeFile(config.last, result.text, { mode: 0o600 }).catch(() => {});
  emit({ type: "end", ok: result.ok, text: result.text ?? "", error: result.error ?? null, ...(result.signedOut ? { signedOut: true } : {}) });
  connection.close();
  child.kill("SIGTERM");
  process.exitCode = result.ok ? 0 : result.stopped ? 130 : 1;
}

child.once("error", () => finish({ ok: false, error: `The ${label} command could not start.` }));
child.once("exit", () => { connection.close(`${label} stopped before it answered`); });
for (const signal of ["SIGTERM", "SIGINT"]) {
  process.once(signal, () => {
    control.cancel?.();
    setTimeout(() => finish({ ok: false, stopped: true, error: `${label} stopped.` }), CANCEL_GRACE_MS).unref();
  });
}

finish(await runAcpTurn({ connection, cwd: config.cwd, mcp: config.mcp, prompt: config.prompt, session: config.session ?? null, model: config.model ?? null, label, emit, control }));
