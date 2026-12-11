// Creative-direction ordering, reference searches, spine drafting, direction lock, and frame-shape
// helpers for the brief (backend/agent/brief.mjs). Pure functions with no circular imports back to
// brief.mjs.
import { IDEA_SPINE, STYLE_LIMITS } from "./style.mjs";
import { leavesItToYou } from "./board.mjs";
import { pickStep } from "./sketch-step.mjs";
import { songCall } from "./song-step.mjs";
import { pickedSketch } from "./sketches.mjs";
import { PICK_QUESTION, TREATMENT_LIMITS, pickedSignature, pickedType, wordsOnly } from "./treatments.mjs";
import { directionLock, styleContext } from "../../engine/styleSpec.js";
import { KIND_FACES, briefWords, editKind } from "../../engine/typeKinds.js";
import { majorityShape, namedShape, sizeLikeFootage } from "../../engine/quality/rules/shape.js";
import { shapeOf } from "../../engine/footage/layout.js";
import { songPayoff } from "../../engine/fitMusic.js";
import { isSubjectEdit, onlyWords, viewerWho } from "./subject-edit.mjs";

// Before planning, the agent finds and saves this many reference edits (inspire), unless the
// video is shorter than REFERENCE_SKIP_UNDER seconds or the reference check is waived. The final
// render gate (service.mjs refuseWithoutReference) uses the same length.
export const REFERENCES_WANTED = 2;
export const REFERENCE_SKIP_UNDER = 5;
// The waiver that skips the treatments step (waive_check {code:"treatments", target:"*", reason}),
// as waive_check {code:"reference"} skips the references step. The person sees both.
export const TREATMENTS_WAIVER = "treatments";
export const SUBJECT_SLOT = "<who or what it is about>";
/** Results of the one search that must be read (a study or a look) before the first save. */
export const COMPARE_READ = 3;
// A rough first pass: up to this many layers may be built before the direction is locked.
export const ROUGH_LAYERS = 30;
export const REAL_EDIT_SECONDS = 15;
export const REAL_EDIT_LAYERS = 10;

export const hasText = (value) => typeof value === "string" && value.trim() !== "";
/** The person's stored messages, [{text, at}], oldest first; [] when none is stored. */
export const asksOf = (brief) => (Array.isArray(brief?.fields?.ask) ? brief.fields.ask.filter((entry) => hasText(entry?.text)) : []);
export const hasAsk = (brief) => asksOf(brief).length > 0;
// ask:"none" is stored as {none: true, at}: no message of a person, on purpose.
export const asksNone = (brief) => !hasAsk(brief) && Array.isArray(brief?.fields?.ask) && brief.fields.ask.some((entry) => entry?.none === true);
/** True once their message is stored, or ask:"none" says there is no person. */
export const askGiven = (brief) => hasAsk(brief) || asksNone(brief);
// A brief was saved: a line, a reply or no_playback (stops.mjs asks a stop only after one).
export const hasBrief = (brief) => Boolean(brief) && Boolean(brief.rev || brief.log?.length || brief.noPlayback);
export const lengthTolerance = (seconds) => Math.round(Math.max(0.02 * seconds, 0.5) * 1000) / 1000;
/** The saved length as {seconds, tolerance}, or null when the brief has none. */
export function lengthTarget(brief) {
  const saved = brief?.length;
  if (!(saved?.seconds > 0)) return null;
  return { seconds: saved.seconds, tolerance: saved.tolerance ?? lengthTolerance(saved.seconds) };
}
// The person left the treatment pick to the agent ("your call" recorded by notes answer).
export const pickLeftToAgent = (brief) => (brief?.log ?? []).some((entry) => entry?.q === PICK_QUESTION && leavesItToYou(String(entry.a ?? "")));
// Their answers to the pick question, for the sketch step (sketch-step.mjs chatReply).
export const pickReplies = (brief) => (brief?.log ?? []).filter((entry) => entry?.q === PICK_QUESTION);
// A video the agent built, checked and looked at: past the brief's playback and plan steps.
export const isBuilt = (state, video) => video.layers > 0 && Boolean(state?.checked?.rev) && Boolean(state?.lastLook);
export const briefCall = (fields) => ({ tool: "notes", input: { action: "brief", fields } });
// The first part of the order until their message is stored (orderSteps).
export const ASK_STEP = Object.freeze({ step: "save their message (ask)", call: briefCall({ ask: "<their message, pasted whole>" }) });

