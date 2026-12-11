// [1] Session view: Needs you, Agents, Brief, Stops, Plan, Media, and Renders sections.
import React, { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon as ControlIcon } from "./controls.jsx";
import { Tooltip } from "./tooltip.jsx";
import { openRender, renderFileUrl } from "./api.js";
import { getSetting, setSetting } from "../browserStorage.js";
import { cut } from "./format.js";
import { agentRows, briefRows, needsYouRows, planRows, stopRows, videoLayers } from "./state.js";
import { AgentMark } from "./agentMark.jsx";
import { stateOfRow } from "./agentMark.js";
import { knownAgents } from "./lanes.js";
import { renderStageInfo } from "./agentView.js";
import { BriefLines } from "./brief.jsx";
import { StopLines } from "./stops.jsx";
import { APPROVAL_WORDS, STOP_WORDS } from "./words.js";
import { MaterialChoices } from "./live.jsx";
import { useRenderFill } from "./renderFill.js";
import { AgentName, capital, Icon, Pane, Status } from "./panes.jsx";

export const RENDER_FINISHED = ["done", "canceled", "failed", "error", "gone"];

function readStored(key, fallback) {
  try { const value = JSON.parse(getSetting(key) ?? "null"); return value && typeof value === "object" ? { ...fallback, ...value } : fallback; } catch { return fallback; }
}
function saveStored(key, value) {
  setSetting(key, JSON.stringify(value));
}

function RenderProgress({ job }) {
  const fill = useRenderFill(job);
  const info = renderStageInfo(job, fill.percent);
  const barStyle = info.fill === 1 ? { "--fill": 1, "--fill-ms": "120ms" } : fill.style;
  return (<>
    {info.bar ? <span className="render-bar" aria-hidden="true"><span style={barStyle} /></span> : null}
    <span className="need-id render-pct">{info.label}</span>
  </>);
}

export const SECTIONS_KEY = "dashboard.sections";
const SECTIONS = { "needs-you": true, agents: true, brief: false, stops: true, plan: true };

/** Persisted open/closed state for the session sections. */
export function useSections() {
  const [open, setOpen] = useState(() => readStored(SECTIONS_KEY, SECTIONS));
  useEffect(() => saveStored(SECTIONS_KEY, open), [open]);
  return [open, setOpen];
}

function Section({ name, label, open, onToggle, count, urgent, children }) {
  return (
    <div className={`session-section${urgent ? " urgent" : ""}`}>
      <h3 className="section-head">
        <button type="button" className="tb caret-button" aria-expanded={open} aria-controls={`section-${name}`} onClick={() => onToggle(name)}>
          <ControlIcon name="chevron" className={`caret${open ? " open" : ""}`} /><span>{label}</span>{!open && count ? <span className="section-count">{count}</span> : null}
        </button>
      </h3>
      <div id={`section-${name}`} hidden={!open}>{children}</div>
    </div>
  );
}

const needIdOf = (row) => (
  row.type === "stop" ? row.round.id
    : row.type === "elsewhere" ? `${row.projectId}/${row.round.id}`
      : row.type === "ideas" ? row.ideas.id
        : row.type === "judge" ? row.judge.id
          : row.type === "material" ? row.need.id
            : row.type === "try" ? `try-${row.round.id}`
              : row.approval.id
);

