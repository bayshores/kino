// The storyboard screen (direction plan §5 "You see"; storyboard v6, the player and filmstrip of
// 2026-11-23): the rough cut always on screen (the shots from their own files at their real
// lengths, muted), under it a filmstrip with each shot as wide as it is long, and beside them the
// picked shot's panel (shot 1 at first). A click on a shot picks it and moves the playhead to its
// start, a drag on the strip scrubs, and the pointer over the strip shows that frame while the cut
// is paused. On a waiting board the person directs the shot without editing anything: a picked
// option, a new length or "remove shot" becomes that shot's note (boardRows.js directionWords),
// sent with the stop's answer (stops.jsx). Under them: the board's facts as chips with try options
// and the agent's calls, the agent's purpose, and the answer the caller passes in (`answer`).
//
// Data flow: GET /api/dashboard/board-data (api.js boardData; backend/agent/board-data.mjs) →
// boardRows.js (words, directed shots, footage boxes, the strip's widths) → these components. The
// pictures are GET /api/dashboard/board-shot PNGs (api.js boardShotUrl); the rough cut plays the
// media files. Nothing moves until the person presses play, and the videos are always muted.
// While it plays only the monitor and the playhead draw again: the strip's shots, the panel and
// the facts are kept (memo).
import React, { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { boardData, boardShotUrl } from "./api.js";
import { timeOfDay } from "./format.js";
import { Btn, Icon } from "./controls.jsx";
import { Screen } from "./screens.jsx";
import {
  changeLines, clockWords, directedShots, footageBox, hasDirection, headChips, LENGTH_LIMITS, OPTION_LETTERS, overlayBoxes, seconds, shotIndexAt, shotLines, shotSentence, shotTags,
  statusWords, steppedLength, stripParts, stripPlace, styleFrameView, timeAtStrip,
} from "./boardRows.js";
import "./board.css";

// The picture widths the server makes (F7); the browser picks one for the screen's pixels.
const WIDTHS = [240, 480, 960];
const NOTE_LIMIT = 500;
// The still of each option: A is the shot itself, B and C its options.
const OPTION_PARTS = ["still", "alt1", "alt2"];
// The narrowest a shot is drawn on the filmstrip, and how far the pointer moves before a press is a drag.
const MIN_SHOT_PX = 28;
// The strip's stills are 72 px tall: the smallest picture the server makes is enough (one per shot, cropped to fill it).
const STRIP_STILL = 240;
const DRAG_PX = 4;
// One empty value for "none", so a board with no notes is not read as changed on every draw.
const NO_NOTES = Object.freeze({});
const NO_CALLS = Object.freeze([]);

const shotUrl = ({ projectId, rev, shot, part = "still", width, tries = 0 }) => `${boardShotUrl({ projectId, rev, shot, part, width })}${tries ? `&try=${tries}` : ""}`;
const hasFootage = (shot) => Boolean(shot.media && shot.media !== "none" && !shot.media.missing);
/** "hook" → "Hook": labels and chips start with a capital letter. */
export const capital = (text) => { const words = String(text ?? ""); return words ? words[0].toUpperCase() + words.slice(1) : words; };
/** What a person sees never joins facts with " · ": a comma instead. */
const plain = (text) => String(text ?? "").replaceAll(" · ", ", ");

/** A function that stays the same between draws and runs the newest `run` (so a kept part is not drawn again for it). */
function useLatest(run) {
  const ref = useRef(run);
  ref.current = run;
  return useCallback((...values) => ref.current(...values), []);
}

/** The agent's question for a board: "Storyboard: 16 shots, 14 s. Go on?" */
export function boardQuestion(data) {
  const count = Number(data?.header?.shots) || data?.shots?.length || 0;
  if (!count) return "Storyboard ready. Go on?";
  return `Storyboard: ${count} shot${count === 1 ? "" : "s"}, ${seconds(data.header?.seconds)} s. Go on?`;
}

/** Play and pause, drawn as lines (the rough cut's button). */
const PlayIcon = ({ playing }) => (
  <svg className="board-play-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    {playing ? <path d="M5 3v10M11 3v10" /> : <path d="M5 3l8 5-8 5z" />}
  </svg>
);

/** The style frame figure. A failed load hides it in state; a new board revision (the key) tries again. */
function StyleFrame({ data, projectId }) {
  const [failed, setFailed] = useState(false);
  const view = styleFrameView(data);
  if (!view || failed) return null;
  return (
    <figure className="board-style">
      <img src={shotUrl({ projectId, rev: data.rev, shot: view.shot, part: view.part, width: view.width })} alt={view.alt} onError={() => setFailed(true)} />
      <figcaption>{capital(view.caption)}</figcaption>
    </figure>
  );
}

/**
 * One storyboard: the board a stop showed (`stop`, "C1"), the board of revision `rev`, or with
 * neither the newest board stop's. `version` reads it again when it changes (the stop's status).
 * `ask` is the agent's chat text, in lines, shown when the board cannot be read. `notes` are the
 * person's directions on single shots, {S2: {n, text, pick, length, remove}}, and
 * `onNote(id, entry | null)` changes one; `noCalls` the agent's calls the person said no to, and
 * `onCallNo(call, no)` changes one. Without onNote, or with `readOnly`, nothing takes a direction.
 * `trying` is the try round open (tries.jsx); its button opens the try options screen (`onTry`).
 * `answer(question)` draws the answers under the board (stops.jsx); `actions` sit beside a
 * read-only board's status line (reopen, keep asking).
 */
export function BoardView({ projectId, stop = null, rev = null, version = null, ask = null, notes = NO_NOTES, onNote = null, noCalls = NO_CALLS, onCallNo = null, readOnly = false, compact = false, level = 4, trying = null, onTry = null, answer = null, actions = null }) {
  const [state, setState] = useState({ data: null, error: null });
  const [attempt, setAttempt] = useState(0);
  const headRef = useRef(null);
  const retried = useRef(false);
  useEffect(() => {
    let live = true;
    boardData(projectId, { stop, rev })
      .then((data) => { if (live) setState({ data, error: null }); })
      .catch((error) => { if (live) setState({ data: null, error: error?.message || "the server did not answer" }); });
    return () => { live = false; };
  }, [projectId, stop, rev, version, attempt]);
  // After "Try again" worked, the focus goes to the board's first line, where the alert was.
  useEffect(() => {
    if (state.data && retried.current) { retried.current = false; headRef.current?.focus(); }
  }, [state.data]);

  const { data, error } = state;
  const question = data ? boardQuestion(data) : "Storyboard ready. Go on?";
  const below = typeof answer === "function" ? answer(question) : answer;
  if (error) {
    return (
      <div className="board board-error">
        <p role="alert" className="board-alert">The storyboard could not be read: {String(error).replace(/\.\s*$/, "")}.</p>
        <div className="actions"><Btn onClick={() => { retried.current = true; setAttempt((value) => value + 1); }}>Try again</Btn></div>
        {ask?.length ? (
          <div className="stop-ask" role="group" aria-label="What the agent sends you">
            {ask.map((line, index) => <p key={index}>{line}</p>)}
          </div>
        ) : null}
        {below}
      </div>
    );
  }
  if (!data) return <div className="board"><p className="board-reading">Reading the storyboard…</p>{below}</div>;
  return <Board data={data} projectId={projectId} notes={notes} onNote={onNote} noCalls={noCalls} onCallNo={onCallNo} readOnly={readOnly} compact={compact} level={level}
    trying={trying} onTry={onTry} below={below} actions={actions} headRef={headRef} />;
}

/**
 * A board that was read: the rough cut over the filmstrip, the picked shot's panel beside them,
 * then the facts, the purpose, a read-only board's status and the answers. It keeps the
 * playhead (`time`, seconds of the directed cut), whether it plays, the shot picked, the second
 * under the pointer on the strip (`hover`) and whether the panel's "More" is open (it stays open
 * from shot to shot).
 */
function Board({ data, projectId, notes, onNote, noCalls, onCallNo, readOnly, compact, level, trying, onTry, below, actions, headRef }) {
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [picked, setPicked] = useState(null);
  const [hover, setHover] = useState(null);
  const [more, setMore] = useState(false);
  const rootRef = useRef(null);
  const takesNotes = !readOnly && typeof onNote === "function" && data.status === "waiting";
  const directions = takesNotes ? notes ?? NO_NOTES : NO_NOTES;
  const shots = useMemo(() => directedShots(data, directions), [data, directions]);
  const playable = useMemo(() => shots.filter((shot) => !shot.removed), [shots]);
  const answered = useMemo(() => Object.fromEntries((data.answer?.shots ?? []).map((note) => [note.id, note.words])), [data]);
  const changes = useMemo(() => changeLines(data), [data]);
  const total = Number(shots.at(-1)?.end) || 0;
  const at = Math.min(time, total);
  const shotAt = (second) => playable[shotIndexAt({ shots: playable }, second)] ?? shots[0];
  // The shot in the panel: the one at the playhead while it plays, else the one picked (shot 1 at first).
  const atTime = shotAt(at);
  const index = Math.max(0, shots.findIndex((shot) => shot.id === (playing ? atTime?.id : picked ?? atTime?.id)));
  const shot = shots[index];
  const tall = (data.header?.height ?? 0) > (data.header?.width ?? 0);

  // A click on a shot, ‹ and ›: the shot goes in the panel and the playhead to its start.
  const pick = useLatest((to, { focus = false } = {}) => {
    const target = shots[(to + shots.length) % shots.length];
    if (!target) return;
    setPlaying(false);
    setHover(null);
    setPicked(target.id);
    if (!target.removed) setTime(target.start);
    // The page stays where it is (on a phone the panel is under the strip).
    if (focus) requestAnimationFrame(() => rootRef.current?.querySelector("article.board-shot")?.focus({ preventScroll: true }));
  });
  const step = useLatest((by) => pick(index + by));
  // A drag on the strip: the playhead follows the pointer, and the panel the shot under it.
  const scrub = useLatest((second) => {
    setPlaying(false);
    setHover(null);
    setTime(second);
    setPicked(shotAt(second)?.id ?? null);
  });
  // Play and pause; a pause (or the cut's end) leaves the shot at the playhead in the panel.
  const play = useLatest((on) => {
    if (!on) setPicked(atTime?.id ?? null);
    setHover(null);
    setPlaying(on);
  });
  const setEntry = useLatest((id, change) => {
    const base = data.shots.find((entry) => entry.id === id);
    const entry = { n: base.n, text: "", ...(notes?.[id] ?? {}), ...change };
    for (const key of Object.keys(change)) if (change[key] == null) delete entry[key];
    // An open note field keeps the entry while it is still empty.
    onNote(id, hasDirection(entry) || entry.noteOpen ? entry : null);
  });

  // Paused, the monitor shows the frame under the pointer on the strip.
  const shown = playing ? at : Math.min(hover ?? at, total);
  return (
    <div className={`board${compact ? " compact" : ""}${tall ? " tall" : " wide"}${playing ? " playing" : ""}`} ref={rootRef}>
      <div className="board-main">
        <div className="board-stage">
          <RoughCut shots={playable} data={data} total={total} time={shown} playing={playing} onTime={setTime} onPlaying={play} projectId={projectId} />
          <ShotStrip shots={shots} data={data} projectId={projectId} current={shot?.id ?? null} playing={playing} time={at} hover={playing ? null : hover} total={total}
            directions={directions} answered={answered} onPick={pick} onScrub={scrub} onHover={setHover} />
        </div>
        {shot ? (
          <ShotPanel shot={shot} base={data.shots[index]} data={data} projectId={projectId} entry={directions[shot.id] ?? null} takesNotes={takesNotes}
            onEntry={setEntry} answered={answered[shot.id] ?? null} onStep={step} more={more} onMore={setMore} />
        ) : null}
      </div>
      <BoardFacts data={data} projectId={projectId} headRef={headRef} noCalls={noCalls} onCallNo={onCallNo} takesNos={takesNotes && typeof onCallNo === "function"}
        trying={trying} onTry={onTry} level={level} />
      {data.purpose || changes.length ? (
        <div className="board-head">
          {data.purpose ? <p className="board-purpose">{capital(data.purpose)}</p> : null}
          {changes.map((line) => <p key={line} className="board-change">{capital(line)}</p>)}
        </div>
      ) : null}
      {readOnly ? (
        <div className="board-status">
          <p className="voice-line"><Icon name="check" /><span>{capital(statusWords(data, timeOfDay))}</span></p>
          {actions}
          {data.answer?.words ? <p className="board-answer-note">Your note: "{data.answer.words}"</p> : null}
        </div>
      ) : null}
      {below}
    </div>
  );
}

/**
 * The board's facts in one quiet line: its name (the stop's id, or "Not asked yet"), chips (shots,
 * seconds, shape, music), try options, the style frame, and the agent's calls and open questions
 * folded away (each call takes a "No" on a waiting board).
 */
const BoardFacts = memo(function BoardFacts({ data, projectId, headRef, noCalls, onCallNo, takesNos, trying, onTry, level }) {
  const Heading = `h${level}`;
  return (
    <div className="board-facts">
      <p className="board-title" ref={headRef} tabIndex={-1}>{data.stop ?? "Not asked yet"}</p>
      <ul className="board-chips" aria-label="The board">
        {headChips(data).map((chip) => <li key={chip} className="ui-chip">{capital(chip)}</li>)}
      </ul>
      {trying && onTry ? (
        <Btn className="board-try" onClick={onTry} title={`${trying.id}: ${trying.question}`}>
          Try options <span className="ui-chip accent board-try-count">{trying.options.length}</span>
        </Btn>
      ) : null}
      <StyleFrame key={data.rev} data={data} projectId={projectId} />
      {data.calls?.length || data.open?.length ? <details className="board-calls-box">
        <summary>Agent's calls <span className="ui-chip">{data.calls?.length ?? 0}</span>{data.open?.length ? <> Open questions <span className="ui-chip">{Math.min(3, data.open.length)}</span></> : null}</summary>
        {data.calls?.length ? (
          <ul className="board-list board-calls">
            {data.calls.map((call) => {
              const no = noCalls.includes(call);
              return (
                <li key={call} className={no ? "said-no" : undefined}>
                  <span className="call-words">{call}</span>
                  {takesNos ? (
                    <button type="button" className="call-no" aria-pressed={no} aria-label={no ? `Take back the no to: ${call}` : `Say no to: ${call}`}
                      onClick={() => onCallNo(call, !no)}>{no ? <><Icon name="check" />No</> : "No"}</button>
                  ) : null}
                </li>
              );
            })}
          </ul>
        ) : <p className="board-none">None</p>}
        {data.open?.length ? (
          <>
            <Heading className="board-section">Open questions</Heading>
            <ul className="board-list">{data.open.slice(0, 3).map((item) => <li key={item}>{item}</li>)}</ul>
          </>
        ) : null}
      </details> : null}
    </div>
  );
});

/**
 * The filmstrip: one row, each shot as wide as it is long (boardRows.js stripParts; it scrolls
 * sideways when the shots do not fit), the playhead on it and the song's beats as ticks under it.
 * A click picks a shot, a drag with the mouse scrubs, and the mouse over it (the cut paused) shows
 * that frame in the monitor. Only the playhead and the pointer's line draw again as the cut plays.
 */
function ShotStrip({ shots, data, projectId, current, playing, time, hover, total, directions, answered, onPick, onScrub, onHover }) {
  const stripRef = useRef(null);
  const trackRef = useRef(null);
  const [width, setWidth] = useState(0);
  // The strip's width in px: the narrowest shot's share comes from it.
  useEffect(() => {
    const strip = stripRef.current;
    if (!strip || typeof ResizeObserver !== "function") return undefined;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.round(entry.contentRect.width)));
    observer.observe(strip);
    return () => observer.disconnect();
  }, []);
  const { track, parts } = useMemo(() => stripParts(shots, width > 0 ? (MIN_SHOT_PX / width) * 100 : 3), [shots, width]);
  // The beats that fall inside the cut, as one path of ticks (the song starts with the first shot).
  const beats = useMemo(() => {
    const from = Number(data.shots[0]?.start) || 0;
    return (data.beats ?? []).map((beat) => beat - from).filter((beat) => beat >= 0 && beat <= total).map((beat) => `M${stripPlace(parts, shots, beat).toFixed(2)} 0v1`).join("");
  }, [data, parts, shots, total]);
  // A strip wider than its window keeps the picked shot in view.
  useEffect(() => {
    const strip = stripRef.current;
    const clip = current && strip && strip.scrollWidth > strip.clientWidth ? strip.querySelector(`[data-shot="${CSS.escape(current)}"]`) : null;
    if (!clip) return;
    const box = clip.getBoundingClientRect(), view = strip.getBoundingClientRect();
    if (box.left < view.left) strip.scrollLeft -= view.left - box.left;
    else if (box.right > view.right) strip.scrollLeft += box.right - view.right;
  }, [current, track]);

  // The pointer: `down` a press that may become a drag, `rest` where a click left the pointer,
  // `dragged` a drag just ended (its click picks nothing). One change a frame at most.
  const pointer = useRef({ down: null, rest: null, dragged: false, frame: 0, next: null });
  const soon = (run) => {
    const state = pointer.current;
    state.next = run;
    if (!state.frame) state.frame = requestAnimationFrame(() => { state.frame = 0; const next = state.next; state.next = null; next?.(); });
  };
  useEffect(() => () => cancelAnimationFrame(pointer.current.frame), []);
  const secondAt = (event) => {
    const box = trackRef.current.getBoundingClientRect();
    return box.width > 0 ? timeAtStrip(parts, shots, ((event.clientX - box.left) / box.width) * 100) : 0;
  };
  const onPointerDown = (event) => {
    pointer.current.dragged = false;
    if (event.button === 0 && event.pointerType !== "touch") pointer.current.down = { x: event.clientX, moved: false };
  };
  const onPointerMove = (event) => {
    // A finger scrolls the strip and the page; it taps to pick.
    if (event.pointerType === "touch") return;
    const state = pointer.current, down = state.down;
    if (down) {
      if (!down.moved && Math.abs(event.clientX - down.x) <= DRAG_PX) return;
      if (!down.moved) { down.moved = true; trackRef.current.setPointerCapture?.(event.pointerId); }
      const second = secondAt(event);
      soon(() => onScrub(second));
      return;
    }
    // Just after a click the pointer rests on the shot: the monitor stays on the shot's start until it moves on.
    if (state.rest != null && Math.abs(event.clientX - state.rest) <= DRAG_PX) return;
    state.rest = null;
    if (playing) return;
    const second = secondAt(event);
    soon(() => onHover(second));
  };
  const onPointerUp = (event) => {
    const state = pointer.current;
    if (state.down?.moved) state.dragged = true;
    else state.rest = event.clientX;
    state.down = null;
  };
  const onPointerLeave = () => {
    const state = pointer.current;
    state.down = null;
    state.rest = null;
    soon(() => onHover(null));
  };
  const onClickCapture = (event) => {
    // A click outruns the pointer's line that was still waiting for its frame.
    pointer.current.next = null;
    if (!pointer.current.dragged) return;
    pointer.current.dragged = false;
    event.preventDefault();
    event.stopPropagation();
  };
  const trackPx = width > 0 ? (width * track) / 100 : (trackRef.current?.clientWidth ?? 0);
  const playheadPct = stripPlace(parts, shots, time);
  const hoverPct = hover != null ? stripPlace(parts, shots, hover) : null;
  return (
    <div className="board-strip" ref={stripRef}>
      <div className="strip-track" ref={trackRef} style={{ width: `${track}%` }} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp}
        onPointerCancel={onPointerLeave} onPointerLeave={onPointerLeave} onClickCapture={onClickCapture}>
        <StripShots shots={shots} parts={parts} data={data} projectId={projectId} current={current} playing={playing} directions={directions} answered={answered} onPick={onPick} />
        {beats ? (
          <svg className="strip-beats" viewBox="0 0 100 1" preserveAspectRatio="none" aria-hidden="true" focusable="false"><path d={beats} vectorEffect="non-scaling-stroke" /></svg>
        ) : null}
        {hoverPct != null ? <span className="strip-hover" aria-hidden="true" style={trackPx > 0 ? { transform: `translateX(${(hoverPct / 100) * trackPx}px)` } : { left: `${hoverPct}%` }} /> : null}
        <span className="strip-playhead" aria-hidden="true" style={trackPx > 0 ? { transform: `translateX(${(playheadPct / 100) * trackPx}px)` } : { left: `${playheadPct}%` }} />
      </div>
    </div>
  );
}

