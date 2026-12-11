// Shared constants, errors, receipt shaping, and help/search formatting for the agent service.
import path from "node:path";
import { VIEWER_RECENT } from "./viewer.mjs";
import { EFFECTS, isUnchangedAtOne } from "../../engine/effects/catalog.js";
import { describeOperation, guideTopics, OPERATION_TYPES, SERVICE_OPERATION_TYPES } from "../operation-guide.mjs";
import { ReferenceError } from "./refs.mjs";
import { AGENT_OPERATION_TYPES } from "./translate.mjs";
import { exampleFor, moreExamplesFor, signatureFor } from "./op-examples.mjs";
import { PRESET_LAYER, PRESET_SAMPLE_TO, PRESET_VALUE_KEYS } from "./common-mistakes.mjs";
import { plural, refName } from "./describe.mjs";
import { nearestTools } from "./effects-help.mjs";
import { SoundSearchError } from "../sound-search.mjs";
import { SoundLibraryError } from "../sound-library.mjs";
import { SoundtrackError } from "../soundtrack.mjs";
import { estimateImageTokens, estimateTextTokens, pngSize } from "../meter.mjs";
import { noMakerLine, seenNames } from "./seen-names.mjs";
import { REACH_OPERATIONS } from "./reach-operations.mjs";
import { call as nextOf } from "./next-call.mjs";

