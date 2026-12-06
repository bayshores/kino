// The F1 timeline's lanes between the story row and the layers (TimelinePane in panes.jsx draws
// the pane, the ruler and the layer rows): shots, voice, a few other sounds, music, and a lane per
// agent. Each lane is a label cell and a track cell in the timeline's grid. The agents' lanes are
// pinned: when the layers scroll they stay in view (under the ruler, or at the bottom of the
// pane when the lanes above them are taller than the pane). The facts are plain
// functions in lanes.js; the data comes from GET /dashboard/lanes (shots and spoken sentences),
// the export renderer's frames (thumbnails, cached by the server and, by what they show, the browser)
// and the media's peaks (waveforms).
import React, { memo, useEffect, useMemo, useRef, useState } from "react";
import { frameKeys, frameUrl, mediaPeaks, sceneLanes } from "./api.js";
import { useDocumentHidden } from "./useDocumentHidden.js";
import { serverNow } from "./presence.js";
import { nowBlock, renderAgent, runningRender } from "./topbar.js";
import { useRenderFill } from "./renderFill.js";
import { agentLanes, beatLines, captionBlocks, knownAgents, mediaId, mixBars, shotTiles, soundRows, spaced, tileFootage } from "./lanes.js";
import { spanText } from "./timeline.js";
import { HoverCard } from "./timeline.jsx";
import { thumbnails } from "./thumbnails.js";
import { noteNumber } from "./noteSpot.js";
import { displayAgentName } from "./agentLabels.js";

// The lanes' heights in px (the grid's rows; TimelinePane adds them up).
export const LANE_PX = { shots: 44, voice: 16, audio: 16, agent: 22, you: 22 };
// As the strip under the stage (TimelinePane's `strip`): the shots, the music's wave and, in no
// room of its own, a bar under the shots an agent works on; the other lanes take no room.
export const STRIP_PX = { shots: 58, voice: 0, audio: 0, music: 20, agent: 0, you: 0 };

/**
 * The server's shots and spoken sentences of a scene, read again for each new revision. `forRev`
 * is the revision they were read for (on a failed read, the old shots stand for it), so the
 * thumbnails wait for the new revision's shots instead of asking for frames of the old tiles.
 */
export function useSceneLanes(projectId, sceneId, rev) {
  const [value, setValue] = useState(null);
  const hidden = useDocumentHidden();
  useEffect(() => {
    if (!projectId || !sceneId) { setValue(null); return undefined; }
    if (hidden) return undefined;
    const controller = new AbortController();
    sceneLanes(projectId, sceneId, { signal: controller.signal })
      .then((lanes) => { if (!controller.signal.aborted) setValue({ ...lanes, forRev: rev }); })
      .catch(() => {
        if (!controller.signal.aborted) {
          setValue((old) => ({ ...(old?.sceneId === sceneId ? old : { sceneId, shots: null, voice: [] }), forRev: rev }));
        }
      });
    return () => { controller.abort(); };
  }, [projectId, sceneId, rev, hidden]);
  return value?.sceneId === sceneId ? value : null;
}

// Peaks already read, by media id: bounded LRU cache (max 128 entries). Failed fetches are evicted so retries work.
const MAX_PEAK_CACHE = 128;
const peakCache = new Map();
function setPeak(id, value) {
  if (peakCache.has(id)) peakCache.delete(id);
  peakCache.set(id, value);
  while (peakCache.size > MAX_PEAK_CACHE) {
    peakCache.delete(peakCache.keys().next().value);
  }
}
function usePeaks(ids) {
  const [, setCount] = useState(0);
  const hidden = useDocumentHidden();
  const key = ids.join(",");
  useEffect(() => {
    if (hidden) return undefined;
    let active = true;
    for (const id of ids) {
      if (peakCache.has(id)) continue;
      setPeak(id, null);
      mediaPeaks(id)
        .then((peaks) => { setPeak(id, peaks); if (active) setCount((count) => count + 1); })
        .catch(() => { peakCache.delete(id); });
    }
    return () => { active = false; };
  }, [key, hidden]); // eslint-disable-line react-hooks/exhaustive-deps
  return (id) => {
    if (!peakCache.has(id)) return null;
    const value = peakCache.get(id);
    if (value != null) {
      peakCache.delete(id);
      peakCache.set(id, value);
    }
    return value ?? null;
  };
}

