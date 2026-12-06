// The prompt box: where you type what you want while there is no video yet (the empty stage).
// kino starts your own agent app with it, in a chat kino runs (backend/agent/chat.mjs): the chips
// are the agent apps found on this computer (GET agents), the lines above the box the chat so far.
// Once the agent makes or changes the video, the stage takes this place and notes are how you
// talk to it.
import { useCallback, useEffect, useRef, useState } from "react";
import { agentApps } from "./api.js";
import { Icon } from "./controls.jsx";
import "./promptBox.css";

const APPS_KEPT_MS = 60_000;
const LINES_SHOWN = 4;
let known = null;
let asking = null;

/**
 * The agent apps kino can start: [{kind, label, state: "ready"|"signed-out"|"missing"|"unknown",
 * signIn}], or null while the first answer is on its way. Asked once a minute at most for the whole
 * window, and only while `wanted`. `read(true)` looks again now.
 */
export function useAgentApps(wanted = true) {
  const [apps, setApps] = useState(() => known?.agents ?? null);
  const read = useCallback((fresh = false) => {
    asking ??= agentApps(fresh).then((value) => { known = { at: Date.now(), agents: value.agents ?? [] }; return known.agents; }).finally(() => { asking = null; });
    return asking.then((agents) => { setApps(agents); return agents; }, () => { setApps((value) => value ?? []); return []; });
  }, []);
  useEffect(() => { if (wanted && (!known || Date.now() - known.at > APPS_KEPT_MS)) read(); else if (wanted && known) setApps(known.agents); }, [wanted, read]);
  return [apps, read];
}

/** The apps that are installed, and the one a new chat starts: the picked one, else the chat's, the setting's, the first ready one. */
export function pickedApp(apps, { picked = null, chat = null, setting = "" } = {}) {
  const found = (apps ?? []).filter((app) => app.state !== "missing");
  const can = (kind) => found.find((app) => app.kind === kind && app.state !== "signed-out")?.kind;
  return { found, app: can(picked) ?? can(chat?.app) ?? can(setting) ?? found.find((app) => app.state === "ready")?.kind ?? found.find((app) => app.state === "unknown")?.kind ?? null };
}

const alive = (chat) => chat?.state === "starting" || chat?.state === "running";

/**
 * `chat` is the chat's view (state.js chat or chatNew) or null. `onSend(text, app)` sends a message
 * (it rejects with the sentence to show), `onStop()` ends the running turn. `setting` is
 * settings.agents.app. `setup`: also offer the command that connects an agent from a terminal.
 */
export function PromptBox({ chat, setting = "", setup = false, autoFocus = false, onSend, onStop }) {
  const [apps, readApps] = useAgentApps();
  const [text, setText] = useState("");
  const [picked, setPicked] = useState(null);
  const [sending, setSending] = useState(false);
  const [problem, setProblem] = useState("");
  const [copied, setCopied] = useState(false);
  const field = useRef(null);
  useEffect(() => { if (autoFocus) field.current?.focus(); }, [autoFocus]);
  const running = alive(chat);
  const { found, app } = pickedApp(apps, { picked, chat, setting });
  const none = apps !== null && found.length === 0;
  const send = async (event) => {
    event?.preventDefault();
    const words = text.trim();
    if (!words || sending) return;
    setSending(true);
    setProblem("");
    try { await onSend(words, app); setText(""); } catch (cause) { setProblem(cause.message); } finally { setSending(false); }
  };
  const pick = (entry) => {
    // A signed-out app says how to sign in, and is looked at again (you may have signed in since).
    if (entry.state === "signed-out") { setProblem(`${entry.label} is not signed in. ${entry.signIn ?? ""}`.trim()); readApps(true); return; }
    setProblem("");
    setPicked(entry.kind);
  };
  const copy = async () => { try { await navigator.clipboard.writeText("kino setup"); setCopied(true); } catch { setCopied(false); } };
  const lines = (chat?.messages ?? []).slice(-LINES_SHOWN);
  const label = chat?.label ?? "your agent";
  const now = running ? (chat.words || (chat.state === "starting" || !chat.tool ? `Starting ${label}.` : "Working in kino.")) : "";
  const failed = problem || (chat?.state === "failed" && !chat.stopped ? chat.error : "");
  return (
    <form className="prompt-box" onSubmit={send} aria-label="Ask your agent for a video">
      {lines.length || running ? (
        <div className="pb-chat" role="log" aria-live="polite" aria-label="The chat with your agent">
          {lines.map((line) => <p key={line.id} className={`pb-line from-${line.from}`}>{line.text}</p>)}
          {running ? (
            <p className="pb-line from-agent now"><span>{now}</span>
              <button type="button" className="pb-stop" onClick={() => onStop()} title="Stop your agent">Stop</button>
            </p>
          ) : null}
        </div>
      ) : null}
      <div className="pb-field">
        <textarea ref={field} value={text} rows={2} maxLength={8000} placeholder={chat?.messages?.length ? "Reply" : "Describe the video you want"} aria-label="What you want"
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) send(event); }} />
        <button type="submit" className="pb-send" disabled={!text.trim() || sending || none} aria-label="Send" title="Send (Enter)">
          <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 13V3M3.5 7.5L8 3l4.5 4.5" /></svg>
        </button>
      </div>
      {failed ? <p className="pb-problem" role="alert">{failed}</p> : null}
      <div className="pb-apps" role="radiogroup" aria-label="The agent app kino starts">
        {apps === null ? <span className="pb-quiet">Looking for your agent apps</span> : null}
        {none ? <span className="pb-quiet">Install Claude Code, Codex or Antigravity and sign in.</span> : null}
        {found.map((entry) => (
          <button key={entry.kind} type="button" role="radio" aria-checked={entry.kind === app} disabled={running && entry.kind !== app}
            className={`pb-app is-${entry.state}${entry.kind === app ? " on" : ""}`} title={entry.state === "signed-out" ? entry.signIn : `kino runs your ${entry.label}`} onClick={() => pick(entry)}>
            <span className="pb-dot" aria-hidden="true" />{entry.label}{entry.state === "signed-out" ? <span className="pb-quiet">sign in</span> : null}
          </button>
        ))}
        {setup ? (
          <button type="button" className="pb-setup" onClick={copy} aria-label={copied ? "Copied kino setup" : "Copy kino setup: connects an agent from its terminal"} title="Or connect an agent from its terminal: copy">
            <code>kino setup</code><Icon name={copied ? "check" : "copy"} />
          </button>
        ) : null}
      </div>
    </form>
  );
}
