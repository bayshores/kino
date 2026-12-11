// Building-block operation metadata, pre-flight translation/validation, declaration tracking,
// and library text formatting extracted from backend/agent/blocks.mjs.
import { FACE_PARTS } from "../../engine/footage/faceParts.js";
import { AROUND_SIDES } from "../../engine/subjectRoom.js";
import { ALIGNMENTS } from "../../engine/arrange.js";
import { expandVideoFormat, VIDEO_FORMATS, VIDEO_FORMAT_NAMES } from "../../engine/blocks/videoFormats.js";
import { settingsFrom, SETTING_KEYS } from "../../engine/blocks/recipe.js";
import { readMoveInput } from "../../engine/blocks/move.js";
import { MOVES, MOVE_NAMES, RENAMED_MOVES, moveOf } from "../../engine/blocks/moves/index.js";
import { EFFECTS } from "../../engine/effects/catalog.js";
import { describeRecipes, recipeOf, RECIPE_NAMES, TRANSITIONS, TRANSITION_NAMES } from "../../engine/blocks/recipes/index.js";
import { LOOKS, LOOK_NAMES } from "../../engine/blocks/looks.js";
import { NAMED_SLOTS, parseFormat, slotBox } from "../../engine/blocks/formats.js";
import { parseAt } from "../../engine/blocks/timing.js";
import { DURATIONS, EASING_TOKENS, FEELS } from "../../engine/blocks/tokens.js";
import { MOTION_FEELS, VARY_KINDS } from "../../engine/blockFields.js";
import { EXAMPLES } from "../../engine/blocks/examples.js";
import { closest, nearMiss } from "./refs.mjs";
import { isSlot } from "./blocks-layout.mjs";
import { PLANNED_MOVES, SHOT_LAYERS } from "../../engine/board.js";
import { PRESET_DEFINITIONS } from "../../engine/presetCatalog.js";
import { BOARD_BUILD } from "./board-build.mjs";
import { SOURCE_LIMITS } from "../../engine/sources.js";
import { FOOTAGE_FIELDS, readFootageList, readLines } from "./footage.mjs";
import { CARD_NAMES } from "../../engine/footage/cards.js";
import { treatmentNamed, TREATMENT_NAMES } from "../../engine/footage/treatments.js";
import { PACE_NAMES } from "../../engine/footage/pace.js";
import { isRecord } from "../../engine/numbers.js";
import {
  COMPOSE_KEYS, MOVE_FIELDS, MOVE_KEYS, compositionInput, idBase, moveFieldKey, moveInputOf,
  problem, readCompose, sceneLabel, slug,
} from "./blocks-helpers.mjs";

const NEW_ID = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$/;
const NAME = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,47}$/;
const CUE_NAME = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/;
const MAX_VARIANTS = { layout: 5, timing: 2, look: 4, deck: 3, format: 3 };
const FORMAT_VARIANTS = ["9:16", "1:1", "4:5"];
// The move ids earlier ops of the same edit took (one resolver per edit), so two draw-on moves in
// one edit become draw-on and draw-on-2 instead of the second making the first again.
const batchMoveIds = new WeakMap();
// The names a board shot's move may give: every move, transition, recipe and preset, plus each
// craft-plan move built as an edit op (frame, the 2D camera) or a scene setting (drift), added below OPERATIONS.
const SHOT_FIELDS = ["id", "cue", "dur", "pacing", ...SHOT_LAYERS, "move", "why", "speed", "lift", "drop", "alts"];
export const BOARD_MOVE_NAMES = new Set([...MOVE_NAMES, ...TRANSITION_NAMES, ...RECIPE_NAMES, ...Object.keys(PRESET_DEFINITIONS).filter((name) => name !== "custom-text")]);

/** For a board shot's bad move.ref: a sentence on what this project accepts now. */
export function referenceHelp(refs) {
  if (!Array.isArray(refs)) return () => "";
  const plain = (name) => String(name).toLowerCase().replace(/^yt:/, "");
  const shown = refs.map((ref) => ref.keys?.[0] ?? ref.id);
  const names = refs.flatMap((ref) => [...(ref.keys ?? []), ref.id].map((name) => ({ name: plain(name), shown: ref.keys?.[0] ?? ref.id })));
  // The saved names (or the save call) are said once per refusal, with the first shot that needs them.
  let said = false;
  const once = (text) => { if (said) return ""; said = true; return text; };
  return (sent) => {
    if (!names.length) return once('No reference is saved in this project: save one with library {topic:"inspire", name:"save yt:<id> as <key>", take:"<what this edit takes from it>"} (ids come from library {topic:"inspire"}), then send ref "<key>@<seconds>".');
    const base = typeof sent === "string" ? plain(sent.trim().replace(/@.*$/, "")) : "";
    const exact = names.find((entry) => entry.name === base);
    // The key is right but the text already has its "@": the seconds are what is wrong, so say how they are written.
    if (exact && /@/.test(sent)) return `"${exact.shown}" is saved, but its seconds are not valid: write digits with up to 2 decimals and no unit (e.g. "${exact.shown}@3.2").`;
    if (exact) return `"${String(sent).trim()}" is saved as ${exact.shown}: send ref "${exact.shown}@<seconds>", the second of it the shot copies.`;
    const near = base ? nearMiss(base, names.map((entry) => entry.name)) : null;
    const close = near ? names.find((entry) => entry.name === near) : null;
    if (close) return `The closest saved reference is ${close.shown}: send ref "${close.shown}@<seconds>".`;
    return once(`Saved now: ${shown.slice(0, 6).join(", ")}${shown.length > 6 ? ` (+${shown.length - 6} more)` : ""}. Send ref "<one of them>@<seconds>".`);
  };
}

