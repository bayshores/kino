// Try sketches, library sample/still renders, measured type labels, and type-by-job helpers.
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { createHash } from "node:crypto";
import { createDocument, createScene, parseDocument } from "../../engine/model.js";
import { expandComponents } from "../../engine/linkedComponents.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { assignCodes, createResolver } from "./refs.mjs";
import { SAMPLE_FRAME, sampleOps } from "./library-catalog.mjs";
import { boxColor } from "./shot-color.mjs";
import { libraryMedia, stripPng } from "./library-media.mjs";
import { translateAll } from "./translate.mjs";
import { layerFieldAliases, layerFieldPair } from "./common-mistakes.mjs";
import { refName, sec } from "./describe.mjs";
import { bareGaps, bareStrips, closeGap } from "../../engine/quality/bareGaps.js";
import { freshSkips, jobFace, jobTreatment, payoffEntrance, picturesUnder, skipKey, textJob } from "../../engine/typeRoles.js";
import { briefWords, editKind, kindFaces } from "../../engine/typeKinds.js";
import { renderSceneFrames } from "../export.mjs";
import { beatsIn, lineFixOps, lineFixText, lineWindow, moveOps, movePlan, moveText, readType, sketchOps, songEntry, treatmentDefaults, treatmentOf, typeText } from "./sketches.mjs";
import { legibleFix } from "../../engine/quality/legible.js";
import { boxAt } from "../../engine/quality/model.js";
import { drawnSize } from "../../engine/quality/analysis.js";
import { kinoTimeline } from "../../engine/quality/kinoTimeline.js";
import { coverBox } from "../../engine/footage/layout.js";
import { isLibraryId } from "../sound-library.mjs";
import { capCache } from "./service-help.mjs";

