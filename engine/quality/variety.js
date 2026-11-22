// How much one edit repeats itself, as facts for check's answer and an edit's receipt: never a
// rule, a finding or a gate. Four measures, read from the saved layers (nothing is rendered):
//   source breadth   how many sources the footage comes from (a source is a file, or one found video that
//                    many shot files were cut from), how evenly, the longest run of shots from one
//   reshown stretches shots whose source time overlaps an earlier shot's (crops of one file and time count
//                    as one footage; two layers of one file on screen at once are one shot)
//   move stacks      the effect, move and animation kinds on each shot (kinds, never values; a color
//                    grade is one look for the whole video, so it is not a kind)
//   card styles      text layers by role: face, weight, size band and how they come in
//
// Why: the owner's note on a trailer ("the same tropes over and over, the same clips and visuals")
// was true while every single-technique count passed, because the same stack on every shot never
// shows as one technique too many, and crops of one recording count as different shots. A repeat the
// style bible names (moves, moments) is a declared motif: said so, never counted against the edit.
import { mediaPlaybackRange, mediaSoundTime } from "../playback.js";
import { hiddenRanges } from "../visibilityOps.js";
import { isGifLayer } from "../mediaPlay.js";
import { SAME_SHOT } from "./returns.js";

const EPS = 1e-3;
const round = (value, digits = 1) => Math.round(value * 10 ** digits) / 10 ** digits + 0;

// One file over this share of the footage time, one stack over this share of the shots (with at
// least MIN_SHOTS shots), or this many reshown shots: the edit is narrow, and the line offers
// other material first (guesses, from the owner's note on trailer v3: 17 of 36 shots from one crop).
export const TOP_FILE_SHARE = 0.4;
export const TOP_STACK_SHARE = 0.5;
export const RESHOWN_SHOTS = 3;
export const MIN_SHOTS = 6;
// A kind on this share of the shots or more is on every shot for practical purposes; this many
// such kinds that no declared move or moment names make the look one stack (a guess).
const COMMON_SHARE = 0.8;
const COMMON_KINDS = 3;
// Entries listed in the line, so a long edit keeps it short.
const FILES_SHOWN = 2;
const RESHOWN_SHOWN = 2;
const KINDS_SHOWN = 6;
const ROLES_SHOWN = 3;

// The layer's visible stretches of its Play range (a still picture's is the whole scene), less the
// times its Hide and Show hide it.
function shownParts(layer, seconds, still) {
  const range = still ? { start: 0, end: seconds } : mediaPlaybackRange(layer, seconds);
  if (!range) return [];
  let parts = [{ start: range.start, end: range.end }];
  for (const hidden of hiddenRanges(layer.animations, seconds)) {
    parts = parts.flatMap((part) => [{ start: part.start, end: Math.min(part.end, hidden.start) }, { start: Math.max(part.start, hidden.end), end: part.end }])
      .filter((part) => part.end - part.start > EPS);
  }
  return parts;
}

// Merged length of [lo, hi] ranges.
function unionLength(ranges) {
  const sorted = ranges.filter(([lo, hi]) => hi - lo > EPS).sort((x, y) => x[0] - y[0]);
  let total = 0, end = -Infinity;
  for (const [lo, hi] of sorted) {
    if (hi <= end) continue;
    total += hi - Math.max(lo, end);
    end = hi;
  }
  return total;
}

// ---- the kinds on a layer ----

// What a changed property is, in a word, so a push, a turn and a fade are kinds and 1.2 degrees is not.
const FAMILY = { x: "place", y: "place", width: "size", height: "size", scaleX: "size", scaleY: "size", rotation: "turn", skewX: "turn",
  opacity: "fade", blur: "blur", fill: "color", stroke: "color", reveal: "reveal" };
const familiesOf = (animation) => {
  const from = animation.from ?? {}, to = animation.to ?? {};
  const keys = new Set([...Object.keys(from), ...Object.keys(to)].filter((key) => from[key] !== to[key]));
  return [...new Set([...keys].map((key) => FAMILY[key] ?? "other"))].sort();
};

