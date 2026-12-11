// Icons, readiness banners, and portaled picker menus for PromptBox (promptBox.jsx).
import { createPortal } from "react-dom";
import { AGENT_APP_DIRECTORY, ffmpegCommandInfo } from "./agentApps.js";
import { handleMenuKeyDown } from "./popover.js";
import { EXPORT_FPS } from "./words.js";
import { VIDEO_ASPECTS, VIDEO_RESOLUTIONS } from "../../engine/blocks/formats.js";
import { fpsLabel } from "../../engine/frameRate.js";

export const sameFps = (a, b) => Math.abs(Number(a) - Number(b)) < 0.002;
export const resolutionLabel = (id) => VIDEO_RESOLUTIONS.find((entry) => entry.id === id)?.label ?? id;

export function mediaMetaTokens(item) {
  if (item.uploading) return ["Uploading..."];
  if (item.error) return ["Failed"];
  const tokens = [];
  if (item.width && item.height) tokens.push(`${item.width}x${item.height}`);
  if (Number.isFinite(item.duration) && item.duration > 0) tokens.push(`${item.duration.toFixed(1)}s`);
  return tokens;
}

export function MediaIcon({ mime = "", name = "" }) {
  const lower = `${mime} ${name}`.toLowerCase();
  if (lower.includes("audio") || /\.(mp3|wav|ogg|m4a|flac|aac)\b/.test(lower)) {
    return (
      <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M3 9v3M6 5v7M9 3v10M12 6v6M14.5 8v4" />
      </svg>
    );
  }
  if (lower.includes("video") || /\.(mp4|mov|webm|m4v)\b/.test(lower)) {
    return (
      <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M2.5 3.5h11v9h-11zM5.5 3.5v9M10.5 3.5v9" />
      </svg>
    );
  }
  return (
    <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path d="M3.5 2.5h6l3 3v8h-9zM9.5 2.5v3h3" />
    </svg>
  );
}

const ASPECT_RECTS = {
  "9:16": { x: "4.5", y: "1.5", width: "7", height: "13" },
  "1:1": { x: "2.5", y: "2.5", width: "11", height: "11" },
  "4:5": { x: "3.2", y: "2", width: "9.6", height: "12" },
  "16:9": { x: "1.5", y: "4", width: "13", height: "8" },
};

export function AspectIcon({ aspect = "16:9" }) {
  const rect = ASPECT_RECTS[aspect] ?? ASPECT_RECTS["16:9"];
  return (
    <svg className="ui-icon pb-aspect-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <rect {...rect} rx="0.5" />
    </svg>
  );
}

export function StarterIcon({ id }) {
  if (id === "3d-scene") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M8 1.8L13.4 4.9v6.2L8 14.2 2.6 11.1V4.9z" />
        <path d="M2.6 4.9L8 8l5.4-3.1M8 8v6.2" />
      </svg>
    );
  }
  if (id === "hand-drawn") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M11.6 2.4l2 2-7.8 7.8-2.8.8.8-2.8z" />
        <path d="M9.8 4.2l2 2" />
      </svg>
    );
  }
  if (id === "screen-recording") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <rect x="1.8" y="3" width="12.4" height="8.5" rx="0.5" />
        <path d="M5.5 13.8h5M8 11.5v2.3" />
        <circle cx="8" cy="7.2" r="1.7" />
      </svg>
    );
  }
  if (id === "subject-cutout") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M2.5 5V2.5H5M11 2.5h2.5V5M13.5 11v2.5H11M5 13.5H2.5V11" />
        <circle cx="8" cy="6.2" r="1.8" />
        <path d="M5.2 11.8c.5-1.5 1.6-2.3 2.8-2.3s2.3.8 2.8 2.3" />
      </svg>
    );
  }
  return (
    <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <circle cx="3.5" cy="12" r="1.5" />
      <circle cx="12.5" cy="4" r="1.5" />
      <path d="M4.8 11C6.8 9 7.2 7 11.2 5" />
      <circle cx="8" cy="8" r="1.3" />
    </svg>
  );
}

function ReadinessBanner({ title, className = "", role = "status", ariaLabel, note = "", noteRole, rechecking, recheckLabel = "Recheck", onRecheck, children }) {
  return (
    <div className={`pb-ready ${className ? `${className} ` : ""}pb-warn`} role={role} aria-label={ariaLabel || undefined}>
      <div className="pb-ready-head">
        <span className="pb-ready-dot" aria-hidden="true" />
        <span className="pb-ready-title">{title}</span>
      </div>
      <div className="pb-ready-actions">
        {children}
        <button type="button" className="pb-action" disabled={rechecking} onClick={onRecheck}>
          {rechecking ? "Checking..." : recheckLabel}
        </button>
      </div>
      {note ? <p className="pb-ready-note" role={noteRole || undefined}>{note}</p> : null}
    </div>
  );
}