// The idea a treatment asks for: the story in one line, from the material, not a technique. Neutral
// on purpose: the tension and turn fields carry the rest, so not every video becomes a problem ad.
// Each placeholder names its length limit, so the first save is not refused for length.
const STORY_PLACEHOLDER = `<the story in one line, from this material; ${TREATMENT_LIMITS.idea} characters at most>`;
// Plain text rules, no language model. kino does not guess names from capital letters (people
// type asks in lowercase, and a capitalized word is often not a name). It takes only text the
// brief puts in quotes; with none, the search has a slot the agent fills with who or what the
// video is about, which the agent knows from the chat.
const NAMED_LINES = ["message", "made_from", "look_sound"];
const MAX_NAMED = 3;
const SEARCH_LIMIT = 100;
const SONG_NOISE = /\b(?:official|lyrics?|audio|video|music video|hd|hq|4k|topic|reupload|re-upload)\b/gi;
const LINK_OR_ID = /^(?:https?:|www\.|yt:)|youtu\.?be/i;
// Words that name the kind of edit in the person's message ("a fan edit", "a launch trailer").
const EDIT_KINDS = /\b(?:fan edit|edit|amv|mmv|montage|trailer|teaser|tribute|promo|reel|lyric video|music video|explainer|recap|highlights?)\b/i;
// A file name in a signature source (at most STYLE_LIMITS.short, 80): the offered text keeps 30
// characters free for the moment, so the name is cut at a word (space, dash, underscore or dot)
// with "..." when it is longer than the rest. Its extension stays (".mov"), so the source still
// names a file and is never read as words only (treatments.mjs wordsOnly).
const SOURCE_ROOM = STYLE_LIMITS.short - ", <the moment>".length - 30;
// The beats the build waits for: what the story is about, where it flips, what it pays off.
const STORY_ROLES = ["problem", "turn", "payoff"];
// Rough shares of the runtime for the drafted beats (IDEA_SPINE); the problem starts by 10%, as
// spine_drift wants it in the first 15%. Times are rough: retiming is not another story
// (style.mjs directionChange compares roles only).
const SPINE_SHARES = { hook: [0, 0.1], problem: [0.1, 0.3], turn: [0.3, 0.45], signature: [0.45, 0.7], payoff: [0.7, 0.9], end: [0.9, 1] };
// The aspect names a person knows; a size within 4% of one is named by it, any other is "1.33:1".
const ASPECTS = [["16:9", 16 / 9], ["9:16", 9 / 16], ["1:1", 1], ["4:5", 4 / 5], ["5:4", 5 / 4], ["4:3", 4 / 3], ["3:4", 3 / 4], ["3:2", 3 / 2], ["2:3", 2 / 3], ["21:9", 21 / 9]];

const hasPurpose = (spine, role) => (Array.isArray(spine) ? spine : []).some((beat) => beat?.role === role && typeof beat.purpose === "string" && beat.purpose.trim() !== "");
const spineLength = (seconds) => (Number.isFinite(seconds) && seconds > 0 ? seconds : 30);
// Where the drafted payoff goes on a measured song: the payoff fit_music chooses for it over the
// same length (songPayoff), when that leaves the end its tenth; 0 without a song.
const dropPayoff = (song, total) => {
  const payoff = song ? songPayoff({ ...song, length: total }).payoff : 0;
  return payoff > 0 && payoff < 0.9 * total ? payoff : 0;
};
// One search's identity: its kind plus its words, trimmed and lowercased ("Night Drive edit " is "night drive edit").
const searchKey = (one) => `${one.kind ?? "videos"}|${String(one.query ?? "").replace(/\s+/g, " ").trim().toLowerCase()}`;

/**
 * The idea-first order a briefed video keeps before it is built: { step, call } for the first
 * part not done, or null. Taste comes from looking first: 2 saved references, each studied with
 * look {mode:"reference"}; then 5 treatments and a pick, whose idea and signature move go into
 * the style spec (style.idea, style.signatures). No brief, a video shorter than
 * REFERENCE_SKIP_UNDER and a waived part skip it. From the service's directionFacts:
 * video.references (the saved count; left out without inspire, which skips that part),
 * video.saved (their ids), video.studied (the studied ids), video.songTitle,
 * video.treatmentsWaived and video.picture.
 */
export function orderStep(state, video = {}) {
  return orderSteps(state, video, { ask: true })[0] ?? null;
}

/**
 * True while orderSteps still asks for the 5 treatments or their pick: the deck waits for the
 * pick (service deckFor), so the treatments are not the dealt cards turned into ideas. video:
 * { seconds, treatmentsWaived }.
 */
export function pickOpen(brief, video = {}) {
  return hasBrief(brief) && !(video.seconds < REFERENCE_SKIP_UNDER) && !video.treatmentsWaived && !brief.treatments?.picked;
}

/** The things a brief names in quotes, in order. [] when it quotes none. */
export function namedThings(brief) {
  const names = [];
  const add = (text) => {
    const name = String(text).replace(/\s+/g, " ").trim().slice(0, 40);
    if (name.length >= 2 && !names.some((have) => have.toLowerCase() === name.toLowerCase())) names.push(name);
  };
  for (const field of NAMED_LINES) {
    const text = brief?.fields?.[field]?.text;
    if (!hasText(text)) continue;
    const quotes = /(?:^|[\s(])(?:"([^"]{2,40})"|“([^”]{2,40})”|'([^']{2,40})'(?=$|[\s.,;:!?)])|‘([^’]{2,40})’)/gu;
    for (const match of text.matchAll(quotes)) add(match[1] ?? match[2] ?? match[3] ?? match[4]);
  }
  return names;
}

