// The agent apps kino can start from the person's own installs, with the person's own login:
// one list read by the server (backend/agent/providers/), the desktop app (desktop/agent-connect.mjs)
// and the dashboard (frontend/dashboard/agentApps.js), so the three never disagree.
//
// Each entry:
//   kind        the id kino stores ("claude-code", "codex", "agy")
//   label       the app's name as people know it
//   program     the program kino looks for on this computer
//   variable    the environment variable that names that program's path instead (launcher.mjs)
//   signIn      the command the person runs in a terminal to sign in
//   installUrl  the app's official install page, shown while it is not installed
//   tools       how the agent is told to name kino's tools in its prompt
//   clientWords words in an MCP client's name that mean this app (matchAgentAppKind)
//
// Plain JavaScript only: no Node or browser APIs, so every layer can import it.

/** The name kino's MCP server has in an Antigravity (ACP) session: not "kino", which the person's own config may use. */
export const ACP_SERVER = "kino_app";

const entry = (fields) => Object.freeze({ ...fields, clientWords: Object.freeze(fields.clientWords) });

/** The agent apps, in the order kino lists them. */
export const AGENT_APP_LIST = Object.freeze([
  entry({
    kind: "claude-code",
    label: "Claude Code",
    program: "claude",
    variable: "KINO_CLAUDE",
    signIn: "claude auth login",
    installUrl: "https://code.claude.com/docs/en/overview",
    tools: "mcp__kino__*",
    clientWords: ["claude"],
  }),
  entry({
    kind: "codex",
    label: "Codex",
    program: "codex",
    variable: "KINO_CODEX",
    signIn: "codex login",
    installUrl: "https://github.com/openai/codex",
    tools: "the tools of the kino MCP server",
    clientWords: ["codex"],
  }),
  entry({
    kind: "agy",
    label: "Antigravity",
    program: "agy",
    variable: "KINO_AGY",
    signIn: "agy",
    installUrl: "https://antigravity.google/download",
    tools: `mcp_${ACP_SERVER}_*`,
    clientWords: ["antigravity"],
  }),
]);

/** The agent apps by kind. */
export const AGENT_APPS = Object.freeze(Object.fromEntries(AGENT_APP_LIST.map((app) => [app.kind, app])));

/** The kinds, in the order kino lists them. */
export const AGENT_APP_KINDS = Object.freeze(AGENT_APP_LIST.map((app) => app.kind));

/** The agent app of `kind`, or null for a kind kino cannot start. */
export function agentApp(kind) {
  return typeof kind === "string" && Object.hasOwn(AGENT_APPS, kind) ? AGENT_APPS[kind] : null;
}

/**
 * The kind of agent app an MCP client's name means ("claude-code", "codex-mcp-client",
 * "Antigravity"), or null when it is none of them. The first app in list order whose kind is
 * the whole name, or whose client word is in it, wins.
 */
export function matchAgentAppKind(name) {
  const text = String(name ?? "").toLowerCase();
  if (!text) return null;
  return AGENT_APP_LIST.find((app) => text === app.kind || app.clientWords.some((word) => text.includes(word)))?.kind ?? null;
}