/** Inline readiness warnings below the prompt box: missing agents, sign-in, FFmpeg, ffprobe, screen permission. */
export function PromptReadinessBanners({
  readiness,
  signInRow,
  allSignedOut,
  readyFallback,
  tools,
  selectedStarter,
  hasDesktopSignIn,
  hasSystemSettings,
  onboardingActionRef,
  copiedCmd,
  actionHint,
  rechecking,
  onOpenInstall,
  onOpenMcpSettings,
  onLaunchSignIn,
  onCopyCommand,
  onUseFallback,
  onOpenRecordingSettings,
  onRecheck,
}) {
  const ffmpegProblem = tools?.ffmpeg?.ok === false;
  const ffmpegOutdated = ffmpegProblem && Boolean(tools?.ffmpeg?.installed);
  const ffmpegCmd = ffmpegCommandInfo(tools);
  const ffprobeMissing = !ffmpegProblem && tools?.ffprobe?.ok === false;
  const screenPermNeeded = selectedStarter === "screen-recording" && tools?.recorder?.screenPermission === false;

  return (
    <>
      {readiness.kind === "none" ? (
        <ReadinessBanner
          className="pb-setup-card"
          role="region"
          ariaLabel="Agent setup"
          title="No agent app found. Install one to start, or connect via MCP."
          note={actionHint}
          noteRole="status"
          rechecking={rechecking}
          onRecheck={onRecheck}
        >
          {AGENT_APP_DIRECTORY.map((entry, idx) => (
            <button
              key={entry.kind}
              ref={idx === 0 ? onboardingActionRef : undefined}
              type="button"
              className="pb-action pb-install-btn"
              onClick={() => onOpenInstall(entry.kind)}
            >
              <span>Get {entry.label}</span>
            </button>
          ))}
          {onOpenMcpSettings ? (
            <button type="button" className="pb-action" onClick={onOpenMcpSettings}>Connect external agent (MCP)</button>
          ) : null}
        </ReadinessBanner>
      ) : null}

      {signInRow ? (
        <ReadinessBanner
          className="pb-signin"
          title={`Sign in to ${signInRow.label}:`}
          note={actionHint}
          rechecking={rechecking}
          onRecheck={onRecheck}
        >
          {hasDesktopSignIn ? (
            <button
              ref={onboardingActionRef}
              type="button"
              className="pb-action is-primary"
              onClick={() => onLaunchSignIn(signInRow)}
            >
              Open Terminal
            </button>
          ) : null}
          {signInRow.signIn ? (
            <button
              ref={!hasDesktopSignIn ? onboardingActionRef : undefined}
              type="button"
              className="pb-copy-cmd"
              onClick={() => onCopyCommand(`signin-${signInRow.kind}`, signInRow.signIn)}
              title="Copy sign-in command"
            >
              <code>{signInRow.signIn}</code>
              <span>{copiedCmd === `signin-${signInRow.kind}` ? "Copied" : "Copy"}</span>
            </button>
          ) : null}
          {!allSignedOut && readyFallback ? (
            <button type="button" className="pb-action" onClick={() => onUseFallback(readyFallback.kind)}>
              Use {readyFallback.label}
            </button>
          ) : null}
        </ReadinessBanner>
      ) : null}

      {ffmpegProblem ? (
        <ReadinessBanner
          title={ffmpegOutdated
            ? `FFmpeg ${tools.ffmpeg.version ? `${tools.ffmpeg.version} ` : ""}needs an update (${(tools.ffmpeg.missingFilters ?? []).join(", ") || "5.1+"}) for video import and export:`
            : "FFmpeg missing: video import and export need"}
          rechecking={rechecking}
          onRecheck={onRecheck}
        >
          {ffmpegCmd.canCopy ? (
            <button type="button" className="pb-copy-cmd" onClick={() => onCopyCommand("ffmpeg", ffmpegCmd.command)}>
              <code>{ffmpegCmd.command}</code>
              <span>{copiedCmd === "ffmpeg" ? "Copied" : "Copy"}</span>
            </button>
          ) : (
            <code className="pb-inline-code">{ffmpegCmd.command}</code>
          )}
        </ReadinessBanner>
      ) : null}

      {ffprobeMissing ? (
        <ReadinessBanner
          title="ffprobe missing: media import needs FFmpeg with ffprobe"
          rechecking={rechecking}
          onRecheck={onRecheck}
        />
      ) : null}

      {screenPermNeeded ? (
        <ReadinessBanner
          title="Screen Recording permission needed in System Settings"
          rechecking={rechecking}
          recheckLabel="Check again"
          onRecheck={onRecheck}
        >
          {hasSystemSettings ? (
            <button type="button" className="pb-action is-primary" onClick={onOpenRecordingSettings}>
              Open System Settings
            </button>
          ) : null}
        </ReadinessBanner>
      ) : null}
    </>
  );
}