/** The brief's `about` quote cut to whole words within 40 characters (the name length above); "" when there is none. */
export function aboutWords(brief) {
  const quote = brief?.fields?.about?.quote;
  if (!hasText(quote)) return "";
  let text = "";
  for (const word of quote.trim().split(/\s+/)) {
    if ((text ? `${text} ${word}` : word).length > 40) break;
    text = text ? `${text} ${word}` : word;
  }
  return text;
}

/**
 * The title of the song a video is about, from the project's soundtrack candidates and its audio
 * media: the picked candidate the person named (its title when they gave a link or an id), else
 * the title of the longest audio of 20 s or more that is one of the candidates (so a sound effect
 * or an ambience, which is none, never counts). "" when there is none.
 */
export function songTitleOf(candidates = [], audio = []) {
  const named = candidates.find((entry) => entry.picked && entry.named);
  if (named) return LINK_OR_ID.test(String(named.named).trim()) ? String(named.title ?? "") : String(named.named);
  const songs = audio.filter((item) => item.duration >= 20 && candidates.some((entry) => entry.id === item.credit?.id)).sort((a, b) => b.duration - a.duration);
  return songs[0]?.credit?.title ?? "";
}

/**
 * The first reference search words: who or what the video is about (the brief's quoted names, at
 * most 3, else SUBJECT_SLOT for the agent to fill), the song's title when there is one, and
 * "edit". { search, withoutSong }, or null when there is no quoted name and no song (the step
 * then keeps its open placeholder). withoutSong is set only when there is a song.
 */
export function referenceSearches(brief, songTitle) {
  // A link or an id is not a title.
  const song = (LINK_OR_ID.test(String(songTitle ?? "").trim()) ? "" : String(songTitle ?? "")).replace(/[([{][^)\]}]*[)\]}]/g, " ").replace(SONG_NOISE, " ").replace(/\s+/g, " ").trim().slice(0, 60);
  // Names quoted in the brief's lines first; with none, the person's own subject words (about).
  const subject = aboutWords(brief);
  const named = (namedThings(brief).length ? namedThings(brief) : subject ? [subject] : [])
    .filter((name) => !song.toLowerCase().includes(name.toLowerCase())).slice(0, MAX_NAMED);
  if (!named.length && !song) return null;
  const join = (withSong) => {
    const kept = named.length ? [...named] : [SUBJECT_SLOT];
    const words = () => [...kept, ...(withSong && song ? [song] : []), "edit"].join(" ");
    while (words().length > SEARCH_LIMIT && kept.length > 1) kept.pop();
    return words().slice(0, SEARCH_LIMIT);
  };
  return { search: join(true), withoutSong: song ? join(false) : null };
}

// The subject words the agent typed in place of SUBJECT_SLOT in the first search (the filled
// search's words after the slot are the tail), or "" when it did not use the step's words.
function typedSubject(filled, sent) {
  if (!filled?.includes(SUBJECT_SLOT) || !sent) return "";
  const tail = filled.slice(filled.indexOf(SUBJECT_SLOT) + SUBJECT_SLOT.length).toLowerCase();
  const words = String(sent).replace(/\s+/g, " ").trim();
  return words.toLowerCase().endsWith(tail) ? words.slice(0, words.length - tail.length).trim() : "";
}

/**
 * The second search, built from the brief, as library input {topic, search, kind?}: the filled
 * search without the song, or with it, then the subject with the kind of edit the person's message
 * names, then the first search as Shorts for a vertical video; the first not run yet (`ran`:
 * [{query, kind}]). With every one run, words to fill in.
 */
export function compareSearch(brief, songTitle, ran = [], { vertical = false } = {}) {
  const done = new Set(ran.map(searchKey));
  const found = referenceSearches(brief, songTitle);
  const typed = typedSubject(found?.search, ran[0]?.query);
  const subject = namedThings(brief)[0] ?? (aboutWords(brief) || typed);
  const kind = EDIT_KINDS.exec(String(brief?.fields?.message?.text ?? ""))?.[0]?.toLowerCase();
  const first = ran[0]?.query ?? found?.search;
  // A search with the slot still in it is never offered: the agent's own subject words take its place.
  const filled = (words) => (words?.includes(SUBJECT_SLOT) ? (typed ? words.replace(SUBJECT_SLOT, typed) : "") : words);
  const options = [
    filled(found?.withoutSong) && { search: filled(found.withoutSong) },
    filled(found?.search) && { search: filled(found.search) },
    (subject || typed) && kind && { search: `${subject || typed} ${kind}` },
    vertical && first && !first.includes(SUBJECT_SLOT) && { search: first, kind: "shorts" },
  ].filter(Boolean);
  const next = options.find((one) => !done.has(searchKey({ query: one.search, kind: one.kind })));
  return { topic: "inspire", ...(next ?? { search: `<${subject || typed || "the subject"} plus other words: the song, the kind of edit, or where its makers post>` }) };
}

/** How many results of a search must be read before a save: COMPARE_READ, or all when it found fewer. */
export const compareNeed = (ids = []) => Math.min(COMPARE_READ, ids.length);

