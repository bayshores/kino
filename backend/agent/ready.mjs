// Whether each agent app kino can start is ready on this computer: found, its version, signed in.
//
// - Found: launcher.mjs findProgram (KINO_CLAUDE / KINO_CODEX / KINO_AGY, the PATH, the usual
//   install folders). An app opened from the Finder has a short PATH, so when a program is
//   missing the login shell is asked for its PATH once (loginPath) and that is searched too.
// - Version: `<program> --version`.
// - Signed in: the app's own answer. Claude Code: `claude auth status` (exit code and its
//   `loggedIn`; nothing else of its answer is read or kept). Codex: `codex login status` (exit
//   code). Antigravity: an ACP session/new, which answers "authentication required" when signed
//   out (no prompt is sent, so nothing is spent). kino reads no token or credential file.
// - The answers are kept 60 s (and until asked again with fresh), one check at a time per app.
import { execFile, spawn } from "node:child_process";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { agentEnvironment, findProgram } from "./launcher.mjs";
import { AcpError, createAcpConnection } from "./providers/acp.mjs";
import { PROVIDER_KINDS, PROVIDERS } from "./providers/index.mjs";

const CHECK_MS = 8000;
const SHELL_MS = 5000;
const KEPT_MS = 60_000;
const AUTH_REQUIRED = -32000;

/** Runs a program and answers {code, out} (code null when it could not run or took too long). */
function runProgram(program, args, { env, timeout = CHECK_MS, cwd } = {}) {
  return new Promise((resolve) => {
    execFile(program, args, { env, cwd, timeout, maxBuffer: 256 * 1024, encoding: "utf8" }, (error, stdout, stderr) => {
      const code = !error ? 0 : Number.isInteger(error.code) ? error.code : null;
      resolve({ code, out: `${stdout ?? ""}${stderr ?? ""}` });
    });
  });
}

/** "2.1.337" from "2.1.337 (Claude Code)" or "codex-cli 0.169.0", or null. */
export const versionOf = (text) => /(\d+\.\d+(?:\.\d+)?)/.exec(String(text ?? ""))?.[1] ?? null;

/**
 * The PATH of the person's login shell (what a terminal has), or null. The shell prints it between
 * two marks, so anything its start files print is left out.
 */
export async function loginPath(env = process.env, run = runProgram) {
  const shell = env.SHELL;
  if (!shell || !path.isAbsolute(shell)) return null;
  const { out } = await run(shell, ["-ilc", 'printf "%s" "__KINO_PATH__${PATH}__KINO_END__"'], { env, timeout: SHELL_MS });
  const found = /__KINO_PATH__([^\n]*?)__KINO_END__/.exec(out ?? "")?.[1];
  return found && found.includes("/") ? found : null;
}

// Antigravity: true when a session opens, false when it answers "authentication required".
function acpSignedIn(program, { env, cwd }) {
  return new Promise((resolve) => {
    let child;
    try { child = spawn(program, ["acp"], { cwd, env, stdio: ["pipe", "pipe", "ignore"] }); } catch { resolve(null); return; }
    const done = (answer) => { clearTimeout(timer); connection.close(); child.kill("SIGTERM"); resolve(answer); };
    const timer = setTimeout(() => done(null), CHECK_MS);
    child.once("error", () => done(null));
    child.stdin.on("error", () => {});
    const connection = createAcpConnection({ input: child.stdin, output: child.stdout });
    (async () => {
      const hello = await connection.request("initialize", { protocolVersion: 1, clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false }, clientInfo: { name: "kino", version: "1" } });
      const session = await connection.request("session/new", { cwd, mcpServers: [] });
      if (hello?.agentCapabilities?.sessionCapabilities?.close && session?.sessionId) await connection.request("session/close", { sessionId: session.sessionId }).catch(() => {});
      return true;
    })().then(done, (error) => done(error instanceof AcpError && (error.code === AUTH_REQUIRED || /auth|log ?in|sign ?in/i.test(error.message)) ? false : null));
  });
}

const SIGNED_IN = {
  "claude-code": async (program, { env, run }) => {
    const { code, out } = await run(program, ["auth", "status"], { env });
    if (code === 1) return false;
    if (code !== 0) return null;
    try { return JSON.parse(out).loggedIn === true; } catch { return true; }
  },
  codex: async (program, { env, run }) => {
    const { code } = await run(program, ["login", "status"], { env });
    return code == null ? null : code === 0;
  },
  agy: (program, { env, cwd, acp }) => acp(program, { env, cwd }),
};