/** Portaled Agent, Format, and FPS picker popovers for PromptBox. */
export function PromptMenus({
  openMenu,
  portalRoot,
  still,
  found,
  app,
  activeSpec,
  agentMenuRef,
  agentPlace,
  closeAgentMenu,
  formatMenuRef,
  formatPlace,
  fpsMenuRef,
  fpsPlace,
  closeFpsMenu,
  onPickAgent,
  onOpenMcpSettings,
  onApplySpec,
  onCloseAll,
}) {
  if (!portalRoot) return null;
  return (
    <>
      {openMenu === "agent" && agentPlace ? createPortal(
        <div
          ref={agentMenuRef}
          className={`pb-agent-menu${agentPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="menu"
          aria-label="The agent app kino starts"
          style={agentPlace.style}
          onKeyDown={handleMenuKeyDown(agentMenuRef.current, closeAgentMenu)}
        >
          {found.map((entry) => (
            <button
              key={entry.kind}
              type="button"
              role="menuitemradio"
              aria-checked={entry.kind === app}
              className={`pb-agent-option is-${entry.state}${entry.kind === app ? " on" : ""}`}
              onClick={() => onPickAgent(entry)}
            >
              <span className="pb-dot" aria-hidden="true" />
              <span className="pb-agent-option-name">{entry.label}</span>
              {entry.state === "signed-out" ? <span className="pb-tag-note">Signed out</span> : null}
              {entry.kind === app ? (
                <svg className="ui-icon pb-check" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                  <path d="M3.5 8.5L6.5 11.5L12.5 4.5" />
                </svg>
              ) : null}
            </button>
          ))}
          {onOpenMcpSettings ? (
            <>
              <div className="pb-menu-sep" role="separator" />
              <button
                type="button"
                role="menuitem"
                className="pb-agent-option pb-menu-mcp"
                onClick={() => { onCloseAll(); onOpenMcpSettings(); }}
              >
                <svg className="ui-icon pb-menu-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                  <path d="M6.5 9.5l3-3M5.2 7.2L3.5 8.9a2.4 2.4 0 003.4 3.4l1.7-1.7M10.8 8.8l1.7-1.7a2.4 2.4 0 00-3.4-3.4L7.4 5.4" />
                </svg>
                <span className="pb-agent-option-name">Connect external agent (MCP)</span>
              </button>
            </>
          ) : null}
        </div>,
        portalRoot,
      ) : null}

      {openMenu === "format" && formatPlace ? createPortal(
        <div
          ref={formatMenuRef}
          className={`pb-picker-menu pb-format-menu${formatPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="dialog"
          aria-label="Video format"
          style={formatPlace.style}
        >
          <div className="pb-picker-head">
            <span className="pb-picker-title">Format</span>
            <span className="pb-picker-dims">{activeSpec.width} x {activeSpec.height}</span>
          </div>
          <div className="pb-picker-section">
            <span className="pb-picker-section-label">Aspect ratio</span>
            <div className="pb-seg-row pb-seg-aspect" role="group" aria-label="Aspect ratio">
              {VIDEO_ASPECTS.map((entry) => {
                const selected = !activeSpec.custom && activeSpec.aspect === entry.id;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    className={`pb-seg-btn${selected ? " is-active" : ""}`}
                    aria-pressed={selected}
                    title={entry.label}
                    onClick={() => onApplySpec({ aspect: entry.id })}
                  >
                    <AspectIcon aspect={entry.id} />
                    <span>{entry.id}</span>
                  </button>
                );
              })}
            </div>
          </div>
          <div className="pb-picker-section">
            <span className="pb-picker-section-label">Resolution</span>
            <div className="pb-seg-row pb-seg-res" role="group" aria-label="Resolution">
              {VIDEO_RESOLUTIONS.map((entry) => {
                const selected = !activeSpec.custom && activeSpec.resolution === entry.id;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    className={`pb-seg-btn${selected ? " is-active" : ""}`}
                    aria-pressed={selected}
                    onClick={() => onApplySpec({ resolution: entry.id })}
                  >
                    <span>{entry.label}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </div>,
        portalRoot,
      ) : null}

      {openMenu === "fps" && fpsPlace ? createPortal(
        <div
          ref={fpsMenuRef}
          className={`pb-picker-menu pb-fps-menu${fpsPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="menu"
          aria-label="Frame rate"
          style={fpsPlace.style}
          onKeyDown={handleMenuKeyDown(fpsMenuRef.current, closeFpsMenu)}
        >
          {EXPORT_FPS.map((rate) => {
            const selected = sameFps(activeSpec.fps, rate);
            return (
              <button
                key={rate}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                className={`pb-picker-option${selected ? " is-active" : ""}`}
                onClick={() => {
                  onApplySpec({ fps: rate });
                  onCloseAll();
                }}
              >
                <span className="pb-picker-option-label">{fpsLabel(rate)} fps</span>
                {selected ? (
                  <svg className="ui-icon pb-check" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                    <path d="M3.5 8.5L6.5 11.5L12.5 4.5" />
                  </svg>
                ) : null}
              </button>
            );
          })}
        </div>,
        portalRoot,
      ) : null}
    </>
  );
}
