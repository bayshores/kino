// Visual look verb (frame, sheet, zoom, strip, frames, motion, sound, review, compare, changed, variants, try).
import path from "node:path";
import { reactionRowsAt } from "./reactions.mjs";
import { MUSIC_CUE_KINDS } from "../../engine/qualityFields.js";
import { expandComponents } from "../../engine/linkedComponents.js";
import { isStillFormat } from "../../engine/stillFrame.js";
import { fpsLabel, nearestFrame, projectFps, snapTime } from "../../engine/frameRate.js";
import { closest, createResolver } from "./refs.mjs";
import { animationSpan, layerAnimations, refName, sec } from "./describe.mjs";
import { boardLook, BoardLookError } from "./board-look.mjs";
import { boardPaceLines } from "./board-pace.mjs";
import { videoScene } from "./quality.mjs";
import { plateChanges } from "../../engine/quality/techniques.js";
import { sceneReturnsLine } from "../../engine/quality/returns.js";
import { varietyFacts, varietyLine, varietyNarrow } from "../../engine/quality/variety.js";
import { hasMusic, isMusicLayer } from "../../engine/quality/rules/sound.js";
import { measureMixPeaks, sceneSoundClips, soundCurve } from "../export.mjs";
import { probeMedia } from "../media-probe.mjs";
import { PREVIEW_FPS } from "../preview-segments.mjs";
import { joinsText, musicMapText, songJoins } from "../../engine/musicMap.js";
import { makeTempFolder, removeTempFolder } from "../temp-folders.mjs";
import { createMixMeasureStore, mixSoundKey, placedMix, portableMix, soundLayersOf } from "../mix-measure-cache.mjs";
import { heardLines as soundLines, sectionsInVideo, soundMapImage, soundMapText, volumeDips } from "./sound-map.mjs";
import { evenTimes, everyFrame, everyNth, FRAME_RATE, FRAMES_MOST, gridText, leftOutCall, PAGE_WIDTH, PAGES_MOST, reviewColumns, sceneKey, SEAM_EDGE, SEAM_MERGE, SEAM_OFFSETS, SHEET_FRAMES, sheetTimes, STRIP_TILES, TILE_LONG_EDGE, tileSize, TIMES_MOST, timesEdge, timesLabel, timesPlan, timesTile } from "./look.mjs";
import { clipName } from "./tries.mjs";
import { CAMERA_RULES, motionGraphImage, motionTrace, traceText } from "./motion-graph.mjs";
import { kinoTimeline } from "../../engine/quality/kinoTimeline.js";
import { findingsAt, frameSignature, nearDuplicate, rememberReviewed, REVIEW_COMPACT_EDGE, REVIEW_FULL_EDGE, REVIEW_IMAGE_BUDGET, REVIEW_SKIP_UNDER, REVIEW_WAIVER, reviewEvents, reviewKey, reviewSizes, unreviewed } from "./review.mjs";
import { missingDocumentFonts } from "../../engine/fontRecovery.js";
import { shotTiles } from "../../engine/sceneShots.js";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { estimateImageTokens } from "../meter.mjs";
import { variantSet } from "./blocks.mjs";
import { describeMixPeaks } from "../audio-levels.mjs";
import { hearKeptLines, keptLines, languageGuessOf, linesHeardText, sceneMixSamples } from "../lines-heard.mjs";
import { peakTrims } from "../../engine/peakTrim.js";
import { creditsText, publishLine, sourcesOf } from "../publish.mjs";
import { languageSetup } from "../speech/transcribe.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, capCache, FIRST_LINES, LOOK_MAX_EDGE, plural, SHEET_GAP_HINT, SOUND_LINE_LAYERS } from "./service-help.mjs";

