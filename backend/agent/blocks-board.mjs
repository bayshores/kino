// Storyboard operations (board, compose {from:"board"}, snap/end board, and board-cut tracking)
// extracted from backend/agent/blocks.mjs.
import { createLayer, parseDocument } from "../../engine/model.js";
import { placeholderText } from "../../engine/placeholderText.js";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { subjectBox } from "../../engine/sourceView.js";
import { MAX_TIME } from "../../engine/schema.js";
import { TRANSITION_NAMES } from "../../engine/blocks/recipes/index.js";
import { closest } from "./refs.mjs";
import { cutsOnMarks } from "../skeleton.mjs";
import { BOARD_LIMITS, boardCoverage, boardSpan, FOLLOW, keepShotIds, mainScene, moveProblems, NONE, normalizeBoard, ONE_FRAME, PACING, SHOT_LAYERS, WHOLE } from "../../engine/board.js";
import { PRESET_DEFINITIONS } from "../../engine/presetCatalog.js";
import { shotRoles } from "../../engine/movePicks.js";
import { jobTreatment, textJob } from "../../engine/typeRoles.js";
import { sec } from "./describe.mjs";
import { slideOffCut, spanCutLine } from "../../engine/spanCuts.js";
import { boardCueLines } from "./board-pace.mjs";
import { BUILT_PREFIX, boardBuildOps, entranceJoinOps, shotBox } from "./board-build.mjs";
import { faceOff, loadCall, loadedWeights } from "./face-at-call.mjs";
import { cutsOnBeats } from "../../engine/cutFacts.js";
import { isRecord } from "../../engine/numbers.js";
import { boardProblem, problem, round, sceneLabel } from "./blocks-helpers.mjs";
import { BOARD_MOVE_ALIASES, BOARD_MOVE_NAMES, referenceHelp } from "./blocks-translate.mjs";

// The text fields that, left out, give a shot's words their job's treatment (y follows them).
const TEXT_DEFAULTED = ["family", "weight", "size", "fill"];

/** Moves the saved board's shot boundaries to follow retime {snap:"song"} cuts. */
export function followBoardCuts(document, scene, moved) {
  const board = document.board;
  if (!moved.length || !board?.shots?.length || mainScene(document)?.id !== scene.id) return;
  const near = (a, b) => Math.abs(a - b) <= 0.002;
  const shots = board.shots.map((shot) => ({ ...shot }));
  let changed = false;
  for (const { from, to } of moved) {
    const by = to - from;
    for (const shot of shots) {
      if (near(shot.cue, from)) {
        shot.cue = round(to); shot.dur = round(shot.dur - by);
        if (typeof shot.in === "number") shot.in = round(shot.in + by * (shot.speed > 0 ? shot.speed : 1));
        changed = true;
      } else if (near(shot.cue + shot.dur, from)) { shot.dur = round(shot.dur + by); changed = true; }
    }
  }
  if (changed) document.board = { ...board, shots, rev: board.rev + 1 };
}

