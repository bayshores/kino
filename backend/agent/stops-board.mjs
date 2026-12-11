// Storyboard-stop helpers extracted from backend/agent/stops.mjs: board checkpoint asks,
// "your call" open-item / treatment-pick recording, redo diffing, shot notes, and board-answer
// side effects shared by chat and dashboard answers.
import { joinList, plural } from "./describe.mjs";
import { applyBrief, guessedBans, shapeAsk } from "./brief.mjs";
import { activeApproval, freezeBoard, keepAnswered, lapsedChanges, leavesItToYou, shotChanges } from "./board.mjs";
import { boardAsk, unheardLinesLine } from "./board-text.mjs";
import { movesNeeded } from "../../engine/board.js";
import { PICK_QUESTION, pickLines } from "./treatments.mjs";

const WORDS_LIMIT = 2000;
const SHOT_NOTE_LIMIT = 500;
const DECIDE_BOARD = 'decide each, write your decisions in calls and empty open (edit board), then ask again: notes checkpoint {id:"board", fresh}.';
const REDONE_READS = ["redo", "approve with notes"];
const HELD_LINE = "Your settings pass this stop: it waits only for the question above.";

export const shownIds = (round, board) => round.shown ?? (board?.board?.shots ?? []).map((shot) => shot.id);
const boardVideo = (facts, video) => ({ width: facts?.frame?.width, height: facts?.frame?.height, ...video });
const freshWord = (round) => round.fresh ?? (round.offerSound === true ? "not reported" : null);

/** "shot 3", "shots 3 and 5", "shots 2, 3, 4, and 2 more": the places in `shown` of the named ids. */
export function namedWords(named, shown = []) {
  const places = named.map((id) => shown.indexOf(id) + 1).filter((place) => place > 0);
  const listed = places.slice(0, 3);
  if (places.length > 3) return `shots ${listed.join(", ")}, and ${places.length - 3} more`;
  return listed.length === 1 ? `shot ${listed[0]}` : `shots ${joinList(listed)}`;
}

/** Shared post-answer side effects for storyboard rounds (both chat and dashboard answers). */
export function recordBoardAnswer(draft, round, readAs, { board, by, now }) {
  if (round.kind !== "board") return;
  if (readAs === "approve" || readAs === "approve with notes") freezeBoard(draft, round, { board, by, now });
  if (REDONE_READS.includes(readAs)) keepAnswered(draft, round, board);
}

/** Validates per-shot notes sent from the dashboard's board stop card. */
export function shotNotes(input, round, readAs, board, StopError) {
  const given = input.shots;
  if (given == null || (Array.isArray(given) && !given.length)) return [];
  const isNote = (note) => Boolean(note) && typeof note === "object" && !Array.isArray(note) && typeof note.id === "string" && typeof note.words === "string";
  if (!Array.isArray(given) || !given.every(isNote)) throw new StopError("bad_input", "shots is a list of {id, words}: a note on one shot of the board.");
  if (round.kind !== "board") throw new StopError("bad_input", "Notes on shots go with a storyboard stop.");
  if (readAs === "approve") throw new StopError("bad_input", "approve takes no note: send approve with notes.");
  const shown = shownIds(round, board);
  const seen = new Set();
  const notes = given.map((note) => {
    const id = shown.find((entry) => entry.toLowerCase() === note.id.trim().toLowerCase());
    if (!id) throw new StopError("bad_input", `shot ${note.id.trim()} is not on the board ${round.id} showed.`);
    if (seen.has(id)) throw new StopError("bad_input", `shot ${id} has two notes: send one.`);
    seen.add(id);
    return { id, n: shown.indexOf(id) + 1, words: note.words.trim() };
  });
  for (const note of notes) if (!note.words || note.words.length > SHOT_NOTE_LIMIT) throw new StopError("bad_input", `A note on shot ${note.n} is 1–${SHOT_NOTE_LIMIT} characters.`);
  return notes.sort((a, b) => a.n - b.n);
}

function leftToAgent(draft, open, theirs, { now, client }) {
  const at = new Date(now).toISOString();
  applyBrief(draft, { lines: [], log: [{ q: `Open: ${open.join(" · ")}`.slice(0, 300), a: theirs, kind: "question" }], noPlayback: null }, { now, client });
  draft.leftToAgent = { open, words: theirs, at };
  const items = open.map((item, index) => `${index + 1}. ${item}`).join(" · ");
  return {
    text: [`recorded: they left ${plural(open.length, "open item")} to you ("your call"): ${items}`, `step: ${DECIDE_BOARD}`].join("\n"),
    data: { status: "your_call", open, next: DECIDE_BOARD },
    nextCall: { tool: "library", input: { topic: "op", name: "board" } },
  };
}

