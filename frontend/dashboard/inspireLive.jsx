// Live and simple views for the Inspire screen (F3) plus the stage's ReferenceFrame:
// - ReferenceFrame: reference being read beside the video while follow-agent is on
// - WatchView: full-screen live reading view (video cuts/motion or sound waveform/loudness)
// - IdeasView: agent-extracted ideas waiting for pick/allow/hold
// Also exports shared Inspire display primitives (thumbUrl, Ticks, Shades, Thumb, Wave).
import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { act } from "./api.js";
import { AgentMark } from "./agentMark.jsx";
import { agentBy } from "./agentLabels.js";
import { ResolveImage } from "./resolve.jsx";
import { asciiCells } from "./resolveCells.js";
import {
  clockWords, filmCells, ideaFrames, ideasSummary, ideaTimeWords,
  readingSounds, soFarWords, soundDetail, stepStates, ticks, watchSentence,
} from "./inspireView.js";

// The tall thumbnail of a Short gets its own address: the route is cached for good, so the same
// address would keep showing the wide picture fetched before.
export const thumbUrl = (id, ref) => `/api/dashboard/inspire/thumb/${encodeURIComponent(id.slice(3))}${ref?.vertical ? "?v=tall" : ""}`;
const stripUrl = (id, file) => `/api/dashboard/inspire/strip/${encodeURIComponent(id.slice(3))}/${encodeURIComponent(file)}`;

/** The cut ticks under a picture; beat-matched cuts in orange when `beats` is on. */
export function Ticks({ numbers, beats = false, className = "" }) {
  const marks = ticks(numbers);
  return (
    <span className={`insp-ticks ${className}`} aria-hidden="true">
      {marks.map((mark, index) => (
        <span key={index} className={`insp-tick${beats && mark.beat ? " beat" : ""}`} style={{ left: `${mark.x * 100}%` }} />
      ))}
    </span>
  );
}

/** Text shades where no picture is (yet): a search still running, or no thumbnail. */
export function Shades({ seed }) {
  return (
    <span className="resolve-ascii" aria-hidden="true">
      {asciiCells(seed).map((row, r) => <span key={r} className="resolve-row">{row.map(({ char }, c) => <span key={c}>{char}</span>)}</span>)}
    </span>
  );
}

export function Thumb({ tile }) {
  if (!tile?.id) return <span className="insp-thumb empty" aria-hidden="true"><Shades seed={tile?.key ?? "empty"} /></span>;
  return (
    <span className={`insp-thumb${tile.ref?.vertical ? " vertical" : ""}`}>
      {tile.ref?.thumb ? <ResolveImage src={thumbUrl(tile.id, tile.ref)} alt="" draggable={false} /> : <Shades seed={tile.id} />}
    </span>
  );
}

/** Bars from a sound's peaks (0 to 1); the played part in the accent, the peak marked. */
export function Wave({ peaks, played = 0, peak = null, className = "", label = "" }) {
  const count = peaks?.length ?? 0;
  return (
    <svg className={`insp-wave ${className}`} viewBox={`0 0 ${Math.max(1, count)} 2`} preserveAspectRatio="none" role={label ? "img" : undefined}
      aria-label={label || undefined} aria-hidden={label ? undefined : "true"}>
      <line x1="0" x2={count} y1="1" y2="1" className="insp-wave-base" vectorEffect="non-scaling-stroke" />
      {(peaks ?? []).map((value, index) => {
        const h = Math.max(0.04, Math.min(1, value)) * 0.95;
        return <rect key={index} x={index + 0.2} width="0.6" y={1 - h} height={h * 2} className={(index + 0.5) / count <= played ? "on" : ""} />;
      })}
      {peak != null ? <line x1={peak * count} x2={peak * count} y1="0" y2="2" className="insp-wave-peak" vectorEffect="non-scaling-stroke" /> : null}
    </svg>
  );
}

/** One frame of a strip (6 frames side by side in one JPEG), as a picture cropped to it. */
function StripFrame({ id, file, frame = 3, className = "", label = "", height = 0 }) {
  const position = height ? `${-frame * height * (240 / 130)}px 0` : `${(frame / 5) * 100}% 0`;
  return (
    <span className={`iv-frame ${className}`} role={label ? "img" : undefined} aria-label={label || undefined} aria-hidden={label ? undefined : "true"}
      style={{ backgroundImage: `url("${stripUrl(id, file)}")`, backgroundPosition: position }} />
  );
}