/**
 * The compare part of the order, before the first save: while the project ran one search (a link
 * the person gave does not count) and read fewer than COMPARE_READ of its results (state.read: the
 * studies read; studied: the strips looked at), a second search with other words, as a ready call.
 * [] otherwise, and for a project from before kino kept its searches (no state.refSearches), a
 * project with no brief, a video under REFERENCE_SKIP_UNDER and a waived reference check (the
 * order has no reference step then). The same words again, in any case, are one search; a
 * second search counts only when it brought back a result the first did not. A search with fewer
 * than COMPARE_READ results needs all of them read.
 */
export function compareStep(state, video = {}) {
  if (!hasBrief(state?.brief) || video.seconds < REFERENCE_SKIP_UNDER || video.referenceWaived) return [];
  const distinct = [];
  for (const one of state?.refSearches ?? []) {
    if (one.kind === "sounds" || LINK_OR_ID.test(String(one.query ?? "")) || distinct.some((have) => searchKey(have) === searchKey(one))) continue;
    distinct.push(one);
  }
  if (video.references !== 0 || !distinct.length) return [];
  const [first, ...later] = distinct;
  const firstIds = new Set(first.ids ?? []);
  if (later.some((one) => (one.ids ?? []).some((id) => !firstIds.has(id)))) return [];
  const read = new Set([...(state.read ?? []), ...(video.studied ?? state.studied ?? [])]);
  const count = (first.ids ?? []).filter((id) => read.has(id)).length;
  const need = compareNeed(first.ids);
  if (count >= need) return [];
  const input = compareSearch(state.brief, video.songTitle, distinct, { vertical: video.height > video.width });
  return [{ step: `compare: search again (${count} of ${need} read)`, call: { tool: "library", input } }];
}

function shortName(name) {
  const text = String(name).replace(/\s+/g, " ").trim();
  if (text.length <= SOURCE_ROOM) return text;
  const ext = /\.[a-z0-9]{1,5}$/i.exec(text)?.[0] ?? "";
  const room = SOURCE_ROOM - 3 - ext.length;
  const cut = text.slice(0, room);
  const at = cut.search(/[\s._-][^\s._-]*$/);
  return `${(at > room / 2 ? cut.slice(0, at) : cut).trimEnd()}...${ext}`;
}

/**
 * The spine the signature step drafts from the pick, so the beats tell the picked story and not
 * another: with none saved, IDEA_SPINE over the video's seconds (30 when unknown), the hook's
 * purpose the first image of the pick's who, the problem's its tension, the turn's its turn and
 * the end's its ending (a pick from before who or ending keeps "<what the hook does>" and
 * "<what the end does>"). A saved spine is kept as it is, with each missing story beat put after
 * the last saved beat that comes before it in IDEA_SPINE.
 */
function draftSpine(saved, entry, seconds, { subject = false, song = null } = {}) {
  const total = spineLength(seconds);
  // With a measured song (video.song), the payoff sits where fit_music will put the song's drop
  // (songPayoff over this same length), and the beats before it scale to fit; else the shares.
  const onDrop = dropPayoff(song, total);
  const shares = onDrop > 0 ? Object.fromEntries(Object.entries(SPINE_SHARES).map(([role, [from, to]]) => (
    role === "payoff" ? [role, [onDrop / total, 0.9]] : role === "end" ? [role, [from, to]] : [role, [from * onDrop / (0.7 * total), to * onDrop / (0.7 * total)]]
  ))) : SPINE_SHARES;
  const at = (share) => Math.round(share * total * 10) / 10;
  // In a subject edit the hook is a shot of someone in the footage: a who that is the viewer
  // ("you, the viewer", run 8 T220) is never on camera there, so the hook asks for the subject.
  const hook = !entry.who ? null : subject ? `<the first shot of ${viewerWho(entry.who) ? "the subject" : entry.who}'s story>` : `<the first image of ${entry.who}'s story>`;
  const purposes = { problem: entry.tension, turn: entry.turn, payoff: "<what the turn pays off>", ...(hook ? { hook } : {}), ...(entry.ending ? { end: entry.ending } : {}) };
  const drafted = (role) => ({ role, from: at(shares[role][0]), to: at(shares[role][1]), purpose: purposes[role] ?? `<what the ${role} does>` });
  if (!Array.isArray(saved) || !saved.length) return IDEA_SPINE.map(drafted);
  const spine = [...saved];
  for (const role of STORY_ROLES) {
    if (hasPurpose(spine, role)) continue;
    const rank = IDEA_SPINE.indexOf(role);
    const before = spine.findLastIndex((beat) => IDEA_SPINE.indexOf(beat.role) >= 0 && IDEA_SPINE.indexOf(beat.role) < rank);
    spine.splice(before + 1, 0, drafted(role));
  }
  return spine;
}

