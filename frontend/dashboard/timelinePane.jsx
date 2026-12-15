// [3] The timeline pane: ruler, story row, shots/voice/audio/agent lanes, layer tracks,
// playhead, range pointing, zoom controls, and hover details card.
import React, { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Tooltip } from "./tooltip.jsx";
import { clock, cut } from "./format.js";
import { dragPoint, pointingLine, pointRange, rangeText, rulerGrab, rulerSeconds, slidePoint, stepPoint, timelineRows } from "./state.js";
import { TimelinePresence } from "./presence.jsx";
import { buildingIds, serverNow } from "./presence.js";
import { HoverCard, NewButton, NewMarks, StoryRow, useTimelineChanges } from "./timeline.jsx";
import { LANE_PX, TimelineLanes, useLanes } from "./lanes.jsx";
import { needRange, rulerCues, rulerTicks } from "./lanes.js";
import { readyRuns } from "./previewPick.js";
import { minutes } from "./agentView.js";
import { addedLayers, hoverLines, newMarks, onScreenRanges, scrollToShow, storyParts } from "./timeline.js";
import { Icon, Menu, Pane, useShownTime } from "./panes.jsx";

const TIMELINE_ZOOMS = [1, 2, 4, 8, 16, 32];
const RULER_PX = 30;
const STORY_PX = 18;
const LAYERS_HEAD_PX = 16;
const STRIP_RULER_PX = 16;

function Playhead({ timeStore, playing, time, duration, marker }) {
  const shown = useShownTime(timeStore, playing, time);
  return (
    <span className="playhead" style={{ left: `${Math.min(100, Math.max(0, (shown / duration) * 100))}%` }}>
      {marker ? <span className="playhead-marker" /> : null}
      {marker ? <span className="playhead-time" aria-hidden="true" style={{ "--at": Math.min(1, Math.max(0, shown / duration)) }}>{duration < 60 ? `${(Math.floor(shown * 10) / 10).toFixed(1)}s` : minutes(shown)}</span> : null}
    </span>
  );
}

function centerPlayhead(element, atPx, visible, force = false) {
  if (!element || !visible) return;
  if (force || atPx < element.scrollLeft || atPx > element.scrollLeft + visible) {
    element.scrollLeft = Math.max(0, atPx - visible / 2);
  }
}

function layerValues(layer) {
  const fields = ["type", "x", "y", "width", "height", "rotation", "scale", "opacity", "fill", "color", "text", "fontFamily", "fontSize", "role"];
  const parts = fields.filter((key) => layer[key] !== undefined && layer[key] !== null && layer[key] !== "")
    .map((key) => `${key} ${typeof layer[key] === "number" ? Math.round(layer[key] * 100) / 100 : cut(typeof layer[key] === "object" ? JSON.stringify(layer[key]) : layer[key], 40)}`);
  return `${layer.name || layer.id}: ${[...parts, `${(layer.animations ?? []).length} anims`].join(", ")}`;
}

/**
 * The timeline: ruler, story row, lanes (shots, voice, sounds, agents), and one row per layer.
 * In `strip` mode, folds down to the compact shot strip under the stage.
 */
