// The sketch screen (backend/agent/tries.mjs, sketches.mjs): the agent's question about one
// moment of the video, and 2 to 4 versions of it side by side. The person picks one, says none of
// these, or skips; the agent hears it and applies the pick, so the video is built up round by
// round. The question is the agent's line with the answers beside it (above the sketches of a
// sketch round, under the clips of a clip round); the rounds so far, the one open and the topics
// planned next are small steps on top.
//
// Data flow: agent.tries in the snapshot and the "tries" event (state.js) → this screen. The clips
// are GET /api/dashboard/try/<project>/<T1-B.mp4>; an answer is notes {action:"try", round, pick}
// (Dashboard.jsx). A sketch round's clips (SketchRound) carry their sound: one is shown large, a
// click on another brings it forward and plays it, and nothing plays by itself. A clip round's
// clips (ClipRound) are silent and play together on one clock.
import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { clockWords } from "./boardRows.js";
import { Btn, Icon } from "./controls.jsx";
import { ANSWER_WORDS, answerWords, questionGroup, queuedCount, roundList, shownRound } from "./tryRows.js";
import { ToolIcon } from "./voice.jsx";
import "./tries.css";

const clipUrl = (projectId, file) => `/api/dashboard/try/${encodeURIComponent(projectId)}/${encodeURIComponent(file)}`;
// A question option's reference or song (backend/dashboard-routes.mjs inspire routes).
const refUrl = (part, id, file = "") => `/api/dashboard/inspire/${part}/${encodeURIComponent(id)}${file ? `/${encodeURIComponent(file)}` : ""}`;
// A reference's frame strips hold 6 frames side by side, cut at 12 frames a second.
const STRIP_FRAMES = 6;
const STRIP_FPS = 12;
const MARKS = { "✓": "done", "●": "open", "!": "failed" };

const PlayIcon = ({ playing }) => (
  <svg className="try-play-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    {playing ? <path d="M5 3v10M11 3v10" /> : <path d="M5 3l8 5-8 5z" />}
  </svg>
);

// How long an answered question stays on screen before the next one (or the stage) takes its place.
export const QUESTION_HOLD_MS = 900;
// The answered states of a question (tries.mjs QUESTION_DONE): the person can go back and change them.
const ANSWERED_NOW = new Set(["picked", "answered", "yours"]);

export function TryScreen({ projectId, tries, shots = [], onAnswer }) {
  const ref = useRef(null);
  useEffect(() => { if (!ref.current?.contains(document.activeElement)) ref.current?.focus(); }, []);
  // A question just answered here stays a moment, so its pick is seen before the next one comes.
  const [held, setHeld] = useState(null);
  useEffect(() => {
    if (!held) return undefined;
    const timer = setTimeout(() => setHeld(null), QUESTION_HOLD_MS);
    return () => clearTimeout(timer);
  }, [held]);
  // A question the person went back to (a step on top): it shows again, its answer can change.
  const [back, setBack] = useState(null);
  const answer = (round, pick, note) => {
    if (round.kind === "question") { setHeld(round.id); setBack(null); }
    onAnswer(round, pick, note);
  };
  const find = (id) => (id ? tries?.rounds?.find((entry) => entry.id === id) : null);
  const round = find(held) || find(back) || shownRound(tries);
  if (round?.kind === "question") {
    const going = (id) => { setHeld(null); setBack(find(id)?.status === "waiting" ? null : id); };
    return (
      <section ref={ref} className="screen try-screen ask-screen" tabIndex={-1} aria-labelledby="screen-title">
        <h2 id="screen-title" className="sr-only">A question from your agent</h2>
        <QuestionRound key={`${round.id}-${round.id === back ? "back" : "first"}`} projectId={projectId} round={round} group={questionGroup(tries, round)} queued={queuedCount(tries, round)} onAnswer={answer}
          again={round.id === back} onGo={going} />
      </section>
    );
  }
  const list = roundList(tries, round);
  const steps = list.length > 1 ? (
    <ol className="try-rounds" aria-label="Rounds">
      {list.map((entry, index) => (
        <li key={entry.key} className={`is-${MARKS[entry.mark] ?? "later"}${entry.current ? " current" : ""}`} aria-current={entry.current ? "step" : undefined}>
          <span className="try-step" aria-hidden="true">{entry.mark === "✓" ? <ToolIcon name="check" /> : index + 1}</span>
          <span className="try-topic">{entry.text}</span>
        </li>
      ))}
    </ol>
  ) : null;
  // A sketch round sets the steps itself, on the left edge of its sketches.
  return (
    <section ref={ref} className="screen try-screen" tabIndex={-1} aria-labelledby="screen-title">
      <h2 id="screen-title" className="sr-only">Sketches</h2>
      {round?.sketch ? null : steps}
      {round ? <TryRound key={round.id} projectId={projectId} round={round} shots={shots} onAnswer={onAnswer} steps={round.sketch ? steps : null} />
        : <p className="try-none">No sketches yet. Your agent shows them here when a moment has more than one good way to go.</p>}
    </section>
  );
}