// ---- the operations and their rules --------------------------------------------------------
const OPERATIONS = {
  recipe: {
    fields: ["name", "id", "sceneId", "at", "dur", "look", "brand", "feel", "role", "reduced", "copy", ...SETTING_KEYS, "out", "in"],
    rules: 'recipe {name, scene?, id?, at?, dur?, slot?, copy or its fields (text, sub, …), media?, look?, brand?, feel?, seed?, align?, enter?, uppercase?, hero?, box?, color?, corner?, role?, reduced?}: adds a recipe\'s layers (box, color and corner: callout only). at: seconds, "after:<layer or animation>", "with:<…>+0.1", "cue:<name>" or "auto" (the default: when the last entrance ends). dur: seconds until it has left (left out, it stays to the end). The same id again makes it again with your changes. A transition between two recipes: recipe {name:"push"|"cut-on-motion"|"mask-wipe", out:<recipe id>, in:<recipe id>, at?}.',
  },
  move: {
    fields: ["name", "id", "sceneId", "remove", ...MOVE_KEYS, ...MOVE_FIELDS],
    rules: 'move {name, at, align?, dur?, scene?, id?, seed?, reduced?, look?, brand?, …its fields}: builds a designed set piece (zoom-through, whip-pan, caption-words, …) from your layers, pictures and brand. at: seconds or any at form ("cue:drop", "after:title.in"); align: start, center or end puts the span starting at, centered on or ending at at; land puts its landing point (a flash\'s peak, a whip\'s cut, the end of a punch-in\'s snap) on at and is the default at "cue:<name>" (start is the default at seconds). Layer fields take names or codes of top-level layers (give a group for nested ones; type-on, accent-hit and light-sweep take a layer inside a group as itself). The same id again makes it again with your changes; {name, id, remove:true} takes it away. id names its parts (<id>-<part>) and the animations it puts on your layers (<id>.<role>-<name>). library {topic:"moves"} lists them; library {topic:"moves", name} gives one\'s fields and an example.',
  },
  compose: {
    fields: ["sceneId", "id", "name", "videoType", "from", ...COMPOSE_KEYS.filter((key) => key !== "type"), ...FOOTAGE_FIELDS],
    rules: 'compose {footage:[media or {media, in?, out?}], music?, voice?, treatment?: calm|story|punchy|loud, pace?: promo|velocity, accents?, cards?, cardGap?, lines?, duration?, format?, seed?, title?, end?}: a whole edit from footage (moments, cuts on the beat, layouts, captions, title, end card, mix, and the deck cards as made graphics on a drop, a face or a new section, one per cardGap 5 s; cards adds more, false none), then check fixes it; without a voice the best spoken lines of the clips stay heard, captioned, music ducked (lines: a number, [texts] or false; default up to one per 6 s); dry_run:true gives the plan in words. pace cuts pictures as runs of whole beats on the beat grid, the rate changing only at a phrase line (promo about 2 beats a shot, velocity 1), calm open, ending twice as fast; accents:true zoom-punches the downbeats (off by default), never under words. compose {format?, duration?, look?, brand?, feel?, type?: promo|ad|clip|explainer|sting|other, seed?, fps?, reduced?, beats:[{recipe, copy or its fields, media?, dur?, slot?, transition?, id?, seed?, hero?, region?}], scene?, id?, name?}: builds a whole scene, beat after beat. A promo or ad needs a logo beat (logo-sting, logo-build, wordmark-type) starting by 3.8 s and a hero: device-slide with a picture, or a feature-callout, whose card then fills its slot. A screenshot pushes into region [x, y, w, h] (% of the picture; its busiest part when left out; false keeps it still); screen-detail lifts that part. Left out, scene is the only scene when it is empty or composed; otherwise a new scene (id names it). On a composed scene it changes only the fields you give and keeps your own layers. duration stretches the beats to fill it. compose {from:"board"}: builds the storyboard as planned in its scene: one layer per shot in board order (file, in-point, crop, length, text; its move when it fits: a camera push is a frame op from the crop to 90% of it toward the subject over the shot, an impact-accent takes the song seam or accent on the shot\'s cue as its reason and kind, else a hit; the receipt prints each op so you can change it), the board\'s music kept where it is; again replaces only what it made.',
  },
  format: {
    fields: ["name", "slots", "aspect", "sceneId", "id", "seed"],
    rules: 'format {name, slots:{…}, aspect?, scene?, id?, seed?}: a whole video in a designer-tuned format (product-launch, app-demo, social-promo, feature-announcement, testimonial): its frame, length, beats, pacing, look, transitions and music cues are set; slots fill it (text, lists, imported pictures, logo or name, music, brand). Copy that needs longer than a beat\'s planned length makes the video longer. It is a compose scene, so variants, retime and compose {scene} change it after. library {topic:"formats", name} gives the slots and an example.',
  },
  variants: {
    fields: ["sceneId", "count", "vary", "formats"],
    rules: 'variants {scene, vary?:"layout"|"timing"|"look"|"deck"|"format", count?, formats?}: new scenes beside a composed scene: layout tries other seeds (up to 5), timing the other feels (2), look the other looks (4), deck the project\'s next decks (3: seed, transition, entrances, camera and texture cards; the note says which cards are left to build), format composes it again in each of formats (default ["9:16", "1:1", "4:5"]; a compose {footage} scene too, cropped on its marked subjects), then check {fix:"auto"} runs on each and finished says what is left. look {mode:"variants", scene} shows them side by side (deck: the first 8 s); pick_variant {scene} marks the one to keep (a deck variant\'s deck becomes the project\'s).',
  },
  pick_variant: { fields: ["sceneId"], rules: "pick_variant {scene}: marks this scene as the chosen one of its variant set (the others stay until you delete_scene them)." },
  place: {
    fields: ["layerIds", "layerId", "sceneId", "below", "above", "left_of", "right_of", "gap", "align", "slot", "valign", "on", "of", "at", "offset", "around", "side", "follow"],
    rules: "place {layers, below|above|left_of|right_of: <layer>, gap?, align?: start|center|end} moves layers (as one group) next to another layer; place {layers, slot, align?: left|center|right, valign?: top|middle|bottom} moves them into a slot (C2:E4, center, bottom, …); place {layers, on: mouth|eyes|between-eyes|face|above-head, of: <video layer>, at?, offset?: [x, y]} centers them on that part of the face the footage shows at at (default: the layers' first entrance): a mark_subject box with that part is exact, a head mark or a face kino found is an estimate from the box (look to confirm; offset moves it by % of the face box). place {layers, around: <video layer or cut-out>|\"subject\", side?: left|right|above|below|split, at?, gap?, follow?} sets text in the safe room beside, above, below or split at a word gap around the marked subject (a mark_subject box, or a cut_out copy's measured subject; \"subject\" finds the shot under the text), clear of it for the whole time the text shows (follow:true moves it with the subject instead), shrunk to that room when needed; the receipt prints the room on each side and the share of letter area inside the subject box before and after.",
  },
  align: {
    fields: ["layerIds", "layerId", "sceneId", "to", "within"],
    rules: "align {layers, to: left|center|right|top|middle|bottom (or a list of two), within?: safe|frame|<slot>|<layer>}: lines each layer up with an edge or the centre of the safe area (the default), the frame, a slot or a layer.",
  },
  distribute: {
    fields: ["layerIds", "sceneId", "axis", "within"],
    rules: "distribute {layers, axis?: x|y, within?}: equal gaps between 3 or more layers, keeping the first and last in place; with within (2 or more), from its start to its end.",
  },
  stack: {
    fields: ["layerIds", "sceneId", "direction", "gap", "slot", "align"],
    rules: "stack {layers, direction?: down|right, gap?, slot?, align?: start|center|end}: puts layers one after another in the order given, from the first layer's place or the slot's corner.",
  },
  fit: {
    fields: ["layerIds", "layerId", "sceneId", "into"],
    rules: "fit {layers, into?: safe|frame|<slot>|<layer>}: shrinks layers that do not fit (text by its width, then its font size, never below the readable minimum) and moves them inside.",
  },
  frame: {
    fields: ["layerId", "sceneId", "rect", "at", "to", "cut", "dur"],
    rules: 'frame {layer, rect:[x, y, w, h], at, to?, cut?, dur?}: the 2D camera. It moves the layer\'s group (one named <layer>-camera is made around it when it has none; nothing looks different) so the region rect (% of the layer) fills the frame, centered (to:"center", the default), or sits with its center at x, y and w wide (to:[x, y, w], % of the frame). cut:true jumps there at `at` (a stepped punch-in or an axial cut, exempt from speed_jump); otherwise an expo-out move of dur seconds (default 0.7). Several frame ops make a sequence: each starts from where the camera is at its time.',
  },
  set_cue: { fields: ["name", "at", "time", "layerId", "media"], rules: 'set_cue {name, at | layer, media}: a named moment (a marker) that at:"cue:<name>" points at. at is seconds or any other at form. Or layer + media: pinned to media seconds into a video or audio clip\'s file; it follows the clip when trimmed, moved or sped up (not a Speed animation).' },
  remove_cue: { fields: ["name"], rules: "remove_cue {name}: removes a marker you set." },
  set_brand: {
    fields: ["name", "colors", "fonts", "logos", "motion"],
    rules: "set_brand {name, colors?: {bg, surface, text, accent, accent2}, fonts?: [{family, weight?}] (headlines, then body), logos?: [{media}|{text}], motion?: snappy|smooth|calm}: makes or replaces a brand kit. compose and recipe take brand (the only kit when left out).",
  },
  remove_brand: { fields: ["name"], rules: "remove_brand {name}: removes a brand kit (scenes keep their colours)." },
  make_template: {
    fields: ["sceneId", "intro", "outro", "fields"],
    rules: "make_template {scene, intro?, outro?, fields?: [{name, layer, property}]}: the first intro and last outro seconds keep their timing when the scene is retimed; fields are what use_template may change (default: every text and picture).",
  },
  use_template: {
    fields: ["template", "sceneId", "id", "name", "values", "duration"],
    rules: "use_template {template, id?, name?, values?: {field: value}, duration?}: a new scene copied from a template scene, with its fields set and, with duration, retimed.",
  },
  retime: {
    fields: ["sceneId", "duration", "snap", "from", "to", "reach"],
    rules: "retime {scene, duration}: changes a scene's length. A template keeps its intro and outro timing and stretches the middle; a composed scene is composed again; any other scene keeps its first and last 15%. retime {scene, snap:\"song\", from, to, reach?}: each picture cut from from to to (seconds) moves to the nearest strong song onset within reach (default half the median shot there), else the nearest beat; every layer keeps its file time, and a cut that would cut a kept line or run a clip past its file stays and is named (topic mix).",
  },
  shift: {
    fields: ["sceneId", "at", "by"],
    rules: "shift {at, by, scene?}: a ripple insert. Everything at or after at (layer play times, animations, cues, captions, rests) moves by seconds and the scene grows by by; an animation running across at stretches. A negative by takes out the by seconds before at, refused when something starts or ends in them. at takes any at form (\"cue:win\").",
  },
  mark_subject: {
    fields: ["layerId", "t", "box", "part", "shows"],
    rules: 'mark_subject {layer, t, box, part?, shows?}: marks the subject in a video layer\'s source frame at scene time t, after you looked at it (no t: the frame of your last look at that layer; a look anywhere in the same shot of the file counts as seen). box is [x, y, w, h] in % of the source (look {mode:"source"} draws the grid; x, y is the top-left corner); kino keeps it at that moment of the file. part names a deliberate part crop (part:"eyes" for a strip). shows names what of the ask this frame shows (the word ask_unmet names; it counts only at a second you looked at). Send shows without box when it stands in the background: the subject boxes stay as they are (shows with box:null removes that mark). box:null removes the box at that frame. Mark each shot\'s start, middle and end (a listed end is the next shot\'s first frame: mark 0.05 s before it), and every 0.5 s where the subject moves.',
  },
  frame_shot: {
    fields: ["layerId", "layerIds", "sceneId"],
    rules: 'frame_shot {layer | layers}: kino\'s own framing for video layers placed by hand: a crop on the subject marked (mark_subject), else on the faces kino found in the file, or the whole shot as a card over a blurred copy of itself when no crop keeps them. kino reads the file\'s size and the faces a full check saved (none yet: the receipt says so). mark_subject first to aim it; a layer in a group is refused.',
  },
  match_references: {
    fields: ["sceneId", "layerId", "layerIds", "remove", "lower", "made"],
    rules: 'match_references {scene?, layer? | layers?, remove?, lower?, made?}: made:true also places the made techniques your references\' labels name (else your deck\'s unused cards) on song cues and subject shots, each value printed, with the made share before and after (made:[names] your own; left out, the receipt names what made:true would place); it brings each shot\'s mean brightness inside your saved references\' range (2 or more measured): a dark shot to the lower third of it (never above their median); a shot brighter than every reference is brought down only with lower:true; contrast only when a shot is flatter than every reference, never past its highlights. Exposure only, never a reference\'s color. Each grade is a color-grade <layer>.match-ref (stops with a soft shoulder); shots inside the range are left alone; sending it again replaces its grades; remove:true takes them off. compose {footage} runs it unless match:false.',
  },
  lift_dark: {
    fields: ["sceneId", "layerId", "layerIds", "target", "grain", "reduced", "remove"],
    rules: 'lift_dark {layer | layers, target?, grain?, reduced?, remove?}: brightens dark shots with a curve read from each shot\'s own tones: the black point stays, the mids rise to target (mean luma 0 to 255; left out, the median of the scene\'s other shots), the highlights roll off; from a 1 stop lift a small grain matched to the curve breaks up compression blocks (grain:false leaves it off, a number sets its amount; one grain per source pixel; still under reduced motion or reduced:true). A video whose codec block grid measures 1.5 times the steps inside the blocks gets a deblock <layer>.lift-deblock before the curve; the receipt gives the block step before and after. Effects <layer>.lift (curves) and <layer>.lift-grain; again replaces them; remove:true takes them off. The receipt: mean and contrast (p90-p10) before and after, beside a plain gamma to the same mean.',
  },
  deblock_upscaled: {
    fields: ["sceneId", "layerId", "layerIds", "ratio", "remove"],
    rules: 'deblock_upscaled {layer? | layers?, ratio?, scene?, remove?}: for video and picture layers drawn over ratio times their file (default 1.3, soft_upscale\'s line; left out: every such layer in the scene) it measures the source\'s codec block step on the source grid at the largest scale, on 3 full-size frames of the layer drawn alone with its grain left off, and where the steps on the grid lines are 1.5 times or more those inside the blocks adds an ordinary deblock <layer>.upscale-deblock over the stretch drawn over the ratio (radius and threshold from the measure, as lift_dark\'s), first in the layer\'s effects so it runs before a curve or grain. Nothing is added to a layer under the ratio or one without blocks. The receipt per layer: the scale, the file pixels across the frame, the block step before and after. Again replaces them; remove:true takes them off.',
  },
  split_image: {
    fields: ["layerId", "sceneId", "boxes"],
    rules: 'split_image {layer, boxes:[{name, rect:[x, y, w, h]}]}: cuts a picture layer (a screenshot, a still of a screen recording) into pieces in place, real pixels: each piece <layer>-<name> is a clipping group (rect in % of the picture\'s box) holding the picture, so nothing moves until you animate it (move build-in). The picture is replaced by its pieces; a part in no box is no longer shown, so give a box for the background too. Split before animating; warns when the picture shows above 1.3x its pixels.',
  },
  source: {
    fields: ["name", "text"],
    rules: `source {name, text}: saves material the person gave you (their message, a README, a script, a transcript), word for word: up to ${SOURCE_LIMITS.text} characters each, ${SOURCE_LIMITS.count} in all; the same name replaces it, text:null removes it. check's own_words then names on-screen text whose words are in no source.`,
  },
  board: {
    fields: ["music", "shots", "calls", "open", "snap", "end"],
    rules: 'board {music, shots:[{cue, dur, pacing, media, in, crop, subject, follow, text, sound, move, why, speed?, lift?, drop?, alts?, id?}], calls?, open?}: the storyboard (undo and rev as any edit); each call replaces it. Shots in time order, no gaps: over the music layer, or the whole video when music is "none"; music may be an imported sound\'s src or id (kino adds its audio layer). While the board stop waits, a board edit saves and refreshes its ask. Every layer given, "none" when empty: media (an imported video or picture, or a video layer), in (file seconds), speed (the clip\'s playback speed, default 1: a shot uses dur × speed seconds of the file), lift (true or a mean luma 1 to 255: compose from board runs lift_dark on the shot), drop:true (the song\'s drop lands on this shot\'s cut: fit_music with no payoff takes its cue), crop [x, y, w, h] (% of the source, the video\'s shape) or "whole" (shown whole, such as a phone screen beside other things), subject {what, box, eyes?} (% of the source; eyes: the eye line\'s y), follow steady|track|sweep, text {text, family?, weight?, size?, y?, fill?} (y: center, % from the top; with family, weight, size or fill left out, the left-out fields take the words\' job, a payoff on the spine\'s timed payoff beat (no spine: a short last line) else a subtitle line, printed on the answer; more:[{text, size, y, family?, weight?, fill?}]: up to 2 more texts, each in its own place, such as a small line under a big name), sound {media, what} (a sound to add) and/or {keep:"all" | [from, to]} (the clip\'s own sound, file seconds: the layer you place for the shot keeps it, keep_line). move: the designed move {kind type|transition|camera|ui, name (a move, transition, recipe or preset; planned:true for a craft-plan move not built yet), ref "<reference key>@<seconds>"} (slow-push, push-in and zoom-in are read as push), or {none:"<reason>"}; without one the shot is plain (footage plus words). pacing beat_cut|phrase_flow|free; why: one line; calls: your own calls and your decisions on open items left to you (≤ 6); open: questions for the person (≤ 3). A shot sent without id keeps the id of the shot it continues (same clip and nearest in, or same text). look {mode:"board"} shows it; notes checkpoint {id:"board"} asks the person. board {snap:"beats"} moves the saved board\'s cuts after the song\'s turn onto its measured beats (the times look board lists); sent with shots, it saves them first. board {end: seconds} moves only the last shot\'s end (a gap at the end of the music or video).',
  },
};
const FIELD_ALIASES = [["scene", "sceneId"], ["layer", "layerId"], ["layers", "layerIds"]];

