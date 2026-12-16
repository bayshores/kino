// Topbar chrome: Tahoe glass capsules, brand button, ProjectSwitcher (via popover.js),
// Stage Edition pill, custom geometric marks, agent chips, controls, and disconnect RecoveryBar.
import React, { useCallback, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Tooltip } from "./tooltip.jsx";
import { Icon, Menu } from "./panes.jsx";
import { Icon as LineIcon } from "./controls.jsx";
import { ToolIcon } from "./voice.jsx";
import { AgentMark } from "./agentMark.jsx";
import { ShareBox } from "./shareBox.jsx";
import { cut } from "./format.js";
import { theAgent } from "./agentLabels.js";
import { agentChips, idleLine, renderAgent, runningRender } from "./topbar.js";
import { useRenderFill } from "./renderFill.js";
import { renderStageInfo, renderTooltip } from "./agentView.js";
import { useNow } from "./useDashboardData.js";
import { handleMenuKeyDown, portalRootFor, useAnchoredPopover } from "./popover.js";
import { APP_STAGE, APP_VERSION, APP_VERSION_LABEL } from "../../engine/version.js";

export const SECRET_CLICK_TARGET = 7;
export const SECRET_CLICK_WINDOW_MS = 3500;

/**
 * Tracks rapid clicks on the Stage Edition pill.
 * Returns { stamps, triggered: true } on the 7th rapid click inside the window, then resets.
 */
export function recordSecretEditionClick(stamps, now, target = SECRET_CLICK_TARGET, windowMs = SECRET_CLICK_WINDOW_MS) {
  const recent = (Array.isArray(stamps) ? stamps : []).filter((t) => now - t <= windowMs);
  recent.push(now);
  if (recent.length >= target) return { stamps: [], triggered: true };
  return { stamps: recent, triggered: false };
}

/** Custom minimal geometric frame mark for the Stage Edition pill. */
export function StageEditionMark() {
  return (
    <svg className="tahoe-mark tahoe-edition-mark" viewBox="0 0 12 12" width="12" height="12" fill="none" aria-hidden="true" focusable="false">
      <rect x="1.25" y="1.25" width="7.75" height="7.75" rx="1.75" stroke="currentColor" strokeWidth="1.25" />
      <rect x="4.5" y="4.5" width="6.25" height="6.25" rx="1.5" fill="currentColor" />
    </svg>
  );
}

/** Custom minimal half-circle mark for the Dark / Light theme toggle. */
export function ThemeHalfMark() {
  return (
    <svg className="tahoe-mark tahoe-theme-mark" viewBox="0 0 14 14" width="14" height="14" fill="none" aria-hidden="true" focusable="false">
      <circle cx="7" cy="7" r="5.25" stroke="currentColor" strokeWidth="1.35" />
      <path d="M7 1.75a5.25 5.25 0 0 1 0 10.5z" fill="currentColor" />
    </svg>
  );
}

/** Custom minimal 2-slider mark for the Settings button. */
export function SettingsSlidersMark() {
  return (
    <svg className="tahoe-mark tahoe-sliders-mark" viewBox="0 0 16 12" width="16" height="12" fill="none" aria-hidden="true" focusable="false">
      <path d="M1.25 3.5h13.5M1.25 8.5h13.5" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" />
      <circle cx="5.5" cy="3.5" r="2" fill="currentColor" />
      <circle cx="10.5" cy="8.5" r="2" fill="currentColor" />
    </svg>
  );
}