/** The flow arrows and the text Vision read, drawn over the live frame (fractions of the picture). */
function LiveMarks({ live }) {
  const flow = live?.flow;
  const arrows = [];
  if (flow) {
    for (let row = 0; row < flow.rows; row += 1) {
      for (let col = 0; col < flow.cols; col += 1) {
        const index = row * flow.cols + col;
        const x = (col + 0.5) / flow.cols, y = (row + 0.5) / flow.rows;
        const dx = Math.max(-0.08, Math.min(0.08, flow.u[index] * 6)), dy = Math.max(-0.12, Math.min(0.12, flow.v[index] * 6));
        arrows.push({ key: index, x, y, dx, dy });
      }
    }
  }
  return (
    <svg className="iv-marks" viewBox="0 0 1 1" preserveAspectRatio="none" aria-hidden="true">
      {arrows.map((arrow) => (
        <g key={arrow.key}>
          <line x1={arrow.x} y1={arrow.y} x2={arrow.x + arrow.dx} y2={arrow.y + arrow.dy} className="iv-arrow" vectorEffect="non-scaling-stroke" />
          <circle cx={arrow.x + arrow.dx} cy={arrow.y + arrow.dy} r="0.004" className="iv-tip" />
        </g>
      ))}
      {(live?.text ?? []).map((line, index) => (
        <rect key={index} x={line.box[0]} y={line.box[1]} width={line.box[2]} height={line.box[3]} className="iv-textbox" vectorEffect="non-scaling-stroke" />
      ))}
    </svg>
  );
}

/** The agent's mark and two lines: what it does, and why. */
function Head({ agent, title, sub, still, state, mood }) {
  return (
    <header className="iv-head">
      {agent.color ? <AgentMark color={agent.color} state={state ?? mood} size={44} still={still} /> : null}
      <span className="iv-head-words">
        <h2 className="iv-title">{title}</h2>
        <span className="iv-sub">{sub}</span>
      </span>
    </header>
  );
}

/** Numbered progress steps shared by WatchView for both video and sound references. */
function WatchSteps({ steps }) {
  return (
    <ol className="iv-steps" aria-label="steps">
      {steps.map((step, index) => (
        <li key={step.name} className={`iv-step ${step.state}`} aria-current={step.state === "now" ? "step" : undefined}>
          <span className="iv-step-mark" aria-hidden="true">{step.state === "done" ? "✓" : index + 1}</span>{step.name}
          <span className="sr-only">{step.state === "done" ? ", done" : step.state === "now" ? ", now" : ""}</span>
        </li>
      ))}
    </ol>
  );
}

/** Seconds of a reference being read: from its cuts so far, the live frame, else what its page says. */
const readSeconds = (ref, live) => ref.partial?.seconds || live?.seconds || ref.duration || 0;

/** The frame kino measures now with its arrows and the time, else the reference's small picture. */
function ReadPicture({ ref_: ref, live }) {
  return (
    <div className="iv-stage">
      {live?.image ? <img className="iv-picture" src={live.image} alt={`The frame kino is measuring, at ${clockWords(live.t)}`} />
        : ref.thumb ? <img className="iv-picture dim" src={thumbUrl(ref.id, ref)} alt="" /> : <span className="iv-picture empty"><Shades seed={ref.id} /></span>}
      {live ? <LiveMarks live={live} /> : null}
      {live ? <span className="iv-time" aria-hidden="true">{clockWords(live.t)}</span> : null}
    </div>
  );
}

/** A reference's length as a line: how far the reading is, and a tick for every cut found so far. */
function ReadLine({ ref_: ref, live }) {
  const partial = ref.partial ?? null;
  const seconds = readSeconds(ref, live);
  const read = ref.phase === "reading motion and text" && live ? live.t / Math.max(1, seconds) : ref.phase === "keeping frame strips" ? 1 : 0;
  return (
    <div className="iv-line" aria-label={partial ? `${partial.cuts.length} cuts found in ${clockWords(seconds)}` : "cuts not found yet"} role="img">
      <span className="iv-read" style={{ width: `${Math.min(1, read) * 100}%` }} />
      {(partial?.cuts ?? []).map((time, index) => <span key={index} className={`iv-cut${partial.onBeat?.[index] ? " beat" : ""}`} style={{ left: `${(time / Math.max(1, seconds)) * 100}%` }} />)}
      {read > 0 && read < 1 ? <span className="iv-head-line" style={{ left: `${read * 100}%` }} /> : null}
    </div>
  );
}