export const BLOCK_OPERATION_TYPES = Object.freeze(Object.keys(OPERATIONS));
// A planned craft move built as an edit op (frame) is a board move name, not "planned, not built yet".
for (const name of PLANNED_MOVES) if (Object.hasOwn(OPERATIONS, name)) BOARD_MOVE_NAMES.add(name);
// drift is built as a scene setting (scene.drift), not an op, so a camera shot may name it too.
for (const name of ["drift"]) BOARD_MOVE_NAMES.add(name);
// Other names a board move is read as: the camera push's technique tag and its usual words, and a
// move's old name (RENAMED_MOVES). compose {from:"board"} builds a camera push as a frame op.
export const BOARD_MOVE_ALIASES = Object.freeze({ "slow-push": "push", "slow push": "push", "push-in": "push", "push in": "push", "zoom-in": "push", ...RENAMED_MOVES });
export const isBlockOperation = (type) => typeof type === "string" && Object.hasOwn(OPERATIONS, type);

/** One op's rules, short enough to send with a refusal. */
export function blockRules(type) {
  return isBlockOperation(type) ? OPERATIONS[type].rules : undefined;
}

/** True for add_animation, update_animation or duplicate_layers with a relative time. */
export function needsTiming(operation) {
  if (operation?.type === "add_animation")
    return operation.at !== undefined || typeof operation.start === "string" || typeof operation.animation?.start === "string";
  if (operation?.type === "update_animation") return typeof operation.properties?.start === "string";
  // duplicate_layers {at:[times or cues]}: its times resolve here, then reach-geometry copies.
  if (operation?.type === "duplicate_layers") return operation.at !== undefined;
  return false;
}

// ---- translating (before anything is applied) ------------------------------------------------
const sceneRef = (resolver, value) => resolver.resolve(String(value), "scene");
// A layer may be one this edit makes (a recipe's part): those are found when the op runs.
function layerRef(resolver, value) {
  if (typeof value !== "string" || !value) throw problem("Each layer is a name, ID or code.");
  try { return resolver.resolve(value, "layer"); } catch { return value; }
}
function regionRef(resolver, value) {
  if (value === undefined || value === "safe" || value === "frame") return value;
  if (isRecord(value)) return value;
  if (typeof value !== "string") throw problem("within/into is safe, frame, a slot such as B2:E5, or a layer.");
  return isSlot(value) ? value.replace(/^slot:/i, "") : layerRef(resolver, value);
}
function freeId(resolver, base, kinds = ["scene", "layer", "animation"], start = 1) {
  for (let number = start; number < 500; number += 1) {
    const id = number === 1 ? base : `${base}-${number}`;
    if (!kinds.some((kind) => resolver.exists(kind, id))) return id;
  }
  throw problem(`No free ID for ${base}.`);
}
function onlyScene(document, what) {
  if (document.scenes.length === 1) return document.scenes[0].id;
  throw problem(`${what} needs scene when the project has more than one scene.`, document.scenes.map((scene) => scene.id).slice(0, 3));
}
const layerList = (operation) => operation.layerIds ?? (operation.layerId !== undefined ? [operation.layerId] : undefined);

// Shared validators removing duplication across recipe/move and footage-layer ops.
function checkStyleFlags(operation) {
  if (operation.dur !== undefined && (typeof operation.dur !== "number" || !(operation.dur > 0) || operation.dur > 600)) throw problem("dur is seconds, above 0.");
  if (operation.look !== undefined && !LOOK_NAMES.includes(operation.look)) throw problem(`Unknown look "${operation.look}".`, closest(String(operation.look), LOOK_NAMES));
  if (operation.feel !== undefined && !FEELS[operation.feel]) throw problem(`feel is one of ${Object.keys(FEELS).join(", ")}.`);
  if (operation.reduced !== undefined && typeof operation.reduced !== "boolean") throw problem("reduced is true or false.");
}

function checkBooleanFlag(operation, key, message) {
  if (operation[key] !== undefined && typeof operation[key] !== "boolean") throw problem(message);
}

// Resolves optional sceneId and merges layerId/layerIds into deduplicated layerIds.
function resolveTargetLayers(operation, resolver, { kindWords, required = false, max = 50, countMessage, keepEmpty = true } = {}) {
  if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
  if (operation.layerIds !== undefined && !Array.isArray(operation.layerIds)) throw problem(`layers is a list of ${kindWords} layer names or codes.`);
  const list = [...(operation.layerId !== undefined ? [operation.layerId] : []), ...(operation.layerIds ?? [])];
  if ((required && !list.length) || list.length > max) throw problem(countMessage);
  if (list.length || keepEmpty) operation.layerIds = [...new Set(list.map((ref) => layerRef(resolver, ref)))];
  delete operation.layerId;
}