function TryRound(props) {
  return props.round.sketch ? <SketchRound {...props} /> : <ClipRound {...props} />;
}

// Characters of the note sent with an answer (backend/agent/tries.mjs keeps 500).
const NOTE_MOST = 500;

/** The question as the agent's line, a note box, "None of these" and "Skip"; after an answer, the answer. The note goes with whichever answer is pressed, a pick included. */
function Ask({ round, open, answer, sent, note, onNote, onChoose }) {
  return (
    <div className={`try-ask${open ? "" : " answered"}`}>
      <p className="voice-line" role="status"><ToolIcon name={open ? "ask" : "check"} /><span>{open || !answer ? round.question : `You picked ${answer}.`}</span></p>
      {open ? (
        <label className="try-note"><span className="sr-only">Note for your agent, sent with your answer</span>
          <input value={note} onChange={(event) => onNote(event.target.value)} placeholder="Add a note" maxLength={NOTE_MOST} />
        </label>
      ) : null}
      {open ? (
        <span className="voice-answers">
          <button type="button" className="voice-button" onClick={() => onChoose("none", ANSWER_WORDS.none)}>None of these</button>
          <button type="button" className="voice-button" onClick={() => onChoose("skip", ANSWER_WORDS.skip)}>Skip</button>
        </span>
      ) : sent ? <span className="try-heard">The agent hears it with its next call.</span> : null}
    </div>
  );
}

/** The video's shots as a thin row, with the stretch (or the one moment) the round is about in the agent's color. */
function Shots({ shots, from, to }) {
  const total = shots.length ? Math.max(...shots.map((shot) => shot.cue + shot.dur)) : 0;
  if (!(total > 0)) return null;
  const left = Math.min(100, (from / total) * 100);
  return (
    <div className="try-shots" aria-hidden="true">
      {shots.map((shot, index) => <span key={shot.id ?? index} className="try-shot" style={{ left: `${(shot.cue / total) * 100}%`, width: `${(shot.dur / total) * 100}%` }}>{shot.dur / total > 0.015 ? index + 1 : null}</span>)}
      {to > from ? <span className="try-stretch" style={{ left: `${left}%`, width: `${Math.min(100 - left, ((to - from) / total) * 100)}%` }} />
        : <span className="try-at" style={{ left: `${left}%` }} />}
    </div>
  );
}