// Color-grade effects: a grade on every shot of an edit is one deliberate look for the whole video,
// not a stack of moves, so it is left out of a shot's kinds (moves, transitions and visible effects count).
const GRADE_EFFECTS = new Set(["curves", "hue-saturation", "levels", "lut", "color-look", "color-grade", "color-filter", "color-wheels", "color-ranges",
  "exposure", "white-balance", "brightness", "contrast", "saturation", "vibrance", "tint"]);
const isGrade = (name) => GRADE_EFFECTS.has(String(name ?? "").toLowerCase().replaceAll("_", "-"));

// The kinds of one animation: an effect by name, a move or entrance by each family it changes
// ("move:size", "in:fade"); none for a plain Show or Hide (not a stack part) or a color grade.
function animationKinds(animation) {
  if (!animation || animation.kind === "show" || animation.kind === "hide") return [];
  if (animation.kind === "effect") return isGrade(animation.effect) ? [] : [`effect:${animation.effect ?? "effect"}`];
  const word = animation.kind === "custom" ? "move" : animation.kind ?? "move";
  const families = familiesOf(animation);
  return (families.length ? families : ["none"]).map((family) => `${word}:${family}`);
}

/** The sorted kinds on a layer: its animations (effects by name, moves by what they change) and its move. */
export function layerKinds(layer) {
  const kinds = new Set((layer.animations ?? []).flatMap(animationKinds));
  if (layer.move?.name) kinds.add(`set:${layer.move.name}`);
  return [...kinds].sort();
}

// Technique tags a kind stands for, so a stack can be set beside the style bible's moves and moments.
const KIND_TAGS = { "effect:rgb-shift": ["rgb-split"], "effect:zoom-blur": ["motion-blur"], "effect:directional-blur": ["motion-blur"], "effect:spin-blur": ["motion-blur"],
  "effect:wiggle": ["shake"], "effect:grain": ["grain"], "effect:vignette": ["vignette"], "effect:glitch": ["glitch-hit"], "overlay:rectangle": ["flash"], "overlay:ellipse": ["flash"] };
const tagsOf = (kind) => KIND_TAGS[kind] ?? (kind.startsWith("set:") ? [kind.slice(4)] : []);

// The first second a layer is shown: its first Show, null with none (always on screen).
const shownFrom = (layer) => {
  const starts = (layer.animations ?? []).filter((animation) => animation.kind === "show").map((animation) => animation.start).filter(Number.isFinite);
  return starts.length ? Math.min(...starts) : null;
};

// ---- text styles ----

const BANDS = [[0.045, "caption"], [0.08, "body"], [0.16, "title"]];
const bandOf = (share) => (BANDS.find(([limit]) => share < limit)?.[1] ?? "display");
const weightOf = (value) => { const weight = Number(value) || 400; return weight <= 300 ? "light" : weight <= 500 ? "regular" : weight <= 700 ? "bold" : "black"; };
const ROLES = new Set(["headline", "hero", "subhead", "body", "caption", "label", "cta", "display"]);

// How a text comes in: its first In or Move, by what it changes, else cut (no entrance).
function entranceOf(layer) {
  const first = (layer.animations ?? []).filter((animation) => animation.kind === "in" || animation.kind === "custom")
    .sort((a, b) => (a.start ?? 0) - (b.start ?? 0))[0];
  if (!first) return "cut";
  if (first.unit && first.unit !== "layer" && first.stagger > 0) return `per-${first.unit}`;
  return familiesOf(first).join("+") || "none";
}

