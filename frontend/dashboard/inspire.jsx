// The inspire screen (F3): edits on YouTube that an agent or you searched for, each measured by
// kino for its cuts (backend/inspire.mjs). Opens on the simplest thing that matters now (IdeasView
// or WatchView in inspireLive.jsx), else the full breakdown below: search and kinds, picked hero,
// boards as chips, and found videos, music, or sounds with a shared audio player bar.
import React, { useEffect, useMemo, useRef, useState } from "react";
import "./inspire.css";
import { act, referenceClipUrl } from "./api.js";
import { AgentMark } from "./agentMark.jsx";
import { theAgent } from "./agentLabels.js";
import { IdeasView, ReferenceFrame, Thumb, Ticks, WatchView, Wave } from "./inspireLive.jsx";
import {
  BOARD_LIMIT, SHOW_OPTIONS, SORT_OPTIONS, SOUND_CATEGORIES, arrange, boardRows, boardTiles, clockWords, factRows, filterBoards,
  kindCounts, musicOrder, searcher, seekTime, shelves, songPlayhead, songSeek, soundDetail, soundNote, soundRow, soundtrackRows,
  tileChips, tileLabel, tileWords, tiles, viewWords,
} from "./inspireView.js";

export { ReferenceFrame };

const soundUrl = (id) => `/api/dashboard/inspire/sound/${encodeURIComponent(id.slice(3))}`;
const songUrl = (key) => `/api/dashboard/inspire/song/${encodeURIComponent(key)}`;
const songPlayerId = (row) => `song:${row.key}`;

const ICONS = {
  search: "M7 12a5 5 0 1 0 0-10 5 5 0 0 0 0 10zm3.5-1.5L14 14",
  x: "M4 4l8 8M12 4l-8 8",
  star: "M8 1.8l1.9 3.9 4.3.6-3.1 3 .7 4.3L8 11.6l-3.8 2 .7-4.3-3.1-3 4.3-.6z",
  open: "M9 2h5v5M14 2L7.5 8.5M12 9.5V14H2V4h4.5",
  play: "M5 3l8 5-8 5z",
  pause: "M5 3v10M11 3v10",
  loop: "M3 7V5.5A1.5 1.5 0 0 1 4.5 4H12l-2-2M13 9v1.5a1.5 1.5 0 0 1-1.5 1.5H4l2 2",
  send: "M14 2L7 9M14 2l-4.5 12-2.5-5-5-2.5z",
  rows: "M2.5 3.5h11v3h-11zM2.5 9.5h11v3h-11z",
  grid: "M2.5 2.5h4.5v4.5H2.5zM9 2.5h4.5v4.5H9zM2.5 9h4.5v4.5H2.5zM9 9h4.5v4.5H9z",
  film: "M2.5 3h11v10h-11zM5 3v10M11 3v10",
  tall: "M5 1.5h6v13H5zM7 12.5h2",
  note: "M6 12V3l7-1.5v9M6 12a2 2 0 1 1-4 0 2 2 0 0 1 4 0zM13 10.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0z",
  wave: "M2 8h1M4.5 5v6M7 3v10M9.5 6v4M12 4.5v7M14 8h0",
  copy: "M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3",
  fit: "M2.5 2.5h11v11h-11zM5.5 8h5M8.5 6l2 2-2 2",
  retry: "M13 8a5 5 0 1 1-1.5-3.5M13 2.5v3h-3",
  eye: "M1.5 8s2.5-4.5 6.5-4.5 6.5 4.5 6.5 4.5-2.5 4.5-6.5 4.5S1.5 8 1.5 8zM8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z",
  sort: "M5 2.5v11M2.5 11l2.5 2.5L7.5 11M11 13.5v-11M8.5 5L11 2.5 13.5 5",
  arrow: "M2.5 8h11M9 3.5L13.5 8 9 12.5",
  check: "M3 8.5l3 3 7-7",
};

function Icon({ name, filled = false }) {
  return (
    <svg className={`insp-icon${filled ? " filled" : ""}`} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path d={ICONS[name]} />
    </svg>
  );
}

/** The player's waveform as a seek bar: click or drag to jump, the arrow keys skip 5 s. */
function SeekWave({ peaks, t, seconds, title, onSeek }) {
  const played = seconds ? Math.min(1, t / seconds) : 0;
  const jump = (event) => {
    const box = event.currentTarget.getBoundingClientRect();
    onSeek(seekTime(event.clientX - box.left, box.width, seconds));
  };
  const keys = { ArrowLeft: -5, ArrowRight: 5, Home: -Infinity, End: Infinity };
  return (
    <div className={`insp-seek${seconds ? "" : " off"}`} role="slider" tabIndex={seconds ? 0 : -1} aria-label={`${title}: position`}
      aria-valuemin={0} aria-valuemax={Math.round(seconds)} aria-valuenow={Math.round(t)} aria-valuetext={clockWords(t)}
      onPointerDown={(event) => { if (!seconds) return; event.currentTarget.setPointerCapture(event.pointerId); jump(event); }}
      onPointerMove={(event) => { if (event.currentTarget.hasPointerCapture(event.pointerId)) jump(event); }}
      onKeyDown={(event) => {
        if (!(event.key in keys) || !seconds) return;
        event.preventDefault();
        event.stopPropagation();
        onSeek(Math.max(0, Math.min(seconds - 0.1, t + keys[event.key])));
      }}>
      <Wave peaks={peaks} played={played} />
      <span className="insp-seek-head" style={{ left: `${played * 100}%` }} aria-hidden="true" />
    </div>
  );
}

