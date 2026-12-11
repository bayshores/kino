// Command palette catalog and shared screen/project-selection helpers for Dashboard.jsx.

export const PROJECT_SCOPED_SCREENS = new Set(["brief", "turn", "variants", "board", "try", "approval", "stop"]);

// A and D on a stop: a stop is set to allow in settings, never by a key.
export const STOP_ALWAYS_OFF = "A and D are off on stops: a stop is set to allow only in settings › stops.";

const VIEW_COMMANDS = [
  ["chat", "chat with your agent and inline work steps"],
  ["agent", "the agent at work: its task, calls, why and next"],
  ["session", "needs you, agents, brief, stops, plan, media, renders"],
  ["log", "the agent's turns"],
  ["checks", "the quality findings"],
  ["notes", "notes and share-link comments"],
  ["seen", "the pictures the agent looked at"],
];

/** Builds the command palette item list (Cmd+K) reflecting live hold and follow states. */
export function buildCommandItems({ holdOn, follow }) {
  return [
    ...VIEW_COMMANDS.map(([id, hint]) => ({ id: `view-${id}`, words: id, hint, command: { action: "view", value: id } })),
    { id: "crew", words: "crew", hint: "every agent", keys: "F2", command: { action: "crew" } },
    { id: "inspire", words: "inspire", hint: "references", keys: "F3", command: { action: "inspire" } },
    { id: "library", words: "library", hint: "everything the agent can use", keys: "F4", command: { action: "library" } },
    { id: "projects", words: "projects", hint: "open, duplicate, Trash", command: { action: "projects" } },
    { id: "theme", words: "theme", hint: "dark or light", command: { action: "theme", value: null } },
    { id: "variants", words: "variants", hint: "compare and pick a variant", command: { action: "variants" } },
    { id: "picks", words: "picks", hint: "blind A or B", command: { action: "picks" } },
    { id: "storyboard", words: "storyboard", hint: "the board, read only", command: { action: "board" } },
    { id: "try", words: "try options", hint: "versions of one moment to pick from", command: { action: "try" } },
    { id: "render", words: "render", hint: "a final render of this scene", keys: "r", command: { action: "export", value: { quality: "final" } } },
    { id: "draft", words: "export draft", hint: "a quick draft render", command: { action: "export", value: { quality: "draft" } } },
    { id: "cancel", words: "cancel render", hint: "the newest render that runs", keys: "x", command: { action: "cancel-render" } },
    { id: "shares", words: "shares", hint: "share links: make, revoke", command: { action: "shares" } },
    { id: "hold", words: holdOn ? "release" : "hold", hint: holdOn ? "agent writes work again" : "pause agent writes", keys: "h", command: { action: "hold", value: !holdOn } },
    { id: "follow", words: "follow", hint: follow ? "follow the agent: on, turn off" : "follow the agent: off, turn on", keys: "f", command: { action: "follow" } },
    { id: "safe", words: "safe", hint: "the safe area on the frame", keys: "s", command: { action: "overlay", value: "safe" } },
    { id: "grid", words: "grid", hint: "a grid on the frame", keys: "g", command: { action: "overlay", value: "grid" } },
    { id: "boxes", words: "boxes", hint: "findings and the agents' marks on the frame", keys: "b", command: { action: "boxes" } },
    { id: "mark-seen", words: "mark seen", hint: "the timeline's ▾ changes", keys: "l", command: { action: "mark-seen" } },
    { id: "transcript", words: "transcript", hint: "every call, raw", keys: "t", command: { action: "transcript" } },
    { id: "settings", words: "settings", hint: "stops, approvals, rendering, agents", command: { action: "settings" } },
    { id: "help", words: "keys", hint: "every key", keys: "?", command: { action: "help" } },
  ];
}

/** Resolves the currently highlighted project on the Projects screen, respecting active/trash filter. */
export function selectedProjectOf(visibleProjects, allProjects, cursor) {
  const items = visibleProjects?.items ?? allProjects ?? [];
  const project = items[Math.min(cursor, items.length - 1)] ?? null;
  return { project, inTrash: visibleProjects?.view === "trash" };
}
