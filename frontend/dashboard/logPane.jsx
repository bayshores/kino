// [4] Log, Checks, and Notes views (rendered inside AgentPane on desktop, or as pane 4 on phone).
import React, { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon as ControlIcon } from "./controls.jsx";
import { frameUrl } from "./api.js";
import { ago, callLine, callSummary, clock, cut, fixWords, timeOfDay, tokens } from "./format.js";
import { callAgent, commentRows, noteRows, optionLabel, turnRows } from "./state.js";
import { minutes, shownAgent } from "./agentView.js";
import { theAgent } from "./agentLabels.js";
import { noteCursorRows, noteDot, noteGroups, noteNumber, noteStatus, notesForYou } from "./noteSpot.js";
import { AgentName, capital, Mark, Pane, Spinner } from "./panes.jsx";

const LOG_MARKS = {
  "✓": { kind: "done", className: "s-done", word: "done" },
  "✕": { kind: "failed", className: "s-failed", word: "failed" },
  "↻": { kind: "reverted", className: "s-reverted", word: "restored" },
  undone: { kind: "done", className: "s-undone", word: "undone" },
};

const atWords = (at) => (Number.isFinite(Number(at)) ? `@${Math.round(Number(at) * 100) / 100}s` : "");

/** Top 3 waived check rules with their counts and most common reason. */
export function topWaivers(waivedFindings) {
  const byRule = new Map();
  for (const entry of Array.isArray(waivedFindings) ? waivedFindings : []) {
    const rule = String(entry?.rule ?? "");
    if (!rule) continue;
    const group = byRule.get(rule) ?? { rule, count: 0, reasons: new Map() };
    group.count += 1;
    const reason = String(entry?.reason ?? "");
    group.reasons.set(reason, (group.reasons.get(reason) ?? 0) + 1);
    byRule.set(rule, group);
  }
  return [...byRule.values()].sort((a, b) => b.count - a.count || a.rule.localeCompare(b.rule)).slice(0, 3).map((group) => ({
    rule: group.rule,
    count: group.count,
    reason: [...group.reasons].sort((a, b) => b[1] - a[1])[0][0],
  }));
}

function humanizeCheckRule(rule) {
  const clean = String(rule ?? "").trim();
  return clean ? capital(clean.replace(/[_-]+/g, " ")) : "";
}

function humanizeCheckRef(ref, scenes = []) {
  const clean = String(ref ?? "").trim();
  if (!clean) return "";
  const dot = clean.indexOf(".");
  const tail = dot > 0 ? clean.slice(dot + 1) : clean;
  for (const scene of scenes) {
    if (scene.id === clean) return scene.name || clean;
    const layer = (scene.layers ?? []).find((entry) => entry.id === clean || entry.id === tail);
    if (layer) return layer.name || layer.id;
  }
  return tail.replace(/[_-]+/g, " ");
}