const CATEGORY_SHAPES = {
  whooshes: (x) => Math.exp(-((x - 0.55) ** 2) / 0.04),
  impacts: (x) => Math.exp(-x * 6),
  risers: (x) => x ** 2,
  ticks: (x) => ([0.05, 0.4, 0.75].some((at) => Math.abs(x - at) < 0.02) ? 0.9 : 0.05),
  ambience: (x) => 0.35 + 0.1 * Math.sin(x * 40),
};
const categoryPeaks = (name) => Array.from({ length: 28 }, (_, index) => {
  const x = index / 27;
  return Math.max(0.05, CATEGORY_SHAPES[name](x) * (0.75 + 0.25 * Math.abs(Math.sin(index * 2.3))));
});

function Menu({ label, value, options, onChange, icon }) {
  return (
    <label className="insp-menu" title={label}>
      <Icon name={icon} />
      <span className="sr-only">{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value)}>
        {options.map(([key, words]) => <option key={key} value={key}>{words}</option>)}
      </select>
    </label>
  );
}

function EmptyState({ title, sub, hasProject, onBack }) {
  return (
    <div className="insp-empty">
      <p className="insp-empty-title">{title}</p>
      <p className="insp-empty-sub">{sub}</p>
      {!hasProject && onBack ? <button type="button" className="insp-btn" onClick={onBack}>Back to stage</button> : null}
    </div>
  );
}

function AudioPlayerBar({ title, peaks, t, seconds, playing, loop, onToggle, onSeek, onToggleLoop }) {
  return (
    <div className="insp-player" role="group" aria-label="player">
      <button type="button" className={`insp-play big${playing ? " on" : ""}`} onClick={onToggle}
        aria-label={playing ? "pause" : "play"} title={playing ? "Pause" : "Play"}><Icon name={playing ? "pause" : "play"} /></button>
      <span className="insp-player-title">{title}</span>
      <SeekWave peaks={peaks} t={t} seconds={seconds} title={title} onSeek={onSeek} />
      <span className="insp-player-time">{clockWords(t)} / {clockWords(seconds)}</span>
      <button type="button" className={`insp-ibtn${loop ? " on" : ""}`} aria-pressed={loop} onClick={onToggleLoop} aria-label="loop" title="Loop"><Icon name="loop" /></button>
    </div>
  );
}

/**
 * F3: the ideas waiting for you, else the reference being read, else the full breakdown. `keysRef`
 * gets the waiting ideas' answer (allow or hold), so the top bar's a reaches it.
 */
export function InspireScreen({ data, projectId, now, onBack, say, keysRef, still }) {
  const inspire = data?.inspire ?? null;
  const [full, setFull] = useState(false);
  const [kept, setKept] = useState(null);
  const latest = inspire?.ideas ?? null;
  useEffect(() => { if (latest?.status === "waiting") setKept(latest.id); }, [latest?.id, latest?.status]);
  const ideas = latest && (latest.status === "waiting" || latest.id === kept) ? latest : null;
  const runningId = inspire?.queue?.running ?? null;
  const running = runningId ? inspire?.refs?.[runningId] ?? null : null;
  const simple = !full && (ideas || running);
  if (!simple) return <Breakdown data={data} projectId={projectId} now={now} onBack={onBack} say={say} onSimple={ideas || running ? () => setFull(false) : null} />;
  if (ideas) return <IdeasView data={data} ideas={ideas} projectId={projectId} onBack={onBack} onFull={() => setFull(true)} say={say} keysRef={keysRef} />;
  return <WatchView data={data} ref_={running} live={inspire?.live?.id === runningId ? inspire.live : null} onBack={onBack} onFull={() => setFull(true)} still={still} />;
}