// A sketch round: each option is a 2 to 10 s sketch of one treatment with its sound. It reads as
// a choice: the question is on top, every sketch has its letter and its own "Pick" button, the
// one being watched is large on the left and the others are stacked beside it. A click on a
// sketch brings it forward and plays it (the others stop, so only one is heard), a second click
// pauses. Before it is played a sketch shows its middle frame, so sketches that start alike do
// not look alike. The row of shots under them marks the stretch of the video the pick decides.
function SketchRound({ projectId, round, shots, onAnswer, steps }) {
  const videos = useRef(new Map());
  const started = useRef(new Set());
  const [shown, setShown] = useState(() => (round.options.some((option) => option.letter === round.pick) ? round.pick : round.options[Math.floor((round.options.length - 1) / 2)]?.letter));
  const [playing, setPlaying] = useState(null);
  const [time, setTime] = useState(0);
  const [sent, setSent] = useState(null);
  const [note, setNote] = useState("");
  // Width over height of the sketches (16:9 until the first one has loaded): the sizes are worked out from it (tries.css).
  const [ratio, setRatio] = useState(16 / 9);
  const open = round.status === "waiting" && !sent;
  const answer = sent ?? (round.pick ? answerWords(round) : null);
  const length = Math.max(0.1, round.to - round.from);
  const stopAll = () => { for (const video of videos.current.values()) video.pause(); setPlaying(null); };
  // Another sketch comes forward: the two change places in one move, where the app can (and motion is wanted).
  const bringForward = (letter) => {
    const calm = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (letter === shown || calm || !window.document.startViewTransition) { setShown(letter); return; }
    window.document.startViewTransition(() => flushSync(() => setShown(letter)));
  };
  const toggle = (letter) => {
    const video = videos.current.get(letter);
    bringForward(letter);
    if (!video) return;
    if (playing === letter) { stopAll(); return; }
    stopAll();
    if (!started.current.has(letter) || video.ended || video.currentTime >= (video.duration || Infinity) - 0.05) video.currentTime = 0;
    started.current.add(letter);
    setTime(video.currentTime);
    video.play().then(() => setPlaying(letter)).catch(() => setPlaying(null));
  };
  const choose = (pick, words) => { stopAll(); setSent(words); onAnswer(round, pick, note.trim()); };
  useEffect(() => () => stopAll(), []);
  // The height left for the sketches: the round's own, less the question and the row of shots
  // (and the gaps between them). tries.css works the sizes out from it, so nothing is cut off
  // when the question wraps or the window is short.
  const frame = useRef(null);
  const [room, setRoom] = useState(null);
  useLayoutEffect(() => {
    const node = frame.current;
    if (!node || typeof ResizeObserver === "undefined") return undefined;
    const rest = [...node.children].filter((each) => !each.classList.contains("try-options"));
    const fit = () => {
      const gap = parseFloat(getComputedStyle(node).rowGap) || 0;
      setRoom(Math.round(node.clientHeight - rest.reduce((sum, each) => sum + each.offsetHeight + gap, 0)));
    };
    const watch = new ResizeObserver(fit);
    for (const each of [node, ...rest]) watch.observe(each);
    return () => watch.disconnect();
  }, [open, shots.length > 0, round.status, Boolean(steps)]);
  return (
    <div ref={frame} className="try-round try-sketches" style={{ "--ar": ratio, "--n": round.options.length, ...(room ? { "--room": `${room}px` } : {}) }}>
      {steps}
      {round.status === "failed" ? <p className="err">These sketches could not be made: {round.error}.</p> : null}
      <Ask round={round} open={open} answer={answer} sent={sent} note={note} onNote={setNote} onChoose={choose} />
      <div className={`try-options count-${round.options.length}`}>
        {round.options.map((option) => {
          const on = shown === option.letter;
          const plays = playing === option.letter;
          return (
            <figure key={option.letter} className={`try-option${on ? " shown" : ""}${round.pick === option.letter ? " picked" : ""}${plays ? " playing" : ""}`}
              style={{ viewTransitionName: `try-${option.letter}`, ...(on ? { gridRow: `1 / span ${Math.max(1, round.options.length - 1)}` } : {}) }}>
              <div className="try-video">
                {option.ready ? (<>
                  <video ref={(element) => { if (element) videos.current.set(option.letter, element); else videos.current.delete(option.letter); }}
                    src={clipUrl(projectId, option.file)} playsInline preload="auto" aria-hidden="true"
                    onLoadedMetadata={(event) => {
                      const { videoWidth, videoHeight, duration } = event.currentTarget;
                      if (videoWidth > 0 && videoHeight > 0) setRatio(videoWidth / videoHeight);
                      if (!started.current.has(option.letter)) event.currentTarget.currentTime = (duration || length) / 2;
                    }}
                    onTimeUpdate={(event) => { if (plays) setTime(event.currentTarget.currentTime); }}
                    onEnded={() => setPlaying((now) => (now === option.letter ? null : now))} />
                  <button type="button" className="try-play" aria-pressed={plays}
                    aria-label={`${plays ? "Pause" : "Play"} sketch ${option.letter}: ${option.name}, with sound`} onClick={() => toggle(option.letter)}>
                    <PlayIcon playing={plays} />
                  </button>
                  {plays ? <span className="try-progress" style={{ transform: `scaleX(${Math.min(1, Math.max(0, time / length))})` }} aria-hidden="true" /> : null}
                </>) : <span className="try-missing">{option.error ? "Could not be made" : "Making it"}</span>}
              </div>
              <figcaption>
                <span className="try-letter" aria-hidden="true">{option.letter}</span>
                <span className="try-name" title={option.name}>{option.name}</span>
                {on && plays ? <span className="try-clock" aria-live="off">{clockWords(time)} / {clockWords(length)}</span> : null}
                {round.pick === option.letter ? <span className="ui-chip accent">Picked</span>
                  : open && option.ready ? <Btn kind={on ? "primary" : ""} icon={on ? "check" : undefined} onClick={() => choose(option.letter, `${option.letter}, ${option.name}`)} aria-label={`Pick ${option.letter}: ${option.name}`}>Pick {option.letter}</Btn> : null}
              </figcaption>
            </figure>
          );
        })}
      </div>
      <Shots shots={shots} from={round.from} to={round.to} />
    </div>
  );
}

