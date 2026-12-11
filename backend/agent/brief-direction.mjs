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

export const REFERENCES_WANTED = 2;
export const REFERENCE_SKIP_UNDER = 5;
export const TREATMENTS_WAIVER = "treatments";
export const SUBJECT_SLOT = "<who or what it is about>";
export const COMPARE_READ = 3;
export const ROUGH_LAYERS = 30;
export const REAL_EDIT_SECONDS = 15;
export const REAL_EDIT_LAYERS = 10;

export const hasText = (value) => typeof value === "string" && value.trim() !== "";
export const asksOf = (brief) => (Array.isArray(brief?.fields?.ask) ? brief.fields.ask.filter((entry) => hasText(entry?.text)) : []);
export const hasAsk = (brief) => asksOf(brief).length > 0;
export const asksNone = (brief) => !hasAsk(brief) && Array.isArray(brief?.fields?.ask) && brief.fields.ask.some((entry) => entry?.none === true);
export const askGiven = (brief) => hasAsk(brief) || asksNone(brief);
export const hasBrief = (brief) => Boolean(brief) && Boolean(brief.rev || brief.log?.length || brief.noPlayback);
export const lengthTolerance = (seconds) => Math.round(Math.max(0.02 * seconds, 0.5) * 1000) / 1000;
export function lengthTarget(brief) {
  const saved = brief?.length;
  if (!(saved?.seconds > 0)) return null;
  return { seconds: saved.seconds, tolerance: saved.tolerance ?? lengthTolerance(saved.seconds) };
}
export const pickLeftToAgent = (brief) => (brief?.log ?? []).some((entry) => entry?.q === PICK_QUESTION && leavesItToYou(String(entry.a ?? "")));
// Their answers to the pick question, for the sketch step (sketch-step.mjs chatReply).
export const pickReplies = (brief) => (brief?.log ?? []).filter((entry) => entry?.q === PICK_QUESTION);
export const isBuilt = (state, video) => video.layers > 0 && Boolean(state?.checked?.rev) && Boolean(state?.lastLook);
export const briefCall = (fields) => ({ tool: "notes", input: { action: "brief", fields } });
export const ASK_STEP = Object.freeze({ step: "save their message (ask)", call: briefCall({ ask: "<their message, pasted whole>" }) });

// Each placeholder names its length limit, so the first save is not refused for length.
const STORY_PLACEHOLDER = `<the story in one line, from this material; ${TREATMENT_LIMITS.idea} characters at most>`;
const NAMED_LINES = ["message", "made_from", "look_sound"];
const MAX_NAMED = 3;
const SEARCH_LIMIT = 100;
const SONG_NOISE = /\b(?:official|lyrics?|audio|video|music video|hd|hq|4k|topic|reupload|re-upload)\b/gi;
const LINK_OR_ID = /^(?:https?:|www\.|yt:)|youtu\.?be/i;
const EDIT_KINDS = /\b(?:fan edit|edit|amv|mmv|montage|trailer|teaser|tribute|promo|reel|lyric video|music video|explainer|recap|highlights?)\b/i;
const SOURCE_ROOM = STYLE_LIMITS.short - ", <the moment>".length - 30;
const STORY_ROLES = ["problem", "turn", "payoff"];
const SPINE_SHARES = { hook: [0, 0.1], problem: [0.1, 0.3], turn: [0.3, 0.45], signature: [0.45, 0.7], payoff: [0.7, 0.9], end: [0.9, 1] };
const ASPECTS = [["16:9", 16 / 9], ["9:16", 9 / 16], ["1:1", 1], ["4:5", 4 / 5], ["5:4", 5 / 4], ["4:3", 4 / 3], ["3:4", 3 / 4], ["3:2", 3 / 2], ["2:3", 2 / 3], ["21:9", 21 / 9]];

const hasPurpose = (spine, role) => (Array.isArray(spine) ? spine : []).some((beat) => beat?.role === role && typeof beat.purpose === "string" && beat.purpose.trim() !== "");
const spineLength = (seconds) => (Number.isFinite(seconds) && seconds > 0 ? seconds : 30);
const dropPayoff = (song, total) => {
  const payoff = song ? songPayoff({ ...song, length: total }).payoff : 0;
  return payoff > 0 && payoff < 0.9 * total ? payoff : 0;
};
const searchKey = (one) => `${one.kind ?? "videos"}|${String(one.query ?? "").replace(/\s+/g, " ").trim().toLowerCase()}`;