/**
 * The strip's shots, a list of buttons: on each its still (side by side, as on a strip of film),
 * its number (with its story role, yellow, when it has one), its length, and up to three marks:
 * yellow for kino's flag, white for the person's own note or change, a ring for a change after a redo.
 */
const StripShots = memo(function StripShots({ shots, parts, data, projectId, current, playing, directions, answered, onPick }) {
  const noted = (id) => Boolean(String(directions?.[id]?.text ?? "").trim() || answered?.[id]);
  return (
    <ul className="strip-shots" aria-label="Shots">
      {shots.map((shot, index) => {
        const flags = shot.measures?.flags ?? [];
        const changed = Boolean(shot.change) || Boolean(data.redone?.missed?.includes(shot.id));
        const note = noted(shot.id);
        const yours = note || Boolean(shot.picked) || shot.lengthChanged || shot.removed;
        const on = shot.id === current;
        const label = [`Shot ${shot.n}`, shot.removed ? "removed" : `${seconds(shot.dur)} s`, shot.role ?? "", shot.picked ? `option ${OPTION_LETTERS[shot.picked]}` : "",
          flags.length ? "look at it" : "", changed ? "changed" : "", note ? "has your note" : ""].filter(Boolean).join(", ");
        // A title card (no footage) is drawn as its words on the video's background: its still at this size is not readable.
        const words = shot.media === "none" && shot.text && shot.text !== "none" ? String(shot.text.text ?? "").trim() : "";
        const film = words ? { background: data.header?.background ?? "#000000", color: shot.text.fill ?? "#ffffff" }
          : { backgroundImage: `url("${shotUrl({ projectId, rev: data.rev, shot: shot.id, part: OPTION_PARTS[shot.picked], width: STRIP_STILL })}")` };
        return (
          <li key={shot.id} style={{ width: `${parts[index].width}%`, "--at": Math.min(index, 12) }}>
            <button type="button" data-shot={shot.id} className={`board-clip${on ? " on" : ""}${on && playing ? " playing" : ""}${shot.removed ? " removed" : ""}`}
              aria-label={label} aria-current={on ? "true" : undefined} onClick={() => onPick(index, { focus: true })}>
              <span className="clip-film" style={film}>{words ? <span className="clip-words">{words}</span> : null}</span>
              <span className={`clip-n${shot.role ? " clip-role" : ""}`} aria-hidden="true">{shot.n}{shot.role ? <span className="clip-role-word"> {capital(shot.role)}</span> : null}</span>
              {shot.removed ? null : <span className="clip-len" aria-hidden="true">{seconds(shot.dur)} s</span>}
              {flags.length || yours || changed ? (
                <span className="seg-marks" aria-hidden="true">
                  {flags.length ? <i className="mark-look" title={`kino flags it: ${flags.join(", ")}`} /> : null}
                  {yours ? <i className={`mark-yours${note ? " mark-note" : ""}`} title={note ? "Your note" : "Your change"} /> : null}
                  {changed ? <i className="mark-change" title="Changed since your answer" /> : null}
                </span>
              ) : null}
            </button>
          </li>
        );
      })}
    </ul>
  );
});