/**
 * The checks. `directory` is <data>/agent/ready (the folder an ACP check runs in). `env` is the
 * server's environment; a login PATH found here is put in env.KINO_LOGIN_PATH, which the launcher
 * searches too.
 */
export function createReady({ directory, env = process.env, run = runProgram, acp = acpSignedIn, checkRecorder = null, now = Date.now }) {
  const kept = new Map();
  const running = new Map();
  let toolsKept = null;
  let toolsRunning = null;
  let shell = null;

  // The login shell's PATH, read once for this kino (every check that misses a program waits for the same read).
  function shellFolders() {
    shell ??= env.KINO_LOGIN_PATH ? Promise.resolve() : loginPath(env, run).catch(() => null).then((found) => { if (found) env.KINO_LOGIN_PATH = found; });
    return shell;
  }

  async function check(kind) {
    const provider = PROVIDERS[kind];
    let program = findProgram(kind, env);
    if (!program) {
      await shellFolders();
      program = findProgram(kind, env);
    }
    const base = { kind, label: provider.label, program: provider.program, signIn: provider.signIn };
    if (!program) return { ...base, state: "missing", found: false, path: null, version: null, signedIn: null };
    const childEnv = agentEnvironment(env);
    await mkdir(directory, { recursive: true, mode: 0o700 }).catch(() => {});
    const [version, signedIn] = await Promise.all([
      run(program, ["--version"], { env: childEnv }).then(({ out }) => versionOf(out)),
      SIGNED_IN[kind](program, { env: childEnv, cwd: directory, run, acp }).catch(() => null),
    ]);
    // "unknown": the app did not say (it took too long, or is too old to have the command).
    return { ...base, state: signedIn === false ? "signed-out" : signedIn === true ? "ready" : "unknown", found: true, path: program, version, signedIn };
  }

  /** One app's state: {kind, label, state: "ready"|"signed-out"|"missing"|"unknown", found, path, version, signedIn, signIn, program}. */
  function one(kind, { fresh = false } = {}) {
    if (!PROVIDERS[kind]) return Promise.resolve(null);
    const before = kept.get(kind);
    if (!fresh && before && now() - before.at < KEPT_MS) return Promise.resolve(before.value);
    if (!running.has(kind)) {
      running.set(kind, check(kind).then((value) => { kept.set(kind, { at: now(), value }); return value; }).finally(() => running.delete(kind)));
    }
    return running.get(kind);
  }

  async function probeTool(command, args) {
    const toolEnv = env.KINO_LOGIN_PATH
      ? { ...env, PATH: [env.PATH, env.KINO_LOGIN_PATH].filter(Boolean).join(path.delimiter) }
      : env;
    const { code } = await run(command, args, { env: toolEnv, timeout: 3000 }).catch(() => ({ code: null }));
    return { ok: code === 0 };
  }

  async function probeTools() {
    const ffmpegCmd = env.KINO_FFMPEG ?? env.OPEN_MOTION_FFMPEG ?? "ffmpeg";
    const ffprobeCmd = env.KINO_FFPROBE ?? env.OPEN_MOTION_FFPROBE ?? "ffprobe";
    const gifskiCmd = env.KINO_GIFSKI ?? "gifski";
    const defaultRecorder = async () => ({
      supported: process.platform === "darwin" || Boolean(env.KINO_RECORDER_HELPER),
      helper: false,
      screenPermission: null,
    });
    const [ffmpeg, ffprobe, gifski, recorder] = await Promise.all([
      probeTool(ffmpegCmd, ["-version"]),
      probeTool(ffprobeCmd, ["-version"]),
      probeTool(gifskiCmd, ["--version"]),
      Promise.resolve((checkRecorder ?? defaultRecorder)()).catch(() => ({
        supported: process.platform === "darwin" || Boolean(env.KINO_RECORDER_HELPER),
        helper: false,
        screenPermission: null,
      })),
    ]);
    return { ffmpeg, ffprobe, gifski, recorder };
  }

  /** Fast cached tool readiness: { ffmpeg: { ok }, ffprobe: { ok }, gifski: { ok }, recorder: { supported, helper, screenPermission } }. */
  function tools({ fresh = false } = {}) {
    if (!fresh && toolsKept && now() - toolsKept.at < KEPT_MS) return Promise.resolve(toolsKept.value);
    if (!toolsRunning) {
      toolsRunning = probeTools().then((value) => { toolsKept = { at: now(), value }; return value; }).finally(() => { toolsRunning = null; });
    }
    return toolsRunning;
  }

  /** Every app's state, in the order kino lists them. */
  const all = (options) => Promise.all(PROVIDER_KINDS.map((kind) => one(kind, options)));

  return { one, all, tools };
}