/** The scene's footage shots {src, at, end, still, lo, hi, layer} in time order (twin layers of one file count once). */
export function footageShots(scene) {
  const seconds = Number(scene?.duration) || 0;
  const layers = scene?.layers ?? [];
  const found = [];
  for (const [index, layer] of layers.entries()) {
    if ((layer.type !== "video" && layer.type !== "image") || !layer.src || layer.visible === false || layer.enabled === false || layer.cutoutOf) continue;
    // A picture inside a group or marked as a logo or decoration is part of a card, not a footage shot.
    if (layer.type === "image" && (layer.parentId || ["logo", "decor", "background", "ui"].includes(layer.role))) continue;
    // A still image shows for the whole scene unless it has Show and Hide; a GIF plays like a clip.
    const still = layer.type === "image" && !(isGifLayer(layer) && layer.mediaDuration > 0);
    for (const part of shownParts(layer, seconds, still)) {
      if (!(part.end - part.start > EPS)) continue;
      const lo = still ? null : mediaSoundTime(layer, part.start), hi = still ? null : mediaSoundTime(layer, part.end);
      found.push({ layer, index, src: layer.src, at: part.start, end: part.end, still, ...(still ? {} : { lo: Math.min(lo, hi), hi: Math.max(lo, hi) }) });
    }
  }
  found.sort((a, b) => a.at - b.at || a.index - b.index);
  // Two layers of one file on screen together (a blurred copy behind a sharp one) are one shot.
  const shots = [];
  for (const shot of found) {
    const twin = shots.find((other) => other.src === shot.src && Math.min(other.end, shot.end) - Math.max(other.at, shot.at) >= 0.5 * Math.min(other.end - other.at, shot.end - shot.at));
    if (!twin) shots.push(shot);
  }
  return shots;
}

/** True when the scene's footage shots differ from `was`'s (a shot added, removed, moved or re-cut): an edit's receipt says the line then. */
export function shotsChanged(was, scene) {
  const key = (item) => footageShots(item).map((shot) => `${shot.src}|${round(shot.at, 3)}|${round(shot.end, 3)}|${shot.still ? "still" : round(shot.lo, 3)}`).join(";");
  return key(was ?? { layers: [] }) !== key(scene);
}

/**
 * The variety facts of a scene: {shots, files, breadth, reshown, stacks, cards}. `declared`: the style
 * bible's moves and moments, as technique tags (and move names).
 * `originOf(src)`: {id, title, offset} of the video a file was cut from (offset: where the file starts in it, null if unknown), or null.
 * breadth  {files: [{src, title, files, seconds, share, shots}] sources, most first, effective, run: {src, title, shots}}; `files` is the source count, `fileCount` the file count
 * reshown  {shots, seconds, list: [{layer, src, at, seconds, from, lo, hi, still}] most first}
 * stacks   {distinct, top: {kinds, count, declared, undeclared}, common: [kinds on COMMON_SHARE of shots]}
 * cards    [{role, count, styles, top: {style, count}}] most cards first (roles with 2+ texts)
 */