/**
 * The rough cut, always on screen: the shots from their own files, cropped as the video crops
 * them, at their directed lengths, with their text on top (title cards on the video's
 * background). A press anywhere on the picture plays from the playhead (from the start once it
 * reached the end) and stops at the end; the files play muted. Paused, it shows the frame at `time`.
 */
function RoughCut({ shots, data, total, time, playing, onTime, onPlaying, projectId }) {
  const header = data.header ?? {};
  const ratio = Math.round(((header.width || 9) / (header.height || 16)) * 10000) / 10000;
  const shot = shots[shotIndexAt({ shots }, time)] ?? null;
  const videos = useRef(new Map());
  const timeRef = useRef(time);
  timeRef.current = time;
  // The clock: the playhead moves with the real time while it plays; pauses cleanly when window hides.
  useEffect(() => {
    if (!playing || !(total > 0)) return undefined;
    if (window.document?.hidden) { onPlaying(false); return undefined; }
    const from = timeRef.current >= total ? 0 : timeRef.current;
    const started = performance.now();
    let frame = 0;
    const onVisibility = () => { if (window.document?.hidden) { cancelAnimationFrame(frame); onPlaying(false); } };
    window.document?.addEventListener("visibilitychange", onVisibility);
    const step = (now) => {
      if (window.document?.hidden) { onPlaying(false); return; }
      const at = from + (now - started) / 1000;
      if (at >= total) { onTime(total); onPlaying(false); return; }
      onTime(at);
      frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => { cancelAnimationFrame(frame); window.document?.removeEventListener("visibilitychange", onVisibility); };
  }, [playing, total]);
  // The file at the playhead: at its in-point plus the time into the shot, at the shot's speed.
  const fileTime = (entry, at) => (typeof entry.in === "number" ? entry.in : 0) + Math.max(0, at - entry.start) * (Number(entry.speed) || 1);
  const src = shot && hasFootage(shot) && shot.media.kind === "video" ? shot.media.src : null;
  useEffect(() => {
    for (const [key, video] of videos.current) if (key !== src || !playing) video.pause();
    const video = src ? videos.current.get(src) : null;
    if (!video) return;
    video.playbackRate = Number(shot.speed) || 1;
    const want = fileTime(shot, timeRef.current);
    if (Math.abs(video.currentTime - want) > 0.05) video.currentTime = want;
    if (playing) video.play().catch(() => {});
  }, [shot?.id, src, playing, playing ? 0 : time]);
  // Leaving the board stops every file.
  useEffect(() => () => { for (const video of videos.current.values()) video.pause(); }, []);
  const sources = useMemo(() => [...new Set(shots.filter((entry) => hasFootage(entry) && entry.media.kind === "video").map((entry) => entry.media.src))], [shots]);
  const box = shot ? footageBox(shot, header) : null;
  const place = box ? { left: `${box.left}%`, top: `${box.top}%`, width: `${box.width}%`, height: `${box.height}%` } : null;
  const covered = data.covered;
  return (
    <section className="board-cut" aria-label="The rough cut" style={{ "--cut-ratio": ratio }}>
      <div className="cut-monitor" style={{ background: header.background ?? "#000000" }}>
        {sources.map((file) => (
          <video key={file} ref={(element) => { if (element) videos.current.set(file, element); else videos.current.delete(file); }} src={file} muted playsInline preload="auto"
            className="cut-footage" hidden={file !== src} style={file === src ? place ?? undefined : undefined} aria-hidden="true" />
        ))}
        {shot && hasFootage(shot) && shot.media.kind === "image" ? <img className="cut-footage" src={shot.media.src} alt="" style={place ?? undefined} /> : null}
        {/* A file kino no longer has: the server's still says so in the picture. */}
        {shot && shot.media !== "none" && shot.media?.missing ? <img className="cut-footage cut-whole" src={shotUrl({ projectId, rev: data.rev, shot: shot.id, width: 480 })} alt="" /> : null}
        {shot && shot.text && shot.text !== "none" ? <ShotText text={shot.text} header={header} /> : null}
        {covered ? (
          <span className="reel-covered" aria-hidden="true">
            <span className="board-covered right" style={{ width: `${covered.right}%`, bottom: `${covered.bottom}%` }} />
            <span className="board-covered bottom" style={{ height: `${covered.bottom}%` }}>{covered.verified ? "App" : "App (unverified)"}</span>
          </span>
        ) : null}
        <button type="button" className={`cut-play${playing ? " playing" : ""}`} aria-pressed={playing} onClick={() => onPlaying(!playing)}
          aria-label={playing ? "Pause the rough cut" : "Play the rough cut (no sound)"}>
          <span className="cut-badge"><PlayIcon playing={playing} /></span>
        </button>
        <span className="cut-clock" aria-label={`at ${seconds(time)} of ${seconds(total)} seconds`}>{clockWords(time)} / {clockWords(total)}</span>
      </div>
    </section>
  );
}

// A shot's words on the rough cut: centered, 86% of the frame wide, the middle at text.y %, in
// its font and size (a share of the frame's height, so it scales with the monitor).
// Each of the shot's texts in its own place: its text, then each text in text.more.
function ShotText({ text, header }) {
  const height = Number(header.height) || 1920;
  return [text, ...(text.more ?? [])].map((line, index) => {
    const size = line.size ?? Math.round(height * 0.05);
    return (
      <p key={index} className="cut-text" aria-hidden="true" style={{ top: `${line.y ?? 20}%`, fontFamily: `"${line.family}", sans-serif`, fontWeight: line.weight ?? 700,
        fontSize: `${(size / height) * 100}cqh`, color: line.fill ?? "#ffffff" }}>{line.text}</p>
    );
  });
}

const NO_PICTURES = Object.freeze({ failed: Object.freeze({}), tries: 0 });

/**
 * The picked shot's panel, always open: "Shot 3" with ‹ and › (k and j), its reason, what kino
 * flags or what changed (in words), its options (A is the shot, B and C the agent's
 * alternatives; a press picks one), and one row to direct it on a waiting board: its length
 * (− and +, "Was" once changed), remove shot and a note (c). "More" holds the rest: its first and
 * last frame with their times in the file, its other tags, the source frame with the crop, and
 * kino's numbers. The article is the shot: a screen reader hears its sentence (boardRows.js
 * shotSentence) and not the pictures.
 */
const ShotPanel = memo(function ShotPanel({ shot, base, data, projectId, entry, takesNotes, onEntry, answered, onStep, more, onMore }) {
  // The pictures that failed and how often they were tried again, of this shot only.
  const [state, setState] = useState({ id: shot.id, ...NO_PICTURES });
  const { failed, tries } = state.id === shot.id ? state : NO_PICTURES;
  const ofShot = (value) => (value.id === shot.id ? value : { id: shot.id, ...NO_PICTURES });
  const fail = (part) => setState((value) => { const now = ofShot(value); return now.failed[part] ? now : { ...now, failed: { ...now.failed, [part]: true } }; });
  const rowRef = useRef(null);
  const sentenceId = `board-${shot.id}`;
  const noteId = `board-note-${shot.id}`;
  const lines = shotLines(base, data);
  const tags = shotTags(base, data).filter((tag) => tag.kind !== "options");
  const tall = (data.header?.height ?? 0) > (data.header?.width ?? 0);
  const ratio = `${data.header?.width || 9} / ${data.header?.height || 16}`;
  const noteOpen = entry && typeof entry.text === "string" && (entry.noteOpen || entry.text.trim());
  const look = tags.some((tag) => tag.tone === "look");
  const changed = tags.some((tag) => tag.tone === "change");
  const set = (change) => onEntry(shot.id, change);
  const openNote = () => {
    if (!noteOpen) set({ noteOpen: true });
    const field = window.document.getElementById(noteId);
    if (field) field.focus();
    else requestAnimationFrame(() => window.document.getElementById(noteId)?.focus());
  };
  const leaveNote = (event) => {
    event.preventDefault();
    if (!String(entry?.text ?? "").trim()) set({ noteOpen: null, text: "" });
    rowRef.current?.focus();
  };
  // The frames: the shot's first and last (a picked option shows its own first frame only).
  const option = shot.picked;
  const speed = Number(shot.speed) || 1;
  const frames = [{ part: OPTION_PARTS[option], at: shot.in, name: "first" }];
  if (!option && hasFootage(shot) && shot.media.kind === "video") frames.push({ part: "last", at: Number(shot.in) + Number(base.dur) * speed, name: "last" });
  const options = [base, ...(base.alts ?? [])].slice(0, 3);
  const length = entry?.length?.to ?? base.dur;
  const step = (by) => {
    const to = steppedLength(length, by);
    set({ length: Math.abs(to - base.dur) < 0.05 ? null : { to, was: base.dur } });
  };
  return (
    <article ref={rowRef} className={`board-shot${tall ? " tall" : " wide"}${noteOpen || answered ? " noted" : ""}${look ? " flagged" : ""}${changed ? " changed" : ""}${shot.removed ? " removed" : ""}`}
      tabIndex={0} data-shot={shot.id} data-n={shot.n} {...(takesNotes ? { "data-notes": "" } : {})} aria-labelledby={sentenceId}>
      <p id={sentenceId} className="sr-only">{shotSentence(base, data)}</p>
      <div className="shot-head">
        <p className="board-row-head" aria-hidden="true"><strong>Shot {shot.n}</strong>{shot.role ? <span className="ui-chip accent">{capital(shot.role)}</span> : null}</p>
        <span className="shot-steps">
          <button type="button" className="shot-step" data-shot-prev aria-label="Previous shot" title="Previous shot" aria-keyshortcuts="k" onClick={() => onStep(-1)}><Icon name="chevron" className="flip" /></button>
          <button type="button" className="shot-step" data-shot-next aria-label="Next shot" title="Next shot" aria-keyshortcuts="j" onClick={() => onStep(1)}><Icon name="chevron" /></button>
        </span>
      </div>
      {/* The shot's own part: it comes in again for each shot (the head and its buttons stay, with the focus). */}
      <div className="shot-content" key={shot.id}>
        <p className="board-why">{capital(shot.why || "No reason given")}</p>
        <ShotTags tags={tags.filter((tag) => tag.tone)} className="shot-flags" />
        {options.length > 1 ? (
          <div className="shot-options">
            <div className="option-cards" role={takesNotes ? "group" : undefined} aria-label={takesNotes ? `Options for shot ${shot.n}` : undefined}>
              {options.map((choice, at) => {
                const on = (entry?.pick?.n ?? 0) === at;
                const why = choice.why || (at ? "no reason given" : "as made");
                const Card = takesNotes ? "button" : "div";
                return (
                  <Card key={at} {...(takesNotes ? { type: "button", "aria-pressed": on, onClick: () => set({ pick: at ? { n: at, letter: OPTION_LETTERS[at], why } : null }) } : {})}
                    className={`board-option${on ? " on" : ""}`} aria-label={`Option ${OPTION_LETTERS[at]}: ${why}`}>
                    <span className="option-picture" aria-hidden="true" style={{ aspectRatio: tall ? "16 / 9" : ratio }}>
                      {failed[`option${at}`] ? null : <img src={shotUrl({ projectId, rev: data.rev, shot: shot.id, part: OPTION_PARTS[at], width: 240, tries })} alt="" loading="lazy" decoding="async" onError={() => fail(`option${at}`)} />}
                      <span className="option-letter">{on ? <Icon name="check" /> : OPTION_LETTERS[at]}</span>
                    </span>
                    <span className="option-why" aria-hidden="true">{capital(why)}</span>
                  </Card>
                );
              })}
            </div>
          </div>
        ) : null}
        <div className="shot-direct">
          <div className="shot-length">
            <p className="sr-only" id={`board-length-${shot.id}`}>Length</p>
            {takesNotes && !shot.removed ? (
              <span className="stepper" role="group" aria-labelledby={`board-length-${shot.id}`}>
                <button type="button" aria-label={`Shorter by ${LENGTH_LIMITS.step} s`} disabled={length <= LENGTH_LIMITS.min} onClick={() => step(-LENGTH_LIMITS.step)}><Icon name="minus" /></button>
                <output aria-live="polite">{seconds(length)} s</output>
                <button type="button" aria-label={`Longer by ${LENGTH_LIMITS.step} s`} disabled={length >= LENGTH_LIMITS.max} onClick={() => step(LENGTH_LIMITS.step)}><Icon name="plus" /></button>
              </span>
            ) : <p className="shot-length-value">{shot.removed ? "Removed" : `${seconds(length)} s`}</p>}
            {entry?.length ? <p className="board-change">Was {seconds(entry.length.was)} s</p> : null}
          </div>
          {takesNotes ? (
            <div className="shot-actions">
              <Btn icon={shot.removed ? "plus" : "trash"} aria-pressed={Boolean(shot.removed)} onClick={() => set({ remove: shot.removed ? null : true })}>{shot.removed ? "Keep shot" : "Remove shot"}</Btn>
              {noteOpen ? null : <Btn icon="comment" data-note-open aria-keyshortcuts="c" title={`Note on shot ${shot.n}`} onClick={openNote}>Note</Btn>}
            </div>
          ) : null}
        </div>
        {takesNotes && noteOpen ? (
          <div className="board-note">
            <label htmlFor={noteId}>Note on shot {shot.n}</label>
            <input id={noteId} type="text" value={entry.text} maxLength={NOTE_LIMIT} autoComplete="off"
              placeholder="Goes with your answer"
              onChange={(event) => set({ text: event.target.value, noteOpen: true })}
              onKeyDown={(event) => { if (event.key === "Escape" || event.key === "Enter") leaveNote(event); }}
              onBlur={() => { if (!String(entry.text ?? "").trim()) set({ noteOpen: null, text: "" }); }} />
          </div>
        ) : null}
        {answered ? <p className="board-your-note"><Icon name="comment" />Your note: "{answered}"</p> : null}
        <details className="board-more" open={more} onToggle={(event) => onMore(event.currentTarget.open)}>
          <summary>More</summary>
          {/* Drawn only when open: a picture in a closed fold is never loaded. */}
          {more ? (
            <div className="board-more-body">
              <div className="shot-frames" aria-hidden="true">
                {frames.map((frame) => (
                  <figure key={frame.name} className="board-still">
                    {failed[frame.part] ? <Missing ratio={ratio}>Could not be shown</Missing> : (
                      <div className="board-frame" style={{ aspectRatio: ratio }}>
                        <img src={shotUrl({ projectId, rev: data.rev, shot: shot.id, part: frame.part, width: 240, tries })}
                          srcSet={WIDTHS.map((w) => `${shotUrl({ projectId, rev: data.rev, shot: shot.id, part: frame.part, width: w, tries })} ${w}w`).join(", ")}
                          sizes={tall ? "8ch" : "18ch"} alt="" width={data.header?.width || 9} height={data.header?.height || 16} decoding="async" onError={() => fail(frame.part)} />
                      </div>
                    )}
                    <figcaption>{typeof frame.at === "number" && hasFootage(shot) ? `${seconds(frame.at)} s` : "Title card"}</figcaption>
                  </figure>
                ))}
              </div>
              <ShotTags tags={tags.filter((tag) => !tag.tone)} />
              <SourceFrame shot={base} projectId={projectId} rev={data.rev} failed={failed.source} tries={tries} onFail={() => fail("source")} />
              <dl className="board-lines">
                {lines.map((line) => (
                  <div key={line.name} className={line.tone ? `board-${line.tone}` : undefined}>
                    <dt>{capital(line.name)}</dt><dd>{plain(line.text)}</dd>
                  </div>
                ))}
              </dl>
            </div>
          ) : null}
        </details>
        {Object.keys(failed).length ? (
          <div className="actions"><Btn onClick={() => { rowRef.current?.focus(); setState({ id: shot.id, failed: {}, tries: tries + 1 }); }} aria-label={`Retry the pictures of shot ${shot.n}`}>Retry pictures</Btn></div>
        ) : null}
      </div>
    </article>
  );
});

// A shot's layers in a few words each (boardRows.js shotTags); nothing when it has none.
function ShotTags({ tags, className = "" }) {
  if (!tags.length) return null;
  return (
    <ul className={`board-tags${className ? ` ${className}` : ""}`} aria-hidden="true">
      {tags.map((tag, index) => <li key={index} className={`ui-chip tag-${tag.kind}${tag.tone ? ` board-${tag.tone}` : ""}`}>{capital(tag.text)}</li>)}
    </ul>
  );
}

// A failed or absent picture: its words in the box, at the picture's size.
const Missing = ({ ratio, children }) => <div className="board-missing" style={{ aspectRatio: ratio }}>{children}</div>;

// The shot's source frame with the crop, subject boxes and eye line drawn on it.
function SourceFrame({ shot, projectId, rev, failed, tries, onFail }) {
  const media = shot.media;
  const width = media?.width || 16;
  const height = media?.height || 9;
  const ratio = `${width} / ${height}`;
  if (!media || media === "none") return <figure className="board-source"><Missing ratio="16 / 9">No footage</Missing><figcaption>Source</figcaption></figure>;
  if (media.missing) return <figure className="board-source"><Missing ratio="16 / 9">Media missing: {String(media.src).split("/").pop()}</Missing><figcaption>Source</figcaption></figure>;
  const url = (w) => shotUrl({ projectId, rev, shot: shot.id, part: "source", width: w, tries });
  const at = media.kind === "image" ? "the picture" : `at ${seconds(shot.in)} s`;
  const alt = `the source frame of shot ${shot.n}, ${at}`;
  const boxes = overlayBoxes(shot);
  return (
    <figure className="board-source">
      {failed ? <Missing ratio={ratio}>{alt} could not be shown</Missing> : (
        <div className="board-frame" style={{ aspectRatio: ratio }}>
          <img src={url(480)} srcSet={WIDTHS.map((w) => `${url(w)} ${w}w`).join(", ")} sizes="(max-width: 719px) 92vw, 40ch" alt={alt}
            width={width} height={height} decoding="async" onError={onFail} />
          {boxes ? <Overlay boxes={boxes} /> : null}
        </div>
      )}
      <figcaption>Source, {at}{boxes?.crop && !failed ? ", dashed: the crop" : ""}</figcaption>
    </figure>
  );
}

// The crop (dashed, the rest dimmed), each subject box and the eye line, in % of the source
// frame; their labels where boardRows.js overlayBoxes put them, inside the frame.
function Overlay({ boxes }) {
  const { crop, subjects, eyes, labels } = boxes;
  const rect = (box) => ({ x: box.left, y: box.top, width: box.width, height: box.height });
  return (
    <>
      <svg className="board-overlay" viewBox="0 0 100 100" preserveAspectRatio="none" focusable="false">
        {crop ? <path className="board-outside" fillRule="evenodd" d={`M0 0H100V100H0Z M${crop.left} ${crop.top}h${crop.width}v${crop.height}h${-crop.width}Z`} /> : null}
        {crop ? <rect className="board-crop-under" {...rect(crop)} vectorEffect="non-scaling-stroke" /> : null}
        {crop ? <rect className="board-crop" {...rect(crop)} vectorEffect="non-scaling-stroke" /> : null}
        {subjects.map((box, index) => <rect key={index} className="board-subject" {...rect(box)} vectorEffect="non-scaling-stroke" />)}
        {eyes ? <line className="board-eyes" x1={eyes.left} x2={eyes.left + eyes.width} y1={eyes.top} y2={eyes.top} vectorEffect="non-scaling-stroke" /> : null}
      </svg>
      {labels.map((label, index) => <span key={index} className={`board-label ${label.kind}`} style={label.style}>{label.text}</span>)}
    </>
  );
}

/**
 * The storyboard screen ({name:"board"}, `:board` when no board stop was asked yet): the board now,
 * read only, "Not asked yet"; "No storyboard yet." when the video has none.
 */
export function BoardScreen({ projectId, document, revision }) {
  return (
    <Screen title="Storyboard" className="stop-screen">
      {document?.board?.shots?.length ? <BoardView projectId={projectId} rev={revision} version={revision} readOnly level={3} />
        : <p className="board-empty">No storyboard yet. The agent writes one with edit {"{op:\"board\"}"} and shows it to you at the storyboard stop.</p>}
    </Screen>
  );
}