// The parts of the order still open, without their message (orderSteps adds that).
function openParts(state, video) {
  const brief = state?.brief;
  if (!hasBrief(brief) || video.seconds < REFERENCE_SKIP_UNDER) return [];
  const open = [];
  if (Number.isFinite(video.references) && !video.referenceWaived) {
    // Short words: status's two lines stay within 40 tokens (the call says how).
    open.push(...compareStep(state, video));
    if (video.references < REFERENCES_WANTED) {
      const left = REFERENCES_WANTED - video.references;
      const found = referenceSearches(brief, video.songTitle);
      const search = (words) => ({ tool: "library", input: { topic: "inspire", search: words } });
      open.push({
        step: video.references ? `find ${left} more reference (inspire)` : `find ${REFERENCES_WANTED} references (inspire)`,
        call: search(found?.search ?? "<an edit like yours>"), ...(found?.withoutSong ? { alt: search(found.withoutSong) } : {}),
      });
    }
    if (Array.isArray(video.studied)) {
      const saved = video.saved ?? [];
      const unstudied = saved.filter((id) => !video.studied.includes(id));
      const needed = Math.max(0, REFERENCES_WANTED - (saved.length - unstudied.length));
      const refs = unstudied.slice(0, needed);
      if (!saved.length) open.push({ step: "study a reference (look)", call: { tool: "look", input: { mode: "reference", ref: "<a saved reference>" } } });
      else if (refs.length) open.push({ step: `study ${refs[0]}${refs.length > 1 ? ` +${refs.length - 1}` : ""} (look)`, refs, call: { tool: "look", input: { mode: "reference", ref: refs[0] } } });
      // Then label what each studied one shows on screen (numbers cannot see design): `seen`, 6 moments each.
      // The first REFERENCES_WANTED studied ones are labeled (reference_kinds needs 2 labeled references).
      const wanted = saved.filter((id) => video.studied.includes(id)).slice(0, REFERENCES_WANTED);
      const unlabeled = wanted.filter((id) => video.seenOpen?.[id] != null);
      if (unlabeled.length) {
        // Look at the moment first (setSeen refuses a moment that was not shown), then label it.
        const at = video.seenOpen[unlabeled[0]];
        // How much is still needed, in one line: labels done of all, and the moments each reference has.
        const counts = wanted.map((id) => video.seenCount?.[id]).filter((entry) => entry?.of > 0);
        const total = counts.reduce((sum, entry) => sum + entry.of, 0);
        const done = counts.reduce((sum, entry) => sum + entry.labeled, 0);
        // References with different moment counts are named one by one ("6 + 4 moments"), never as a shared count.
        const sizes = [...new Set(counts.map((entry) => entry.of))];
        const per = sizes.length === 1 ? sizes[0] : null;
        const amount = !total ? ""
          : per !== null ? `: labels ${done} of ${total}, ${per} moment${per === 1 ? "" : "s"} for ${counts.length > 1 ? `each of ${counts.length} references` : "the reference"}`
          : `: labels ${done} of ${total}, ${counts.map((entry) => entry.of).join(" + ")} moments in ${counts.length} references`;
        // Each reference's moments still to label, so one answer names them all (video.seenCount[id].left).
        const left = unlabeled.map((id) => ({ ref: id, at: video.seenCount?.[id]?.left?.length ? video.seenCount[id].left : [video.seenOpen[id]] }));
        open.push({ step: `label ${unlabeled[0]}${unlabeled.length > 1 ? ` +${unlabeled.length - 1}` : ""} on screen (seen)${amount}`, left, call: { tool: "look", input: { mode: "reference", ref: unlabeled[0], t: at } } });
      }
    }
  }
  if (video.treatmentsWaived) return open;
  const treatments = brief.treatments;
  const most = (key) => `; ${TREATMENT_LIMITS[key]} characters at most>`;
  const one = {
    idea: STORY_PLACEHOLDER, who: `<whose want or fear drives it: a person, a crew, a viewer, a thing${most("who")}`,
    tension: `<what they want, fear or wonder before the turn${most("tension")}`, turn: `<the on-screen moment it flips${most("turn")}`,
    move: `<the signature move${most("move")}`, ending: `<the last image, from this material${most("ending")}`,
    type: `<the type and how it appears, from the references you studied${most("type")}`, p: "<0 to 1: how typical the story is>",
    source: `<the file or screen the move uses, and the moment${most("source")}`,
  };
  const writeCall = briefCall({ treatments: Array.from({ length: 5 }, () => one) });
  if (!treatments?.list) return [...open, { step: "write 5 treatments", call: writeCall }];
  const picked = treatments.picked;
  // Under "just start" the pick is the agent's own, with why (treatmentsText says what to pick).
  // So is a pick the person left to the agent ("your call" recorded by notes answer).
  const leftToAgent = pickLeftToAgent(brief);
  // Someone at the app (video.appSeen) picks from sketches first, also under "just start": a
  // click in the app is not a question (sketch-step.mjs). One round per set of treatments.
  if (!picked) {
    const own = leftToAgent || /just start/i.test(brief.noPlayback?.reason ?? "");
    const step = pickStep(state, treatments, { appSeen: video.appSeen === true, own, files: video.files ?? [], leftToAgent, songCall: video.songFinder ? songCall(brief) : null, otherCall: writeCall, replies: pickReplies(brief) });
    if (step) return [...open, step];
    return [...open, { step: "ask their treatment pick", call: briefCall({ treatments: { pick: "<A, B or C>", quote: "<their words>" } }) }];
  }
  // The pick's idea is copied into style.idea when it is saved (briefChanges); its move and
  // material are offered as the first signature. A pick that carries its story (tension and
  // turn) also drafts the spine in the same call: the build waits until the spine has the
  // problem, turn and payoff (purposes, never exact times). A pick saved before tension and
  // turn existed asks only the signature, as before.
  const style = brief.style ?? {};
  const entry = treatments.list[picked.index];
  const needSignature = !style.idea || !style.signatures?.length;
  const missing = entry?.tension && entry?.turn ? STORY_ROLES.filter((role) => !hasPurpose(style.spine, role)) : [];
  if (!needSignature && !missing.length) return open;
  // Beats are timed over the brief's length; else the scene's, unless it is still create's
  // default (state.defaultLength, as questionLimit), which says nothing about the video.
  const sceneSeconds = video.seconds !== state.defaultLength ? video.seconds : undefined;
  // An edit of a subject in footage is asked about the subject and its shots, not a product (subject-edit.mjs).
  const subject = isSubjectEdit(state, video);
  const words = onlyWords(subject);
  const spine = missing.length ? draftSpine(style.spine, entry, lengthTarget(brief)?.seconds ?? sceneSeconds, { subject, song: video.song }) : null;
  // Where a saved beat moved to in the drafted spine (a signature's beat is an index).
  const beatIn = (index) => {
    const at = spine && style.spine?.length ? spine.indexOf(style.spine[index]) : -1;
    return at >= 0 ? at : (spine ?? style.spine ?? []).findIndex((beat) => beat.role === "signature");
  };
  const fields = { ...(brief.style ? {} : { by: "guessed" }) };
  if (needSignature) {
    // A source in words only (copy, a tagline) is offered the product's own picture instead:
    // video.picture, the project's largest screenshot or its clip (the service's directionFacts).
    const source = !wordsOnly(entry.source) ? entry.source : video.picture ? `${shortName(video.picture)}, <the moment>` : `<${words.material}, and the moment>`;
    const beat = beatIn(-1);
    if (!style.idea) fields.idea = entry.idea;
    fields.signatures = [{ beat: beat >= 0 ? beat : "<index of its spine beat>", what: entry.move, source, why: `<why ${words.only}>` }];
  } else if (spine) {
    // The saved signatures follow their beat into the drafted spine.
    const moved = style.signatures.map((signature) => ({ ...signature, beat: Math.max(0, beatIn(signature.beat)) }));
    if (moved.some((signature, index) => signature.beat !== style.signatures[index].beat)) fields.signatures = moved;
  }
  if (spine) fields.spine = spine;
  const drop = spine && missing.includes("payoff") ? dropPayoff(video.song, spineLength(lengthTarget(brief)?.seconds ?? sceneSeconds)) : 0;
  const onDrop = drop > 0 ? ` (the payoff on the song's drop at ${Math.round(drop * 10) / 10} s)` : "";
  const step = !needSignature ? `add the spine's ${missing.join(", ").replace(/, (\w+)$/, " and $1")} (notes brief style.spine)${onDrop}` : spine ? `save the signature and spine${onDrop}` : "save the signature";
  return [...open, { step, call: briefCall({ style: fields }) }];
}

