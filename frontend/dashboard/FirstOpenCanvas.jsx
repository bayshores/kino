// Projection Gate: kino's bespoke first-open canvas when there is no visual video yet
// (0 projects or an empty 0-layer project). Pairs a quiet 35mm projection gate frame
// (with subtle hairline studio previews reacting to the hovered/selected studio starter)
// directly over PromptBox on shared left/right edges.
import React, { useState } from "react";
import kinoIconUrl from "./kino-icon.png";
import { boxChat } from "./agentView.js";
import { PromptBox } from "./promptBox.jsx";
import { fpsLabel } from "../../engine/frameRate.js";

function GateArtwork({ activeStarter, running }) {
  return (
    <svg className="gate-art" viewBox="0 0 680 120" aria-hidden="true" focusable="false">
      {/* Subtle 35mm optical reference crosshair & baseline rules */}
      <line className="gate-hair" x1="20" y1="60" x2="660" y2="60" />
      <line className="gate-hair" x1="340" y1="12" x2="340" y2="108" />
      <rect className="gate-safe" x="28" y="14" width="624" height="92" />

      {activeStarter === "3d-scene" ? (
        <g className="gate-motif is-3d" transform="translate(340 60)">
          {/* Isometric wireframe cube + orbital camera arc */}
          <ellipse className="gate-orbit" cx="0" cy="4" rx="116" ry="26" />
          <g className="gate-cube">
            <polygon points="0,-34 34,-16 0,2 -34,-16" />
            <polygon points="-34,-16 0,2 0,36 -34,18" />
            <polygon points="34,-16 0,2 0,36 34,18" />
          </g>
          <circle className="gate-accent-dot" cx="104" cy="-6" r="3" />
        </g>
      ) : activeStarter === "hand-drawn" ? (
        <g className="gate-motif is-hand" transform="translate(340 60)">
          {/* Hand-drawn double-pass ink frame + expressive contour stroke */}
          <path className="gate-ink-a" d="M-112,-30 C-40,-34 45,-26 112,-31 C116,-8 110,12 114,31 C40,35 -46,27 -113,30 C-116,10 -110,-12 -112,-30 Z" />
          <path className="gate-ink-b" d="M-109,-28 C-36,-31 48,-29 109,-27 C112,-5 113,14 110,28 C38,31 -44,30 -110,27 C-113,8 -113,-10 -109,-28 Z" />
          <path className="gate-stroke-path" d="M-68,12 C-42,-22 -8,-20 6,4 C20,26 52,18 72,-14" />
        </g>
      ) : activeStarter === "screen-recording" ? (
        <g className="gate-motif is-screen" transform="translate(340 60)">
          {/* Clean app window frame + click-zoom target reticle */}
          <rect x="-112" y="-34" width="224" height="68" />
          <line x1="-112" y1="-18" x2="112" y2="-18" />
          <rect x="-98" y="-28" width="6" height="4" />
          <rect x="-86" y="-28" width="6" height="4" />
          <g className="gate-zoom-ring" transform="translate(24 8)">
            <circle cx="0" cy="0" r="18" />
            <circle cx="0" cy="0" r="8" />
            <path d="M-24,0 H-12 M12,0 H24 M0,-24 V-12 M0,12 V24" />
          </g>
        </g>
      ) : activeStarter === "subject-cutout" ? (
        <g className="gate-motif is-cutout" transform="translate(340 60)">
          {/* Layered parallax depth planes: backdrop, bold type rail, isolated subject plane */}
          <rect className="gate-plane-back" x="-118" y="-32" width="160" height="58" />
          <line className="gate-type-rail" x1="-88" y1="0" x2="96" y2="0" />
          <rect className="gate-plane-front" x="-36" y="-24" width="154" height="56" />
          <path className="gate-subject" d="M22,-14 L48,-14 L58,22 L12,22 Z" />
        </g>
      ) : activeStarter === "rive-animation" ? (
        <g className="gate-motif is-rive" transform="translate(340 60)">
          {/* Rigged motion arc with bezier handles and keyframe diamonds */}
          <path className="gate-arc" d="M-116,22 C-58,-34 58,-34 116,22" />
          <line className="gate-handle" x1="-116" y1="22" x2="-58" y2="-34" />
          <line className="gate-handle" x1="116" y1="22" x2="58" y2="-34" />
          <circle cx="-58" cy="-34" r="2.5" />
          <circle cx="58" cy="-34" r="2.5" />
          <polygon className="gate-key" points="-116,17 -111,22 -116,27 -121,22" />
          <polygon className="gate-key" points="0,-24 5,-19 0,-14 -5,-19" />
          <polygon className="gate-key" points="116,17 121,22 116,27 111,22" />
        </g>
      ) : (
        <g className={`gate-motif is-idle${running ? " is-running" : ""}`} transform="translate(340 60)">
          {/* Default 35mm optical projection gate aperture */}
          <rect x="-88" y="-32" width="176" height="64" />
          <line x1="-16" y1="0" x2="16" y2="0" />
          <line x1="0" y1="-16" x2="0" y2="16" />
          <circle className="gate-center-ring" cx="0" cy="0" r="10" />
          {/* 35mm sprocket registration ticks on left/right edges */}
          <rect x="-112" y="-26" width="8" height="10" />
          <rect x="-112" y="-5" width="8" height="10" />
          <rect x="-112" y="16" width="8" height="10" />
          <rect x="104" y="-26" width="8" height="10" />
          <rect x="104" y="-5" width="8" height="10" />
          <rect x="104" y="16" width="8" height="10" />
        </g>
      )}
    </svg>
  );
}

/**
 * Projection Gate: the first-open canvas when no visual scene exists yet.
 * Keeps header, subtle geometric studio gate, and PromptBox locked to one shared width.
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
  const chat = boxChat(data);
  const running = chat?.state === "starting" || chat?.state === "running";
  const rawName = data?.record?.document?.name ?? data?.projects?.find((entry) => entry.id === data?.projectId)?.name ?? "";
  const heading = rawName && rawName !== "New file" ? rawName : "What are we cutting?";
  const fps = data?.settings?.exports?.fps ?? 30;
  const mediaCount = stagedMedia.length;
  const specBadge = [
    mediaCount > 0 ? `${mediaCount} ${mediaCount === 1 ? "file" : "files"}` : "",
    "16:9",
    `${fpsLabel(fps)}fps`,
  ].filter(Boolean).join(" · ");

  return (
    <div className={`first-run first-open-canvas${dragging ? " is-dragging" : ""}${still ? " still" : ""}`}>
      <div className="projection-gate">
        <span className="gate-tick tl" aria-hidden="true" />
        <span className="gate-tick tr" aria-hidden="true" />
        <span className="gate-tick bl" aria-hidden="true" />
        <span className="gate-tick br" aria-hidden="true" />
        <div className="gate-head">
          <img className="gate-mark" src={kinoIconUrl} width={24} height={24} alt="" draggable={false} />
          <h1 className="gate-title">{heading}</h1>
          <span className="gate-spec">{specBadge}</span>
        </div>
        <div className="gate-viewport" aria-hidden="true">
          <GateArtwork activeStarter={activeStarter} running={running} />
        </div>
      </div>
      <PromptBox
        chat={chat}
        setting={data?.settings?.agents?.app ?? ""}
        setup={!connected}
        autoFocus={!data?.projectId}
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
  );
}