// compose {footage}: the scene it builds in (the only scene when it is empty or was built from
// footage before, else a new one) and its fields, checked before anything is measured.
function translateFootage(operation, resolver, document) {
  const allowed = new Set(["type", "videoType", "sceneId", "id", "name", "format", "duration", "seed", ...FOOTAGE_FIELDS]);
  const unknown = Object.keys(operation).filter((key) => !allowed.has(key));
  if (unknown.length) throw problem(`compose {footage} has no field ${unknown.map((key) => `"${key}"`).join(", ")}. Its fields: footage, music, voice, treatment, pace, accents, cards, cardGap, lines, duration, format, seed, title, end, match, scene, id, name.`, [...new Set(unknown.flatMap((key) => closest(key, [...allowed])))].slice(0, 3));
  // cards: made graphics to add to the deck's (cards.js CARDS), or false for none; cardGap: seconds between them.
  // One name is a list of one; true is the deck's own cards (the default).
  if (typeof operation.cards === "string") operation.cards = [operation.cards];
  if (operation.cards === true) delete operation.cards;
  // A refusal's example (the retry's fix): the compose as sent with the one field corrected, not
  // the beats compose that is the op's usual example.
  const sentWith = (key, value) => {
    const { type: _type, videoType, sceneId, [key]: _old, ...rest } = operation;
    return { op: "compose", ...(sceneId !== undefined ? { scene: sceneId } : {}), ...(videoType !== undefined ? { type: videoType } : {}), ...rest, ...(value !== undefined ? { [key]: value } : {}) };
  };
  if (operation.cards !== undefined && operation.cards !== false && (!Array.isArray(operation.cards) || operation.cards.some((card) => !CARD_NAMES.includes(card)))) {
    const near = (card) => (CARD_NAMES.includes(card) ? card : closest(String(card), CARD_NAMES)[0]);
    const fixed = Array.isArray(operation.cards) ? [...new Set(operation.cards.map(near).filter(Boolean))] : [];
    throw Object.assign(problem(`cards is a list of ${CARD_NAMES.join(", ")} (added to the deck's cards), or false for no made graphics.`, closest(String([].concat(operation.cards).find((card) => !CARD_NAMES.includes(card)) ?? ""), CARD_NAMES)), { example: sentWith("cards", fixed.length ? fixed : undefined) });
  }
  if (operation.cardGap !== undefined && (typeof operation.cardGap !== "number" || !(operation.cardGap >= 0.5 && operation.cardGap <= 60)))
    throw Object.assign(problem("cardGap is seconds from 0.5 to 60 between made graphics (default 5)."), { example: sentWith("cardGap", undefined) });
  if (operation.lines !== undefined) { try { operation.lines = readLines(operation.lines); } catch (error) { throw problem(error.message); } }
  try { operation.footage = readFootageList(operation.footage); }
  catch (error) { throw problem(error.message); }
  for (const key of ["music", "voice"]) if (operation[key] !== undefined && (typeof operation[key] !== "string" || !operation[key].trim())) throw problem(`${key} is an imported sound's name or id.`);
  if (operation.treatment !== undefined && !treatmentNamed(operation.treatment)) throw problem(`treatment is one of ${TREATMENT_NAMES.join(", ")} (or leave it out: the brief's pick or the material chooses).`, closest(String(operation.treatment), TREATMENT_NAMES));
  if (operation.pace !== undefined && operation.pace !== null && !PACE_NAMES.includes(operation.pace)) throw problem(`pace is ${PACE_NAMES.join(" or ")} (shots as runs of whole beats), or null for the treatment's own cutting.`, closest(String(operation.pace), PACE_NAMES));
  checkBooleanFlag(operation, "accents", "accents is true (a zoom punch on the downbeats; off by default) or false.");
  checkBooleanFlag(operation, "match", "match is false (keep the footage's own exposure) or left out (each shot darker than your saved references is lifted into their range: match_references).");
  if (operation.duration !== undefined && (typeof operation.duration !== "number" || !Number.isFinite(operation.duration) || operation.duration < 6 || operation.duration > 600)) throw problem("duration is seconds from 6 to 600 (left out, the footage and music choose).");
  if (operation.format !== undefined) { try { parseFormat(operation.format); } catch (error) { throw problem(error.message); } }
  if (operation.seed !== undefined && (!Number.isInteger(operation.seed) || operation.seed < 1 || operation.seed > 1e6)) throw problem("seed is a whole number from 1 to 1000000.");
  for (const key of ["title", "end"]) if (operation[key] !== undefined && (typeof operation[key] !== "string" || !operation[key].trim() || operation[key].length > 60)) throw problem(`${key} is 1 to 60 characters.`);
  if (operation.sceneId !== undefined) {
    operation.sceneId = sceneRef(resolver, operation.sceneId);
  } else if (operation.id === undefined && document.scenes.length === 1 && (!document.scenes[0].layers.length || document.scenes[0].footage)) {
    operation.sceneId = document.scenes[0].id;
  } else {
    if (operation.id !== undefined && (typeof operation.id !== "string" || !NEW_ID.test(operation.id))) throw problem("id must be 1 to 48 letters, numbers, dashes or underscores.");
    if (operation.id !== undefined && resolver.exists("scene", operation.id)) throw problem(`A scene ${operation.id} exists; compose {scene:"${operation.id}", footage} builds it again.`);
    operation.newSceneId = operation.id ?? freeId(resolver, slug(operation.name) || "edit");
    delete operation.id;
  }
}

// compose {from:"board"}: each refusal names the one condition that failed and the smallest fix,
// with no example (the op's usual example is an unrelated promo; DESIGN.md D10, run 8 T324).
// A wrong from or an extra field is fixed by the call itself, so with a board saved that call is
// the retry (built from the op as sent, not an example of another video); without one, none.
function translateFromBoard(operation, document) {
  const hasBoard = Boolean(document.board?.shots?.length);
  const refuse = (message, fixed = hasBoard) => Object.assign(problem(message), fixed ? { example: { ...BOARD_BUILD } } : { noExample: true });
  if (operation.from !== "board") throw refuse(`from is "board" (the storyboard); ${JSON.stringify(operation.from)} is not something compose builds from.`);
  const extra = Object.keys(operation).filter((key) => !["type", "from"].includes(key));
  if (extra.length) throw refuse(`compose {from:"board"} takes no ${extra.join(", ")}: the board holds the shots, text and music. Send {op:"compose", from:"board"}; change the board itself (edit board) to change them.`);
  if (!hasBoard) throw refuse('There is no storyboard to build: save one first, edit {ops:[{op:"board", music, shots}]} (library guide storyboard).', false);
}

// A refused compose never offers the op's usual example as its fix: that is a beats promo about
// another product, and sending the retry as written built it in the agent's video (run 8 T324).
// With a storyboard in the project the fix is compose {from:"board"}, which builds the board's
// shots as planned (shots under 1 s too); else there is none unless the refusal built one from
// the op as sent. library {topic:"op", name:"compose"} still shows the example.
export function composeRefusal(error, document) {
  if (error?.example || error?.noExample || !(error instanceof Error)) return error;
  if (document?.board?.shots?.length) {
    error.message = `${error.message} Your storyboard has ${document.board.shots.length} shots: compose {from:"board"} builds them as planned, in order.`;
    error.example = { ...BOARD_BUILD };
  } else error.noExample = true;
  return error;
}

// Saved moves this op would repeat: the same move on the same layers (every layer field the op
// gives). `sameTime` keeps those at the same time too. Empty when there is none.
function sameLayerMoves(document, definition, operation, { sameTime = true } = {}) {
  if (operation.remove !== undefined) return [];
  const layerFields = Object.entries(definition.fields).filter(([, field]) => ["layer", "layers", "target", "stops"].includes(field.kind)).map(([key]) => moveFieldKey(key));
  // A move that names no layer (a text move such as roll) has no identity beyond its time: two at
  // the same time are two moves, never a repeat.
  if (!layerFields.some((field) => operation[field] !== undefined && operation[field] !== null)) return [];
  const key = (value) => JSON.stringify(value ?? null);
  const found = [];
  for (const scene of document.scenes) for (const entry of scene.moves ?? []) {
    if ((MOVES[entry.name]?.name ?? entry.name) !== definition.name) continue;
    if (sameTime && key(entry.settings?.at) !== key(operation.at)) continue;
    const same = layerFields.every((field) => {
      const settingsKey = Object.keys(definition.fields).find((name) => moveFieldKey(name) === field);
      return key(operation[field]) === key(entry.settings?.[settingsKey]);
    });
    if (same) found.push(entry);
  }
  return found;
}
const sameMoveId = (document, definition, operation) => sameLayerMoves(document, definition, operation)[0]?.id;

function layoutLayers(operation, resolver) {
  const list = layerList(operation);
  if (!Array.isArray(list) || !list.length || list.length > 50) throw problem(`${operation.type} needs layers: a list of 1 to 50 layer names or codes.`);
  operation.layerIds = list.map((ref) => layerRef(resolver, ref));
  delete operation.layerId;
  if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
}
function checkGap(operation) {
  if (operation.gap !== undefined && (typeof operation.gap !== "number" || !Number.isFinite(operation.gap) || operation.gap < 0 || operation.gap > 4096)) throw problem("gap is pixels, 0 or more.");
}
function checkDuration(operation) {
  if (operation.duration !== undefined && (typeof operation.duration !== "number" || !Number.isFinite(operation.duration) || operation.duration < 1 || operation.duration > 600))
    throw problem("duration is seconds from 1 to 600.");
}