export const TimelinePane = memo(function TimelinePane({
  data, scene, time, cursor, selectedLayer, onSeek, onSelectLayer, onTurn, viewTurn,
  playing, timeStore, point = null, onPoint, onNoteRange, still, now, needAgent, previewList = null,
  rev = null, strip = false, follow = false, ...pane
}) {
  const rows = timelineRows(scene);
  const duration = Math.max(0.01, Number(scene?.duration) || 0.01);
  const scrollRef = useRef(null);
  const labelRef = useRef(null);
  const zoomOutRef = useRef(null);
  const zoomInRef = useRef(null);
  const clicked = useRef(false);
  const [room, setRoom] = useState({ width: 0, label: 0, end: 0 });
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
    const element = scrollRef.current;
    if (!element) return undefined;
    const measure = () => {
      const width = element.clientWidth;
      if (width === 0) return;
      const label = labelRef.current?.offsetWidth ?? 0;
      const end = labelRef.current?.parentElement ? parseFloat(getComputedStyle(labelRef.current.parentElement).paddingRight) || 0 : 0;
      setRoom((old) => (old.width === width && old.label === label && old.end === end ? old : { width, label, end }));
    };
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    measure();
    return () => observer.disconnect();
  }, [Boolean(scene), strip]);

  const visible = Math.max(0, room.width - room.label - room.end);
  const trackWidth = visible * zoom;
  const prevZoom = useRef(zoom);
  const prevVisible = useRef(visible);

  // Keep the playhead centered after zoom changes, and scrolled into view on resize/seek while zoomed.
  useLayoutEffect(() => {
    const zoomChanged = prevZoom.current !== zoom;
    const visibleChanged = prevVisible.current !== visible;
    prevZoom.current = zoom;
    prevVisible.current = visible;
    const element = scrollRef.current;
    if (!element || !visible) return;
    if (zoomChanged) {
      const from = playing && timeStore ? timeStore.get() : time;
      centerPlayhead(element, (from / duration) * trackWidth, visible, true);
      return;
    }
    if (zoom === 1) return;
    if (visibleChanged) {
      const from = playing && timeStore ? timeStore.get() : time;
      centerPlayhead(element, (from / duration) * trackWidth, visible, false);
      return;
    }
    if (clicked.current) { clicked.current = false; return; }
    centerPlayhead(element, (time / duration) * trackWidth, visible, false);
  }, [zoom, visible, time, scene?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const percent = (seconds) => `${Math.min(100, Math.max(0, (seconds / duration) * 100))}%`;
  const seek = (event) => {
    const rect = event.currentTarget.getBoundingClientRect();
    clicked.current = true;
    requestAnimationFrame(() => { clicked.current = false; });
    onSeek(Math.max(0, Math.min(duration, ((event.clientX - rect.left) / rect.width) * duration)));
  };

  // A press on the ruler: on the playhead a drag scrubs, inside the pointed range a drag slides
  // it, anywhere else a drag of >= 4 px points at a new range. Shorter presses seek.
  const press = useRef(null);
  const dragged = useRef(false);
  const [draft, setDraft] = useState(null);
  const [hold, setHold] = useState(null);
  const pressAt = (event) => {
    const start = press.current;
    const rect = event.currentTarget.getBoundingClientRect();
    if (start.grab === "range") return slidePoint(start.point, start.x, event.clientX, rect.width, duration) ?? (dragged.current ? start.point : null);
    if (!dragged.current) return dragPoint(start.x, event.clientX, rect.left, rect.width, duration);
    return { anchor: rulerSeconds(start.x, rect.left, rect.width, duration), end: rulerSeconds(event.clientX, rect.left, rect.width, duration) };
  };
  // Scrubbing: the playhead follows the pointer inside the part of the track on screen; past an
  // edge of a zoomed timeline the track scrolls under it.
  const scrubTo = (event) => {
    const element = scrollRef.current;
    if (!element) return;
    const view = element.getBoundingClientRect();
    const low = view.left + room.label;
    const high = view.right - room.end;
    const past = event.clientX < low ? event.clientX - low : event.clientX > high ? event.clientX - high : 0;
    if (zoom > 1 && past) element.scrollLeft += Math.max(-24, Math.min(24, past));
    const rect = event.currentTarget.getBoundingClientRect();
    const next = rulerSeconds(Math.max(low, Math.min(high, event.clientX)), rect.left, rect.width, duration);
    clicked.current = true;
    if (next !== press.current.at) { press.current.at = next; onSeek(next); }
  };
  const letGo = () => { press.current = null; dragged.current = false; setDraft(null); setHold(null); };
  const rulerPointer = {
    onPointerDown: (event) => {
      dragged.current = false;
      if (event.button !== 0) return;
      const rect = event.currentTarget.getBoundingClientRect();
      const from = playing && timeStore ? timeStore.get() : time;
      const grab = event.target.closest?.(".playhead") ? "playhead" : rulerGrab(event.clientX, { left: rect.left, width: rect.width, duration, time: from, point });
      press.current = { x: event.clientX, id: event.pointerId, grab, point, at: null };
      if (grab !== "playhead") return;
      dragged.current = true;
      setHold("playhead");
      try { event.currentTarget.setPointerCapture(event.pointerId); } catch { /* scrubbing still works inside the ruler */ }
    },
    onPointerMove: (event) => {
      if (press.current?.id !== event.pointerId) return;
      if (!(event.buttons & 1)) { letGo(); return; }
      if (press.current.grab === "playhead") { scrubTo(event); return; }
      const next = pressAt(event);
      if (!next) return;
      if (!dragged.current) {
        dragged.current = true;
        if (press.current.grab === "range") setHold("range");
        try { event.currentTarget.setPointerCapture(event.pointerId); } catch { /* drag still works inside ruler */ }
      }
      setDraft(next);
    },
    onPointerUp: (event) => {
      if (press.current?.id !== event.pointerId) return;
      const scrubbed = press.current.grab === "playhead";
      const next = dragged.current && !scrubbed ? pressAt(event) : null;
      press.current = null;
      setDraft(null);
      setHold(null);
      if (scrubbed) requestAnimationFrame(() => { clicked.current = false; });
      if (!next) return;
      onPoint?.(pointRange(next) ? next : null);
    },
    onPointerCancel: letGo,
  };

  const shownPoint = draft ?? point;
  const range = pointRange(shownPoint);
  const rangeStyle = range ? { left: percent(range[0]), width: `calc(${percent(range[1])} - ${percent(range[0])})` } : null;
  const building = buildingIds(data.live, scene?.id, serverNow(data.live, now));
  const line = pointingLine(data.pointing);
  const cues = rulerCues(data.record?.document?.cues, { duration, width: trackWidth || 800 });
  const layer = selectedLayer ? scene?.layers.find((entry) => entry.id === selectedLayer) : null;
  const pages = Math.min(12, Math.max(1, Math.floor(duration)));
  const ruler = rulerTicks(duration, trackWidth || 800);
  const zoomName = (value) => (value === 1 ? "fit" : `${value}×`);
  const changes = useTimelineChanges({ data, scene, still });
  const layers = useMemo(() => new Map((scene?.layers ?? []).map((entry) => [entry.id, { layer: entry, ranges: onScreenRanges(entry, duration) }])), [scene, duration]);
  const layerOf = (id) => layers.get(id)?.layer;
  const rangesOf = (id) => layers.get(id)?.ranges ?? [];
  const spanOf = (id) => { const ranges = rangesOf(id); return ranges.length ? [ranges[0][0], ranges.at(-1)[1]] : null; };
  const startOf = (id) => spanOf(id)?.[0] ?? null;
  const markGap = (8 / Math.max(1, trackWidth || 800)) * duration;
  const marks = newMarks([...changes.newIds].map(startOf), markGap);
  const leavingMarks = changes.leaving ? newMarks([...changes.leaving].map(startOf), markGap) : [];
  const newCount = [...changes.newIds].filter((id) => layerOf(id)).length;
  const parts = scene ? storyParts(data.record?.document, scene.id, duration) : [];
  const [hover, setHover] = useState(null);
  const hoverLayer = hover ? layerOf(hover.id) : null;
  const card = hoverLayer ? hoverLines({
    name: hoverLayer.name || hoverLayer.id,
    span: spanOf(hover.id),
    duration,
    change: changes.last[hover.id] ?? null,
    isNew: changes.newIds.has(hover.id),
    now: serverNow(data.live, now),
  }) : null;
  const hoverTrack = (id) => ({
    onPointerMove: (event) => {
      const rect = event.currentTarget.getBoundingClientRect();
      if (hover?.id !== id || Math.abs(hover.x - event.clientX) > 2) setHover({ id, x: event.clientX, y: rect.top });
    },
    onPointerLeave: () => setHover(null),
  });
  const focusRow = (id) => (event) => {
    const track = event.currentTarget.nextElementSibling?.getBoundingClientRect();
    if (!track) return;
    const start = startOf(id) ?? 0;
    setHover({ id, x: track.left + (start / duration) * track.width, y: track.top });
  };
  const step = (direction) => {
    const next = TIMELINE_ZOOMS[Math.max(0, Math.min(TIMELINE_ZOOMS.length - 1, TIMELINE_ZOOMS.indexOf(zoom) + direction))];
    const last = direction > 0 ? TIMELINE_ZOOMS.at(-1) : TIMELINE_ZOOMS[0];
    const [own, other] = direction > 0 ? [zoomInRef, zoomOutRef] : [zoomOutRef, zoomInRef];
    if (next === last && window.document.activeElement === own.current) other.current?.focus();
    setZoom(next);
  };
  const lanes = useLanes({ data, scene, duration, entries: changes.entries ?? [], spanOf, strip });
  const rulerPx = strip ? STRIP_RULER_PX : RULER_PX;

  const seenRows = useRef({ sceneId: null, ids: null });
  const rowKey = rows.map((row) => row.id).join("\n");
  useLayoutEffect(() => {
    const ids = rows.map((row) => row.id);
    const before = seenRows.current.sceneId === (scene?.id ?? null) ? seenRows.current.ids : null;
    seenRows.current = { sceneId: scene?.id ?? null, ids: new Set(ids) };
    const element = scrollRef.current;
    const added = addedLayers(before, ids);
    if (!follow || strip || !added.length || !element) return;
    const buttons = added.map((id) => element.querySelector(`[data-layer="${CSS.escape(id)}"]`)).filter(Boolean);
    if (!buttons.length) return;
    const head = rulerPx + [...element.querySelectorAll(".track.lane-audio.pinned, .track.lane-agent.pinned")].reduce((sum, pinned) => sum + pinned.offsetHeight, 0);
    const last = buttons.at(-1);
    const to = scrollToShow({ top: buttons[0].offsetTop, bottom: last.offsetTop + last.offsetHeight, scrollTop: element.scrollTop, height: element.clientHeight, head });
    if (to !== null) element.scrollTo({ top: to, behavior: still ? "auto" : "smooth" });
  }, [scene?.id, rowKey]); // eslint-disable-line react-hooks/exhaustive-deps

  const story = parts.length > 0 && !strip;
  const headRows = [rulerPx, ...(story ? [STORY_PX] : []), ...lanes.rows.map((row) => row.height), ...(strip ? [] : [LAYERS_HEAD_PX])];
  const headPx = headRows.reduce((sum, value) => sum + value, 0);
  const need = needAgent !== undefined && scene ? needRange(lanes.agents, needAgent, duration) : null;
  const facts = scene ? (<>
    {need ? <span className="tl-need-words">{need.text}</span> : <NewButton count={newCount} onSeen={changes.markSeen} />}
    <span className="zoom-group" role="group" aria-label="Timeline zoom">
      <Tooltip label="Zoom timeline out" side="top">
        <button type="button" ref={zoomOutRef} className="tb zoom-step" onClick={() => step(-1)} disabled={zoom === TIMELINE_ZOOMS[0]} aria-label="Zoom the timeline out"><Icon name="minus" /></button>
      </Tooltip>
      <Tooltip label="Zoom timeline in" side="top">
        <button type="button" ref={zoomInRef} className="tb zoom-step" onClick={() => step(1)} disabled={zoom === TIMELINE_ZOOMS.at(-1)} aria-label="Zoom the timeline in"><Icon name="plus" /></button>
      </Tooltip>
      <Menu id="timeline-zoom" label={zoomName(zoom)} ariaLabel={`Timeline zoom: ${zoomName(zoom)}`} listLabel="Timeline zoom" title="Timeline zoom (Fit shows the whole scene)"
        value={zoom} options={TIMELINE_ZOOMS.map((value) => ({ value, label: zoomName(value) }))} onPick={setZoom} className="zoom-menu" />
    </span>
  </>) : null;
  return (
    <Pane {...pane} number={3} name="timeline" className={`p-timeline${strip ? " strip" : ""}${!scene ? " is-empty" : ""}`} labelId="pane-3-title" facts={facts}>
      {!scene ? <p className="tl-none"><span className="sr-only">No video yet.</span></p> : (
        <div className={`tl-scroll${zoom > 1 ? " wide" : ""}${story ? " has-story" : ""}`} ref={scrollRef} style={{ "--tl-head": `${headPx}px` }}>
          <div className="tl-content" style={{ ...(zoom > 1 && trackWidth ? { "--tl-track": `${trackWidth}px` } : {}), gridTemplateRows: headRows.map((value) => `${value}px`).join(" ") }}>
            <span className="tl-label tl-corner" ref={labelRef} aria-hidden="true" />
            <div className={`track ruler${hold ? ` holds-${hold}` : ""}`} {...rulerPointer} onClick={(event) => { if (dragged.current) { dragged.current = false; return; } seek(event); }}
              role="slider" tabIndex={0} aria-label="Playhead" aria-keyshortcuts="Shift+ArrowRight Shift+ArrowLeft" aria-describedby={line ? "pointing-line" : undefined} aria-valuemin={0} aria-valuemax={duration} aria-valuenow={Math.round(time * 100) / 100}
              aria-valuetext={`${clock(time)} of ${clock(duration)}${playing ? ", playing" : ""}${range ? `, pointing ${rangeText(range)}` : ""}`}
              onKeyDown={(event) => {
                if (event.key === "Escape" && draft) {
                  event.preventDefault(); event.stopPropagation();
                  press.current = null; dragged.current = true; setDraft(null); setHold(null);
                  return;
                }
                const from = playing && timeStore ? timeStore.get() : time;
                if (event.shiftKey && (event.key === "ArrowRight" || event.key === "ArrowLeft")) {
                  event.preventDefault(); event.stopPropagation();
                  const next = stepPoint(point, { time: from, duration, step: event.key === "ArrowRight" ? 0.1 : -0.1 });
                  onPoint?.(pointRange(next) ? next : null);
                  return;
                }
                if (event.key === "ArrowRight") { event.preventDefault(); event.stopPropagation(); onSeek(Math.min(duration, from + 0.1)); }
                if (event.key === "ArrowLeft") { event.preventDefault(); event.stopPropagation(); onSeek(Math.max(0, from - 0.1)); }
                const page = { PageUp: duration / pages, PageDown: -duration / pages }[event.key];
                if (page !== undefined) { event.preventDefault(); event.stopPropagation(); onSeek(Math.max(0, Math.min(duration, from + page))); }
                if (event.key === "Home" || event.key === "End") { event.preventDefault(); event.stopPropagation(); onSeek(event.key === "Home" ? 0 : duration); }
              }}>
              {ruler.ticks.map(({ at, label, major }, index) => (
                <span key={index} className={`tick${major ? " major" : ""}${at <= 0 ? " start" : at >= duration - 1e-6 ? " end" : ""}`} style={{ left: percent(at) }} aria-hidden="true">{label ? <span className="tick-label">{label}</span> : null}</span>
              ))}
              {cues.map((cue, index) => <span key={`c${index}`} className="cue" style={{ left: percent(cue.time) }} title={`${cue.name} ${clock(cue.time)}`}>╵</span>)}
              <NewMarks marks={marks} percent={percent} still={still} />
              <NewMarks marks={leavingMarks} leaving percent={percent} still={still} />
              {rangeStyle ? <span className="tl-range" style={rangeStyle} aria-hidden="true" title="Drag to move this range" /> : null}
              {readyRuns(previewList, { projectId: data.projectId, sceneId: scene.id, rev }).map(([start, end]) => (
                <span key={start} className="tl-cached" style={{ left: percent(start), width: `calc(${percent(end)} - ${percent(start)})` }} aria-hidden="true" />
              ))}
              <Playhead timeStore={timeStore} playing={playing} time={time} duration={duration} marker />
            </div>
            {story ? <StoryRow parts={parts} percent={percent} timeStore={timeStore} playing={playing} time={time} duration={duration} /> : null}
            <TimelineLanes model={lanes} data={data} scene={scene} percent={percent} trackWidth={trackWidth || 800} tileBaseWidth={(room.width || 800) * zoom} onSeek={onSeek} onTurn={onTurn}
              viewTurn={viewTurn} last={changes.last} still={still} now={now} pinTop={rulerPx} />
            {strip ? null : <>
              <span className="tl-label layers-head" aria-hidden="true"><span>layers</span><span className="tl-layers-count">{rows.length}</span></span>
              <span className="track layers-head" aria-hidden="true" />
            </>}
            {(strip ? [] : rows).map((row, index) => (
              <React.Fragment key={row.id}>
                <button type="button" data-layer={row.id} className={`tb tl-label row-button${selectedLayer === row.id ? " selected" : ""}${cursor === index ? " on" : ""}`} style={row.depth ? { paddingLeft: `calc(var(--tl-pad) + ${row.depth}ch)` } : undefined}
                  aria-pressed={selectedLayer === row.id} onClick={() => onSelectLayer(selectedLayer === row.id ? null : row.id)}
                  onFocus={focusRow(row.id)} onBlur={() => setHover(null)}
                  aria-describedby={[selectedLayer === row.id && line ? "pointing-line" : null, building.has(row.id) ? "building-note" : null, hover?.id === row.id ? "tl-card" : null].filter(Boolean).join(" ") || undefined}>
                  <span className={`tl-name${row.visible ? "" : " faint"}`}>{row.name}</span>
                </button>
                <div className={`track${building.has(row.id) ? " is-building" : ""}${changes.newIds.has(row.id) ? " is-new" : ""}`} onClick={seek} aria-hidden="true" {...hoverTrack(row.id)}>
                  {rangesOf(row.id).map(([start, end], spanIndex) => (
                    <span key={`w${spanIndex}`} className="bar idle" style={{ left: percent(start), width: `calc(${percent(end)} - ${percent(start)})` }} />
                  ))}
                  {row.spans.filter(([start, end]) => end > start).map(([start, end], spanIndex) => (
                    <span key={spanIndex} className="bar" style={{ left: percent(start), width: `calc(${percent(end)} - ${percent(start)})` }} />
                  ))}
                </div>
              </React.Fragment>
            ))}
            <div className="tl-lines" aria-hidden="true" style={{ top: rulerPx }}>
              {rangeStyle ? <span className="tl-range" style={rangeStyle} /> : null}
              {need ? <span className="tl-need" style={{ left: percent(need.start), width: `calc(${percent(need.end)} - ${percent(need.start)})`, top: (story ? STORY_PX : 0), height: lanes.rows[0]?.height ?? LANE_PX.shots }} /> : null}
              <Playhead timeStore={timeStore} playing={playing} time={time} duration={duration} />
              <TimelinePresence live={data.live} sceneId={scene.id} duration={duration} trackWidth={trackWidth} still={still} hold={Boolean(data.hold?.on)} />
            </div>
          </div>
        </div>
      )}
      {layer || line || range ? (
        <div className="tl-foot">
          {layer ? <p className="layer-values" aria-live="polite">{layerValues(layer)}</p> : null}
          {line ? <p className="pointing-line" id="pointing-line">{line}</p> : null}
          {range && !draft && onNoteRange ? (
            <span className="tl-range-tools">
              <button type="button" className="tb tb-box" onClick={() => onNoteRange(range)} aria-label={`Comment on ${rangeText(range)}`}><Icon name="note" /> Comment</button>
              <button type="button" className="tb tb-box" onClick={() => onPoint?.(null)} aria-label={`Let go of ${rangeText(range)}`}>Let go</button>
            </span>
          ) : null}
        </div>
      ) : null}
      {building.size ? <span id="building-note" hidden>building: an agent changed it this turn and has not looked at it since</span> : null}
      {card ? <HoverCard id="tl-card" lines={card} place={hover} still={still} /> : null}
    </Pane>
  );
});