export function varietyFacts(scene, { declared = [], originOf = null } = {}) {
  // A shot's source: the video it was cut from when `originOf(src)` knows it ({id, title, offset}: offset is
  // where the file starts in that video, null when unknown), else its file. Clip times then count in the video.
  const shots = footageShots(scene).map((shot) => {
    const origin = originOf?.(shot.src) ?? null;
    if (!origin?.id) return { ...shot, key: shot.src, known: true };
    const known = shot.still || Number.isFinite(origin.offset);
    const shift = shot.still || !known ? 0 : origin.offset;
    return { ...shot, key: `origin:${origin.id}`, title: origin.title || null, known, ...(shot.still ? {} : { lo: shot.lo + shift, hi: shot.hi + shift }) };
  });
  const layers = scene?.layers ?? [];
  const known = new Set(declared);
  const facts = { shots: shots.length, files: 0, fileCount: 0, breadth: null, reshown: { shots: 0, seconds: 0, list: [] }, stacks: null, cards: [] };

  // 1. Source breadth: time per source (the union of its shots' edit times), share and effective number.
  if (shots.length) {
    const byFile = new Map();
    for (const shot of shots) {
      const entry = byFile.get(shot.key) ?? { key: shot.key, src: shot.src, title: shot.title ?? null, srcs: new Set(), times: [], shots: 0 };
      entry.times.push([shot.at, shot.end]);
      entry.shots += 1;
      entry.srcs.add(shot.src);
      byFile.set(shot.key, entry);
    }
    const files = [...byFile.values()].map((entry) => ({ key: entry.key, src: entry.src, title: entry.title, files: entry.srcs.size, shots: entry.shots, seconds: unionLength(entry.times) }));
    const total = files.reduce((sum, file) => sum + file.seconds, 0) || 1;
    for (const file of files) file.share = file.seconds / total;
    files.sort((a, b) => b.seconds - a.seconds);
    const titles = new Map(files.map((file) => [file.key, file.title]));
    let run = { key: shots[0].key, src: shots[0].src, title: shots[0].title ?? null, shots: 0 }, now = { key: null, shots: 0 };
    for (const shot of shots) {
      now = shot.key === now.key ? { ...now, shots: now.shots + 1 } : { key: shot.key, src: shot.src, title: titles.get(shot.key) ?? null, shots: 1 };
      if (now.shots > run.shots) run = now;
    }
    facts.files = files.length;
    facts.fileCount = new Set(shots.map((shot) => shot.src)).size;
    facts.breadth = { files, effective: 1 / files.reduce((sum, file) => sum + file.share ** 2, 0), run };
  }

  // 2. Reshown stretches: source time (or the same picture) that an earlier shot already showed.
  for (const [position, shot] of shots.entries()) {
    const ranges = [];
    let first = null;
    for (const other of shots.slice(0, position)) {
      // Another file of the same video counts when both files' places in it are known.
      if (other.key !== shot.key || (other.src !== shot.src && (!other.known || !shot.known || shot.still || other.still))) continue;
      // A picture shown again is the same picture; a clip overlaps by file time. Starts within
      // SAME_SHOT file seconds are one shot, even when the lengths differ a little.
      let overlap = null;
      if (shot.still) overlap = [0, shot.end - shot.at];
      else {
        const lo = Math.max(shot.lo, other.lo), hi = Math.min(shot.hi, other.hi);
        overlap = hi - lo > EPS ? [lo, hi] : Math.abs(shot.lo - other.lo) <= SAME_SHOT ? [shot.lo, shot.lo + Math.min(shot.hi - shot.lo, other.hi - other.lo)] : null;
      }
      if (!overlap) continue;
      ranges.push(overlap);
      first ??= other.at;
    }
    const seconds = unionLength(ranges);
    if (seconds <= EPS) continue;
    facts.reshown.list.push({ layer: shot.layer.name || shot.layer.id, src: shot.src, title: shot.title ?? null, video: shot.key !== shot.src, at: shot.at, seconds, from: first, still: shot.still,
      lo: shot.still ? null : Math.min(...ranges.map((range) => range[0])), hi: shot.still ? null : Math.max(...ranges.map((range) => range[1])) });
  }
  facts.reshown.shots = facts.reshown.list.length;
  facts.reshown.seconds = facts.reshown.list.reduce((sum, entry) => sum + entry.seconds, 0);
  facts.reshown.list.sort((a, b) => b.seconds - a.seconds || a.at - b.at);

  // 3. Move stacks: each shot's layer kinds, and the shapes (a short flat shape that starts on the
  // shot, like a flash) that come with it. Text and groups are the cards' measure.
  if (shots.length) {
    const taken = new Set(shots.map((shot) => shot.layer));
    const withKinds = shots.map((shot) => ({ shot, kinds: new Set(layerKinds(shot.layer)) }));
    for (const layer of layers) {
      if (taken.has(layer) || layer.parentId || layer.visible === false || !["rectangle", "ellipse"].includes(layer.type)) continue;
      const from = shownFrom(layer);
      if (from === null) continue;
      const on = withKinds.findLast((entry) => entry.shot.at - 0.03 <= from && from < entry.shot.end);
      if (on) on.kinds.add(`overlay:${layer.type}`);
    }
    const stacks = new Map();
    for (const { kinds } of withKinds) {
      const key = [...kinds].sort().join(" + ") || "no animation";
      stacks.set(key, (stacks.get(key) ?? 0) + 1);
    }
    const [topKey, topCount] = [...stacks].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0];
    const topKinds = topKey === "no animation" ? [] : topKey.split(" + ");
    const isDeclared = (kind) => tagsOf(kind).some((tag) => known.has(tag));
    const counts = new Map();
    for (const { kinds } of withKinds) for (const kind of kinds) counts.set(kind, (counts.get(kind) ?? 0) + 1);
    const common = [...counts].filter(([, count]) => count / shots.length >= COMMON_SHARE).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([kind]) => kind);
    facts.stacks = { distinct: stacks.size, top: { kinds: topKinds, count: topCount, declared: topKinds.filter(isDeclared), undeclared: topKinds.filter((kind) => !isDeclared(kind)) },
      common, undeclaredCommon: common.filter((kind) => !isDeclared(kind)) };
  }

  // 4. Card styles: text layers by role, the share in the commonest style of the role.
  const height = Number(scene?.height) || 1080;
  const byRole = new Map();
  for (const layer of layers) {
    if (layer.type !== "text" || layer.visible === false || !String(layer.text ?? "").trim()) continue;
    const band = bandOf((Number(layer.fontSize) || 0) / height);
    const role = ROLES.has(layer.role) ? layer.role : band;
    const style = `${String(layer.fontFamily ?? "").trim() || "default"} ${weightOf(layer.fontWeight)} ${band}, ${entranceOf(layer)} in`;
    const entry = byRole.get(role) ?? { role, count: 0, styles: new Map() };
    entry.count += 1;
    entry.styles.set(style, (entry.styles.get(style) ?? 0) + 1);
    byRole.set(role, entry);
  }
  facts.cards = [...byRole.values()].filter((entry) => entry.count >= 2).map((entry) => {
    const [style, count] = [...entry.styles].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0];
    return { role: entry.role, count: entry.count, styles: entry.styles.size, top: { style, count } };
  }).sort((a, b) => b.count - a.count || a.role.localeCompare(b.role));
  return facts;
}