/**
 * Every part of the order (orderStep) still open, in order: [{step, call}], [] when none. The
 * order_needed refusal names them all, so a build finds every gate in one answer. The find step's
 * search is filled from what the person named (referenceSearches; video.songTitle is the song's
 * title) and carries `alt`, the same search without the song, when there is one. The study step
 * names each saved reference not yet studied (video.studied: the studied ids) in `refs`: the
 * first REFERENCES_WANTED saved must each be studied, not one of them.
 */
export function orderSteps(state, video = {}, { ask = false } = {}) {
  const parts = openParts(state, video);
  // Their message comes before anything else in the order, and is named by `next:` (ask: true,
  // orderStep). It is not a gate: the build refusal (order_needed) lists only the parts below,
  // so a project without an ask builds as it did. It is named only while the order still has an
  // open part and the video is not built: a finished order, or a video past its first look, is
  // never held back for a message an older project never saved.
  if (ask && parts.length && !askGiven(state.brief) && !isBuilt(state, video)) return [{ ...ASK_STEP }, ...parts];
  return parts;
}

export const realEdit = (state, video) => hasBrief(state?.brief)
  && (video.layers > ROUGH_LAYERS || (video.seconds >= REAL_EDIT_SECONDS && video.layers >= REAL_EDIT_LAYERS));

/**
 * The bans the agent guessed, as the board stop asks about them: the brief's never line when it
 * is not the person's (by:"you"), and the style spec's avoids unless they are the person's words
 * (styleContext avoidsBacked: by:"you" with a quote, not copied or guessed). [] when every ban
 * is the person's.
 */
export function guessedBans(brief) {
  const never = brief?.fields?.never;
  const style = styleContext(brief?.style);
  return [
    ...(never?.text && never.by !== "you" && !/^\s*none( said)?\W*$/i.test(never.text) ? [`never: ${never.text}`] : []),
    ...(style && !style.avoidsBacked && style.avoids.length ? [`avoids: ${style.avoids.join(", ")}`] : []),
  ];
}