const TRANSLATE = {
  recipe(operation, resolver, document) {
    if (typeof operation.name !== "string" || !operation.name) throw problem('recipe needs name, such as headline-reveal. library {topic:"blocks"} lists them.');
    if (TRANSITION_NAMES.includes(operation.name)) {
      if (operation.out === undefined || operation.in === undefined)
        throw problem(`${operation.name} is a transition: recipe {name:"${operation.name}", out:<recipe id leaving>, in:<recipe id arriving>, at?}.`);
      operation.out = layerRef(resolver, operation.out);
      operation.in = layerRef(resolver, operation.in);
      operation.sceneId = operation.sceneId !== undefined ? sceneRef(resolver, operation.sceneId) : resolver.sceneOf("layer", operation.in) ?? onlyScene(document, "A transition");
      if (operation.id === undefined) operation.id = `${operation.in}-${operation.name}`;
      if (typeof operation.id !== "string" || !NEW_ID.test(operation.id)) throw problem("id must be 1 to 48 letters, digits, dashes or underscores.");
      return;
    }
    let definition;
    try { definition = recipeOf(operation.name); }
    catch (error) { throw problem(error.message, closest(operation.name, [...RECIPE_NAMES, ...TRANSITION_NAMES])); }
    // The same id as an existing recipe makes it again: then the copy may be partial.
    let again = false;
    if (operation.id !== undefined) {
      if (typeof operation.id !== "string") throw problem("id must be text.");
      if (/^L\d+$/i.test(operation.id)) operation.id = resolver.resolve(operation.id, "layer");
      again = resolver.exists("layer", operation.id);
      if (!again && !NEW_ID.test(operation.id)) throw problem("id must be 1 to 48 letters, digits, dashes or underscores.");
    } else operation.id = freeId(resolver, operation.name);
    if (!again) settingsFrom(definition, operation);
    if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
    else operation.sceneId = (again && resolver.sceneOf("layer", operation.id)) || onlyScene(document, "recipe");
    if (operation.at !== undefined) parseAt(operation.at);
    checkStyleFlags(operation);
  },
  move(operation, resolver, document) {
    if (typeof operation.name !== "string" || !operation.name)
      throw problem('move needs name, such as zoom-through (library {topic:"moves"} lists them). To move a layer on the canvas, use update_layer, or add_animation {preset:"move"}.');
    let definition;
    try { definition = moveOf(operation.name); }
    catch (error) {
      // A catalog effect named as a move (move {name:"lightning"}): say so, with the add_animation
      // call that makes it, its at and dur as start and duration.
      const effect = EFFECTS.find((entry) => entry.key === operation.name);
      if (effect) throw Object.assign(problem(`${effect.key} is an effect, not a move: add_animation {layer, effect:"${effect.key}", start, duration}.`), {
        example: { op: "add_animation", layer: operation.layer ?? operation.layerId ?? "<layer>", effect: effect.key, start: Number.isFinite(operation.at) ? operation.at : 0, duration: Number.isFinite(operation.dur) ? operation.dur : 0.3 } });
      throw problem(error.message, error.suggestions ?? []);
    }
    const own = Object.keys(definition.fields).map(moveFieldKey);
    // The keys every move takes (seed, at, dur, ...) are never refused, even when another move has a field of that name.
    for (const key of MOVE_FIELDS)
      if (operation[key] !== undefined && !own.includes(key) && !MOVE_KEYS.includes(key)) throw problem(`move ${definition.name} has no field "${key === "layerId" ? "layer" : key === "layerIds" ? "layers" : key}". Its fields: ${Object.keys(definition.fields).join(", ")}.`, closest(key, Object.keys(definition.fields)));
    // Layer fields name the scene's layers: names and codes become IDs.
    const refs = [];
    for (const [key, field] of Object.entries(definition.fields)) {
      const name = moveFieldKey(key);
      if (operation[name] === undefined) continue;
      if (field.kind === "layer") refs.push(operation[name] = layerRef(resolver, operation[name]));
      if (field.kind === "target" && isRecord(operation[name]) && typeof operation[name].layer === "string")
        refs.push((operation[name] = { ...operation[name], layer: layerRef(resolver, operation[name].layer) }).layer);
      if (field.kind === "stops") {
        // Layer names in a list of stops (a name, {layer, point}, or [x, y] pixels) become IDs.
        const one = (entry) => (typeof entry === "string" ? layerRef(resolver, entry) : isRecord(entry) && typeof entry.layer === "string" ? { ...entry, layer: layerRef(resolver, entry.layer) } : entry);
        const value = operation[name];
        operation[name] = Array.isArray(value) && !(value.length === 2 && value.every((entry) => typeof entry === "number")) ? value.map(one) : one(value);
        for (const entry of [operation[name]].flat()) if (typeof entry === "string" || typeof entry?.layer === "string") refs.push(typeof entry === "string" ? entry : entry.layer);
      }
      if (field.kind === "layers") {
        if (!Array.isArray(operation[name])) throw problem(`${definition.name} ${key} is a list of layer names or codes.`);
        operation[name] = operation[name].map((ref) => layerRef(resolver, ref));
        refs.push(...operation[name]);
      }
    }
    const storedIn = (id) => document.scenes.find((scene) => scene.moves?.some((entry) => entry.id === id)) ?? null;
    // remove:true takes a move away: its own layers and the animations it put on yours.
    if (operation.remove !== undefined) {
      if (operation.remove !== true) throw problem("remove is true (to take the move away) or left out.");
      const scene = typeof operation.id === "string" ? storedIn(operation.id) : null;
      if (!scene) {
        const made = document.scenes.flatMap((item) => (item.moves ?? []).filter((entry) => entry.name === definition.name).map((entry) => entry.id));
        throw problem(`remove needs the id of a ${definition.name} move in this project${made.length ? ` (${made.join(", ")})` : " (there are none)"}.`, made);
      }
      operation.sceneId = scene.id;
      return;
    }
    if (!batchMoveIds.has(resolver)) batchMoveIds.set(resolver, new Set());
    const taken = batchMoveIds.get(resolver);
    if (operation.id !== undefined) {
      if (typeof operation.id !== "string" || !NEW_ID.test(operation.id)) throw problem("id must be 1 to 48 letters, digits, dashes or underscores.");
    } else {
      // The same move sent again (same name, same layers, same time) replaces the earlier one
      // instead of stacking a second copy (ceiling study a, FRICTION 6: overexpose-2); a
      // different time or layer adds another.
      const repeated = sameMoveId(document, definition, operation);
      if (repeated !== undefined) {
        operation.id = repeated;
        operation.replaces = true;
      } else {
        for (let number = 1; number < 500 && operation.id === undefined; number += 1) {
          const id = number === 1 ? definition.name : `${definition.name}-${number}`;
          if (!storedIn(id) && !taken.has(id) && !["scene", "layer", "animation"].some((kind) => resolver.exists(kind, id))) operation.id = id;
        }
        // Director a meant to move the first overexpose with a new at and got a second one: the
        // receipt names the earlier one and the call that moves it instead (a note, nothing refused).
        const earlier = sameLayerMoves(document, definition, operation, { sameTime: false })[0];
        if (earlier) operation.earlier = earlier;
      }
    }
    taken.add(operation.id);
    const again = storedIn(operation.id);
    if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
    else operation.sceneId = again?.id ?? refs.map((ref) => resolver.sceneOf("layer", ref)).find(Boolean) ?? onlyScene(document, "move");
    if (!again && definition.needsAt && operation.at === undefined) throw problem(`${definition.name} needs at: when it starts (seconds, or a time such as "cue:drop").`);
    if (operation.at !== undefined) parseAt(operation.at);
    if (operation.seed !== undefined && (!Number.isInteger(operation.seed) || operation.seed < 1 || operation.seed > 1e6)) throw problem("seed is a whole number from 1 to 1000000.");
    checkStyleFlags(operation);
    // Fields are checked now when the move is new; a move made again may give only what changes.
    if (!again) readMoveInput(definition, moveInputOf(definition, operation));
  },
  // format {name, slots}: checked, then built as a compose op that also carries the music and cues.
  format(operation, resolver, document) {
    if (typeof operation.name !== "string") throw problem(`format needs name: ${VIDEO_FORMAT_NAMES.join(", ")}.`);
    let expanded;
    try { expanded = expandVideoFormat(operation.name, operation.slots ?? {}, { aspect: operation.aspect }); }
    catch (error) { throw problem(error.message, closest(operation.name, VIDEO_FORMAT_NAMES)); }
    const { type: videoType, ...compose } = expanded.compose;
    const formatName = operation.name;
    for (const key of ["name", "slots", "aspect"]) delete operation[key];
    Object.assign(operation, compose, { type: "compose", videoType, name: VIDEO_FORMATS[formatName].title, formatName, formatMusic: expanded.music, formatCues: expanded.cues });
    TRANSLATE.compose(operation, resolver, document);
  },
  compose(operation, resolver, document) {
    if (operation.from !== undefined) return translateFromBoard(operation, document);
    if (operation.footage !== undefined) return translateFootage(operation, resolver, document);
    for (const key of FOOTAGE_FIELDS) if (operation[key] !== undefined) throw problem(`${key} belongs to compose {footage:[…]}, the edit from footage.`);
    let scene = null;
    if (operation.sceneId !== undefined) {
      if (operation.id !== undefined) throw problem("id names a new scene; leave it out when you give scene.");
      operation.sceneId = sceneRef(resolver, operation.sceneId);
      scene = document.scenes.find((item) => item.id === operation.sceneId) ?? null;
    } else if (operation.id === undefined && document.scenes.length === 1 && (!document.scenes[0].layers.length || document.scenes[0].composition)) {
      scene = document.scenes[0];
      operation.sceneId = scene.id;
    } else {
      if (operation.id !== undefined && (typeof operation.id !== "string" || !NEW_ID.test(operation.id))) throw problem("id must be 1 to 48 letters, digits, dashes or underscores.");
      if (operation.id !== undefined && resolver.exists("scene", operation.id)) throw problem(`A scene ${operation.id} exists; compose {scene:"${operation.id}"} composes it again.`);
      operation.newSceneId = operation.id ?? freeId(resolver, slug(operation.name) || slug(operation.videoType) || "promo");
      delete operation.id;
    }
    const input = compositionInput(operation, scene);
    if (!input.beats) throw problem("compose needs beats: [{recipe, copy, …}], one per recipe.");
    readCompose(input);
    if (operation.name !== undefined && (typeof operation.name !== "string" || !operation.name.trim() || operation.name.length > 120)) throw problem("name is 1 to 120 characters.");
    // The beats' main layers get these IDs unless they are taken (then a number is added).
    if (Array.isArray(operation.beats)) {
      const seen = new Set();
      operation.beatIds = operation.beats.map((beat) => {
        const base = beat.id ?? beat.recipe;
        let id = base;
        for (let number = 2; seen.has(id) || (!scene?.composition && resolver.exists("layer", id)); number += 1) id = `${base}-${number}`;
        seen.add(id);
        return id;
      });
    }
  },
  variants(operation, resolver, document) {
    operation.vary ??= "layout";
    if (!VARY_KINDS.includes(operation.vary)) throw problem(`vary is one of ${VARY_KINDS.join(", ")}.`, closest(String(operation.vary), VARY_KINDS));
    const reformat = operation.vary === "format";
    // vary "format" also takes a scene compose {footage} made.
    const madeByCompose = (scene) => Boolean(scene.composition || (reformat && scene.footage));
    if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
    else {
      const composed = document.scenes.filter((scene) => madeByCompose(scene) && !scene.variant?.of || scene.variant?.of === scene.id);
      if (composed.length !== 1) throw problem("variants needs scene: a scene made by compose.", composed.map((scene) => scene.id).slice(0, 3));
      operation.sceneId = composed[0].id;
    }
    const most = MAX_VARIANTS[operation.vary];
    if (reformat) {
      const source = document.scenes.find((scene) => scene.id === operation.sceneId);
      if (source && !madeByCompose(source))
        throw problem(`variants {vary:"format"} reformats a scene made by compose; ${sceneLabel(source)} was built by hand. Build it with compose {format, beats} or compose {footage}, then vary its format.`);
      const asked = operation.formats ?? FORMAT_VARIANTS.filter((name) => !source || `${parseFormat(name).width}x${parseFormat(name).height}` !== `${source.width}x${source.height}`);
      if (!Array.isArray(asked) || !asked.length || asked.length > most) throw problem(`formats is a list of 1 to ${most} formats, such as ["9:16", "1:1", "4:5"].`);
      const sizes = new Set();
      for (const name of asked) {
        let frame;
        try { frame = parseFormat(name); } catch (error) { throw problem(error.message); }
        const size = `${frame.width}x${frame.height}`;
        if (source && size === `${source.width}x${source.height}`) throw problem(`${name} is ${sceneLabel(source)}'s own format (${size}); leave it out.`);
        if (sizes.has(size)) throw problem(`${name} is in formats twice.`);
        sizes.add(size);
      }
      operation.formats = asked.map(String);
      if (operation.count !== undefined && operation.count !== asked.length) throw problem('vary "format" makes one scene per format: leave count out.');
      operation.count = asked.length;
    } else if (operation.formats !== undefined) throw problem('formats goes with vary:"format".');
    operation.count ??= Math.min(3, most);
    if (!Number.isInteger(operation.count) || operation.count < 1 || operation.count > most) throw problem(`count is 1 to ${most} for vary ${operation.vary}.`);
    operation.newSceneIds = [];
    const base = idBase(document.scenes.find((scene) => scene.id === operation.sceneId));
    for (let number = 2; operation.newSceneIds.length < operation.count && number < 500; number += 1) {
      const id = `${base}-v${number}`;
      if (!resolver.exists("scene", id)) operation.newSceneIds.push(id);
    }
  },
  pick_variant(operation, resolver) {
    if (operation.sceneId === undefined) throw problem("pick_variant needs scene, the variant to keep.");
    operation.sceneId = sceneRef(resolver, operation.sceneId);
  },
  place(operation, resolver) {
    layoutLayers(operation, resolver);
    if (operation.around !== undefined) {
      // place {layers, around, side?, at?, gap?, follow?}: text in the room around a marked subject (engine/subjectRoom.js).
      if (["below", "above", "left_of", "right_of", "slot", "on", "of"].some((key) => operation[key] !== undefined)) throw problem("place takes around, on + of, a side or a slot: one of them.");
      if (operation.around !== "subject") operation.around = layerRef(resolver, operation.around);
      if (operation.side !== undefined && !AROUND_SIDES.includes(operation.side)) throw problem(`side is ${AROUND_SIDES.join(", ")}, or leave it out for the side that keeps the type largest.`, closest(String(operation.side), AROUND_SIDES));
      checkBooleanFlag(operation, "follow", "follow is true (the text moves with the subject, a gap from it at every moment) or false (one place clear of it for the whole hold).");
      if (operation.at !== undefined) parseAt(operation.at);
      checkGap(operation);
      return;
    }
    if (operation.on !== undefined || operation.of !== undefined) {
      // place {layers, on, of, at?, offset?}: on a face part of a footage layer (engine/footage/faceParts.js).
      if (!FACE_PARTS.includes(operation.on)) throw problem(`on is ${FACE_PARTS.join(", ")}: the face part of the footage layer \`of\` to place on.`, closest(String(operation.on ?? ""), FACE_PARTS));
      if (operation.of === undefined) throw problem("place {on} needs of: the video layer whose face it places on.");
      if (["below", "above", "left_of", "right_of", "slot"].some((key) => operation[key] !== undefined)) throw problem("place takes on + of, or a side, or a slot: one of them.");
      operation.of = layerRef(resolver, operation.of);
      if (operation.at !== undefined) parseAt(operation.at);
      const offset = operation.offset;
      if (offset !== undefined && !(Array.isArray(offset) && offset.length === 2 && offset.every((value) => typeof value === "number" && Number.isFinite(value) && Math.abs(value) <= 200)))
        throw problem("offset is [x, y] in % of the face box's width and height (-200 to 200), such as [0, 5] to move 5% of the face's height down.");
      return;
    }
    const sides = ["below", "above", "left_of", "right_of"].filter((key) => operation[key] !== undefined);
    if (sides.length + (operation.slot !== undefined ? 1 : 0) !== 1) {
      // side is a form of around (the room beside a subject), so a side alone names around.
      if (operation.side !== undefined && !sides.length && operation.slot === undefined)
        throw problem(`place {layers, side} needs around: the layer, or "subject" for the marked one, whose room the text goes in, such as place {layers, around:"subject", side:${JSON.stringify(operation.side)}}. Without around, place takes below, above, left_of or right_of (a layer) or slot.`);
      throw problem('place needs around (a layer or "subject", with side?), on + of, one of below, above, left_of, right_of (a layer) or slot.');
    }
    for (const key of sides) operation[key] = layerRef(resolver, operation[key]);
    if (operation.slot !== undefined) slotBox({ width: 1920, height: 1080 }, operation.slot);
    checkGap(operation);
  },
  align(operation, resolver) {
    layoutLayers(operation, resolver);
    const to = [].concat(operation.to ?? []);
    if (!to.length || to.length > 2 || !to.every((value) => ALIGNMENTS.some((alignment) => alignment.id === value)))
      throw problem('to is left, center, right, top, middle or bottom, or a list of two (such as ["center", "middle"]).', closest(String(to[0] ?? ""), ALIGNMENTS.map((alignment) => alignment.id)));
    operation.within = regionRef(resolver, operation.within);
  },
  distribute(operation, resolver) {
    layoutLayers(operation, resolver);
    if (operation.axis !== undefined && !["x", "y"].includes(operation.axis)) throw problem("axis is x or y.");
    operation.within = regionRef(resolver, operation.within);
    if (operation.layerIds.length < (operation.within ? 2 : 3)) throw problem("distribute needs 3 or more layers (2 or more with within).");
  },
  stack(operation, resolver) {
    layoutLayers(operation, resolver);
    if (operation.direction !== undefined && !["down", "right"].includes(operation.direction)) throw problem("direction is down or right.");
    if (operation.align !== undefined && !["start", "center", "end"].includes(operation.align)) throw problem("align is start, center or end.");
    if (operation.slot !== undefined) slotBox({ width: 1920, height: 1080 }, operation.slot);
    checkGap(operation);
  },
  fit(operation, resolver) {
    layoutLayers(operation, resolver);
    operation.into = regionRef(resolver, operation.into);
  },
  frame(operation, resolver) {
    if (operation.layerId === undefined) throw problem("frame needs layer: the layer whose region the camera frames.");
    operation.layerId = layerRef(resolver, operation.layerId);
    if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
    const numbers = (value, count) => Array.isArray(value) && value.length === count && value.every((item) => typeof item === "number" && Number.isFinite(item));
    const rect = operation.rect;
    if (!numbers(rect, 4) || rect[2] <= 0 || rect[3] <= 0 || rect.some((value) => value < -100 || value > 200))
      throw problem("rect is [x, y, w, h] in % of the layer (0 to 100, w and h above 0), such as [30, 20, 40, 40].");
    if (rect.every((value) => value >= 0 && value <= 1) && rect[2] + rect[3] < 2)
      throw problem(`rect is in % of the layer (0 to 100), not 0 to 1: [${rect.map((value) => Math.round(value * 100)).join(", ")}].`);
    if (operation.at === undefined) throw problem('frame needs at: seconds, or a time such as "after:title.in".');
    parseAt(operation.at);
    if (operation.to !== undefined && operation.to !== "center" && !(numbers(operation.to, 3) && operation.to[2] > 0))
      throw problem('to is "center" or [x, y, w]: where the region\'s center goes and how wide it is, in % of the frame.');
    checkBooleanFlag(operation, "cut", "cut is true (an instant step) or false (an eased move).");
    if (operation.dur !== undefined && (operation.cut || typeof operation.dur !== "number" || !(operation.dur >= 0.1 && operation.dur <= 20)))
      throw problem(operation.cut ? "A cut has no dur: leave dur out, or set cut:false for a move." : "dur is seconds, from 0.1 to 20.");
  },
  set_cue(operation, resolver) {
    if (typeof operation.name !== "string" || !CUE_NAME.test(operation.name)) throw problem("name is 1 to 64 letters, digits, dots, dashes or underscores.");
    if (operation.layerId !== undefined || operation.media !== undefined) {
      if (operation.at !== undefined || operation.time !== undefined) throw problem("Give at (a scene time) or layer + media (a moment of a clip's file), not both.");
      if (operation.layerId === undefined) throw problem("media needs layer: the video or audio layer whose file it counts in.");
      if (typeof operation.media !== "number" || !Number.isFinite(operation.media) || operation.media < 0)
        throw problem("media is seconds into the clip's own file, 0 or more.");
      operation.layerId = layerRef(resolver, operation.layerId);
      return;
    }
    if (operation.at === undefined) { operation.at = operation.time; delete operation.time; }
    if (operation.at === undefined) throw problem('set_cue needs at: seconds, or a time such as "after:title.in".');
    parseAt(operation.at);
  },
  remove_cue(operation) {
    if (typeof operation.name !== "string" || !operation.name) throw problem("remove_cue needs name.");
  },
  set_brand(operation) {
    if (typeof operation.name !== "string" || !NAME.test(operation.name)) throw problem("name is 1 to 48 letters, digits, dots, dashes or underscores.");
    if (operation.motion !== undefined && !MOTION_FEELS.includes(operation.motion)) throw problem(`motion is one of ${MOTION_FEELS.join(", ")}.`);
    if (operation.fonts !== undefined && (!Array.isArray(operation.fonts) || operation.fonts.length > 2)) throw problem("fonts is a list of at most 2: [{family, weight}] for headlines, then body.");
    if (operation.logos !== undefined && (!Array.isArray(operation.logos) || operation.logos.length > 4)) throw problem("logos is a list of at most 4: {media} (an uploaded picture) or {text}.");
    if (operation.colors !== undefined && !isRecord(operation.colors)) throw problem("colors is {bg, surface, text, accent, accent2}, each a hex colour.");
  },
  remove_brand(operation) {
    if (typeof operation.name !== "string" || !operation.name) throw problem("remove_brand needs name.");
  },
  make_template(operation, resolver, document) {
    operation.sceneId = operation.sceneId !== undefined ? sceneRef(resolver, operation.sceneId) : onlyScene(document, "make_template");
    for (const key of ["intro", "outro"])
      if (operation[key] !== undefined && (typeof operation[key] !== "number" || operation[key] < 0)) throw problem(`${key} is seconds, 0 or more.`);
    if (operation.fields !== undefined) {
      if (!Array.isArray(operation.fields) || operation.fields.length > 12) throw problem("fields is a list of at most 12 {name, layer, property}.");
      operation.fields = operation.fields.map((field) => {
        if (!isRecord(field) || typeof field.layer !== "string") throw problem("Each field is {name, layer, property}.");
        return { ...field, layer: layerRef(resolver, field.layer) };
      });
    }
  },
  use_template(operation, resolver, document) {
    const source = operation.template ?? operation.sceneId;
    if (source === undefined) throw problem("use_template needs template, the template scene.");
    operation.template = sceneRef(resolver, source);
    delete operation.sceneId;
    const base = idBase(document.scenes.find((scene) => scene.id === operation.template));
    if (operation.id !== undefined && (typeof operation.id !== "string" || !NEW_ID.test(operation.id) || resolver.exists("scene", operation.id)))
      throw problem("id must be a new scene ID: 1 to 48 letters, digits, dashes or underscores.");
    operation.newSceneId = operation.id;
    for (let number = 2; !operation.newSceneId && number < 500; number += 1)
      if (!resolver.exists("scene", `${base}-t${number}`)) operation.newSceneId = `${base}-t${number}`;
    delete operation.id;
    if (operation.values !== undefined && !isRecord(operation.values)) throw problem("values is {field: value}.");
    checkDuration(operation);
  },
  retime(operation, resolver, document) {
    operation.sceneId = operation.sceneId !== undefined ? sceneRef(resolver, operation.sceneId) : onlyScene(document, "retime");
    if (operation.snap !== undefined) {
      if (operation.snap !== "song") throw problem('snap is "song": retime {snap:"song", from, to} moves the picture cuts there onto the song\'s strong onsets.');
      for (const key of ["from", "to"]) if (typeof operation[key] !== "number" || !Number.isFinite(operation[key])) throw problem(`retime {snap:"song"} needs ${key}: scene seconds of the span whose cuts move.`);
      if (!(operation.to > operation.from)) throw problem("to is after from.");
      if (operation.reach !== undefined && !(typeof operation.reach === "number" && operation.reach > 0 && operation.reach <= 2)) throw problem("reach is seconds, over 0 and at most 2.");
      return;
    }
    if (operation.duration === undefined) throw problem("retime needs duration, the new length in seconds.");
    checkDuration(operation);
  },
  shift(operation, resolver, document) {
    operation.sceneId = operation.sceneId !== undefined ? sceneRef(resolver, operation.sceneId) : onlyScene(document, "shift");
    if (operation.at === undefined) throw problem('shift needs at: the time from which everything moves (seconds or "cue:<name>").');
    parseAt(operation.at);
    if (typeof operation.by !== "number" || !Number.isFinite(operation.by) || operation.by === 0) throw problem("shift needs by: seconds to insert (positive) or take out before at (negative).");
  },
  // t and box are checked when the op runs: t against the layer's scene.
  split_image(operation, resolver) {
    if (operation.layerId === undefined) throw problem("split_image needs layer, a picture layer's name or code.");
    operation.layerId = layerRef(resolver, operation.layerId);
    if (operation.sceneId !== undefined) operation.sceneId = sceneRef(resolver, operation.sceneId);
    if (!Array.isArray(operation.boxes) || !operation.boxes.length) throw problem('split_image needs boxes: [{name, rect:[x, y, w, h]}] in % of the picture, such as [{name:"row1", rect:[5, 20, 90, 8]}].');
  },
  mark_subject(operation, resolver) {
    if (operation.layerId === undefined) throw problem("mark_subject needs layer, a video layer's name or code.");
    operation.layerId = layerRef(resolver, operation.layerId);
    // No t: the file second of the last look at this layer's source (a director sent it without t
    // after a look, .scratch/ceiling/c/result.md friction 3); the apply step checks it is this file.
    const look = resolver.sourceLooks?.[operation.layerId];
    if (operation.t === undefined && Array.isArray(look?.at) && look.at.length && Number.isFinite(look.at.at(-1))) operation.lookedAt = { src: look.src, at: look.at.at(-1) };
  },
  // layer and layers both work; they become one list (each layer once).
  frame_shot(operation, resolver) {
    resolveTargetLayers(operation, resolver, { kindWords: "video", required: true, countMessage: "frame_shot needs layer, a video layer's name or code (or layers, a list of up to 50)." });
  },
  // layer and layers both work, as on frame_shot (a probe's first guess was layer:"eye").
  match_references(operation, resolver) {
    resolveTargetLayers(operation, resolver, { kindWords: "video or picture", max: Infinity, keepEmpty: false });
    checkBooleanFlag(operation, "remove", "remove is true (take the match grades off) or left out.");
    checkBooleanFlag(operation, "lower", "lower is true (also bring shots brighter than every reference down) or left out.");
    // made (made-match.mjs): true places the references' made techniques, a list those names, false none.
    // Left out: none are placed and the receipt names what made:true would place ("offer"); with
    // remove:true the made elements come off with the grades.
    if (operation.made === undefined) operation.made = operation.remove === true ? true : "offer";
    else if (typeof operation.made !== "boolean" && !(Array.isArray(operation.made) && operation.made.length && operation.made.every((entry) => typeof entry === "string" && entry.trim())))
      throw problem('made is true (place the references\' made techniques), false (exposure only) or a list of names such as ["embers", "glow"].');
  },
  lift_dark(operation, resolver) {
    resolveTargetLayers(operation, resolver, { kindWords: "video or picture", required: true, countMessage: "lift_dark needs layer, a video or picture layer's name or code (or layers, a list of up to 50)." });
    if (operation.target !== undefined && !(Number.isFinite(operation.target) && operation.target > 0 && operation.target <= 255)) throw problem("target is the mean luma to reach, 1 to 255 (left out: the median of the scene's other shots).");
    if (operation.grain !== undefined && operation.grain !== false && !(Number.isFinite(operation.grain) && operation.grain >= 0 && operation.grain <= 1)) throw problem("grain is false (no grain) or an amount 0 to 1 (left out: matched to the lift).");
    checkBooleanFlag(operation, "remove", "remove is true (take the lift effects off) or left out.");
    checkBooleanFlag(operation, "reduced", "reduced is true (the grain holds still) or false (left out: the scene's reduced setting).");
  },
  deblock_upscaled(operation, resolver) {
    resolveTargetLayers(operation, resolver, { kindWords: "video or picture", countMessage: "deblock_upscaled takes up to 50 layers (or none: every upscaled layer in the scene)." });
    if (operation.ratio !== undefined && !(Number.isFinite(operation.ratio) && operation.ratio >= 1 && operation.ratio <= 8)) throw problem("ratio is the screen pixels per file pixel a layer must be drawn over to be measured, 1 to 8 (left out: 1.3).");
    checkBooleanFlag(operation, "remove", "remove is true (take the deblock effects off) or left out.");
  },
  // The board's names (music, media) are looked up when it runs: they may be layers this edit makes.
  board() {},
  source() {},
};