/** What makes the edit narrow, in words ([] when nothing does): the reasons the line offers other material. */
export function varietyNarrow(facts) {
  const reasons = [];
  const file = facts?.breadth?.files?.[0];
  if (file && facts.files > 1 && facts.shots >= MIN_SHOTS && file.share > TOP_FILE_SHARE) reasons.push("file");
  if (file && facts.files === 1 && facts.shots >= MIN_SHOTS) reasons.push("file");
  // The same look is one stack on most shots, or the same few kinds on nearly all of them.
  const stacks = facts?.stacks;
  if (stacks && facts.shots >= MIN_SHOTS && ((stacks.top.count / facts.shots > TOP_STACK_SHARE && stacks.top.undeclared.length) || stacks.undeclaredCommon.length >= COMMON_KINDS)) reasons.push("stack");
  if (facts?.reshown?.shots >= RESHOWN_SHOTS) reasons.push("reshown");
  return reasons;
}

const pct = (share) => `${Math.round(share * 100)}%`;
const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
const fileRange = (entry) => (entry.still ? "the same picture" : `${entry.video ? "video" : "file"} ${round(entry.lo)}-${round(entry.hi)} s`);

/**
 * The line: `variety: 36 shots from 5 files ... · reshown ... · stacks ... · cards ... · offer ...`, or ""
 * when there are under 2 shots and no card role to speak of. `nameOf(src)` names a file; `pool`: unused
 * scanned shots [{label}] (the offer names them first).
 */