/**
 * Puts the height of the stage grid's frame row on the grid as --row-h (stage.css sizes the two
 * frames from it, so they fill the row and everything under them keeps their two edges).
 */
function useRowHeight(ref) {
  useLayoutEffect(() => {
    const element = ref.current;
    const grid = element?.parentElement;
    if (!element || !grid) return undefined;
    const measure = () => {
      const height = `${element.clientHeight}px`;
      if (grid.style.getPropertyValue("--row-h") !== height) grid.style.setProperty("--row-h", height);
    };
    measure();
    let frame = 0;
    const observer = new ResizeObserver(() => { cancelAnimationFrame(frame); frame = requestAnimationFrame(measure); });
    observer.observe(element);
    return () => { cancelAnimationFrame(frame); observer.disconnect(); grid.style.removeProperty("--row-h"); };
  }, [ref]);
}

/**
 * The reference being read, beside your video on the stage (Dashboard.jsx, while the screen
 * follows the agent): the frame kino measures now, its cuts so far under it, then its name, its
 * length and "All found" for the Inspire page. A sound shows waveforms and the search's words.
 */
export function ReferenceFrame({ reference: ref, live, inspire, onAll }) {
  const sectionRef = useRef(null);
  useRowHeight(sectionRef);
  if (ref.kind === "sound") {
    const { words, count, rows } = readingSounds(inspire, ref.id);
    return (
      <section ref={sectionRef} className="ref-frame ref-sound" aria-label={`The sound being read: ${ref.title}`}>
        <div className="ref-fit">
          <ol className="ref-sounds" aria-label="Sounds found">
            {rows.map((row) => (
              <li key={row.id} className={`ref-sound-row${row.now ? " now" : ""}`} aria-current={row.now ? "true" : undefined}>
                <span className="ref-sound-words">
                  <span className="ref-sound-title" title={row.title}>{row.title}</span>
                  <span className="ref-length">{row.length}</span>
                  {row.now ? <span className="ref-sound-chip">Reading</span> : null}
                </span>
                {row.peaks.length ? <Wave peaks={row.peaks} label={`${row.title}: waveform`} /> : <span className="ref-sound-flat" aria-hidden="true" />}
              </li>
            ))}
          </ol>
          <p className="ref-caption">
            <span className="ref-title" title={words}>{words}</span>
            <span className="ref-length">{count}</span>
            <button type="button" className="insp-btn" onClick={onAll}>All found</button>
          </p>
        </div>
      </section>
    );
  }
  return (
    <section ref={sectionRef} className="ref-frame" aria-label={`The reference being studied: ${ref.title}`}>
      <div className="ref-fit">
        <ReadPicture ref_={ref} live={live} />
        <ReadLine ref_={ref} live={live} />
        <p className="ref-caption">
          <span className="ref-title" title={ref.title}>{ref.title}</span>
          <span className="ref-length">{clockWords(readSeconds(ref, live))}</span>
          <button type="button" className="insp-btn" onClick={onAll}>All found</button>
        </p>
      </div>
    </section>
  );
}

function soundSteps(ref) {
  const hasSound = Boolean(ref?.sound);
  const phase = String(ref?.phase ?? "").toLowerCase();
  const stage = hasSound ? 2 : /loud|peak|level/.test(phase) ? 2 : /wave|sound|read|measur/.test(phase) ? 1 : 0;
  return ["audio", "waveform", "peak and loudness"].map((name, index) => ({
    name,
    state: index < stage ? "done" : index === stage ? "now" : "next",
  }));
}