/**
 * Checks a building-block op and turns its names and codes into IDs (a layer this edit makes
 * is looked up when the op runs). Like translate.mjs, it declares what the op makes, even when
 * the op has a problem, so the ops after it can use those names.
 */
export function translateBlock(raw, resolver, document) {
  const operation = { ...raw };
  if (operation.op !== undefined) {
    // {op:"compose", type:"promo"}: here `type` is the video type.
    if (operation.type !== undefined && operation.type !== operation.op) {
      if (operation.op !== "compose" || operation.videoType !== undefined) throw problem("Give op or type, not both.");
      operation.videoType = operation.type;
    }
    operation.type = operation.op;
    delete operation.op;
  }
  const type = operation.type;
  // scene and layers are the documented names, so renaming them is not reported in `fixed`.
  for (const [short, field] of FIELD_ALIASES) {
    if (operation[short] === undefined || operation[field] !== undefined) continue;
    operation[field] = operation[short];
    delete operation[short];
  }
  if (type === "recipe" && operation.recipe !== undefined && operation.name === undefined) {
    operation.name = operation.recipe;
    delete operation.recipe;
    resolver.fixes.push("recipe → name");
  }
  let failure = null;
  try {
    const allowed = new Set(["type", ...OPERATIONS[type].fields]);
    // The recipe's name first: its copy fields depend on it.
    if (type === "recipe" && typeof operation.name === "string" && !TRANSITION_NAMES.includes(operation.name)) {
      try { for (const field of recipeOf(operation.name).copy ?? []) allowed.add(field.key); }
      catch (error) { throw problem(error.message, closest(operation.name, [...RECIPE_NAMES, ...TRANSITION_NAMES])); }
    }
    // Every unknown field at once (one resend fixes them all); a board's shot field sent on the board says where it goes.
    const unknown = Object.keys(operation).filter((key) => !allowed.has(key));
    if (unknown.length) {
      const named = `${type}${type === "recipe" && operation.name ? ` ${operation.name}` : ""}`;
      const fields = [...allowed].filter((field) => field !== "type");
      const says = unknown.map((key) => (type === "board" && SHOT_FIELDS.includes(key) ? `${named} has no field "${key}": it is a shot's field (shots:[{${key}, …}]).` : `${named} has no field "${key}".`));
      throw problem(says.join(" Also: "), [...new Set(unknown.flatMap((key) => closest(key, fields)))].slice(0, 3));
    }
    TRANSLATE[type](operation, resolver, document);
    return operation;
  } catch (error) {
    failure = type === "compose" ? composeRefusal(error, document) : error;
    throw failure;
  } finally {
    declare(operation, resolver);
    if (failure) failure.createdIds = blockCreatedIds(operation);
  }
}

