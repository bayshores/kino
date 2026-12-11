// Shared pane shell, line icons, status indicators, portaled Menu, PlayTime, and StatusLine.
// Individual dashboard panes live in their own focused modules:
// sessionPane.jsx, stagePane.jsx, seenPane.jsx, logPane.jsx, timelinePane.jsx, agentPane.jsx.
import React, { memo, useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { tickWhileShown } from "./visibleClock.js";
import { Tooltip } from "./tooltip.jsx";
import { handleMenuKeyDown, portalRootFor, useAnchoredPopover } from "./popover.js";
import { bytes, clock, SPINNER, timeOfDay, tokens } from "./format.js";
import { activeAgents, activeAgentsText, agentRows, otherStops, stopName, trafficTokens, turnRows, waitingStopOf } from "./state.js";
import { displayAgentName } from "./agentLabels.js";
import { AgentMark } from "./agentMark.jsx";
import { stateOfRow } from "./agentMark.js";
import { firstOpenMode } from "./agentView.js";

export const capital = (text) => String(text ?? "").replace(/^./, (letter) => letter.toUpperCase());

/** A spinner that stands still under reduced motion and pauses while the window is hidden. */
export function Spinner({ still }) {
  const [frame, setFrame] = useState(0);
  useEffect(() => {
    if (still) return undefined;
    return tickWhileShown(() => setFrame((value) => (value + 1) % SPINNER.length), 100);
  }, [still]);
  return <span className="cell braille s-working" aria-hidden="true">{still ? "…" : SPINNER[frame]}</span>;
}

/** A status symbol and its word, so color is never the only signal. */
export function Status({ status, still }) {
  const look = {
    working: [null, "working"], "needs-you": ["●", "needs you"], idle: ["○", "idle"], done: ["●", "done"], failed: ["✕", "failed"],
  }[status] ?? ["○", status];
  return <span className={`s-${status}`}>{look[0] ? <span className="cell" aria-hidden="true">{look[0]}</span> : <Spinner still={still} />} {look[1]}</span>;
}

/** An agent's name in its own AA-safe ink color (--who adapts for light mode). */
export function AgentName({ agent, className = "agent-name", before = "" }) {
  return <span className={className} style={agent?.color ? { "--who": agent.color } : undefined}>{`${before}${displayAgentName(agent?.name)}`}</span>;
}

/**
 * One pane: a box with a header row (title on the left, `facts` on the right) and a body that
 * scrolls. Resets horizontal title scroll once focus leaves a control in the title.
 */
export function Pane({ number, name, title, facts, focused, zoomed, onFocus, className, style, children, labelId }) {
  const titleBack = (event) => {
    if (event.currentTarget.contains(event.relatedTarget)) return;
    event.currentTarget.scrollLeft = 0;
    if (event.currentTarget.firstElementChild) event.currentTarget.firstElementChild.scrollLeft = 0;
  };
  return (
    <section className={`pane ${className}${zoomed ? " is-zoomed" : ""}`} style={style} data-focused={focused} data-pane={number} tabIndex={-1}
      aria-labelledby={labelId} onMouseDown={() => onFocus(number)} onFocus={() => onFocus(number)}>
      <h2 id={labelId} onBlur={titleBack}><span><span className="pane-name">{name}</span>{title ? <span className="dim"> {title}</span> : null}</span></h2>
      <div className="pane-facts">{facts}</div>
      <div className="pane-body">{children}</div>
    </section>
  );
}

// Line icons for the transport, zoom, top bar, and scroll buttons.
const ICONS = {
  "frame-back": <><rect x="3" y="3" width="1.7" height="10" /><path d="M13 3v10L5.6 8z" /></>,
  play: <path d="M4.5 2.5v11L13.5 8z" />,
  pause: <><rect x="4" y="3" width="2.7" height="10" /><rect x="9.3" y="3" width="2.7" height="10" /></>,
  "frame-forward": <><path d="M3 3v10l7.4-5z" /><rect x="11.3" y="3" width="1.7" height="10" /></>,
  expand: <path d="M2.5 6.5v-4h4M9.5 2.5h4v4M13.5 9.5v4h-4M6.5 13.5h-4v-4" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  restore: <path d="M6.5 2.5v4h-4M13.5 6.5h-4v-4M9.5 13.5v-4h4M2.5 9.5h4v4" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  left: <path d="M10 3.5 5.5 8l4.5 4.5" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  right: <path d="M6 3.5 10.5 8 6 12.5" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  up: <path d="M3.5 10 8 5.5l4.5 4.5" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  down: <path d="M3.5 6 8 10.5 12.5 6" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  monitor: <g fill="none" stroke="currentColor" strokeWidth="1.3"><rect x="1.8" y="2.5" width="12.4" height="8.6" rx="1" /><path d="M5.5 13.8h5M6.9 5.1v3.4L9.7 6.8z" /></g>,
  users: <g fill="none" stroke="currentColor" strokeWidth="1.3"><circle cx="6" cy="5.4" r="2.4" /><path d="M1.8 13.5c.4-2.4 2.2-3.7 4.2-3.7s3.8 1.3 4.2 3.7M10.4 3.2a2.3 2.3 0 0 1 0 4.4M12 9.9c1.2.5 2 1.6 2.2 3.6" /></g>,
  library: <g fill="none" stroke="currentColor" strokeWidth="1.3"><circle cx="8" cy="3.6" r="1.8" /><circle cx="3.6" cy="12" r="1.8" /><circle cx="12.4" cy="12" r="1.8" /><path d="M7.1 5.2 4.5 10.4M8.9 5.2l2.6 5.2M5.4 12h5.2" /></g>,
  compass: <g fill="none" stroke="currentColor" strokeWidth="1.3"><circle cx="8" cy="8" r="6.2" /><path d="m10.6 5.4-1.5 3.7-3.7 1.5 1.5-3.7z" /></g>,
  hold: <g fill="none" stroke="currentColor" strokeWidth="1.3"><rect x="3.6" y="3" width="2.6" height="10" rx=".5" /><rect x="9.8" y="3" width="2.6" height="10" rx=".5" /></g>,
  link: <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M6.8 9.2a2.6 2.6 0 0 0 3.7 0l2.2-2.2a2.6 2.6 0 0 0-3.7-3.7l-.9.9" /><path d="M9.2 6.8a2.6 2.6 0 0 0-3.7 0L3.3 9a2.6 2.6 0 0 0 3.7 3.7l.9-.9" /></g>,
  gear: <g fill="none" stroke="currentColor"><circle cx="8" cy="8" r="5.6" strokeWidth="2.2" strokeDasharray="2.2 2.2" /><circle cx="8" cy="8" r="4.1" strokeWidth="1.3" /><circle cx="8" cy="8" r="1.6" strokeWidth="1.3" /></g>,
  render: <g fill="none" stroke="currentColor" strokeWidth="1.3"><rect x="2" y="6" width="12" height="7.5" rx="1" /><path d="m2.3 6 1.6-3.2 10 0L12.4 6M5.6 2.8 4.4 6M9.4 2.8 8.2 6" /></g>,
  note: <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M2.5 3h11v7.6H7.4L4.6 13v-2.4H2.5z" /><path d="M5.2 6.8h5.6" /></g>,
  undo: <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M5.4 3.6 2.6 6.4l2.8 2.8" /><path d="M2.8 6.4h6.4a3.6 3.6 0 0 1 0 7.2H6.8" /></g>,
  safe: <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M2.5 5.5v-3h3M10.5 2.5h3v3M13.5 10.5v3h-3M5.5 13.5h-3v-3" /></g>,
  grid: <g fill="none" stroke="currentColor" strokeWidth="1.3"><rect x="2.5" y="2.5" width="11" height="11" rx=".5" /><path d="M6.2 2.5v11M9.8 2.5v11M2.5 6.2h11M2.5 9.8h11" /></g>,
  boxes: <g fill="none" stroke="currentColor" strokeWidth="1.3" strokeDasharray="2 1.6"><rect x="2.5" y="2.5" width="11" height="11" rx=".5" /></g>,
  minus: <path d="M3.5 8h9" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  plus: <path d="M3.5 8h9M8 3.5v9" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  "mark-good": <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M2.5 7.2h2.4v6.3H2.5zM4.9 7.2 7.6 2.6c1 0 1.6.7 1.4 1.8l-.4 2.2h3.9c.8 0 1.3.7 1.1 1.4l-1.2 4.4c-.2.6-.7 1.1-1.3 1.1H4.9" /></g>,
  "mark-bad": <g fill="none" stroke="currentColor" strokeWidth="1.3"><path d="M2.5 8.8h2.4V2.5H2.5zM4.9 8.8l2.7 4.6c1 0 1.6-.7 1.4-1.8l-.4-2.2h3.9c.8 0 1.3-.7 1.1-1.4L12.4 3.6c-.2-.6-.7-1.1-1.3-1.1H4.9" /></g>,
  close: <path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" strokeWidth="1.4" />,
  moon: <path d="M13.4 9.4A5.7 5.7 0 1 1 6.6 2.6a4.5 4.5 0 0 0 6.8 6.8z" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinejoin="round" />,
  sun: <g fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round"><circle cx="8" cy="8" r="2.7" /><path d="M8 1.6v1.5M8 12.9v1.5M1.6 8h1.5M12.9 8h1.5M3.5 3.5l1 1M11.5 11.5l1 1M3.5 12.5l1-1M11.5 4.5l1-1" /></g>,
};
export function Icon({ name }) {
  return <svg className="icon" viewBox="0 0 16 16" width="16" height="16" fill="currentColor" aria-hidden="true" focusable="false">{ICONS[name]}</svg>;
}

const MARKS = {
  done: { box: "0 0 12 10", width: 11, height: 9, draw: <path d="M1.5 5.2 4.6 8.2 10.5 1.8" fill="none" stroke="currentColor" strokeWidth="1.9" /> },
  failed: { box: "0 0 10 10", width: 9, height: 9, draw: <path d="M2 2 8 8M8 2 2 8" fill="none" stroke="currentColor" strokeWidth="1.8" /> },
  reverted: { box: "0 0 10 10", width: 10, height: 10, draw: <path d="M6.6 1.45A3.9 3.9 0 1 1 3.4 1.45" fill="none" stroke="currentColor" strokeWidth="1.5" /> },
  warning: { box: "0 0 10 10", width: 10, height: 9, draw: <path d="M5 1 9.5 9H0.5z" /> },
};
export function Mark({ kind, className = "" }) {
  const mark = MARKS[kind];
  return (
    <span className={`cell mark m-${kind}${className ? ` ${className}` : ""}`} aria-hidden="true">
      <svg viewBox={mark.box} width={mark.width} height={mark.height} fill="currentColor" focusable="false">{mark.draw}</svg>
    </span>
  );
}

/**
 * Portaled drop-down choice built on popover.js. Opens below (or above when space is tighter),
 * supports Arrow/Home/End/Escape/Tab navigation, and escapes pane overflow clipping.
 */
export function Menu({ id, label, ariaLabel, listLabel, title, shortcut = "", value, options, onPick, onOpenChange, disabled = false, className = "" }) {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef(null);
  const listRef = useRef(null);
  const active = open && !disabled;

  const close = useCallback((refocus = false) => {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  }, []);

  useEffect(() => { if (disabled && open) setOpen(false); }, [disabled, open]);
  useEffect(() => { onOpenChange?.(active); }, [active, onOpenChange]);

  const placed = useAnchoredPopover({
    open: active,
    triggerRef: buttonRef,
    menuRef: listRef,
    onClose: close,
    prefer: "below",
    gap: 2,
    edge: 6,
    edgeX: 4,
    minWidth: 1,
    autoFocusItem: true,
  });

  const root = portalRootFor(buttonRef.current);
  const trigger = (
    <button ref={buttonRef} id={id} type="button" className={`tb menu-button ${className}`} aria-haspopup="menu" aria-expanded={active}
      aria-label={ariaLabel} disabled={disabled} onClick={() => { if (!disabled) setOpen((was) => !was); }}>
      <span className="menu-value">{label}</span><Icon name="down" />
    </button>
  );
  return (
    <>
      <Tooltip label={title || ""} shortcut={shortcut} disabled={disabled || !title || active}>{trigger}</Tooltip>
      {active && placed && root ? createPortal(
        <div ref={listRef} className={`menu${placed.above ? " is-above" : ""}`} role="menu" aria-label={listLabel ?? ariaLabel}
          style={placed.style} onKeyDown={handleMenuKeyDown(listRef.current, close, { stopAll: true, tabRefocus: true })}>
          {options.map((option) => (
            <button key={option.value} type="button" role="menuitemradio" tabIndex={-1} aria-checked={option.value === value} className="tb menu-item"
              onClick={() => { close(true); onPick(option.value); }}>{option.label}</button>
          ))}
        </div>, root) : null}
    </>
  );
}

// ---- shared playback clock hook and status line -----------------------------------------------

const noTimeStore = { subscribe: () => () => {}, get: () => 0 };

/**
 * The time to show: the time store's (updated once a frame while playing) else the paused time.
 * Only components that call this redraw on every played frame.
 */
export function useShownTime(timeStore, playing, time) {
  const store = timeStore ?? noTimeStore;
  const live = useSyncExternalStore(store.subscribe, store.get);
  return playing && timeStore ? live : time;
}

/** "00:01.20/00:05.00": reads the played time itself so only this span redraws per frame. */
export function PlayTime({ timeStore, playing, time, duration }) {
  const shown = useShownTime(timeStore, playing, time);
  return <span className="play-time" data-state={playing ? "playing" : "paused"}>{clock(shown)}<span className="play-total"><span className="play-slash">/</span>{clock(duration)}</span><span className="sr-only">{playing ? ", playing" : ", paused"}</span></span>;
}

/**
 * The bottom status line. On a phone it shows agents, project/scene, time, and last turn;
 * on desktop (`compact`) it stays quiet with tokens, checks, restart chip, and live connection.
 */
export const StatusLine = memo(function StatusLine({ data, scene, time, playing, timeStore, checks, onChecks, connection, still, now, compact = false, inert = false }) {
  const agent = agentRows(data, now)[0];
  const active = activeAgents(data, now);
  const many = activeAgentsText(active);
  const lastTurn = turnRows(data, now).at(-1);
  const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
  const counts = checks?.data ? (compact ? `Checks: ${plural(checks.data.errors ?? 0, "error")}, ${plural(checks.data.warnings ?? 0, "warning")}` : `checks ${plural(checks.data.errors ?? 0, "error")}, ${plural(checks.data.warnings ?? 0, "warning")}`)
    : !data.projectId ? (compact ? "Checks" : "checks") : checks?.error ? (compact ? "Checks failed" : "checks failed") : compact ? "Checking" : "checks …";
  const project = data.projects.find((entry) => entry.id === data.projectId);
  const stop = waitingStopOf(data);
  const other = stop ? null : otherStops(data)[0];
  const quietFirstOpen = compact && firstOpenMode(data);
  return (
    <footer className={`statusline${compact ? " compact" : ""}`} aria-label="Status" inert={inert}>
      {data.hold?.on && !compact ? <span className="hold">HOLD: agent writes paused</span> : null}
      {compact ? null : many ? (
        <span className="status-agents" title={many}>
          {active.some((entry) => entry.status === "working") ? <><Spinner still={still} /> </> : null}{active.length} agents{active.map((entry) => (
            <React.Fragment key={entry.id}>, <AgentMark className="status-agent-mark" color={entry.color} state={stateOfRow(data, entry, now)} size={14} still={still} /><AgentName agent={entry} />{entry.status === "working" ? null : <> <Status status={entry.status} still={still} /></>}</React.Fragment>
          ))}
        </span>
      ) : <span>{agent ? <><AgentMark className="status-agent-mark" color={agent.color} state={stateOfRow(data, agent, now)} size={14} still={still} /><Status status={agent.status} still={still} /> <AgentName agent={agent} before=" " /></> : <span className="s-idle">○ no agent yet</span>}</span>}
      {stop && !compact ? <span className="s-needs-you"><span aria-hidden="true">◉</span> {stopName(stop)} waits for you, asked {timeOfDay(stop.askedAt)}</span> : null}
      {other && !compact ? <span className="s-needs-you"><span aria-hidden="true">◉</span> {stopName(other.round)} waits for you in {other.name}, asked {timeOfDay(other.round.askedAt)}</span> : null}
      {compact ? null : <>
        <span>{project ? `${data.projectId} › ${scene?.name || scene?.id || ""}` : "no project"}</span>
        <PlayTime timeStore={timeStore} playing={playing} time={time} duration={scene?.duration ?? 0} />
        <span>{lastTurn ? `${lastTurn.id} ${lastTurn.ops ? `+${lastTurn.ops} ops` : lastTurn.turn.reverted ? "reverted" : `${lastTurn.calls.length} calls`}` : "no turns"}</span>
      </>}
      {!quietFirstOpen ? (
        <>
          <span className="s-mcp" title="What kino sent and received over MCP for this project">{tokens(trafficTokens(data))} tokens</span>
          <Tooltip label={checks?.error ?? "Show checks, errors, and warnings"} side="top">
            <button type="button" className={`tb s-checks${checks?.data?.errors ? " err" : checks?.data?.warnings ? " warn" : ""}`} onClick={onChecks} disabled={!data.projectId}>{counts}</button>
          </Tooltip>
        </>
      ) : null}
      {data.restart ? <RestartChip /> : null}
      {!quietFirstOpen || connection.state !== "live" ? (
        <span className={`s-live ${connection.state === "live" ? "is-live" : "warn"}`}><span className="live-dot" aria-hidden="true" />{connection.text}</span>
      ) : null}
    </footer>
  );
});

function RestartChip({ desktop = globalThis.kinoDesktop }) {
  const title = "kino's files changed while it ran. Restart kino to use them";
  return desktop?.relaunch
    ? <button type="button" className="tb tb-box restart-chip" title={title} aria-label={title} onClick={() => desktop.relaunch()}>restart to update</button>
    : <span className="restart-chip" title={title}>restart to update</span>;
}

export { bytes };