function NeedsYouRow({ row, index, selected, onOpenProject, onIdeas, onJudge, onTry, onMaterialPick, onStop, onApproveStop, onOpenApproval, onReplyApproval }) {
  const selectedClass = selected ? " selected" : "";
  if (row.type === "elsewhere") {
    const { round } = row;
    const word = STOP_WORDS[round.kind] ?? round.kind;
    return (
      <div className={`needs-you stop-row${selectedClass}`}>
        <button type="button" className="tb row-button" onClick={() => onOpenProject(row.projectId)} aria-label={`Stop ${round.id} in ${row.name}: the ${word} waits for you. Open ${row.name} to answer it.`}>
          <span className="grow"><strong>{capital(word)}</strong> in {row.name}</span><span className="need-id">{round.id}</span>
        </button>
        <p className="dim indent">{cut(String(round.ask ?? "").split("\n")[0], 80)}</p>
        <div className="actions">
          <button type="button" className="ui-btn primary allow" onClick={() => onOpenProject(row.projectId)}>Open {row.name}</button>
        </div>
      </div>
    );
  }
  if (row.type === "ideas") {
    const { ideas } = row;
    return (
      <div className={`needs-you${selectedClass}`}>
        <button type="button" className="tb row-button" onClick={onIdeas} aria-label={`${ideas.by?.name ?? "The agent"} found ${ideas.take.length} ideas in ${ideas.title ?? ideas.ref}. Open the inspire screen to pick them.`}>
          <span className="grow"><strong>{ideas.take.length} ideas</strong> from {cut(ideas.title ?? ideas.ref, 40)}</span><span className="need-id">{ideas.id}</span>
        </button>
        <p className="dim indent">Pick the ones to use, then allow.</p>
        <div className="actions">
          <button type="button" className="ui-btn primary allow" onClick={onIdeas}>Pick ideas</button>
        </div>
      </div>
    );
  }
  if (row.type === "judge") {
    const left = row.judge.pairs.filter((pair) => !pair.pick).length;
    return (
      <div className={`needs-you${selectedClass}`}>
        <button type="button" className="tb row-button" onClick={onJudge} aria-label={`Judge ${row.judge.id}: ${left} pairs left. Open it.`}>
          <span className="grow"><strong>Which looks more finished?</strong> {left} left</span><span className="need-id">{row.judge.id}</span>
        </button>
        <div className="actions">
          <button type="button" className="ui-btn primary allow" onClick={onJudge}>Pick</button>
        </div>
      </div>
    );
  }
  if (row.type === "try") {
    const ready = row.round.options.filter((option) => option.ready).length;
    const question = row.round.kind === "question";
    const state = question ? `${row.round.options.length} answers${row.round.of > 1 ? `, question ${row.round.step} of ${row.round.of}` : ""}`
      : row.round.status === "rendering" ? `Making ${ready} of ${row.round.options.length}` : `${row.round.options.length} ${row.round.sketch ? "sketches" : "options"}`;
    return (
      <div className={`needs-you${selectedClass}`}>
        <button type="button" className="tb row-button" onClick={onTry} aria-label={`${question ? "Question" : "Try"} ${row.round.id}: ${row.round.question}, ${state}. Open it.`}>
          <span className="grow"><strong>{row.round.question}</strong></span><span className="need-id">{row.round.id}</span>
        </button>
        <p className="dim indent">{state}</p>
        <div className="actions">
          <button type="button" className="ui-btn primary allow" onClick={onTry}>{question ? "Answer" : row.round.sketch ? "See the sketches" : "See the options"}</button>
        </div>
      </div>
    );
  }
  if (row.type === "material") {
    const { need } = row;
    return (
      <div className={`needs-you material-row${selectedClass}`}>
        <p className="row" title={need.why}>
          <span className="grow"><strong>{cut(need.ask, 90)}</strong></span><span className="need-id">{need.id}</span>
        </p>
        <div className="actions" role="group" aria-label={`Answer ${need.id}: ${need.ask}`}>
          <MaterialChoices need={need} onPick={(entry, value) => onMaterialPick(entry, value, index)} className="ui-btn" recommendedClass="primary allow" />
        </div>
      </div>
    );
  }
  if (row.type === "stop") {
    const { round } = row;
    const word = STOP_WORDS[round.kind] ?? round.kind;
    return (
      <div className={`needs-you stop-row${selectedClass}`}>
        <button type="button" className="tb row-button" onClick={() => onStop(round, "open")} aria-label={`Stop ${round.id}: the ${word} waits for you. Open its sheet.`}>
          <span className="grow"><strong>{capital(word)}</strong></span><span className="need-id">{round.id}</span>
        </button>
        <p className="dim indent">{cut(String(round.ask ?? "").split("\n")[0], 80)}</p>
        <div className="actions">
          <button type="button" className="ui-btn primary allow" onClick={() => onApproveStop(round, index)}>Approve</button>
          <button type="button" className="ui-btn" onClick={() => onStop(round, "redo")}>Redo</button>
        </div>
      </div>
    );
  }
  const { approval } = row;
  return (
    <div className={`needs-you${selectedClass}`}>
      <button type="button" className="tb row-button" onClick={() => onOpenApproval(approval.id)} aria-label={`Approval ${approval.id}: ${approval.summary}. Open the approval card.`}>
        <span className="grow"><strong>{capital(APPROVAL_WORDS[approval.kind] ?? approval.kind)}</strong></span><span className="need-id">{approval.id}</span>
      </button>
      <p className="dim indent">{cut(approval.summary, 80)}</p>
      <div className="actions">
        <button type="button" className="ui-btn primary allow" onClick={() => onReplyApproval(approval, index, "allow")}>Allow</button>
        <button type="button" className="ui-btn" onClick={() => onReplyApproval(approval, index, "deny")} aria-label="Not yet (deny)">Not yet</button>
      </div>
    </div>
  );
}