function declare(operation, resolver) {
  const type = operation.type;
  if (type === "recipe" && typeof operation.id === "string") {
    if (TRANSITION_NAMES.includes(operation.name)) {
      if (operation.name === "mask-wipe") resolver.declare("layer", `${operation.id}-bar`, { sceneId: operation.sceneId ?? null });
    } else if (!resolver.exists("layer", operation.id)) {
      resolver.declare("layer", operation.id, { sceneId: operation.sceneId ?? null });
      resolver.declare("animation", `${operation.id}.in`, { sceneId: operation.sceneId ?? null, layerId: operation.id });
    }
  }
  if (type === "compose") {
    const sceneId = operation.newSceneId ?? operation.sceneId ?? null;
    if (operation.newSceneId) resolver.declare("scene", operation.newSceneId, { name: operation.name });
    for (const id of operation.beatIds ?? []) {
      if (resolver.exists("layer", id)) continue;
      resolver.declare("layer", id, { sceneId });
      resolver.declare("animation", `${id}.in`, { sceneId, layerId: id });
    }
  }
  // A move's layers (<id>-caret, <id>-w1) can be named by the ops after it in the same edit.
  if (type === "move" && typeof operation.id === "string" && operation.remove === undefined) resolver.declarePrefix?.(`${operation.id}-`, { sceneId: operation.sceneId ?? null });
  if (type === "variants") for (const id of operation.newSceneIds ?? []) resolver.declare("scene", id);
  // split_image's pieces (<layer>-<name>) can be named by the ops after it in the same edit.
  if (type === "split_image" && typeof operation.layerId === "string" && Array.isArray(operation.boxes))
    for (const box of operation.boxes) if (typeof box?.name === "string" && box.name.trim()) resolver.declare("layer", `${operation.layerId}-${box.name.trim().toLowerCase()}`, { sceneId: operation.sceneId ?? null });
  if (type === "use_template" && operation.newSceneId) resolver.declare("scene", operation.newSceneId, { name: operation.name });
}