/**
 * The lock call: notes brief with the style spec plus a story spine and a style bible, drafted
 * from what is saved (the spec's wants and avoids, the deck's cards) so the agent fills in names
 * and times and asks the person, or waives with a reason when no one is watching. The spine is
 * drafted around the idea and its signature (IDEA_SPINE); a spine already saved (the signature
 * step drafts it before the build) is kept, and the call asks the rest of the bible: fonts, moves
 * and logo. With no idea yet (no picked treatment,
 * idea line or spec idea) the call asks for the idea and its signature moment, built from the
 * real material, before any spine: no template spine stands in for a missing idea.
 * The approval sends only by:"you" and their quote: copied or dealt lists and guessed avoids keep their source
 * (style.mjs mergeStyle), so a copied avoid or a dealt move never becomes the person's words.
 */
export function lockCall(state, { approve = false, video = null } = {}) {
  const saved = state?.brief?.style ?? {};
  const cards = (state?.deck?.cards ?? []).map((card) => card?.tag ?? card).filter((tag) => typeof tag === "string").slice(0, 3);
  const picked = pickedSignature(state?.brief?.treatments);
  const subject = isSubjectEdit(state, video);
  const only = onlyWords(subject).only;
  const idea = saved.idea ?? state?.brief?.fields?.idea?.text ?? (picked ? `<one sentence: what ${only} can show>` : null);
  // The signature beat: the saved spine's "signature" beat, else the drafted spine's.
  const beat = Math.max(0, (saved.spine ?? IDEA_SPINE.map((role) => ({ role }))).findIndex((entry) => entry.role === "signature"));
  const signatures = saved.signatures ?? [{ beat, what: picked?.what ?? "<the designed moment>", source: picked?.source ?? "<the material it uses, and the moment>", why: `<why ${only} can show it>` }];
  // A spine and fonts are saved, the idea or its signature is missing: add just those.
  const bibleSaved = saved.spine?.length && saved.fonts && Object.keys(saved.fonts).length;
  const yours = saved.by === "you" ? { by: "you", quote: "<their words approving it>" } : {};
  if (approve) return briefCall({ style: { by: "you", quote: "<their words approving it>" } });
  if (bibleSaved || !idea) {
    // The idea first: one sentence and its signature moment from the real material, no spine yet.
    const add = { idea: idea ?? `<one sentence: what ${only} can show, from its real material>`, signatures };
    return briefCall({ style: saved.by ? { ...add, ...yours } : { ...add, by: "guessed" } });
  }
  // The picked treatment's type direction says what the fonts are for (the spec's type, else the pick's).
  const type = saved.type ?? pickedType(state?.brief?.treatments);
  // The font of the sketch they picked in the app is the first offer. With no type direction, the
  // brief's kind of edit offers faces made for it (engine/typeKinds.js) after the references' own,
  // so the agent does not fill the blank with the plain face it knows best.
  const sketchFont = pickedSketch(state)?.font;
  const kind = !sketchFont && !type ? KIND_FACES[editKind(briefWords(state?.brief))] : null;
  const offer = (role) => `<font: the face your references show; else for ${kind.about}: ${kind.pairs.map((pair) => pair[role].family).join(" or ")}>`;
  const family = sketchFont ?? (type ? `<font for: ${type}>` : "<font>");
  const fonts = { caption: { family: kind ? offer("caption") : family, size: "<px>" }, display: { family: kind ? offer("display") : family, size: "<px>" } };
  // No drafted avoids: a ban is the person's words (a guessed one only warns, and the board
  // stop asks about it). Saved avoids are kept as they are.
  const kept = { ...(saved.wants?.length ? { wants: saved.wants } : {}), ...(saved.avoids?.length ? { avoids: saved.avoids } : {}) };
  const moves = {
    moves: (cards.length ? cards : ["<technique>"]).map((tag) => ({ tag, where: "<where it recurs>" })),
    // Deck cards are suggestions: they stay "dealt", never the person's style, unless they ask.
    ...(cards.length ? { sources: { ...saved.sources, moves: "dealt" } } : {}),
  };
  // An edit of a subject in footage has no logo to place (subject-edit.mjs): the draft leaves it out.
  const logo = subject ? null : { asset: "<logo layer>", max: 2 };
  if (saved.spine?.length) {
    return briefCall({ style: { ...kept, ...(saved.idea ? {} : { idea }), ...(saved.signatures ? {} : { signatures }), fonts,
      ...(saved.moves?.length ? {} : moves), ...(saved.logo || !logo ? {} : { logo }), ...(saved.by ? yours : { by: "guessed" }) } });
  }
  return briefCall({
    style: {
      ...kept, idea, signatures,
      spine: IDEA_SPINE.map((role) => ({ role, from: "<s>", to: "<s>", uses: ["<layer or media>"], purpose: `<what the ${role} does>` })),
      fonts, ...moves, ...(logo ? { logo } : {}), by: "guessed", ...yours,
    },
  });
}