/** A reference being read: video shows the live frame and cuts; sound shows waveforms and listening steps. */
export function WatchView({ data, ref_: ref, live, onBack, onFull, still }) {
  const sectionRef = useRef(null);
  useEffect(() => { sectionRef.current?.focus(); }, []);
  const looking = data?.inspire?.looking?.id === ref.id ? data.inspire.looking.by : null;
  const agent = looking ? agentBy(data, looking) : { name: "kino", color: null };
  const isSound = ref.kind === "sound";
  const onKeyDown = (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Escape") { event.preventDefault(); onBack(); }
  };
  if (isSound) {
    const steps = soundSteps(ref);
    const { words, rows } = readingSounds(data?.inspire, ref.id);
    const sound = ref.sound ?? null;
    const seconds = sound?.length ?? ref.duration ?? 0;
    const peak = sound && seconds ? Math.min(1, Math.max(0, (sound.peakAt ?? 0) / seconds)) : null;
    const facts = soundDetail(ref).filter(([, value]) => value && value !== "not read");
    return (
      <section ref={sectionRef} className="screen inspire iv iv-sound" tabIndex={-1} aria-labelledby="iv-watch-title" onKeyDown={onKeyDown}>
        <div className="iv-body">
          <Head agent={agent} still={still} state="look" title={<span id="iv-watch-title">{agent.label ?? agent.name} is listening to "{ref.title}"</span>}
            sub={words ? `found for "${words}", measuring its waveform and loudness for your video` : "measuring its waveform, peak and loudness for your video"} />
          <WatchSteps steps={steps} />
          <div className="insp-bigwave iv-wave-box">
            {sound?.peaks?.length ? (
              <>
                <Wave peaks={sound.peaks} peak={peak} label={`${ref.title}: waveform`} />
                <p className="insp-axis"><span>0:00</span><span>{clockWords(seconds)}</span></p>
              </>
            ) : (
              <div className="iv-wave-wait" role="status">
                <span className="iv-wave-flat" aria-hidden="true" />
                <span>Listening for the hit and reading the waveform…</span>
              </div>
            )}
          </div>
          <p className="iv-sentence"><span className="iv-arrow-mark" aria-hidden="true">→</span> {sound?.peaks?.length ? "Waveform measured. Checking peak timing and loudness." : "Reading the sound file and mapping its waveform."}</p>
          {facts.length ? (
            <p className="iv-sofar">{facts.map(([label, value]) => <span key={label} className="iv-chip">{label}: {value}</span>)}</p>
          ) : null}
          {rows.length > 1 ? (
            <ol className="iv-sound-list" aria-label="Sounds found">
              {rows.map((row) => (
                <li key={row.id} className={`iv-sound-row${row.now ? " now" : ""}`} aria-current={row.now ? "true" : undefined}>
                  <span className="iv-sound-title" title={row.title}>{row.title}</span>
                  <span className="iv-sound-wave">
                    {row.peaks.length ? <Wave peaks={row.peaks} label={`${row.title}: waveform`} /> : <span className="iv-wave-flat" aria-hidden="true" />}
                  </span>
                  <span className="insp-len">{row.length}</span>
                  {row.now ? <span className="iv-sound-chip">Listening</span> : null}
                </li>
              ))}
            </ol>
          ) : null}
        </div>
        <nav className="insp-keyline" aria-label="Inspire views">
          <button type="button" className="insp-btn" onClick={onFull}>All found</button>
        </nav>
      </section>
    );
  }
  const steps = stepStates(ref.phase);
  const partial = ref.partial ?? null;
  const seconds = readSeconds(ref, live);
  return (
    <section ref={sectionRef} className="screen inspire iv" tabIndex={-1} aria-labelledby="iv-watch-title" onKeyDown={onKeyDown}>
      <div className="iv-body">
        <Head agent={agent} still={still} state="look" title={<span id="iv-watch-title">{agent.label ?? agent.name} is watching "{ref.title}"</span>} sub="to learn how it is edited, so your video can borrow the style" />
        <WatchSteps steps={steps} />
        <ReadPicture ref_={ref} live={live} />
        <p className="iv-sentence"><span className="iv-arrow-mark" aria-hidden="true">→</span> {watchSentence(ref.phase, live)}</p>
        <ReadLine ref_={ref} live={live} />
        <p className="iv-line-words"><span>0:00</span><span>each tick is a cut{partial?.onBeat ? ", orange ones land on the beat" : ""}</span><span>{clockWords(seconds)}</span></p>
        {soFarWords(partial).length ? (
          <p className="iv-sofar"><span className="faint">so far</span>{soFarWords(partial).map((line) => <span key={line} className="iv-chip">{line}</span>)}</p>
        ) : null}
      </div>
      <nav className="insp-keyline" aria-label="Inspire views">
        <button type="button" className="insp-btn" onClick={onFull}>All found</button>
      </nav>
    </section>
  );
}