/** The IDs a building-block op makes (so the ops that use them are skipped when it fails). */
export function blockCreatedIds(operation) {
  const type = operation?.type;
  const ids = [];
  if (type === "recipe") ids.push(TRANSITION_NAMES.includes(operation.name) ? `${operation.id}-bar` : operation.id);
  if (type === "compose") ids.push(operation.newSceneId, ...(operation.beatIds ?? []));
  if (type === "variants") ids.push(...(operation.newSceneIds ?? []));
  if (type === "use_template") ids.push(operation.newSceneId);
  if (type === "split_image" && Array.isArray(operation.boxes)) ids.push(...operation.boxes.map((box) => typeof box?.name === "string" ? `${operation.layerId}-${box.name.trim().toLowerCase()}` : null));
  return ids.filter((id) => typeof id === "string" && id);
}

/** The IDs a (translated) building-block op uses. */
export function blockReferencedIds(operation) {
  if (!isBlockOperation(operation?.type)) return [];
  const ids = [operation.sceneId, operation.template, operation.out, operation.in, operation.below, operation.above, operation.left_of, operation.right_of];
  if (["mark_subject", "frame", "split_image", "set_cue"].includes(operation.type)) ids.push(operation.layerId);
  if (operation.type === "move" && MOVES[operation.name]) {
    for (const [key, field] of Object.entries(MOVES[operation.name].fields)) {
      const value = operation[moveFieldKey(key)];
      if (field.kind === "layer") ids.push(value);
      if (field.kind === "target") ids.push(value?.layer);
      if (field.kind === "layers" && Array.isArray(value)) ids.push(...value);
      if (field.kind === "stops") for (const entry of [value].flat()) ids.push(typeof entry === "string" ? entry : entry?.layer);
    }
  }
  if (operation.type !== "recipe" || !operation.id) ids.push(...(Array.isArray(operation.layerIds) ? operation.layerIds : []));
  return ids.filter((id) => typeof id === "string" && id);
}

// ---- library text -----------------------------------------------------------------------------
export function movesLibraryText(name) {
  // Shared fields (move.js SHARED: ease, speed, color, accent, angle) and a move's knobs (font,
  // color and size knobs) show as one "+" in the short list.
  const fieldList = (move) => {
    const fields = Object.entries(move.fields).filter(([, field]) => !field.retired);
    const own = fields.filter(([, field]) => !field.shared && !field.knob).map(([key, field]) => `${key}${field.required ? "*" : ""}`).join(" ");
    return fields.some(([, field]) => field.shared || field.knob) ? `${own} +` : own;
  };
  if (name) {
    const move = MOVES[String(name)];
    if (!move) {
      try { moveOf(String(name)); } catch (error) { throw problem(error.message, error.suggestions ?? []); }
    }
    return [
      `${move.name} [${move.tags.join(", ")}]: ${move.about}.`,
      `fits: ${move.fits}.`,
      `fields (* = required): ${Object.entries(move.fields).filter(([, field]) => !field.retired).map(([key, field]) => `${key}${field.required ? "*" : ""}: ${field.about}`).join("; ")}.`,
      `at${move.needsAt ? "*" : ""}: when it starts; dur: seconds (${move.lasts ?? `default ${move.length}`}${move.shortest ? `, at least ${move.shortest}` : ""}); seed: other choices; reduced:true (or a reduced composition): ${move.reduced ?? "a calm version with fades, no blur sweeps"}.`,
      move.lands ? `lands: ${move.lands.on}.` : "",
      move.nested?.length ? `${move.nested.join(" and ")} may be a layer inside a group (used as itself; its parts go in that group).` : "",
      `example: ${JSON.stringify({ op: "move", name: move.name, ...move.example })}`,
      move.setup ? `the example's layers: ${move.setup}` : "",
    ].filter(Boolean).join("\n");
  }
  return [
    'Moves: move {name, at, …} on your layers, pictures, brand. * required; + more knobs (ease, speed, color, font…). library {topic:"moves", name}: fields, example.',
    ...MOVE_NAMES.map((key) => { const move = MOVES[key]; return `- ${key}(${fieldList(move)}) [${move.tags.join(", ")}]: fits ${move.fits}.`; }),
  ].join("\n");
}

/** library {topic:"blocks"}: recipes, looks, formats, slots and timing; with name, one of them. */
export function blocksLibraryText(name) {
  if (name) {
    const text = String(name);
    if (isBlockOperation(text)) return OPERATIONS[text].rules;
    if (LOOKS[text]) {
      const look = LOOKS[text];
      return `look ${text}: ${look.about}. Fonts ${look.fonts.display.family} ${look.fonts.display.weight} / ${look.fonts.body.family} ${look.fonts.body.weight}; colours ${Object.entries(look.colors).map(([role, color]) => `${role} ${color}`).join(", ")}; feel ${look.feel}.`;
    }
    if (TRANSITIONS[text]) return `${text} (transition): ${TRANSITIONS[text].about}. As a beat: {recipe, …, transition:"${text}"}. On its own: recipe {name:"${text}", out:<recipe id>, in:<recipe id>, at?}.`;
    const recipe = describeRecipes().find((entry) => entry.name === text);
    if (!recipe) throw problem(`No recipe, look or block op "${text}".`, closest(text, [...RECIPE_NAMES, ...TRANSITION_NAMES, ...LOOK_NAMES, ...BLOCK_OPERATION_TYPES]));
    const example = EXAMPLES[text];
    const op = { op: "recipe", name: text, ...(example?.copy ? { copy: example.copy } : {}), ...(example?.settings ?? {}), ...(example?.media ? { media: "<an uploaded picture>" } : {}) };
    return [
      `${text} (${recipe.group}): ${recipe.about}`,
      `copy: ${Object.entries(recipe.copy).map(([key, about]) => `${key}: ${about}`).join("; ") || "none"}`,
      recipe.media ? `media: ${recipe.media === "required" ? "required" : "optional"}, an uploaded picture's ID or name` : "",
      recipe.slots && Object.keys(recipe.slots).length ? `default slot: ${Object.entries(recipe.slots).map(([shape, slot]) => `${shape} ${slot}`).join(", ")}` : "",
      `example: ${JSON.stringify(op)}`,
    ].filter(Boolean).join("\n");
  }
  const groups = {};
  for (const recipe of describeRecipes()) {
    if (recipe.group === "transition") continue;
    const fields = Object.entries(recipe.copy).map(([key, about]) => (/^required/.test(about) ? `${key}*` : key));
    (groups[recipe.group] ??= []).push(`${recipe.name}(${[...fields, ...(recipe.media === "required" ? ["media*"] : recipe.media ? ["media"] : [])].join(" ")})`);
  }
  return [
    'Building blocks. Recipes (* = required; library {topic:"blocks", name} has one recipe\'s copy limits and an example):',
    ...Object.entries(groups).map(([group, list]) => `  ${group}: ${list.join(", ")}`),
    `Transitions (a beat's transition, or recipe {name, out, in}): ${TRANSITION_NAMES.join(", ")}.`,
    `Looks: ${LOOK_NAMES.map((look) => `${look} (${LOOKS[look].about.split(":")[0]})`).join("; ")}.`,
    'Formats: 16:9, 9:16, 1:1, 4:5 or WxH. Slots: a 6×6 grid over the safe area, columns A–F and rows 1–6 ("B2:E5"), or ' + Object.keys(NAMED_SLOTS).join(", ") + ".",
    'at: seconds, "after:<layer or animation>", "with:<…>", "cue:<name>" or "auto", each with an optional +n or -n ("after:title.in+0.2"). add_animation takes at too.',
    `Tokens: duration ${Object.keys(DURATIONS).join("|")} (e.g. duration:"standard"); easing ${Object.keys(EASING_TOKENS).join("|")} (e.g. easing:"enter" or "enter:0.8"). Feels: ${Object.keys(FEELS).join(", ")}.`,
    `Ops: ${BLOCK_OPERATION_TYPES.join(", ")} (library {topic:"blocks", name:<op>} has each one's fields).`,
  ].join("\n");
}