export function createServiceSketches(ctx) {
  const { agentDirectory, agentState, beatAnalysis, deps, fontCatalog, loadFonts, look, songShapes } = ctx;
  // A kino-built sketch (sketches.mjs sketchOps) on a fresh copy of the open document: its song
  // (a project file, music:<id>, or "<title> by <artist>" through the song finder), its clips (the
  // project's files; by default the ones its treatment's source names), its line and font, then
  // the option's own ops. Answers the document and what the receipt and the pick keep.
  async function buildSketch(record, round, option) {
    const document = record.document;
    const scene = document.scenes.find((entry) => entry.id === round.sceneId) ?? document.scenes[0];
    const seconds = round.to - round.from;
    const media = ((await deps.listMedia?.()) ?? []).filter((item) => mediaAllowedIn(item, document.id));
    const pictures = media.filter((item) => /^(video|image)\//.test(item.mime ?? ""));
    const treatments = (await agentState.read(document.id)).brief?.treatments;
    const defaults = treatmentDefaults(option.treatment && treatments?.list ? treatmentOf(treatments, option.treatment) : null, pictures);
    const asked = option.asked ?? {};
    const stem = (name) => String(name ?? "").replace(/\.[a-z0-9]+$/i, "").toLowerCase();
    const clipOf = (found, at = 0) => ({ src: found.src ?? `/api/media/${found.id}`, type: found.mime.startsWith("image/") ? "image" : "video", width: found.width, height: found.height, duration: found.duration, in: at });
    const clips = (asked.clips ?? defaults.clips).map((clip) => {
      const found = pictures.find((item) => [item.id, item.name, item.src].includes(clip.file)) ?? pictures.find((item) => stem(item.name) === stem(clip.file));
      if (!found) throw new Error(`clip "${clip.file}" is not a picture or video of this project (project {action:"import", file} brings one in).`);
      return clipOf(found, clip.in ?? 0);
    });
    let song = null;
    let songInfo = null;
    if (asked.song) {
      try { ({ play: song, info: songInfo } = await sketchSong(asked.song, media, seconds)); }
      catch (error) { songInfo = { asked: asked.song, error: String(error?.message ?? error).split("\n")[0].slice(0, 160) }; }
    }
    const line = asked.line ?? defaults.line ?? "";
    const lineFrom = asked.line ? "given" : defaults.line ? `treatment ${option.treatment}'s quoted words` : null;
    // How the line is set: the option's type words, else its treatment's own (sketches.mjs readType).
    const typeSaid = asked.type ?? defaults.type ?? null;
    const type = typeSaid ? readType(typeSaid) : null;
    // The sketch's move (sketches.mjs movePlan): the option's own (a name, or {name, ...its fields};
    // "none" for none), else the one read from its treatment's move words. kino places it.
    const { name: askedMove, ...moveGiven } = asked.move ?? {};
    const moveSaid = asked.move ? null : defaults.moveSaid ?? null;
    let plan = asked.move ? (askedMove === "none" ? null : movePlan(askedMove)) : defaults.move ? movePlan(defaults.move) : null;
    let moveWhy = null;
    if (plan?.name === "count-up" && moveGiven.value === undefined && moveGiven.layer === undefined && !/\d/.test(line)) {
      moveWhy = `count-up counts the line's number and "${line}" has none: put the number in the line, or give move:{name:"count-up", value}`;
      plan = null;
    }
    // A move that needs more clips than the sketch has takes the project's other ones, then the same clip from later on.
    if (plan && clips.length) {
      for (const item of pictures) {
        if (clips.length >= (plan.fill ?? plan.clips)) break;
        if (!clips.some((clip) => clip.src === (item.src ?? `/api/media/${item.id}`))) clips.push(clipOf(item));
      }
      while (clips.length < plan.clips) clips.push({ ...clips[0], in: (clips[0].in ?? 0) + seconds / 2 });
    }
    const together = asked.together === true || plan?.together === true;
    const fresh = createDocument({ id: document.id, name: document.name, scenes: [createScene({ id: scene.id, name: scene.name, width: scene.width, height: scene.height, duration: seconds, background: "#000000" })] });
    // The sketch's ops, with the picture calmed while the line is on (calm {blur, dim}) or not; then the option's own (its move).
    const base = (calm = null) => sketchOps({ frame: { width: scene.width, height: scene.height }, seconds, clips, song, line: plan?.noLine ? "" : line, font: asked.font ?? null, coverBox, calm, type, together,
      everyBeat: plan?.name === "fast-cuts", card: plan?.name === "card",
      camera: plan?.name === "push" || plan?.name === "pull" ? { dir: plan.name, scale: moveGiven.scale, point: moveGiven.point } : null });
    const { start: lineIn, leave: lineOut } = lineWindow({ beats: song?.beats ?? [], seconds, line, type });
    // The ops that place the move, on the cuts kino made.
    const moved = (kino) => moveOps(plan, moveGiven, { cuts: kino.filter((op) => op.op === "set_cue" && /^cut-\d+$/.test(op.name)).map((op) => op.at), count: clips.length, start: lineIn, line, seconds, beats: song?.beats ?? [], leave: line && !plan?.noLine ? lineOut : null });
    // The option's own ops (its move). A src that names a project file becomes that file's src.
    const fileSrc = (value) => {
      if (typeof value !== "string" || /^(\/|https?:|music:|data:)/.test(value)) return value;
      const found = pictures.find((item) => [item.id, item.name].includes(value)) ?? pictures.find((item) => stem(item.name) === stem(value));
      return found ? found.src ?? `/api/media/${found.id}` : value;
    };
    const own = (option.ops ?? []).map((op) => (op?.properties?.src !== undefined ? { ...op, properties: { ...op.properties, src: fileSrc(op.properties.src) } } : op));
    // kino's line (with its dim and what its typing or decoding adds) stays over the layers the
    // option's ops add, unless those ops order the line themselves: a run's push-in layer and a
    // full-frame card each covered the line they were sketched with.
    const ordersLine = own.some((op) => op?.op === "move_layers" && [op.layers, op.referenceId].flat().includes("sketch-line"));
    const withOwn = async (kino) => {
      const plain = await documentWith({ ...record, document: fresh }, kino);
      const extra = [...moved(kino), ...own];
      if (!extra.length) return plain;
      const over = ordersLine ? [] : plain.scenes[0].layers.map((layer) => layer.name).filter((name) => /^sketch-/.test(name ?? "") && !/^sketch-(clip-\d+|song)$/.test(name));
      try { return await documentWith({ ...record, document: fresh }, [...kino, ...extra, ...(over.length ? [{ op: "move_layers", layers: over, position: "top" }] : [])]); }
      catch (error) {
        const autoMove = own.length && plan ? ` (kino also added move "${plan.name}"; set move:"none" to run only your ops)` : "";
        throw new Error(`its ${own.length ? "ops" : `move ${plan.name}`} (the move) were refused${autoMove}: ${String(error?.message ?? error).split("\n")[0].slice(0, 300)} kino's layers in a sketch: ${clips.map((_, index) => `sketch-clip-${index + 1}`).join(", ") || "no clips"}${line ? ", sketch-line" : ""}; cues: ${[clips.length > 1 && !together ? "cut-2.." : null, song ? "beat-1.." : null, line ? "line-in, line-out" : null].filter(Boolean).join(", ") || "none"}.`);
      }
    };
    let ops = base();
    let built = await withOwn(ops);
    const text = built.scenes[0].layers.find((layer) => layer.name === "sketch-line");
    // The line measured over the clip frames behind it; when it is hard to read, the lightest fix
    // that passes (engine/quality/legible.js). A line on black, or an option with text layers of
    // its own (not kino's: the line and what its typing or decoding adds), is left as it is.
    let lineFix = null;
    if (text && !type?.black && !built.scenes[0].layers.some((layer) => layer.type === "text" && !/^sketch-/.test(layer.name ?? ""))) {
      // A small line (a caption) keeps its picture sharp: a band, a halo or a plate behind it instead.
      const fixed = await sketchLineFix(built, text, lineIn, lineOut, type?.size === "small" ? null : (calm) => withOwn(base(calm))).catch(() => null);
      const fix = fixed?.legible.fix;
      if (fix?.kind === "picture") {
        ops = base({ blur: fix.blur, dim: fix.dim });
        built = await withOwn(ops);
      } else if (fixed?.ops.length) {
        built = await documentWith({ ...record, document: built }, fixed.ops);
        ops.push(...fixed.ops);
      }
      if (fix) lineFix = lineFixText(fixed.legible);
    }
    // basis: what the clip is cached by (the ops kino wrote carry no new ids, the built layers do).
    return { document: built, basis: { ops: [...ops, ...moved(ops), ...own], width: scene.width, height: scene.height }, song: songInfo, font: text?.fontFamily ?? asked.font ?? null, line: line || null, lineFrom, cuts: ops.filter((op) => op.op === "set_cue" && /^cut-\d+$/.test(op.name)).length,
      ...(plan || moveSaid || moveWhy ? { move: moveText(plan, moveSaid, moveWhy) } : {}), ...(plan ? { moveName: plan.name } : {}),
      ...(text ? { lineAt: [lineIn, lineOut], type: typeText(type ?? {}, typeSaid), typeSet: typeText(type ?? {}).replace(/ \(the words name.*$/, "") } : {}), ...(own.length ? { moveOps: own.length } : {}), ...(lineFix ? { lineFix } : {}) };
  }

  // A built sketch's line over the frames behind it (5 frames from its entrance done to its exit,
  // drawn without it, at the contrast check's width): {legible, ops} (legible.js legibleFix, sketches.mjs lineFixOps).
  // `rebuild(calm)` makes the sketch again with its picture calmed: those frames are rendered too.
  // The times come from the sketch's own timing, not readableRuns: the mask exit is modeled as a
  // move, so the timeline counts the line as readable after it has left.
  async function sketchLineFix(document, layer, start, leave, rebuild) {
    const scene = document.scenes[0];
    const fonts = await ctx.fontsFor(document);
    const model = kinoTimeline(document, scene.id, { fonts });
    const item = model.items.find((entry) => entry.id === layer.id);
    const [from, to] = [start + 0.6, leave - 0.05];
    if (!item || !(to > from)) return null;
    const nearest = (time) => model.times.reduce((best, value, index) => (Math.abs(value - time) < Math.abs(model.times[best] - time) ? index : best), 0);
    const indexes = [...new Set([0, 0.25, 0.5, 0.75, 1].map((share) => nearest(from + (to - from) * share)))];
    const framesOf = async (doc) => {
      const expanded = expandComponents(doc, scene.id, { fonts });
      const without = { ...expanded, layers: expanded.layers.map((entry) => (entry.name === "sketch-line" ? { ...entry, visible: false } : entry)) };
      return ((await (deps.renderFrames ?? renderSceneFrames)(without, indexes.map((index) => model.times[index]), { mediaRoot: deps.mediaRoot, fonts, width: Math.min(384, scene.width) })) ?? []).filter(Boolean);
    };
    const box = boxAt(item, indexes[Math.floor(indexes.length / 2)]);
    const size = drawnSize(model, item);
    const legible = await legibleFix({ frames: await framesOf(document), box, scene, color: typeof layer.fill === "string" ? layer.fill : "#ffffff", size, fontSize: layer.fontSize, weight: layer.fontWeight ?? 400,
      ...(rebuild ? { renderCalm: async (calm) => framesOf(await rebuild(calm)) } : {}) });
    return { legible, ops: legible.fix?.kind === "picture" ? [] : lineFixOps(legible.fix, { box, size, start, frame: scene, lineY: layer.y }) };
  }

  // A sketch's song: a project file, a library track (music:<id>) or a named song the finder
  // fetches (one already imported is reused), measured (beats and sections, kept beside the file),
  // played from its strongest entry (songEntry).
  async function sketchSong(text, media, seconds) {
    let item = media.find((entry) => [entry.id, entry.name, entry.src].includes(text));
    if (!item && isLibraryId(text)) item = await ctx.librarySoundMedia(text, media);
    if (!item) {
      if (!deps.soundtrack?.findSong) throw new Error("finding a song by name is not available here");
      const hit = await deps.soundtrack.findSong(text);
      item = media.find((entry) => entry.credit?.id === hit.id) ?? await deps.soundtrack.importCandidate(hit);
    }
    const file = path.join(deps.mediaRoot, item.id);
    const analysis = await beatAnalysis.get(file);
    const shape = await songShapes.get(file, analysis).catch(() => null);
    const entry = songEntry({ sections: shape?.sections ?? [], beats: analysis.beats ?? [], length: item.duration || shape?.seconds || analysis.duration }, seconds);
    const src = item.src ?? `/api/media/${item.id}`;
    return { play: { src, from: entry.from, beats: beatsIn(analysis.beats ?? [], entry.from, seconds) },
      info: { asked: text, title: item.credit?.title ?? item.name, src, from: entry.from, to: Math.round((entry.from + seconds) * 100) / 100, kind: entry.kind } };
  }

  // The document with `ops` applied as an edit would apply them, nothing saved (try rounds):
  // throws the edit's refusal when an op is wrong.
  async function documentWith(record, ops) {
    const list = Array.isArray(ops) ? ops : [ops];
    if (!list.length) return record.document;
    const before = record.document;
    const projectId = before.id;
    const codes = await ctx.syncCodes(projectId, before);
    const resolver = await ctx.waiverReferences(createResolver(before, codes), before, list);
    const translation = translateAll(list, resolver, before);
    const problems = translation.problems.map(ctx.translationProblem);
    const after = await ctx.applyAll(before, translation.operations, list, { resolver, notes: [], reports: new Map() }, problems, translation.blocked);
    if (problems.length) throw ctx.refusal(projectId, list, problems, translation.blocked);
    return after;
  }

  // The library screen's samples (library-catalog.mjs): the entry's sample ops run through the
  // agent's own edit path on an empty scene, nothing saved. Kept once built; an entry the sample
  // cannot build answers null (a video format), or the reason it was refused.
  const samples = new Map();
  const LIBRARY_SAMPLES_KEPT = 64;

  // A move's card shows the middle of the move (a transition halfway through), not its end, or
  // the share of it the sample names.
  const moveMiddle = (document, share = 0.5) => {
    const move = document.scenes[0]?.moves?.[0];
    return Number.isFinite(move?.start) && Number.isFinite(move?.end) ? Math.round((move.start + (move.end - move.start) * share) * 30) / 30 : null;
  };

  // The stretch a sample's preview loops: from a little before its first change to a little after
  // its last (a move's own span when it has one), at least 1.5 s, so it is not mostly a still.
  const sampleLoop = (document) => {
    const scene = document.scenes[0];
    const duration = Number(scene?.duration) || 1;
    const move = scene?.moves?.[0];
    const spans = Number.isFinite(move?.start) && Number.isFinite(move?.end) ? [[move.start, move.end]]
      : (scene?.layers ?? []).flatMap((layer) => (layer.animations ?? []).map((animation) => [animation.start, animation.start + (animation.duration ?? 0)]));
    if (!spans.length) return [0, duration];
    const from = Math.max(0, Math.min(...spans.map(([start]) => start)) - 0.4);
    let to = Math.min(duration, Math.max(...spans.map(([, end]) => end)) + 0.9);
    if (to - from < 1.5) to = Math.min(duration, from + 1.5);
    return [Math.round(from * 30) / 30, Math.round(to * 30) / 30];
  };

  // Opening the library draws the samples' pictures and clip once (about 2 s the first time), so
  // the first card does not wait for them.
  const libraryWarm = () => { if (deps.mediaRoot) libraryMedia(deps.mediaRoot).catch(() => {}); };

  async function librarySample(kind, name) {
    const sample = sampleOps(kind, name);
    if (!sample) return null;
    const key = `${kind}:${name}`;
    if (!samples.has(key)) {
      const task = (async () => {
        const scene = createScene({ id: "library-scene", name: "sample", ...SAMPLE_FRAME, duration: sample.duration, background: "#0B0E12" });
        const before = parseDocument(createDocument({ id: "library-sample", name: "sample", scenes: [scene] }));
        const resolver = createResolver(before, assignCodes({}, before));
        const translation = translateAll(sample.ops, resolver, before);
        const problems = translation.problems.map(ctx.translationProblem);
        // The samples' own pictures and clip (library-media.mjs) stand in for uploads.
        const mediaList = deps.mediaRoot ? await libraryMedia(deps.mediaRoot) : [];
        const document = await ctx.applyAll(before, translation.operations, sample.ops, { resolver, notes: [], reports: new Map(), mediaList }, problems, translation.blocked);
        return problems.length ? { document: null, reason: problems[0].message ?? String(problems[0]) }
          : { document, still: moveMiddle(document, sample.share) ?? sample.still, loop: sampleLoop(document), ...(sample.strip ? { strip: sample.strip } : {}) };
      })().then((result) => {
        if (!result?.document && samples.get(key) === task) samples.delete(key);
        return result;
      }, (error) => {
        if (samples.get(key) === task) samples.delete(key);
        return { document: null, reason: error.message };
      });
      samples.set(key, task);
      capCache(samples, LIBRARY_SAMPLES_KEPT);
    }
    return samples.get(key);
  }

  // A card's still, drawn by the export renderer (effects included), 480 px wide. Kept on disk by
  // the sample's content (about 0.5 s to draw), so a changed sample is drawn again.
  const stills = new Map();
  const LIBRARY_STILLS_KEPT = 48;

  async function libraryStill(kind, name) {
    if (!sampleOps(kind, name)) return null;
    const key = `${kind}:${name}`;
    if (!stills.has(key)) {
      const task = (async () => {
        const sample = await librarySample(kind, name);
        if (!sample?.document) return null;
        const { document } = sample;
        // Animation ids are new on each build, so they are left out of the key.
        const content = JSON.stringify([sample.still, sample.strip ?? null, document], (field, value) => (field === "id" && /^[0-9a-f-]{36}$/.test(value) ? undefined : value));
        const file = path.join(agentDirectory, "library", `${createHash("sha256").update(content).digest("hex").slice(0, 24)}.png`);
        const kept = await readFile(file).catch(() => null);
        if (kept) return kept;
        const prepared = await ctx.prepare(document, document.scenes[0].id, await ctx.fontsFor(document));
        // A cut cannot show in one frame: a strip of slices, one per moment, side by side.
        const png = sample.strip ? await stripPng(await Promise.all(sample.strip.map(async (time) => (await look.frame(prepared, time, 480)).png)))
          : (await look.frame(prepared, sample.still, 480)).png;
        await mkdir(path.dirname(file), { recursive: true });
        await writeFile(file, png);
        return png;
      })().catch(() => null).then((png) => {
        if (!png && stills.get(key) === task) stills.delete(key);
        return png;
      });
      stills.set(key, task);
      capCache(stills, LIBRARY_STILLS_KEPT);
    }
    return stills.get(key);
  }

  // Type by job (engine/typeRoles.js): an add_layer text that names no face and no fill gets the
  // treatment of its job, from the project's measured type labels (kept per label set) or the scene's
  // colors; a payoff word with no entrance gets a letter entrance by the cue it lands on. Fills the
  // ops in place and returns the receipt lines.
  const labelTypeCache = new Map();

  // The project's saved type labels measured on their kept frames (font-like.mjs labelTypes), kept per
  // label set: { measured, skipped }. A label whose frames are not kept yet is read again next time.
  async function measuredTypeLabels(projectId, labels = null) {
    labels ??= await deps.inspire?.typeLabels?.(projectId).catch(() => []) ?? [];
    if (!labels.length) return { measured: [], skipped: [] };
    const key = JSON.stringify(labels.map((label) => [label.id, label.at, label.words]));
    if (labelTypeCache.has(key)) return labelTypeCache.get(key);
    const { labelTypes } = await import("../font-like.mjs");
    const { referenceStripFrames } = await import("../measure/strips.mjs");
    const { readPictureText } = await import("../measure/measure.mjs");
    // The saved stills (640 px) and the strip frames (240 px) within 0.5 s of the label, nearest first.
    const referenceFrames = async (id, t) => {
      const frames = [];
      const [stills] = await deps.inspire?.savedStills?.(projectId, { ids: [id] }).catch(() => []) ?? [];
      for (const still of stills?.stills ?? []) if (Math.abs(still.at - t) <= 0.5) frames.push({ bytes: await readFile(path.join(stills.folder, still.file)), at: still.at, kind: "still" });
      const kept = await deps.inspire?.stripsFor?.(id);
      if (kept) for (const frame of await referenceStripFrames(kept.folder, kept.strips, t)) frames.push({ ...frame, kind: "strip frame" });
      if (!stills && !kept) throw new Error(`${id} has no kept frames`);
      return frames.sort((a, b) => Math.abs(a.at - t) - Math.abs(b.at - t));
    };
    const found = await labelTypes(labels, { fonts: await loadFonts(), catalog: fontCatalog, referenceFrames, readText: deps.readPictureText ?? readPictureText })
      .catch(() => Object.assign([], { retry: true, skipped: [] }));
    const answer = { measured: [...found], skipped: found.skipped ?? [] };
    if (!found.retry) { labelTypeCache.set(key, answer); capCache(labelTypeCache, 128); }
    return answer;
  }

  // The labels left out, one line each (at most 3): why kino did not take their type. Each is said
  // once per project: the keys go into `pending` (the edit's work.labelSkips) and are kept in the
  // project's agent state when the edit is saved, so a dry run or a refused edit says them again.
  // Only the `limit` lines an answer prints count as said; the rest wait for a later edit.
  async function unsaidSkips(projectId, skipped, pending = null, limit = 3) {
    if (!skipped?.length) return [];
    const fresh = freshSkips(skipped, (await agentState.read(projectId).catch(() => null))?.labelSkipsSaid ?? []).slice(0, limit);
    if (Array.isArray(pending)) pending.push(...fresh.map(skipKey));
    return fresh;
  }

  const skippedLabelLines = (skipped) => skipped.slice(0, 3).map((entry) => `type label ${entry.ref} @${entry.at} not used: ${entry.why}`);

  // The face a job takes with no measured label (engine/typeRoles.js jobFace): the project's own text
  // for that job, else the brief's face for it (`picks`: briefPicks, worked out once a call), else an
  // installed face with the job's weight.
  async function followFace(document, scene, job, role, picks = {}) {
    const layers = [...(scene?.layers ?? []), ...(document.scenes ?? []).filter((one) => one !== scene).flatMap((one) => one.layers ?? [])];
    return jobFace(job, { layers, role, faces: (await loadFonts()).faces ?? [], pick: picks[job] });
  }

  // The face a payoff or subtitle takes from the brief when no type label or project text gives one
  // (engine/typeRoles.js jobFace pick): the style bible's display or caption font, else the face for
  // the kind of edit the brief describes (engine/typeKinds.js), and only a family kino has (installed,
  // or listed in its font catalog: the edit's face-at-call load fetches it). No brief: no pick.
  async function briefPicks(document, brief, faces) {
    if (!brief) return {};
    const installed = new Set(faces.map((face) => String(face.family ?? "").toLowerCase()));
    const has = async (family) => installed.has(String(family).toLowerCase())
      || ((await fontCatalog?.list?.({ search: family, limit: 20 }).catch(() => null))?.families ?? []).some((entry) => entry.family.toLowerCase() === String(family).toLowerCase());
    const kind = kindFaces(editKind(briefWords(brief)), document.id);
    const picks = {};
    for (const [job, role] of [["payoff", "display"], ["subtitle", "caption"]]) {
      const saved = brief.style?.fonts?.[role];
      if (saved?.family && await has(saved.family)) picks[job] = { family: saved.family, ...(Number(saved.weight) ? { weight: Number(saved.weight) } : {}), from: `the style bible's ${role} font ${saved.family}` };
      else if (kind?.[role] && await has(kind[role].family))
        picks[job] = { ...kind[role], from: `${kind[role].family} ${kind[role].weight}, kino's ${role} face for ${kind.about} (${kind.why})` };
    }
    return picks;
  }

  // The picture behind a text box at its time (engine/typeRoles.js pictureUnder), its mean color
  // measured on one small frame (shot-color.mjs boxColor): {color, from} or null when nothing covers it.
  // A picture that cannot be read or is clear under the box gives way to the one below it.
  async function colorBehind(scene, box, time) {
    for (const layer of picturesUnder(scene, box, time).slice(0, 3)) {
      const color = await boxColor(deps.mediaRoot, layer, time, box).catch(() => null);
      if (color) return { color, from: `${layer.name ?? layer.id} at ${Math.round(time * 100) / 100} s` };
    }
    return null;
  }

  // Where the scene's own background shows between two full-frame shots (engine/quality/bareGaps.js): a
  // fact line a stretch (at most BARE_LINES), never a finding. Brightness (0 to 255, Rec. 709) is
  // measured on one small frame of each shot beside the gap (boxColor) and on the background color.
  const BARE_LINES = 2;

  const brightness = (hex) => {
    const match = /^#([0-9a-f]{6})/i.exec(String(hex ?? ""));
    if (!match) return null;
    const value = Number.parseInt(match[1], 16);
    return Math.round(0.2126 * (value >> 16) + 0.7152 * ((value >> 8) & 255) + 0.0722 * (value & 255));
  };

  async function bareGapLines(scene, codes, { only = null } = {}) {
    let gaps;
    try { gaps = bareGaps(scene, { fps: 30, edges: true }); } catch { return []; }
    // The scene's first and last stretch come first: an edge is easy to miss in a list of cuts.
    gaps = [...gaps.filter((gap) => gap.edge), ...gaps.filter((gap) => !gap.edge)].filter((gap) => !only || gap.edge === only);
    if (!gaps.length) return [];
    const whole = { x: 0, y: 0, width: scene.width, height: scene.height };
    const lit = async (side) => {
      if (!side) return null;
      const color = side.layer.type === "rectangle" ? (typeof side.layer.fill === "string" ? side.layer.fill : null) : await boxColor(deps.mediaRoot, side.layer, side.time, whole).catch(() => null);
      return brightness(color);
    };
    const lines = [];
    for (const gap of gaps.slice(0, BARE_LINES)) {
      const [before, after] = [await lit(gap.before), await lit(gap.after)];
      const background = gap.background ? `the scene background ${gap.background} (brightness ${brightness(gap.background) ?? "?"})` : "the scene's background";
      const shot = (side, value) => `${refName(side.layer.id, codes)}${value === null ? "" : ` (brightness ${value})`}`;
      const closes = closeGap(gap, 30);
      const frames = `${gap.frames} ${gap.frames === 1 ? "frame" : "frames"}`;
      const measured = "30 fps, measured on the layers' own animations";
      if (gap.edge === "end") {
        const calls = [
          closes.extend ? `{op:"update_animation", animation:"${refName(closes.extend.animation, codes)}", properties:{start:${closes.extend.start}}} keeps ${refName(closes.extend.layer.id, codes)} to the end` : null,
          `{op:"update_scene", properties:{duration:${closes.shorten}}} ends the scene where ${refName(gap.before.layer.id, codes)} does`,
        ].filter(Boolean);
        lines.push(`bare background @${sec(gap.start)}s: ${frames} (${sec(gap.start)}–${sec(gap.end)} s) at the end of the scene show ${background} after ${shot(gap.before, before)}, cover ${Math.round(gap.cover * 100)}% at the lowest (${measured}); close it with ${calls.join(", or ")}`);
        continue;
      }
      if (gap.edge === "start") {
        lines.push(`bare background @0s: ${frames} (0–${sec(gap.end)} s) at the start of the scene show ${background} before ${shot(gap.after, after)}, cover ${Math.round(gap.cover * 100)}% at the lowest (${measured}); close it with `
          + (closes.earlier ? `{op:"update_animation", animation:"${refName(closes.earlier.animation, codes)}", properties:{start:0}} shows ${refName(closes.earlier.layer.id, codes)} from the first frame` : `a picture shown from the first frame, or words on the background`));
        continue;
      }
      const calls = [
        closes.extend ? `{op:"update_animation", animation:"${refName(closes.extend.animation, codes)}", properties:{start:${closes.extend.start}}} keeps ${refName(closes.extend.layer.id, codes)} until ${refName(gap.after.layer.id, codes)} is whole` : null,
        closes.full ? `{op:"delete_animation", animation:"${refName(closes.full.animation, codes)}"} starts ${refName(closes.full.layer.id, codes)} at full opacity` : null,
      ].filter(Boolean);
      lines.push(`bare background @${sec(gap.start)}s: ${gap.frames} ${gap.frames === 1 ? "frame" : "frames"} (${sec(gap.start)}–${sec(gap.end)} s) show ${background} between ${shot(gap.before, before)} and ${shot(gap.after, after)}, cover ${Math.round(gap.cover * 100)}% at the lowest (30 fps, measured on the layers' own animations)`
        + (calls.length ? `; close it with ${calls.join(", or ")}` : "; extend the shot before or start the next at full opacity"));
    }
    if (gaps.length > BARE_LINES) lines.push(`+${gaps.length - BARE_LINES} more bare stretches: ${gaps.slice(BARE_LINES, BARE_LINES + 6).map((gap) => `${sec(gap.start)}s`).join(", ")}`);
    return lines;
  }

  // A full-frame picture that leaves a strip of the frame uncovered for its whole shot (engine/quality/bareGaps.js
  // bareStrips): a fact line a picture (at most STRIP_LINES), with the edge, the px, the scale that covers it
  // and the call. `ids` limits it to some layers; `than` is the scene as it was: a layer prints only when its
  // strips are bigger than there.
  const STRIP_LINES = 2;

  function bareStripLines(scene, codes, { ids = null, than = null } = {}) {
    let strips;
    try { strips = bareStrips(scene, { fps: 30, ids }); } catch { return []; }
    if (!strips.length) return [];
    const total = (entry) => Object.values(entry.strips).reduce((sum, px) => sum + px, 0);
    let was = new Map();
    if (than) try { was = new Map(bareStrips(than, { fps: 30, ids }).map((entry) => [entry.layer.id, total(entry)])); } catch { was = new Map(); }
    strips = strips.filter((entry) => total(entry) > (was.get(entry.layer.id) ?? 0) + 1);
    const lines = strips.slice(0, STRIP_LINES).map((entry) => {
      const name = refName(entry.layer.id, codes);
      const sides = Object.entries(entry.strips).map(([side, px]) => `${px} px at the ${side}`).join(", ");
      const calls = [
        entry.scale ? `scale it ×${entry.scale.factor} about its pivot: {op:"update_layer", layer:"${name}", properties:{scaleX:${entry.scale.scaleX}, scaleY:${entry.scale.scaleY}}}` : null,
        entry.shift ? `or move it: {op:"update_layer", layer:"${name}", properties:{${Object.entries(entry.shift).map(([key, value]) => `${key}:${value}`).join(", ")}}}` : null,
      ].filter(Boolean);
      return `bare strip: ${name} leaves ${sides} of the frame uncovered for its whole shot (${sec(entry.start)}–${sec(entry.end)} s; nothing else covers it, 5 samples)${calls.length ? `; ${calls.join(" ")}` : ""}`;
    });
    if (strips.length > STRIP_LINES) lines.push(`+${strips.length - STRIP_LINES} more pictures with a bare strip: ${strips.slice(STRIP_LINES, STRIP_LINES + 6).map((entry) => refName(entry.layer.id, codes)).join(", ")}`);
    return lines;
  }

  // A face's advance in ems for a line of words: the installed face nearest the family and weight (typeRoles fit).
  async function faceAdvance() {
    const fonts = await loadFonts();
    return (line, family = "Inter", weight = 400) => {
      const faces = fonts.faces.filter((face) => face.style === "normal" && face.family.toLowerCase() === String(family).toLowerCase());
      const face = faces.sort((a, b) => Math.abs(a.weight - weight) - Math.abs(b.weight - weight))[0];
      if (!face?.font?.layout) return null;
      try { return { em: face.font.layout(line).advanceWidth / face.font.unitsPerEm, face: `${face.family} ${face.weight}` }; } catch { return null; }
    };
  }

  async function typeByJob(ops, document, projectId) {
    const list = (Array.isArray(ops) ? ops : [ops]).filter((op) => op && typeof op === "object" && (op.op ?? op.type) === "add_layer"
      && (op.layerType === "text" || (op.op === "add_layer" && op.type === "text")));
    // What the op says, at the top level or in properties, and every layer field it names under its
    // own name or another (color → fill, font → fontFamily, size 90 → fontSize, font-size → fontSize):
    // edit lifts and renames those later, so a field named any way is the agent's and is never filled.
    const OWN = new Set(["op", "type", "layerType", "sceneId", "scene", "properties", "animations", "name"]);
    const viewOf = (op) => ({ ...Object.fromEntries(Object.entries(op).filter(([key]) => !OWN.has(key))), ...(op.properties ?? {}) });
    const namedFields = (view) => {
      const fields = new Set();
      for (const [raw, value] of Object.entries(view)) {
        const key = /[-_]/.test(raw) ? raw.toLowerCase().replace(/[-_]+([a-z0-9])/g, (_, letter) => letter.toUpperCase()) : raw;
        fields.add(key);
        const pair = layerFieldPair(key, "text");
        for (const field of pair && typeof value === "number" ? pair.number : layerFieldAliases(key, "text")) fields.add(field);
      }
      return fields;
    };
    const wordsOf = (view) => [view.text, view.content, view.value, view.label, view.string].find((value) => typeof value === "string");
    const open = list.filter((op) => { const view = viewOf(op); const named = namedFields(view); return !named.has("fontFamily") && !named.has("fill") && textJob(wordsOf(view), view.role); });
    if (!open.length) return [];
    const labels = await deps.inspire?.typeLabels?.(projectId).catch(() => []) ?? [];
    // Without saved type labels only a text that names its role (its job) is filled; other text keeps the plain defaults.
    const bare = labels.length ? open : open.filter((op) => viewOf(op).role);
    if (!bare.length) return [];
    const { measured, skipped } = await measuredTypeLabels(projectId, labels);
    const advance = await faceAdvance();
    const picks = await briefPicks(document, (await agentState.read(projectId).catch(() => null))?.brief, (await loadFonts()).faces ?? []);
    const said = [];
    const lines = Object.assign(skippedLabelLines(await unsaidSkips(projectId, skipped, said)), { said });
    // A show's time as seconds: a number, or "cue:<name>" read from the project's cues; else null.
    const secondsOf = (value) => {
      if (Number.isFinite(Number(value)) && value !== null && value !== "") return Number(value);
      const cue = typeof value === "string" && /^cue:/.test(value) ? (document.cues ?? []).find((one) => one.name === value.slice(4)) : null;
      return Number.isFinite(cue?.time) ? cue.time : null;
    };
    for (const op of bare) {
      const view = viewOf(op);
      const named = namedFields(view);
      const job = textJob(wordsOf(view), view.role);
      const scene = document.scenes.find((one) => one.id === op.sceneId || one.name === (op.scene ?? op.sceneId)) ?? document.scenes[0];
      const timed = Array.isArray(op.animations) ? op.animations : [];
      // When it shows: its show animation, else its mediaStart (or startTime, playStart), else the scene's start.
      const showStarts = timed.filter((entry) => /show/.test(String(entry?.kind ?? entry?.preset?.id ?? entry?.preset ?? ""))).map((entry) => secondsOf(entry.start ?? entry.at));
      const windowStart = [view.mediaStart, view.startTime, view.playStart].find((value) => value !== undefined);
      const starts = [...showStarts, ...(windowStart !== undefined ? [secondsOf(windowStart)] : [])];
      const shownAt = starts.filter((value) => value !== null).length ? Math.min(...starts.filter((value) => value !== null)) : 0;
      const follow = await followFace(document, scene, job, view.role, picks);
      const base = { scene, labels: measured, text: wordsOf(view), advance, follow };
      let { properties: chosen, from } = jobTreatment(job, base);
      // The fill (and a subtitle's edge) against the picture behind the box at the text's own time.
      if (!named.has("fill")) {
        const box = Object.fromEntries(["x", "y", "width", "height"].map((field) => [field, Number.isFinite(Number(view[field])) && view[field] !== "" ? Number(view[field]) : chosen[field]]));
        const behind = Object.values(box).every(Number.isFinite) ? await colorBehind(scene, box, shownAt) : null;
        if (behind) ({ properties: chosen, from } = jobTreatment(job, { ...base, behind }));
      }
      // Only fields the op left out are filled: every value the agent gave stays.
      const filled = Object.fromEntries(Object.entries(chosen).filter(([field]) => !named.has(field)));
      op.properties = { ...filled, ...(op.properties ?? {}) };
      const name = op.name ?? view.name ?? view.id ?? "text";
      let entrance = "";
      if (job === "payoff") {
        const isShow = (entry) => ["show", "hide", "preset-show", "preset-hide"].includes(String(entry?.kind ?? entry?.preset?.id ?? entry?.preset ?? ""));
        const entranceNamed = timed.some((entry) => !isShow(entry) && (entry?.preset?.mode ?? entry?.mode ?? "in") !== "out");
        // A show at a time kino cannot read here ("after:x") gets no entrance rather than one at the wrong time.
        if (!entranceNamed && !starts.includes(null)) {
          const { animation, why } = payoffEntrance(starts.length ? Math.min(...starts) : 0, document.cues ?? []);
          op.animations = [...timed, animation];
          entrance = `; entrance: ${why}`;
        }
      }
      const shown = { ...filled, ...view };
      const face = shown.fontFamily ? `${shown.fontFamily} ${shown.fontWeight ?? 400}` : `weight ${shown.fontWeight ?? 400}`;
      lines.push(`type: ${name} as ${job} from ${from}: ${face}, ${shown.fontSize ?? filled.fontSize} px, fill ${filled.fill ?? shown.fill}${filled.strokeWidth ? `, edge ${filled.strokeWidth} px` : ""}${entrance} (fields of the layer; update_layer changes any)`);
    }
    return lines;
  }

  return { bareGapLines, bareStripLines, briefPicks, buildSketch, documentWith, faceAdvance, librarySample, libraryStill, libraryWarm, measuredTypeLabels, typeByJob, unsaidSkips };
}