/**
 * The ideas an agent took from a reference: their video with the picked parts marked, one card
 * per idea (what happens, why it is good, what it becomes in your video) with an on/off switch,
 * where each goes in your video, and one answer: a allow, d not yet, n a note to go with it.
 */
export function IdeasView({ data, ideas, projectId, onBack, onFull, say, keysRef }) {
  const sectionRef = useRef(null);
  const noteRef = useRef(null);
  const [note, setNote] = useState(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => { sectionRef.current?.focus(); }, []);
  const agent = agentBy(data, ideas.by);
  const seconds = ideas.seconds || 1;
  const cells = filmCells(ideas.strips, seconds);
  const all = [...ideas.take, ...ideas.skip];
  const summary = ideasSummary(ideas);
  const scenes = data?.record?.document?.scenes ?? [];
  const yours = scenes.reduce((sum, scene) => sum + (Number(scene.duration) || 0), 0);
  const placed = ideas.take.filter((idea) => idea.place && yours > 0);

  const act_ = async (input, done) => {
    if (busy) return;
    if (!projectId) { say("Open or start a video first.", true); return; }
    setBusy(true);
    try {
      const reply = await act("library", { project: projectId, topic: "inspire", ...input });
      if (reply?.isError) say(reply.text ?? "That did not work.", true); else if (done) say(done(reply));
    } catch (error) { say(error.message, true); }
    finally { setBusy(false); }
  };
  const toggle = (n) => act_({ name: `idea ${n}` });
  const answer = (what) => act_({ name: `${what} ideas`, ...(note?.trim() ? { note: note.trim() } : {}) }, (reply) => { setNote(null); return reply.text; });
  useEffect(() => {
    if (!keysRef || ideas.status !== "waiting") return undefined;
    keysRef.current = (what) => answer(what);
    return () => { keysRef.current = null; };
  });

  const open = ideas.status === "waiting";
  const onKeyDown = (event) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (open && event.target === noteRef.current) {
      if (event.key === "Escape") { event.preventDefault(); setNote(null); sectionRef.current?.focus(); }
      else if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); answer("allow"); }
      return;
    }
    if (event.key === "Escape") { event.preventDefault(); onBack(); }
  };

  return (
    <section ref={sectionRef} className="screen inspire iv ii" tabIndex={-1} aria-labelledby="ii-title" onKeyDown={onKeyDown}>
      <div className="iv-body ii-body">
        <Head agent={agent} state={open ? "wait" : "idle"} title={<span id="ii-title">{agent.name} found {ideas.take.length} idea{ideas.take.length === 1 ? "" : "s"} in "{ideas.title}". which should it use?</span>}
          sub={open ? <>The <span className="ii-orange">marked</span> parts of their video are the ideas. Turn each one on or off, then allow.</>
            : <>The <span className="ii-orange">marked</span> parts of their video are the ideas you {ideas.status === "allowed" ? "allowed" : "held"}.</>} />

        <div className="ii-theirs">
          <p className="ii-label"><strong>their video</strong><span className="faint">{clockWords(seconds)}</span></p>
          <div className="ii-film">
            {cells.length ? cells.map((cell) => (
              <span key={cell.file} className="ii-cell" style={{ left: `${cell.x * 100}%`, width: `${cell.w * 100}%` }}><StripFrame id={ideas.ref} file={cell.file} height={64} /></span>
            )) : ideas.thumb ? <img className="ii-thumb" src={thumbUrl(ideas.ref, data?.inspire?.refs?.[ideas.ref])} alt="" /> : null}
            {ideas.take.map((idea) => {
              const end = idea.to ?? idea.from + 0.5;
              return (
                <span key={idea.n} className={`ii-span${idea.on ? "" : " off"}`} style={{ left: `${(idea.from / seconds) * 100}%`, width: `max(18px, ${((end - idea.from) / seconds) * 100}%)` }} aria-hidden="true">
                  <span className="ii-num">{idea.n}</span>
                </span>
              );
            })}
          </div>
        </div>

        <ol className="ii-cards" aria-label="ideas">
          {ideas.take.map((idea) => {
            const frames = ideaFrames(ideas.strips, idea);
            return (
              <li key={idea.n} className={`ii-card${idea.on ? " on" : ""}`}>
                <p className="ii-card-head"><span className="ii-num big" aria-hidden="true">{idea.n}</span>
                  <span><strong className="ii-card-title">{idea.title}</strong><span className="ii-when">their video, {ideaTimeWords(idea)}</span></span></p>
                {frames.length ? <span className="ii-frames">{frames.map((frame, index) => <StripFrame key={index} id={ideas.ref} file={frame.file} frame={frame.frame} />)}</span> : null}
                <dl className="ii-words">
                  <dt>what happens</dt><dd>{idea.what}</dd>
                  <dt>why it's good</dt><dd>{idea.why}</dd>
                  <dt className="ii-yours">in your video</dt><dd className="ii-yours">{idea.use}</dd>
                </dl>
                <button type="button" role="switch" aria-checked={idea.on} className="ii-switch" onClick={() => toggle(idea.n)} disabled={busy || !open}>
                  <span className="ii-box" aria-hidden="true">{idea.on ? "✓" : ""}</span>
                  <span className="ii-switch-word">{idea.on ? "use this" : "not using"}</span>
                </button>
              </li>
            );
          })}
        </ol>

        {placed.length ? (
          <div className="ii-yourvideo">
            <p className="ii-label"><strong>your video</strong><span className="faint">where each idea goes</span><span className="faint">{clockWords(yours)}</span></p>
            <div className="ii-track">
              {placed.map((idea) => {
                const end = idea.place.to ?? idea.place.at + 1;
                return (
                  <span key={idea.n} className={`ii-slot${idea.on ? "" : " off"}${idea.place.at / yours > 0.7 ? " end" : ""}`} style={{ left: `${Math.min(1, idea.place.at / yours) * 100}%`, width: `${Math.max(0.01, Math.min(1, (end - idea.place.at) / yours)) * 100}%` }}>
                    <span className="ii-num">{idea.n}</span><span className="ii-slot-word">{idea.title}</span>
                  </span>
                );
              })}
            </div>
          </div>
        ) : null}

        {!open ? (
          <div className={`ii-done${ideas.status === "held" ? " held" : ""}`} role="status">
            <strong>{ideas.status === "allowed" ? `allowed ${summary.on} idea${summary.on === 1 ? "" : "s"}` : "not yet"}</strong>
            <span>{ideas.status === "allowed" ? `${agent.name} adds ${all.filter((idea) => idea.on).map((idea) => idea.n).join(", ")} to the brief and plans them, on its next call.` : `${agent.name} hears it on its next call and can propose again.`}{ideas.note ? ` your note: "${ideas.note}"` : ""}</span>
          </div>
        ) : null}
        {open ? <div className="ii-answer" role="group" aria-label="your answer">
          <span className="ii-answer-words">
            <strong>{summary.line}</strong>
            {ideas.skip.length ? (
              <span className="ii-skipped">skipped by {agent.name}: {ideas.skip.map((idea, index) => (
                <React.Fragment key={idea.n}>{index ? "; " : ""}
                  <button type="button" role="switch" aria-checked={idea.on} className={`tb ii-skip${idea.on ? " on" : ""}`} onClick={() => toggle(idea.n)} disabled={busy}>
                    {idea.on ? "✓ " : ""}{idea.title}</button> ({idea.why})
                </React.Fragment>
              ))}</span>
            ) : null}
            {note !== null ? (
              <label className="ii-note">note to {agent.name}
                <input ref={noteRef} value={note} maxLength={300} onChange={(event) => setNote(event.target.value)} placeholder="sent with your answer" spellCheck />
              </label>
            ) : null}
          </span>
          <button type="button" className="ii-allow" onClick={() => answer("allow")} disabled={busy || !summary.on}>allow: add to the brief and plan</button>
          <button type="button" className="ii-button" onClick={() => answer("hold")} disabled={busy}>not yet</button>
          <button type="button" className="ii-button" onClick={() => { setNote((value) => value ?? ""); setTimeout(() => noteRef.current?.focus(), 0); }}>note</button>
        </div> : null}
      </div>
      <nav className="insp-keyline" aria-label="Inspire views">
        <button type="button" className="insp-btn" onClick={onFull}>All found</button>
      </nav>
    </section>
  );
}