/**
 * Which lanes there are, and their data, for TimelinePane: {rows: [{kind, id, height}], ...}.
 * Kept in one place so the pane can size its grid before it draws the lanes.
 */
export function useLanes({ data, scene, duration, entries, spanOf, strip = false }) {
  const lanes = useSceneLanes(data.projectId, scene?.id, data.record?.revision);
  const groups = useMemo(() => soundRows(scene, { spoken: Array.isArray(lanes?.voice) ? lanes.voice : [], captions: captionBlocks(scene) }), [lanes, scene]);
  const voice = groups.voice?.blocks ?? [];
  const sounds = [...groups.others, ...(groups.music ? [groups.music] : [])];
  const present = Object.values(data.live?.latest ?? {}).filter((presence) => presence.projectId === undefined || presence.projectId === data.projectId).map((presence) => presence.agent);
  const known = knownAgents(data);
  const agents = agentLanes(entries, known, spanOf, { present: present.filter((agent) => (data.agents ?? []).some((row) => row.id === agent.id)) })
    .map((lane) => ({ ...lane, agent: known.find((row) => row.id === lane.agent.id) ?? lane.agent }));
  // Your notes with a time in this scene: the "you" lane, a numbered dot each.
  const notes = (data.agent?.notes ?? []).filter((note) => note.time != null && (!note.sceneId || note.sceneId === scene?.id));
  const px = strip ? STRIP_PX : LANE_PX;
  const rows = [
    { kind: "shots", id: "shots", height: px.shots },
    ...(voice.length ? [{ kind: "voice", id: "voice", height: px.voice }] : []),
    ...sounds.map((sound) => ({ kind: "audio", id: sound.id, height: strip && sound === groups.music ? px.music : px.audio })),
    ...(notes.length ? [{ kind: "you", id: "you", height: px.you }] : []),
    ...agents.map((lane) => ({ kind: "agent", id: lane.agent.id, height: px.agent })),
  ];
  return { rows, strip, shots: lanes?.shots ?? null, shotsCurrent: lanes?.forRev === data.record?.revision, voice, voiceNames: groups.voice?.names ?? [], sounds, musicId: groups.music?.id ?? null, agents, notes, duration };
}

/**
 * One thumbnail of the shots lane: the frame at the tile's middle, as the export renders it. It
 * shows once the thumbnail queue (thumbnails.js) has loaded it: after the stage's own picture.
 * `src` is that thumbnail, or until it loads a loaded one of the same footage (thumbnails.near),
 * or null.
 */
function ShotTile({ tile, src, percent, onSeek, duration }) {
  const [failed, setFailed] = useState(null);
  return (
    <span className="shot-tile" role="listitem" style={{ left: percent(tile.start), width: `calc(${percent(tile.end)} - ${percent(tile.start)})` }}
      title={`Shot ${tile.shot}, ${spanText([tile.start, tile.end], duration)}`} onClick={(event) => { event.stopPropagation(); onSeek(tile.time); }}>
      {!src || failed === src ? null : <img src={src} alt="" draggable={false} onError={() => setFailed(src)} />}
    </span>
  );
}

/**
 * The still keys of the frames at `times`, `width` px wide (GET frame-keys), asked again for each
 * revision: key(time) answers one, or null before the first answer. The last answer's keys stay
 * until the next one comes, so the thumbnails do not blink while it is on its way. Nothing is
 * asked while `current` is false (the shots of the new revision are still on their way).
 */
function useFrameKeys(projectId, sceneId, rev, times, width, current) {
  const [answer, setAnswer] = useState(null);
  const hidden = useDocumentHidden();
  const asked = times.join(",");
  useEffect(() => {
    if (!projectId || !sceneId || !times.length || !current || hidden) return undefined;
    const controller = new AbortController();
    frameKeys({ projectId, sceneId, times, width, signal: controller.signal })
      .then(({ keys }) => {
        if (!controller.signal.aborted) {
          setAnswer({ sceneId, width, keys: new Map(times.map((time, index) => [time, keys[index]])) });
        }
      })
      .catch(() => {});
    return () => { controller.abort(); };
  }, [projectId, sceneId, rev, width, asked, current, hidden]); // eslint-disable-line react-hooks/exhaustive-deps
  return (time) => (answer?.sceneId === sceneId && answer.width === width ? answer.keys.get(time) ?? null : null);
}