function pickToAgent(draft, theirs, { now, client }) {
  applyBrief(draft, { lines: [], log: [{ q: PICK_QUESTION, a: theirs, kind: "question" }], noPlayback: null }, { now, client });
  const next = 'pick one yourself and say why a viewer would retell it (1 to 80 characters): notes brief fields.treatments {pick:"A", why}.';
  return {
    text: ['recorded: they left the treatment pick to you ("your call").', `step: ${next}`].join("\n"),
    data: { status: "your_call", open: ["treatment pick"], next },
    nextCall: { tool: "notes", input: { action: "brief", fields: { treatments: { pick: "<A, B or C>", why: "<why a viewer would retell it>" } } } },
  };
}

export function yourCallAnswer(draft, input, { board, now, client, StopError }) {
  const asked = String(input.id ?? "").trim().toLowerCase();
  const theirs = typeof input.words === "string" ? input.words.trim() : "";
  if (!theirs || theirs.length > WORDS_LIMIT) throw new StopError("bad_input", `words is the person's reply, word for word (1-${WORDS_LIMIT} characters).`);
  if (!leavesItToYou(theirs)) throw new StopError("bad_input", 'Their words do not say "your call": read them as approve, approve with notes or redo, or record what they said.');
  if (["treatments", "treatment", "pick"].includes(asked)) {
    if (!draft.brief?.treatments?.list) throw new StopError("bad_input", "Save the 5 treatments first (notes brief fields.treatments), then the pick.");
    return pickToAgent(draft, theirs, { now, client });
  }
  const open = board?.board?.open ?? [];
  if (asked === "board" && open.length) return leftToAgent(draft, open, theirs, { now, client });
  throw new StopError("bad_input", `"your call" leaves the board's open items (${asked === "board" ? "this board has none" : 'id "board"'}) or the treatment pick (id "treatments") to you. A stop that waits for an approval passes on approve, approve with notes or redo: record their words with one of those.`);
}

function redoneSince(draft, facts) {
  const previous = (draft.stops ?? []).findLast((round) => round.kind === "board" && round.status !== "lapsed");
  const answered = draft.boardAnswered;
  if (previous?.status !== "answered" || !REDONE_READS.includes(previous.answer?.read_as) || answered?.stop !== previous.id) return null;
  const named = previous.answer.named ?? [];
  const { shots, removed, order, music } = shotChanges(answered.copy, facts.board, { frame: facts.frame, named });
  const song = music || (answered.musicFile !== undefined && answered.musicFile !== (facts.musicFile ?? null));
  const changedIds = new Set([...shots, ...removed].map((entry) => entry.id));
  const what = ({ id, what: words }) => ({ id, what: words });
  return {
    stop: previous.id, named, asked: named.filter((id) => changedIds.has(id)),
    unasked: named.length ? shots.filter((entry) => !named.includes(entry.id)).map(what) : [],
    missed: named.filter((id) => !changedIds.has(id)), removed, changed: shots.map(what),
    ...(order ? { order: true } : {}), ...(song ? { music: true } : {}),
  };
}

export function boardWaiting(draft, round, facts, { all = false, soundFiles = false, soundSearch = false, video = {}, waivedLine, waitingAnswer } = {}) {
  const input = {
    id: round.id, board: facts.board, frame: facts.frame, seconds: facts.seconds, music: facts.span?.music ?? null, audio: facts.audio ?? [],
    shape: shapeAsk(draft.brief, boardVideo(facts, video))?.line ?? "", crops: typeof video.cropLine === "string" ? video.cropLine : "",
    ask: typeof video.askLine === "string" ? video.askLine : "", waived: waivedLine(video.waivers ?? []), heard: unheardLinesLine(video.clipLines),
    message: draft.brief?.fields?.message?.text ?? null, idea: draft.brief?.fields?.idea?.text ?? null, pick: pickLines(draft.brief, draft.origin),
    bans: guessedBans(draft.brief), soundSearch, soundFiles, offerSound: round.offerSound === true, changed: round.changed ?? null,
    fresh: freshWord(round), redone: round.redone ?? null,
  };
  const told = (ask) => (round.held ? { ...ask, text: `${ask.text}\n${HELD_LINE}` } : ask);
  const kept = told(boardAsk({ ...input, all: false }));
  const shown = all ? told(boardAsk({ ...input, all: true })) : kept;
  round.ask = kept.text;
  round.board = { rev: facts.board.rev, shots: kept.total, listed: kept.listed, flagged: kept.flagged };
  round.shown = facts.board.shots.map((shot) => shot.id);
  return waitingAnswer(round, shown.text, { ...round.board, listed: shown.listed, flagged: shown.flagged });
}