/** The lock step when the video is past a rough first pass and the direction is not locked, else null. */
export function lockNeeded(state, video = {}) {
  if (!hasBrief(state?.brief) || !(video.layers > ROUGH_LAYERS)) return null;
  const lock = directionLock(state.brief.style, state.brief);
  if (lock === "locked") return null;
  const style = state.brief.style;
  // No idea yet, or the bible is saved: the idea and its signature come first.
  const noIdea = !(style?.idea ?? state.brief.fields?.idea?.text ?? state.brief.treatments?.picked);
  const onlyIdea = noIdea || (style?.spine?.length && style?.fonts && Object.keys(style.fonts).length);
  // Everything the lock still needs, in one list (the refusal says it at once): the idea and its
  // signature, the spine, the fonts, then the person's approval or a waiver with a reason.
  const left = lock === "missing"
    // (An idea line the brief already has is carried into the call, so only a missing one is named.)
    ? [!hasText(style?.idea) && !hasText(state.brief.fields?.idea?.text) && "idea", (noIdea || !style?.signatures?.length) && "signature", !style?.spine?.length && "spine", !(style?.fonts && Object.keys(style.fonts).length) && "fonts"].filter(Boolean)
    : [];
  left.push("approval or waiver");
  return lock === "missing"
    ? { step: `lock direction: ${onlyIdea ? "idea + signature" : style?.spine?.length ? "style bible" : "spine + style bible"} (${video.layers} layers built)`, call: lockCall(state, { video }), left }
    : { step: 'play spine + style bible back; save their approval (no one watching: style {waived:"<why>"} instead)', call: lockCall(state, { approve: true }), left };
}

export function aspectLabel(width, height) {
  const ratio = width / height;
  const [name, value] = ASPECTS.reduce((best, entry) => (Math.abs(Math.log(ratio / entry[1])) < Math.abs(Math.log(ratio / best[1])) ? entry : best));
  return Math.abs(Math.log(ratio / value)) <= 0.04 ? name : `${ratio.toFixed(2)}:1`;
}

function validFootageSizes(video) {
  if (!(video?.width > 0 && video?.height > 0)) return [];
  return (Array.isArray(video?.footageSizes) ? video.footageSizes : []).filter((size) => size?.width > 0 && size?.height > 0);
}

/**
 * The shape the video has against the shape of its footage, `shape: 9:16 (guessed), footage 16:9 (4 of 4)`:
 * the frame's aspect, whether the person said it (plays_on by "you") or it is a guess, and the aspect
 * most footage files have with how many of them. video.footageSizes is [{width, height}] for each
 * distinct video file placed in the scene. "" with no footage or no frame size: nothing to compare.
 */
export function shapeLine(brief, video = {}) {
  const sizes = validFootageSizes(video);
  if (!sizes.length) return "";
  const counts = new Map();
  for (const size of sizes) { const label = aspectLabel(size.width, size.height); counts.set(label, (counts.get(label) ?? 0) + 1); }
  const [label, count] = [...counts].reduce((best, entry) => (entry[1] > best[1] ? entry : best));
  return `shape: ${aspectLabel(video.width, video.height)} (${brief?.fields?.plays_on?.by === "you" ? "you said" : "guessed"}), footage ${label} (${count} of ${sizes.length})`;
}

/**
 * The shape question a stop asks: { line, round } or null. It is asked when more than half of the
 * video's footage files have one shape, the video has another, and the person has not named a
 * shape (plays_on by "you" with `named`). `line` is the sentence for the ask; `round` is what the
 * stop keeps ({scene, footage, size: [w, h] of the footage's shape at the video's long edge}), so
 * the person's answer can be saved as plays_on (stops.mjs answerStep).
 */
export function shapeAsk(brief, video = {}) {
  const sizes = validFootageSizes(video);
  if (!sizes.length) return null;
  const plays = brief?.fields?.plays_on;
  // A line saved before kino stored `named` is read from its quote.
  if (plays?.by === "you" && (plays.named === undefined ? namedShape(plays.quote) : plays.named)) return null;
  const own = shapeOf(video.width, video.height);
  // The footage's shape and its most common aspect (shape.js majorityShape): the same size the finding names.
  const majority = majorityShape(sizes);
  if (!majority) return null;
  const scene = aspectLabel(video.width, video.height);
  const footage = aspectLabel(majority.example.width, majority.example.height);
  // kino set the scene to the footage's shape at the first import (video.shapeFollowed): the ask
  // says so until the person answers once (plays_on by "you").
  if (majority.shape === own) {
    if (!video.shapeFollowed || plays?.by === "you") return null;
    return {
      line: `Shape: ${footage} like your footage (${majority.count} of ${majority.of}). Name a shape or a place if it plays somewhere else.`,
      round: { scene, footage, size: [Math.round(video.width), Math.round(video.height)], followed: true },
    };
  }
  const { width, height } = sizeLikeFootage(video, majority.example);
  return {
    line: `Shape: ${scene} (${Math.round(video.width)}x${Math.round(video.height)}) is my guess; your footage is ${footage} (${majority.count} of ${majority.of}). Name a shape or a place to keep ${scene}; any other reply makes it ${footage} like the footage.`,
    round: { scene, footage, size: [width, height] },
  };
}
