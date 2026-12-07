// Chrome Loop Centerpiece: kino's first-open canvas when there is no visual video yet
// (0 projects or an empty 0-layer project). Floats the sculptural 35mm chrome Mobius film loop
// under a quiet overhead projector beam with pure GPU-composited idle motion, centered display
// typography, a single self-contained prompt composer, and a quiet bottom MCP / drop cue.
import React, { useEffect, useRef, useState } from "react";
import kinoLoopUrl from "./kino-loop.png";
import { boxChat } from "./agentView.js";
import { PromptBox } from "./promptBox.jsx";
import { fpsLabel } from "../../engine/frameRate.js";

function useDocumentHidden() {
  const [hidden, setHidden] = useState(() => (typeof document !== "undefined" ? Boolean(document.hidden) : false));
  useEffect(() => {
    if (typeof document === "undefined") return undefined;
    const sync = () => setHidden(Boolean(document.hidden));
    document.addEventListener("visibilitychange", sync);
    return () => document.removeEventListener("visibilitychange", sync);
  }, []);
  return hidden;
}

/**
 * Chrome Loop Centerpiece: the first-open canvas when no visual scene exists yet.
 * Keeps all idle motion on GPU transform/opacity (paused when hidden or reduced motion).
 */
export function FirstOpenCanvas({
  data,
  connected = false,
  still = false,
  dragging = false,
  stagedMedia = [],
  initialPrompt = "",
  onInitialPromptConsumed,
  onAttachFiles,
  onRemoveMedia,
  onOpenMcpSettings,
  onSend,
  onStop,
}) {
  const [activeStarter, setActiveStarter] = useState(null);
  const rootRef = useRef(null);
  const hidden = useDocumentHidden();
  const chat = boxChat(data);
  const running = chat?.state === "starting" || chat?.state === "running";
  const rawName = data?.record?.document?.name ?? data?.projects?.find((entry) => entry.id === data?.projectId)?.name ?? "";
  const heading = rawName && rawName !== "New file" ? rawName : "Direct your next cut.";
  const fps = data?.settings?.exports?.fps ?? 30;
  const mediaCount = stagedMedia.length;
  const specBadge = [
    mediaCount > 0 ? `${mediaCount} ${mediaCount === 1 ? "file" : "files"}` : "",
    "16:9",
    `${fpsLabel(fps)}fps`,
  ].filter(Boolean).join(" · ");

  const onPointerMove = (event) => {
    if (still || hidden) return;
    const node = rootRef.current;
    if (!node) return;
    const rect = node.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const nx = ((event.clientX - rect.left) / rect.width - 0.5) * 2;
    const ny = ((event.clientY - rect.top) / rect.height - 0.5) * 2;
    node.style.setProperty("--mx", nx.toFixed(3));
    node.style.setProperty("--my", ny.toFixed(3));
  };

  const onPointerLeave = () => {
    const node = rootRef.current;
    if (!node) return;
    node.style.setProperty("--mx", "0");
    node.style.setProperty("--my", "0");
  };

  const rootClass = [
    "first-run",
    "first-open-canvas",
    dragging ? "is-dragging" : "",
    running ? "is-running" : "",
    activeStarter ? "has-focus" : "",
    still ? "still" : "",
    hidden ? "is-hidden" : "",
  ].filter(Boolean).join(" ");

  return (
    <div
      ref={rootRef}
      className={rootClass}
      data-starter={activeStarter || ""}
      onPointerMove={onPointerMove}
      onPointerLeave={onPointerLeave}
    >
      <div className="chrome-backdrop" aria-hidden="true">
        <div className="chrome-projector-cone" />
        <div className="chrome-horizon-rule">
          <span className="chrome-horizon-glint" />
        </div>
      </div>

      <div className="first-open-column">
        <div className="projection-gate chrome-centerpiece">
          <div className="chrome-loop-stage" aria-hidden="true">
            <div className="chrome-loop-halo" />
            <div className="chrome-loop-orbit" />
            <div className="chrome-loop-tilt">
              <div className="chrome-loop-float">
                <img
                  className="chrome-loop-img"
                  src={kinoLoopUrl}
                  width={220}
                  height={220}
                  alt=""
                  draggable={false}
                />
                <span
                  className="chrome-loop-sheen"
                  style={{
                    WebkitMaskImage: `url(${kinoLoopUrl})`,
                    maskImage: `url(${kinoLoopUrl})`,
                  }}
                />
              </div>
            </div>
          </div>
          <h1 className="gate-title">{heading}</h1>
        </div>

        <PromptBox
          chat={chat}
          setting={data?.settings?.agents?.app ?? ""}
          setup={!connected}
          autoFocus={!data?.projectId}
          specBadge={specBadge}
          initialPrompt={initialPrompt}
          onInitialPromptConsumed={onInitialPromptConsumed}
          stagedMedia={stagedMedia}
          onAttachFiles={onAttachFiles}
          onRemoveMedia={onRemoveMedia}
          onOpenMcpSettings={onOpenMcpSettings}
          onStarterFocus={setActiveStarter}
          onSend={onSend}
          onStop={onStop}
        />
      </div>

      <div className="first-open-foot">
        <span className="first-open-drop-hint">Drop footage anywhere</span>
        {onOpenMcpSettings ? (
          <>
            <span className="first-open-sep" aria-hidden="true">·</span>
            <button type="button" className="pb-mcp-link" onClick={onOpenMcpSettings}>
              or drive via MCP
            </button>
          </>
        ) : null}
      </div>
    </div>
  );
}