export function boardCheckpoint(draft, { facts, rules, rev, work, now, client, all, words, soundFiles, soundSearch, fresh, styleFrame, video = {}, StopError, howPassed, allowedByOf, forThePerson, waivedLine, waitingAnswer }) {
  const board = facts?.board;
  if (!board) throw new StopError("board_first", 'Save the storyboard first: edit {ops:[{op:"board", music, shots}]} (library {topic:"op", name:"board"}; library guide storyboard).');
  if (facts.coverage) {
    const call = facts.coverage.end === undefined ? null : `edit {ops:[{op:"board", end:${facts.coverage.end}}]}`;
    throw new StopError("board_gap", `${facts.coverage.message} ${call ? `One call that does it: ${call}, then ask again.` : "Fix the board (edit board), then ask again."}`, { at: facts.coverage.at, ...(call ? { call } : {}) });
  }
  const approval = activeApproval(draft);
  if (approval && !approval.lapsed) {
    const round = draft.stops.find((entry) => entry.id === approval.stop);
    const logged = approval.revisions.length;
    const since = approval.rev === rev ? "nothing changed since" : `board changes since are within kino's tolerances (${plural(logged, "revision")} logged)`;
    return {
      text: `${approval.stop} board passed at rev ${approval.rev} (${howPassed(round)}); ${since}. Go on.`,
      data: { status: "passed", id: approval.stop, kind: "board", rev: approval.rev, revisions: approval.revisions.slice(-8).map((entry) => entry.line) },
    };
  }
  const needed = movesNeeded(board, facts.mediaNames, draft?.brief?.style?.spine ?? null);
  if (needed) throw new StopError("move_needed", `board refused: ${needed.message}`, { shots: needed.shots });
  const at = new Date(now).toISOString();
  const open = board.open ?? [];
  const given = words !== undefined && words !== null;
  if (given && (typeof words !== "string" || !words.trim() || words.length > WORDS_LIMIT)) {
    throw new StopError("bad_input", `words is the person's reply to the board's open items, word for word (1–${WORDS_LIMIT} characters).`);
  }
  if (given && !open.length) throw new StopError("bad_input", "words goes with the board's open items, and this board has none: ask without words.");
  const theirs = given ? words.trim() : null;
  if (open.length && theirs && leavesItToYou(theirs)) return leftToAgent(draft, open, theirs, { now, client });
  if (open.length) {
    const left = JSON.stringify(draft.leftToAgent?.open) === JSON.stringify(open);
    const message = left ? `They left these to you ("your call"): ${DECIDE_BOARD}`
      : theirs ? 'Their words do not say "your call": fold their answers into the board (edit board), then ask again: notes checkpoint {id:"board", fresh}.'
      : `The board has ${plural(open.length, "open item")}: ask the person in one message, fold their answers into the board (edit board, open emptied), then ask again: notes checkpoint {id:"board", fresh}. If they say "your call", send their words: notes {action:"checkpoint", id:"board", words}.`;
    throw new StopError("open_items", message, { open_items: open.length, open });
  }
  const id = `C${draft.nextStop}`;
  const held = rules.policy.board === "allow";
  if (held && !forThePerson(draft, "board").length) {
    const round = { id, kind: "board", rev, askedAt: at, client, status: "allowed", allowedBy: allowedByOf(rules, "board"), allowedAt: at, offer: [], ask: null, answer: null };
    draft.nextStop += 1;
    draft.stops.push(round);
    freezeBoard(draft, round, { board: facts, by: "settings", now });
    const next = "say in one line that the storyboard passed by their settings, then build.";
    return {
      text: [`${id} board allowed (the person's settings): kino keeps this board as the approved one.`, `step: ${next}`].join("\n"),
      data: { status: "allowed", id, kind: "board", rev, by: "settings", next },
    };
  }
  const changed = lapsedChanges(draft, facts);
  const redone = redoneSince(draft, facts);
  const offerSound = !draft.stops.some((entry) => entry.kind === "board");
  const shape = shapeAsk(draft.brief, boardVideo(facts, video))?.round;
  const round = {
    id, kind: "board", rev, askedAt: at, client, status: "waiting", offer: [], ask: null, answer: null,
    ...(shape ? { shape } : {}), ...(held ? { held } : {}), ...(changed ? { changed } : {}), ...(redone ? { redone } : {}),
    ...(fresh ? { fresh } : {}), ...(offerSound ? { offerSound } : {}), ...(styleFrame ? { styleFrame } : {}), ...(work ? { work } : {}),
  };
  draft.nextStop += 1;
  draft.stops.push(round);
  return boardWaiting(draft, round, facts, { all, soundFiles, soundSearch, video, waivedLine, waitingAnswer });
}