export function orderStep(state, video = {}) {
  return orderSteps(state, video, { ask: true })[0] ?? null;
}

export function pickOpen(brief, video = {}) {
  return hasBrief(brief) && !(video.seconds < REFERENCE_SKIP_UNDER) && !video.treatmentsWaived && !brief.treatments?.picked;
}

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

export function songTitleOf(candidates = [], audio = []) {
  const named = candidates.find((entry) => entry.picked && entry.named);
  if (named) return LINK_OR_ID.test(String(named.named).trim()) ? String(named.title ?? "") : String(named.named);
  const songs = audio.filter((item) => item.duration >= 20 && candidates.some((entry) => entry.id === item.credit?.id)).sort((a, b) => b.duration - a.duration);
  return songs[0]?.credit?.title ?? "";
}

export function referenceSearches(brief, songTitle) {
  const song = (LINK_OR_ID.test(String(songTitle ?? "").trim()) ? "" : String(songTitle ?? "")).replace(/[([{][^)\]}]*[)\]}]/g, " ").replace(SONG_NOISE, " ").replace(/\s+/g, " ").trim().slice(0, 60);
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

function typedSubject(filled, sent) {
  if (!filled?.includes(SUBJECT_SLOT) || !sent) return "";
  const tail = filled.slice(filled.indexOf(SUBJECT_SLOT) + SUBJECT_SLOT.length).toLowerCase();
  const words = String(sent).replace(/\s+/g, " ").trim();
  return words.toLowerCase().endsWith(tail) ? words.slice(0, words.length - tail.length).trim() : "";
}

