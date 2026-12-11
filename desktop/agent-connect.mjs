// The settings screen's "agents" rows (frontend/dashboard/settings.jsx) and onboarding helpers:
// Cursor and VS Code open an install link (engine/agentLinks.js), Claude Desktop opens the
// extension that `npm run mcpb:pack` wrote, and onboarding can open an allowlisted agent install
// page, macOS Screen Recording System Settings, or Terminal for one of the three built-in agent
// sign-in commands. Only a trusted window may ask, and under automation nothing opens outside.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { PROVIDERS } from "../backend/agent/providers/index.mjs";

const LINK_FORMS = ["cursor://anysphere.cursor-deeplink/mcp/install?", "vscode:mcp/install?"];
const SYSTEM_SETTINGS_URLS = Object.freeze({
  "screen-recording": "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
});
const SIGN_IN_COMMANDS = Object.freeze({
  "claude-code": { label: "Claude Code", command: "claude auth login" },
  codex: { label: "Codex", command: "codex login" },
  agy: { label: "Antigravity", command: "agy" },
});
const AUTOMATION_REFUSED = "kino runs under automation, so nothing opens outside the app.";

/** Opens `url` with shell.openExternal when the sender is trusted and the link is an install link. */
export async function openAgentLink({ shell, trusted, url }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  if (typeof url !== "string" || url.length > 8192 || !LINK_FORMS.some((form) => url.startsWith(form)))
    return { ok: false, error: "Only an install link for Cursor or VS Code can be opened here." };
  try {
    await shell.openExternal(url, { activate: true });
    return { ok: true };
  } catch {
    return { ok: false, error: "That app could not open the link. Is it installed?" };
  }
}

/** Opens the official install page for a known built-in agent app ("claude-code", "codex", "agy"). */
export async function openInstallPage({ shell, trusted, kind }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  const provider = typeof kind === "string" ? PROVIDERS[kind] : null;
  if (!provider?.installUrl) return { ok: false, error: "Unknown agent app." };
  try {
    await shell.openExternal(provider.installUrl, { activate: true });
    return { ok: true };
  } catch (error) {
    return { ok: false, error: error?.message || "The browser could not open the install page." };
  }
}

/** Opens an allowlisted macOS System Settings pane (such as Screen Recording permission). */
export async function openSystemSettings({ shell, trusted, pane, platform = process.platform }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  if (platform !== "darwin") return { ok: false, error: "System Settings links are only available on macOS." };
  const url = typeof pane === "string" ? SYSTEM_SETTINGS_URLS[pane] : null;
  if (!url) return { ok: false, error: "That System Settings pane cannot be opened here." };
  try {
    await shell.openExternal(url, { activate: true });
    return { ok: true };
  } catch (error) {
    return { ok: false, error: error?.message || "System Settings could not be opened." };
  }
}

function defaultLaunchTerminal(scriptPath) {
  return new Promise((resolve, reject) => {
    execFile("open", ["-a", "Terminal", scriptPath], { timeout: 10_000 }, (error) => {
      if (error) reject(error);
      else resolve();
    });
  });
}

/**
 * Opens Terminal.app on macOS with a tiny private script that runs the allowlisted sign-in command
 * for a built-in agent app ("claude-code", "codex", or "agy"). Uses LaunchServices (`open -a Terminal`)
 * instead of AppleScript so macOS never asks for Automation permission.
 */
export async function openAgentSignIn({ shell, trusted, kind, scriptDir, platform = process.platform, launchTerminal = defaultLaunchTerminal }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  const entry = typeof kind === "string" ? SIGN_IN_COMMANDS[kind] : null;
  if (!entry) return { ok: false, error: "Unknown agent app." };
  if (shell?.automated) return { ok: false, error: AUTOMATION_REFUSED };
  if (platform !== "darwin") return { ok: false, error: `Open a terminal and run: ${entry.command}` };
  if (!scriptDir) return { ok: false, error: "Sign-in helper folder is unavailable." };
  try {
    await mkdir(scriptDir, { recursive: true, mode: 0o700 });
    const scriptPath = path.join(scriptDir, `sign-in-${kind}.command`);
    const lines = [
      "#!/bin/sh",
      'export PATH="$HOME/.local/bin:$HOME/.claude/local:$HOME/.npm-global/bin:$HOME/.bun/bin:$HOME/.volta/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"',
      "clear",
      `printf "Signing in to ${entry.label} for kino...\\n\\n"`,
      entry.command,
      "status=$?",
      'printf "\\n"',
      'if [ "$status" -eq 0 ]; then',
      '  printf "Signed in. Switch back to kino and it will detect your sign-in automatically.\\n"',
      "else",
      '  printf "Sign-in did not finish (exit code %s). You can run it again here.\\n" "$status"',
      "fi",
      "",
    ];
    await writeFile(scriptPath, lines.join("\n"), { mode: 0o700 });
    await chmod(scriptPath, 0o700);
    await launchTerminal(scriptPath);
    return { ok: true };
  } catch (error) {
    return { ok: false, error: error?.message || `Could not open Terminal. Copy and run: ${entry.command}` };
  }
}

/** "status" tells whether the extension is built; "open" hands it to Claude Desktop, else shows it in Finder. */
export async function claudeDesktopBundle({ shell, trusted, action, bundle }) {
  if (!trusted) return { ok: false, error: "This request is not allowed." };
  const built = existsSync(bundle);
  if (action === "status") return { ok: true, built };
  if (action !== "open") return { ok: false, error: "Unknown action." };
  if (!built) return { ok: false, built, error: "The extension is not built yet." };
  const failed = await shell.openPath(bundle);
  if (!failed) return { ok: true, built };
  shell.showItemInFolder(bundle);
  return { ok: true, built, revealed: true };
}

export function installAgentConnect({ ipcMain, shell, trustedSender, isClosing = () => false, bundle, scriptDir }) {
  const allowed = (event) => trustedSender(event) && !isClosing();
  ipcMain.handle("kino:agent-link", (event, url) => openAgentLink({ shell, trusted: allowed(event), url }));
  ipcMain.handle("kino:install-page", (event, kind) => openInstallPage({ shell, trusted: allowed(event), kind }));
  ipcMain.handle("kino:system-settings", (event, pane) => openSystemSettings({ shell, trusted: allowed(event), pane }));
  ipcMain.handle("kino:agent-signin", (event, kind) => openAgentSignIn({ shell, trusted: allowed(event), kind, scriptDir }));
  ipcMain.handle("kino:claude-desktop", (event, action) => claudeDesktopBundle({ shell, trusted: allowed(event), action, bundle }));
}
