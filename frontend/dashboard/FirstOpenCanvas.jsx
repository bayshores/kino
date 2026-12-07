// Chrome Loop Centerpiece: kino's first-open canvas when there is no visual video yet
// (0 projects or an empty 0-layer project). Mounts the real-time 3D chrome Mobius film loop
// under a quiet overhead studio light, centered display typography, and one self-contained
// prompt composer with inline Attach, Agent, Format, and FPS controls.
import React, { useEffect, useMemo, useRef, useState } from "react";
import { ChromeLoop3D } from "./ChromeLoop3D.jsx";
import { boxChat, hasVisualScene } from "./agentView.js";
import { PromptBox } from "./promptBox.jsx";
import { dimensionsForFormat, matchFormatPreset } from "../../engine/blocks/formats.js";
import { projectFps } from "../../engine/frameRate.js";

const DEFAULT_PROJECT_NAMES = new Set(["", "new file", "new video", "untitled"]);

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
  onChangeVideoSpec,
  onSend,
  onStop,
}) {
  const [activeStarter, setActiveStarter] = useState(null);
  const rootRef = useRef(null);
  const pointerRef = useRef({ x: 0, y: 0 });
  const hidden = useDocumentHidden();
  const chat = boxChat(data);
  const running = chat?.state === "starting" || chat?.state === "running";
  const firstOpen = !data?.projectId || !hasVisualScene(data);

  const rawName = String(
    data?.record?.document?.name ?? data?.projects?.find((entry) => entry.id === data?.projectId)?.name ?? "",
  ).trim();
  const heading = rawName && !DEFAULT_PROJECT_NAMES.has(rawName.toLowerCase()) ? rawName : "Direct your next cut.";

  const videoSpec = useMemo(() => {
    const saved = data?.settings?.exports ?? {};
    const savedAspect = saved.aspect ?? "16:9";
    const savedResolution = saved.resolution ?? "1080p";
    const savedFps = saved.fps ?? 30;
    if (data?.projectId && data?.record?.document) {
      const firstScene = data.record.document.scenes?.[0] ?? null;
      const matched = firstScene
        ? matchFormatPreset(firstScene.width, firstScene.height)
        : { aspect: savedAspect, resolution: savedResolution, ...dimensionsForFormat(savedAspect, savedResolution), custom: false };
      return { ...matched, fps: projectFps(data.record.document) };
    }
    const dims = dimensionsForFormat(savedAspect, savedResolution);
    return {
      aspect: savedAspect,
      resolution: savedResolution,
      width: dims.width,
      height: dims.height,
      custom: false,
      fps: savedFps,
    };
  }, [data?.projectId, data?.record?.document, data?.settings?.exports]);

  const onPointerMove = (event) => {
    if (still || hidden) return;
    const node = rootRef.current;
    if (!node) return;
    const rect = node.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    pointerRef.current.x = Math.max(-1, Math.min(1, ((event.clientX - rect.left) / rect.width - 0.5) * 2));
    pointerRef.current.y = Math.max(-1, Math.min(1, ((event.clientY - rect.top) / rect.height - 0.5) * 2));
  };

  const onPointerLeave = () => {
    pointerRef.current.x = 0;
    pointerRef.current.y = 0;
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
        <div className="chrome-horizon-rule" />
      </div>

      <div className="first-open-column">
        <div className="projection-gate chrome-centerpiece">
          <div className="chrome-loop-stage" aria-hidden="true">
            <div className="chrome-loop-halo" />
            <ChromeLoop3D
              still={still}
              hidden={hidden}
              active={Boolean(activeStarter)}
              running={running}
              dragging={dragging}
              pointerRef={pointerRef}
            />
          </div>
          <h1 className="gate-title">{heading}</h1>
        </div>

        <PromptBox
          chat={chat}
          setting={data?.settings?.agents?.app ?? ""}
          setup={!connected}
          still={still}
          autoFocus={!data?.projectId || firstOpen}
          focusKey={data?.projectId ?? "__empty__"}
          videoSpec={videoSpec}
          onChangeVideoSpec={onChangeVideoSpec}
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
    </div>
  );
}