export function createBoardOps({ fontsOf, listMedia, fontCatalog, runOps, savedRefs, liftShots, boardPace, boardType }) {
  // The library's videos, pictures and sounds, found by a layer (its src), id, src or name.
  async function boardMedia(document, work) {
    work.mediaList ??= await listMedia();
    const list = work.mediaList.filter((item) => /^(?:video|image|audio)\//.test(String(item.mime ?? "")));
    const bare = (name) => String(name ?? "").toLowerCase().replace(/\.[a-z0-9]{2,5}$/, "");
    const layers = document.scenes.flatMap((item) => item.layers);
    return (ref, kinds) => {
      const text = String(ref);
      let src = null;
      if (!text.startsWith("/api/media/") && work.resolver) {
        try {
          const id = work.resolver.resolve(text, "layer");
          src = layers.find((layer) => layer.id === id && ["video", "image", "audio"].includes(layer.type))?.src ?? null;
        } catch { /* not a layer: a file of the library */ }
      }
      const found = src ? list.find((item) => (item.src ?? `/api/media/${item.id}`) === src)
        : list.find((item) => item.id === text || item.src === text || `/api/media/${item.id}` === text)
          ?? list.find((item) => String(item.name ?? "").toLowerCase() === text.toLowerCase())
          ?? list.find((item) => bare(item.name) === bare(text));
      const kind = String(found?.mime ?? "").split("/")[0];
      if (!found || !kinds.includes(kind)) return { suggestions: closest(text, list.filter((item) => kinds.includes(String(item.mime).split("/")[0])).map((item) => item.name)) };
      return { src: found.src ?? `/api/media/${found.id}`, id: found.id, kind, width: found.width, height: found.height, duration: Number(found.duration) || 0, name: found.name ?? found.id,
        shots: Array.isArray(found.shots) ? found.shots : null };
    };
  }

  // The end of the sent shots (the latest cue + dur), or null when none has numbers.
  function shotsEndOf(shots) {
    const ends = (Array.isArray(shots) ? shots : []).map((shot) => Number(shot?.cue) + Number(shot?.dur)).filter((end) => Number.isFinite(end) && end > 0);
    return ends.length ? Math.max(...ends) : null;
  }

  // The audio layer of board {music:"<imported sound>"}: the main scene's own layer of that file
  // when it has one, else a new one from 0 s, as long as the shots (or the scene) and at most the
  // file. A scene shorter than that grows to it; the receipt says both.
  function songLayer(scene, file, shotsEnd, work) {
    const placed = scene.layers.find((layer) => layer.type === "audio" && layer.src === file.src);
    if (placed) return placed;
    const fileLength = file.duration > 0 ? file.duration : null;
    const wanted = shotsEnd ?? scene.duration;
    const length = Math.round(Math.min(wanted, fileLength ?? wanted, MAX_TIME) * 1000) / 1000;
    const taken = new Set(scene.layers.map((layer) => layer.id));
    let id = `${scene.id}-song`;
    for (let count = 2; taken.has(id); count += 1) id = `${scene.id}-song-${count}`;
    const name = String(file.name ?? "song").replace(/\.[a-z0-9]{2,5}$/i, "").slice(0, 80) || "song";
    const layer = createLayer("audio", { id, name, src: file.src, ...(fileLength ? { mediaSourceDuration: fileLength } : {}), mediaDuration: length, volume: 0.8 });
    scene.layers.push(layer);
    const grown = length > scene.duration + 1e-6;
    if (grown) scene.duration = length;
    work.notes.push(`board music: added ${name} as an audio layer, 0–${sec(length)} s${grown ? `; the scene grew to ${sec(length)} s to hold it` : ""}`);
    return layer;
  }

  // music: "none", an audio layer that plays in the main scene (its id is kept), or an imported
  // sound that is no layer yet (its src or id): the board adds its audio layer to the main
  // scene from 0 s for as long as the shots run (at most the file's length), and the scene grows
  // to hold it, so a board can carry the song's cues before anything is built. The same sound
  // sent again reuses the layer it added.
  function boardMusic(document, scene, ref, work, add, { media = null, shotsEnd = null } = {}) {
    if (ref === undefined || ref === null) {
      add("missing_layer", 'the board has no music: name the music layer, or say "none" if there is no music.');
      return NONE;
    }
    if (ref === NONE) return NONE;
    const rule = 'music is an audio layer\'s name or code, an imported sound\'s src or id, or "none"';
    let id = null, suggestions = [];
    try { id = typeof ref === "string" && work.resolver ? work.resolver.resolve(ref, "layer") : null; }
    catch (error) { suggestions = error.suggestions ?? []; }
    let layer = id ? document.scenes.flatMap((item) => item.layers).find((entry) => entry.id === id) : null;
    // The file's src or id adds a layer, and so does the imported sound whose whole file name it is
    // ("song.mp3", extension included; 3 refusals in 17 runs) when no layer has that name; the receipt
    // says which file it took. A bare name ("song") stays a layer's name: a deleted layer's name is
    // refused, not quietly replaced by a file of the same name.
    if (!layer && typeof ref === "string" && media) {
      const file = media(ref, ["audio"]);
      const named = file.src && !/^\/api\/media\//.test(ref) && file.id !== ref && String(file.name ?? "").toLowerCase() === ref.trim().toLowerCase();
      if (file.src && ([file.src, file.id, `/api/media/${file.id}`].includes(ref) || named)) {
        layer = songLayer(scene, file, shotsEnd, work);
        if (named) work.notes.push(`board music "${ref}" → the imported sound ${file.name} (${file.src})`);
      }
    }
    if (!layer) { add("bad_shot", `${rule}; there is no layer or imported sound ${JSON.stringify(ref)}.`, suggestions); return NONE; }
    const name = layer.name || layer.id;
    if (layer.type !== "audio") { add("bad_shot", `${rule}; ${name} is ${/^[aeiou]/.test(layer.type) ? "an" : "a"} ${layer.type} layer.`); return NONE; }
    if (!scene.layers.includes(layer) || !mediaPlaybackRange(layer, scene.duration)) add("bad_shot", `music layer ${name} does not play in the video.`);
    return layer.id;
  }

  function boardList(value, rule, count, limit, add, name) {
    if (value === undefined || value === null) return [];
    if (!Array.isArray(value) || value.length > count || value.some((entry) => typeof entry !== "string" || !entry.trim())) {
      add("bad_shot", rule);
      return [];
    }
    // Each entry over the limit is named, so one retry fixes them all.
    const long = value.map((entry, index) => [index, entry.trim().length]).filter(([, length]) => length > limit);
    for (const [index, length] of long) add("bad_shot", `${name}[${index}] is ${length} characters, limit ${limit}.`);
    return long.length ? [] : value.map((entry) => entry.trim());
  }

  function boardWhy(value, where, add) {
    if (typeof value !== "string" || !value.trim()) { add("bad_shot", `${where} has no why: one line on why this shot.`); return ""; }
    if (value.trim().length > BOARD_LIMITS.why) add("bad_shot", `${where} why is ${value.trim().length} characters, limit ${BOARD_LIMITS.why}: one line.`);
    return value.trim();
  }

  // media, in, crop and subject of a shot (or of an option, where `partial` holds what it gave).
  function boardFootage(shot, where, { media, add, frame, partial = null }) {
    const fields = {};
    const keep = (key, value) => { if (!partial || Object.hasOwn(partial, key)) fields[key] = value; };
    let file = null;
    if (shot.media === NONE) keep("media", NONE);
    else if (typeof shot.media !== "string" || !shot.media.trim()) add("bad_shot", `${where} media is an imported video or picture, a video layer, or "none".`);
    else {
      file = media(shot.media.trim(), ["video", "image"]);
      if (!file.src) { add("bad_shot", `${where} media ${JSON.stringify(shot.media)} is not an imported video or picture (library {topic:"media"} lists them).`, file.suggestions); file = null; }
      else keep("media", file.src);
    }
    if (shot.in === NONE) keep("in", NONE);
    else if (typeof shot.in === "number" && Number.isFinite(shot.in) && shot.in >= 0) keep("in", round(shot.in));
    else add("bad_shot", `${where} in is the file second the shot starts at, or "none".`);
    if (shot.crop === NONE || shot.crop === WHOLE) keep("crop", shot.crop);
    else {
      const crop = subjectBox(shot.crop);
      if (!crop) add("bad_shot", `${where} crop is [x, y, w, h] in % of the source: each from 0 to 100, w and h above 0, x + w and y + h at most 100.`);
      else {
        keep("crop", crop);
        // The crop has the video's shape on the file's pixels, within 2%.
        if (file?.width > 0 && file?.height > 0) {
          const shape = (crop[2] * file.width) / (crop[3] * file.height);
          const wanted = frame.width / frame.height;
          if (Math.abs(shape / wanted - 1) > 0.02) {
            const width = Number(((crop[3] * file.height * wanted) / file.width).toFixed(1));
            add("bad_shot", `${where} crop [${crop.join(", ")}] is ${shape.toFixed(2)} wide per 1 tall on the source; the video is ${frame.width}×${frame.height} (${wanted.toFixed(2)}): with h ${crop[3]}, w is ${width} (or crop "whole" when the source is shown whole).`);
          }
        }
      }
    }
    if (shot.subject === NONE) keep("subject", NONE);
    else {
      const subject = shot.subject;
      const boxes = isRecord(subject) ? (subject.boxes ?? (subject.box !== undefined ? [subject.box] : null)) : null;
      const checked = Array.isArray(boxes) ? boxes.map(subjectBox) : [];
      const extra = isRecord(subject) ? Object.keys(subject).filter((key) => !["what", "box", "boxes", "eyes"].includes(key)) : [];
      const eyes = subject?.eyes;
      const rule = `${where} subject is "none" or {what (up to ${BOARD_LIMITS.what} characters), box [x, y, w, h] (% of the source; boxes for up to ${BOARD_LIMITS.boxes}), eyes? (the eye line's y %)}`;
      let bad = false;
      const flag = (message) => { bad = true; add("bad_shot", message); };
      if (!isRecord(subject)) flag(`${rule}.`);
      else {
        if (extra.length) flag(`${rule}; it has ${extra.join(", ")}.`);
        if (typeof subject.what !== "string" || !subject.what.trim()) flag(`${where} subject.what is 1 to ${BOARD_LIMITS.what} characters: what the subject is.`);
        else if (subject.what.trim().length > BOARD_LIMITS.what) flag(`${where} subject.what is ${subject.what.trim().length} characters, limit ${BOARD_LIMITS.what}.`);
        if (!checked.length || checked.length > BOARD_LIMITS.boxes || checked.includes(null))
          flag(`${where} subject.box is [x, y, w, h] in % of the source (each 0 to 100, x + w and y + h at most 100); boxes for up to ${BOARD_LIMITS.boxes}.`);
        if (eyes !== undefined && !(typeof eyes === "number" && eyes >= 0 && eyes <= 100)) flag(`${where} subject.eyes is the eye line's y, 0 to 100 %.`);
      }
      if (!bad) keep("subject", { what: subject.what.trim(), boxes: checked, ...(eyes !== undefined ? { eyes: Number(eyes.toFixed(1)) } : {}) });
    }
    return { fields, file };
  }

  // A family kino has: installed, or in the font catalog (set_font downloads catalog fonts).
  async function boardFamily(document, family, work) {
    const key = (name) => String(name ?? "").trim().toLowerCase();
    const fonts = await fontsOf(document, work);
    const installed = [...new Set(fonts.entries().flatMap((face) => [face.family, ...(face.aliases ?? [])]))];
    const local = installed.find((name) => key(name) === key(family));
    if (local) return { found: local };
    let families = [];
    try { families = (await fontCatalog?.list({ search: family, limit: 50 }))?.families ?? []; } catch { /* offline with no list: installed fonts only */ }
    const listed = families.find((entry) => key(entry.family) === key(family));
    if (listed) return { found: listed.family };
    return { suggestions: closest(family, [...installed, ...families.map((entry) => entry.family)]) };
  }

  // text.more: the shot's other texts, each {text, size, y} in its own place; family, weight and fill left out are the first text's.
  async function boardMore(document, value, first, where, { add, work }) {
    const keys = ["text", "family", "weight", "size", "y", "fill"];
    const ok = (line) => isRecord(line) && Object.keys(line).every((key) => keys.includes(key)) && typeof line.text === "string" && line.text.trim() && line.text.trim().length <= BOARD_LIMITS.text
      && typeof line.size === "number" && line.size > 0 && line.size <= 2000 && typeof line.y === "number" && line.y >= 0 && line.y <= 100
      && (line.weight === undefined || (Number.isInteger(line.weight) && line.weight >= 100 && line.weight <= 900))
      && (line.fill === undefined || (typeof line.fill === "string" && /^#(?:[\da-fA-F]{6}|[\da-fA-F]{8})$/.test(line.fill)))
      && (line.family === undefined || (typeof line.family === "string" && line.family.trim()));
    if (!Array.isArray(value) || !value.length || value.length > BOARD_LIMITS.more || !value.every(ok)) {
      add("bad_shot", `${where} text.more is 1 to ${BOARD_LIMITS.more} more texts, each {text (up to ${BOARD_LIMITS.text} characters), size (pixels), y (center, % from the top), family?, weight?, fill?}: what is left out is the first text's.`);
      return undefined;
    }
    const lines = [];
    for (const line of value) {
      let family = first.family;
      if (line.family !== undefined && line.family.trim() !== first.family) {
        const found = await boardFamily(document, line.family, work);
        if (found.found) family = found.found;
        else add("bad_shot", `${where} text.more family ${JSON.stringify(line.family)} is not a font kino has (library {topic:"fonts", search:${JSON.stringify(line.family)}}).`, found.suggestions);
      }
      lines.push({ text: line.text.trim(), family, weight: line.weight ?? first.weight, size: Number(line.size.toFixed(1)), y: Number(line.y.toFixed(1)), fill: line.fill ?? first.fill });
    }
    return lines;
  }

  // text: "none", or {text, family, weight, size, y, fill} with kino's defaults, in a font kino has.
  async function boardText(document, scene, value, where, { add, work, type = null, footage = null }) {
    if (value === NONE) return NONE;
    const keys = ["text", "family", "weight", "size", "y", "fill", "until", "more"];
    // Too long is one problem among the rest: the other checks still run, so one refusal names all.
    const long = isRecord(value) && typeof value.text === "string" && value.text.trim().length > BOARD_LIMITS.text;
    if (long) add("bad_shot", `${where} text.text is ${value.text.trim().length} characters, limit ${BOARD_LIMITS.text}.`);
    if (!isRecord(value) || Object.keys(value).some((key) => !keys.includes(key)) || typeof value.text !== "string" || !value.text.trim()
      || (value.family !== undefined && (typeof value.family !== "string" || !value.family.trim()))) {
      add("bad_shot", `${where} text is "none" or {text (up to ${BOARD_LIMITS.text} characters), family?, weight?, size?, y?, fill?, until?, more?}.`);
      return NONE;
    }
    // Fields left out take the job's treatment (subtitle or payoff, engine/typeRoles.js), printed on the answer.
    const treat = type && TEXT_DEFAULTED.some((key) => value[key] === undefined)
      ? { scene, labels: type.labels, text: value.text.trim(), advance: type.advance, follow: type.follow?.(type.job, typeof value.family === "string" && value.weight === undefined ? value.family : null) ?? null,
        face: { family: typeof value.family === "string" ? value.family.trim() : undefined, weight: Number.isInteger(value.weight) ? value.weight : undefined }, largest: type.largest ?? null } : null;
    let job = treat ? jobTreatment(type.job, treat) : null;
    let given = job?.properties;
    const center = given ? Math.round(((given.y + given.height / 2) / scene.height) * 100) : 20;
    const text = { text: value.text.trim(), family: value.family?.trim() ?? given?.fontFamily ?? "Inter", weight: value.weight ?? given?.fontWeight ?? 700,
      size: value.size ?? given?.fontSize ?? Math.round(scene.height * 0.05), y: value.y ?? center, fill: value.fill ?? given?.fill ?? "#ffffff" };
    // The fill against the shot's own picture behind the words' box (the box the build gives them), read
    // at the shot's in-point: its clip is not a layer yet, so the scene's background would be read instead.
    if (job && value.fill === undefined && footage?.file && type.behind && typeof text.size === "number" && typeof text.y === "number") {
      const height = text.size * 1.3;
      const box = { x: scene.width * 0.05, y: (text.y / 100) * scene.height - height / 2, width: scene.width * 0.9, height };
      const video = footage.file.kind === "video";
      const picture = { type: video ? "video" : "image", src: footage.file.src, name: footage.file.name, ...shotBox(Array.isArray(footage.crop) ? footage.crop : WHOLE, footage.file, scene),
        ...(video ? { mediaStart: 0, mediaOffset: typeof footage.in === "number" ? footage.in : 0 } : {}) };
      // As picturesUnder counts it: the picture is behind the words when it covers half their box, else the background shows.
      const overlap = Math.max(0, Math.min(picture.x + picture.width, box.x + box.width) - Math.max(picture.x, box.x))
        * Math.max(0, Math.min(picture.y + picture.height, box.y + box.height) - Math.max(picture.y, box.y));
      const color = overlap / Math.max(1, box.width * box.height) >= 0.5 ? await type.behind(picture, box).catch(() => null) : null;
      if (color) {
        job = jobTreatment(type.job, { ...treat, behind: { color, from: `${footage.file.name}${video ? ` at file ${sec(picture.mediaOffset)} s` : ""}, this shot's own picture` } });
        given = job.properties;
        text.fill = given.fill;
      }
    }
    if (job) {
      const left = [...TEXT_DEFAULTED, "y"].filter((key) => value[key] === undefined);
      type.typed.push(`board ${where} text as ${type.job} from ${job.from}: ${left.map((key) => `${key} ${text[key]}${key === "size" ? " px" : key === "y" ? " %" : ""}`).join(", ")} (text.${left.join(", text.")} change them)`);
    }
    if (!Number.isInteger(text.weight) || text.weight < 100 || text.weight > 900) add("bad_shot", `${where} text weight is a whole number from 100 to 900.`);
    if (typeof text.size !== "number" || !(text.size > 0) || text.size > 2000) add("bad_shot", `${where} text size is pixels at the video's size, above 0.`);
    if (typeof text.y !== "number" || !(text.y >= 0 && text.y <= 100)) add("bad_shot", `${where} text y is the text's center in % from the top (0 to 100).`);
    if (typeof text.fill !== "string" || !/^#(?:[\da-fA-F]{6}|[\da-fA-F]{8})$/.test(text.fill)) add("bad_shot", `${where} text fill is a hex color such as "#ffffff".`);
    const family = await boardFamily(document, text.family, work);
    if (family.found) {
      text.family = family.found;
      // A face kino has by name but has not loaded (a catalog family, or a weight the family lacks here):
      // said now with the face the build would draw instead and the call that loads it (face-at-call.mjs).
      // One line per face: shots asking the same face are named together on it.
      const off = Number.isInteger(text.weight) ? faceOff({ fontFamily: text.family, fontWeight: text.weight }, await fontsOf(document, work)) : null;
      if (off) {
        const said = (work.boardFaces ??= new Map()).get(off.asked);
        const shots = [...(said?.shots ?? []), where.replace(/^shot /, "")];
        const call = said?.call ?? await loadCall(off, null, fontCatalog);
        const line = `board ${shots.length > 1 ? `shots ${shots.join(", ")}` : where} text asks ${off.asked}, not loaded: built now it draws in ${off.drawn}${loadedWeights(off)}; ${call}`;
        if (said) work.notes[said.at] = line;
        else work.notes.push(line);
        work.boardFaces.set(off.asked, { at: said?.at ?? work.notes.length - 1, shots, call });
      }
    } else add("bad_shot", `${where} text family ${JSON.stringify(text.family)} is not a font kino has (library {topic:"fonts", search:${JSON.stringify(text.family)}}).`, family.suggestions);
    if (typeof text.size === "number") text.size = Number(text.size.toFixed(1));
    if (typeof text.y === "number") text.y = Number(text.y.toFixed(1));
    // until: the id of the shot the words stay until, or a second of the video (checked against the shots in applyBoard).
    if (value.until !== undefined) {
      const named = typeof value.until === "string" && /^[A-Za-z0-9_-]{1,24}$/.test(value.until);
      const second = typeof value.until === "number" && Number.isFinite(value.until) && value.until > 0;
      if (named) text.until = value.until;
      else if (second) text.until = Number(value.until.toFixed(3));
      else add("bad_shot", `${where} text until is the id of the shot the words stay until, or the second of the video they stay until.`);
    }
    if (value.more !== undefined) text.more = await boardMore(document, value.more, text, where, { add, work });
    // Two texts written as one ("kino / your agent edits video") are drawn as one line: say where the second goes.
    else if (/\s[/|]\s/.test(text.text)) work.notes.push(`board ${where} text ${JSON.stringify(text.text.slice(0, 40))} is one text, drawn as one line: words in a second place go in text.more:[{text, size, y}]`);
    return long ? NONE : text;
  }

  // sound: "none", {media, what}: a sound file the person sent (an audio or video file, or layer),
  // and/or keep: the shot's clip keeps its own sound, "all" or [from, to] file seconds inside what
  // the shot plays (engine/boardSound.js; building the board keeps it with keep_line).
  function boardSound(value, where, { media, add, shot, speed, video }) {
    if (value === NONE) return NONE;
    const rule = `${where} sound is "none", {media, what (up to ${BOARD_LIMITS.what} characters)} for a sound to add, {keep:"all" | [from, to]} for the clip's own sound (file seconds), or both`;
    if (!isRecord(value) || Object.keys(value).some((key) => !["media", "what", "keep"].includes(key))) { add("bad_shot", `${rule}.`); return NONE; }
    let keep;
    if (value.keep !== undefined) {
      const plays = video && typeof shot.in === "number" && typeof shot.dur === "number" ? [shot.in, Number((shot.in + shot.dur * speed).toFixed(3))] : null;
      const span = Array.isArray(value.keep) && value.keep.length === 2 && value.keep.every((item) => typeof item === "number" && Number.isFinite(item)) ? value.keep : null;
      if (!plays) add("bad_shot", `${where} sound.keep keeps a video clip's own sound: the shot needs a video media and its in.`);
      // keep:true is read as "all" (the guess a weak agent sends first; the skeptic's proof run).
      else if (value.keep === "all" || value.keep === true) keep = "all";
      else if (!span || !(span[1] > span[0])) add("bad_shot", `${rule}.`);
      // At least 0.1 s of it inside what the shot plays (keep_line's shortest stretch).
      else if (Math.min(span[1], plays[1]) - Math.max(span[0], plays[0]) < 0.1) add("bad_shot", `${where} sound.keep [${span.join(", ")}] is outside what the shot plays: file ${sec(plays[0])}–${sec(plays[1])} s.`);
      else keep = [round(Math.max(span[0], plays[0])), round(Math.min(span[1], plays[1]))];
      if (value.media === undefined && value.what === undefined) return keep ? { keep } : NONE;
    }
    const long = typeof value.what === "string" && value.what.trim().length > BOARD_LIMITS.what;
    if (long) add("bad_shot", `${where} sound.what is ${value.what.trim().length} characters, limit ${BOARD_LIMITS.what}.`);
    if (typeof value.what !== "string" || !value.what.trim() || typeof value.media !== "string") {
      add("bad_shot", `${rule}.`);
      return NONE;
    }
    const file = media(value.media.trim(), ["audio", "video"]);
    if (!file.src) { add("bad_shot", `${where} sound media ${JSON.stringify(value.media)} is not an imported sound file (library {topic:"media"} lists them).`, file.suggestions); return NONE; }
    return long ? NONE : { media: file.src, what: value.what.trim(), ...(keep ? { keep } : {}) };
  }

  // One shot, checked and filled in (text defaults), or what is wrong with it (`add`).
  async function boardShot(document, scene, shot, n, { media, add, work, refHelp, last = false, type = null }) {
    if (!isRecord(shot)) { add("bad_shot", `shot ${n} is {cue, dur, pacing, media, in, crop, subject, follow, text, sound, why}.`); return {}; }
    const keys = ["id", "cue", "dur", "pacing", ...SHOT_LAYERS, "move", "why", "speed", "lift", "drop", "alts"];
    const extra = Object.keys(shot).filter((key) => !keys.includes(key));
    if (extra.length) add("bad_shot", `shot ${n} has no field "${extra[0]}"; a shot has ${keys.join(", ")}.`, closest(extra[0], keys));
    const missing = SHOT_LAYERS.filter((layer) => shot[layer] === undefined || shot[layer] === null);
    for (const layer of missing) add("missing_layer", `shot ${n} has no ${layer}: say "none" if there is no ${layer}.`);
    if (shot.id !== undefined && (typeof shot.id !== "string" || !/^[A-Za-z0-9_-]{1,24}$/.test(shot.id))) add("bad_shot", `shot ${n} id is 1 to 24 letters, digits, dashes or underscores.`);
    const number = (value) => typeof value === "number" && Number.isFinite(value);
    if (!number(shot.cue) || shot.cue < 0) add("bad_shot", `shot ${n} has no cue: its start in seconds.`);
    if (!number(shot.dur) || shot.dur <= 0) add("bad_shot", `shot ${n} has no dur: its length in seconds.`);
    if (shot.speed !== undefined && (!number(shot.speed) || shot.speed < 0.05 || shot.speed > 16)) add("bad_shot", `shot ${n} speed is the clip's playback speed, 0.05 to 16 (default 1).`);
    const speed = number(shot.speed) && shot.speed >= 0.05 && shot.speed <= 16 ? shot.speed : 1;
    if (!PACING.includes(shot.pacing)) add("bad_shot", shot.pacing === undefined ? `shot ${n} has no pacing: beat_cut, phrase_flow or free.` : `shot ${n} pacing is beat_cut, phrase_flow or free.`, closest(String(shot.pacing ?? ""), PACING));
    const why = boardWhy(shot.why, `shot ${n}`, add);
    // A move named by an alias (slow-push, push-in, an old name) is saved under the name it stands for.
    // Case, spaces and underscores are not part of a name: "Whip Pan" and "whip_pan" are whip-pan.
    const spelled = isRecord(shot.move) && typeof shot.move.name === "string" ? shot.move.name.trim().toLowerCase().replace(/[\s_]+/g, "-") : "";
    const alias = BOARD_MOVE_ALIASES[spelled] ?? (spelled && spelled !== shot.move.name && BOARD_MOVE_NAMES.has(spelled) ? spelled : undefined);
    if (alias && !BOARD_MOVE_NAMES.has(shot.move.name)) {
      work.notes.push(`shot ${n} move "${shot.move.name}" → ${alias}`);
      shot = { ...shot, move: { ...shot.move, name: alias } };
    }
    // move: the designed move (engine/board.js), every bad field named at once.
    const wrong = shot.move === undefined ? [] : moveProblems(shot.move, `shot ${n} move`, (name) => BOARD_MOVE_NAMES.has(name), { refHelp });
    for (const message of wrong) {
      const near = /name "/.test(message) && /is not a kino move or preset/.test(message) ? closest(String(shot.move.name), [...BOARD_MOVE_NAMES]) : [];
      add("bad_shot", near.length ? `${message.replace(/ \(library \{topic:"moves"\}\)\.$/, "")}: did you mean ${near.map((name) => `"${name}"`).join(" or ")}? (library {topic:"moves"} lists them all.)` : message, near);
    }
    const move = shot.move !== undefined && !wrong.length ? shot.move : null;
    if (missing.length) return {};
    const lift = shot.lift === true || (number(shot.lift) && shot.lift > 0 && shot.lift <= 255) ? (shot.lift === true ? true : Math.round(shot.lift)) : null;
    if (shot.lift !== undefined && shot.lift !== false && lift === null) add("bad_shot", `shot ${n} lift is true (lift_dark toward the other shots' median brightness) or the mean luma to reach, 1 to 255.`);
    if (shot.drop !== undefined && shot.drop !== false && shot.drop !== true) add("bad_shot", `shot ${n} drop is true (the song's drop lands on this shot's cut; fit_music takes its cue as the payoff) or left out.`);
    const result = { id: shot.id, cue: number(shot.cue) ? round(shot.cue) : 0, dur: number(shot.dur) ? round(shot.dur) : 0, pacing: shot.pacing, ...(speed !== 1 ? { speed: round(speed) } : {}), ...(lift !== null ? { lift } : {}), ...(shot.drop === true ? { drop: true } : {}) };
    const footage = boardFootage(shot, `shot ${n}`, { media, add, frame: scene });
    if (shot.follow !== NONE && !FOLLOW.includes(shot.follow)) add("bad_shot", `shot ${n} follow is steady, track, sweep or "none".`, closest(String(shot.follow), FOLLOW));
    if (shot.media === NONE && [shot.in, shot.crop, shot.subject, shot.follow].some((value) => value !== NONE))
      add("bad_shot", `shot ${n} has no media, so in, crop, subject and follow are "none".`);
    if (footage.file?.kind === "video") {
      if (!number(shot.in) || shot.in < 0) add("bad_shot", `shot ${n} is a video: in is the file second it starts at (0 or more).`);
      else if (footage.file.duration > 0 && number(shot.dur) && shot.in + shot.dur * speed > footage.file.duration + ONE_FRAME) {
        // The fixes, with their numbers: the speed that makes the rest of the file fill the shot (one
        // field, the cuts stay: the retry's fix), an earlier in when the file is long enough, and a
        // shorter shot with the next shot starting at its new end (the board takes no gap, so a
        // shorter last shot is not offered).
        const left = footage.file.duration - shot.in;
        const floor2 = (value) => Math.floor(value * 100 + 1e-6) / 100;
        const fitSpeed = left > 0 ? floor2(left / shot.dur) : 0;
        const fitIn = floor2(footage.file.duration - shot.dur * speed);
        const fitDur = left > 0 ? floor2(left / speed) : 0;
        const fixes = [
          fitSpeed >= 0.05 ? `speed ${fitSpeed} (the clip plays slower and fills the ${sec(shot.dur)} s shot)` : null,
          fitIn >= 0 ? `in ${fitIn} (the same ${sec(shot.dur)} s, from earlier in the file)` : null,
          fitDur > 0 && !last && number(shot.cue) ? `dur ${fitDur} with shot ${n + 1} starting at ${sec(shot.cue + fitDur)} s and ${sec(shot.dur - fitDur)} s longer` : null,
        ].filter(Boolean);
        const say = fixes.length ? ` Send ${fixes.join(", or ")}.` : ` The file plays ${sec(footage.file.duration)} s at most: another clip, or a shot of at most ${sec(footage.file.duration / 0.05)} s.`;
        add("bad_shot", `shot ${n} needs ${sec(shot.dur * speed)} s of ${footage.file.name} from ${sec(shot.in)} s, but the file ends at ${sec(footage.file.duration)} s.${say}`, [], fitSpeed >= 0.05 ? { shot: n, speed: fitSpeed } : null);
      }
      if (!FOLLOW.includes(shot.follow)) add("bad_shot", `shot ${n} is a video: follow is steady, track or sweep.`);
    }
    if (footage.file?.kind === "image" && shot.in !== NONE) add("bad_shot", `shot ${n} is a picture: in is "none".`);
    if (footage.file && shot.crop === NONE) add("bad_shot", `shot ${n} shows ${footage.file.name}, so crop "none" is not accepted: send crop "whole" (no crop, the whole frame of the file shows), or [x, y, w, h] in % of the source.`);
    Object.assign(result, footage.fields, { follow: shot.follow });
    result.text = await boardText(document, scene, shot.text, `shot ${n}`, { add, work, type, footage: { file: footage.file, crop: result.crop, in: result.in } });
    result.sound = boardSound(shot.sound, `shot ${n}`, { media, add, shot, speed, video: footage.file?.kind === "video" });
    if (move) result.move = move;
    result.why = why;
    const alts = shot.alts ?? [];
    if (!Array.isArray(alts) || alts.length > BOARD_LIMITS.alts) add("bad_shot", `shot ${n} alts is a list of at most ${BOARD_LIMITS.alts} options {media?, in?, crop?, subject?, why}.`);
    result.alts = (Array.isArray(alts) ? alts : []).map((alt, index) => {
      const where = `shot ${n} option ${index + 1}`;
      if (!isRecord(alt) || Object.keys(alt).some((key) => !["media", "in", "crop", "subject", "why"].includes(key))) { add("bad_shot", `${where} is {media?, in?, crop?, subject?, why}.`); return {}; }
      const option = boardFootage({ in: NONE, crop: NONE, subject: NONE, ...alt, media: alt.media ?? NONE }, where, { media, add, frame: scene, partial: alt });
      return { ...option.fields, why: boardWhy(alt.why, where, add) };
    });
    return result;
  }

  // The shots (mutated) moved off a file cut they cross by under NEAR_CUT, and the receipt lines:
  // what moved, and every crossing left as given with the cut's file second, its scene second and
  // the trim that would end the span before it (engine/spanCuts.js). Saved cuts only.
  // A shot sent as the saved board has it (same id, file, in, length and speed) is left as saved:
  // its in-point may be what the person approved, so a slide is only stated.
  function moveOffFileCuts(shots, media, savedShots = []) {
    const moved = [], stated = [];
    const left = { "more than one cut": "it crosses more than one cut", sound: "it keeps a range of the clip's own sound, in file seconds", file: "the slide would leave the file", cut: "the slid span would cross another cut", saved: "the saved board has this shot as sent" };
    const saved = new Map(savedShots.map((shot) => [shot.id, shot]));
    const asSaved = (shot) => ["media", "in", "dur", "speed"].every((key) => saved.get(shot.id)?.[key] === shot[key]);
    shots.forEach((shot, index) => {
      if (typeof shot?.media !== "string" || shot.media === NONE || typeof shot.in !== "number") return;
      const file = media(shot.media, ["video"]);
      if (!file.shots) return;
      let result = slideOffCut(shot, file.shots, { fileDuration: file.duration });
      if (result.shot && saved.has(shot.id) && asSaved(shot)) result = { shot: null, cuts: [result.was], why: "saved" };
      const n = index + 1;
      if (result.shot) {
        shots[index] = result.shot;
        moved.push(`board shot ${n}: its span of ${file.name} crossed a cut by ${sec(result.was.leak)} s (file ${sec(result.was.file)} s lands at ${sec(result.was.at)} s), so in moved ${sec(shot.in)}→${sec(result.shot.in)} s and the span ${result.was.trim.out !== undefined ? "ends before" : "begins after"} it; cue and length stay`);
      } else if (result.cuts.length) {
        const why = result.why ? ` (not moved: ${left[result.why]})` : "";
        stated.push(`${spanCutLine(`board shot ${n} (${file.name})`, result.cuts)}${why}`);
      }
    });
    return [...moved.slice(0, 4), ...(moved.length > 4 ? [`board: ${moved.length - 4} more shots moved off a file cut`] : []),
      ...stated.slice(0, 4), ...(stated.length > 4 ? [`board: ${stated.length - 4} more shots play across a cut of their file`] : [])];
  }

  // Shared helpers for snapBoard and snapBoardToRhythm: file-length guard and coverage-checked commit.
  const shotFitsFile = (files) => (shot, dur) => {
    // A shorter shot always fits: one saved past a file that changed since is not held by this.
    if (dur <= shot.dur || typeof shot.media !== "string" || shot.media === NONE || typeof shot.in !== "number") return true;
    const file = files(shot.media, ["video"]);
    return !(file.duration > 0 && shot.in + dur * (shot.speed ?? 1) > file.duration + ONE_FRAME);
  };
  function commitBoardCutSnap(document, old, shots, work) {
    // Only the cut times change, so the saved shots are not checked again (a font or file that
    // changed since would refuse a call that touches neither; run 8's copy did). The board still
    // covers the music with no gap.
    const board = { ...old, shots };
    const gap = boardCoverage(board, boardSpan(document, board));
    if (gap) throw boardProblem(gap.code, gap.message);
    document.board = normalizeBoard({ board: { ...board, rev: old.rev + 1 } }).board;
    work.notes.push(`board r${document.board.rev}: ${shots.length} shots, cut times only`);
  }

  // board {end: seconds}: the saved board's last shot ends there (longer or shorter); every other
  // shot stays. The one call a board_gap at the end of the music or video gives. Sent with shots,
  // it saves them first. The last shot's file is not measured here: compose from board reports a
  // shot that runs past its file.
  async function endBoard(document, operation, work) {
    if (typeof operation.end !== "number" || !Number.isFinite(operation.end) || operation.end <= 0) throw boardProblem("bad_shot", "end is the second the last shot ends at, a number above 0.");
    if (operation.shots !== undefined) {
      const { end: _end, ...whole } = operation;
      await applyBoard(document, whole, work);
    }
    const old = document.board;
    if (!old?.shots?.length) throw boardProblem("bad_shot", 'There is no storyboard to end: save one first, edit {ops:[{op:"board", music, shots}]}.');
    const last = old.shots.at(-1);
    const dur = Math.round((operation.end - last.cue) * 1000) / 1000;
    if (dur <= ONE_FRAME) throw boardProblem("bad_shot", `end ${sec(operation.end)} s is not after the last shot's start (${sec(last.cue)} s).`);
    if (Math.abs(last.dur - dur) < 1e-6) { work.notes.push(`board r${old.rev}: no change (the last shot already ends at ${sec(operation.end)} s)`); return; }
    const board = { ...old, shots: [...old.shots.slice(0, -1), { ...last, dur }] };
    const gap = boardCoverage(board, boardSpan(document, board));
    if (gap) throw boardProblem(gap.code, gap.message);
    document.board = normalizeBoard({ board: { ...board, rev: old.rev + 1 } }).board;
    work.notes.push(`board r${document.board.rev}: last shot (${old.shots.length}) now ends at ${sec(operation.end)} s (was ${sec(last.cue + last.dur)} s), nothing else changed`);
  }

  // board {snap:"rhythm"}: the saved board's cuts move onto the rhythm-N marks borrow_rhythm lent
  // (backend/skeleton.mjs cutsOnMarks), so borrow then board is two calls.
  async function snapBoardToRhythm(document, old, work) {
    const marks = (document.cues ?? []).filter((cue) => cue.kind === "marker" && /^rhythm-\d+$/.test(String(cue.name)) && Number.isFinite(cue.time)).map((cue) => cue.time);
    if (!marks.length) { work.notes.push(`board r${old.rev}: no change (no rhythm-N marks: edit {ops:[{op:"borrow_rhythm", ref:"yt:<id>"}]} lends them)`); return; }
    const files = await boardMedia(document, work);
    const { shots, moved, kept } = cutsOnMarks(old.shots, marks, { fits: shotFitsFile(files), gap: ONE_FRAME * 3 });
    if (!moved.length) { work.notes.push(`board r${old.rev}: no change (no rhythm mark between its neighbors for any cut${kept.length ? `; ${kept.length} would run a shot past its clip file` : ""})`); return; }
    commitBoardCutSnap(document, old, shots, work);
    const most = Math.max(...moved.map((entry) => Math.abs(entry.to - entry.from)));
    work.notes.push(`snap rhythm: ${moved.length} of ${shots.length - 1} cuts moved onto the ${marks.length} rhythm marks (most ${sec(most)} s): ${moved.slice(0, 12).map((entry) => `${sec(entry.from)}→${sec(entry.to)}`).join(", ")}${moved.length > 12 ? ", …" : ""} · shot lengths now ${shots.map((shot) => sec(shot.dur)).join(" ")}${kept.length ? ` · ${kept.length} stayed (a shot would run past its clip file)` : ""}`);
  }

  // board {snap:"beats"}: only when asked, the saved board's cuts after the song's turn move onto
  // the measured beat times look board lists (board-pace.mjs), then the board is saved as any
  // board call (a move past the tolerances lapses an approval, and the answer says so).
  async function snapBoard(document, operation, work) {
    // true and "beat" are the words an agent guesses first: they mean the same as "beats".
    if (![true, "beat", "beats", "rhythm"].includes(operation.snap)) throw boardProblem("bad_shot", 'snap is "beats" or "rhythm": board {snap:"beats"} moves the cuts after the song\'s turn onto its measured beats; board {snap:"rhythm"} moves them onto the rhythm-N marks borrow_rhythm lent.');
    // Sent with a whole board: that board is saved first, then its cuts are snapped (one call).
    if (operation.shots !== undefined) {
      const { snap: _snap, ...whole } = operation;
      await applyBoard(document, whole, work);
    }
    const old = document.board;
    if (!old?.shots?.length) throw boardProblem("bad_shot", 'There is no storyboard to snap: save one first, edit {ops:[{op:"board", music, shots}]}.');
    if (operation.snap === "rhythm") return snapBoardToRhythm(document, old, work);
    const facts = await boardPace?.(document);
    if (!facts?.times?.length) {
      const why = !facts?.turn ? "the music has no measured drop inside the board; fit_music measures its sections" : "the music has no measured beats; detect_beats measures them";
      work.notes.push(`board r${old.rev}: no change (${why})`);
      return;
    }
    // A shot that a move would lengthen past the end of its clip file keeps its old cut time (only
    // this is checked again; a font or file problem elsewhere does not refuse the snap).
    const files = await boardMedia(document, work);
    const { shots, moved, kept } = cutsOnBeats(old.shots, { turn: facts.turn.at, times: facts.times, fits: shotFitsFile(files) });
    const stayed = kept.length ? ` · ${kept.length} cut${kept.length === 1 ? "" : "s"} stayed because a shot would run past the end of its clip file: ${kept.map((entry) => `${sec(entry.at)} s (the beat at ${sec(entry.to)} s)`).join(", ")}` : "";
    if (!moved.length) { work.notes.push(`board r${old.rev}: no change (${kept.length ? `a shot would run past the end of its clip file: ${kept.map((entry) => `${sec(entry.at)} s, beat ${sec(entry.to)} s`).join(", ")}` : `its cuts after ${sec(facts.turn.at)} s are on the beat times already`})`); return; }
    commitBoardCutSnap(document, old, shots, work);
    const most = Math.max(...moved.map((entry) => Math.abs(entry.to - entry.from)));
    work.notes.push(`snap: ${moved.length} cut${moved.length === 1 ? "" : "s"} after the ${facts.turn.kind} at ${sec(facts.turn.at)} s moved onto the beat (every ${facts.beats === 1 ? "beat" : `${facts.beats} beats`}; most ${sec(most)} s): ${moved.map((entry) => `${sec(entry.from)}→${sec(entry.to)}`).join(", ")}${stayed}`);
  }

  // Every problem is collected, so the refusal names the first and counts the rest; nothing is
  // saved unless the whole board is right.
  async function applyBoard(document, operation, work) {
    if (operation.snap !== undefined) return snapBoard(document, operation, work);
    if (operation.end !== undefined) return endBoard(document, operation, work);
    const scene = mainScene(document);
    if (!scene) throw boardProblem("bad_shot", "the board needs a scene: add_scene first.");
    const problems = [];
    const add = (code, message, suggestions = [], fix = null) => problems.push({ code, message, suggestions, fix });
    const media = await boardMedia(document, work);
    const music = boardMusic(document, scene, operation.music, work, add, { media, shotsEnd: shotsEndOf(operation.shots) });
    const lists = {
      calls: boardList(operation.calls, `calls is at most ${BOARD_LIMITS.calls} of your own calls, each up to ${BOARD_LIMITS.call} characters.`, BOARD_LIMITS.calls, BOARD_LIMITS.call, add, "calls"),
      open: boardList(operation.open, `open is at most ${BOARD_LIMITS.open} questions for the person, each up to ${BOARD_LIMITS.item} characters.`, BOARD_LIMITS.open, BOARD_LIMITS.item, add, "open"),
    };
    const sent = operation.shots;
    if (!Array.isArray(sent) || !sent.length || sent.length > BOARD_LIMITS.shots) add("bad_shot", `shots is a list of 1 to ${BOARD_LIMITS.shots} shots.`);
    const shots = [];
    const refHelp = referenceHelp(await savedRefs?.(document));
    // Words sent without a family, weight, size, fill or y take their job's treatment (engine/typeRoles.js):
    // the spine's payoff beat (else a short last word) as a payoff, every other line as a subtitle.
    const sentShots = Array.isArray(sent) ? sent.slice(0, BOARD_LIMITS.shots) : [];
    const open = sentShots.some((shot) => isRecord(shot?.text) && TEXT_DEFAULTED.some((key) => shot.text[key] === undefined));
    const type = open ? { labels: [], skipped: [], spine: null, advance: null, follow: null, ...((await boardType?.(document, work).catch(() => null)) ?? {}) } : null;
    const roles = type ? shotRoles(sentShots.map((shot) => (isRecord(shot) ? shot : {})), {}, type.spine) : [];
    // Only a timed payoff beat places the payoff (shotRoles); an untimed one leaves the last shot to its words.
    const spinePayoff = Array.isArray(type?.spine) && type.spine.some((beat) => beat?.role === "payoff" && Number.isFinite(beat.from) && Number.isFinite(beat.to) && beat.to > beat.from);
    // A short line that reads as a payoff word (textJob: under 4 words, no sentence mark) is one on any shot.
    const jobOf = (shot, index) => ((roles[index] === "payoff" && spinePayoff) || textJob(shot?.text?.text) === "payoff" ? "payoff" : "subtitle");
    const typed = [];
    for (const [index, shot] of sentShots.entries())
      shots.push(await boardShot(document, scene, shot, index + 1, { media, add, work, refHelp, last: index === sent.length - 1, type: type && { ...type, job: jobOf(shot, index), typed } }));
    // Printed after the board line when the board changes: the values each shot's words took, and why a saved type label was not used.
    const typeNotes = typed.length ? [...typed.slice(0, 4), ...(typed.length > 4 ? [`board text: ${typed.length - 4} more shots took their job's treatment the same way`] : []),
      ...type.skipped.slice(0, 2).map((entry) => `type label ${entry.ref} @${entry.at} not used: ${entry.why}`)] : [];
    if (!problems.length) {
      // A shot sent without an id keeps the id of the shot it continues (engine/board.js).
      keepShotIds(shots, document.board?.shots ?? []);
      const ids = new Map();
      shots.forEach((shot, index) => {
        if (ids.has(shot.id)) add("bad_shot", `shot ${index + 1} id "${shot.id}" is shot ${ids.get(shot.id)}'s too: ids are unique.`);
        ids.set(shot.id, index + 1);
      });
      // Words held past their shot: the shot they stay until is this one or a later one, and the second is in the video.
      shots.forEach((shot, index) => {
        const until = shot.text?.until;
        if (until === undefined) return;
        const later = typeof until === "string" ? shots.slice(index).some((other) => other.id === until) : until <= scene.duration + ONE_FRAME;
        if (!later) add("bad_shot", typeof until === "string"
          ? `shot ${index + 1} text until ${JSON.stringify(until)} is not this shot or a later one: ids are ${shots.slice(index).map((other) => other.id).join(", ")}.`
          : `shot ${index + 1} text until ${until} is past the end of the ${sec(scene.duration)} s video.`);
      });
    }
    // A shot whose span of its file runs across the file's own cut shows frames of another shot:
    // under a quarter second at either end the span is slid off the cut; longer is stated.
    const cutNotes = problems.length ? [] : moveOffFileCuts(shots, media, document.board?.shots);
    const board = { music, calls: lists.calls, open: lists.open, shots: shots.map(({ id, ...shot }) => ({ id, ...shot })) };
    const span = problems.length ? null : boardSpan(document, board);
    const gap = span ? boardCoverage(board, span) : null;
    if (gap) add(gap.code, gap.message);
    if (problems.length) {
      const [first] = problems;
      const rest = problems.slice(1, 9).map((item) => item.message);
      const more = problems.length > 1
        ? ` Also: ${rest.join(" ")}${problems.length > 9 ? ` (+${problems.length - 9} more)` : ""}` : "";
      // A shot that runs past its file: the retry's fix is the agent's own shots with the speed that
      // fills the shot (the cuts stay where they are); the message names the shorter shot too.
      const fixes = problems.filter((item) => item.fix && Array.isArray(sent));
      const retryWith = fixes.length ? { shots: sent.map((shot, index) => { const fix = fixes.find((item) => item.fix.shot === index + 1)?.fix; return fix ? { ...shot, speed: fix.speed } : shot; }) } : null;
      throw boardProblem(first.code, `${first.message}${more}`, first.suggestions, retryWith);
    }
    // Only a real change raises the board's rev: the board as parseDocument keeps it, compared.
    const old = document.board;
    const kept = normalizeBoard({ board: { rev: (old?.rev ?? 0) + 1, ...board } }).board;
    if (old && JSON.stringify({ ...old, rev: kept.rev }) === JSON.stringify(kept)) { work.notes.push(`board r${old.rev}: no change`, ...cutNotes); return; }
    document.board = kept;
    const last = board.shots.at(-1);
    work.notes.push(`board r${document.board.rev}: ${board.shots.length} shot${board.shots.length === 1 ? "" : "s"}, ${sec(board.shots[0].cue)}–${sec(last.cue + last.dur)} s, ${span.music ? `music ${span.music}` : "no music"} · look {mode:"board"} shows it`);
    work.notes.push(...cutNotes, ...typeNotes);
    // A shot's words that are a stand-in ("lyric line 1"): check blocks the final render (placeholder_text); the song's own words fill them.
    const standIns = board.shots.map((shot, index) => ({ n: index + 1, text: shot.text?.text })).filter((shot) => typeof shot.text === "string" && placeholderText(shot.text));
    if (standIns.length) work.notes.push(`board shot${standIns.length === 1 ? "" : "s"} ${standIns.map((shot) => shot.n).join(", ")} say${standIns.length === 1 ? "s" : ""} a stand-in (${standIns.slice(0, 3).map((shot) => `"${shot.text}"`).join(", ")}): for a lyric video the words are the song's own: once the board is built, edit {ops:[{op:"add_captions", scene:"<scene>", song:"<song layer>", replace:"placeholders"}]} puts them on those text layers, in their style and time (no typing by hand)`);
    // What plays on the song's drop and section starts, and whether it was shown before (facts only).
    work.notes.push(...boardCueLines(await Promise.resolve(boardPace?.(document, { cuesOnly: true })).catch(() => null)));
  }

  // The storyboard built in its main scene: one layer per shot in board order, the board's music
  // layer kept where the board placed it. Building again replaces only what it made (board-*);
  // a clip of the board's files that starts at 0 s (the whole source clip, put in to look at it,
  // references/storyboard.md) goes, and the receipt names it.
  async function applyFromBoard(document, work) {
    if (!runOps) throw problem('compose {from:"board"} needs kino\'s agent service.');
    const scene = mainScene(document);
    const board = document.board;
    work.mediaList ??= await listMedia();
    const files = new Map(work.mediaList.map((item) => [item.src ?? `/api/media/${item.id}`, item]));
    const fileOf = (src) => {
      const item = files.get(src);
      if (!item) return null;
      return { width: Number(item.width) || 0, height: Number(item.height) || 0, duration: Number(item.duration) || 0, kind: String(item.mime ?? "").startsWith("image/") ? "image" : "video" };
    };
    const built = boardBuildOps(board, { width: scene.width, height: scene.height, duration: scene.duration }, fileOf, document.cues ?? []);
    if (built.missing.length)
      throw Object.assign(problem(`shot ${built.missing.join(", ")} ${built.missing.length === 1 ? "names a file" : "name files"} kino no longer has: import ${built.missing.length === 1 ? "it" : "them"} again (project import), or change ${built.missing.length === 1 ? "that shot's" : "those shots'"} media (edit board), then send compose {from:"board"} again.`), { noExample: true });
    const used = new Set(board.shots.map((shot) => shot.media).filter((src) => src !== NONE));
    const own = (layer) => String(layer.name ?? layer.id).startsWith(BUILT_PREFIX);
    const source = scene.layers.filter((layer) => !own(layer) && (layer.type === "video" || layer.type === "image") && used.has(layer.src) && !(layer.mediaStart > 0));
    const gone = new Set([...scene.layers.filter(own), ...source].map((layer) => layer.id));
    for (let grew = true; grew;) {
      grew = false;
      for (const layer of scene.layers) if (layer.parentId && gone.has(layer.parentId) && !gone.has(layer.id)) { gone.add(layer.id); grew = true; }
    }
    scene.layers = scene.layers.filter((layer) => !gone.has(layer.id));
    const where = document.scenes.filter((item) => !item.isComponent).length > 1 ? { scene: scene.id } : {};
    let next;
    try { next = await runOps(parseDocument(document), built.ops.map((op) => ({ ...op, ...where }))); }
    catch (error) { throw Object.assign(problem(`compose {from:"board"} could not build the board: ${error.message} Fix that shot (edit board), then send compose {from:"board"} again.`), { noExample: true }); }
    const placed = [];
    const unplaced = [];
    for (const { n, name, op, said, reason, call, layer, cue, dur, before } of built.moves) {
      if (!op) {
        // The reason and the one call that places it; a name that is no move op is a preset, a transition or a recipe.
        const how = call ?? (PRESET_DEFINITIONS[name] ? `edit {ops:[{op:"add_animation",layer:"${layer}",preset:"${name}",start:${cue},duration:${dur}}]}`
          : TRANSITION_NAMES.includes(name) ? (before ? `edit {ops:[{op:"recipe",name:"${name}",out:"${before}",in:"${layer}"}]}` : `give shot ${n} move {none:"cut"} (edit board): a transition joins the shot before it`)
            : `library {topic:"moves", name:"${name}"} for its fields`);
        unplaced.push(`shot ${n} ${name}: ${reason ?? "no move op of that name"}: ${how}`);
        continue;
      }
      // A move compose filled in itself says what it chose and the op that changes it.
      try { next = await runOps(next, [{ ...op, ...where }]); placed.push(said ? `${name} (shot ${n}: ${said}; ${JSON.stringify(op)} changes it)` : `${name} (shot ${n})`); }
      catch (error) { unplaced.push(`shot ${n} ${name}: ${String(error.message).slice(0, 120)} edit {ops:[${JSON.stringify(op)}]}`); }
    }
    // A shot that fades in at its cue starts under the shot before it, so no join shows the bare background.
    const joins = entranceJoinOps(next.scenes.find((item) => item.id === scene.id) ?? scene, board);
    if (joins.length) {
      try {
        next = await runOps(next, joins.map(({ note: _note, ...op }) => ({ ...op, ...where })));
        work.notes.push(...joins.map((join) => join.note));
      } catch (error) { work.notes.push(`join not kept under a fade: ${String(error.message).slice(0, 120)}`); }
    }
    // A shot's lift: lift_dark on its layer, the shots with lift:true in one call (one median), each target its own.
    const lifts = new Map();
    for (const shot of board.shots) {
      if (shot.lift === undefined || shot.media === NONE) continue;
      const layer = next.scenes.find((item) => item.id === scene.id)?.layers.find((entry) => entry.name === `${BUILT_PREFIX}${shot.id}`);
      if (!layer) continue;
      const key = shot.lift === true ? "median" : shot.lift;
      lifts.set(key, [...(lifts.get(key) ?? []), layer.id]);
    }
    for (const [key, layerIds] of lifts) {
      if (!liftShots) { work.notes.push("shot lift not run: lift_dark needs kino's renderer, which this server does not have"); break; }
      try {
        const result = await liftShots(parseDocument(next), { sceneId: scene.id, layerIds, ...(key === "median" ? {} : { target: key }) });
        next = result.document;
        work.notes.push(...result.lines);
      } catch (error) { work.notes.push(`shot lift not run: ${String(error.message).slice(0, 120)}`); }
    }
    const music = board.music !== NONE ? next.scenes.find((item) => item.id === scene.id)?.layers.find((layer) => layer.id === board.music) : null;
    const last = board.shots.at(-1);
    work.notes.push(`compose from board r${board.rev}: ${board.shots.length} shots in board order (${built.footage} footage, ${built.cards} text cards${built.held ? `, ${built.held} word${built.held === 1 ? "" : "s"} held past ${built.held === 1 ? "its" : "their"} shot, drawn above the footage` : ""}), ${sec(board.shots[0].cue)}–${sec(last.cue + last.dur)} s in ${sceneLabel(scene)}; `
      + (music ? `music ${music.name || music.id} kept as the board placed it: song from ${sec(music.mediaOffset ?? 0)} s` : "no music (the board has none)"));
    if (source.length) work.notes.push(`removed the source clip${source.length === 1 ? "" : "s"} ${source.map((layer) => layer.name || layer.id).join(", ")} (the board's shots replace ${source.length === 1 ? "it" : "them"})`);
    if (placed.length) work.notes.push(`moves placed: ${placed.join(", ")}`);
    for (const line of unplaced) work.notes.push(`move not placed: ${line}`);
    return parseDocument(next);
  }

  return { applyBoard, applyFromBoard };
}