/**
 * The picture each tile shows: its own thumbnail of `urls` once loaded (asked for in this order,
 * thumbnails.js), else a loaded one of the same footage (`footage`, lanes.js tileFootage), else null.
 */
function useThumbnails(urls, footage) {
  const [, setCount] = useState(0);
  const key = urls.join("\n");
  useEffect(() => thumbnails.subscribe(() => setCount((count) => count + 1)), []);
  useEffect(() => {
    const asked = urls.flatMap((url, index) => (url ? [index] : []));
    thumbnails.want(asked.map((index) => urls[index]), asked.map((index) => footage[index]));
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => () => thumbnails.want([]), []);
  return (index) => (urls[index] && thumbnails.has(urls[index]) ? urls[index] : thumbnails.near(footage[index]));
}

/** A sound lane's waveform: thin bars where the layer plays. */
function Wave({ bars }) {
  return (
    <span className="wave" aria-hidden="true">
      {bars.map((height, index) => <span key={index} className="wave-bar" style={{ left: `${(index / bars.length) * 100}%`, height: `${Math.max(height > 0 ? 12 : 0, Math.round(height * 100))}%` }} />)}
    </span>
  );
}

/** The render an agent asked for: a thin bar across its lane that fills at the render's speed
 * (renderFill.js), the percent riding at its end. */
function LaneRender({ agent, render }) {
  const fill = useRenderFill(render);
  const label = displayAgentName(agent?.name);
  return (
    <span className="lane-render" aria-label={`${label} renders ${render.id ?? ""}: ${fill.percent}%`} role="img">
      <span className="lane-render-done" style={fill.style} />
      <span className="lane-render-head" style={fill.style}>
        <span className="lane-render-text">{`${render.id ?? "render"} ${fill.percent}%`}</span>
      </span>
    </span>
  );
}

/**
 * The lanes: label and track cells for each row of `model` (useLanes). `percent(seconds)` places
 * a time on the track; `trackWidth` is the track in px; `onSeek`, `onTurn` and `viewTurn` as in
 * TimelinePane; `last` the timeline's who-changed-it-last ({layerId: {who, at, turn}}).
 */
export const TimelineLanes = memo(function TimelineLanes({ model, data, scene, percent, trackWidth, tileBaseWidth = null, onSeek, onTurn, viewTurn, last, still, now, pinTop = 0 }) {
  const { rows, strip = false, shots, shotsCurrent = true, voice, voiceNames = [], sounds, musicId = null, agents, notes = [], duration } = model;
  // The song's beats on its lane: a thin line each, a stronger one on each bar line.
  const beats = useMemo(() => (musicId ? beatLines(data.record?.document?.cues, { duration, width: trackWidth || 800 }) : []), [musicId, data.record?.document?.cues, duration, trackWidth]);
  const shotsHeight = rows.find((row) => row.kind === "shots")?.height ?? LANE_PX.shots;
  // In the strip a lane without room is not drawn (its cells stay, so the grid keeps its rows),
  // and an agent's bar sits right under the shots: above its own row by the lanes between them.
  const off = (row) => (strip && !row.height && row.kind !== "agent" ? " lane-off" : "");
  const underShots = rows.slice(1).filter((row) => row.kind !== "agent").reduce((sum, row) => sum + row.height, 0);
  const peaksOf = usePeaks(sounds.flatMap((group) => group.sounds).map((sound) => mediaId(sound.src)).filter(Boolean));
  const peakOf = (sound) => { const id = mediaId(sound.src); return id ? peaksOf(id) : null; };
  // The agents' lanes, pinned in this order: each one's place from the top (under the ruler) and
  // from the bottom of the lanes box.
  const agentRows = rows.filter((row) => row.kind === "agent");
  // The music lane (its wave and beat lines) is pinned right under the ruler, above the agents'
  // lanes, so it stays in view when the layers scroll (Follow agent scrolls to the new layers).
  const musicPinned = !strip && musicId ? rows.find((row) => row.kind === "audio" && row.id === musicId) ?? null : null;
  const musicTop = musicPinned ? musicPinned.height : 0;
  const pinOf = (id) => {
    const at = agentRows.findIndex((row) => row.id === id);
    return { top: pinTop + musicTop + agentRows.slice(0, at).reduce((sum, row) => sum + row.height, 0), bottom: agentRows.slice(at + 1).reduce((sum, row) => sum + row.height, 0) };
  };
  // A cut line per shot change, at least 4 px apart (a fast edit would draw a solid bar).
  const widthForLayout = trackWidth || 800;
  const cuts = useMemo(() => spaced((shots ?? []).slice(1).map((shot) => shot.start), { duration, width: widthForLayout, gap: 4 }), [shots, duration, widthForLayout]);
  const aspect = scene ? scene.width / scene.height : 16 / 9;
  // Keep thumbnail layout anchored to the strip height and full timeline box width so toggling
  // Timeline <-> Strip reuses the exact same cached frame keys and bitmaps with zero blank flash.
  const tileWidthForLayout = tileBaseWidth || widthForLayout;
  const tiles = useMemo(() => shotTiles(shots, { duration, width: tileWidthForLayout, height: STRIP_PX.shots, aspect }), [shots, duration, tileWidthForLayout, aspect]);
  const ratio = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  const tileWidth = tiles.length ? ((tiles[0].end - tiles[0].start) / duration) * tileWidthForLayout : 64;
  const frameWidth = Math.max(64, Math.min(320, Math.ceil((tileWidth * ratio) / 64) * 64));
  const rev = data.record?.revision;
  // Each thumbnail's address (low: the server draws it after the stage's frames), loaded in order.
  // It names what the frame shows (its still key), not the revision, so an edit refetches only
  // the thumbnails it changed; one whose key has not come yet waits for it.
  const keyOf = useFrameKeys(data.projectId, scene?.id, rev, tiles.map((tile) => tile.time), frameWidth, shotsCurrent);
  const tileUrls = scene && data.projectId ? tiles.map((tile) => {
    const key = keyOf(tile.time);
    return key ? frameUrl({ projectId: data.projectId, sceneId: scene.id, time: tile.time, width: frameWidth, key, low: true }) : null;
  }) : [];
  // What footage each tile shows (file and file time), so one still loading can show a loaded
  // thumbnail of the same footage: after a split the lane keeps its pictures.
  const layers = scene?.layers;
  const tileTimes = tiles.map((tile) => `${tile.start}-${tile.end}`).join(",");
  const footage = useMemo(() => tiles.map((tile) => tileFootage(layers, tile)), [layers, tileTimes]); // eslint-disable-line react-hooks/exhaustive-deps
  const pictureOf = useThumbnails(tileUrls, footage);
  const seek = (event) => {
    const rect = event.currentTarget.getBoundingClientRect();
    onSeek(Math.max(0, Math.min(duration, ((event.clientX - rect.left) / rect.width) * duration)));
  };
  // The voice lane: ← and → move between sentences, and the hover card says the one picked.
  const [picked, setPicked] = useState(null);
  const [card, setCard] = useState(null);
  const voiceRef = useRef(null);
  const showSentence = (index, place) => {
    const block = voice[index];
    if (!block) { setCard(null); return; }
    const change = last?.[block.layerId];
    const who = change?.who ? `${displayAgentName(change.who)} changed it ${agoShort(change.at, now)}` : null;
    setCard({ lines: [`${block.name}  ${spanText([block.start, block.end], duration)}`, ...(block.text ? [`“${block.text}”`] : []), ...(who ? [who] : [])], place });
  };
  const placeOf = (index) => {
    const lane = voiceRef.current?.getBoundingClientRect();
    const block = voice[index];
    return lane && block ? { x: lane.left + (block.start / duration) * lane.width, y: lane.top } : { x: 0, y: 0 };
  };
  const bars = Math.max(20, Math.min(600, Math.round(widthForLayout / 4)));
  const peakStamp = sounds.flatMap((group) => group.sounds).map((sound) => {
    const p = peakOf(sound);
    return `${sound.id}:${p ? p.peaks?.length ?? 1 : 0}`;
  }).join(",");
  const audioWaves = useMemo(() => new Map(
    sounds.map((group) => [group.id, mixBars(group.sounds, peakOf, { duration, count: bars })]),
  ), [sounds, peakStamp, duration, bars]); // eslint-disable-line react-hooks/exhaustive-deps
  const rendering = runningRender(data);
  const renderBy = rendering ? renderAgent(data, rendering) : null;
  return (
    <>
      {rows.map((row) => {
        if (row.kind === "shots") return (
          <React.Fragment key="shots">
            <span className="tl-label lane-label" style={{ height: row.height }}>shots</span>
            <div className="track lane-shots" style={{ height: row.height }} role="list" aria-label={`Shots: ${shots ? shots.length : "…"}`} onClick={seek}>
              {tileUrls.length ? tiles.map((tile, index) => (
                <ShotTile key={`${index}/${tile.time}`} tile={tile} percent={percent} onSeek={onSeek} duration={duration} src={pictureOf(index)} />
              )) : null}
              {cuts.map((start) => <span key={`cut${start}`} className="shot-cut" style={{ left: percent(start) }} aria-hidden="true" />)}
            </div>
          </React.Fragment>
        );
        if (row.kind === "voice") return (
          <React.Fragment key="voice">
            <span className={`tl-label lane-label${off(row)}`} style={{ height: row.height }} title={voiceNames.join(", ")}>voice</span>
            <div ref={voiceRef} className={`track lane-voice${off(row)}`} style={{ height: row.height }} role="listbox" tabIndex={0}
              aria-label={voice.some((block) => block.text) ? `Spoken sentences, ${voice.length}: ← and → read them` : `Voice clips, ${voice.length}: ← and → go through them`} aria-activedescendant={picked !== null ? `voice-${picked}` : undefined}
              onClick={seek} onPointerLeave={() => setCard(null)} onBlur={() => setCard(null)}
              onKeyDown={(event) => {
                if (event.key !== "ArrowRight" && event.key !== "ArrowLeft") return;
                event.preventDefault(); event.stopPropagation();
                const next = Math.max(0, Math.min(voice.length - 1, picked === null ? 0 : picked + (event.key === "ArrowRight" ? 1 : -1)));
                setPicked(next);
                showSentence(next, placeOf(next));
              }}>
              {voice.map((block, index) => (
                <span key={`${index}/${block.start}`} id={`voice-${index}`} role="option" aria-selected={picked === index} className={`voice-block${picked === index ? " picked" : ""}`}
                  aria-label={`${block.name} ${spanText([block.start, block.end], duration)}${block.text ? `: ${block.text}` : ""}`}
                  style={{ left: percent(block.start), width: `calc(${percent(block.end)} - ${percent(block.start)})` }}
                  onPointerMove={(event) => showSentence(index, { x: event.clientX, y: event.currentTarget.getBoundingClientRect().top })} />
              ))}
            </div>
          </React.Fragment>
        );
        if (row.kind === "audio") {
          // One sound, or several as one lane (the music, or "audio" for many other sounds).
          const group = sounds.find((entry) => entry.id === row.id);
          const names = group.sounds.map((sound) => sound.name);
          const pinned = row === musicPinned ? " pinned" : "";
          const pinStyle = pinned ? { top: pinTop } : null;
          return (
            <React.Fragment key={`a${row.id}`}>
              <span className={`tl-label lane-label${off(row)}${pinned}`} style={{ height: row.height, ...pinStyle }} title={names.join(", ")}>{cutName(group.name)}</span>
              <div className={`track lane-audio${off(row)}${pinned}`} style={{ height: row.height, ...pinStyle }} onClick={seek} role="img"
                aria-label={`${group.name}: ${group.sounds.map((sound) => `${group.sounds.length > 1 || sound.name !== group.name ? `${sound.name} ` : ""}plays ${spanText([sound.start, sound.end], duration)}`).join("; ")}`}>
                {group.sounds.map((sound) => <span key={sound.id} className="audio-span" style={{ left: percent(sound.start), width: `calc(${percent(sound.end)} - ${percent(sound.start)})` }} />)}
                <Wave bars={audioWaves.get(group.id) ?? []} />
                {row.id === musicId ? beats.map((line) => <span key={line.time} className={`beat-line${line.bar ? " bar-line" : ""}`} style={{ left: percent(line.time) }} aria-hidden="true" />) : null}
              </div>
            </React.Fragment>
          );
        }
        if (row.kind === "you") return (
          <React.Fragment key="you">
            <span className={`tl-label lane-label you-lane-label${off(row)}`} style={{ height: row.height }}><span className="you-square" aria-hidden="true" />you</span>
            <div className={`track lane-you${off(row)}`} style={{ height: row.height }} role="group" aria-label={`Your notes: ${notes.length}`} onClick={seek}>
              {notes.map((note) => (
                <button key={note.id} type="button" className={`tb note-dot${note.status === "resolved" ? " done" : ""}`} style={{ left: percent(note.time) }}
                  title={note.text} aria-label={`${note.id}${note.status === "resolved" ? ", done" : ""}, at ${spanText([note.time, note.time], duration)}: ${note.text}. Go to it.`}
                  onClick={(event) => { event.stopPropagation(); onSeek(note.time); }}>{noteNumber(note.id)}</button>
              ))}
            </div>
          </React.Fragment>
        );
        const lane = agents.find((entry) => entry.agent.id === row.id);
        const { agent } = lane;
        const agentLabel = displayAgentName(agent?.name);
        const first = lane.marks.length ? Math.min(...lane.marks.map((mark) => mark.at)) : null;
        const lastMark = lane.marks.length ? Math.max(...lane.marks.map((mark) => mark.at)) : null;
        const seenTurns = new Set();
        const pin = pinOf(row.id);
        // What it works on now (a labeled block in its color) and the render it asked for (a bar).
        const block = scene ? nowBlock(data.live?.latest?.[agent.id], scene.id, serverNow(data.live, now)) : null;
        const render = rendering && renderBy?.id === agent.id ? rendering : null;
        return (
          <React.Fragment key={`g${row.id}`}>
            <span className="tl-label lane-label agent-lane-label pinned" style={{ height: row.height, color: agent.color ?? undefined, top: pin.top, bottom: pin.bottom }}>
              <span className="lane-dot" aria-hidden="true" style={{ background: agent.color ?? undefined }} /><span className="lane-name">{agentLabel}</span>
            </span>
            <div className="track lane-agent pinned" style={{ height: row.height, "--who": agent.color ?? undefined, "--under-shots": `${underShots}px`, top: pin.top, bottom: pin.bottom }} role="group" aria-label={`${agentLabel}'s edits`} onClick={seek}>
              {first !== null ? <span className="agent-line" style={{ left: percent(first), width: `calc(${percent(lastMark)} - ${percent(first)})` }} aria-hidden="true" /> : null}
              {render ? <LaneRender agent={agent} render={render} /> : null}
              {lane.marks.map((mark, index) => {
                const firstOfTurn = !seenTurns.has(mark.turn);
                seenTurns.add(mark.turn);
                return (
                  <button key={`${mark.turn}/${index}`} type="button" className={`tb agent-mark${viewTurn === mark.turn ? " current" : ""}`} tabIndex={firstOfTurn ? 0 : -1}
                    style={{ left: percent(mark.at) }} aria-pressed={viewTurn === mark.turn} title={`${mark.turn}, ${spanText([mark.at, mark.end], duration)}`}
                    aria-label={`${mark.turn}: ${agentLabel} changed the scene at ${spanText([mark.at, mark.end], duration)}. Show this checkpoint.`}
                    onClick={(event) => { event.stopPropagation(); onTurn(mark.turn); }} />
                );
              })}
              {block ? (
                <span className="lane-now" style={{ left: percent(block.start), width: `calc(${percent(Math.min(duration, block.end))} - ${percent(block.start)})` }}
                  title={`${agentLabel}: ${block.label}, ${spanText([block.start, block.end], duration)}`} aria-label={`${agentLabel} works on ${spanText([block.start, block.end], duration)} now`} role="img">
                  <span className="lane-now-text">{block.label ? `${block.label}, now` : "now"}</span>
                </span>
              ) : null}
            </div>
          </React.Fragment>
        );
      })}
      {card ? <HoverCard id="voice-card" lines={card.lines} place={card.place} still={still} /> : null}
    </>
  );
});

const cutName = (name) => (String(name).length > 12 ? `${String(name).slice(0, 11)}…` : String(name));

function agoShort(iso, now) {
  const seconds = (now - Date.parse(iso)) / 1000;
  if (!Number.isFinite(seconds) || seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  return `${Math.floor(seconds / 3600)} h ago`;
}