export function createServiceLook(ctx) {
  const { agentDirectory, agentState, beatAnalysis, caller, deps, footageActions, look, songShapes, store, transcripts } = ctx;
  // ---- look -------------------------------------------------------------------------------
  async function prepare(document, sceneId, fonts) {
    const scene = expandComponents(document, sceneId, { fonts });
    return { scene, fonts, key: sceneKey(scene, fonts) };
  }

  // The scene's returns line with the likeness of its first and last pictures (two small frames, look's
  // endsLikeness); without it (a frame that will not draw) the line is as it was. With `revision`,
  // a line with its likeness is kept for that revision of the scene (the newest 64), so a check and
  // a look of one revision expand the scene, draw and compare its two frames once.
  const returnsLinesKept = new Map();

  async function returnsLineFor(scene, document, fonts, revision = null) {
    const key = Number.isInteger(revision) ? `${document.id}\n${revision}\n${scene.id}` : null;
    if (key && returnsLinesKept.has(key)) return returnsLinesKept.get(key);
    let likeness = null;
    try { likeness = await look.endsLikeness?.(await prepare(document, scene.id, fonts)) ?? null; } catch { /* the line is as it was */ }
    const line = sceneReturnsLine(scene, { scenes: document.scenes, likeness });
    if (key && likeness !== null) {
      returnsLinesKept.set(key, line);
      capCache(returnsLinesKept, 64);
    }
    return line;
  }

  // The scene's variety line (engine/quality/variety.js), or "" with nothing to say. The style bible's
  // moves and moments are the declared motifs. Files are named from their saved records (at most the few
  // the line names); the scanned shots no layer plays are read only when the edit is narrow (the offer).
  // A receipt (onlyNarrow) prints it only when the edit is narrow, so a small edit's answer stays small.
  async function varietyLineFor(document, scene, { onlyNarrow = false } = {}) {
    const first = varietyFacts(scene);
    if (!first.shots && !first.cards.length) return "";
    // Where each footage file came from, read once from its saved media record (no decoding): a found
    // video's id and title, and where the file starts in it. Files cut from one video are one source.
    const names = new Map(), origins = new Map();
    for (const { src } of first.breadth?.files ?? []) {
      const record = await ctx.mediaRecord(src);
      names.set(src, record?.name ?? String(src).split("/").pop());
      const id = record?.footage?.candidate ?? record?.credit?.id;
      if (id) origins.set(src, { id, title: record.credit?.title ?? null, offset: Number.isFinite(record.footage?.start) ? record.footage.start : record.footage ? null : 0 });
    }
    const originOf = (src) => origins.get(src) ?? null;
    const plain = varietyFacts(scene, { originOf });
    if (onlyNarrow && !varietyNarrow(plain).length) return "";
    const style = (await agentState.read(document.id).catch(() => null))?.brief?.style;
    const facts = varietyFacts(scene, { originOf, declared: [...(style?.moves ?? []), ...(style?.moments ?? [])].map((entry) => entry?.tag).filter(Boolean) });
    const pool = varietyNarrow(facts).length ? (await ctx.cueMediaFor(document).catch(() => null))?.pool ?? [] : [];
    return varietyLine(facts, { nameOf: (src) => names.get(src) ?? String(src).split("/").pop(), pool });
  }

  // When a layer is fully in: the end of its first entrance, or the middle of the scene.
  function settledTime(layer, scene) {
    const entrance = layerAnimations(layer).find(({ animation, depth }) => depth === 0 && animation.kind === "in");
    if (entrance) return Math.min(scene.duration, animationSpan(entrance.animation, entrance.offset)[1] + 0.05);
    return sec(scene.duration / 2);
  }

  async function sheetLook(input, { record, document, codes, fonts, scene }) {
    const stretch = input.from != null || input.to != null;
    if (!input.scene && !stretch && document.scenes.length > 1) {
      const entries = [];
      for (const item of document.scenes.slice(0, SHEET_FRAMES)) {
        const time = sec(item.duration * 0.6);
        entries.push({ sceneId: item.id, prepared: await prepare(document, item.id, fonts), time, label: `${refName(item.id, codes)} · ${time}s` });
      }
      const image = await look.scenesImage(entries);
      image.frames = image.frames.map((frame, index) => ({ ...frame, scene: entries[index].sceneId, label: entries[index].label }));
      ctx.noteLive({ sceneId: null }, entries.map((entry) => ({ sceneId: entry.sceneId, time: entry.time })));
      const text = `sheet: one frame (at 60%) from each of ${plural(entries.length, "scene")}${document.scenes.length > SHEET_FRAMES ? ` (first ${SHEET_FRAMES})` : ""}; look {mode:"sheet", scene} for 12 frames of one`;
      return { image, text, lookKey: "all" };
    }
    // A ten-minute scene's 12 frames are almost a minute apart, so from and to spread them
    // over a stretch of it instead.
    const times = stretch ? sheetStretch(input, scene) : sheetTimes(scene.duration);
    const { from, to } = stretch ? stretchBounds(input, scene) : { from: 0, to: scene.duration };
    ctx.noteLive({ sceneId: scene.id, range: [from, to] }, [{ sceneId: scene.id, range: [from, to] }]);
    const prepared = await prepare(document, scene.id, fonts);
    // When the scene's footage cuts, the tiles follow the shots: at least one a shot, and a
    // long shot as many as 12 even frames would give it (sceneShots.js shotTiles).
    const cuts = await ctx.shotsOf(prepared.scene);
    const { tiles, total, shown } = shotTiles(cuts.shots, stretch ? stretchBounds(input, scene) : {});
    let image, text;
    if (total >= 2) {
      const labels = tiles.map((tile) => `${tile.n} · ${tile.time}s`);
      image = await look.sheetImage(prepared, { times: tiles.map((tile) => tile.time), labels });
      image.frames = image.frames.map((frame, index) => ({ ...frame, label: labels[index] }));
      const groups = [];
      for (const tile of tiles) {
        if (groups.at(-1)?.n === tile.n) groups.at(-1).times.push(tile.time);
        else groups.push({ n: tile.n, start: tile.start, end: tile.end, times: [tile.time] });
      }
      const spans = groups.map((group) => `${group.n} (${sec(group.start)}–${sec(group.end)}s) at ${group.times.join(" ")}s`).join(" · ");
      const rest = total > shown ? `; look {mode:"sheet", from:${sec(groups.at(-1).end)}${input.to != null ? `, to:${input.to}` : ""}} for the rest` : "";
      text = `sheet ${refName(scene.id, codes)}: ${total} shots${total > shown ? ` (the first ${shown} here)` : ""} in ${tiles.length} tiles labeled shot · time: ${spans}${rest}`;
    } else {
      image = await look.sheetImage(prepared, { times });
      const apart = sec(times.length > 1 ? times[1] - times[0] : 0);
      text = `sheet ${refName(scene.id, codes)}: ${times.map((time, index) => `${index + 1}=${time}s`).join(" ")}${!stretch && apart > SHEET_GAP_HINT ? ` (${apart}s apart; look {mode:"sheet", from, to} spreads 12 over a stretch)` : ""}`;
    }
    for (const line of cuts.unknownLines) text += `\n${line}`;
    text += `\n${await returnsLineFor(scene, document, fonts, record.revision)}`; // the saved scene: instances stay instances
    const madeText = ctx.madeBesideOf(await ctx.findingsFor(document, { fonts, codes, sceneId: scene.id, pixels: false }).catch(() => null));
    if (madeText) text += `\n${madeText}`;
    return { image, text, lookKey: scene.id };
  }

  async function zoomLook(input, { document, codes, resolver, fonts }) {
    if (!input.layer) throw new AgentError("bad_input", "zoom needs layer (a name or code).");
    const layerId = resolver.resolve(String(input.layer), "layer");
    const layerScene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId));
    const prepared = await prepare(document, layerScene.id, fonts);
    const layer = prepared.scene.layers.find((item) => item.id === layerId) ?? layerScene.layers.find((item) => item.id === layerId);
    const time = clampTime(input.t ?? settledTime(layer, layerScene), layerScene);
    const grid = input.grid === true || input.grid === "true";
    const image = await look.zoomImage(prepared, { layer, time, grid });
    ctx.noteLive({ sceneId: layerScene.id, layerIds: [layerId], time }, [{ sceneId: layerScene.id, layerIds: [layerId] }]);
    // A layer partly off screen (or larger than the scene) is cropped to its part on screen.
    const parent = layer.parentId ? ` inside ${refName(layer.parentId, codes)}` : "";
    const part = image.clipped ? ` (its part on screen; the layer is ${image.layerSize.width}×${image.layerSize.height}${parent})` : "";
    let text = `zoom ${refName(layerId, codes)} @${time}s crop ${image.crop.x},${image.crop.y} ${image.crop.width}×${image.crop.height}${part} at ${image.crop.scale}×`;
    if (grid) text += `\n${image.grid ? gridText(image.grid) : "grid: this layer has no box of its own to divide (a group or an empty layer), so none is drawn."}`;
    else if (layer.type === "path") text += "\nTo fix points by name: look {mode:\"zoom\", layer, grid:true} labels its box.";
    return { image, text, lookKey: layerScene.id };
  }

  async function boardLookMode(input, { document, state }) {
    ctx.noteLive({ sceneId: null });
    // Page 1 adds the pace lines (board-pace.mjs): saved files only, so a failure leaves them out.
    // and the face-and-place line of the scanned footage (footage-finder/actions.mjs faceAndPlaceLine).
    const picture = (input.page ?? 1) === 1 && footageActions ? await footageActions.pictureLine((await agentState.read(document.id)).footage ?? null).catch(() => "") : "";
    const paced = (input.page ?? 1) === 1 ? await ctx.boardPaceFor(document).catch(() => null) : null;
    // The Move Bank's picks for the board's song cues follow the cue lines (engine/moveBank.js).
    const human = paced?.shows ? ctx.bankCueLines(paced.shows, { used: await ctx.editUses(document) }) : [];
    // And where the top 3 heroes are in the edit (kept moments only).
    const heroes = (input.page ?? 1) === 1 ? await ctx.heroesLines(document, state, { places: true }).catch(() => []) : [];
    const pace = (input.page ?? 1) === 1 ? [...boardPaceLines(paced), ...human, ...(picture ? [`footage: ${picture}`] : []), ...heroes] : [];
    try { return await boardLook(input, { document, look, fontsFor: ctx.fontsFor, mediaRecord: ctx.mediaRecord, soundFiles: await ctx.soundFilesFor(document), soundSearch: ctx.soundSearchOn(), pace }); }
    catch (error) {
      if (error instanceof BoardLookError) throw new AgentError(error.code, error.message);
      throw error;
    }
  }

  async function changedLook(input, { record, projectId, document, codes, fonts, scene, state }) {
    // After a sheet of every scene, changed (with no scene) compares every scene again.
    const looks = state.looks ?? {};
    const all = !input.scene && document.scenes.length > 1 && state.lastLook === "all" && looks.all?.frames?.length;
    let previous = all ? looks.all : looks[scene.id];
    if (!previous?.frames?.length && looks.all?.frames?.some((entry) => entry.scene === scene.id))
      previous = { ...looks.all, frames: looks.all.frames.filter((entry) => entry.scene === scene.id) };
    if (!previous?.frames?.length) throw new AgentError("no_previous_look", `No earlier look at ${refName(scene.id, codes)} to compare with. Use look sheet first.`);
    const preparedScenes = new Map();
    const preparedFor = async (entry) => {
      const id = entry.scene ?? scene.id;
      if (!document.scenes.some((item) => item.id === id)) return null;
      if (!preparedScenes.has(id)) preparedScenes.set(id, await prepare(document, id, fonts));
      return preparedScenes.get(id);
    };
    // The version the last look drew, so changed also finds the spans it did not draw.
    const lastRecord = Number.isSafeInteger(previous.rev) && previous.rev !== record.revision ? await store.getProjectRevision(projectId, previous.rev).catch(() => null) : null;
    const lastFonts = lastRecord ? await ctx.fontsFor(lastRecord) : null;
    const beforeFor = lastRecord && (async (entry) => {
      const id = entry.scene ?? scene.id;
      const was = lastRecord.scenes.find((item) => item.id === id);
      const now = document.scenes.find((item) => item.id === id);
      return was && now && JSON.stringify(was) !== JSON.stringify(now) ? prepare(lastRecord, id, lastFonts) : null;
    });
    const image = await look.changedImage(preparedFor, previous, { before: beforeFor || undefined, sceneName: all ? (entry) => refName(entry.scene, codes) : undefined });
    const compared = all ? document.scenes : [scene];
    ctx.noteLive({ sceneId: all ? null : scene.id, ...(all ? {} : { range: [0, scene.duration] }) }, compared.map((item) => ({ sceneId: item.id, range: [0, item.duration] })));
    const where = all ? "the scenes" : refName(scene.id, codes);
    let text = image.png ? `changed since your last look at ${where}: ${image.labels.join(", ")}` : `nothing visible changed in ${where} since your last look (${plural(previous.frames.length, "frame")} compared)`;
    if (image.spans) {
      text += `\n${plural(image.spans.length, "changed span")} (scanned the whole scene against rev ${previous.rev})`;
      if (image.left.length) {
        const first = image.left[0];
        const sceneField = all && first.scene ? `, scene:"${refName(first.scene, codes)}"` : "";
        const { call, count } = leftOutCall(image.left, sceneField);
        text += `; ${plural(image.left.length, "span")} left out (the frame limit): ${call} shows ${count === image.left.length ? "them" : `${count} of them`}`;
      }
    }
    return { image, text, lookKey: all ? "all" : scene.id };
  }

  async function variantsLook({ document, codes, fonts, scene }) {
    // One row per variant (the original first), five moments across each.
    const latest = document.scenes.filter((item) => item.variant).at(-1);
    const found = variantSet(document, scene) ?? (latest ? variantSet(document, latest) : null);
    if (!found) throw new AgentError("not_found", `${refName(scene.id, codes)} has no variants. edit [{op:"variants", scene}] makes some.`);
    const entries = [];
    // Deck variants compare openings: the first 8 s of each.
    const opening = found.members.some((member) => member.variant.vary === "deck");
    for (const member of found.members) {
      const prepared = await prepare(document, member.id, fonts);
      const span = opening ? Math.min(member.duration, 8) : member.duration;
      for (const share of [0.1, 0.3, 0.5, 0.7, 0.92]) {
        const time = sec(span * share);
        entries.push({ sceneId: member.id, prepared, time, label: `${member.variant.label}${member.variant.picked ? " ✓" : ""} · ${time}s` });
      }
    }
    const image = await look.scenesImage(entries, { columns: 5 });
    image.frames = image.frames.map((frame, index) => ({ ...frame, scene: entries[index].sceneId, label: entries[index].label }));
    ctx.noteLive({ sceneId: scene.id });
    const members = found.members.map((member) => ({ scene: refName(member.id, codes), id: member.id, label: member.variant.label, ...(member.variant.picked ? { picked: true } : {}) }));
    const text = `variants ${found.set}: one row each, at 10/30/50/70/92%${opening ? " of the first 8 s" : ""}: ${members.map((member, index) => `${index + 1}. ${member.scene} ${member.label}${member.picked ? " (picked)" : ""}`).join("; ")}. pick_variant {scene} marks the one to keep.`;
    return { image, text, lookKey: "all", extra: { set: found.set, members } };
  }

  // look {mode:"try", option?, round?, t?, from?, to?, times?, every?, width?}: inspect rendered
  // clips from a notes {action:"try"} round (one option's sheet/frame/frames, or all ready options
  // in rows when option is omitted).
  async function tryLook(input, { projectId, scene, state }) {
    const rounds = (state.tries ?? []).filter((entry) => entry.kind !== "question");
    if (!rounds.length) throw new AgentError("not_found", 'No try round in this project yet. Start one with notes {action:"try", ...}.');

    let wantedRound = input.round ?? input.id ?? null;
    let wantedOption = input.option ?? (input.ref != null && String(input.ref).trim() !== "" ? input.ref : null);
    if (typeof wantedOption === "string") {
      const pair = /^(T\d+)-([A-D])$/i.exec(wantedOption.trim());
      if (pair) {
        wantedRound ??= pair[1];
        wantedOption = pair[2];
      } else if (!wantedRound && /^T\d+$/i.test(wantedOption.trim())) {
        wantedRound = wantedOption.trim();
        wantedOption = null;
      }
    }

    const round = wantedRound
      ? (state.tries ?? []).find((entry) => entry.id.toUpperCase() === String(wantedRound).trim().toUpperCase())
      : rounds.at(-1);
    if (!round) throw new AgentError("not_found", `No try round "${wantedRound}". Rounds: ${rounds.map((entry) => entry.id).join(", ")}.`);
    if (round.kind === "question") throw new AgentError("bad_input", `${round.id} is a question round, not a try round of clips.`);

    const clipOf = async (option) => {
      if (option.error) throw new AgentError("failed", `try ${round.id} option ${option.letter} (${option.name}) failed: ${option.error}`);
      if (!option.ready) throw new AgentError("not_ready", `try ${round.id} option ${option.letter} (${option.name}) is still rendering; look again once it is ready.`);
      const clipPath = ctx.tries?.file(projectId, clipName(round.id, option.letter));
      if (!clipPath) throw new AgentError("not_found", `No clip path for ${round.id} option ${option.letter}.`);
      let probed;
      try { probed = await probeMedia(clipPath); }
      catch { throw new AgentError("not_found", `The clip file for ${round.id} option ${option.letter} is no longer on disk.`); }
      const duration = Math.max(0.01, probed.duration || (round.to - round.from));
      const size = { width: probed.width || scene.width, height: probed.height || scene.height };
      return { clipPath, duration, size };
    };

    const sceneSpan = round.from > 0 ? `, scene ${round.from}-${round.to} s` : "";
    ctx.noteLive({ sceneId: round.sceneId ?? scene.id });

    if (wantedOption == null || String(wantedOption).trim() === "") {
      const ready = round.options.filter((option) => option.ready && !option.error);
      if (!ready.length) {
        if (round.status === "rendering") throw new AgentError("not_ready", `try ${round.id} is still rendering; no option clip is ready yet.`);
        throw new AgentError("failed", `try ${round.id} has no rendered option clips (${round.error ?? "failed"}).`);
      }
      const columns = 4;
      const shares = [0.1, 0.35, 0.65, 0.9];
      const loaded = [];
      for (const option of ready) loaded.push({ option, ...(await clipOf(option)) });
      const tile = tileSize(loaded[0].size, Math.round(Math.min(480, Math.max(96, input.width ?? TILE_LONG_EDGE))));
      const tiles = [];
      for (const item of loaded) {
        const times = shares.map((share) => sec(Math.min(Math.max(0, item.duration - 1 / PREVIEW_FPS), item.duration * share)));
        const drawn = await look.clipFrames(item.clipPath, times, { width: tile.width, height: tile.height, fps: PREVIEW_FPS });
        times.forEach((time, index) => tiles.push({ png: drawn[index].png, label: `${item.option.letter} · ${time}s` }));
      }
      const image = await look.tilesImage(tiles, { tile, columns });
      const summary = round.options.map((option) => {
        const tag = option.treatment ? `treatment ${option.treatment}, ` : "";
        const status = option.error ? ` [failed: ${option.error}]` : !option.ready ? " [rendering]" : "";
        return `${option.letter} (${tag}${option.name})${status}`;
      }).join("; ");
      const text = `try ${round.id} (${round.sketch ? "sketches" : "options"}, ${sec(round.to - round.from)} s${sceneSpan}): one row per ready option at 10/35/65/90%: ${summary}. look {mode:"try", option:"${ready[0].letter}"} shows 12 frames of one (or t, from/to, times, every).`;
      return { image, text, extra: { round: round.id, options: round.options.map((option) => ({ letter: option.letter, name: option.name, ready: Boolean(option.ready), ...(option.treatment ? { treatment: option.treatment } : {}), ...(option.error ? { error: option.error } : {}) })) } };
    }

    const needle = String(wantedOption).trim();
    const upper = needle.toUpperCase();
    const lower = needle.toLowerCase();
    const option = round.options.find((entry) => entry.letter === upper)
      ?? round.options.find((entry) => entry.treatment && entry.treatment.toUpperCase() === upper)
      ?? round.options.find((entry) => entry.name.toLowerCase() === lower);
    if (!option) {
      throw new AgentError("not_found", `try ${round.id} has no option "${needle}". Options: ${round.options.map((entry) => `${entry.letter} (${entry.name})`).join(", ")}.`);
    }

    const { clipPath, duration, size } = await clipOf(option);
    const clipScene = { ...size, duration };
    const optionTitle = `${round.id} ${option.letter} (${option.treatment ? `treatment ${option.treatment}, ` : ""}${option.name}; ${sec(duration)} s${sceneSpan}, ${size.width}×${size.height})`;
    const roundField = round !== rounds.at(-1) ? { round: round.id } : {};
    const clampClipTime = (value) => {
      const time = Number(value);
      if (!Number.isFinite(time) || time < 0) throw new AgentError("bad_input", "t is clip seconds from the start of the sketch (0 or more).");
      return sec(Math.min(time, duration));
    };

    if (Array.isArray(input.times) || typeof input.every === "number") {
      let times, more = null, every = null, end = null;
      if (Array.isArray(input.times)) {
        const bad = input.times.find((time) => typeof time !== "number" || !Number.isFinite(time) || time < 0);
        if (bad !== undefined) throw new AgentError("bad_input", "times is a list of clip seconds (0 or more), such as [0.5, 1.5, 3].");
        times = input.times.map(clampClipTime);
        if (times.length > TIMES_MOST) { more = times.slice(TIMES_MOST); times = times.slice(0, TIMES_MOST); }
      } else {
        every = Math.round(input.every);
        if (!(every >= 1)) throw new AgentError("bad_input", "every is a whole number of frames, 1 or more: every:2 draws every 2nd frame.");
        const bounds = stretchBounds({ from: input.from ?? input.t ?? 0, to: input.to }, clipScene);
        end = bounds.to;
        const picked = everyNth(bounds.from, bounds.to, every, TIMES_MOST, PREVIEW_FPS);
        times = picked.times;
        more = picked.rest;
      }
      const longEdge = input.width != null ? Math.round(Math.min(480, Math.max(96, input.width))) : timesEdge(times.length, clipScene);
      const { tile, scale } = timesTile(clipScene, null, { longEdge });
      const plan = timesPlan(times.length, tile);
      const chosen = times.slice(0, plan.shown);
      const drawn = await look.clipFrames(clipPath, chosen, { width: tile.width, height: tile.height, fps: PREVIEW_FPS });
      const labelMost = timesLabel(scale, false);
      const tiles = chosen.map((time, index) => ({ png: drawn[index].png, label: `${time.toFixed(2)}s f${Math.round(time * PREVIEW_FPS)}` }));
      const pages = [];
      for (let first = 0; first < tiles.length; first += plan.perPage) {
        const chunk = tiles.slice(first, first + plan.perPage);
        pages.push(await look.tilesImage(chunk, { tile, columns: Math.min(plan.columns, chunk.length), labelMost }));
      }
      const shown = chosen.map(sec);
      const left = times.slice(plan.shown);
      const widthField = input.width != null ? { width: input.width } : {};
      let nextCall = null;
      if (left.length || (more != null && (!Array.isArray(more) || more.length))) {
        nextCall = every != null
          ? { tool: "look", input: { mode: "try", ...roundField, option: option.letter, from: sec(left.length ? left[0] : more), to: sec(end), every, ...widthField } }
          : { tool: "look", input: { mode: "try", ...roundField, option: option.letter, times: [...left, ...(more ?? [])], ...widthField } };
      }
      const asked = every != null ? `every ${every === 1 ? "" : `${every}th `}frame` : `${times.length === 1 ? "1 chosen time" : `${times.length} chosen times`}`;
      const text = `try ${optionTitle}: ${shown.length === times.length ? asked : `${shown.length} of ${asked}`} in ${pages.length === 1 ? "1 page" : `${pages.length} pages`}, tiles ${tile.width}×${tile.height}, ${plan.columns} a row, labeled clip time and frame at ${PREVIEW_FPS} fps: ${shown.join(" ")}${nextCall ? `\nnot drawn: ${every != null ? `the frames from ${sec(left.length ? left[0] : more)}s on` : plural(left.length + (more?.length ?? 0), "time")}; next draws the rest` : ""}`;
      return { image: { pages }, text, nextCall, extra: { round: round.id, option: option.letter, times: shown, pages: pages.length } };
    }

    if (input.t != null && input.from == null && input.to == null) {
      const time = clampClipTime(input.t);
      const widest = Math.floor(LOOK_MAX_EDGE * Math.min(1, size.width / size.height));
      const asked = Math.round(Math.max(64, input.width ?? Math.min(480, size.width)));
      const width = Math.min(widest, asked);
      const height = Math.max(2, Math.round((size.height * width) / size.width));
      const [drawn] = await look.clipFrames(clipPath, [time], { width, height, fps: PREVIEW_FPS });
      const text = `try ${optionTitle} @${time}s ${width}px`;
      return { image: { png: drawn.png }, text, extra: { round: round.id, option: option.letter, t: time } };
    }

    const stretch = input.from != null || input.to != null;
    const times = stretch ? sheetStretch(input, clipScene) : sheetTimes(duration, SHEET_FRAMES);
    const tile = tileSize(clipScene, Math.round(Math.min(480, Math.max(96, input.width ?? TILE_LONG_EDGE))));
    const drawn = await look.clipFrames(clipPath, times, { width: tile.width, height: tile.height, fps: PREVIEW_FPS });
    const tiles = times.map((time, index) => ({ png: drawn[index].png, label: `${index + 1} · ${time}s` }));
    const image = await look.tilesImage(tiles, { tile });
    const text = `try ${optionTitle}: ${times.map((time, index) => `${index + 1}=${time}s`).join(" ")} (clip seconds; t, from/to, times or every:1 for closer frames)`;
    return { image, text, extra: { round: round.id, option: option.letter, times } };
  }

  async function lookAt(input) {
    // "time" or "at" in place of t: before, the frame was drawn at the scene's middle and the
    // answer only said "@10s", easy to miss. Now the time is read, and the answer says so.
    const misnamed = input.t == null ? ["time", "at"].find((key) => typeof input[key] === "number") : undefined;
    if (misnamed) input = { ...input, t: input[misnamed] };
    // times as text ("1, 1.5, 2", as `kino look times=1,1.5,2` sends it): a list of seconds.
    if (typeof input.times === "string" && /^[\d.,\s]+$/.test(input.times)) input = { ...input, times: input.times.split(/[\s,]+/).filter(Boolean).map(Number) };
    // frame with one time in times: that time.
    if ((input.mode ?? "sheet") === "frame" && input.t == null && Array.isArray(input.times) && input.times.length === 1) input = { ...input, t: input.times[0] };
    const record = await ctx.projectFor(input);
    ctx.noteDrawn(record);
    const projectId = record.document.id;
    const document = record.document;
    const codes = await ctx.syncCodes(projectId, document);
    const resolver = createResolver(document, codes);
    const state = await agentState.read(projectId);
    const mode = input.mode ?? "sheet";
    const fonts = await ctx.fontsFor(document);
    const scene = ctx.sceneFor(document, codes, input.scene, state.focus);
    let image, text, lookKey = scene.id, extra = null, nextCall = null;
    look?.takeWarnings?.(); // only this look's script failures are told below

    if (mode === "review") return reviewLook(input, { record, codes, fonts, scene, state });
    if (mode === "versus") return ctx.versusLook(input, { record, codes, fonts, state });
    if (mode === "viewer") return ctx.viewerLook({ record, codes, fonts, scene, state, beats: input.beats });
    if (mode === "critique") return ctx.critiqueLook(input, { record, codes, fonts, scene, state });
    // The project's frame rate: frame snaps t to its nearest frame, frames and strip every step
    // by it. A project without one keeps today's 30 grid and frame draws t as asked.
    const rate = projectFps(document), ownRate = document.fps != null;
    if (timesWanted(mode, input)) {
      ({ image, text, nextCall, extra } = await timesLook(input, { mode, document, codes, resolver, fonts, scene }));
      lookKey = image.sceneId;
    } else if (mode === "frame") {
      const askedTime = clampTime(input.t ?? sec(scene.duration / 2), scene);
      // On a 23.976 project t:1.5 is frame 36 (1.5015 s), the frame the video shows there.
      const time = ownRate ? Math.min(snapTime(askedTime, rate), scene.duration) : askedTime;
      // The longest edge is at most LOOK_MAX_EDGE (1280 px wide for 16:9, 720 px for 9:16).
      const widest = Math.floor(LOOK_MAX_EDGE * Math.min(1, scene.width / scene.height));
      const asked = Math.round(Math.max(64, input.width ?? Math.min(480, scene.width)));
      const width = Math.min(widest, asked);
      image = await look.frameImage(await prepare(document, scene.id, fonts), { time, width });
      ctx.noteLive({ sceneId: scene.id, time }, [{ sceneId: scene.id, time }]);
      const frameNote = ownRate ? ` (frame ${nearestFrame(time, rate)} of ${fpsLabel(rate)} fps)` : "";
      text = `frame ${refName(scene.id, codes)} @${ownRate ? Math.round(time * 10000) / 10000 : time}s${frameNote} ${width}px${asked > width ? ` (at most ${LOOK_MAX_EDGE} px on the long edge; zoom {layer} shows detail)` : ""}`;
    } else if (mode === "sheet") {
      ({ image, text, lookKey } = await sheetLook(input, { record, document, codes, fonts, scene }));
    } else if (mode === "zoom") {
      ({ image, text, lookKey } = await zoomLook(input, { document, codes, resolver, fonts }));
    } else if (mode === "source") {
      ({ image, text, extra, nextCall = null } = await ctx.sourceLook(input, { document, codes, resolver, fonts, state }));
      // A clip by file name, or every clip (no layer), is on no layer.
      let layerId = null;
      if (input.layer) try { layerId = resolver.resolve(String(input.layer), "layer"); } catch { /* a file name */ }
      const layerScene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId));
      const layerIds = layerId ? [layerId] : [];
      ctx.noteLive({ sceneId: layerScene?.id ?? null, layerIds, time: Number.isFinite(input.t) ? input.t : null }, [{ sceneId: layerScene?.id, layerIds }]);
    } else if (mode === "reference") {
      ({ image = {}, text, extra, nextCall = null } = await ctx.referenceLook(input, projectId));
    } else if (mode === "heroes") {
      ctx.noteLive({ sceneId: null });
      ({ image, text, extra, nextCall = null } = await ctx.heroesLook(input, { document, fonts, state }));
    } else if (mode === "board") {
      ({ image, text, extra, nextCall } = await boardLookMode(input, { document, state }));
    } else if (mode === "strip") {
      if (!input.anim) throw new AgentError("bad_input", "strip needs anim (an animation name, code, or layer.kind such as cta.in).");
      const animationId = resolver.resolve(String(input.anim), "animation");
      const entry = resolver.objects.animations.find((item) => item.id === animationId);
      const [start, end] = animationSpan(entry.animation, entry.offset);
      // every:true: each output frame of the animation (at most FRAMES_MOST), not 6 spread out.
      const every = input.every === true ? everyFrame(start, Math.min(end, entry.scene.duration), undefined, rate) : null;
      const times = every ? every.times : evenTimes(start, Math.min(end, entry.scene.duration), STRIP_TILES);
      image = await look.sheetImage(await prepare(document, entry.scene.id, fonts), { times, ...(every ? { columns: 6, labels: times.map((time) => `${time.toFixed(2)}s`) } : {}) });
      lookKey = entry.scene.id;
      const span = [start, Math.min(end, entry.scene.duration)];
      ctx.noteLive({ sceneId: entry.scene.id, layerIds: entry.layer ? [entry.layer.id] : [], range: span }, [{ sceneId: entry.scene.id, layerIds: entry.layer ? [entry.layer.id] : [], range: span }]);
      text = every ? `strip ${refName(animationId, codes)} ${start}–${end}s: every frame at ${fpsLabel(rate)} fps, ${times.length} tiles labeled with their time${every.rest != null ? `; look {mode:"frames", from:${every.rest}, to:${sec(end)}} for the rest` : ""}`
        : `strip ${refName(animationId, codes)} ${start}–${end}s: ${times.map((time, index) => `${index + 1}=${time}s`).join(" ")}`;
    } else if (mode === "frames") {
      // Every output frame (at the project's rate, 30 without one) of a stretch, 6 to a row, at most FRAMES_MOST.
      const from = input.from ?? input.t;
      if (from == null) throw new AgentError("bad_input", `frames needs from (seconds; to defaults to ${sec((FRAMES_MOST - 1) / rate)} s later), or times:[1, 1.5, 2] (up to ${TIMES_MOST} chosen times).`);
      const { from: start, to: end } = stretchBounds({ from, to: input.to ?? from + (FRAMES_MOST - 1) / rate }, scene);
      const { times, rest } = everyFrame(start, end, undefined, rate);
      const longEdge = Math.round(Math.min(480, Math.max(96, input.width ?? 240)));
      // With its own rate each tile names its frame too ("f36 1.50s"), the number a reference frame has.
      const labels = times.map((time) => `${ownRate ? `f${nearestFrame(time, rate)} ` : ""}${time.toFixed(2)}s`);
      image = await look.sheetImage(await prepare(document, scene.id, fonts), { times, longEdge, columns: 6, labels });
      ctx.noteLive({ sceneId: scene.id, range: [start, end] }, [{ sceneId: scene.id, range: [start, end] }]);
      text = `frames ${refName(scene.id, codes)} ${sec(times[0])}–${sec(times.at(-1))}s: ${times.length} frames at ${fpsLabel(rate)} fps${ownRate ? ` (f${nearestFrame(times[0], rate)}–f${nearestFrame(times.at(-1), rate)})` : ""}, 6 a row (${sec(6 / rate)} s), labeled with their time${rest != null ? `; at most ${FRAMES_MOST} a call: look {mode:"frames", from:${rest}, to:${sec(end)}} for the rest` : ""}`;
    } else if (mode === "motion" && input.ref === "lines") {
      // "lines heard" (lines-heard.mjs): each kept line listened to in the scene's mix.
      text = await linesHeardLook({ document, codes, scene });
      image = {};
      ctx.noteLive({ sceneId: scene.id });
    } else if (mode === "sound" || (mode === "motion" && input.ref === "sound")) {
      // The MCP tool list is at its token budget, so the sound map is look {mode:"motion", ref:"sound"} there.
      ({ image, text } = await soundLook({ record, codes, scene, state }));
      ctx.noteLive({ sceneId: scene.id });
    } else if (mode === "motion") {
      ({ image, text } = await motionLook(input, { document, codes, fonts, scene }));
      ctx.noteLive({ sceneId: scene.id });
    } else if (mode === "compare") {
      if (!Number.isSafeInteger(input.rev)) throw new AgentError("bad_input", "compare needs rev, the earlier revision to compare with.");
      const old = await store.getProjectRevision(projectId, input.rev);
      if (!old) throw new AgentError("not_found", `rev ${input.rev} is no longer kept (the last 50 versions are). history lists what is.`);
      const oldScene = old.scenes.find((item) => item.id === scene.id);
      if (!oldScene) throw new AgentError("not_found", `${refName(scene.id, codes)} did not exist at rev ${input.rev}.`);
      const oldFonts = await ctx.fontsFor(old);
      const times = sheetTimes(scene.duration);
      image = await look.compareImage(await prepare(old, scene.id, oldFonts), await prepare(document, scene.id, fonts), { times, beforeLabel: `rev ${input.rev}`, afterLabel: `rev ${record.revision}` });
      // The right side is the current revision: it covers the whole scene.
      ctx.noteLive({ sceneId: scene.id, range: [0, scene.duration] }, [{ sceneId: scene.id, range: [0, scene.duration] }]);
      text = image.png ? `compare ${refName(scene.id, codes)} rev ${input.rev} (left) vs rev ${record.revision} (right) at ${image.differing.join("s, ")}s` : `compare: no visible difference between rev ${input.rev} and rev ${record.revision} at ${times.length} times`;
    } else if (mode === "changed") {
      ({ image, text, lookKey } = await changedLook(input, { record, projectId, document, codes, fonts, scene, state }));
    } else if (mode === "variants") {
      ({ image, text, lookKey, extra } = await variantsLook({ document, codes, fonts, scene }));
    } else if (mode === "try") {
      ({ image, text, extra, nextCall = null } = await tryLook(input, { projectId, scene, state }));
    } else throw new AgentError("bad_input", `Unknown look mode "${mode}".`, { didYouMean: closest(mode, ["frame", "frames", "motion", "sound", "sheet", "zoom", "strip", "compare", "changed", "variants", "try", "source", "board", "reference", "review", "versus", "viewer", "critique"]) });

    const images = [];
    // A times look can be several pages (image.pages); every other look is one image.
    for (const page of image.pages ?? (image.png ? [image] : [])) {
      const file = await look.save(projectId, mode, page.png);
      images.push({ path: file, mime: "image/png", data: input.inline === false ? undefined : page.png.toString("base64") });
      text += `\nimage ${file}`;
    }
    if (misnamed) text += `\n(${misnamed} read as t: look takes t, in seconds)`;
    // A script layer that failed is left out of the frames; the agent hears why (and where).
    for (const sentence of look?.takeWarnings?.() ?? []) text += `\n${sentence}; the frame shows the layer empty`;
    const frames = image.frames;
    // compare, try, source and board are looks beside the scene's own frames: changed never compares them.
    const remember = mode !== "compare" && mode !== "try" && mode !== "source" && mode !== "board" && mode !== "reference" && mode !== "motion" && mode !== "sound";
    return ctx.done(projectId, { text, images, ...(nextCall ? { nextCall } : {}), data: { rev: record.revision, mode, ...(images[0] ? { path: images[0].path } : {}), ...(extra ?? {}) } }, { change(draft) {
      draft.looks ??= {};
      if (remember) draft.lastLook = lookKey;
      if (frames?.length && remember) draft.looks[lookKey] = { mode, frames, rev: record.revision };
    } });
  }

  // ---- look review and the review gate (review.mjs) -----------------------------------------
  // A scene's review events ({time, names, key}), from `from` to `to` when given. The key holds
  // what is on screen at the event's time, so an edit elsewhere leaves it alone.
  async function sceneReview(document, sceneId, fonts, codes, range = {}) {
    const prepared = await prepare(document, sceneId, fonts);
    const cuts = await ctx.shotsOf(prepared.scene);
    const missing = missingDocumentFonts({ scenes: [prepared.scene] }, fonts).map((entry) => `${entry.fontFamily}/${entry.fontWeight}/${entry.fontStyle}`).join(",");
    const events = reviewEvents(prepared.scene, { shots: cuts.shots, name: (id) => refName(id, codes), ...range })
      .map((event) => ({ ...event, key: reviewKey(event.time, frameSignature(prepared.scene, event.time, { fonts, missing })) }));
    return { prepared, events };
  }

  // The times the top full-frame plate changes in one frame (the motion trace's cuts), for look
  // review's seams. The model at 30 fps is kept for the last revision asked.
  let plateCutsCache = null;

  async function reviewPlateCuts(document, sceneId, fonts, revision) {
    const key = `${document.id}:${sceneId}:${revision}`;
    if (plateCutsCache?.key !== key) {
      const model = kinoTimeline(document, sceneId, { fonts, fps: projectFps(document) });
      plateCutsCache = { key, times: motionTrace(model).cuts.map((cut) => cut.time) };
    }
    return plateCutsCache.times;
  }

  // The words for one event: "8.45s cut to shot 3; hook in" (at most 3 names).
  const eventWords = (event) => `${event.time}s ${event.names.slice(0, 3).join("; ")}${event.names.length > 3 ? ` +${event.names.length - 3}` : ""}`;

  // look {mode:"motion", scene?, from?, to?}: how the scene moves, from the quality model at 30
  // samples a second (no rendering): a graph PNG and a text trace, one line a 0.5 s step
  // (backend/agent/motion-graph.mjs), with cuts, beats, cues and check findings marked.
  async function motionLook(input, { document, codes, fonts, scene }) {
    const { from, to } = stretchBounds(input, scene);
    const model = kinoTimeline(document, scene.id, { fonts, fps: projectFps(document) });
    const name = (item) => refName(item.id, codes);
    const trace = motionTrace(model, { from, to, name });
    const { findings } = await ctx.findingsFor(document, { fonts, codes, sceneId: scene.id, pixels: false });
    // The camera rules' findings are the trace's verdicts (noted in full, their span shaded on the
    // graph); the other findings are marked by code.
    const shown = findings.filter((finding) => finding.at != null && !finding.waived && finding.severity !== "info");
    const camera = shown.filter((finding) => CAMERA_RULES.has(finding.rule) && (finding.until ?? finding.at) >= from && finding.at <= to);
    const marks = [];
    for (const finding of shown) marks.push({ time: finding.at, kind: "finding", words: `${finding.severity === "error" ? "E" : "W"} ${finding.rule}` });
    // Cues (markers, beats from detect_beats); without beat cues, the document's rhythm.
    const cues = (document.cues ?? []).filter((cue) => Number.isFinite(cue.time));
    for (const cue of cues) marks.push({ time: cue.time, kind: MUSIC_CUE_KINDS.includes(cue.kind) ? "beat" : "cue", words: `cue ${cue.name}` });
    const bpm = Number(document.rhythm?.bpm);
    if (!cues.some((cue) => cue.kind === "beat") && bpm > 0) for (let time = Number(document.rhythm.offset) || 0; time <= to; time += 60 / bpm) if (time >= from) marks.push({ time, kind: "beat" });
    // A finding or cue is noted once in the text (the graph marks every one).
    const textMarks = [];
    for (const mark of marks.filter((entry) => entry.kind !== "beat" && !CAMERA_RULES.has(entry.words.slice(2)))) if (!textMarks.some((entry) => entry.words === mark.words && Math.abs(entry.time - mark.time) < 0.5)) textMarks.push(mark);
    const { text: lines, more } = traceText(trace, { marks: textMarks, findings: camera });
    const png = motionGraphImage(trace, { marks, findings: camera });
    const head = `motion ${refName(scene.id, codes)} ${sec(from)}–${sec(to)}s from the model (no render). Each 0.5 s: cover (1 = full-frame pictures cover the frame), plate (the top full-frame picture: scale rate, speed in frame widths/s), the biggest other mover, an edge sliver (0.1 s or more), notes: camera findings in full (lone_zoom, edge_linger, transition_dip, cut_mid_move; check has their fixes). look {mode:"frames", from} shows every frame.`;
    return { image: { png }, text: `${head}\n${lines}${more != null ? `\nmore: look {mode:"motion", from:${more}, to:${sec(to)}}` : ""}` };
  }

  // look {mode:"review", scene?, from?, to?}: the next moments of the scene the agent has not
  // reviewed as they are now, in time order, until the call's image budget is used: risky ones
  // at full size, quiet ones on a compact page, each with the check findings at its time. A frame
  // that looks the same as the one before it is not shown again ("same as 3"). Every moment
  // shown, or the same as one shown, counts as reviewed.
  async function reviewLook(input, { record, codes, fonts, scene, state }) {
    const document = record.document;
    const projectId = document.id;
    const range = input.from != null || input.to != null ? stretchBounds(input, scene) : null;
    const { prepared, events } = await sceneReview(document, scene.id, fonts, codes, range ?? {});
    const seen = new Set(state.reviews?.[scene.id]?.seen ?? []);
    const fresh = unreviewed(events, seen);
    const where = `${refName(scene.id, codes)}${range ? ` ${sec(range.from)}–${sec(range.to)}s` : ""}`;
    const sceneField = document.scenes.length > 1 ? { scene: refName(scene.id, codes) } : {};
    const rangeFields = range ? { from: sec(range.from), to: sec(range.to) } : {};
    ctx.noteLive({ sceneId: scene.id, range: range ? [range.from, range.to] : [0, scene.duration] }, [{ sceneId: scene.id, range: range ? [range.from, range.to] : [0, scene.duration] }]);
    if (!fresh.length) {
      return ctx.done(projectId, { text: `review ${where} rev ${record.revision}: all ${plural(events.length, "moment")} reviewed as they are now; nothing changed since.`,
        data: { rev: record.revision, mode: "review", events: events.length, shown: 0, left: 0 } });
    }
    const reviewed = await ctx.findingsFor(document, { fonts, codes, sceneId: scene.id, pixels: false });
    const { findings } = reviewed;
    const shown = findings.filter((finding) => !finding.waived && finding.severity !== "info");
    const findingWords = (finding) => `${finding.severity === "error" ? "E" : "W"} ${finding.rule} ${finding.ref}`;
    const sizes = reviewSizes(events, shown);
    const edges = { full: REVIEW_FULL_EDGE, compact: REVIEW_COMPACT_EDGE };
    const rows = { full: 2, compact: 5 };
    // The image tokens of one size's page with `entries` on it (as Claude reads it, after it
    // shrinks a large image); each frame's strip holds its label and up to 3 findings.
    const pageTokens = (size, entries) => {
      if (!entries.length) return 0;
      const tile = tileSize(scene, Math.min(edges[size], Math.max(scene.width, scene.height)));
      const columns = Math.min(reviewColumns(tile.width), entries.length);
      const lines = 2 + Math.max(...entries.map((entry) => Math.min(3, entry.notes.length)));
      const pageRows = Math.ceil(entries.length / columns);
      return estimateImageTokens({ width: columns * tile.width + (columns - 1) * 8, height: pageRows * (tile.height + 15 + 28 * lines) + (pageRows - 1) * 8 });
    };
    // Each cut also gets a seam strip (SEAM_OFFSETS frames across it) on a page of its own: a cut
    // in the footage, or a change of the top full-frame plate in one frame (the motion trace's
    // cuts). A layer shown or hidden within 0.1 s of a cut is that cut's seam; elsewhere it gets
    // none. The strips' tokens count against the same budget, so a call never grows past it.
    const plateCuts = await reviewPlateCuts(document, scene.id, fonts, record.revision);
    const seamOf = (event) => {
      const near = plateCuts.find((time) => Math.abs(time - event.time) <= SEAM_MERGE + 1e-6);
      if (near != null) return sec(near);
      return (event.kinds ?? []).includes("cut") ? event.time : null;
    };
    const seamTile = tileSize(scene, SEAM_EDGE);
    const seamTokens = (count) => (count ? estimateImageTokens({ width: SEAM_OFFSETS.length * (seamTile.width + 4) - 4, height: count * (seamTile.height + 4) - 4 }) : 0);
    const picked = { full: [], compact: [] };
    const same = [];
    let previous = null;
    for (const event of fresh) {
      const size = sizes.get(event.key) ?? "full";
      const notes = findingsAt(shown, event.time).map(findingWords);
      const drawn = await look.reviewFrame(prepared, event.time, edges[size]);
      // Nothing new to see: the same picture (and no other findings) as the frame before it.
      const repeat = previous && notes.every((note) => previous.notes.includes(note))
        && nearDuplicate(drawn.thumb, previous.drawn.thumb, { strict: size === "full" });
      if (repeat) { same.push({ event, of: previous }); continue; }
      const entry = { event, size, notes, drawn };
      const tried = { ...picked, [size]: [...picked[size], entry] };
      const perPage = reviewColumns(tileSize(scene, Math.min(edges[size], Math.max(scene.width, scene.height))).width) * rows[size];
      const cuts = new Set([...tried.full, ...tried.compact].map((item) => seamOf(item.event)).filter((time) => time != null)).size;
      const cost = pageTokens("full", tried.full) + pageTokens("compact", tried.compact) + seamTokens(cuts);
      const any = picked.full.length + picked.compact.length;
      if (any && (cost > REVIEW_IMAGE_BUDGET || tried[size].length > perPage)) break;
      picked[size].push(entry);
      previous = entry;
    }
    // Numbers in time order across both pages, so the agent reads the video in sequence.
    const ordered = [...picked.full, ...picked.compact].sort((a, b) => a.event.time - b.event.time);
    for (const [index, entry] of ordered.entries()) entry.n = index + 1;
    const images = [];
    const lines = [];
    // The person's unread marks, looks-again and skips, each on its nearest moment (at most 3 rows a call).
    const reacted = reactionRowsAt(state, scene.id, ordered.map((entry) => entry.event.time), { document, rev: record.revision });
    let pageNumber = 0;
    for (const size of ["full", "compact"]) {
      const entries = picked[size];
      if (!entries.length) continue;
      const pages = await look.reviewPages(prepared, entries.map((entry) => ({ time: entry.event.time, label: `${entry.n} · ${eventWords(entry.event)}`, notes: entry.notes, png: entry.drawn.png, key: entry.drawn.key })), { longEdge: edges[size], rows: rows[size] });
      for (const page of pages) {
        pageNumber += 1;
        const file = await look.save(projectId, "review", page.png);
        images.push({ path: file, mime: "image/png", data: input.inline === false ? undefined : page.png.toString("base64") });
        const members = entries.filter((entry) => page.frames.some((item) => item.time === entry.event.time));
        lines.push(`page ${pageNumber} (${size === "full" ? "full size" : "compact"}) ${file}: ${members.map((entry) => `${entry.n}=${eventWords(entry.event)}`).join(" · ")}`);
        for (const entry of members) for (const note of entry.notes.slice(0, 3)) lines.push(`  ${entry.n} @${entry.event.time}s ${note}`);
        for (const entry of members) if (reacted.has(entry.event.time)) lines.push(`  ${entry.n} @${entry.event.time}s ${reacted.get(entry.event.time)}`);
      }
    }
    // One seam a cut: events within SEAM_MERGE of the same cut share it.
    const seams = [];
    for (const entry of ordered) {
      const time = seamOf(entry.event);
      if (time != null && !seams.some((seam) => seam.time === time)) seams.push({ n: entry.n, time });
    }
    if (seams.length) {
      const seamPage = await look.seamImage(prepared, seams);
      const file = await look.save(projectId, "review", seamPage.png);
      images.push({ path: file, mime: "image/png", data: input.inline === false ? undefined : seamPage.png.toString("base64") });
      lines.push(`seams ${file}: a row a cut (${seams.map((seam) => seam.n).join(", ")}), frames at ${SEAM_OFFSETS.map((offset) => `${offset > 0 ? "+" : ""}${offset}`).join(" ")} s: look for a pop, a flash or a brightness jump across it`);
    }
    if (same.length) lines.push(`same picture as the frame before, counted as reviewed: ${same.map(({ event, of }) => `${event.time}s (as ${of.n})`).join(", ")}`);
    const covered = [...ordered.map((entry) => entry.event), ...same.map(({ event }) => event)];
    const left = fresh.length - covered.length;
    const head = `review ${where} rev ${record.revision}: ${covered.length} of ${plural(fresh.length, "unreviewed moment")} (${events.length} in all): ${picked.full.length} at full size, ${picked.compact.length} compact${same.length ? `, ${same.length} unchanged` : ""}. Each tile is the whole frame (gray outline), not a crop. Look at each frame closely: type, wrapping, overlaps, framing, empty space, artifacts.`;
    const wide = shown.filter((finding) => finding.at == null).slice(0, 3);
    // The findings of the whole scene, and what is left to review, come before the per-page lines
    // (an agent that reads the first 8 lines of a review sees them: trace-code section 5).
    const bare = [...await ctx.bareGapLines(scene, codes), ...ctx.bareStripLines(scene, codes)];
    const first = [
      ...(wide.length ? [`whole scene: ${wide.map(findingWords).join(", ")}`] : []),
      left ? `${left} more moments to review.` : "Every moment is reviewed. Fix what you saw in one edit; the next review shows only what it changed.",
      sceneReturnsLine(scene, { scenes: document.scenes }),
      ...bare,
      ...(ctx.madeBesideOf(reviewed) ? [ctx.madeBesideOf(reviewed)] : []),
    ];
    const keys = covered.map((event) => event.key);
    const nextCall = left ? { tool: "look", input: { mode: "review", ...sceneField, ...rangeFields } } : null;
    return ctx.done(projectId, { text: [head, ...first, ...lines].join("\n"), ...(1 + first.length + lines.length >= FIRST_LINES ? { early: { at: 1 + first.length, next: true } } : {}), images, ...(nextCall ? { nextCall } : {}),
      data: { rev: record.revision, mode: "review", events: events.length, shown: ordered.length, same: same.length, full: picked.full.length, compact: picked.compact.length, left, pages: images.map((entry) => entry.path), times: covered.map((event) => event.time).sort((a, b) => a - b) } },
    { change(draft) {
      draft.reviews ??= {};
      const old = draft.reviews[scene.id]?.seen ?? [];
      draft.reviews[scene.id] = { rev: record.revision, seen: rememberReviewed(old, keys) };
    } });
  }

  // The review gate: a final render of a whole video (not a still, not a cut-short stretch) waits
  // until every moment of each scene was seen as it is now (look review). Short scenes, scenes
  // with a waive_check {code:"review"} and calls the person made or allowed in the app go ahead.
  async function refuseUnreviewed(record, scenes, { fonts, codes, format, options }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || isStillFormat(format)) return;
    const state = await agentState.read(record.document.id);
    const waivers = record.document.checkWaivers ?? [];
    for (const scene of scenes) {
      if (scene.duration < REVIEW_SKIP_UNDER) continue;
      if (Number.isFinite(options?.duration) && options.duration < scene.duration - 0.01) continue;
      if (waivers.some((waiver) => waiver.code === REVIEW_WAIVER && (waiver.target === "*" || waiver.target === scene.id))) continue;
      const { events } = await sceneReview(record.document, scene.id, fonts, codes);
      const missed = unreviewed(events, new Set(state.reviews?.[scene.id]?.seen ?? []));
      if (!missed.length) continue;
      const name = refName(scene.id, codes);
      throw Object.assign(new AgentError("review_needed", `${missed.length} of ${plural(events.length, "moment")} in ${name} not reviewed as they are now (${missed.slice(0, 3).map(eventWords).join(", ")}${missed.length > 3 ? ", …" : ""}). look {mode:"review"} shows them (risky ones at full size); then render again.`, {
        unreviewed: missed.length,
        next: `look {mode:"review"${scenes.length > 1 ? `, scene:"${name}"` : ""}} until it says every moment is reviewed. A deliberate skip: edit waive_check {code:"review", target:"${name}", reason}. A draft render is allowed now.`,
      }), { nextCall: nextOf("look", { mode: "review", ...(record.document.scenes.length > 1 ? { scene: name } : {}) }) });
    }
  }

  // Whether the person sent sound files for this video, for the storyboard's sound column (plan
  // §5): sound files of kino's media library that belong to this project (uploaded to it, or
  // used by one of its saves: media-use.mjs) and that it does not play now as its music or
  // voice-over. The library is shared, so another video's song does not count.
  // The credit lines of the found sounds (sound search) this video plays, for the sound stop.
  async function soundCredits(document) {
    const playing = new Set((document.scenes ?? []).flatMap((scene) => scene.layers ?? []).filter((layer) => layer.type === "audio" || layer.type === "video").map((layer) => layer.src));
    const media = (await deps.listMedia?.()) ?? [];
    // Each line once: twelve found shots of one video share one credit.
    return [...new Set(media.filter((item) => item.credit?.line && playing.has(item.src ?? `/api/media/${item.id}`)).map((item) => item.credit.line))];
  }

  // Every final render's answer ends with one quiet `publish:` line: what in the video is someone
  // else's and what platforms usually do about it, for when the person uploads (backend/publish.mjs,
  // engine/platforms.js). Read from the credits the files keep: no network, nothing asked or checked,
  // never a gate. creditsName is the file a video's credits are written to beside it.
  // The sources a render plays: only its scenes and, for a draft excerpt, its from/to stretch. The
  // library is read only when one of those scenes has a media layer. `byScene` is each scene's own,
  // for the .credits.json beside each file (a file imported into another project carries them).
  async function renderSources(document, scenes, range) {
    const sceneIds = scenes.map((scene) => scene.id);
    const plays = scenes.some((scene) => (scene.layers ?? []).some((layer) => layer.src && ["audio", "video", "image"].includes(layer.type)));
    const media = plays ? ((await deps.listMedia?.()) ?? []) : [];
    const scope = (ids) => ({ sceneIds: ids, ...(range ? { range: { from: range.from, to: range.to } } : {}) });
    return { all: sourcesOf(document, media, scope(sceneIds)), byScene: Object.fromEntries(scenes.map((scene) => [scene.id, sourcesOf(document, media, scope([scene.id]))])) };
  }

  async function finalSources(document, facts, creditsName = "") {
    const playsOn = (await agentState.read(document.id)).brief?.fields?.plays_on ?? null;
    return { line: publishLine(facts, playsOn, creditsName), credits: creditsText(facts) };
  }

  // Whether the video (its longest scene) has music, for the sound stop: the no_music rule's test
  // (hasMusic) with the songs kino heard a beat in and the saved voice transcripts.
  async function musicIn(document) {
    const scene = videoScene(document);
    if (!scene) return true;
    // waive_check {code:"no_music"}: with the person's words it is their call to keep it silent;
    // without them it is "waived", which the sound stop holds while the song search found songs.
    const waiver = (document.checkWaivers ?? []).find((entry) => entry.code === "no_music" && (entry.target === "*" || entry.target === scene.id));
    if (waiver) return String(waiver.reason ?? "").includes('(the person: "') ? true : "waived";
    return hasMusic(scene, await savedSoundKinds(scene, document));
  }

  // Each audio layer's kind as far as kino knows it without new work: {layer, music: true} for a
  // song (a beat was found), {layer, transcript} for a voice with a saved transcript.
  // peakTrims over a scene's limiter places, with songs and beds told apart by their saved kinds.
  async function mixPlan(scene, document, places) {
    return peakTrims(scene, places, { bed: await bedOf(scene, document) });
  }

  // Whether a layer of `scene` is a song or bed, from its saved sound kinds.
  async function bedOf(scene, document) {
    const kinds = await savedSoundKinds(scene, document);
    return (layer) => isMusicLayer(layer, scene, kinds.find((entry) => entry.layer.id === layer.id));
  }

  async function savedSoundKinds(scene, document) {
    const speech = [];
    for (const layer of scene.layers) {
      if (layer.type !== "audio" || !layer.src) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      if (await ctx.isMusicFile(file)) { speech.push({ layer, music: true, file }); continue; }
      try {
        const transcript = await transcripts.saved?.(file, document, layer);
        if (transcript?.words) speech.push({ layer, transcript, file });
      } catch { /* no saved transcript: its length decides */ }
    }
    return speech;
  }

  // Where a scene's mix passes the master limiter (export.mjs measureMixPeaks: the render's own mix,
  // FFmpeg runs, nothing drawn), kept by what is heard (mix-measure-cache.mjs mixSoundKey) so a check
  // that changed no sound (a moved picture, a rebuild with new ids) does not measure again: the
  // newest 32 in memory, and on disk so a restarted kino reads them. Null when nothing is heard or
  // the sound cannot be read.
  const mixPeaksKept = new Map();

  const mixMeasures = createMixMeasureStore(agentDirectory ? path.join(agentDirectory, "mix-measure") : null);

  // perLayer: each layer sharing a place is measured alone too (check {fix:"auto"}).
  // projectId: "auto" reads that project's saved references' loudness, as a render does.
  // heard: also the momentary loudness as a default render plays the mix (the drop readout).
  async function mixPeaksOf(scene, { perLayer = false, projectId = null, heard = false } = {}) {
    const sounds = soundLayersOf(scene);
    if (!sounds.length) return null;
    const references = projectId ? await ctx.referenceLoudness(projectId) : [];
    const key = await mixSoundKey(scene, { mediaRoot: deps.mediaRoot, options: { perLayer, heard, references } });
    if (!mixPeaksKept.has(key)) {
      // Kept with each layer as its place among the sound layers (portableMix), so a scene with the
      // same sound and other ids reads it named with its own (placedMix).
      mixPeaksKept.set(key, (async () => {
        const saved = await mixMeasures.get(key);
        if (saved) return saved.mix;
        const directory = await makeTempFolder("kino-mix-");
        try {
          const mix = portableMix(await measureMixPeaks(await sceneSoundClips(scene, { mediaRoot: deps.mediaRoot, directory, duration: scene.duration, lead: true }), scene.duration, undefined, { perLayer, references, heard }), sounds);
          await mixMeasures.set(key, mix).catch(() => {});
          return mix;
        } catch { mixPeaksKept.delete(key); return null; }
        finally { await removeTempFolder(directory); }
      })());
      capCache(mixPeaksKept, 32);
    }
    return placedMix(await mixPeaksKept.get(key), sounds);
  }

  // look {mode:"motion", ref:"lines"} (lines-heard.mjs): every line keep_line kept, heard in the
  // scene's mix over its own stretch. deps.linesMix and deps.linesListen stand in for FFmpeg and
  // whisper in tests.
  async function linesHeardLook({ document, codes, scene }) {
    const lines = [];
    const languageModel = Boolean((deps.linesLanguages ?? languageSetup)());
    for (const layer of scene.layers) {
      if (!["audio", "video"].includes(layer.type) || !layer.src || !(layer.animations ?? []).some((animation) => /^(?:Line) (?:up|down)$/.test(animation?.name ?? ""))) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      let transcript = await transcripts.saved?.(file, document, layer, { any: true }).catch(() => null);
      // A clip read only in English, with the multilingual model on this computer: the clip readout's
      // language pass (checks its language once, reads it in a sure other one); never fetches the model.
      if (languageModel && transcript && !(transcript.language && transcript.language !== "en") && transcripts.heard) {
        transcript = await transcripts.heard(file, document, layer, transcript).catch(() => transcript) ?? transcript;
      }
      lines.push(...keptLines(scene, layer, transcript, { name: refName(layer.id, codes), guess: await languageGuessOf(file, deps.linesLanguages ? { languages: deps.linesLanguages } : {}).catch(() => null) }));
    }
    lines.sort((a, b) => a.start - b.start);
    let heard;
    try {
      heard = await hearKeptLines(lines, { mix: deps.linesMix ?? ((until) => sceneMixSamples(scene, { mediaRoot: deps.mediaRoot, until })), ...(deps.linesListen ? { listen: deps.linesListen } : {}) });
    } catch (error) {
      throw new AgentError("failed", `The lines could not be heard: ${String(error.message).split("\n")[0].slice(0, 200)}`);
    }
    return linesHeardText(heard, { scene: refName(scene.id, codes), languageModel });
  }

  // look {mode:"sound"} (sound-map.mjs): the scene's mix measured three ways (all, the music
  // alone, the rest alone), one FFmpeg run at a time, with the beats, spoken lines, song
  // sections and ducking dips. Nothing is played.
  async function soundLook({ record, codes, scene, state }) {
    const document = record.document;
    const duration = scene.duration;
    const kinds = await savedSoundKinds(scene, document);
    const music = scene.layers.filter((layer) => isMusicLayer(layer, scene, kinds.find((entry) => entry.layer === layer)));
    const musicIds = new Set(music.map((layer) => layer.id));
    // A copy of the scene where only `keep` layers are heard.
    const only = (keep) => ({ ...scene, layers: scene.layers.map((layer) => ((layer.type === "audio" || layer.type === "video") && !keep(layer)
      ? { ...layer, volume: 0, animations: (layer.animations ?? []).filter((animation) => !(animation?.to && "volume" in animation.to)) } : layer)) });
    // Every kept line (by its layer and stretch, read words or not) and the heard words of the rest;
    // a muted clip's words are no line (sound-map.mjs heardLines).
    const lines = soundLines(scene, await ctx.spokenWordsByLayer(scene, document, musicIds));
    const directory = await makeTempFolder("kino-sound-");
    let map;
    try {
      const curveOf = async (version) => soundCurve(await sceneSoundClips(version, { mediaRoot: deps.mediaRoot, directory, duration }), duration);
      const mix = await curveOf(scene);
      const musicCurve = music.length ? await curveOf(only((layer) => musicIds.has(layer.id))) : null;
      const rest = music.length && lines.length ? await curveOf(only((layer) => !musicIds.has(layer.id))) : null;
      // Each line's own layer alone (the first SOUND_LINE_LAYERS layers), so a line is not read off another voice.
      const voices = {};
      if (music.length) for (const id of [...new Set(lines.map((line) => line.layerId))].slice(0, SOUND_LINE_LAYERS)) voices[id] = await curveOf(only((layer) => layer.id === id));
      // The songs' sections from the kept .song result (one measure per song, never a decode per look).
      const sections = [];
      for (const layer of music) {
        const kind = kinds.find((entry) => entry.layer === layer && entry.music);
        if (!kind) continue;
        try {
          const analysis = await beatAnalysis.saved?.(kind.file);
          if (!(analysis?.bpm > 0)) continue;
          const shape = await songShapes.get(kind.file, analysis);
          sections.push(...sectionsInVideo(layer, shape.sections, duration).map((part) => ({ layer: refName(layer.id, codes), ...part })));
        } catch { /* no shape: the graph shows the loudness only */ }
      }
      const spine = state.brief?.style?.spine;
      const beats = scene.id === videoScene(document)?.id && Array.isArray(spine) && spine.length
        ? spine.map((beat, index) => ({ from: beat.from, to: beat.to, name: beat.role ?? `beat ${index + 1}` }))
        : (state.story?.intents?.[scene.id]?.beats ?? []).map((beat, index) => ({ from: beat.from, to: beat.to, name: `beat ${index + 1}` }));
      const dips = music.flatMap((layer) => volumeDips(layer, duration).map((dip) => ({ layer: refName(layer.id, codes), ...dip })));
      // The scene-cut list (shot changes) and each sound clip's edges, for the mix check's level jumps.
      const cuts = plateChanges(kinoTimeline(document, scene.id, { fonts: await ctx.fontsFor(document), fps: projectFps(document) })).map((change) => change.at);
      const edges = scene.layers.filter((layer) => (layer.type === "audio" || layer.type === "video") && layer.src).flatMap((layer) => {
        const range = mediaPlaybackRange(layer, duration);
        return range ? [range.start, range.end] : [];
      }).filter((at) => at > 0.2 && at < duration - 0.2);
      map = { duration, mix, music: musicCurve, rest, voices, beats: beats.filter((beat) => Number.isFinite(beat.from) && Number.isFinite(beat.to)), lines, sections, dips, cuts, edges: [...new Set(edges.map((at) => Math.round(at * 10) / 10))] };
    } catch (error) {
      throw new AgentError("failed", `The sound could not be measured: ${String(error.message).split("\n")[0].slice(0, 200)}`);
    } finally {
      await removeTempFolder(directory);
    }
    // Every place the mix passes the limiter (the worst 6 when there are more; at most about 1,450
    // characters with 4 long layer names a place), the same numbers as check's mix: line.
    const peaks = await mixPeaksOf(scene, { projectId: document.id, heard: true });
    const readout = peaks ? await ctx.mixReadoutFor(document, scene, peaks).catch(() => ({ lines: [], quiet: "" })) : { lines: [], quiet: "" };
    const limiter = peaks ? `\n${describeMixPeaks(peaks, { limit: 6, label: "limiter", tail: ` (${peaks.places.length - 6} more)` })}${readout.quiet}${readout.lines.map((line) => `\n${line}`).join("")}` : "";
    // The music map and the song joins (engine/musicMap.js), from the same kept song results.
    const maps = await ctx.musicMapsFor(scene, { measure: true }).catch(() => ({}));
    const found = Object.values(maps);
    const joins = joinsText(songJoins(scene, maps, { ref: (layer) => refName(layer.id, codes) }));
    const musicBlock = found.length ? `\n${found.map((item) => musicMapText(item, { limit: found.length > 1 ? 6 : 15 })).join("\n")}${joins ? `\n${joins}` : ""}` : "";
    return { image: { png: soundMapImage(map) }, text: `${soundMapText(map, { scene: refName(scene.id, codes) })}${musicBlock}${limiter}` };
  }

  function clampTime(value, scene) {
    const time = Number(value);
    if (!Number.isFinite(time) || time < 0) throw new AgentError("bad_input", "t is seconds from the start of the scene (0 or more).");
    return sec(Math.min(time, scene.duration));
  }

  // look frame with times of 2 or more, and look frames with times or every:<n> (a whole number of
  // frames between from and to): the frames at chosen times in one call (GAPS friction 3).
  function timesWanted(mode, input) {
    const times = Array.isArray(input.times) ? input.times.length : 0;
    return (mode === "frame" && times >= 2) || (mode === "frames" && (times >= 1 || typeof input.every === "number"));
  }

  // The tiles, labeled "time s f<frame>", as pages (look.mjs timesPlan: at most PAGES_MOST). frame
  // with 2 to 4 times puts them side by side as wide as `width` allows (before, during, after of one
  // move); frames takes `width` as the tile's long edge, as every-frame looks do. With `layer`, each
  // tile is cropped to that layer's part on screen (joined over all the times, so tiles line up).
  async function timesLook(input, { mode, document, codes, resolver, fonts, scene }) {
    let layerId = null, layerScene = scene;
    if (input.layer) {
      layerId = resolver.resolve(String(input.layer), "layer");
      layerScene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId)) ?? scene;
    }
    const sceneNow = layerScene;
    let times, more = null, every = null, end = null;
    if (Array.isArray(input.times)) {
      const bad = input.times.find((time) => typeof time !== "number" || !Number.isFinite(time) || time < 0);
      if (bad !== undefined) throw new AgentError("bad_input", "times is a list of seconds from the start of the scene (0 or more), such as [1.2, 1.5, 1.9].");
      times = input.times.map((time) => clampTime(time, sceneNow));
      if (times.length > TIMES_MOST) { more = times.slice(TIMES_MOST); times = times.slice(0, TIMES_MOST); }
    } else {
      every = Math.round(input.every);
      if (!(every >= 1)) throw new AgentError("bad_input", "every is a whole number of frames, 1 or more: every:4 draws every 4th frame from from to to.");
      const bounds = stretchBounds({ from: input.from ?? input.t ?? 0, to: input.to }, sceneNow);
      end = bounds.to;
      const picked = everyNth(bounds.from, bounds.to, every);
      times = picked.times;
      more = picked.rest;
    }
    const prepared = await prepare(document, sceneNow.id, fonts);
    const layer = layerId ? prepared.scene.layers.find((item) => item.id === layerId) ?? sceneNow.layers.find((item) => item.id === layerId) : null;
    const crop = layer ? look.layerCrop(prepared, layer, times) : null;
    const sideBySide = mode === "frame" && times.length <= 4;
    const labels = times.map((time) => `${time.toFixed(2)}s f${Math.round(time * FRAME_RATE)}`);
    let options, widthNote = "";
    if (sideBySide) {
      // As wide as look frame draws one (480 px by default, at most 1,280), narrowed only so the
      // row fits one page.
      const asked = Math.round(Math.max(64, input.width ?? Math.min(480, sceneNow.width)));
      const fit = Math.floor((PAGE_WIDTH - 4 * (times.length - 1)) / times.length);
      const width = Math.min(asked, fit, 1280);
      if (width < asked) widthNote = ` (${width} px each: ${times.length} must fit ${PAGE_WIDTH} px)`;
      options = { width, crop, labels };
    } else {
      // No width: the largest tile (480 to 240 px) that keeps every time on one page (look.mjs timesEdge).
      options = { ...(input.width != null ? { longEdge: Math.round(Math.min(480, Math.max(96, input.width))) } : {}), crop, labels };
    }
    const drawn = await look.timesImages(prepared, times, options);
    // every:<n> times are frame / 30 (4.0666...): the answer says them to the hundredth.
    const shown = times.slice(0, drawn.plan.shown).map(sec);
    const left = times.slice(drawn.plan.shown);
    const range = [Math.min(...shown), Math.max(...shown)];
    ctx.noteLive({ sceneId: sceneNow.id, ...(layerId ? { layerIds: [layerId] } : {}), range }, [{ sceneId: sceneNow.id, ...(layerId ? { layerIds: [layerId] } : {}), range }]);
    const layerField = input.layer ? { layer: input.layer } : {};
    const widthField = input.width != null ? { width: input.width } : {};
    // What is not drawn comes back as the call that draws it.
    let nextCall = null;
    if (left.length || (more != null && (!Array.isArray(more) || more.length))) {
      nextCall = every != null
        ? { tool: "look", input: { mode: "frames", from: sec(left.length ? left[0] : more), to: sec(end), every, ...layerField, ...widthField } }
        : { tool: "look", input: { mode: "frames", times: [...left, ...(more ?? [])], ...layerField, ...widthField } };
    }
    const where = `${refName(sceneNow.id, codes)}${layer ? ` cropped to ${refName(layerId, codes)} (${crop.x},${crop.y} ${crop.width}×${crop.height}, its part on screen at any of the times)` : ""}`;
    const pages = drawn.pages.length;
    const asked = every != null ? `every ${every === 1 ? "" : `${every}th `}frame` : `${times.length === 1 ? "1 chosen time" : `${times.length} chosen times`}`;
    const text = `frames ${where}: ${shown.length === times.length ? asked : `${shown.length} of ${asked}`} in ${pages === 1 ? "1 page" : `${pages} pages`}, tiles ${drawn.tile.width}×${drawn.tile.height}${widthNote}, ${drawn.plan.columns} a row, each labeled time and frame number at ${FRAME_RATE} fps: ${shown.join(" ")}${nextCall ? `\nnot drawn: ${every != null ? `the frames from ${sec(left.length ? left[0] : more)}s on` : plural(left.length + (more?.length ?? 0), "time")}; at most ${TIMES_MOST} times and ${PAGES_MOST} pages a call, and the next call draws the rest` : ""}`;
    return { image: { pages: drawn.pages, frames: drawn.pages.flatMap((page) => page.frames), sceneId: sceneNow.id }, text, nextCall, extra: { times: shown, pages } };
  }

  // Sheet times from `from` to `to` (seconds; default the start and the end of the scene), spread
  // as sheetTimes spreads them over a whole scene: never exactly at its end.
  function sheetStretch(input, scene) {
    const { from, to } = stretchBounds(input, scene);
    const last = to >= scene.duration ? Math.max(from, scene.duration - Math.min(0.05, scene.duration / 100)) : to;
    return evenTimes(from, last, SHEET_FRAMES);
  }

  // from and to of a sheet (seconds; default the start and the end of the scene).
  function stretchBounds(input, scene) {
    const bound = (key, fallback) => {
      if (input[key] == null) return fallback;
      const value = Number(input[key]);
      if (!Number.isFinite(value) || value < 0) throw new AgentError("bad_input", `${key} is seconds from the start of the scene (0 or more).`);
      return Math.min(value, scene.duration);
    };
    const from = bound("from", 0);
    const to = bound("to", scene.duration);
    if (to <= from) throw new AgentError("bad_input", `from must be before to, inside the scene (0–${scene.duration}s).`);
    return { from, to };
  }

  return { bedOf, clampTime, finalSources, lookAt, mixPeaksOf, mixPlan, motionLook, musicIn, prepare, refuseUnreviewed, renderSources, returnsLineFor, reviewPlateCuts, savedSoundKinds, soundCredits, stretchBounds, varietyLineFor };
}