// look sound measures each line on its own layer alone for at most this many layers (one FFmpeg run each).
export const SOUND_LINE_LAYERS = 6;
// Inbox lines kept for one agent (a helper's hand-back to its lead) until that agent calls.
export const INBOX_FOR_OTHERS_KEPT = 50;
// inspect "speech:<layer>" or "speech:<layer>[from=30]".
// speech:<layer>, speech:<layer>[from=30], speech:<layer>[file] (the whole file) or [file,from=30].
// Characters of words one speech target lists, all of them together, and the least worth one more.
export const SPEECH_BUDGET_ONE = 10_000;
export const SPEECH_BUDGET = 15_000;
export const SPEECH_BUDGET_MIN = 2_000;
export const SPEECH_TARGET = /^speech:(.+?)(?:\[(file)?,?(?:from=(\d+(?:\.\d+)?))?\])?$/;
// A clip's spoken line this many file seconds or less past what its layer plays is still named
// with that layer (the trim stops just before it), so the agent can move the trim to play it.
export const LINE_NEAR = 1;
const LINE_PAD = 0.15;
// The smallest move of a speed-1 layer's trim that plays a whole line with LINE_PAD around it:
// mediaOffset slides the file seconds the layer plays; mediaDuration grows only for a longer line.
// `lead` is the scene seconds between mediaStart and where the layer starts playing (scene start, windows).
export function lineTrim({ plays, line, mediaStart, sceneStart }) {
  const lead = sceneStart - mediaStart;
  const need = line.end - line.start + 2 * LINE_PAD;
  const grow = plays[1] - plays[0] < need;
  const slide = grow || line.start - LINE_PAD < plays[0] ? line.start - LINE_PAD - plays[0] : Math.max(0, line.end + LINE_PAD - plays[1]);
  const offset = Math.max(0, Math.floor((plays[0] + slide - lead) * 10) / 10);
  return { offset, properties: { mediaOffset: offset, ...(grow ? { mediaDuration: Math.ceil((need + lead) * 10) / 10 } : {}) } };
}
export const VERBS = Object.freeze(["status", "edit", "check", "look", "inspect", "render", "library", "history", "notes", "project"]);
export const RECEIPT_LIST = 30;
// An edit receipt lists the times of at most this many animations it made or retimed.
export const TIMES_LIST = 8;
// look: the longest image edge, in pixels (an image costs about (w/28)×(h/28) tokens).
export const LOOK_MAX_EDGE = 1280;
// look sheet: when its frames are further apart than this (a scene over about a minute), the
// answer says how to see a stretch of it closer.
export const SHEET_GAP_HINT = 6;
// library {topic:"rules", name:"render"}.
// Characters of each saved reference's take that status shows (the study and look versus show it whole).
export const TAKE_SHOWN = 70;
// Agents pipe answers through `head -8` (trace-run6 section 3): what decides the next call sits in these lines.
export const FIRST_LINES = 8;
export const RENDER_RULES = 'render start defaults to draft: half each scene dimension at 30fps (or your fps up to 30, such as 24 or 25 to match the footage), the long side at most the person\'s draft size setting (960 by default). A draft given {width, height} (a box the picture fits) or {size:"720p"}, in options or beside quality, renders at that size instead (size wins over width and height), up to the scene\'s own size, and stays a draft (30fps or less, no blur or dither, draft file name, faster encode); the receipt names the size. The person\'s export settings fill in format, fps and output folder when you leave them out. A final render over their frame limit, or one that would overwrite a file, answers awaiting_approval {id, rev}: the person answers it in the app, or tells you in the chat (then record their words: notes {action:"answer", id, words, read_as:"approve" or "deny"}), so tell them and do not poll; render {action:"wait", job:id} blocks until they answer (up to 55 s) and {action:"cancel", job:id} withdraws it. Allowing it renders that rev; an edit first makes it ask again, and the same start after an edit replaces the waiting request (replaced:id). final uses full scene dimensions and requested fps (default 30; 23.976, 29.97, 59.94, "30000/1001" or {num, den} too), motionBlur:0.5 and dither:true; override motionBlur:0..1 or dither:false. Motion blur comes from layer movement while the shutter is open: options {shutterAngle:0..360 (180 = motionBlur 0.5), motionSamples:2..16 (default: as many as the fastest move in each frame needs for copies at most 8 px apart)}; 2 samples show a fast move as two copies. Each sample draws a moving frame once more (frames that do not move are drawn once); footage keeps one picture per frame. The dashboard (cached playback too) and look show a preview of it (each fast-moving layer smeared along its path); a final png (options {time}) shows the real one. Unwaived check errors (and signature_missing, a warning while editing) block final, and so do open stops (stops_open; drafts render), a video of 5 s or more with no saved reference (find 2 with library inspire; with them, a final render with no look {mode:\"versus\"} in 10 revisions runs it and answers its rows) or a rev judged blind with the references winning (reference_needed; waive_check {code:\"reference\"} skips it), and a need not answered and done (needs_open) or such a video with a brief whose material was never checked (needs_unchecked; notes needs; waive_check {code:\"needs\"} skips both). Moments not yet seen in look {mode:\"review\"}, a missing or stale viewer report and open critic lines never refuse a final render: they are listed on its receipt as open notes. preview:"fast" caps drafts at 640px (unless given a width, height or size)/15fps without blur or dither. from/to select one draft video excerpt, snapped outward to frames; sound and captions stay aligned. Replies give actual range. scene:"all" renders up to 20 scenes as separate files; unchanged scenes reuse checked segments, including after restart. Formats: mp4, webm, mov, gif, png, jpeg (a still like png, .jpg, options {quality:1..100, default 90}; no transparency: see-through areas take the scene background, else black; transparent:true is refused), apng, png-sequence (ZIP), lottie (native vector canvas; no blur/dither). queue lists recent jobs; wait returns paths, cachedScenes/redrawnScenes and file checks. options passes existing export settings (transparent, profile, loop, GIF quality, PNG time, imageDPIRatio); the quality rung determines dimensions, save the width, height or size of a draft. Two exports run concurrently. Cancel stops workers/encoders; start again to reuse completed segments. A job whose scenes all finished is saved instead: cancel answers Nothing to cancel with its files. Output checks verify dimensions, codec, frame count, duration and audio start offset where the format supports them; unsupported checks are explicit. Final mp4, webm, mov and apng files are also compared frame by frame with the renderer; a file that runs a frame early or late fails with the frames where it slips: render again, and report it with the message if it fails again. Exported sound goes through a master limiter that keeps the encoded file\'s true peak at or under -1 dBTP: the sound is encoded and measured first, and the ceiling drops when AAC or Opus push peaks back up. Before it, every mp4, webm or mov (drafts too) brings the whole mix (after ducking) to a loudness target: options {loudness:"auto" (the default: the median integrated LUFS of the saved references whose sound was measured with it, naming each; a saved one measured before its loudness was kept is counted, and library {topic:"inspire", name:"measure yt:…"} fetches its small copy again and only listens; with none, a mix led by a song, a file with a steady beat at volume 0.5 or more over half the video with words under half its time, keeps the song\'s own LUFS when that is over -14, otherwise -14; the reply says which rule applied)|a number of LUFS from -30 to -6 (target "asked")|"web" (-14 LUFS)|"podcast" (-16)|"broadcast" (-23)|"off"}. The true-peak ceiling and the limiter are the same for every target. It is one plain gain, so the balance never shifts; the limiter takes over 6 dB only off brief peaks (0.3 s each, 5% of the sound), past that the gain holds and the file is quieter (the reply says why). Unleveled mixes well under -1 dBTP pass unchanged. wait gives each file\'s sound as integrated loudness (LUFS) with its target, loudness range (LU) and true peak (dBTP); audioPeak warns over -1 dBTP, audioLoudness over 0.5 LU off target (with why the gain held); a lone hit 1 s from any other is not counted in the 5%; loudness beside quality is read as options.loudness. Without a loudness target, a mix that would have clipped by more than 0.5 dB gets a warning with the loudest moment and the sounds playing then: lower those volumes. Rendered scene caches are bounded by the person\'s render cache setting (512MiB by default). They include media/font bytes, renderer, graphics and quality settings. A new revision alone does not invalidate unchanged scenes. An mp4 that is not final is drawn in 2 s segments: after an edit only the segments it reaches are drawn again (the receipt says N of M segments reused). mp4 only: options {videoEncoder:"auto"|"software"|"videotoolbox"|"nvenc"|"qsv"|"amf"|"vaapi", videoQuality:"small"|"standard"|"high"} replace the person\'s defaults for this render (standard is 24 Mbps at 720p and up, high twice, small half); a named encoder that does not work on this computer is an error naming those that do. The graphics card, frames at once and memory to leave free are the person\'s dashboard settings; you cannot change them. wait says what drew each file (graphics card or processor) and which encoder wrote it. For an mp4, webm or mov (drafts too) wait also lists each cut\'s brightness and hue jump and each section\'s brightness range, read from the rendered file, beside your measured references\'; facts only.';
// library op and rules: at most this many names in one call.
export const LIBRARY_NAMES = 8;
// library {topic:"inspire", name} waits this long for a reference kino is still measuring.
export const INSPIRE_WAIT_MS = 50_000;
// How long saving the brief's about line waits for the origin search (inspire.origin) before it answers.
export const ORIGIN_WAIT_MS = 20_000;
// How long a sketch round's call waits for its clips before its numbers go to the inbox instead.
export const SKETCH_WAIT_MS = 150_000;
// How long a radio edit's answer waits for its audio files (they render one after another).
export const RADIO_WAIT_MS = 40_000;
// How long one notes {action:"ask", id} holds for the answer (MCP clients time a call out after a few minutes).
export const ASK_WAIT_MS = 50_000;
// A skipped origin search (a bot check, a timeout, yt-dlp briefly missing) is tried again on a later
// save of the same about line, but not within this long of the last try.
export const ORIGIN_RETRY_MS = 10 * 60_000;
// The waiver code that lets a final render go without look versus (waive_check {code:"reference"}).
export const REFERENCE_WAIVER = "reference";
// A look versus counts for this many revisions after it, like a viewer report: small fixes after
// it ask for no new versus (a test run looked again after each one).
export const versusSeen = (state, rev) => Number.isFinite(state.versus?.rev) && rev >= state.versus.rev && rev - state.versus.rev <= VIEWER_RECENT;
export const IDEAS_HELP = 'library {topic:"inspire", ideas:{ref, take:[{title, from, to?, what, why, use, place?:{at, to?}, tags?}], skip?:[{title, why}]}}: up to 6 ideas from one measured reference (from/to: seconds in it; place: seconds in this video), in plain words: what happens, why it is good, what it becomes here. The person turns each on or off on the inspire screen and allows them; the answer comes in your inbox.';
export const BORROW_HELP = 'borrow_rhythm {ref, fit?, at?, scene?, seed?, order?}: a reference\'s skeleton (library {topic:"inspire"}, its skeleton: line): its sections (holds, fast runs, steady stretches) scaled to the scene and each section\'s shot lengths in a new order seeded by the project id (seed:<n> overrides; the receipt prints it), never its cut times, become cue marks rhythm-1, rhythm-2, … (kind marker) that at:"cue:rhythm-3" points at and board {snap:"rhythm"} moves the board\'s cuts onto; cuts move to the project\'s beat cues (else its rhythm) and the song\'s song- seams when fit_music marked them. order:"exact" keeps the reference\'s own order (reference_closeness may warn). fit (default true) scales the measured stretch to the scene (from at); fit:<seconds> to that length; fit:false keeps its seconds; marks past the scene are left out. at: seconds into the scene (default 0). scene: id or name (default the first). Borrowing again replaces the rhythm-* marks. Only times come in: the footage never enters the project. The reference is saved in the project.';
export const RENDER_WAIT_MS = 55_000;
export const PROJECT_ID = /^[a-z0-9][a-z0-9-]{0,62}$/;
// The keys notes {action:"brief"} takes; the last three save (notesBrief).
export const BRIEF_KEYS = ["action", "project", "fields", "log", "no_playback"];
// The verbs whose answers end with the brief's advice when it is the next step (a playback, the
// plan): reading the project and the direction. Other answers name their own next call.
export const ADVICE_VERBS = ["status", "notes", "project"];
// A refused edit is kept this long (at most REFUSED_KEPT of them) so `edit {retry}` can resend it.
export const REFUSED_KEEP_MS = 30 * 60_000;
export const REFUSED_KEPT = 20;
export const REFUSAL_LIST = 5;
// dry_run is a field of the edit, not of an op; agents often put it inside one (10 refusals in 17 runs).
// It is read as the edit's own dry_run (the receipt of a dry run says so), and the op loses it.
export function dryRunOfOps(input) {
  if (!input || !Array.isArray(input.ops) || input.retry !== undefined) return input;
  const inside = input.ops.filter((operation) => operation && typeof operation === "object" && operation.dry_run !== undefined);
  if (!inside.length) return input;
  const wanted = inside.some((operation) => operation.dry_run === true || operation.dry_run === "true");
  return { ...input, ...(wanted && input.dry_run === undefined ? { dry_run: true } : {}), ops: input.ops.map((operation) => {
    if (!operation || typeof operation !== "object" || operation.dry_run === undefined) return operation;
    const { dry_run, ...rest } = operation;
    return rest;
  }) };
}
// The names of the layers a refused edit's ops would have made (add_layer, import_svg, group_layers).
export function notMade(ops) {
  const list = Array.isArray(ops) ? ops : [ops];
  return [...new Set(list.filter((operation) => ["add_layer", "import_svg", "group_layers"].includes(operation?.op ?? operation?.type) && typeof operation.name === "string" && operation.name)
    .map((operation) => operation.name))];
}
// The fix of a refused op's one bad value, as fields to patch (undefined when kino does not
// know it, null to drop an op left with nothing to set). The retry used to replace such an op
// with the op's generic example (a rectangle's bad radius came back as a text fill and
// fontSize; recreate friction-fields log, case 2), changing what the director meant.
// An unknown easing is left out, so the animation takes its own default (operations.md: a
// preset is smooth both ways, fade and appear linear); a number sent as text becomes the
// number; any other bad property is left out, so the other properties of the op still go in.
export function valueFix(sent, message) {
  if (!sent || typeof sent !== "object") return undefined;
  const reason = String(message ?? "").replace(/^(?:\d+ operations? refused\. )?Operation \d+(?: \([^)]*\))?(?::| was refused:) /, "");
  if (/^Unknown easing\b/i.test(reason)) {
    if (sent.easing !== undefined) return { easing: null };
    if (sent.animation && typeof sent.animation === "object" && sent.animation.easing !== undefined) {
      const { easing: _easing, ...animation } = sent.animation;
      return { animation };
    }
    return undefined;
  }
  // A Show or Hide past the scene's end changes nothing on screen: an add_layer's inline one is left
  // out of the agent's own op (its other animations and fields kept), a lone add_animation one is dropped.
  const lasts = /^(?:Hide|Show) at [\d.]+ s is outside the scene, which lasts ([\d.]+) s\b/.exec(reason)?.[1];
  if (lasts !== undefined) {
    const isVisibility = (entry) => /^(?:preset-)?(?:hide|show)$/i.test(String(entry?.preset ?? entry?.kind ?? ""));
    const past = (entry) => isVisibility(entry) && Number(entry.start) > Number(lasts);
    if ((sent.op ?? sent.type) === "add_layer" && Array.isArray(sent.animations) && sent.animations.some(past)) {
      const kept = sent.animations.filter((entry) => !past(entry));
      return { animations: kept.length ? kept : null };
    }
    if ((sent.op ?? sent.type) === "add_animation" && past(sent)) return null;
  }
  // A field the op does not have ("start", "duration" are not fields of add_layer ...): the op goes in
  // without it, with everything else as sent (it was replaced by the op's example, losing the agent's own fields).
  const unknownFields = /^((?:"[^"]+"(?:, )?)+) (?:is not a field|are not fields) of /.exec(reason)?.[1] ?? (/\bhas no field "([^"]+)"/.exec(reason) ? `"${/\bhas no field "([^"]+)"/.exec(reason)[1]}"` : null);
  if (unknownFields) {
    const named = [...unknownFields.matchAll(/"([^"]+)"/g)].map((match) => match[1]).filter((key) => key in sent);
    if (named.length) {
      const fix = Object.fromEntries(named.map((key) => [key, null]));
      // An add_layer's own times (start, duration, end) are kept as a Show and a Hide at those
      // seconds on the agent's op: the layer cuts in and out when it said, with no look added.
      const times = (sent.op ?? sent.type) === "add_layer" ? layerTimesAsVisibility(sent) : [];
      if (times.length) fix.animations = [...(Array.isArray(sent.animations) ? sent.animations : []), ...times];
      return fix;
    }
  }
  const field = /^([A-Za-z][\w]*): must be\b/.exec(reason)?.[1];
  const properties = sent.properties && typeof sent.properties === "object" && !Array.isArray(sent.properties) ? sent.properties : null;
  if (!field || !properties || !(field in properties)) return undefined;
  const value = properties[field];
  if (typeof value === "string" && value.trim() !== "" && Number.isFinite(Number(value))) return { properties: { ...properties, [field]: Number(value) } };
  const { [field]: _dropped, ...rest } = properties;
  return Object.keys(rest).length ? { properties: rest } : null;
}
// A layer op's start, duration or end (seconds) as a Show and a Hide at those times, [] when it has none.
function layerTimesAsVisibility(sent) {
  const seconds = (value) => (typeof value === "string" && value.trim() !== "" ? Number(value) : value);
  const start = seconds(sent.start);
  const duration = seconds(sent.duration);
  const end = seconds(sent.end);
  const from = Number.isFinite(start) && start > 0 ? start : 0;
  const until = Number.isFinite(end) && end > from ? end : Number.isFinite(duration) && duration > 0 ? from + duration : null;
  return [
    ...(from > 0 ? [{ preset: "show", start: Math.round(from * 1000) / 1000 }] : []),
    ...(until !== null ? [{ preset: "hide", start: Math.round(until * 1000) / 1000 }] : []),
  ];
}
// Why a "seen <id> @<s> <kinds>: <words>" line did not parse: the first part that is wrong, with the
// character or word that broke it (the line was refused with no reason before).
export function seenFault(rest) {
  const text = String(rest ?? "").trim();
  const head = /^(\S+)\s*(.*)$/s.exec(text);
  if (!head) return "nothing follows seen: send the reference id, @<seconds>, the kinds, a colon and the words";
  const after = SEEN_TIME.exec(head[2]);
  if (!after) return `"${head[2].slice(0, 20)}" is not @<seconds>: the reference id ${head[1]} is followed by @ and the second of the moment, such as @1.8`;
  const colon = after[2].indexOf(":");
  if (colon < 0) return `no ":" after the kinds: write the kinds, a colon, then the words, such as "overlay, made: green outline"`;
  const kinds = after[2].slice(0, colon);
  const odd = /[^a-z ,;+&/]/i.exec(kinds);
  if (odd) return `"${odd[0]}" at ${odd.index + 1} in the kinds "${kinds.trim().slice(0, 30)}": kinds are words separated by commas or spaces`;
  if (!/[a-z]/i.test(kinds)) return `no kinds before the ":": ${ONSCREEN_KIND_LIST}`;
  if (!after[2].slice(colon + 1).trim()) return `no words after the ":": write what you see`;
  return `write it as seen ${head[1]} @1.8 overlay, made: green outline`;
}
// The time of a seen line and what follows it: "@1.8 overlay", "@1.8s overlay", "@1.8, overlay", "@1.8,overlay".
const SEEN_TIME = /^@(\d+(?:\.\d+)?)s?(?:\s*[,;]\s*|\s+)(.*)$/is;
const ONSCREEN_KIND_LIST = "type, overlay, composite, color, made, frame, spoken, plain";
// The check an unchecked revision needs: fix:"auto", unless the last fix:"auto" applied nothing
// (a plain check then says itself when an auto fix turns up again).
export const checkCall = (state) => (state?.autoApplied === false ? nextOf("check", {}) : nextOf("check", { fix: "auto" }));
// A refusal names every name it did not find (`missing`), up to this many.
export const MISSING_LIST = 100;
export const ANSWER_TOKEN_LIMIT = 8000;
// A receipt over the answer limit stays JSON: each long list or map (also one inside a map, such
// as renamed) keeps its first entries, and the number left out goes in the top-level `<key>More`
// count (createdMore, timesMore), the way the receipt already counts what it leaves out. The lists
// are cut to 30, 15, 7, 3, 1 entries until the receipt fits with room for its next call; long note
// lines are cut once the lists are short.
export function fitReceipt(data, limit = ANSWER_TOKEN_LIMIT - 1000) {
  if (!data || typeof data !== "object" || estimateTextTokens(compact(data)) <= limit) return data;
  let trimmed = data;
  for (let keep = 30; keep >= 1; keep = Math.floor(keep / 2)) {
    trimmed = {};
    const left = {};
    const cut = (value, key, depth) => {
      if (typeof value === "string") return keep <= 7 && value.length > 400 ? `${value.slice(0, 399)}…` : value;
      if (!value || typeof value !== "object" || depth > 2) return value;
      const list = Array.isArray(value);
      const entries = list ? value : Object.entries(value);
      if (entries.length > keep) left[key] = (left[key] ?? 0) + entries.length - keep;
      const kept = entries.slice(0, keep);
      return list ? kept.map((entry) => cut(entry, key, depth + 1)) : Object.fromEntries(kept.map(([name, entry]) => [name, cut(entry, key, depth + 1)]));
    };
    for (const [key, value] of Object.entries(data)) if (!key.endsWith("More")) trimmed[key] = cut(value, key, 0);
    for (const [key, value] of Object.entries(data)) if (key.endsWith("More")) trimmed[key] = value;
    for (const [key, count] of Object.entries(left)) trimmed[`${key}More`] = (Number.isInteger(data[`${key}More`]) ? data[`${key}More`] : 0) + count;
    if (estimateTextTokens(compact(trimmed)) <= limit) break;
  }
  return trimmed;
}
// The narrower form of each verb's call, named when its answer is too long to send.
export const NARROWER_CALL = {
  status: "status {scene} (one scene), page:2 for the next layers",
  inspect: 'inspect with fewer targets, fields:["<field>"], or speech:<layer>[from=<s>]',
  look: "look {scene, from, to} (a stretch of one scene)",
  check: 'check {scene, rules:["<code>"]}',
  library: 'library {topic:"rules", name, search:"<word>"} (only the lines that mention it)',
};
/** A problem the agent can act on. `code` is a stable word; `details` go into the answer. */
export class AgentError extends Error {
  constructor(code, message, details = {}) {
    super(message);
    this.name = "AgentError";
    this.code = code;
    this.details = details;
  }
}
// A sound search refusal as the agent's error: off, rate_limited, not_found, refused or failed.
export const soundError = (error) => (error instanceof SoundSearchError || error instanceof SoundtrackError || error instanceof SoundLibraryError ? new AgentError(error.code === "bad_input" ? "bad_input" : error.code, error.message) : error);
// Compact JSON for the agent: empty lists and objects are left out (the full reply is in `data`).
export const compact = (value) => JSON.stringify(value, (key, entry) =>
  key && entry && typeof entry === "object" && (Array.isArray(entry) ? !entry.length : !Object.keys(entry).length) ? undefined : entry);
export { plural };
// Evicts the oldest insertion-order entries from a Map or Set once it passes limit.
export function capCache(cache, limit) {
  while (cache.size > limit) cache.delete(cache.keys().next().value);
}
// How the agent answers a note when it is done (the note then shows as fixed in the app).
export const replyHint = (id) => ` · when done: notes {action:"reply", id:"${id}", text}`;
// "L2 logo, L4 title" for layer ids (with codes), "logo, title" without; a layer that is gone shows its code or id.
export function keptNames(ids, document, codes) {
  const layers = new Map((document?.scenes ?? []).flatMap((scene) => scene.layers.map((layer) => [layer.id, layer])));
  return (ids ?? []).map((id) => {
    const name = layers.get(id)?.name;
    if (!codes) return name || id;
    const code = codes.byId?.[id] ?? id;
    return name && name !== code ? `${code} ${name}` : code;
  }).join(", ");
}
// The status line for the person's always notes: they hold for the whole video.
export function alwaysLine(notes, codes) {
  const always = (notes ?? []).filter((note) => note.always);
  if (!always.length) return null;
  const shown = always.slice(-5).map((note) => `${note.id} "${note.text.length > 60 ? `${note.text.slice(0, 59)}…` : note.text}"${note.keep?.length ? ` keeps ${note.keep.map((id) => refName(id, codes)).join(" ")}` : ""}`);
  return `always ▸ ${shown.join(" · ")}${always.length > 5 ? ` · ${always.length - 5} more (notes list)` : ""}`;
}
// "3-5, 9" for [3, 4, 5, 9]; "A4-A6, L2" for codes.
export function ranges(values) {
  const groups = new Map();
  for (const value of values) {
    const [, prefix, digits] = /^(\D*)(\d+)$/.exec(String(value)) ?? [null, String(value), ""];
    if (!groups.has(prefix)) groups.set(prefix, []);
    if (digits !== "") groups.get(prefix).push(Number(digits));
  }
  const parts = [];
  for (const [prefix, numbers] of groups) {
    const sorted = [...new Set(numbers)].sort((a, b) => a - b);
    for (let index = 0; index < sorted.length; index += 1) {
      let end = index;
      while (end + 1 < sorted.length && sorted[end + 1] === sorted[end] + 1) end += 1;
      parts.push(end > index ? `${prefix}${sorted[index]}-${prefix}${sorted[end]}` : `${prefix}${sorted[index]}`);
      index = end;
    }
  }
  return parts.join(", ");
}
// An output folder from the agent must be absolute: a relative one would land wherever the
// kino service was started. (The kino command makes a relative folder absolute before sending.)
export function checkOutFolder(out) {
  if (out !== undefined && (typeof out !== "string" || !path.isAbsolute(out)))
    throw new AgentError("bad_input", "out must be an absolute folder path, such as /Users/you/Movies.", { safeToRetry: true });
}
export function errorReply(error) {
  if (error instanceof AgentError)
    return { isError: true, text: compact({ error: error.code, reason: error.message, ...error.details }), data: { error: error.code, reason: error.message, ...error.details }, ...(error.nextCall ? { nextCall: error.nextCall } : {}) };
  if (error instanceof ReferenceError)
    return errorReply(new AgentError("unknown_ref", error.message, { didYouMean: error.suggestions, safeToRetry: true }));
  const reason = error instanceof Error ? error.message : String(error);
  return { isError: true, text: compact({ error: "failed", reason }), data: { error: "failed", reason } };
}
// The operation guide was written for the older one-tool-per-operation MCP; point its
// cross-references at the library verb instead.
export function guideText(text) {
  return text.replaceAll("describe_operation {topic}", "library {topic:\"rules\", name}").replaceAll("describe_operation", "library");
}
// library search: the operations and guide topics that mention a word, one short line each
// (the sentence where the word appears), not the topics' whole text. A phrase such as "crop
// video and word by word reveal" is split into its words: a topic matches when it holds the
// whole phrase or any of the words, and the ones holding the most words come first.
const SEARCH_SHOWN = 12;
const SEARCH_MORE = 20;
const SEARCH_SKIP = new Set(["a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "for", "from", "how", "in", "into", "is", "it", "its", "my", "of", "on", "or", "the", "then", "that", "this", "to", "with", "what", "when"]);
// rules render, quality and workspace are written in this file, not in the guide.
export const RULES_OWN = ["render", "quality", "workspace"];
const TOOL_VERBS = ["status", "edit", "check", "look", "render", "project", "library", "inspect", "history", "notes"];
// Words agents look up as ops that are a tool's action or another topic.
const NOT_OPS = {
  import: 'project {action:"import", file}', transcribe: 'inspect {targets:["speech:<layer>"]} lists a voice\'s words',
  inspire: 'library {topic:"inspire", search}', needs: 'notes {action:"needs", items}', plan: 'notes {action:"set_plan", steps}',
};
/** Why a word asked as library op is not one, with the call it stands for; null for anything else. */
export function notAnOp(word) {
  const name = String(word ?? "").trim().toLowerCase();
  if (TOOL_VERBS.includes(name)) return `${name} is a tool, not an edit op: call ${name} {...} itself; its fields are in its description.`;
  return NOT_OPS[name] ? `${name} is not an edit op: ${NOT_OPS[name]}.` : null;
}
export function searchGuide(search) {
  const needle = String(search ?? "").trim().toLowerCase();
  if (!needle) throw new AgentError("bad_input", "search needs a word, such as move.");
  const words = [...new Set(needle.split(/[^a-z0-9_-]+/).filter((word) => word.length > 1 && !SEARCH_SKIP.has(word)))];
  if (!words.length) words.push(needle);
  // A word also matches its plain stem, so "synced" finds "sync" and "reveals" finds "reveal".
  const forms = words.map((word) => [...new Set([word, word.replace(/(ed|ing|es|s)$/, "")])].filter((form) => form === word || form.length > 3));
  const score = (text) => (text.includes(needle) ? words.length + 1 : 0) + forms.filter((list) => list.some((form) => text.includes(form))).length;
  // A word in a topic's name or title counts once more than a word only in its text. Among equal
  // scores, the entry holding the rarer words comes first ("reveal" says more than "layer").
  const rank = (entries, textOf, titleOf = () => "") => {
    const held = entries.map((entry) => forms.map((list) => list.some((form) => textOf(entry).includes(form))));
    const shared = forms.map((_, index) => held.filter((row) => row[index]).length || 1);
    const rare = (row) => row.reduce((sum, has, index) => sum + (has ? 1 / shared[index] : 0), 0);
    return entries.map((entry, index) => [entry, score(textOf(entry)) + score(titleOf(entry)), rare(held[index])])
      .filter(([, points]) => points > 0).sort((a, b) => b[1] - a[1] || b[2] - a[2]).map(([entry]) => entry);
  };
  const allOps = [...OPERATION_TYPES, ...SERVICE_OPERATION_TYPES, ...REACH_OPERATIONS];
  const ops = rank(allOps, (type) => type).slice(0, SEARCH_SHOWN);
  const topics = rank(guideTopics(), (entry) => `${entry.title}\n${entry.text}`.toLowerCase(), (entry) => `${entry.id} ${entry.title}`.toLowerCase());
  // What the words describe ("bloom", "subtitles"), as the kino names that make it (seen-names.mjs).
  const names = seenNames(needle, { ops: [...allOps, ...AGENT_OPERATION_TYPES], limit: 9 });
  const noMaker = names.length ? "" : noMakerLine(needle);
  // No kino name for the words: the 3 tools nearest by what they do (not by how their names read).
  const nearest = names.length || noMaker ? [] : nearestTools(needle).map(({ name, kind, says }) => `- ${name} (${kind === "move" ? `move {name:"${name}", …}` : `effect add_animation {layer, effect:"${name}"}`}): ${says}`);
  if (!ops.length && !topics.length && !names.length && !noMaker && !nearest.length) return `Nothing mentions "${search}". library {topic:"rules"} lists every topic.`;
  // The sentence that holds the most of the words.
  const snippet = (text) => {
    let sentence = "", most = 0;
    for (const part of text.split(/(?<=[.!?])\s+|\n/)) {
      const points = score(part.toLowerCase());
      if (points > most) [sentence, most] = [part, points];
    }
    return sentence.length > 140 ? `${sentence.slice(0, 139)}…` : sentence;
  };
  const lines = topics.slice(0, SEARCH_SHOWN).map((entry) => `${entry.id} (${entry.title}): ${snippet(entry.text) || snippet(entry.title)}`);
  const more = topics.slice(SEARCH_SHOWN);
  return [
    noMaker,
    names.length ? "kino names for it:" : "",
    ...names,
    nearest.length ? `no kino name for "${needle}"; nearest by what they do:` : "",
    ...nearest,
    ops.length ? `ops: ${ops.join(", ")} (library {topic:"op", name})` : "",
    topics.length ? `topics (library {topic:"rules", name} reads one):` : "",
    ...lines,
    more.length ? `…and ${more.length} more: ${more.slice(0, SEARCH_MORE).map((entry) => entry.id).join(", ")}${more.length > SEARCH_MORE ? ", …" : ""}` : "",
  ].filter(Boolean).join("\n");
}
// One operation's line and the names of its guide topics (full:true adds every topic's text).
export function operationHelp(type, full) {
  const sections = describeOperation({ type }).split("\n\n");
  if (full) return guideText(sections.join("\n\n"));
  const topics = sections.slice(1).map((section) => /^## ([^\s:]+): (.+)/.exec(section)).filter(Boolean).map(([, id, title]) => `${id} (${title})`);
  const more = sections.at(-1).startsWith("More topics match") ? sections.at(-1).replace(/^.*?:\s*/, "").replace(/\.$/, "") : "";
  return [sections[0], topics.length || more ? `Rules: library {topic:"rules", name} for ${[...topics, more].filter(Boolean).join(", ")}. full:true sends them all.` : ""].filter(Boolean).join("\n");
}
export const SET_FONT_RULES = "set_font {layerIds or layerId, family, weight?, style?}: sets the font of text layers, downloading it first when needed; other layers in the list are skipped and named in the receipt's notes. A font that lacks a character of the text (such as \"∞\") is refused; the refusal names fonts that have it and gives \"instead\", the ops to send in its place: set_font for the layers that are fine and, for each layer that lacks a character, an update_layer op that keeps the font and draws only those characters in another (a textStyleRanges range).";
// The rules sent with a refusal: the op's fields in one line (with `example`, a working op, beside
// them). library {topic:"op", name} has every rule.
export function rulesFor(type) {
  const signature = signatureFor(type);
  return signature ? `${signature} (library {topic:"op", name:"${type}"} has every rule)` : undefined;
}
// A refusal's working example: the one the problem came with, or the op's usual one.
export function exampleOf(type, error, layer, moveName = error?.moveName) {
  if (error?.noExample) return undefined;
  if (error?.example) return error.example;
  return exampleFor(type, layer, moveName) ?? undefined;
}
// A refused effect setting (add_animation {effect, parameters}): the same op without that
// setting, so it takes the effect's default and sending next as given keeps the effect.
export function effectSettingRetry(type, operation, error) {
  const parameters = operation?.parameters;
  if (type !== "add_animation" || typeof operation?.effect !== "string" || !parameters || typeof parameters !== "object" || Array.isArray(parameters)) return undefined;
  const name = /\bparameters\.(\w+)/.exec(error instanceof Error ? error.message : String(error))?.[1];
  if (!name || !Object.hasOwn(parameters, name)) return undefined;
  const { [name]: refused, ...kept } = parameters;
  // A negative number on a "1 = unchanged" setting (saturation -0.7, ceiling study c) is a
  // relative change: the retry keeps it as the text "-0.7", which reads as 0.3, instead of dropping it.
  const field = EFFECTS.find((effect) => effect.key === operation.effect)?.parameters[name];
  if (typeof refused === "number" && refused < 0 && refused > -1 && isUnchangedAtOne(field)) return { ...operation, parameters: { ...kept, [name]: String(refused) } };
  return { ...operation, parameters: kept };
}
// The answer to library {topic:"op", name}: the rules, then one working example (and, for a
// use that is easy to get wrong, another on a line of its own: "Effect: {…}").
export function withExample(type, text) {
  const example = exampleFor(type);
  if (!example) return text;
  return [text, `Example: ${JSON.stringify(example)}`, ...moreExamplesFor(type).map(({ label, op }) => `${label}: ${JSON.stringify(op)}`)].join("\n");
}
// library {topic:"op", name:"add_animation"}: what each property preset animates, and how to
// send the values to reach.
export function propertyPresetHelp() {
  const values = Object.keys(PRESET_VALUE_KEYS).filter((id) => PRESET_SAMPLE_TO[id])
    .map((id) => `${id}${PRESET_LAYER[id] ? ` (${PRESET_LAYER[id]})` : ""} ${JSON.stringify(PRESET_SAMPLE_TO[id])}`);
  const example = { op: "add_animation", layer: "title", animation: { kind: "custom", name: "Move", start: 0, duration: 1, from: { x: 100 }, to: PRESET_SAMPLE_TO.move } };
  return [
    `Chosen values: animation {kind:"custom" ("in"/"out" for an entrance/exit), name, start, duration, from, to}; from left out starts where the layer is drawn at its start. to for each property preset: ${values.join(", ")}.`,
    `Example: ${JSON.stringify(example)}`,
    `Effect settings 0..4 (exposure, saturation): 1 = unchanged, 0.5 half as much; "+0.5 stop" or "-0.7" as text is relative.`,
  ].join("\n");
}
/**
 * Builds the service. Everything that touches the server's wider state comes in `deps`:
 * - store, agentState (state.mjs), look (look.mjs), fontCatalog
 * - loadFonts(): the project font registry (bundled, uploaded and downloaded faces)
 * - operationContext(document, operations): { fonts, mediaBySrc, mediaById } for applyOperations
 * - saveDocument(projectId, before, document, expectedRevision, options): saves, records media
 *   use and tells open editors; throws ConflictError when the project moved on
 * - createProject(document), duplicateProject(id), archiveProject(id)
 * - exportBatches, listMedia(), pointing(projectId), emit(projectId, event)
 * - live: who is calling and what about, for the dashboard's live view (live.mjs)
 * - agentDirectory: where the service keeps its own files (current project, renders)
 * - voiceMedia: makes voice and background media for isolate_voice (backend/voice/media.mjs)
 * - cutoutMedia: makes subject, matte and silhouette media for cut_out (backend/cutout/media.mjs)
 */
// How long after its last read the kino app still counts as open. The app never polls: it reads
// the snapshot once and holds the event stream open, which the server pings every 15 s
// (dashboard-routes.mjs HEARTBEAT_MS) and the app reopens within 8 s after a drop (stream.js).
// Two pings' time covers a drop and a reload.
export const APP_SEEN_MS = 30_000;
// How long a plain soundtrack list waits for songs an explore is still measuring.
export const SONG_WAIT_MS = 12_000;
/**
 * One page of a long list (library media: 30 a page keeps an answer well under 8k tokens):
 * {items, page, pages, left}. A page past the end shows the last one; `left` counts the items
 * after this page.
 */
export function pageOf(list, page, size = 30) {
  const pages = Math.max(1, Math.ceil(list.length / size));
  const at = Math.min(Math.max(1, Math.floor(Number(page) || 1)), pages);
  return { items: list.slice((at - 1) * size, at * size), page: at, pages, left: Math.max(0, list.length - at * size) };
}
// About how many tokens a PNG costs an agent: one per 28 × 28 pixel patch after Claude's
// resize (estimateImageTokens in meter.mjs). The dashboard shows it with each call.
export function pngTokens(base64) {
  if (typeof base64 !== "string" || base64.length < 32) return 0;
  const size = pngSize(Buffer.from(base64.slice(0, 32), "base64"));
  return size ? estimateImageTokens(size) : 0;
}