// A clip round: the 2 s around one moment, 2 to 4 ways, silent, the same size, on one clock.
function ClipRound({ projectId, round, shots, onAnswer }) {
  const videos = useRef(new Map());
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [sent, setSent] = useState(null);
  const [note, setNote] = useState("");
  const length = Math.max(0.1, round.to - round.from);
  const open = round.status === "waiting" && !sent;
  const answer = sent ?? (round.pick ? answerWords(round) : null);
  const all = () => [...videos.current.values()];
  // One clock: the first clip leads, the others follow it. Pauses cleanly when the window hides.
  useEffect(() => {
    if (!playing) { for (const video of all()) video.pause(); return undefined; }
    if (window.document?.hidden) { setPlaying(false); return undefined; }
    const list = all();
    if (!list.length) { setPlaying(false); return undefined; }
    for (const video of list) { if (video.currentTime >= length - 0.05) video.currentTime = 0; video.play().catch(() => {}); }
    let frame = 0;
    const onVisibility = () => { if (window.document?.hidden) { cancelAnimationFrame(frame); setPlaying(false); } };
    window.document?.addEventListener("visibilitychange", onVisibility);
    const step = () => {
      if (window.document?.hidden) { setPlaying(false); return; }
      const lead = all()[0];
      if (!lead) return;
      for (const video of all().slice(1)) if (Math.abs(video.currentTime - lead.currentTime) > 0.08) video.currentTime = lead.currentTime;
      setTime(lead.currentTime);
      if (lead.ended || lead.currentTime >= length - 0.02) { setPlaying(false); return; }
      frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => { cancelAnimationFrame(frame); window.document?.removeEventListener("visibilitychange", onVisibility); };
  }, [playing]);
  const seek = (value) => {
    setPlaying(false);
    setTime(value);
    for (const video of all()) video.currentTime = value;
  };
  const choose = (pick, words) => {
    setPlaying(false);
    setSent(words);
    onAnswer(round, pick, note.trim());
  };
  const moment = ((round.at - round.from) / length) * 100;
  return (
    <div className="try-round try-clips">
      {round.status === "failed" ? <p className="err">These options could not be made: {round.error}.</p> : null}
      <div className={`try-options count-${round.options.length}`}>
        {round.options.map((option) => (
          <figure key={option.letter} className={`try-option${round.pick === option.letter ? " picked" : ""}`}>
            <div className="try-video">
              {option.ready ? (
                <video ref={(element) => { if (element) videos.current.set(option.letter, element); else videos.current.delete(option.letter); }}
                  src={clipUrl(projectId, option.file)} muted playsInline preload="auto" aria-label={`Option ${option.letter}: ${option.name}`} />
              ) : <span className="try-missing">{option.error ? "Could not be made" : "Making it"}</span>}
            </div>
            <figcaption>
              <span className="try-name" title={option.name}>{option.name}</span>
              {round.pick === option.letter ? <span className="ui-chip accent">Picked</span>
                : open && option.ready ? <Btn icon="check" onClick={() => choose(option.letter, `${option.letter}, ${option.name}`)} aria-label={`Pick ${option.letter}: ${option.name}`}>Pick</Btn> : null}
            </figcaption>
          </figure>
        ))}
      </div>
      <div className="try-controls">
        <button type="button" className="try-all" aria-pressed={playing} aria-label={playing ? "Pause" : "Play every option together (no sound)"} onClick={() => setPlaying(!playing)}>
          <PlayIcon playing={playing} />
        </button>
        <span className="try-scrub">
          <input type="range" min={0} max={length} step={1 / 30} value={time} aria-label="Time in the options" onChange={(event) => seek(Number(event.target.value))} />
          <span className="try-moment" style={{ left: `${moment}%` }} title="The moment" aria-hidden="true" />
        </span>
        <span className="try-clock">{clockWords(time)} / {clockWords(length)}</span>
      </div>
      <Shots shots={shots} from={round.at} to={round.at} />
      <Ask round={round} open={open} answer={answer} sent={sent} note={note} onNote={setNote} onChoose={choose} />
    </div>
  );
}

// Characters of the person's own answer (backend/agent/tries.mjs keeps 500).
const OWN_MOST = 500;

/**
 * A question round (notes {action:"ask"}): the agent's question in large type, the facts behind
 * it under it, then its 2 to 4 answers as lettered rows, each one button (its letter, its name,
 * a line of detail, "Recommended" on the agent's pick, and "Pick A" at its end). Under them the
 * person may write their own answer, or leave it to the agent ("Your call"). A letter key goes to
 * that answer; Enter or a click picks it. After the pick the row fills, the others step back, and
 * the line under them says whether the agent has it now (it waits on this question) or will
 * with its next call. Questions asked together show as steps on top; questions from later asks
 * (queued behind this one) are one count chip beside the question.
 *
 * Options with a clip show as tiles instead (ClipTile): a still picture with its name as a chip
 * and "Pick A" under it. Nothing plays or sounds until the person presses play on one; only one
 * plays at a time.
 */
function QuestionRound({ projectId, round, group, queued = 0, onAnswer, again = false, onGo }) {
  const [sent, setSent] = useState(null);
  const [own, setOwn] = useState(again && round.pick === "other" ? round.words ?? "" : "");
  const buttons = useRef(new Map());
  const media = useRef(new Map());
  const [playing, setPlaying] = useState(null);
  const tiles = round.options.some((option) => option.clip);
  // Open while it waits, or when the person went back to change an answer they gave.
  const open = (round.status === "waiting" || (again && ANSWERED_NOW.has(round.status))) && !sent;
  const pick = sent?.pick ?? round.pick;
  const words = sent ? sent.words : round.words;
  const stopAll = () => { for (const element of media.current.values()) element.pause(); setPlaying(null); };
  useEffect(() => () => { for (const element of media.current.values()) element.pause(); }, []);
  // Play one tile (the others stop): a video or sound plays from its start with its sound, a reference's strips step through.
  const toggle = (letter) => {
    if (playing === letter) { stopAll(); return; }
    stopAll();
    const element = media.current.get(letter);
    if (element) {
      if (element.ended || element.currentTime >= (element.duration || Infinity) - 0.05 || element.dataset.started !== "1") element.currentTime = 0;
      element.dataset.started = "1";
      element.muted = false;
      element.play().then(() => setPlaying(letter)).catch(() => setPlaying(null));
      return;
    }
    setPlaying(letter);
  };
  const choose = (value, text = "") => {
    if (!open) return;
    stopAll();
    setSent({ pick: value, words: text, listening: Boolean(round.listening) });
    onAnswer(round, value, text);
  };
  // A letter key goes to that answer (the screen's own keys, so the app's a, d and the rest wait).
  const onKeyDown = (event) => {
    if (!open || event.metaKey || event.ctrlKey || event.altKey || event.target.closest?.("input, textarea")) return;
    const button = buttons.current.get(event.key.toUpperCase());
    if (!button) return;
    event.preventDefault();
    button.focus();
  };
  const picked = round.options.find((option) => option.letter === pick) ?? null;
  const said = !pick ? null
    : open && again ? null
    : pick === "yours" ? "You left it to your agent."
      : pick === "other" ? `You answered: “${words ?? ""}”`
        : `You picked ${picked?.letter}, ${picked?.name}.`;
  const heard = !pick ? null
    : round.via === "chat" ? "Answered in the chat."
      : sent?.listening || round.listening ? "Sent. Your agent has it now."
        : sent ? "Sent. Your agent reads it with its next call." : null;
  return (
    <div className={`ask-round${open ? " open" : " closed"}${tiles ? " has-tiles" : ""}${pick ? ` has-${pick === "other" || pick === "yours" ? pick : "pick"}` : ""}`} onKeyDown={onKeyDown}>
      {group.length > 1 ? (
        <ol className="ask-steps" aria-label="Questions">
          {group.map((entry, index) => {
            const done = entry.id !== round.id && ANSWERED_NOW.has(entry.status);
            // Every other step is a way there: back to an answer to change it, or on to the open question.
            const reach = entry.id !== round.id && onGo && (done || entry.status === "waiting");
            const inner = (
              <>
                <span className="ask-step" aria-hidden="true">{done ? <ToolIcon name="check" /> : index + 1}</span>
                <span className="ask-topic">{entry.topic}</span>
              </>
            );
            return (
              <li key={entry.id} className={`${entry.current ? "current" : ""}${done ? " done" : ""}`} aria-current={entry.current ? "step" : undefined}>
                {reach ? (
                  <button type="button" className="ask-step-go" onClick={() => onGo(entry.id)}
                    aria-label={done ? `Back to question ${index + 1}, ${entry.topic}: change your answer` : `On to question ${index + 1}, ${entry.topic}`}>{inner}</button>
                ) : inner}
              </li>
            );
          })}
        </ol>
      ) : null}
      <header className="ask-head">
        {queued ? <span className="ui-chip ask-queued" title={`${queued} more question${queued === 1 ? "" : "s"} after this one`}>{queued} more</span> : null}
        <h3 className="ask-question" id={`ask-${round.id}`}><span>{round.question}</span></h3>
        {round.context ? <p className="ask-context">{round.context}</p> : null}
      </header>
      {tiles ? (
        <ul className={`ask-tiles count-${round.options.length}`} aria-labelledby={`ask-${round.id}`}>
          {round.options.map((option, index) => (
            <ClipTile key={option.letter} projectId={projectId} option={option} index={index} open={open} chosen={pick === option.letter}
              recommended={round.recommend === option.letter} plays={playing === option.letter} onToggle={() => toggle(option.letter)} onEnd={() => setPlaying((now) => (now === option.letter ? null : now))}
              onPick={() => choose(option.letter)} media={media} buttons={buttons} />
          ))}
        </ul>
      ) : (
      <ul className="ask-options" aria-labelledby={`ask-${round.id}`}>
        {round.options.map((option, index) => {
          const chosen = pick === option.letter;
          const recommended = round.recommend === option.letter;
          return (
            <li key={option.letter} className={`ask-option${chosen ? " chosen" : ""}${recommended ? " recommended" : ""}`} style={{ "--i": index }}>
              <button type="button" className="ask-choice" aria-disabled={open ? undefined : true} tabIndex={open ? undefined : -1} aria-pressed={chosen}
                ref={(element) => { if (element) buttons.current.set(option.letter, element); else buttons.current.delete(option.letter); }}
                aria-label={`${option.letter}: ${option.name}${recommended ? ", recommended" : ""}${option.detail ? `. ${option.detail}` : ""}`}
                onClick={() => choose(option.letter)}>
                <span className="ask-letter" aria-hidden="true">{chosen ? <Icon name="check" /> : option.letter}</span>
                <span className="ask-words" aria-hidden="true">
                  <span className="ask-name">{option.name}{recommended ? <span className="ask-rec">Recommended</span> : null}</span>
                  {option.detail ? <span className="ask-detail">{option.detail}</span> : null}
                </span>
                <span className="ask-pick" aria-hidden="true">{chosen ? "Picked" : `Pick ${option.letter}`}</span>
              </button>
            </li>
          );
        })}
      </ul>
      )}
      {open ? (
        <div className="ask-foot">
          <form className="ask-own" onSubmit={(event) => { event.preventDefault(); if (own.trim()) choose("other", own.trim()); }}>
            <label className="ask-own-field">
              <span className="sr-only">Something else: your own answer, Enter sends it</span>
              <Icon name="pencil" />
              <input value={own} onChange={(event) => setOwn(event.target.value)} placeholder="Something else" maxLength={OWN_MOST} />
            </label>
            {own.trim() ? <button type="submit" className="voice-button primary">Send</button> : null}
          </form>
          <button type="button" className="voice-button ask-yours" onClick={() => choose("yours")}>Your call</button>
        </div>
      ) : (
        <p className="ask-said" role="status"><span>{said ?? (round.status === "waiting" ? "" : "No longer asked.")}</span>{heard ? <span className="ask-heard">{heard}</span> : null}</p>
      )}
      {open && round.listening ? <p className="ask-listening"><span className="ask-dot" aria-hidden="true" />Your agent is waiting for your answer</p> : null}
    </div>
  );
}

/** A reference's frame strips stepped through once at 12 frames a second while it plays; pauses if hidden or reduced motion. */
function StripPlayer({ id, strips, plays, onEnd }) {
  const [step, setStep] = useState(0);
  useEffect(() => {
    setStep(0);
    if (!plays) return undefined;
    if (window.document?.hidden || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) { onEnd(); return undefined; }
    const total = strips.length * STRIP_FRAMES;
    let at = 0;
    const onVisibility = () => { if (window.document?.hidden) { clearInterval(timer); onEnd(); } };
    window.document?.addEventListener("visibilitychange", onVisibility);
    const timer = setInterval(() => {
      if (window.document?.hidden) { clearInterval(timer); onEnd(); return; }
      at += 1;
      if (at >= total) { clearInterval(timer); onEnd(); return; }
      setStep(at);
    }, 1000 / STRIP_FPS);
    return () => { clearInterval(timer); window.document?.removeEventListener("visibilitychange", onVisibility); };
  }, [plays]);
  if (!plays) return null;
  const strip = strips[Math.floor(step / STRIP_FRAMES)];
  return <span className="ask-strip" aria-hidden="true" style={{ backgroundImage: `url("${refUrl("strip", id, strip)}")`, backgroundPosition: `${((step % STRIP_FRAMES) / (STRIP_FRAMES - 1)) * 100}% 0` }} />;
}

/**
 * One option with a clip: its picture (a stretch of the video at its middle frame, a reference's
 * thumbnail, or a mark for a song), still and muted; play on it plays that one with its sound.
 * Under it the letter and name as chips and its "Pick" button (the letter keys reach it).
 */
function ClipTile({ projectId, option, index, open, chosen, recommended, plays, onToggle, onEnd, onPick, media, buttons }) {
  const clip = option.clip;
  const keep = (element) => { if (element) media.current.set(option.letter, element); else media.current.delete(option.letter); };
  // The radio edit (agent/radio.mjs): audio only, and blind: no recommendation and no summary until the pick.
  const radio = clip?.kind === "radio";
  const sound = clip?.kind === "song" || clip?.media === "sound" || radio;
  const playable = clip && (clip.kind !== "stretch" || clip.ready) && (!radio || clip.ready) && (clip.kind !== "ref" || sound || clip.strips?.length);
  if (radio) recommended = false;
  let picture = null;
  if (radio) {
    picture = clip.ready ? (<>
      <svg className="ask-wave" viewBox="0 0 40 16" aria-hidden="true" focusable="false">{[3, 9, 5, 13, 7, 11, 4, 8].map((h, i) => <rect key={i} x={2 + i * 5} y={8 - h / 2} width="2" height={h} />)}</svg>
      <audio ref={keep} src={clipUrl(projectId, clip.file)} preload="metadata" onEnded={onEnd} />
    </>) : <span className="try-missing">{clip.error ? "Could not be made" : "Making it"}</span>;
  } else if (clip?.kind === "stretch") {
    picture = clip.ready ? (
      <video ref={keep} src={clipUrl(projectId, clip.file)} muted playsInline preload="metadata" aria-hidden="true"
        onLoadedMetadata={(event) => { if (event.currentTarget.dataset.started !== "1") event.currentTarget.currentTime = (event.currentTarget.duration || 0) / 2; }}
        onEnded={onEnd} />
    ) : <span className="try-missing">{clip.error ? "Could not be made" : "Making it"}</span>;
  } else if (clip?.kind === "ref") {
    picture = (<>
      <img src={refUrl("thumb", clip.ref)} alt="" loading="lazy" onError={(event) => { event.currentTarget.hidden = true; }} />
      {sound ? <audio ref={keep} src={refUrl("sound", clip.ref)} preload="none" onEnded={onEnd} /> : clip.strips?.length ? <StripPlayer id={clip.ref} strips={clip.strips} plays={plays} onEnd={onEnd} /> : null}
    </>);
  } else if (clip?.kind === "song") {
    picture = (<>
      <svg className="ask-wave" viewBox="0 0 40 16" aria-hidden="true" focusable="false">{[3, 9, 5, 13, 7, 11, 4, 8].map((h, i) => <rect key={i} x={2 + i * 5} y={8 - h / 2} width="2" height={h} />)}</svg>
      <audio ref={keep} src={refUrl("song", clip.song)} preload="none" onEnded={onEnd} />
    </>);
  } else picture = <span className="ask-tile-words">{option.name}</span>;
  return (
    <li className={`ask-tile${chosen ? " chosen" : ""}${recommended ? " recommended" : ""}${plays ? " playing" : ""}`} style={{ "--i": index }}>
      <div className={`ask-media kind-${clip?.kind ?? "words"}`}>
        {picture}
        {playable ? (
          <button type="button" className="try-play" aria-pressed={plays} onClick={onToggle}
            aria-label={`${plays ? "Pause" : "Play"} ${option.letter}: ${option.name}${sound || clip.kind === "stretch" ? ", with sound" : ""}`}>
            <PlayIcon playing={plays} />
          </button>
        ) : null}
      </div>
      <div className="ask-tile-foot">
        <span className="ui-chip ask-tile-letter" aria-hidden="true">{chosen ? <Icon name="check" /> : option.letter}</span>
        <span className="ui-chip ask-tile-name" title={radio ? option.name : option.detail ?? option.name}>{option.name}</span>
        {recommended ? <span className="ask-rec">Recommended</span> : null}
        <button type="button" className="ask-tile-pick" aria-disabled={open ? undefined : true} tabIndex={open ? undefined : -1} aria-pressed={chosen}
          ref={(element) => { if (element) buttons.current.set(option.letter, element); else buttons.current.delete(option.letter); }}
          aria-label={`Pick ${option.letter}: ${option.name}${recommended ? ", recommended" : ""}${option.detail && !radio ? `. ${option.detail}` : ""}`} onClick={onPick}>
          {chosen ? "Picked" : `Pick ${option.letter}`}
        </button>
      </div>
    </li>
  );
}