function humanizeCheckText(text, scenes = []) {
  let clean = String(text ?? "");
  clean = clean.replace(/\bwith\s+(?:edit|notes|check|render|project|look)?\s*\{[^{}]*"?op"?\s*:\s*"?source"?[^{}]*\}/gi, "in the project brief");
  clean = clean.replace(/\bwith\s+(?:edit|notes|check|render|project|look)?\s*\{[^{}]*"?op"?\s*:[^{}]*\}/gi, "in the project");
  clean = clean.replace(/\b(?:run|call|use|send)?\s*(?:edit|notes|check|render|project|look)?\s*\{[^{}]*"?op"?\s*:[^{}]*\}/gi, "");
  clean = clean.replace(/\{[^{}]*"[a-z_]+"[^{}]*\}/gi, "");
  clean = clean.replace(/\bproject's\s+videoType\b/gi, "project type").replace(/\bvideoType\b/g, "project type");
  clean = clean.replace(/\bs(\d+)\b/g, (_match, num) => {
    const idx = Number(num) - 1;
    return scenes[idx]?.name || `Scene ${num}`;
  });
  clean = clean.replace(/\b([a-z]+_[a-z0-9_]+)\b/g, (_, id) => id.replace(/_/g, " "));
  clean = clean.replace(/\s+([.,;:])/g, "$1").replace(/\s{2,}/g, " ").trim();
  return clean;
}

function CheckList({ checks, scenes = [], onSeek, onAsk }) {
  const [asked, setAsked] = useState([]);
  const [open, setOpen] = useState([]);
  const toggle = (key) => setOpen((value) => (value.includes(key) ? value.filter((entry) => entry !== key) : [...value, key]));
  const data = checks.data;
  const rows = checks.error ? [{ severity: "error", what: "", message: checks.error, displayMessage: checks.error, fix: "", displayFix: "" }]
    : Array.isArray(data?.findings) ? data.findings.map((finding) => {
      const rawMessage = String(finding.message ?? "");
      const rawFix = `${fixWords(finding.fix)}${finding.auto && finding.fix ? " (auto)" : ""}`;
      return {
        severity: finding.severity === "error" ? "error" : "warn",
        rule: String(finding.rule ?? ""),
        displayRule: humanizeCheckRule(finding.rule),
        ref: String(finding.ref ?? ""),
        displayRef: humanizeCheckRef(finding.ref, scenes),
        at: atWords(finding.at),
        time: Number.isFinite(Number(finding.at)) && finding.at != null && finding.at !== "" ? Number(finding.at) : null,
        message: rawMessage,
        displayMessage: humanizeCheckText(rawMessage, scenes) || rawMessage,
        fix: rawFix,
        displayFix: humanizeCheckText(rawFix, scenes),
      };
    })
      : String(checks.text ?? "").split("\n").slice(1).filter((line) => /^[EW] /.test(line)).map((line) => {
        const [message, fix = ""] = line.slice(2).split(" fix: ");
        return { severity: line.startsWith("E ") ? "error" : "warn", message, displayMessage: humanizeCheckText(message, scenes) || message, fix, displayFix: humanizeCheckText(fix, scenes) };
      });
  const errors = data?.errors ?? rows.filter((row) => row.severity === "error").length;
  const warnings = data?.warnings ?? rows.filter((row) => row.severity === "warn").length;
  const waivedTop = topWaivers(data?.waivedFindings);
  return (
    <>
      {checks.error ? null : (
        <p className="check-summary">
          {data?.rev != null ? `Rev ${data.rev}: ` : ""}{errors} {errors === 1 ? "error" : "errors"}, {warnings} {warnings === 1 ? "warning" : "warnings"}{data?.waived ? `, ${data.waived} waived` : ""}
        </p>
      )}
      {waivedTop.length ? (
        <p className="note-meta waived-chips" aria-label="Waived findings">
          {waivedTop.map((item) => (
            <span key={item.rule} className="note-chip c-queued" title={item.reason ? `waived: ${item.reason}` : "waived"}>
              ×{item.count} {humanizeCheckRule(item.rule)}<span className="sr-only">{item.reason ? ` (${item.reason})` : ""}</span>
            </span>
          ))}
        </p>
      ) : null}
      <ul className="check-list" aria-label="Findings">
        {rows.map((row, index) => {
          const key = `${index} ${row.rule ?? ""} ${row.ref ?? ""}`;
          const isOpen = open.includes(key);
          const word = row.severity === "error" ? "error" : "warning";
          const displayWhat = [row.displayRule, row.displayRef].filter(Boolean).join(", ");
          return (
            <li key={key} className={isOpen ? "open" : undefined}>
              <button type="button" className="tb check-row" aria-expanded={isOpen} onClick={(event) => { const item = event.currentTarget.parentElement; toggle(key); if (!isOpen && row.time != null) onSeek?.(row.time); if (!isOpen) requestAnimationFrame(() => item.scrollIntoView({ block: "nearest" })); }}>
                <span className="check-at">{row.time != null ? clock(row.time) : ""}</span>
                <ControlIcon name={row.severity === "error" ? "x" : "warning"} className={`check-mark ${row.severity === "error" ? "err" : "warn"}`} />
                <span className="sr-only">{word}: </span>
                <span className="check-text">
                  <span className="check-line">{row.displayMessage}</span>
                  {displayWhat ? <span className="check-line check-what">{displayWhat}</span> : null}
                  {row.displayFix ? <span className="check-line check-fix"><span className="sr-only">fix: </span>{row.displayFix}</span> : null}
                </span>
              </button>
              {isOpen && onAsk && !checks.error ? (
                <button type="button" className="ui-btn check-ask" disabled={asked.includes(key)} onClick={() => { setAsked((value) => [...value, key]); onAsk(row); }}>
                  <ControlIcon name={asked.includes(key) ? "check" : "message"} />{asked.includes(key) ? "Asked" : "Ask to fix"}
                </button>
              ) : null}
            </li>
          );
        })}
      </ul>
      {rows.length === 0 && !checks.error ? <p className="faint check-none">Nothing found.</p> : null}
      {data?.more ? <p className="dim">+{data.more} more, not shown</p> : null}
      {(data?.notes ?? []).map((note, index) => <p key={index} className="check-note dim">{capital(humanizeCheckText(note, scenes) || note)}</p>)}
    </>
  );
}

function keepRowInView(box, row) {
  const outer = box.getBoundingClientRect();
  const inner = row.getBoundingClientRect();
  const bottom = outer.top + box.clientHeight;
  if (inner.top < outer.top) box.scrollTop -= outer.top - inner.top;
  else if (inner.bottom > bottom) box.scrollTop += Math.min(inner.bottom - bottom, inner.top - outer.top);
}

function NoteThumb({ data, note, scenes }) {
  const scene = scenes.find((entry) => entry.id === note?.sceneId) ?? scenes[0];
  if (note?.time == null || !scene || !data.projectId) return null;
  const dot = noteDot(note);
  const src = frameUrl({ projectId: data.projectId, sceneId: scene.id, time: note.time, width: 160, rev: data.record?.revision, low: true });
  return (
    <span className="note-thumb" aria-hidden="true">
      <img src={src} alt="" loading="lazy" draggable={false} />
      {dot ? <span className="note-dot" style={{ left: `${(dot.x / scene.width) * 100}%`, top: `${(dot.y / scene.height) * 100}%` }}>{noteNumber(note.id)}</span> : null}
    </span>
  );
}

function NoteFold({ id, count, word, open, onToggle, children }) {
  if (!count) return null;
  return (
    <div className={`note-fold-group f-${word}`}>
      <button type="button" className="tb note-fold-row" aria-expanded={open} aria-controls={id} onClick={onToggle}>
        <span className="note-caret" aria-hidden="true">{open ? "▾" : "▸"}</span> {count} {word}
      </button>
      {open ? <ul id={id} className="note-folded">{children}</ul> : null}
    </div>
  );
}

/** Material questions (notes needs) above the notes list. */
export function NeedRows({ needs, act }) {
  if (!needs?.length) return null;
  return (
    <ol className="note-cards need-rows" aria-label="Needs">
      {needs.map((need) => {
        const options = (need.options ?? []).map((option, index) => ({ ...option, label: optionLabel(option), n: index + 1 }))
          .sort((a, b) => Number(Boolean(b.recommended)) - Number(Boolean(a.recommended)));
        const answer = (value, words) => act({ action: "needs", id: need.id, answer: value }, words);
        return (
          <li key={need.id} className={`note-card need s-${need.status}`}>
            <div className="note-body">
              <p className="note-text"><span className="sr-only">{need.id}: </span>{need.ask}</p>
              {need.status === "open" ? (
                <p className="note-actions">
                  {options.map((option) => (
                    <button key={option.n} type="button" className={`tb ${option.recommended ? "note-yes" : "tb-box"}`} title={option.cost}
                      onClick={() => answer(`option ${option.n}`, `${need.id}: ${option.label}.`)}>
                      {option.recommended ? <><span aria-hidden="true">★ </span><span className="sr-only">recommended: </span></> : null}{option.label}
                    </button>
                  ))}
                  <button type="button" className="tb tb-box" onClick={() => answer("have", `${need.id}: you have it.`)}>I have it</button>
                  <button type="button" className="tb tb-box" onClick={() => answer("drop", `${need.id}: do without.`)}>do without</button>
                </p>
              ) : (
                <p className="note-meta"><span className="note-chip c-working">{need.status === "waiting" ? "you have it" : need.answer?.plan ?? options.find((option) => option.n === need.answer?.option)?.label ?? "planned"}</span></p>
              )}
            </div>
          </li>
        );
      })}
    </ol>
  );
}

function NoteThread({ data, notes, cursor, now, onNote }) {
  const agentName = theAgent(shownAgent(data, now)?.name);
  const scenes = data.record?.document?.scenes ?? [];
  const [shown, setShown] = useState({ always: false, done: false });
  const groups = noteGroups(notes, data.agent?.stopped ?? []);
  const rows = noteCursorRows(groups);
  const picked = cursor >= 0 ? rows[cursor]?.id : null;
  const act = (payload, words) => onNote?.(payload, words);
  const layerName = (id) => scenes.flatMap((scene) => scene.layers ?? []).find((layer) => layer.id === id)?.name ?? id;
  const lastReply = (note) => note.replies?.filter((reply) => reply.from === "agent").at(-1) ?? null;
  const toggle = (part) => setShown((value) => ({ ...value, [part]: !value[part] }));
  const needs = data.agent?.needs ?? [];
  if (!rows.length && !groups.always.length && !groups.done.length && !needs.length) return <p className="faint note-empty">No notes yet.</p>;
  return (
    <div className="note-view">
      <NeedRows needs={needs} act={act} />
      {rows.length ? (
        <ol className="note-cards" aria-label="Notes">
          {groups.stopped.map((item) => {
            const note = notes.find((entry) => entry.id === item.noteId);
            const names = (item.layers ?? []).map(layerName).join(", ") || "it";
            const who = item.agent ? theAgent(item.agent) : agentName;
            return (
              <li key={item.id} className={`note-card stopped${picked === item.id ? " selected" : ""}`}>
                <NoteThumb data={data} note={note} scenes={scenes} />
                <div className="note-body">
                  <p className="note-text">{who} tried to {item.summary || `delete ${names}`}</p>
                  <p className="note-meta">
                    {note ? <span className="note-why">always: {note.text}</span> : null}
                    <span className="note-chip c-stopped"><span aria-hidden="true">■</span>stopped</span>
                  </p>
                  <p className="note-actions">
                    <button type="button" className="tb note-yes" onClick={() => act({ action: "stopped", id: item.id, answer: "keep" }, `Kept ${names}.`)}>Keep it</button>
                    <button type="button" className="tb tb-box" onClick={() => act({ action: "stopped", id: item.id, answer: "let" }, `${who} may remove ${names}.`)}>Let {who}</button>
                  </p>
                </div>
              </li>
            );
          })}
          {groups.open.map((note) => {
            const status = noteStatus(note);
            const reply = status.kind === "fixed" ? lastReply(note) : null;
            return (
              <li key={note.id} className={`note-card s-${status.kind}${picked === note.id ? " selected" : ""}`}>
                <NoteThumb data={data} note={note} scenes={scenes} />
                <div className="note-body">
                  <p className="note-text"><span className="sr-only">{note.id}: </span>{note.text}</p>
                  <p className="note-meta">
                    <span>{note.time != null ? minutes(note.time) : "whole video"}</span>
                    {note.urgent ? <span className="note-urgent">urgent</span> : null}
                    <span className={`note-chip c-${status.kind}`}><span aria-hidden="true">{status.mark}</span>{status.words}</span>
                    <button type="button" role="switch" aria-checked={Boolean(note.always)} className={`tb note-always${note.always ? " on" : ""}`}
                      aria-label={`${note.id} always`} onClick={() => act({ action: "always", id: note.id, on: !note.always }, `${note.id} always ${note.always ? "off" : "on"}.`)}>always</button>
                  </p>
                  {reply ? <p className="note-reply" title={reply.text}><span className="note-reply-who">{agentName}</span> {reply.text}</p> : null}
                  {status.kind === "fixed" ? (
                    <p className="note-actions">
                      <button type="button" className="tb note-yes" aria-keyshortcuts={picked === note.id ? "Enter" : undefined} onClick={() => act({ action: "resolve", id: note.id }, `${note.id} done.`)}>✓ Looks good</button>
                      <button type="button" className="tb tb-box" onClick={() => act({ action: "reopen", id: note.id }, `${note.id} sent back to ${agentName}.`)}>Not yet</button>
                    </p>
                  ) : (
                    <p className="note-actions">
                      <button type="button" className="tb tb-box" aria-label={`${note.id} done`} onClick={() => act({ action: "resolve", id: note.id }, `${note.id} done.`)}>✓ done</button>
                    </p>
                  )}
                </div>
              </li>
            );
          })}
        </ol>
      ) : null}
      <NoteFold id="notes-always" count={groups.always.length} word="always" open={shown.always} onToggle={() => toggle("always")}>
        {groups.always.map((note) => (
          <li key={note.id} className="note-line">
            <span className="note-line-text">{note.text}</span>
            <button type="button" role="switch" aria-checked={Boolean(note.always)} aria-label={`${note.id} always`} className={`note-switch${note.always ? " on" : ""}`}
              onClick={() => act({ action: "always", id: note.id, on: !note.always }, `${note.id} always ${note.always ? "off" : "on"}.`)}><span aria-hidden="true" /></button>
          </li>
        ))}
      </NoteFold>
      <NoteFold id="notes-done" count={groups.done.length} word="done" open={shown.done} onToggle={() => toggle("done")}>
        {groups.done.map((note) => {
          const reply = lastReply(note);
          return (
            <li key={note.id} className="note-line done">
              <span className="note-check" aria-hidden="true">✓</span>
              <span className="note-line-text">{note.text}{reply ? <> <span aria-hidden="true">→</span><span className="sr-only">, {agentName}:</span> {reply.text}</> : null}</span>
            </li>
          );
        })}
      </NoteFold>
    </div>
  );
}

export const LogPane = memo(function LogPane({
  data, tab, onTab, cursor, expanded, onToggle, onTurn, onReview, filter, onFilter, filterOpen,
  checks, onCompose, composer, onForwardComment, onNote, onSeek, still, now, bare = false, ...pane
}) {
  const turns = useMemo(() => turnRows(data, now), [data, now]);
  const shown = filter ? turns.filter((row) => `${row.id} ${row.summary} ${row.calls.map((call) => `${call.verb} ${callSummary(call)} ${call.summary}`).join(" ")}`.toLowerCase().includes(filter.toLowerCase())) : turns;
  const firstTurns = useRef(null);
  if (firstTurns.current === null) firstTurns.current = new Set(turns.map((row) => row.id));
  const notes = noteRows(data);
  const comments = commentRows(data);
  const logRef = useRef(null);
  const follow = useRef(true);
  const shownPick = useRef(null);
  const atEnd = (box) => box.scrollTop + box.clientHeight >= box.scrollHeight - 2;
  const pick = `${cursor >= 0 ? turns[cursor]?.id ?? "" : ""} ${filter ?? ""}`;
  useLayoutEffect(() => { if (tab === "log") follow.current = true; }, [tab]);
  useLayoutEffect(() => {
    const box = logRef.current;
    if (!box) { shownPick.current = null; return; }
    if (follow.current) box.scrollTop = box.scrollHeight;
    if (shownPick.current !== pick) {
      shownPick.current = pick;
      const row = box.querySelector(".log-row.selected");
      if (row) keepRowInView(box, row);
    }
    follow.current = atEnd(box);
  }, [tab, turns.length, shown.length, pick]);
  useEffect(() => {
    const box = logRef.current;
    if (!box) return undefined;
    const observer = new ResizeObserver(() => { if (follow.current) box.scrollTop = box.scrollHeight; });
    observer.observe(box);
    return () => observer.disconnect();
  }, [tab]);

  const panel = (
    <>
      {tab === "log" ? (
        <div role="tabpanel" id="panel-log" aria-labelledby="tab-log" ref={logRef} onScroll={(event) => { follow.current = atEnd(event.currentTarget); }}>
          {filterOpen || filter ? <p className="filter-line"><label htmlFor="log-filter">/</label><input id="log-filter" value={filter} onChange={(event) => onFilter(event.target.value)} placeholder="filter the log" autoComplete="off" /></p> : null}
          <ol role="log" aria-label="Agent turns" aria-live="polite">
            {shown.length === 0 ? <li className="faint">{filter ? "nothing matches" : "no agent calls yet"}</li> : shown.map((row) => {
              const index = turns.indexOf(row);
              const open = expanded.includes(row.id);
              return (
                <li key={row.id} className={firstTurns.current.has(row.id) ? undefined : "log-new"}>
                  <button type="button" className={`tb log-row${cursor === index ? " selected" : ""}`} aria-expanded={open} onClick={() => { onToggle(row.id); onTurn(row.id); }}>
                    <span className="agent">{row.id}</span>
                    {row.symbol === "spinner" ? <Spinner still={still} /> : <Mark kind={LOG_MARKS[row.symbol]?.kind ?? "done"} className={LOG_MARKS[row.symbol]?.className ?? "s-done"} />}
                    <span className="sr-only">{row.symbol === "spinner" ? "working" : LOG_MARKS[row.symbol]?.word ?? "done"}</span>
                    <span className="grow">{row.summary}{row.ops ? ` +${row.ops} ops` : ""}</span>
                    <span className="dim tokens">{row.tokens}</span>
                  </button>
                  {open ? <ul>{row.calls.map((call, callIndex) => (
                    <li key={callIndex} className="log-call">
                      <span className="faint">{call.at ? timeOfDay(call.at) : ""}</span>
                      <span className={`cell ${call.isError ? "s-failed" : call.held ? "warn" : call.approval ? "s-needs-you" : ""}`} aria-hidden="true">{call.isError ? "✕" : call.held ? "‖" : call.approval ? "◉" : "▸"}</span>
                      {call.isError || call.held || call.approval ? <span className="sr-only">{call.isError ? "failed" : call.held ? "held" : "needs approval"}</span> : null}
                      <AgentName agent={callAgent(call)} className="log-agent" />
                      <span className="grow" title={call.summary}>{callLine(call)}</span>
                      <span className="faint">{tokens((call.tokens ?? 0) + (call.inTokens ?? 0))}</span>
                    </li>
                  ))}{row.revs ? <li className="dim">receipt rev {row.revs[0]}→{row.revs[1]}</li> : null}
                    <li><button type="button" className="tb" onClick={() => onReview(row.id)}>review {row.id}: before and after</button></li></ul> : null}
                </li>
              );
            })}
          </ol>
        </div>
      ) : tab === "checks" ? (
        <div role="tabpanel" id="panel-checks" aria-labelledby="tab-checks">
          {!checks ? <p className="faint">Checking</p> : <CheckList checks={checks} scenes={data.record?.document?.scenes ?? []} onSeek={onSeek} onAsk={(row) => onNote?.({ action: "add", text: `Fix this check finding: ${row.message}${row.rule ? ` (${[row.rule, row.ref].filter(Boolean).join(" ")})` : ""}`, ...(row.time != null ? { t: row.time } : {}) }, "Asked. The agent gets it with its next call.")} />}
        </div>
      ) : (
        <div role="tabpanel" id="panel-notes" aria-labelledby="tab-notes">
          {composer}
          {composer || !onCompose || bare ? null : <p><button type="button" className="tb tb-box" onClick={onCompose}>[<span className="key">c</span>] new note at {clock(pane.time ?? 0)}</button></p>}
          <NoteThread data={data} notes={notes} cursor={cursor} now={now} onNote={onNote} />
          {comments.length ? <p className="section-label" id="share-comments-title">comments from share links ({comments.length})</p> : null}
          {comments.length ? <ul aria-labelledby="share-comments-title" className="share-comments">{comments.map(({ comment, replies, scene }) => (
            <li key={comment.id} className="note-item">
              <p className="row">
                <span className="key">{comment.author || "Guest"}</span>
                <span className={comment.resolved ? "s-done" : "dim"}><span aria-hidden="true">{comment.resolved ? "●" : "○"}</span> {comment.resolved ? "resolved" : "open"}</span>
                {scene ? <span className="dim">{cut(scene, 24)}</span> : null}
                {comment.time != null ? <span className="dim">@{clock(comment.time)}</span> : null}
                <span className="faint">{ago(comment.createdAt, now)} ago</span>
              </p>
              <p>{comment.text}</p>
              {replies.map((reply) => <p key={reply.id} className="dim">{reply.author || "Guest"}: {reply.text}</p>)}
              {onForwardComment ? <p><button type="button" className="tb" onClick={() => onForwardComment({ comment, replies, scene })} aria-label={`Send ${comment.author || "Guest"}'s comment to the agent as a note`}>send to agent</button></p> : null}
            </li>
          ))}</ul> : null}
        </div>
      )}
    </>
  );
  if (bare) return <div className="p-log view-panel">{panel}</div>;
  return (
    <Pane {...pane} number={4} className="p-log" labelId="pane-4-title"
      name={<>{["log", "checks", "notes"].map((name, index) => <React.Fragment key={name}>{index ? " / " : ""}<span className={tab === name ? "on" : undefined}>{name}</span></React.Fragment>)}</>}>
      <div className="tabs" role="tablist" aria-label="Log, checks and notes">
        {["log", "checks", "notes"].map((name) => (
          <button key={name} type="button" role="tab" id={`tab-${name}`} aria-controls={`panel-${name}`} aria-selected={tab === name} className="tb" onClick={() => onTab(name)}>{name}{name === "notes" && notesForYou(notes, data.agent?.stopped) ? " ○" : ""}</button>
        ))}
      </div>
      {panel}
    </Pane>
  );
});