export function compareSearch(brief, songTitle, ran = [], { vertical = false } = {}) {
  const done = new Set(ran.map(searchKey));
  const found = referenceSearches(brief, songTitle);
  const typed = typedSubject(found?.search, ran[0]?.query);
  const subject = namedThings(brief)[0] ?? (aboutWords(brief) || typed);
  const kind = EDIT_KINDS.exec(String(brief?.fields?.message?.text ?? ""))?.[0]?.toLowerCase();
  const first = ran[0]?.query ?? found?.search;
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

export const compareNeed = (ids = []) => Math.min(COMPARE_READ, ids.length);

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

function draftSpine(saved, entry, seconds, { subject = false, song = null } = {}) {
  const total = spineLength(seconds);
  const onDrop = dropPayoff(song, total);
  const shares = onDrop > 0 ? Object.fromEntries(Object.entries(SPINE_SHARES).map(([role, [from, to]]) => (
    role === "payoff" ? [role, [onDrop / total, 0.9]] : role === "end" ? [role, [from, to]] : [role, [from * onDrop / (0.7 * total), to * onDrop / (0.7 * total)]]
  ))) : SPINE_SHARES;
  const at = (share) => Math.round(share * total * 10) / 10;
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

function openParts(state, video) {
  const brief = state?.brief;
  if (!hasBrief(brief) || video.seconds < REFERENCE_SKIP_UNDER) return [];
  const open = [];
  if (Number.isFinite(video.references) && !video.referenceWaived) {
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
      const wanted = saved.filter((id) => video.studied.includes(id)).slice(0, REFERENCES_WANTED);
      const unlabeled = wanted.filter((id) => video.seenOpen?.[id] != null);
      if (unlabeled.length) {
        const at = video.seenOpen[unlabeled[0]];
        const counts = wanted.map((id) => video.seenCount?.[id]).filter((entry) => entry?.of > 0);
        const total = counts.reduce((sum, entry) => sum + entry.of, 0);
        const done = counts.reduce((sum, entry) => sum + entry.labeled, 0);
        const sizes = [...new Set(counts.map((entry) => entry.of))];
        const per = sizes.length === 1 ? sizes[0] : null;
        const amount = !total ? ""
          : per !== null ? `: labels ${done} of ${total}, ${per} moment${per === 1 ? "" : "s"} for ${counts.length > 1 ? `each of ${counts.length} references` : "the reference"}`
          : `: labels ${done} of ${total}, ${counts.map((entry) => entry.of).join(" + ")} moments in ${counts.length} references`;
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
  const leftToAgent = pickLeftToAgent(brief);
  if (!picked) {
    const own = leftToAgent || /just start/i.test(brief.noPlayback?.reason ?? "");
    const step = pickStep(state, treatments, { appSeen: video.appSeen === true, own, files: video.files ?? [], leftToAgent, songCall: video.songFinder ? songCall(brief) : null, otherCall: writeCall, replies: pickReplies(brief) });
    if (step) return [...open, step];
    return [...open, { step: "ask their treatment pick", call: briefCall({ treatments: { pick: "<A, B or C>", quote: "<their words>" } }) }];
  }
  const style = brief.style ?? {};
  const entry = treatments.list[picked.index];
  const needSignature = !style.idea || !style.signatures?.length;
  const missing = entry?.tension && entry?.turn ? STORY_ROLES.filter((role) => !hasPurpose(style.spine, role)) : [];
  if (!needSignature && !missing.length) return open;
  const sceneSeconds = video.seconds !== state.defaultLength ? video.seconds : undefined;
  const subject = isSubjectEdit(state, video);
  const words = onlyWords(subject);
  const spine = missing.length ? draftSpine(style.spine, entry, lengthTarget(brief)?.seconds ?? sceneSeconds, { subject, song: video.song }) : null;
  const beatIn = (index) => {
    const at = spine && style.spine?.length ? spine.indexOf(style.spine[index]) : -1;
    return at >= 0 ? at : (spine ?? style.spine ?? []).findIndex((beat) => beat.role === "signature");
  };
  const fields = { ...(brief.style ? {} : { by: "guessed" }) };
  if (needSignature) {
    const source = !wordsOnly(entry.source) ? entry.source : video.picture ? `${shortName(video.picture)}, <the moment>` : `<${words.material}, and the moment>`;
    const beat = beatIn(-1);
    if (!style.idea) fields.idea = entry.idea;
    fields.signatures = [{ beat: beat >= 0 ? beat : "<index of its spine beat>", what: entry.move, source, why: `<why ${words.only}>` }];
  } else if (spine) {
    const moved = style.signatures.map((signature) => ({ ...signature, beat: Math.max(0, beatIn(signature.beat)) }));
    if (moved.some((signature, index) => signature.beat !== style.signatures[index].beat)) fields.signatures = moved;
  }
  if (spine) fields.spine = spine;
  const drop = spine && missing.includes("payoff") ? dropPayoff(video.song, spineLength(lengthTarget(brief)?.seconds ?? sceneSeconds)) : 0;
  const onDrop = drop > 0 ? ` (the payoff on the song's drop at ${Math.round(drop * 10) / 10} s)` : "";
  const step = !needSignature ? `add the spine's ${missing.join(", ").replace(/, (\w+)$/, " and $1")} (notes brief style.spine)${onDrop}` : spine ? `save the signature and spine${onDrop}` : "save the signature";
  return [...open, { step, call: briefCall({ style: fields }) }];
}

export function orderSteps(state, video = {}, { ask = false } = {}) {
  const parts = openParts(state, video);
  if (ask && parts.length && !askGiven(state.brief) && !isBuilt(state, video)) return [{ ...ASK_STEP }, ...parts];
  return parts;
}

export const realEdit = (state, video) => hasBrief(state?.brief)
  && (video.layers > ROUGH_LAYERS || (video.seconds >= REAL_EDIT_SECONDS && video.layers >= REAL_EDIT_LAYERS));

export function guessedBans(brief) {
  const never = brief?.fields?.never;
  const style = styleContext(brief?.style);
  return [
    ...(never?.text && never.by !== "you" && !/^\s*none( said)?\W*$/i.test(never.text) ? [`never: ${never.text}`] : []),
    ...(style && !style.avoidsBacked && style.avoids.length ? [`avoids: ${style.avoids.join(", ")}`] : []),
  ];
}

export function lockCall(state, { approve = false, video = null } = {}) {
  const saved = state?.brief?.style ?? {};
  const cards = (state?.deck?.cards ?? []).map((card) => card?.tag ?? card).filter((tag) => typeof tag === "string").slice(0, 3);
  const picked = pickedSignature(state?.brief?.treatments);
  const subject = isSubjectEdit(state, video);
  const only = onlyWords(subject).only;
  const idea = saved.idea ?? state?.brief?.fields?.idea?.text ?? (picked ? `<one sentence: what ${only} can show>` : null);
  const beat = Math.max(0, (saved.spine ?? IDEA_SPINE.map((role) => ({ role }))).findIndex((entry) => entry.role === "signature"));
  const signatures = saved.signatures ?? [{ beat, what: picked?.what ?? "<the designed moment>", source: picked?.source ?? "<the material it uses, and the moment>", why: `<why ${only} can show it>` }];
  const bibleSaved = saved.spine?.length && saved.fonts && Object.keys(saved.fonts).length;
  const yours = saved.by === "you" ? { by: "you", quote: "<their words approving it>" } : {};
  if (approve) return briefCall({ style: { by: "you", quote: "<their words approving it>" } });
  if (bibleSaved || !idea) {
    const add = { idea: idea ?? `<one sentence: what ${only} can show, from its real material>`, signatures };
    return briefCall({ style: saved.by ? { ...add, ...yours } : { ...add, by: "guessed" } });
  }
  const type = saved.type ?? pickedType(state?.brief?.treatments);
  const sketchFont = pickedSketch(state)?.font;
  const kind = !sketchFont && !type ? KIND_FACES[editKind(briefWords(state?.brief))] : null;
  const offer = (role) => `<font: the face your references show; else for ${kind.about}: ${kind.pairs.map((pair) => pair[role].family).join(" or ")}>`;
  const family = sketchFont ?? (type ? `<font for: ${type}>` : "<font>");
  const fonts = { caption: { family: kind ? offer("caption") : family, size: "<px>" }, display: { family: kind ? offer("display") : family, size: "<px>" } };
  const kept = { ...(saved.wants?.length ? { wants: saved.wants } : {}), ...(saved.avoids?.length ? { avoids: saved.avoids } : {}) };
  const moves = {
    moves: (cards.length ? cards : ["<technique>"]).map((tag) => ({ tag, where: "<where it recurs>" })),
    ...(cards.length ? { sources: { ...saved.sources, moves: "dealt" } } : {}),
  };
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

export function lockNeeded(state, video = {}) {
  if (!hasBrief(state?.brief) || !(video.layers > ROUGH_LAYERS)) return null;
  const lock = directionLock(state.brief.style, state.brief);
  if (lock === "locked") return null;
  const style = state.brief.style;
  const noIdea = !(style?.idea ?? state.brief.fields?.idea?.text ?? state.brief.treatments?.picked);
  const onlyIdea = noIdea || (style?.spine?.length && style?.fonts && Object.keys(style.fonts).length);
  const left = lock === "missing"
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

export function shapeLine(brief, video = {}) {
  const sizes = validFootageSizes(video);
  if (!sizes.length) return "";
  const counts = new Map();
  for (const size of sizes) { const label = aspectLabel(size.width, size.height); counts.set(label, (counts.get(label) ?? 0) + 1); }
  const [label, count] = [...counts].reduce((best, entry) => (entry[1] > best[1] ? entry : best));
  return `shape: ${aspectLabel(video.width, video.height)} (${brief?.fields?.plays_on?.by === "you" ? "you said" : "guessed"}), footage ${label} (${count} of ${sizes.length})`;
}

export function shapeAsk(brief, video = {}) {
  const sizes = validFootageSizes(video);
  if (!sizes.length) return null;
  const plays = brief?.fields?.plays_on;
  if (plays?.by === "you" && (plays.named === undefined ? namedShape(plays.quote) : plays.named)) return null;
  const own = shapeOf(video.width, video.height);
  const majority = majorityShape(sizes);
  if (!majority) return null;
  const scene = aspectLabel(video.width, video.height);
  const footage = aspectLabel(majority.example.width, majority.example.height);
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
