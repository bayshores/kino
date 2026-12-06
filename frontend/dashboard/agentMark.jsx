// <AgentMark color state size still className />: kino's bespoke geometric 16x16 film-frame
// status mark. Pure static inline SVG with CSS-only work pulse (zero RAF loops, zero timers,
// zero pointer tracking). Decorative: aria-hidden, never focusable.
import React from "react";
import "./agentMark.css";
import { agentMarkColor, normalizeAgentState } from "./agentMark.js";

function MarkGlyph({ state }) {
  if (state === "work") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <rect className="agent-mark-core" x="5.5" y="5.5" width="5" height="5" fill="currentColor" />
      </>
    );
  }
  if (state === "look") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" opacity="0.28" />
        <path
          className="agent-mark-viewfinder"
          d="M1.5 5.5 V1.5 H5.5 M10.5 1.5 H14.5 V5.5 M14.5 10.5 V14.5 H10.5 M5.5 14.5 H1.5 V10.5"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
          strokeLinecap="square"
          strokeLinejoin="miter"
        />
        <rect className="agent-mark-dot" x="7" y="7" width="2" height="2" fill="currentColor" />
      </>
    );
  }
  if (state === "wait") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <rect className="agent-mark-wait" x="5.5" y="5.5" width="5" height="5" transform="rotate(45 8 8)" fill="var(--accent, #f7d417)" />
      </>
    );
  }
  if (state === "held") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <rect className="agent-mark-pause" x="5.25" y="4.75" width="1.75" height="6.5" fill="currentColor" />
        <rect className="agent-mark-pause" x="9" y="4.75" width="1.75" height="6.5" fill="currentColor" />
      </>
    );
  }
  if (state === "done") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <polyline
          className="agent-mark-check"
          points="4.5,8.2 7,10.7 11.5,5.5"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="square"
          strokeLinejoin="miter"
        />
      </>
    );
  }
  if (state === "error") {
    return (
      <>
        <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <path
          className="agent-mark-cross"
          d="M5.2 5.2 L10.8 10.8 M10.8 5.2 L5.2 10.8"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="square"
        />
      </>
    );
  }
  // idle or sleep: quiet hollow frame with 2.5x2.5 center square dot (sleep dimmed via CSS).
  return (
    <>
      <rect className="agent-mark-frame" x="1.5" y="1.5" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.5" />
      <rect className="agent-mark-dot" x="6.75" y="6.75" width="2.5" height="2.5" fill="currentColor" />
    </>
  );
}

/**
 * `color` the agent's color, `state` (or legacy `mood`) one of agentMark.js AGENT_STATES,
 * `size` in px, `still` reduced motion.
 */
export function AgentMark({ color, mood, state, size = 16, still = false, className = "" }) {
  const resolved = normalizeAgentState(state ?? mood);
  const classes = ["agent-mark", still ? "is-still" : "", className].filter(Boolean).join(" ");
  return (
    <svg
      className={classes}
      data-state={resolved}
      style={color ? { "--who": agentMarkColor(color) } : undefined}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      aria-hidden="true"
      focusable="false"
    >
      <MarkGlyph state={resolved} />
    </svg>
  );
}