export function varietyLine(facts, { nameOf = (src) => String(src).split("/").pop(), pool = [] } = {}) {
  if (!facts || (facts.shots < 2 && !facts.cards.length)) return "";
  const parts = [];
  if (facts.breadth && facts.shots >= 2) {
    const { files, effective, run } = facts.breadth;
    // A source is a video (its title) or a file; shots cut from one video count as one source.
    const label = (entry) => entry.title || nameOf(entry.src);
    const merged = facts.fileCount > facts.files;
    const top = files.slice(0, FILES_SHOWN).map((file) => `${label(file)} ${plural(file.shots, "shot")}, ${pct(file.share)}`).join(", ");
    parts.push(`${plural(facts.shots, "shot")} from ${plural(facts.files, merged ? "source" : "file")} (${merged ? `${plural(facts.fileCount, "file")}${facts.files === 1 ? " all cut from one video" : ", some cut from the same video"}; ` : ""}${round(effective)} effective; longest run ${run.shots} from ${label(run)}; most time: ${top})`);
    const { reshown } = facts;
    parts.push(reshown.shots
      ? `reshown: ${plural(reshown.shots, "shot")} show ${round(reshown.seconds)} s again (${reshown.list.slice(0, RESHOWN_SHOWN).map((entry) => `${entry.layer} repeats ${round(entry.seconds)} s of ${entry.title || nameOf(entry.src)}, ${fileRange(entry)}, first shown at ${round(entry.from)} s`).join("; ")}${reshown.shots > RESHOWN_SHOWN ? `; +${reshown.shots - RESHOWN_SHOWN} more` : ""})`
      : "reshown: none");
  }
  if (facts.stacks) {
    const { distinct, top, common } = facts.stacks;
    const kinds = (list) => list.slice(0, KINDS_SHOWN).join(", ") + (list.length > KINDS_SHOWN ? ` +${list.length - KINDS_SHOWN}` : "");
    const motif = top.declared.length ? `declared motif: ${kinds(top.declared)}${top.undeclared.length ? `; not declared: ${kinds(top.undeclared)}` : ""}` : "no declared motif";
    parts.push(`stacks: ${plural(distinct, "distinct stack")}, the commonest on ${top.count} of ${facts.shots} shots (${top.kinds.length ? kinds(top.kinds) : "no animation"}; ${motif})`
      + (common.length ? `; on ${pct(COMMON_SHARE)}+ of shots: ${kinds(common)}` : ""));
  }
  if (facts.cards.length) parts.push(`cards: ${facts.cards.slice(0, ROLES_SHOWN).map((card) => `${card.role} ${card.count} texts, ${plural(card.styles, "style")} (${card.top.count} of ${card.count} in ${card.top.style})`).join("; ")}`);
  const narrow = varietyNarrow(facts);
  if (narrow.length) {
    const other = pool.slice(0, 3).map((entry) => entry.label);
    const oneVideo = facts.files === 1 && facts.fileCount > 1;
    const offer = oneVideo ? `every shot comes from one video${facts.breadth.files[0].title ? ` (${facts.breadth.files[0].title})` : ""}: notes {action:"needs"} asks for other footage, and library {topic:"footage", search} finds other sources${other.length ? `; unused scanned shots: ${other.join(", ")}` : ""}`
      : other.length ? `unused scanned shots to try first: ${other.join(", ")} (look {mode:"source"} shows one)`
        : "no other scanned material: notes {action:\"needs\"} asks for more footage";
    parts.push(`offer (advice, never a gate): ${offer}${narrow.includes("stack") ? "; library {topic:\"moves\"} lists other moves for the shots that share a stack" : ""}`);
  }
  return `variety: ${parts.join(" · ")}`;
}

/** The line for a saved scene (see varietyFacts, varietyLine). */
export const sceneVarietyLine = (scene, { declared = [], originOf, nameOf, pool } = {}) => varietyLine(varietyFacts(scene, { declared, originOf }), { nameOf, pool });