/** Custom minimal chevron for ProjectSwitcher. */
function ChevronDownMark() {
  return (
    <svg className="icon tahoe-chev" viewBox="0 0 10 10" width="10" height="10" fill="none" aria-hidden="true" focusable="false">
      <path d="M2 3.5 5 6.5 8 3.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

// A screen recording's running time: 75 000 ms -> "1:15".
const recClock = (ms) => {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};

/** Leaf component for the screen-recording timer so ticking every 1 s never re-renders Dashboard. */
export function RecordingButton({ startedAt, onStop }) {
  const now = useNow(1000);
  const elapsed = recClock(now - startedAt);
  return (
    <Tooltip label="Stop recording (keeps footage recorded so far)">
      <button type="button" className="tb top-button recording" onClick={onStop}
        aria-label={`Recording the screen, ${elapsed}. Stop recording`}>
        <span className="rec-dot" aria-hidden="true" /><span className="rec-time">{elapsed}</span> Stop
      </button>
    </Tooltip>
  );
}

/**
 * Topbar Project Switcher dropdown using shared popover positioning and keyboard navigation:
 * lists recent projects (active project marked cleanly with check), plus quick actions:
 * "New video", "Brief & files", "All projects", and "Studio library".
 */
export function ProjectSwitcher({ projectName, projectId, projects, currentScreen, still, onSelectProject, onNewVideo, onBrief, onAllProjects, onLibrary }) {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef(null);
  const menuRef = useRef(null);

  const close = useCallback((refocus = false) => {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  }, []);

  const popover = useAnchoredPopover({
    open,
    triggerRef: buttonRef,
    menuRef,
    onClose: close,
    prefer: "below",
    gap: 6,
    edge: 8,
    minWidth: 232,
    autoFocusItem: true,
  });

  const recent = useMemo(() => {
    const list = Array.isArray(projects) ? [...projects] : [];
    list.sort((a, b) => String(b.updatedAt ?? b.createdAt ?? "").localeCompare(String(a.updatedAt ?? a.createdAt ?? "")));
    const top = list.slice(0, 6);
    if (projectId && !top.some((entry) => entry.id === projectId)) {
      const active = list.find((entry) => entry.id === projectId);
      if (active) return [active, ...top.slice(0, 5)];
    }
    return top;
  }, [projects, projectId]);

  const root = portalRootFor(buttonRef.current);
  const displayLabel = projectName ? cut(projectName, 28) : "New video";

  return (
    <>
      <Tooltip label="Switch project, brief, or start a new video" disabled={open}>
        <button
          ref={buttonRef}
          type="button"
          id="project-name"
          className={`project-name project-switcher-btn${currentScreen === "brief" ? " current" : ""}${open ? " open" : ""}`}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={projectName ? `Project: ${projectName}. Switch project or open brief.` : "Switch project or start a new video."}
          onClick={() => setOpen((was) => !was)}
        >
          <span className="project-name-text">{displayLabel}</span>
          <ChevronDownMark />
        </button>
      </Tooltip>
      {popover && root ? createPortal(
        <div
          ref={menuRef}
          className={`menu project-switcher-menu${popover.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="menu"
          aria-label="Projects and actions"
          style={popover.style}
          onKeyDown={handleMenuKeyDown(close, { stopAll: true, tabRefocus: true })}
        >
          {recent.length > 0 ? (
            <>
              <p className="project-switcher-head">Recent projects</p>
              {recent.map((project) => {
                const active = project.id === projectId;
                return (
                  <button
                    key={project.id}
                    type="button"
                    role="menuitemradio"
                    aria-checked={active}
                    tabIndex={-1}
                    className={`tb menu-item project-switcher-row${active ? " is-active" : ""}`}
                    onClick={() => { close(true); if (!active) onSelectProject(project.id); }}
                  >
                    <span className="project-switcher-check" aria-hidden="true">{active ? <LineIcon name="check" /> : null}</span>
                    <span className="project-switcher-name">{cut(project.name || project.id, 30)}</span>
                  </button>
                );
              })}
              <hr className="menu-sep" />
            </>
          ) : null}
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action is-new"
            onClick={() => { close(false); onNewVideo(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><Icon name="plus" /></span>
            <span>New video</span>
          </button>
          {projectId ? (
            <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
              onClick={() => { close(false); onBrief(); }}>
              <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="status" /></span>
              <span>Brief &amp; files</span>
            </button>
          ) : null}
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
            onClick={() => { close(false); onAllProjects(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="project" /></span>
            <span>All projects</span>
          </button>
          <button type="button" role="menuitem" tabIndex={-1} className="tb menu-item project-switcher-action"
            onClick={() => { close(false); onLibrary(); }}>
            <span className="project-switcher-icon" aria-hidden="true"><ToolIcon name="library" /></span>
            <span>Studio library</span>
            <span className="project-switcher-key">F4</span>
          </button>
        </div>,
        root,
      ) : null}
    </>
  );
}

/** Inline disconnect recovery banner shown when the local service fails or reconnecting lasts > 3 s. */
export function RecoveryBar({ connection, restarting, onRestart }) {
  return (
    <div className={`recovery-bar is-${connection.state}`} role="alert">
      <span className="recovery-text">{connection.text || (connection.state === "failed" ? "Local service stopped." : "Reconnecting to local service...")}</span>
      <button type="button" className="recovery-btn" disabled={restarting} onClick={onRestart}>
        {restarting ? "Restarting..." : "Restart service"}
      </button>
    </div>
  );
}

/** Main dashboard top line: Tahoe glass capsules, brand, ProjectSwitcher, center status/messages, and right utility capsule. */
export function Topbar({
  data, projectId, projectName, doc, scene, visualScene, firstOpen, screen, hasPageFoot,
  phone, still, now, waiting, theme, follow, stripOpen, listOpen, refFront, historyShown, updates = null,
  asking, need, askingAgent, externalMcp, message, shareOpen, busy,
  stageEditionName = null, onCycleStageEdition = null, onStageEditionSecretClick = null, onOpenAppearanceSettings = null,
  onSetScreen, onOpenProject, onNewVideo, onRun, onClearMessage,
  onOpenMcpPane, onToggleStrip, onToggleChat, onStopRecording, onToggleHold,
  onSetShareOpen, onMakeLink, onRevokeLink, onToggleTheme, onOpenRenders, onExport, onCancelRender,
}) {
  const workChips = agentChips(data, now);
  const rendering = runningRender(data);
  const renderFill = useRenderFill(rendering);
  const renderBy = rendering ? renderAgent(data, rendering) : null;
  const renderPercent = rendering ? renderFill?.percent ?? 0 : null;
  const renderStage = rendering ? renderStageInfo(rendering, renderPercent) : null;
  const renderLineStyle = renderStage?.fill === 1 ? { "--fill": 1, "--fill-ms": "120ms" } : renderFill?.style;
  const renderTip = renderTooltip(data.settings, scene ?? doc);
  const renderStarting = Boolean(busy.render);
  const minimalTopbar = firstOpen && !data.recording && !rendering;
  const isFirstOpenStage = Boolean(firstOpen && screen.name === "main");
  const showStageEdition = Boolean(!phone && isFirstOpenStage && stageEditionName);
  const editionClicksRef = useRef([]);

  const openAppearance = useCallback(() => {
    if (typeof onOpenAppearanceSettings === "function") {
      onOpenAppearanceSettings();
    } else {
      onSetScreen?.({ name: "settings", section: "appearance" });
    }
  }, [onOpenAppearanceSettings, onSetScreen]);

  const handleStageEditionClick = useCallback((event) => {
    if (event?.altKey) {
      event.preventDefault();
      editionClicksRef.current = [];
      openAppearance();
      return;
    }
    const next = recordSecretEditionClick(editionClicksRef.current, Date.now());
    editionClicksRef.current = next.stamps;
    if (next.triggered && typeof onStageEditionSecretClick === "function") {
      onStageEditionSecretClick();
      return;
    }
    onCycleStageEdition?.();
  }, [openAppearance, onCycleStageEdition, onStageEditionSecretClick]);

  const handleStageEditionContextMenu = useCallback((event) => {
    event.preventDefault();
    editionClicksRef.current = [];
    openAppearance();
  }, [openAppearance]);

  // Explicit MP4 format on "Final MP4" / "Draft MP4" so Settings > Export format never contradicts the label.
  const renderOptions = [
    { value: "final", label: "Final MP4" }, { value: "draft", label: "Draft MP4" },
    { value: "gif", label: "Final GIF" }, { value: "webm", label: "Final WebM" }, { value: "mov", label: "Final MOV" },
    ...(rendering && renderStage?.cancelable !== false ? [{ value: "@cancel", label: "Cancel render" }] : []),
  ];
  const pickRender = (value) => {
    if (value === "@cancel") onCancelRender();
    else if (value === "final" || value === "draft") onExport({ quality: value, format: "mp4" });
    else onExport({ quality: "final", format: value });
  };

  const chipsAtWork = (
    <span className="agent-chips" aria-label="Agents at work">
      {workChips.map((chip) => (
        <span key={chip.id} className={`agent-chip s-${chip.status}`} style={chip.color ? { "--who": chip.color } : undefined}
          title={`${chip.name}: ${data.live?.latest?.[chip.id]?.label ?? chip.doing}`}>
          <span className="chip-dot" aria-hidden="true" /><span className="chip-name">{chip.name}</span> <span className="chip-doing">{chip.id === renderBy?.id && rendering ? `render ${renderStage?.label ?? `${renderPercent}%`}` : chip.doing}</span>
        </span>
      ))}
    </span>
  );

  return (
    <header className={`topline${isFirstOpenStage ? " is-first-open" : ""}`} inert={waiting}>
      <span className="tahoe-traffic-capsule" aria-hidden="true" />
      <span className="title" title={projectName ? `kino: ${projectName}` : undefined}>
        <span className="tahoe-capsule tahoe-brand-capsule">
          <span className="brand-group">
            <Tooltip label="All projects">
              <button type="button" className="brand" onClick={() => onSetScreen({ name: "projects" })} aria-label="kino: all projects">kino</button>
            </Tooltip>
            <span className="brand-release" title={`kino ${APP_VERSION_LABEL} (${APP_STAGE})`} aria-label={`Version ${APP_VERSION}, ${APP_STAGE}`}>
              <span className="brand-release-stage">{APP_STAGE}</span>
              <span className="brand-release-ver">{APP_VERSION_LABEL}</span>
            </span>
          </span>
          {(data.projects?.length ?? 0) > 0 ? (
            <>
              <span className="sr-only">, </span>
              <ProjectSwitcher
                projectName={projectName && projectName !== "New file" ? projectName : ""}
                projectId={projectId}
                projects={data.projects}
                currentScreen={screen.name}
                still={still}
                onSelectProject={(id) => onOpenProject(id)}
                onNewVideo={onNewVideo}
                onBrief={() => onSetScreen({ name: "brief" })}
                onAllProjects={() => onSetScreen({ name: "projects" })}
                onLibrary={() => onSetScreen({ name: "library" })}
              />
            </>
          ) : null}
        </span>
        {screen.name !== "main" && !hasPageFoot && screen.name !== "try" ? (
          <Tooltip label="Back to your video" shortcut="F1">
            <button type="button" className="tb top-button back-stage tahoe-pill-btn" data-view="main" aria-keyshortcuts="F1" onClick={() => onRun("stage")}>
              <LineIcon name="back" />Your video</button>
          </Tooltip>
        ) : null}
      </span>
      <div className={`topbar${asking ? " asking" : ""}`}>
        {!phone ? (
          workChips.length > 1 ? chipsAtWork : null
        ) : asking ? (
          <span className="needs-chip" role="status">
            {askingAgent ? <AgentMark color={askingAgent.color} state="wait" size={14} still={still} /> : <span className="chip-dot" aria-hidden="true" />}
            <strong>{asking.who} needs you</strong> <span className="asking-what">{need?.todo ?? asking.what}{asking.more ? `, ${asking.more} more` : ""}</span>
            {asking.keys.length ? (
              <Tooltip label={asking.keys[0][1]} shortcut="a">
                <button type="button" className="tb chip-answer" onClick={() => onRun("allow")} aria-keyshortcuts="a">{asking.keys[0][1]}</button>
              </Tooltip>
            ) : null}
            {phone && asking.keys[1] ? (
              <Tooltip label={asking.keys[1][1]} shortcut="d">
                <button type="button" className="tb chip-answer" onClick={() => onRun("deny")} aria-keyshortcuts="d">{asking.keys[1][1]}</button>
              </Tooltip>
            ) : null}
          </span>
        ) : workChips.length ? chipsAtWork : idleLine(data, now) ? <span className="idle-line">{idleLine(data, now)}</span> : <span className="idle-line">no agent yet</span>}
        {message ? (
          <span className={`message ${message.error ? "err" : "dim"}`} title={message.text}>
            <span>{message.text}</span>
            {message.undo ? (
              <button type="button" className="tb message-undo" onClick={() => { const fn = message.undo.run; onClearMessage(); fn(); }}>
                {message.undo.label}
              </button>
            ) : null}
          </span>
        ) : null}
      </div>
      <span className="top-right">
        {!phone && screen.name !== "settings" && updates?.state?.status === "downloaded" ? (
          <Tooltip label={`Restart kino to install v${updates.state.availableVersion ?? "update"}`}>
            <button type="button" className="tb top-button update-chip is-ready" onClick={() => updates.install()}>
              Restart to update
            </button>
          </Tooltip>
        ) : !phone && screen.name !== "settings" && updates?.state?.status === "available" ? (
          <Tooltip label={`kino v${updates.state.availableVersion} is available. Open Updates in Settings.`}>
            <button type="button" className="tb top-button update-chip" onClick={() => onSetScreen({ name: "settings" })}>
              Update v{updates.state.availableVersion}
            </button>
          </Tooltip>
        ) : null}
        {externalMcp.active && !phone ? (
          <Tooltip label={`${externalMcp.appLabel} is controlling this project via MCP. Press h to hold or release its edits.`}>
            <button
              type="button"
              className={`tb top-button mcp-badge${externalMcp.paused ? " is-paused" : externalMcp.working ? " is-working" : ""}`}
              aria-label={externalMcp.paused
                ? `${externalMcp.appLabel} MCP paused. Open ${firstOpen ? "activity" : "chat"}.`
                : `${externalMcp.appLabel} MCP ${externalMcp.working ? "working" : "connected"}. Open ${firstOpen ? "activity" : "chat"}.`}
              onClick={onOpenMcpPane}
            >
              <span className="mcp-dot" aria-hidden="true" />
              {externalMcp.paused ? (
                <span className="mcp-label">MCP <span className="mcp-app-word">paused</span></span>
              ) : externalMcp.appLabel === "MCP agent" ? (
                <span className="mcp-label">MCP <span className="mcp-app-word">agent</span></span>
              ) : (
                <span className="mcp-label"><span className="mcp-app-word">{externalMcp.appLabel} </span>MCP</span>
              )}
            </button>
          </Tooltip>
        ) : null}
        {!minimalTopbar && screen.name === "main" && !phone ? (
          <Tooltip label={stripOpen ? "Fold timeline to shot strip" : "Show full timeline"}>
            <button type="button" className={`tb top-button timeline-toggle${stripOpen ? " on" : ""}`} aria-pressed={stripOpen}
              aria-label={stripOpen ? "Timeline. Fold it to the shot strip" : "Timeline. Show every lane and layer"}
              onClick={onToggleStrip}>
              <ToolIcon name="lanes" /><span className="tab-word">Timeline</span></button>
          </Tooltip>
        ) : null}
        {!minimalTopbar && screen.name === "main" && !phone ? (
          <Tooltip label={refFront ? "Chat returns after reading reference" : historyShown ? "Hide chat" : "Show chat"} shortcut={refFront ? "" : "2"}>
            <button type="button" className={`tb top-button history-toggle${historyShown ? " on" : ""}`} aria-pressed={historyShown} aria-keyshortcuts="2" disabled={refFront}
              aria-label={historyShown ? "Chat. Hide it" : "Chat. Show it"}
              onClick={onToggleChat}>
              <ToolIcon name="notes" /><span className="tab-word">Chat</span></button>
          </Tooltip>
        ) : null}
        {!minimalTopbar ? (
          <Tooltip label={follow ? "Follow agent: on" : "Follow agent: off"} shortcut="f">
            <button type="button" className={`tb top-button follow${follow ? " on" : ""}`} aria-pressed={follow} aria-keyshortcuts="f" onClick={() => onRun("follow")}>
              <span className="follow-box" aria-hidden="true">{follow ? <LineIcon name="check" /> : null}</span>Follow agent</button>
          </Tooltip>
        ) : null}
        {data.recording ? <RecordingButton startedAt={data.recording.startedAt} onStop={onStopRecording} /> : null}
        {!minimalTopbar || data.hold?.on || (externalMcp.active && Boolean(projectId)) ? (
          <Tooltip label={data.hold?.on ? "Release: agent writes work again" : "Hold: pause agent writes"} shortcut="h">
            <button type="button" className={`tb top-button${data.hold?.on ? " held" : ""}`} disabled={busy.hold} onClick={() => onToggleHold()} aria-keyshortcuts="h" aria-pressed={Boolean(data.hold?.on)}>
              <Icon name="hold" /><span className="tab-word">{data.hold?.on ? "Release" : screen.name === "crew" ? "Hold all" : "Hold"}</span></button>
          </Tooltip>
        ) : null}
        {!phone && !minimalTopbar ? (
          <Tooltip label="Share links" disabled={shareOpen || !projectId}>
            <button type="button" id="share-button" className={`tb top-button icon-only${shareOpen ? " open" : ""}`} onClick={() => onSetShareOpen((open) => !open)} disabled={!projectId}
              aria-label="Share" aria-haspopup="dialog" aria-expanded={shareOpen} aria-controls={shareOpen ? "share-box" : undefined}>
              <Icon name="link" /></button>
          </Tooltip>
        ) : null}
        {!phone && shareOpen && projectId ? <ShareBox data={data} now={now} onMake={onMakeLink} onRevoke={onRevokeLink}
          onClose={() => { onSetShareOpen(false); window.document.getElementById("share-button")?.focus(); }} /> : null}
        <span className="tahoe-capsule tahoe-util-capsule">
          {showStageEdition ? (
            <Tooltip label={`Stage style: ${stageEditionName}. Click to switch, right-click for Appearance`}>
              <button
                type="button"
                className="tb top-button tahoe-edition-pill"
                onClick={handleStageEditionClick}
                onContextMenu={handleStageEditionContextMenu}
                aria-label={`Stage style: ${stageEditionName}. Switch stage style.`}
              >
                <StageEditionMark />
                <span className="tahoe-edition-name">{stageEditionName}</span>
              </button>
            </Tooltip>
          ) : null}
          <Tooltip label={theme === "light" ? "Switch to dark theme" : "Switch to light theme"}>
            <button type="button" className="tb top-button icon-only theme-switch" onClick={onToggleTheme} aria-pressed={theme === "light"}
              aria-label={theme === "light" ? "Light theme. Switch to dark" : "Dark theme. Switch to light"}>
              <ThemeHalfMark /></button>
          </Tooltip>
          {phone ? null : (
            <Tooltip label="Settings">
              <button type="button" className={`tb top-button icon-only tahoe-settings-btn${screen.name === "settings" ? " current" : ""}`}
                onClick={() => onSetScreen({ name: "settings" })} aria-label="Settings">
                <SettingsSlidersMark /></button>
            </Tooltip>
          )}
        </span>
        {!minimalTopbar ? (
          <span className={`render-split${rendering ? " is-rendering" : ""}`} style={renderBy?.color ? { "--who": renderBy.color } : undefined}>
            <Tooltip label={rendering ? `${renderStage?.label ?? `${renderPercent}%`}${renderBy ? ` for ${theAgent(renderBy.name)}` : ""}` : renderTip} shortcut="r" disabled={!scene || !visualScene || renderStarting}>
              <button type="button" className="tb top-render" onClick={() => (rendering ? onOpenRenders() : onExport())} aria-keyshortcuts="r" disabled={!scene || !visualScene || renderStarting}
                aria-label={rendering ? `Render status: ${renderStage?.label ?? `${renderPercent}%`}. Show the renders.` : renderStarting ? "Starting render" : "Render"}>
                {renderStarting ? "Starting..." : rendering ? renderStage?.label : "Render"}
                {rendering && renderStage?.bar ? <span className="render-line" style={renderLineStyle} aria-hidden="true" /> : null}
              </button>
            </Tooltip>
            <Menu id="render-menu" label="" ariaLabel="Render options" listLabel="Render" title="Render options: final, draft, format, cancel"
              value={null} options={renderOptions} onPick={pickRender} disabled={!scene || !visualScene || renderStarting} className="render-more" />
          </span>
        ) : null}
      </span>
    </header>
  );
}
