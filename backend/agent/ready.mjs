// Whether each agent app kino can start is ready on this computer: found, its version, signed in.
//
// - Found: launcher.mjs findProgram (KINO_CLAUDE / KINO_CODEX / KINO_AGY, the PATH, the usual
//   install folders). An app opened from the Finder has a short PATH, so when a program is
//   missing the login shell is asked for its PATH once (loginPath) and that is searched too.
// - Version: `<program> --version`.
// - Signed in: the app's own answer, asked by its adapter (providers/claude-code.mjs, codex.mjs,
//   agy.mjs checkSignedIn). kino reads no token or credential file.
// - The answers are kept 60 s (and until asked again with fresh), one check at a time per app.
import { execFile } from "node:child_process";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { agentEnvironment, findProgram, searchFolders } from "./launcher.mjs";
import { checkSignedIn, PROVIDER_KINDS, PROVIDERS } from "./providers/index.mjs";

const CHECK_MS = 8000;
const SHELL_MS = 5000;
const KEPT_MS = 60_000;
const NEEDED_FFMPEG_FILTERS = ["scdet", "signalstats"];
const NEEDED_FFMPEG_OPTION = "-fps_mode";

/** Runs a program and answers {code, out} (code null when it could not run or took too long). */
function runProgram(program, args, { env, timeout = CHECK_MS, cwd } = {}) {
  return new Promise((resolve) => {
    execFile(program, args, { env, cwd, timeout, maxBuffer: 512 * 1024, encoding: "utf8" }, (error, stdout, stderr) => {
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

/**
 * The checks. `directory` is <data>/agent/ready (the folder an ACP check runs in). `env` is the
 * server's environment; a login PATH found here is put in env.KINO_LOGIN_PATH, which the launcher
 * searches too. `acp` replaces Antigravity's ACP sign-in check (tests).
 */
export function createReady({ directory, env = process.env, run = runProgram, acp, checkRecorder = null, now = Date.now }) {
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
    const base = { kind, label: provider.label, program: provider.program, signIn: provider.signIn, installUrl: provider.installUrl };
    if (!program) return { ...base, state: "missing", found: false, path: null, version: null, signedIn: null };
    const childEnv = agentEnvironment(env);
    await mkdir(directory, { recursive: true, mode: 0o700 }).catch(() => {});
    const [version, signedIn] = await Promise.all([
      run(program, ["--version"], { env: childEnv }).then(({ out }) => versionOf(out)),
      Promise.resolve().then(() => checkSignedIn(kind, { program, env: childEnv, cwd: directory, run, acp })).catch(() => null),
    ]);
    // "unknown": the app did not say (it took too long, or is too old to have the command).
    return { ...base, state: signedIn === false ? "signed-out" : signedIn === true ? "ready" : "unknown", found: true, path: program, version, signedIn };
  }

  /** One app's state: {kind, label, state: "ready"|"signed-out"|"missing"|"unknown", found, path, version, signedIn, signIn, installUrl, program}. */
  function one(kind, { fresh = false } = {}) {
    if (!PROVIDERS[kind]) return Promise.resolve(null);
    const before = kept.get(kind);
    if (!fresh && before && now() - before.at < KEPT_MS) return Promise.resolve(before.value);
    if (!running.has(kind)) {
      running.set(kind, check(kind).then((value) => { kept.set(kind, { at: now(), value }); return value; }).finally(() => running.delete(kind)));
    }
    return running.get(kind);
  }

  function toolEnv() {
    const combined = searchFolders(env).join(path.delimiter);
    return combined ? { ...env, PATH: combined } : env;
  }

  async function runTool(command, args, timeout = 3000) {
    return run(command, args, { env: toolEnv(), timeout }).catch(() => ({ code: null, out: "" }));
  }

  async function probeSimpleTool(command, args) {
    let result = await runTool(command, args);
    if (result.code !== 0 && !env.KINO_LOGIN_PATH) {
      await shellFolders();
      result = await runTool(command, args);
    }
    return { ok: result.code === 0, version: result.code === 0 ? versionOf(result.out) : null };
  }

  async function probeFfmpeg(command) {
    let about = await runTool(command, ["-version"]);
    if (about.code !== 0 && !env.KINO_LOGIN_PATH) {
      await shellFolders();
      about = await runTool(command, ["-version"]);
    }
    if (about.code !== 0) {
      return { ok: false, installed: false, version: null, missingFilters: [], reason: "FFmpeg was not found." };
    }
    const version = /^ffmpeg version (\S+)/m.exec(about.out)?.[1] ?? versionOf(about.out);
    const [filters, help] = await Promise.all([
      runTool(command, ["-hide_banner", "-filters"], 4000),
      runTool(command, ["-hide_banner", "-h", "long"], 4000),
    ]);
    // Only flag missing filters when both probes exited cleanly (avoids false alarms on slow machines).
    if (filters.code === 0 && help.code === 0) {
      const missingFilters = NEEDED_FFMPEG_FILTERS.filter((name) => !new RegExp(`^\\s*\\S+\\s+${name}\\s`, "m").test(filters.out));
      if (!new RegExp(`^${NEEDED_FFMPEG_OPTION}\\b`, "m").test(help.out)) missingFilters.push(NEEDED_FFMPEG_OPTION);
      if (missingFilters.length) {
        return {
          ok: false,
          installed: true,
          version,
          missingFilters,
          reason: `FFmpeg${version ? ` ${version}` : ""} is missing ${missingFilters.join(", ")} (needs FFmpeg 5.1+).`,
        };
      }
    }
    return { ok: true, installed: true, version, missingFilters: [], reason: "" };
  }

  async function probeTools() {
    const ffmpegCmd = env.KINO_FFMPEG ?? env.OPEN_MOTION_FFMPEG ?? "ffmpeg";
    const ffprobeCmd = env.KINO_FFPROBE ?? env.OPEN_MOTION_FFPROBE ?? "ffprobe";
    const gifskiCmd = env.KINO_GIFSKI ?? "gifski";
    const platform = env.KINO_PLATFORM || process.platform;
    const defaultRecorder = async () => ({
      supported: platform === "darwin" || Boolean(env.KINO_RECORDER_HELPER),
      helper: false,
      screenPermission: null,
    });
    const [ffmpeg, ffprobe, gifski, recorder] = await Promise.all([
      probeFfmpeg(ffmpegCmd),
      probeSimpleTool(ffprobeCmd, ["-version"]),
      probeSimpleTool(gifskiCmd, ["--version"]),
      Promise.resolve((checkRecorder ?? defaultRecorder)()).catch(() => ({
        supported: platform === "darwin" || Boolean(env.KINO_RECORDER_HELPER),
        helper: false,
        screenPermission: null,
      })),
    ]);
    return { platform, ffmpeg, ffprobe, gifski, recorder };
  }

  /** Fast cached tool readiness: { platform, ffmpeg, ffprobe, gifski, recorder }. */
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
