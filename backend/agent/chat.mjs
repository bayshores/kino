// Chats kino owns: the person types in the kino app, and kino runs their own agent app (Claude
// Code, Codex or Antigravity: providers/) one turn at a time with kino's MCP server. No plugin,
// no setup, no terminal: the app is started from the person's install with their own login.
//
// - A chat: {id, app, session (its id at the agent app, known after its first turn), agent (its
//   kino session, so every turn is the same agent on the dashboard), projectId (the project its
//   agent last created, opened or named; null until then), messages}. A project's agent state
//   holds `chat: {id, at}`: the chat that works on it. Continue and the note that wakes an agent
//   (resume.mjs, the dashboard's wake rules) go to that chat: it publishes {type:"resume"} too.
// - One turn is one process (providers turnCommand, streamed) in <data>/agent/chat/<id>/work,
//   in its own process group. What it prints becomes turn events (createTurnReader). The
//   dashboard gets {type:"chat"} when a message or the state changes (with the new message) and
//   {type:"chat-words"} with the message being written, at most every 100 ms (neither is kept
//   for replay: a snapshot has the whole chat).
// - One turn at a time per chat. A message typed while a turn runs waits and starts the next turn.
// - Files, all private: chat.json (the chat), agent.json and mcp.json (kino's MCP server for it,
//   crew-mcp.mjs), last.txt, turn.json (Antigravity). No log files: a turn's output is read from
//   a pipe, and only the last 2,000 characters of its error output are kept, in memory.
// - Limits: 200 messages and 256 KB of text a chat (oldest dropped); 100 chat folders (the oldest
//   that is not running is deleted first); 20 idle chats in memory.
import { spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { mkdir, readdir, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { continuePrompt } from "../../engine/continuePrompt.js";
import { dimensionsForFormat, matchFormatPreset, VIDEO_ASPECT_IDS, VIDEO_RESOLUTION_IDS } from "../../engine/blocks/formats.js";
import { fpsLabel, parseFps } from "../../engine/frameRate.js";
import { agentEnvironment, CREW_MCP, findProgram, nodeProgram } from "./launcher.mjs";
import { createTurnReader, PROVIDER_KINDS, PROVIDERS, turnCommand } from "./providers/index.mjs";

const PROJECT = /^[A-Za-z0-9_-]{1,128}$/;
const CHAT_ID = /^[a-f0-9]{12}$/;
const MESSAGES_KEPT = 200;
const TEXT_KEPT = 256 * 1024;
const MESSAGE_LIMIT = 8000;
const SHOWN_MESSAGES = 50;
const SHOWN_LENGTH = 4000;
const FOLDERS_KEPT = 100;
const IDLE_CHATS_KEPT = 20;
const PROJECTS_KEPT = 500;
const WORDS_EVERY_MS = 100;
const ERRORS_KEPT = 2000;
const STOP_GRACE_MS = 3000;
// A new message on the first screen goes on with the chat that has no project yet when that chat
// is this recent (its agent asked what to make); an older one is left and a new chat starts.
const SAME_CHAT_MS = 30 * 60 * 1000;
// A parent agent app's own variables (when kino itself was started from one) describe that
// session, not the chat's.
const PARENT_SESSION = ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_PROJECT_DIR", "CODEX_THREAD_ID"];
export const CHAT_TOOLS = Object.freeze(["kino", "read"]);

export class ChatError extends Error {
  constructor(code, message, status = 400) {
    super(message);
    this.code = code;
    this.status = status;
  }
}

function cleanSpec(spec) {
  if (!spec || typeof spec !== "object" || Array.isArray(spec)) return null;
  const rawAspect = typeof spec.aspect === "string" && VIDEO_ASPECT_IDS.includes(spec.aspect) ? spec.aspect : null;
  const rawResText = typeof spec.resolution === "string" ? spec.resolution.trim().toLowerCase() : null;
  const rawResolution = rawResText && VIDEO_RESOLUTION_IDS.includes(rawResText) ? rawResText : null;
  const rawW = Number(spec.width);
  const rawH = Number(spec.height);
  const hasDims = Number.isFinite(rawW) && Number.isFinite(rawH) && rawW >= 64 && rawH >= 64 && rawW <= 4096 && rawH <= 4096;
  const rate = spec.fps !== undefined && spec.fps !== null ? parseFps(spec.fps) : null;
  if (!hasDims && !rawAspect && !rawResolution && !rate) return null;
  let width = hasDims ? Math.round(rawW) : null;
  let height = hasDims ? Math.round(rawH) : null;
  let aspect = rawAspect;
  let resolution = rawResolution;
  if ((!width || !height) && (aspect || resolution)) {
    const dims = dimensionsForFormat(aspect ?? "16:9", resolution ?? "1080p");
    width = dims.width;
    height = dims.height;
    aspect = aspect ?? "16:9";
    resolution = resolution ?? "1080p";
  } else if (width && height && (!aspect || !resolution)) {
    const matched = matchFormatPreset(width, height);
    aspect = aspect ?? matched.aspect;
    resolution = resolution ?? matched.resolution;
  } else if (!width || !height) {
    const dims = dimensionsForFormat("16:9", "1080p");
    width = dims.width;
    height = dims.height;
    aspect = "16:9";
    resolution = "1080p";
  }
  const fps = rate ?? 30;
  return { aspect, resolution, width, height, fps };
}

function specPromptLine(spec) {
  const clean = cleanSpec(spec);
  if (!clean) return null;
  const rateText = fpsLabel(clean.fps);
  return `Video format: ${clean.width}x${clean.height} (${clean.aspect}, ${clean.resolution}) at ${rateText} fps. Use width:${clean.width}, height:${clean.height}, fps:${rateText} when calling project {action:"create"}.`;
}

/** The first prompt of a chat: who the agent works for, how, on which project, then the message. */
export function firstPrompt({ app, text, project = null, tools = "kino", spec = null }) {
  const clean = cleanSpec(spec);
  const specLine = !project && clean ? specPromptLine(clean) : null;
  return [
    `You are the agent inside the kino app. The person types to you there and watches the video change. You make and change videos only through kino's tools (${PROVIDERS[app].tools}).`,
    'Call status first. If you have not used kino before, call library {topic:"guide"} and follow it.',
    project ? projectLine(project, clean) : 'This chat has no project yet. When you know what to make, make a new one with project {action:"create"} and work only in it. The project that status shows now is other work: leave it as it is.',
    'The person reads the kino app, not a terminal: ask a question that has a few answers with notes {action:"ask"}, and end each turn with one or two short plain sentences for them.',
    tools === "read" ? "You may also read files and search the web. You cannot run commands or change files outside kino." : "You have no shell and no file tools: everything goes through kino.",
    ...(specLine ? ["", specLine] : []),
    "",
    "The person's message:",
    text,
  ].join("\n");
}

const projectLine = (project, spec = null) => {
  const details = [];
  if (project.name) details.push(project.name);
  const width = Number.isFinite(Number(project.width)) ? Math.round(Number(project.width)) : spec?.width ?? null;
  const height = Number.isFinite(Number(project.height)) ? Math.round(Number(project.height)) : spec?.height ?? null;
  const fps = parseFps(project.fps ?? spec?.fps);
  if (width && height) details.push(`${width}x${height}`);
  if (fps) details.push(`${fpsLabel(fps)} fps`);
  return `Work in kino project "${project.id}"${details.length ? ` (${details.join(", ")})` : ""}: pass project:"${project.id}" in every kino call.`;
};

function signalGroup(pid, signal) {
  try { process.kill(-pid, signal); } catch {
    try { process.kill(pid, signal); } catch { /* it ended already */ }
  }
}

/**
 * The chats. `directory` is <data>/agent/chat; `agentState` the per-project agent state store;
 * `connection()` is {url, ownerToken} of this kino; `publish(event, {keep})` the dashboard's
 * stream; `ready` the ready checks (ready.mjs); `settings()` the person's settings (agents.app,
 * agents.tools); `projectName(id)` a project's name. Tests give `spawnProcess` and `signal`.
 */
export function createChats({ directory, agentState, connection, publish = () => {}, ready = null, settings = () => ({}), projectName = async () => "", noteMediaUse = null, env = process.env, spawnProcess = spawn, signal = signalGroup, now = Date.now }) {
  const chats = new Map();
  const bySession = new Map();
  const ofProject = new Map();
  const pendingKeys = new Map();
  let newest = null;
  const iso = () => new Date(now()).toISOString();
  const alive = (chat) => chat?.run?.state === "starting" || chat?.run?.state === "running";
  const folderOf = (id) => path.join(directory, id);

  function serializeKey(key, fn) {
    const k = String(key);
    const result = (pendingKeys.get(k) ?? Promise.resolve()).then(fn);
    const ended = result.catch(() => {});
    pendingKeys.set(k, ended);
    ended.then(() => { if (pendingKeys.get(k) === ended) pendingKeys.delete(k); });
    return result;
  }

  function cleanMediaIds(mediaIds) {
    if (!Array.isArray(mediaIds)) return [];
    const unique = new Set();
    for (const id of mediaIds) {
      if (typeof id === "string" && /^[A-Za-z0-9_.-]{1,128}$/.test(id)) {
        unique.add(id);
        if (unique.size >= 50) break;
      }
    }
    return [...unique];
  }

  // ---- the chat on disk ----

  function save(chat) {
    const text = JSON.stringify({ version: 1, id: chat.id, app: chat.app, session: chat.session, agent: chat.agent, projectId: chat.projectId, createdAt: chat.createdAt, at: iso(), messages: chat.messages });
    chat.saving = (chat.saving ?? Promise.resolve()).catch(() => {}).then(async () => {
      const target = path.join(folderOf(chat.id), "chat.json");
      const temporary = `${target}.${randomUUID()}.tmp`;
      await writeFile(temporary, text, { mode: 0o600 });
      await rename(temporary, target);
    }).catch(() => {});
    return chat.saving;
  }

  function keep(chat) {
    chats.delete(chat.id);
    chats.set(chat.id, chat);
    bySession.set(chat.agent, chat);
    // The chats used longest ago leave memory (they are on disk), never one whose turn runs.
    for (const [id, other] of chats) {
      if (chats.size <= IDLE_CHATS_KEPT) break;
      if (alive(other) || other === chat) continue;
      chats.delete(id);
      bySession.delete(other.agent);
    }
    return chat;
  }

  async function load(id) {
    if (!CHAT_ID.test(String(id ?? ""))) return null;
    if (chats.has(id)) return chats.get(id);
    let saved;
    try { saved = JSON.parse(await readFile(path.join(folderOf(id), "chat.json"), "utf8")); } catch { return null; }
    if (chats.has(id)) return chats.get(id);
    if (saved?.version !== 1 || saved.id !== id || !PROVIDERS[saved.app] || typeof saved.agent !== "string") return null;
    return keep({ id, app: saved.app, session: typeof saved.session === "string" ? saved.session : null, agent: saved.agent,
      projectId: PROJECT.test(saved.projectId ?? "") ? saved.projectId : null, createdAt: saved.createdAt ?? iso(), touchedAt: Date.parse(saved.at) || 0,
      messages: Array.isArray(saved.messages) ? saved.messages.filter((message) => message && typeof message.text === "string").slice(-MESSAGES_KEPT) : [], run: null, waiting: [], pendingMediaIds: new Set(),
      nextMessage: 1 + Math.max(0, ...(Array.isArray(saved.messages) ? saved.messages : []).map((message) => Number(String(message?.id ?? "").slice(1)) || 0)) });
  }

  // At most FOLDERS_KEPT chat folders: the oldest ones that are not running are deleted.
  async function trimFolders() {
    const names = (await readdir(directory).catch(() => [])).filter((name) => CHAT_ID.test(name));
    if (names.length <= FOLDERS_KEPT) return;
    const aged = await Promise.all(names.map(async (name) => ({ name, at: (await stat(path.join(directory, name, "chat.json")).catch(() => null))?.mtimeMs ?? 0 })));
    aged.sort((a, b) => a.at - b.at);
    for (const { name } of aged.slice(0, names.length - FOLDERS_KEPT)) {
      if (alive(chats.get(name))) continue;
      const gone = chats.get(name);
      if (gone) { chats.delete(name); bySession.delete(gone.agent); }
      await rm(folderOf(name), { recursive: true, force: true }).catch(() => {});
    }
  }

  async function create(app) {
    const id = randomBytes(6).toString("hex");
    await mkdir(path.join(folderOf(id), "work"), { recursive: true, mode: 0o700 });
    const chat = keep({ id, app, session: null, agent: randomBytes(18).toString("base64url"), projectId: null, createdAt: iso(), touchedAt: now(), messages: [], run: null, waiting: [], pendingMediaIds: new Set(), nextMessage: 1 });
    await save(chat);
    trimFolders().catch(() => {});
    return chat;
  }

  // ---- which chat works on a project ----

  async function chatOf(projectId) {
    if (!PROJECT.test(String(projectId ?? ""))) return null;
    if (!ofProject.has(projectId)) {
      const state = await agentState.read(projectId).catch(() => null);
      if (ofProject.size >= PROJECTS_KEPT) ofProject.delete(ofProject.keys().next().value);
      ofProject.set(projectId, CHAT_ID.test(state?.chat?.id ?? "") ? state.chat.id : null);
    }
    const id = ofProject.get(projectId);
    return id ? load(id) : null;
  }

  async function attach(chat, projectId) {
    const moved = chat.projectId !== projectId;
    chat.projectId = projectId;
    if (newest === chat) newest = null;
    if (ofProject.get(projectId) !== chat.id) {
      ofProject.delete(projectId);
      ofProject.set(projectId, chat.id);
      // kino continues this chat itself, so the agent app's own chat kept for Continue goes.
      await agentState.update(projectId, (state) => { state.chat = { id: chat.id, at: iso() }; state.appSession = null; });
    }
    if (chat.pendingMediaIds?.size) {
      const ids = [...chat.pendingMediaIds];
      chat.pendingMediaIds.clear();
      await Promise.resolve(noteMediaUse?.(projectId, ids)).catch(() => {});
    }
    if (moved) { save(chat); tell(chat); }
  }

  // ---- what the dashboard sees ----

  const shownMessage = (message) => ({ id: message.id, from: message.from, at: message.at, text: message.text.length > SHOWN_LENGTH ? `${message.text.slice(0, SHOWN_LENGTH - 1)}…` : message.text });
  const facts = (chat) => ({
    id: chat.id, app: chat.app, label: PROVIDERS[chat.app].label, projectId: chat.projectId,
    state: chat.run?.state ?? "idle", stopped: Boolean(chat.run?.stopped), error: chat.run?.error ?? null, tool: alive(chat) ? chat.run.tool ?? null : null,
    startedAt: chat.run?.startedAt ?? null, endedAt: chat.run?.endedAt ?? null, waiting: chat.waiting.length,
  });
  const shown = (chat) => (chat ? { ...facts(chat), words: alive(chat) ? chat.run.words : "", messages: chat.messages.slice(-SHOWN_MESSAGES).map(shownMessage) } : null);

  // The chat's run in the words of Continue (resume.mjs view).
  const resumeOf = (chat) => {
    const run = chat.run;
    return { possible: env.KINO_CONTINUE !== "0" && Boolean(findProgram(chat.app, env)), chat: true,
      run: run ? { state: run.state, called: run.called || Boolean(run.reply), stopped: run.stopped, error: run.error, reply: run.reply ?? null, startedAt: run.startedAt, endedAt: run.endedAt } : null };
  };

  function tell(chat, message = null) {
    publish({ type: "chat", projectId: chat.projectId, chat: facts(chat), ...(message ? { message: shownMessage(message) } : {}) }, { keep: false });
    if (chat.projectId && ofProject.get(chat.projectId) === chat.id) publish({ type: "resume", projectId: chat.projectId, resume: resumeOf(chat) });
  }

  function tellWords(chat) {
    const run = chat.run;
    if (!run || run.wordsTimer) return;
    run.wordsTimer = setTimeout(() => {
      run.wordsTimer = null;
      if (chat.run === run && alive(chat)) publish({ type: "chat-words", projectId: chat.projectId, id: chat.id, words: run.words }, { keep: false });
    }, WORDS_EVERY_MS);
    run.wordsTimer.unref?.();
  }

  function addMessage(chat, from, text) {
    const message = { id: `m${chat.nextMessage++}`, from, text: String(text).slice(0, MESSAGE_LIMIT), at: iso() };
    chat.messages.push(message);
    chat.messages = chat.messages.slice(-MESSAGES_KEPT);
    for (let size = chat.messages.reduce((sum, entry) => sum + entry.text.length, 0); size > TEXT_KEPT && chat.messages.length > 1;) size -= chat.messages.shift().text.length;
    chat.touchedAt = now();
    return message;
  }

  /** The project's chat (or, with no project, the chat that has no project yet), or null. */
  async function view(projectId = null) {
    if (projectId) return shown(await chatOf(projectId));
    return newest && !newest.projectId ? shown(newest) : null;
  }

  /**
   * The project's chat in the words of Continue (resume.mjs view): {possible, run}, or null when
   * no chat of kino's works on it. The dashboard's wake rules then work for both.
   */
  async function resumeView(projectId) {
    const chat = await chatOf(projectId);
    return chat ? resumeOf(chat) : null;
  }

  // ---- one turn ----

  // The chat is busy from here on (before anything is awaited), so two turns never start at once.
  function newRun(chat) {
    chat.run = { state: "starting", called: false, stopped: false, error: null, reply: null, startedAt: iso(), endedAt: null, tool: null, words: "", wordsTimer: null, child: null };
    return chat.run;
  }

  // Starts the turn's process. `prompt` is a promise of the prompt (reading a project's name waits).
  async function startTurn(chat, run, prompt) {
    const program = findProgram(chat.app, env);
    const folder = folderOf(chat.id);
    const failed = (error) => {
      chat.waiting = [];
      Object.assign(run, { state: "failed", error, endedAt: iso(), child: null });
      tell(chat);
    };
    if (!program) return failed(`${PROVIDERS[chat.app].program} was not found on this computer. Install ${PROVIDERS[chat.app].label}, then try again.`);
    // If the cached readiness check already knows this app is signed out, recheck fresh once
    // before spawning so a fresh sign-in works immediately while still-signed-out fails fast.
    if (ready) {
      let info = await ready.one(chat.app).catch(() => null);
      if (info?.state === "signed-out") {
        info = await ready.one(chat.app, { fresh: true }).catch(() => info);
        if (info?.state === "signed-out") {
          publish({ type: "readiness" });
          return failed(`${info.label} is not signed in. Run ${info.signIn} in a terminal, then try again.`);
        }
      }
    }
    let child;
    try {
      await mkdir(path.join(folder, "work"), { recursive: true, mode: 0o700 });
      const { url, ownerToken } = connection();
      const agentFile = path.join(folder, "agent.json");
      await writeFile(agentFile, JSON.stringify({ version: 1, url, ownerToken: ownerToken ?? null, session: chat.agent }), { mode: 0o600 });
      const node = nodeProgram(env);
      const mcp = { command: node.command, args: [CREW_MCP, agentFile], env: node.env };
      await writeFile(path.join(folder, "mcp.json"), JSON.stringify({ mcpServers: { kino: mcp } }), { mode: 0o600 });
      const tools = CHAT_TOOLS.includes(settings()?.agents?.tools) ? settings().agents.tools : "kino";
      const command = turnCommand(chat.app, { program, prompt: await prompt, folder, mcp, node, session: chat.session, tools, stream: true });
      for (const file of command.files) await writeFile(path.join(folder, file.name), file.text, { mode: 0o600 });
      const childEnv = { ...agentEnvironment(env), ...command.env };
      for (const name of PARENT_SESSION) delete childEnv[name];
      // Stopped before its process began.
      if (run.stopped) {
        Object.assign(run, { state: "ended", endedAt: iso() });
        tell(chat);
        // A message typed after stop() arrived while this run was still starting: drain it cleanly.
        if (chat.waiting.length) nextTurn(chat).catch(() => {});
        return;
      }
      child = spawnProcess(command.program, command.args, { cwd: path.join(folder, "work"), env: childEnv, detached: true, stdio: ["ignore", "pipe", "pipe"] });
    } catch (error) {
      return failed(`${PROVIDERS[chat.app].label} could not start: ${String(error?.message ?? error).slice(0, 160)}`);
    }
    run.child = child;
    const reader = createTurnReader(chat.app);
    let errors = "";
    const heardEvents = (events) => { for (const event of events) if (chat.run === run) turnEvent(chat, run, event); };
    child.stdout.setEncoding("utf8").on("data", (chunk) => heardEvents(reader.push(chunk)));
    child.stderr.setEncoding("utf8").on("data", (chunk) => { errors = `${errors}${chunk}`.slice(-ERRORS_KEPT); });
    child.once("error", () => { if (chat.run === run && alive(chat)) { clearTimeout(run.wordsTimer); failed(`The ${PROVIDERS[chat.app].program} command could not start.`); } });
    child.once("close", (code) => {
      run.child = null;
      heardEvents(reader.finish({ code: code ?? 1, errors }));
    });
    tell(chat);
  }

  function turnEvent(chat, run, event) {
    if (event.type === "session") {
      if (chat.session !== event.id) { chat.session = event.id; save(chat); }
    } else if (event.type === "words") {
      run.words = `${run.words}${event.text}`.slice(-MESSAGE_LIMIT);
      tellWords(chat);
    } else if (event.type === "said") {
      run.words = "";
      tell(chat, addMessage(chat, "agent", event.text));
    } else if (event.type === "tool") {
      run.tool = event.name;
    } else if (event.type === "end" && alive(chat)) {
      clearTimeout(run.wordsTimer);
      const ok = event.ok || run.stopped;
      Object.assign(run, { state: ok ? "ended" : "failed", error: ok ? null : event.error, endedAt: iso(), words: "", tool: null });
      let message = null;
      if (event.ok && event.text && chat.messages.at(-1)?.text !== event.text.slice(0, MESSAGE_LIMIT)) message = addMessage(chat, "agent", event.text);
      if (event.ok) run.reply = event.text || null;
      // The agent app no longer has this chat: the next message starts a new one there.
      if (!ok && /could not find this chat/.test(event.error ?? "")) chat.session = null;
      if (!ok && ready) {
        ready.one(chat.app, { fresh: true }).then(() => publish({ type: "readiness" })).catch(() => {});
      }
      if (!ok) chat.waiting = [];
      save(chat);
      tell(chat, message);
      // What the person typed while this turn ran is the next turn.
      if (ok && !run.stopped && chat.waiting.length) nextTurn(chat).catch(() => {});
      else if (run.stopped && chat.waiting.length) nextTurn(chat).catch(() => {});
    }
  }

  async function promptFor(chat, text, projectId, spec = null) {
    const clean = cleanSpec(spec);
    const project = projectId ? { id: projectId, name: await projectName(projectId).catch(() => ""), ...(clean ? { width: clean.width, height: clean.height, fps: clean.fps } : {}) } : null;
    const tools = CHAT_TOOLS.includes(settings()?.agents?.tools) ? settings().agents.tools : "kino";
    if (!chat.session) return firstPrompt({ app: chat.app, text, project, tools, spec: clean });
    return project && chat.projectId !== projectId ? `${projectLine(project, clean)}\n\n${text}` : text;
  }

  async function nextTurn(chat) {
    const last = chat.waiting.at(-1);
    const { text, projectId, spec } = { text: chat.waiting.map((entry) => entry.text).join("\n\n"), projectId: last?.projectId ?? null, spec: last?.spec ?? null };
    chat.waiting = [];
    await startTurn(chat, newRun(chat), promptFor(chat, text, projectId, spec));
  }

  // The agent app a new chat uses: the one asked for, else the person's setting, else the first ready one.
  async function pickApp(asked) {
    const wanted = asked ?? (settings()?.agents?.app || null);
    if (wanted) {
      if (!PROVIDERS[wanted]) throw new ChatError("unknown_app", `kino starts ${PROVIDER_KINDS.join(", ")}.`);
      if (ready) {
        let info = await ready.one(wanted).catch(() => null);
        if (info?.state === "signed-out") {
          info = await ready.one(wanted, { fresh: true }).catch(() => info);
          if (info?.state === "signed-out") {
            publish({ type: "readiness" });
            throw new ChatError("agent_signed_out", `${info.label} is not signed in. Run ${info.signIn} in a terminal, then try again.`, 424);
          }
        }
        if (info?.state === "missing") {
          info = await ready.one(wanted, { fresh: true }).catch(() => info);
          if (info?.state === "missing") {
            publish({ type: "readiness" });
            throw new ChatError("no_agent_app", `${info.program} was not found on this computer. Install ${info.label}, then try again.`, 424);
          }
        }
      }
      return wanted;
    }
    let states = ready ? await ready.all() : PROVIDER_KINDS.map((kind) => ({ kind, state: findProgram(kind, env) ? "unknown" : "missing" }));
    let first = states.find((entry) => entry.state === "ready") ?? states.find((entry) => entry.state === "unknown");
    if (!first && ready && states.some((entry) => entry.state === "signed-out")) {
      states = await ready.all({ fresh: true });
      first = states.find((entry) => entry.state === "ready") ?? states.find((entry) => entry.state === "unknown");
    }
    if (first) return first.kind;
    const signedOut = states.find((entry) => entry.state === "signed-out");
    if (signedOut) {
      publish({ type: "readiness" });
      throw new ChatError("agent_signed_out", `${signedOut.label} is not signed in. Run ${signedOut.signIn} in a terminal, then try again.`, 424);
    }
    throw new ChatError("no_agent_app", "kino found no agent app on this computer. Install Claude Code, Codex or Antigravity and sign in, then try again.", 424);
  }

  /**
   * The person's message. `project` is the project they are in (null on the first screen), `chat`
   * the id of the chat they see (it may have gone to a project since), `app` the agent app they
   * picked (null: the chat's own, else their setting), `fresh` starts a new chat. Answers the
   * chat's view.
   */
  async function send({ project = null, chat: seen = null, text, app = null, fresh = false, mediaIds = null, spec = null } = {}) {
    const words = String(text ?? "").trim();
    if (!words) throw new ChatError("empty", "Type what you want first.");
    if (words.length > MESSAGE_LIMIT) throw new ChatError("too_long", `A message is at most ${MESSAGE_LIMIT} characters.`);
    if (project != null && !PROJECT.test(String(project))) throw new ChatError("bad_project", "That is not a project id.");
    if (app != null && !PROVIDERS[app]) throw new ChatError("unknown_app", `kino starts ${PROVIDER_KINDS.join(", ")}.`);
    const attachedMedia = cleanMediaIds(mediaIds);
    const cleanedSpec = cleanSpec(spec);
    const key = project ?? seen ?? "__new__";
    return serializeKey(key, async () => {
      let chat = fresh ? null : project ? await chatOf(project) : (await load(seen)) ?? (newest && !newest.projectId && (alive(newest) || now() - newest.touchedAt < SAME_CHAT_MS) ? newest : null);
      // Another agent app cannot go on with this one's chat: it starts its own.
      if (chat && app && chat.app !== app && !alive(chat)) chat = null;
      if (!chat) {
        chat = await create(await pickApp(app));
        if (project) await attach(chat, project);
        else newest = chat;
      }
      keep(chat);
      if (attachedMedia.length) {
        if (chat.projectId) await Promise.resolve(noteMediaUse?.(chat.projectId, attachedMedia)).catch(() => {});
        else for (const id of attachedMedia) chat.pendingMediaIds.add(id);
      }
      const message = addMessage(chat, "you", words);
      save(chat);
      chat.waiting.push({ text: words, projectId: project ?? chat.projectId, spec: cleanedSpec });
      tell(chat, message);
      if (!alive(chat)) await nextTurn(chat);
      return shown(chat);
    });
  }

  /**
   * Starts the project's chat again with the continue sentence (a note or an answer waits for its
   * agent). `start`: a project without a chat gets one (the person pressed "Start agent").
   * Answers resumeView.
   */
  async function again(projectId, { start = false } = {}) {
    const key = projectId ?? "__new__";
    return serializeKey(key, async () => {
      let chat = await chatOf(projectId);
      if (!chat && start && PROJECT.test(String(projectId ?? ""))) {
        chat = await create(await pickApp(null));
        await attach(chat, projectId);
      }
      if (!chat) throw new ChatError("no_chat", "No chat of kino's works on this project.", 404);
      if (!alive(chat)) {
        keep(chat);
        await startTurn(chat, newRun(chat), projectName(projectId).catch(() => "").then((name) => promptFor(chat, continuePrompt(name, projectId), projectId)));
      }
      return resumeView(projectId);
    });
  }

  /** Stops the running turn of the project's chat (or of the chat `seen`, or the one with no project). Answers its view. */
  async function stop(projectId = null, seen = null) {
    const chat = projectId ? await chatOf(projectId) : (await load(seen)) ?? newest;
    const run = chat?.run;
    if (!chat || !alive(chat)) return shown(chat);
    if (run.stopping) {
      await run.stopping;
      return shown(chat);
    }
    run.stopped = true;
    chat.waiting = [];
    // Its process has not begun: startTurn ends the turn instead of starting it.
    if (!run.child) return shown(chat);
    const child = run.child;
    run.stopping = (async () => {
      const closed = new Promise((resolve) => child.once("close", resolve));
      signal(child.pid, "SIGTERM");
      const timer = setTimeout(() => signal(child.pid, "SIGKILL"), STOP_GRACE_MS);
      timer.unref?.();
      try { await closed; } finally { clearTimeout(timer); }
    })();
    await run.stopping;
    return shown(chat);
  }

  /** True when `session` (x-kino-session) is the agent of one of kino's chats in memory. */
  const owns = (session) => Boolean(session && bySession.has(session));

  /**
   * A call of a chat's agent ended well. `projectId` is the project it named, created or opened
   * (null when it named none): the chat works on that project from now on.
   */
  async function heard(session, projectId, { moves = true } = {}) {
    const chat = bySession.get(session);
    if (!chat) return;
    const run = chat.run;
    const first = alive(chat) && !run.called;
    if (first) Object.assign(run, { called: true, state: "running" });
    const here = projectId && PROJECT.test(projectId) && (moves || !chat.projectId) ? projectId : null;
    if (here && (chat.projectId !== here || ofProject.get(here) !== chat.id)) {
      const moved = chat.projectId !== here;
      await attach(chat, here);
      if (!moved) tell(chat);
    } else if (first) tell(chat);
  }

  /** Ends every turn (kino is quitting). */
  function stopAll() {
    for (const chat of chats.values()) if (alive(chat) && chat.run.child) { chat.run.stopped = true; signal(chat.run.child.pid, "SIGTERM"); }
  }

  return { send, again, stop, view, resumeView, owns, heard, stopAll };
}