/** Session view: waiting approvals/stops, agents, brief, stops, plan, media upload, and renders. */
export const SessionPane = memo(function SessionPane({
  data, still, cursor, sections: open, onSections: setOpen,
  onAnswer, onOpenApproval, onIdeas, onJudge, onTry, onMaterial, onStop, onReopen, onKeepAsking,
  onOpenProject, onCancelRender, onOpenRender, busy = null, share, onAddFiles, now, bare = false, ...pane
}) {
  const fileRef = useRef(null);
  const inElectron = Boolean(globalThis.window?.kinoDesktop?.revealRender);
  const toggle = (name) => setOpen((value) => ({ ...value, [name]: !value[name] }));
  const anyOpen = Object.keys(SECTIONS).some((name) => open[name]);
  const needs = needsYouRows(data);

  // Move focus to the next waiting allow button (or section caret) after an answered row leaves.
  const answered = useRef(null);
  const ids = needs.map(needIdOf).join(" ");
  useLayoutEffect(() => {
    const was = answered.current;
    if (!was || needs.some((row) => needIdOf(row) === was.id)) return;
    answered.current = null;
    const paneEl = window.document.querySelector(".p-session");
    const active = window.document.activeElement;
    if (!paneEl || (active && active !== window.document.body && !paneEl.contains(active))) return;
    const allows = paneEl.querySelectorAll(".needs-you .allow");
    (allows[Math.min(was.index, allows.length - 1)] ?? paneEl.querySelector('[aria-controls="section-needs-you"]'))?.focus();
  }, [ids]); // eslint-disable-line react-hooks/exhaustive-deps

  const reply = (approval, index, decision) => { answered.current = { id: approval.id, index }; onAnswer(approval.id, decision, false); };
  const approve = (round, index) => { answered.current = { id: round.id, index }; onStop(round, "approve"); };
  const pickMaterial = (entry, value, index) => { answered.current = { id: entry.id, index }; onMaterial(entry, value); };

  const connected = agentRows(data, now);
  const agents = [...connected, ...knownAgents(data).filter((agent) => !connected.some((row) => row.id === agent.id || row.name === agent.name))
    .map((agent) => ({ ...agent, status: "idle", offline: true }))];
  const brief = briefRows(data.agent, { layers: videoLayers(data) });
  const stops = stopRows(data);
  const plan = planRows(data.agent?.plan);
  const renders = [...(data.renders ?? [])].reverse().slice(0, 6);
  const hasBrief = !brief.empty || brief.lines.length > 0;

  const facts = (
    <Tooltip label={anyOpen ? "Close all sections" : "Open all sections"}>
      <button type="button" className="tb session-toggle-all" aria-expanded={anyOpen} onClick={() => setOpen(Object.fromEntries(Object.keys(SECTIONS).map((name) => [name, !anyOpen])))}
        aria-label={anyOpen ? "Close the needs you, agents, brief, stops and plan sections" : "Open the needs you, agents, brief, stops and plan sections"}>
        <span>{anyOpen ? "Collapse all" : "Expand all"}</span>
        <Icon name={anyOpen ? "up" : "down"} />
      </button>
    </Tooltip>
  );

  const body = (
    <>
      <Section name="needs-you" label="Needs you" open={open["needs-you"]} onToggle={toggle} count={needs.length} urgent={needs.length > 0}>
        {needs.length === 0 ? <p className="faint indent">Nothing waits for you.</p> : needs.map((row, index) => (
          <NeedsYouRow
            key={needIdOf(row)}
            row={row}
            index={index}
            selected={cursor === index}
            onOpenProject={onOpenProject}
            onIdeas={onIdeas}
            onJudge={onJudge}
            onTry={onTry}
            onMaterialPick={pickMaterial}
            onStop={onStop}
            onApproveStop={approve}
            onOpenApproval={onOpenApproval}
            onReplyApproval={reply}
          />
        ))}
      </Section>
      {agents.length > 0 ? (
        <Section name="agents" label="Agents" open={open.agents} onToggle={toggle} count={agents.length}>
          {agents.map((agent) => (
            <p key={agent.id} className="row agent-row">
              <span className="agent-mark-cell"><AgentMark color={agent.color} state={stateOfRow(data, agent, now)} size={14} still={still} /></span>
              <span className="grow agent-words"><AgentName agent={agent} />{agent.kind && agent.kind !== agent.name ? <span className="dim">{agent.kind}</span> : null}{agent.offline ? <span className="dim">{agent.status === "idle" ? "Ready" : "Idle"}</span> : null}</span>
              <Status status={agent.status} still={still} />
            </p>
          ))}
        </Section>
      ) : null}
      {hasBrief ? (
        <Section name="brief" label="Brief" open={open.brief} onToggle={toggle} count={brief.short}>
          <BriefLines rows={brief} />
        </Section>
      ) : null}
      {stops.length > 0 ? (
        <Section name="stops" label="Stops" open={open.stops} onToggle={toggle} count={stops.length}>
          <StopLines rows={stops} onReopen={onReopen} onKeepAsking={onKeepAsking} />
        </Section>
      ) : null}
      {plan.length > 0 ? (
        <Section name="plan" label="Plan" open={open.plan} onToggle={toggle} count={plan.length}>
          {plan.map((step, index) => (
            <p key={index} className={`row plan-step ${step.state}`}>
              <span className="plan-mark" aria-hidden="true">{step.state === "done" ? <ControlIcon name="check" /> : null}</span><span className="grow">{step.text}</span><span className="sr-only">({step.state})</span>
            </p>
          ))}
        </Section>
      ) : null}
      <div className="session-section">
        <h3 className="section-head plain">Media</h3>
        <p className="row">
          <Tooltip label="Or drop files anywhere on the window">
            <button type="button" className="ui-btn" onClick={() => fileRef.current?.click()} disabled={!data.projectId}><ControlIcon name="plus" />Add files</button>
          </Tooltip>
          <input ref={fileRef} type="file" multiple hidden aria-label="Add media files" data-testid="media-input"
            onChange={(event) => { const files = [...event.target.files]; event.target.value = ""; if (files.length) onAddFiles(files); }} />
        </p>
      </div>
      {renders.length > 0 || share ? (
        <div className="session-section">
          <h3 className="section-head plain">Renders</h3>
          {share ? <p className="agent" style={{ wordBreak: "break-all", whiteSpace: "normal" }}>{share}</p> : null}
          {renders.map((job) => {
            const stageInfo = renderStageInfo(job);
            const meta = [job.id, job.rev != null ? `r${job.rev}` : null, job.format].filter(Boolean).join(" ");
            return (
              <div key={job.id} className="row render-row">
                <span className="grow render-name" title={[job.quality, meta].filter(Boolean).join(" ")}><span>{capital(job.quality)}</span> <span className="need-id">{meta}</span></span>
                {job.status === "done" ? <>
                  <span className="ui-chip">Done</span>
                  {inElectron ? (
                    <Tooltip label="Reveal render in Finder">
                      <button type="button" className="ui-btn quiet icon-only" onClick={() => (onOpenRender ? onOpenRender(job.id) : openRender(job.id))} aria-label={`Reveal the ${job.quality} render ${job.id}`}>
                        <ControlIcon name="folder" />
                      </button>
                    </Tooltip>
                  ) : (
                    <Tooltip label="Download render">
                      <a href={renderFileUrl(job.id)} download className="ui-btn quiet icon-only" aria-label={`Download the ${job.quality} render ${job.id}`}><ControlIcon name="download" /></a>
                    </Tooltip>
                  )}
                </> : !RENDER_FINISHED.includes(job.status) ? <>
                  <RenderProgress job={job} />
                  {stageInfo.cancelable ? (
                    <Tooltip label="Cancel render" shortcut="x">
                      <button type="button" className="ui-btn quiet icon-only" disabled={Boolean(busy?.cancelRender)} onClick={() => onCancelRender(job.id)} aria-keyshortcuts="x" aria-label={`Cancel the ${job.quality} render ${job.id}`}><ControlIcon name="x" /></button>
                    </Tooltip>
                  ) : null}
                </> : <span className={job.status === "canceled" ? "dim" : "s-failed"}>{capital(job.status)}</span>}
              </div>
            );
          })}
        </div>
      ) : null}
    </>
  );
  if (bare) return <div role="tabpanel" id="panel-session" aria-labelledby="tab-session" className="p-session view-panel"><div className="session-facts">{facts}</div>{body}</div>;
  return <Pane {...pane} number={1} name="session" className="p-session" labelId="pane-1-title" facts={facts}>{body}</Pane>;
});