/** Songs the agent found and measured for this video (library soundtrack). */
function Soundtrack({ rows, projectId, say, player, onPlay, onBack }) {
  if (!rows.length) {
    return (
      <EmptyState
        title="No songs yet"
        sub={projectId ? "Ask Agent to find and measure music for your video." : "Start or open a video to search references, music, and sounds."}
        hasProject={Boolean(projectId)}
        onBack={onBack}
      />
    );
  }
  const use = async (row, word = "use") => {
    if (!projectId) { say("Open or start a video first.", true); return; }
    try {
      const reply = await act("library", { project: projectId, topic: "soundtrack", name: `${word} ${row.id}` });
      say(reply?.text ?? "Sent.", Boolean(reply?.isError));
    } catch (error) { say(error.message, true); }
  };
  const seek = (event, row) => {
    const box = event.currentTarget.getBoundingClientRect();
    const at = songSeek(row, ((event.clientX - box.left) / Math.max(1, box.width)) * 100);
    if (at == null) say("That part of the song is not in its preview.", true);
    else onPlay(row, at);
  };
  return (
    <ul className="insp-rowlist" aria-label="music">
      {rows.map((row) => {
        const on = player.id === songPlayerId(row);
        const playing = on && player.playing;
        const head = on ? songPlayhead(row, player.t) : null;
        return (
          <li key={row.id} className={`insp-row music${row.picked ? " picked" : ""}${row.rejected ? " rejected" : ""}`}>
            {row.preview ? (
              <button type="button" className={`insp-play${playing ? " on" : ""}`} onClick={() => onPlay(row)}
                aria-label={`${playing ? "pause" : "play"} ${row.title}`} title={playing ? "Pause" : "Play"}><Icon name={playing ? "pause" : "play"} /></button>
            ) : row.measured ? (
              <button type="button" className="insp-play" disabled aria-label={`${row.title}: measure again to listen`} title="Measure again to listen"><Icon name="play" /></button>
            ) : <span className="insp-row-icon" aria-hidden="true"><Icon name="note" /></span>}
            <span className="insp-row-words">
              <span className="insp-row-title" title={row.title}>{row.title}</span>
              <span className="insp-row-sub"><span>{row.creator}</span>{row.fit != null ? <span className="insp-chip fit" title={row.fitWhy}>fit {row.fit}</span> : null}
                {row.lane ? <span className="insp-chip lane" title="the song's lane (CLAP)">{row.lane}</span> : null}
                <span className={`insp-chip${row.reference ? " ref" : ""}`}>{row.license}</span><span className="insp-chip">{row.bpm}</span>
                {row.verdict ? <span className={`insp-chip verdict-${row.verdict}`} title={row.why}>{row.verdict}</span> : null}</span>
            </span>
            <svg className={`insp-curve${row.preview ? " seekable" : ""}`} viewBox="0 0 100 24" preserveAspectRatio="none" role="img" aria-label={`${row.title}: energy over the video's beats`}
              onClick={row.preview ? (event) => seek(event, row) : undefined}>
              {row.marks.map((x) => <line key={x} x1={x} x2={x} y1="0" y2="24" className="insp-curve-beat" />)}
              {row.path ? <path d={row.path} className="insp-curve-line" /> : null}
              {head != null ? <line x1={head} x2={head} y1="0" y2="24" className="insp-curve-head" /> : null}
            </svg>
            <span className="insp-row-acts">
              <button type="button" className={`insp-btn${row.picked ? " on" : ""}`} disabled={!projectId} onClick={() => use(row)} aria-pressed={row.picked}>{row.picked ? "Picked" : "Use"}</button>
              <button type="button" className={`insp-btn${row.rejected ? " on" : ""}`} disabled={!projectId} onClick={() => use(row, "no")} aria-pressed={row.rejected} aria-label={`no to ${row.title}`}>No</button>
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** One video tile: pick it by clicking; save and open on hover; try again when it failed. */
function Tile({ entry, picked, saved, looking, hasProject = true, onPick, onSave, onRetry }) {
  if (!entry.id) return <li className="insp-tile s-searching" aria-hidden="true"><Thumb tile={entry} /></li>;
  const ref = entry.ref ?? {};
  const failed = entry.state === "failed";
  const doubts = tileChips(ref).filter((chip) => chip.doubt).slice(0, 2);
  return (
    <li className={`insp-tile s-${entry.state}${picked ? " picked" : ""}`}>
      <button type="button" className="insp-pick" aria-pressed={picked} aria-label={tileLabel(entry)} title={ref.title ?? entry.id} onClick={onPick}>
        <span className="insp-frame" style={looking?.color ? { "--looker": looking.color } : undefined}>
          <Thumb tile={entry} />
          {looking ? <span className="insp-looking" aria-hidden="true"><span className="insp-brackets" /><AgentMark color={looking.color} state="look" size={16} /></span> : null}
        </span>
        <Ticks numbers={ref.numbers} />
        <span className="insp-words">
          <span className="insp-len">{clockWords(ref.duration)}</span>
          {failed ? <span className="err">failed</span> : entry.state === "measuring" ? <span className="insp-spin" aria-label="reading" /> : null}
          {doubts.length ? <span className="insp-chips">{doubts.map((chip) => <span key={chip.text} className="insp-chip doubt">{chip.text}</span>)}</span> : null}
        </span>
      </button>
      <span className={`insp-over${saved ? " has-saved" : ""}`}>
        <button type="button" className={`insp-ibtn${saved ? " on" : ""}`} disabled={!hasProject} onClick={onSave} aria-pressed={saved} aria-label={saved ? "saved" : "save"} title={hasProject ? (saved ? "Saved" : "Save") : "Start a video first"}><Icon name="star" filled={saved} /></button>
      </span>
      {failed ? <button type="button" className="insp-retry" disabled={!hasProject} onClick={onRetry}><Icon name="retry" /> Try again</button> : null}
    </li>
  );
}

/** Selected video or sound hero detail pane at the top of Breakdown. */
function InspireHero({
  tile,
  ref_: ref,
  sound,
  soundPlayed,
  isSaved,
  hasProject,
  busy,
  agentName,
  clipShown,
  clipGone,
  onPlayClip,
  onClipError,
  onOpenSource,
  onMeasure,
  onSendSound,
  onBorrow,
  onToggleSave,
  onClose,
}) {
  const isSoundRef = ref?.kind === "sound";
  const facts = factRows(ref);
  const doubts = tileChips(ref).filter((chip) => chip.doubt);
  return (
    <div className={`insp-hero${isSoundRef ? " sound" : ""}`}>
      {isSoundRef ? (
        <div className="insp-bigwave">
          <Wave peaks={sound.peaks} played={soundPlayed || (sound.peak ?? 0)} peak={sound.peak} label={`${sound.title}: waveform${sound.peak != null ? ", the peak marked" : ""}`} />
          <p className="insp-axis" aria-hidden="true">{[0, 0.25, 0.5, 0.75, 1].map((x) => <span key={x}>{(Math.round(x * sound.seconds * 10) / 10).toFixed(1)}</span>)}</p>
        </div>
      ) : (
        <span className="insp-ref-thumb">
          {clipShown === tile.id ? (
            <video key={tile.id} className="insp-ref-clip" src={referenceClipUrl(tile.id)} autoPlay controls playsInline preload="metadata"
              onError={() => onClipError(tile.id)} />
          ) : <Thumb tile={tile} />}
          {clipShown === tile.id ? null : ref?.clip && !clipGone.includes(tile.id) ? (
            <button type="button" className="insp-thumb-play" onClick={() => onPlayClip(tile.id)} aria-label={`play ${ref?.title ?? ""}`} title="Play"><Icon name="play" /></button>
          ) : (
            <span className="insp-thumb-play none" role="img" aria-label="No copy kept here to play" title="No copy kept here"><Icon name="play" /><span className="insp-thumb-none">No copy</span></span>
          )}
          {ref?.url ? <button type="button" className="insp-thumb-source" onClick={() => onOpenSource(ref)} title="Open its page outside kino">source</button> : null}
        </span>
      )}
      <section className="insp-ref" aria-labelledby="insp-ref-title">
        <h3 id="insp-ref-title" className="insp-ref-title" title={ref?.title}>{ref?.title ?? tile.id}</h3>
        <p className="insp-ref-sub">
          {ref?.duration ? <span className="insp-n">{isSoundRef ? soundDetail(ref)[0][1] : clockWords(ref.duration)}</span> : null}
          {viewWords(ref?.views) ? <span className="insp-n">{viewWords(ref.views)}</span> : null}
          {ref?.channel ? <span className="insp-channel" title={ref.verified ? "verified channel" : undefined}>{ref.channel}{ref.verified ? <Icon name="check" /> : null}</span> : null}
          {doubts.map((chip) => <span key={chip.text} className="insp-chip doubt" title={`doubt: ${ref.doubt ?? chip.text}`}>{chip.text}</span>)}
        </p>
        {isSoundRef ? (
          <dl className="insp-rows">{soundDetail(ref).map(([label, value]) => <React.Fragment key={label}><dt>{label[0].toUpperCase() + label.slice(1)}</dt><dd>{value}</dd></React.Fragment>)}</dl>
        ) : ref?.numbers ? (
          <>
            <span role="img" aria-label={`${ref.numbers.cuts.length} cuts${ref.numbers.onBeat ? `, ${ref.numbers.onBeatCount} on the beat` : ""}`}><Ticks numbers={ref.numbers} beats className="big" /></span>
            <dl className="insp-rows">{facts.map(([label, value, rest]) => <React.Fragment key={label}><dt>{label}</dt><dd title={rest || undefined}>{value}</dd></React.Fragment>)}</dl>
          </>
        ) : (
          <p className="insp-status">{tileWords(tile).left || "Not read"}
            {tile.state === "failed" || tile.state === "found" ? <button type="button" className="insp-btn" disabled={!hasProject} onClick={() => onMeasure(tile.id, ref?.title)}><Icon name="retry" /> Try again</button> : null}</p>
        )}
        <div className="insp-actions">
          {isSoundRef ? (
            <button type="button" className="insp-btn primary" disabled={!hasProject} onClick={() => onSendSound(ref)}><Icon name="send" /> Send to {agentName}</button>
          ) : (
            <button type="button" className="insp-btn primary" onClick={() => onBorrow(false)} disabled={!hasProject || busy === "borrow" || !ref?.numbers} title={hasProject ? "Its cuts as cue marks" : "Start a video first"}><Icon name="arrow" /> Borrow its rhythm</button>
          )}
          <button type="button" className={`insp-btn${isSaved ? " starred" : ""}`} disabled={!hasProject} onClick={() => onToggleSave(tile.id, ref?.title)} aria-pressed={isSaved}>
            <Icon name="star" filled={isSaved} /> {isSaved ? "Saved" : "Save"}</button>
          <span className="insp-actions-end">
            {!isSoundRef && ref?.numbers ? <button type="button" className="insp-ibtn" onClick={() => onBorrow(true)} disabled={!hasProject || busy === "borrow"} aria-label="borrow its rhythm, fit to the scene" title="Borrow, fit to the scene"><Icon name="fit" /></button> : null}
            {isSoundRef ? <button type="button" className="insp-ibtn" onClick={() => onOpenSource(ref)} aria-label="open the source" title="Open the source"><Icon name="open" /></button> : null}
            <button type="button" className="insp-ibtn" onClick={onClose} aria-label="close" title="Close"><Icon name="x" /></button>
          </span>
        </div>
      </section>
    </div>
  );
}

/**
 * The full page, top to bottom: the search and the kinds; the picked reference big, with its facts
 * and the cut barcode; the boards as chips; what was found as a row of thumbnails.
 */
function Breakdown({ data, projectId, onBack, say, onSimple }) {
  const inspire = data?.inspire ?? null;
  const soundtrack = data?.agent?.soundtrack ?? null;
  const who = searcher(inspire);
  const agentRow = who && !who.you ? data?.agents?.find((agent) => agent.id === who.id) ?? null : data?.agents?.[0] ?? null;
  const agentName = theAgent(who && !who.you ? who.name : agentRow?.name);
  const [kind, setKind] = useState("videos");
  const [shorts, setShorts] = useState(false);
  const [board, setBoard] = useState("all");
  const [view, setView] = useState("grid");
  const [show, setShow] = useState("all");
  const [sort, setSort] = useState("match");
  const [filter, setFilter] = useState("");
  const [allBoards, setAllBoards] = useState(false);
  const [picked, setPicked] = useState(null);
  const [closed, setClosed] = useState(false);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState(null);
  const [player, setPlayer] = useState({ id: null, playing: false, t: 0, d: 0, loop: false });
  const [clipShown, setClipShown] = useState(null);
  const [clipGone, setClipGone] = useState([]);
  const audioRef = useRef(null);
  const searchRef = useRef(null);
  const saved = inspire?.saved ?? [];
  const savedSet = new Set(saved);

  const boards = useMemo(() => boardRows(inspire), [inspire]);
  const { pinned, shown, more } = filterBoards(boards, filter, allBoards ? null : BOARD_LIMIT);
  const counts = kindCounts(inspire, soundtrack);
  const tabKind = kind === "music" ? "videos" : kind;
  const list = useMemo(() => arrange(boardTiles(inspire, board, tabKind), { show, sort, saved }), [inspire, board, tabKind, show, sort, saved]);
  const rows = list.filter((entry) => entry.id);
  const all = useMemo(() => [...tiles(inspire, "videos"), ...tiles(inspire, "sounds")].filter((entry) => entry.id), [inspire]);
  const songs = useMemo(() => soundtrackRows(soundtrack), [soundtrack]);
  const hasProject = Boolean(projectId);
  const isEmpty = all.length === 0 && songs.length === 0;
  const firstShown = kind === "videos" && board === "all" && view === "shelves" ? shelves(inspire, "videos")[0]?.tiles.find((entry) => entry.id) : rows[0];
  const tile = closed ? null : all.find((entry) => entry.id === picked) ?? (kind === "music" ? null : firstShown ?? null);
  const ref = tile?.ref ?? null;
  const boardRow = boards.find((row) => row.key === board) ?? boards[0];

  const run = async (label, verb, input, done) => {
    if (busy) return;
    if (!projectId) { say("Open or start a video first.", true); return; }
    setBusy(label);
    try {
      const reply = await act(verb, { project: projectId, ...input });
      if (reply?.isError) say(reply.text ?? `${label} failed.`, true);
      else say(done(reply));
    } catch (error) { say(error.message ?? `${label} failed.`, true); }
    finally { setBusy(null); }
  };
  const searchFor = (words, searchKind = "videos") => run("search", "library", { topic: "inspire", search: words, ...(searchKind !== "videos" ? { kind: searchKind } : {}) },
    (reply) => `${reply.data?.results?.length ?? 0} found for ${words}.`);
  const search = (event) => {
    event?.preventDefault();
    if (!projectId) { say("Open or start a video first.", true); return; }
    const words = query.trim();
    if (!words) { say("Type what to look for.", true); searchRef.current?.focus(); return; }
    setQuery("");
    setBoard("all");
    searchFor(words, kind === "sounds" ? "sounds" : shorts ? "shorts" : "videos");
  };
  const pick = (id) => { setPicked(id); setClosed(false); };
  const borrow = (fit) => {
    if (!tile?.id || !ref?.numbers) return;
    run("borrow", "edit", { ops: [{ op: "borrow_rhythm", ref: tile.id, ...(fit ? { fit: true } : {}) }] },
      () => `Borrowed ${ref.numbers.cuts.length} cuts from ${ref.title} as cue marks${fit ? ", fit to the scene" : ""}.`);
  };
  const toggleSave = (id, title) => {
    const on = !savedSet.has(id);
    run("save", "library", { topic: "inspire", name: `${on ? "save" : "unsave"} ${id}` }, () => `${on ? "Saved" : "Unsaved"} ${title ?? id}.`);
  };
  const openSource = async (target) => {
    if (!target?.url) return;
    try {
      if (window.kinoDesktop?.openSource) {
        const result = await window.kinoDesktop.openSource(target.url);
        if (!result?.ok) { say(result?.error ?? "The page could not be opened.", true); return; }
      } else window.open(target.url, "_blank", "noopener,noreferrer");
      say(`Opened ${target.title} in your browser.`);
    } catch (error) { say(error.message, true); }
  };
  const measure = (id, title) => run("read", "library", { topic: "inspire", name: `measure ${id}` }, () => `Reading ${title ?? id} again.`);
  const stop = () => run("stop", "library", { topic: "inspire", name: "cancel" }, (reply) => reply.text);
  const forget = (row) => run("forget", "library", { topic: "inspire", name: `forget ${row.n}` }, () => `Forgot "${row.name}".`);
  const markSound = (id, word) => run("mark", "library", { topic: "inspire", name: `${word} ${id}` }, (reply) => reply?.text ?? "Sent.");
  const sendSound = (target) => run("send", "notes", { action: "add", text: soundNote(target) }, () => `Sent ${target.title} to ${agentName}.`);
  const openBoard = (key) => {
    setBoard(key);
    const row = boards.find((entry) => entry.key === key);
    if (row?.kind && row.kind !== tabKind) setKind(row.kind);
  };
  const category = (word) => {
    const stem = word.replace(/e?s$/, "");
    const found = boards.find((row) => row.kind === "sounds" && row.name.toLowerCase().includes(stem));
    if (found) setBoard(found.key); else searchFor(word, "sounds");
  };

  const play = (id, url, at = null) => {
    const audio = audioRef.current;
    if (!audio) return;
    const start = () => audio.play().catch((error) => { if (error?.name !== "AbortError") say(error.message, true); });
    if (player.id === id) {
      if (at != null) { audio.currentTime = at; if (audio.paused) start(); }
      else if (audio.paused) start(); else audio.pause();
      return;
    }
    setPlayer((value) => ({ ...value, id, t: at ?? 0, d: 0 }));
    audio.src = url;
    if (at != null) audio.currentTime = at;
    start();
  };
  const playSound = (id) => play(id, soundUrl(id));
  const playSong = (row, at = null) => play(songPlayerId(row), songUrl(row.key), at);
  const playerSong = player.id?.startsWith("song:") ? songs.find((row) => songPlayerId(row) === player.id) ?? null : null;
  const playerRef = player.id ? inspire?.refs?.[player.id] ?? null : null;

  const onKeyDown = (event) => {
    if (event.key !== "Escape" || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.target === searchRef.current && query) { event.preventDefault(); setQuery(""); return; }
    event.preventDefault();
    if (tile) setClosed(true); else onBack();
  };

  const busyNow = inspire?.queue?.running || (inspire?.searches ?? []).some((row) => row.state === "searching");
  const lookingAt = (id) => (inspire?.looking?.id === id && inspire.looking.by?.id ? inspire.looking.by : null);
  const tileProps = (entry) => ({
    entry, picked: entry.id === tile?.id, saved: savedSet.has(entry.id), looking: lookingAt(entry.id), hasProject,
    onPick: () => pick(entry.id), onSave: () => toggleSave(entry.id, entry.ref?.title), onRetry: () => measure(entry.id, entry.ref?.title),
  });
  const boardChip = (row) => (
    <li key={row.key} className={`insp-board${board === row.key ? " on" : ""}`}>
      <button type="button" className="insp-board-main" aria-pressed={board === row.key} onClick={() => openBoard(row.key)} title={row.n ? `${row.name}: ${row.sub}` : row.sub}>
        {row.kind === "sounds" ? <span className="insp-board-kind" aria-label="sounds"><Icon name="wave" /></span> : null}
        <span className="insp-board-name">{row.name}</span>
        {row.state === "searching" ? <span className="insp-spin" aria-label="searching" /> : !row.n ? <span className="insp-board-n">{row.count}</span> : null}
      </button>
      {row.n ? <button type="button" className="insp-ibtn insp-forget" disabled={!hasProject} onClick={() => forget(row)} aria-label={`forget ${row.name}`} title="Forget this search"><Icon name="x" /></button> : null}
    </li>
  );

  const boardHead = board !== "all" && kind === "sounds" ? (
    <p className="insp-shelf-head"><strong>{boardRow.name}</strong><span className="insp-n">{rows.length}</span></p>
  ) : null;

  let found;
  if (kind === "music") {
    found = <Soundtrack rows={musicOrder(songs)} projectId={projectId} say={say} player={player} onPlay={playSong} onBack={onBack} />;
  } else if (kind === "sounds") {
    const played = (id) => (player.id === id && player.d ? player.t / player.d : 0);
    found = (
      <>
        {hasProject || rows.length > 0 ? (
          <ul className="insp-cats" aria-label="sound categories">
            {SOUND_CATEGORIES.map((word) => {
              const stem = word.replace(/e?s$/, "");
              const match = boards.find((row) => row.kind === "sounds" && row.name.toLowerCase().includes(stem));
              return (
                <li key={word}>
                  <button type="button" className={`insp-cat${match && board === match.key ? " on" : ""}`} disabled={!hasProject && !match} aria-pressed={Boolean(match && board === match.key)} onClick={() => category(word)}>
                    <Wave peaks={categoryPeaks(word)} played={match && board === match.key ? 1 : 0} />
                    <span className="insp-cat-words"><span>{word[0].toUpperCase() + word.slice(1)}</span><span className="insp-n">{match ? match.count : ""}</span></span>
                  </button>
                </li>
              );
            })}
          </ul>
        ) : null}
        {boardHead}
        {rows.length ? (
          <ul className="insp-rowlist" aria-label="sounds">
            {rows.map((entry) => {
              const row = soundRow(entry, saved);
              const on = entry.id === tile?.id;
              const playing = player.id === entry.id && player.playing;
              return (
                <li key={entry.id} className={`insp-row sound${on ? " picked" : ""}`} onClick={() => pick(entry.id)}>
                  <button type="button" className={`insp-play${playing ? " on" : ""}`} onClick={(event) => { event.stopPropagation(); pick(entry.id); playSound(entry.id); }}
                    aria-label={`${playing ? "pause" : "play"} ${row.title}`} title={playing ? "Pause" : "Play"}><Icon name={playing ? "pause" : "play"} /></button>
                  <button type="button" className="insp-row-words" aria-pressed={on} onClick={(event) => { event.stopPropagation(); pick(entry.id); }}>
                    <span className="insp-row-title">{row.title}</span>
                    <span className="insp-row-sub"><span>{row.source}</span>
                      {row.match != null ? <span className="insp-chip fit" title={`how it sounds against the words${row.alike ? `; ${row.alike} alike folded in` : ""}`}>match {row.match}</span> : null}
                      {row.taste != null ? <span className="insp-chip lane" title={row.why || "your use and no on sounds"}>taste {row.taste}</span> : null}
                      {row.tags.slice(0, 2).map((tag) => <span key={tag} className="insp-chip">{tag}</span>)}
                      {entry.state !== "measured" ? <span className={entry.state === "failed" ? "err" : "faint"}>{tileWords(entry).left}</span> : null}</span>
                  </button>
                  <Wave peaks={row.peaks} played={played(entry.id)} />
                  <span className="insp-row-len">{row.length}</span>
                  <span className="insp-row-acts">
                    <button type="button" className={`insp-ibtn${row.saved ? " on" : ""}`} disabled={!hasProject} onClick={(event) => { event.stopPropagation(); toggleSave(entry.id, row.title); }} aria-pressed={row.saved}
                      aria-label={row.saved ? "saved" : "save"} title={row.saved ? "Saved" : "Save"}><Icon name="star" filled={row.saved} /></button>
                    {entry.ref?.sound ? <button type="button" className="insp-btn hover-only" disabled={!hasProject} onClick={(event) => { event.stopPropagation(); markSound(entry.id, "use"); }}>Use</button> : null}
                    {entry.ref?.sound ? <button type="button" className="insp-btn hover-only" disabled={!hasProject} onClick={(event) => { event.stopPropagation(); markSound(entry.id, "no"); }} aria-label={`no to ${row.title}`}>No</button> : null}
                    <button type="button" className="insp-ibtn hover-only" disabled={!hasProject} onClick={(event) => { event.stopPropagation(); sendSound(entry.ref ?? { id: entry.id, title: row.title }); }}
                      aria-label={`send to ${agentName}`} title={`Send to ${agentName}`}><Icon name="send" /></button>
                  </span>
                </li>
              );
            })}
          </ul>
        ) : busyNow ? (
          <p className="insp-none">Searching</p>
        ) : (
          <EmptyState
            title="No sounds yet"
            sub={hasProject ? "Pick a category above or search for a sound." : "Start or open a video to search references, music, and sounds."}
            hasProject={hasProject}
            onBack={onBack}
          />
        )}
      </>
    );
  } else if (isEmpty && !busyNow) {
    found = (
      <EmptyState
        title="No references yet"
        sub={hasProject ? "Search above or ask Agent to study edits and sounds." : "Start or open a video to search references, music, and sounds."}
        hasProject={hasProject}
        onBack={onBack}
      />
    );
  } else if (board === "all" && view === "shelves" && show === "all" && sort === "match") {
    const groups = shelves(inspire, "videos", 6);
    found = groups.length ? groups.map((group) => (
      <section key={group.key} className="insp-shelf" aria-label={group.name}>
        <p className="insp-shelf-head"><strong title={group.name}>{group.name}</strong><span className="insp-n">{group.count}</span>
          {group.count > 6 ? <button type="button" className="insp-link right" onClick={() => setBoard(group.key)}>See all <Icon name="arrow" /></button> : null}</p>
        <ul className="insp-tiles">{group.tiles.map((entry) => <Tile key={entry.key} {...tileProps(entry)} />)}</ul>
      </section>
    )) : <p className="insp-none">No searches yet.</p>;
  } else {
    found = list.length ? <ul className="insp-tiles">{list.map((entry) => <Tile key={entry.key} {...tileProps(entry)} />)}</ul> : <p className="insp-none">Nothing here.</p>;
  }

  const isSoundRef = ref?.kind === "sound";
  const sound = isSoundRef && tile ? soundRow(tile, saved) : null;
  const soundPlayed = sound && player.id === sound.id && player.d ? player.t / player.d : 0;
  const isSaved = Boolean(tile?.id && savedSet.has(tile.id));
  const toggleLoop = () => setPlayer((value) => ({ ...value, loop: !value.loop }));

  let playerBar = null;
  if (kind === "music" && playerSong) {
    playerBar = (
      <AudioPlayerBar
        title={playerSong.title}
        peaks={playerSong.peaks}
        t={player.t}
        seconds={player.d || playerSong.preview?.seconds || 0}
        playing={player.playing}
        loop={player.loop}
        onToggle={() => playSong(playerSong)}
        onSeek={(at) => playSong(playerSong, at)}
        onToggleLoop={toggleLoop}
      />
    );
  } else if (kind === "sounds" && (playerRef || sound)) {
    const target = playerRef ? soundRow({ id: player.id, ref: playerRef, state: playerRef.state }, saved) : sound;
    const on = player.id === target.id;
    playerBar = (
      <AudioPlayerBar
        title={target.title}
        peaks={target.peaks}
        t={on ? player.t : 0}
        seconds={on && player.d ? player.d : target.seconds || 0}
        playing={on && player.playing}
        loop={player.loop}
        onToggle={() => playSound(target.id)}
        onSeek={(at) => play(target.id, soundUrl(target.id), at)}
        onToggleLoop={toggleLoop}
      />
    );
  }

  return (
    <section className="screen inspire" aria-labelledby="inspire-heading" onKeyDown={onKeyDown}>
      <h2 id="inspire-heading" className="sr-only">inspire</h2>
      <audio ref={audioRef} preload="none" loop={player.loop}
        onPlay={() => setPlayer((value) => ({ ...value, playing: true }))} onPause={() => setPlayer((value) => ({ ...value, playing: false }))}
        onTimeUpdate={(event) => { const { currentTime, duration } = event.currentTarget; setPlayer((value) => ({ ...value, t: currentTime, d: Number.isFinite(duration) ? duration : 0 })); }}
        onError={() => player.id && say(player.id.startsWith("song:") ? "That song's preview is gone: ask the agent to measure it again." : "That sound could not be loaded.", true)} />
      <div className="insp-top">
        <form className="insp-searchbar" onSubmit={search} role="search">
          <label className="insp-field">
            <Icon name="search" /><span className="sr-only">{kind === "sounds" ? "search sounds" : "search YouTube"}</span>
            <input ref={searchRef} value={query} maxLength={120} disabled={!hasProject} onChange={(event) => setQuery(event.target.value)}
              placeholder={!hasProject ? "Start a video to search references" : kind === "sounds" ? "soft whoosh for a cut" : shorts && kind === "videos" ? "app launch animation" : "walking tour edit"} autoComplete="off" spellCheck={false} />
            {query ? <button type="button" className="insp-ibtn" onClick={() => { setQuery(""); searchRef.current?.focus(); }} aria-label="clear" title="Clear"><Icon name="x" /></button> : null}
            <button type="submit" className="insp-ibtn insp-go" disabled={!hasProject || busy === "search" || !query.trim()} aria-label="search" title={hasProject ? "Search" : "Start a video first"}><Icon name="arrow" /></button>
          </label>
        </form>
        <span className="insp-kinds">
          <span className="insp-tabs" role="group" aria-label="kind">
            {["videos", "music", "sounds"].map((name) => (
              <button key={name} type="button" className={`insp-tab${kind === name ? " on" : ""}`} aria-pressed={kind === name} title={`${counts[name]} found`}
                onClick={() => { setKind(name); setShow("all"); if (board !== "all" && board !== "saved") setBoard("all"); }}>
                {name[0].toUpperCase() + name.slice(1)}
              </button>
            ))}
          </span>
          {kind === "videos" ? (
            <button type="button" className={`insp-btn insp-shorts${shorts ? " on" : ""}`} aria-pressed={shorts} onClick={() => setShorts((on) => !on)}
              title="YouTube Shorts only (vertical)">Shorts</button>
          ) : null}
        </span>
      </div>
      {kind !== "music" ? (
        tile?.id ? (
          <InspireHero
            tile={tile}
            ref_={ref}
            sound={sound}
            soundPlayed={soundPlayed}
            isSaved={isSaved}
            hasProject={hasProject}
            busy={busy}
            agentName={agentName}
            clipShown={clipShown}
            clipGone={clipGone}
            onPlayClip={setClipShown}
            onClipError={(id) => { setClipShown(null); setClipGone((value) => [...value, id]); }}
            onOpenSource={openSource}
            onMeasure={measure}
            onSendSound={sendSound}
            onBorrow={borrow}
            onToggleSave={toggleSave}
            onClose={() => setClosed(true)}
          />
        ) : rows.length ? <p className="insp-none insp-hero-none">{kind === "sounds" ? "Pick a sound." : "Pick a video."}</p> : null
      ) : null}
      {!isEmpty || busyNow || onSimple ? (
        <div className="insp-bar">
          {!isEmpty && kind !== "music" ? (
            <ul className="insp-boards" aria-label="boards">
              {pinned.map(boardChip)}
              {shown.map(boardChip)}
              {more ? <li><button type="button" className="insp-more" onClick={() => setAllBoards(true)}>{more} more</button></li>
                : allBoards ? <li><button type="button" className="insp-more" onClick={() => setAllBoards(false)}>Fewer</button></li> : null}
              {boards.length - 2 > BOARD_LIMIT ? (
                <li><label className="insp-field small">
                  <Icon name="search" /><span className="sr-only">filter boards</span>
                  <input value={filter} onChange={(event) => setFilter(event.target.value)} placeholder="Filter" autoComplete="off" spellCheck={false} />
                </label></li>
              ) : null}
            </ul>
          ) : <span />}
          <span className="insp-bar-end">
            {busyNow ? <button type="button" className="insp-btn quiet" onClick={stop} title="Stop reading">Reading<span className="insp-spin" aria-hidden="true" /> Stop</button> : null}
            {onSimple ? <button type="button" className="insp-btn quiet" onClick={onSimple}>Live view</button> : null}
            {!isEmpty && kind !== "music" ? <>
              <Menu label="show" icon="eye" value={show} options={SHOW_OPTIONS[tabKind]} onChange={setShow} />
              <Menu label="sort" icon="sort" value={sort} options={SORT_OPTIONS} onChange={setSort} />
            </> : null}
            {!isEmpty && kind === "videos" ? (
              <span className="insp-toggle" role="group" aria-label="view">
                <button type="button" className={`insp-ibtn${view === "grid" ? " on" : ""}`} aria-pressed={view === "grid"} onClick={() => setView("grid")} aria-label="grid" title="Grid"><Icon name="grid" /></button>
                <button type="button" className={`insp-ibtn${view === "shelves" ? " on" : ""}`} aria-pressed={view === "shelves"} onClick={() => setView("shelves")} aria-label="shelves" title="Shelves"><Icon name="rows" /></button>
              </span>
            ) : null}
          </span>
        </div>
      ) : null}
      <div className="insp-found">{found}</div>
      {playerBar}
    </section>
  );
}
