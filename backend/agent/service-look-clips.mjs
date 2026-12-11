// Clip/source look modes, footage shot/hero sheets, reference looks, and clip event summaries.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { createHash } from "node:crypto";
import { speedAnimations } from "../../engine/animation.js";
import { FootageError } from "../footage-finder/actions.mjs";
import { footageSheet, foundClipTag, GROUP_TILES_MOST, groupClips, groupLine } from "../footage-finder/sheet.mjs";
import { createDocument, createLayer, createScene, parseDocument } from "../../engine/model.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { refName, sec } from "./describe.mjs";
import { measureFootage } from "../footage/analyze.mjs";
import { fileMoments, HEROES_NOT_PICKED, HEROES_PLACED, heroLine, heroPlaces, heroPlacesLine, heroPrompts, highlightScore, rankHeroes, songPlaces } from "../footage/heroes.mjs";
import { burnedSubtitlesCurrent, burnedTextCurrent, burnedTextLine } from "../footage/burned-text.mjs";
import { subtitleRanges } from "../../engine/footage/burned.js";
import { videoScene } from "./quality.mjs";
import { isMusicLayer } from "../../engine/quality/rules/sound.js";
import { songPieces } from "../../engine/musicMap.js";
import { planClips } from "./clips-sheet.mjs";
import { sceneKey, SOURCE_EDGE, SOURCE_EDGE_RANGE } from "./look.mjs";
import { sceneShots } from "../../engine/sceneShots.js";
import { edgeSpans } from "../../engine/spanCuts.js";
import { boxesAt, cropOnSource, insideShare } from "../../engine/sourceView.js";
import { mediaFrameState, mediaPlaybackRange, mediaSceneTime, mediaSoundTime } from "../../engine/playback.js";
import { constantSpeed, isRemapped, isReversed } from "../../engine/mediaTime.js";
import { visionBoxes } from "../cutout/cutout.mjs";
import { decodeVector } from "../music-embed.mjs";
import { originReferenceLine, REFERENCE_LOOKUP } from "./seen-names.mjs";
import { existsSync } from "node:fs";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { clipLines, clipLinesText, clipSoundText, readClipSound } from "../../engine/speech.js";
import { numbersLine, refId, takeStretch } from "../inspire.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, LINE_NEAR, lineTrim } from "./service-help.mjs";

export function createServiceLookClips(ctx) {
  const { agentState, deps, footageActions, footageCache, footageStepShown, heroCache, look, transcripts } = ctx;
  // Whether the person turned on sound search in Settings (backend/sound-search.mjs).
  const soundSearchOn = () => Boolean(deps.soundSearch?.enabled?.());

  // Songs can be found without the web search switch (YouTube through yt-dlp; index.mjs sets
  // songSearch), so the no-music fix and the sound stop push a real song.
  const songSearchOn = () => Boolean(deps.songSearch?.()) || soundSearchOn();

  // Whether a need may offer found footage: the footage finder is here, its topic is offered and
  // web search is on (the same Settings switch as sound search).
  const footageSearchOn = () => Boolean(footageActions && footageStepShown && soundSearchOn());

  async function soundFilesFor(document) {
    const playing = new Set((document.scenes ?? []).flatMap((scene) => scene.layers ?? []).filter((layer) => layer.type === "audio").map((layer) => layer.src));
    const media = (await deps.listMedia?.()) ?? [];
    return media.some((item) => String(item.mime ?? "").startsWith("audio/") && mediaAllowedIn(item, document.id) && !playing.has(item.src ?? `/api/media/${item.id}`));
  }

  // A library file's record (<mediaRoot>/<id>.json) for a layer's src, or null.
  async function mediaRecord(src) {
    const id = mediaIdFromSource(src);
    if (!id || !deps.mediaRoot || !existsSync(path.join(deps.mediaRoot, id))) return null;
    try { return JSON.parse(await readFile(path.join(deps.mediaRoot, `${id}.json`), "utf8")); }
    catch { return null; }
  }

  // {src: file name} for the board's shots' media, as the library lists them.
  async function shotFileNames(board) {
    const names = {};
    for (const shot of board.shots ?? []) {
      if (shot.media === "none" || shot.media in names) continue;
      names[shot.media] = (await mediaRecord(shot.media))?.name ?? null;
    }
    return names;
  }

  // A file's shots (backend/shot-detection.mjs): { shots } or { shots: null, reason }.
  async function fileShots(src, options) {
    if (!deps.mediaShots) return { shots: null, reason: "this kino service has no shot finder" };
    try { return await deps.mediaShots(src, options); }
    catch (error) { return { shots: null, reason: String(error?.message ?? error).split("\n")[0].slice(0, 200) }; }
  }

  // The shots of a scene (sceneShots.js), with a line for each file whose shots are unknown.
  // options.saved: only shots already saved in the media records (no FFmpeg run).
  async function shotsOf(scene, options) {
    const found = new Map();
    for (const layer of scene.layers) {
      if (layer.type === "video" && layer.visible !== false && layer.src && !found.has(layer.src)) found.set(layer.src, await fileShots(layer.src, options));
    }
    const { shots, unknown } = sceneShots(scene, (layer) => found.get(layer.src)?.shots ?? null);
    const unknownLines = [];
    for (const src of new Set(unknown.map((id) => scene.layers.find((layer) => layer.id === id)?.src))) {
      const name = (await mediaRecord(src))?.name ?? String(src).replace(/^\/api\/media\//, "");
      unknownLines.push(`shots in ${name} unknown: ${found.get(src)?.reason ?? "not found"}`);
    }
    return { shots, unknownLines };
  }

  // look {mode:"reference", ref, t?, page?}: the frame strips Inspire kept of a measured reference
  // (backend/measure/strips.mjs): with t, the strip nearest t and its neighbors; else a page of 6.
  // Without ref it lists the project's saved references, one line each, to pick from.
  async function referenceLook(input, projectId) {
    if (!deps.inspire) throw new AgentError("failed", "Inspire is not available here.");
    if (input.ref == null || String(input.ref).trim() === "") {
      const view = await deps.inspire.projectView(projectId);
      const takes = (await deps.inspire.savedTakes?.(projectId).catch(() => null)) ?? {};
      const lines = view.saved.map((saved) => view.refs[saved]).filter(Boolean).map((ref) => `${ref.id} ${JSON.stringify(ref.title ?? "")} · ${numbersLine(ref)}${takes[ref.id] ? ` · takes: ${takes[ref.id]}` : ""}`);
      const how = 'look {mode:"reference", ref:"<id>", t?} shows one\'s frame strips';
      return { text: lines.length ? `saved references ${lines.length} (${how}):\n${lines.join("\n")}`
        : `saved references: none in this project. library {topic:"inspire", search:${JSON.stringify(await ctx.findSearchFor(projectId))}} finds some; name:"save yt:<id>", take:"<what this edit takes>" saves one, name:"copy <project>" copies another project's.`,
      extra: { saved: view.saved } };
    }
    const id = refId(String(input.ref ?? ""));
    if (!id) throw new AgentError("bad_input", 'reference needs ref: a measured reference from library {topic:"inspire"}, such as yt:dQw4w9WgXcQ.');
    const kept = await deps.inspire.stripsFor(id);
    if (!kept) {
      const ref = await deps.inspire.reference(id);
      if (!ref) throw new AgentError("not_found", `${id} is not in kino's references: library {topic:"inspire", name:"${id}"} adds and measures it.`);
      throw new AgentError("not_ready", `${id} has no frame strips (${ref.state === "measured" ? "measured before kino kept strips" : numbersLine(ref)}). library {topic:"inspire", name:"measure ${id}"} measures it again.`);
    }
    const { sheet } = await import("../measure/strips.mjs").then(({ referenceSheet }) => ({ sheet: referenceSheet }));
    // Its take (a save's) shows here; when the take names a stretch, the strips open at its start.
    const take = (await deps.inspire.savedTakes?.(projectId).catch(() => null))?.[id];
    const stretch = take ? takeStretch(take, (await deps.inspire.reference(id).catch(() => null))?.duration) : null;
    const at = Number.isFinite(input.t) ? input.t : input.page == null && stretch ? stretch.from : null;
    const made = await sheet(kept.folder, kept.strips, { t: at, page: input.page ?? 1 });
    // Studied: the order step and the final render's reference gate count it (brief.mjs orderStep).
    // Which strip times were shown, per reference: `seen` labels only a moment that was looked at.
    await agentState.update(projectId, (draft) => {
      draft.studied = [...new Set([...(draft.studied ?? []), id])].slice(-20);
      draft.shown = { ...(draft.shown ?? {}), [id]: [...new Set([...(draft.shown?.[id] ?? []), ...made.shown.map((strip) => strip.at)])].slice(-60) };
    });
    // The next label: the reference's first open moment, with its ready call (look at it first when this look missed it).
    const open = (await deps.inspire.seenStatus?.(projectId).catch(() => ({})))?.[id]?.open ?? null;
    const labelNow = open != null && made.shown.some((strip) => Math.abs(strip.at - open) < 0.01);
    const labelCall = open == null ? null : labelNow ? nextOf("library", { topic: "inspire", name: `seen ${id} @${open} <kinds>: <what you see>` }) : nextOf("look", { mode: "reference", ref: id, t: open });
    const rows = made.shown.map((strip) => `${strip.at}s ${strip.kinds.join("+")}`).join(" · ");
    const where = at != null ? `nearest ${at}s${Number.isFinite(input.t) ? "" : ", the start of your take"}` : `page ${Math.min(made.pages, input.page ?? 1)} of ${made.pages}`;
    // A studied edit whose title has the subject's origin word also leads to that footage.
    // (Without an origin word it reads nothing more: no second reference lookup.)
    const { found } = await ctx.originFootageFor(projectId);
    const origin = found ? originReferenceLine(found, (await deps.inspire.reference(id).catch(() => null))?.title) : "";
    // look {mode:"reference", ref, t, seen:"overlay, made: green outline"} looks and labels that moment in one call
    // (the same label as library inspire "seen <ref> @<moment> <kinds>: <words>", saved after the look).
    let labeled = "";
    let labeledNext = null;
    if (typeof input.seen === "string" && input.seen.trim()) {
      const moments = (await deps.inspire.seenStatus?.(projectId).catch(() => ({})))?.[id]?.moments ?? [];
      const target = moments.filter((moment) => made.shown.some((strip) => Math.abs(strip.at - moment) < 0.01))
        .sort((a, b) => Math.abs(a - (at ?? a)) - Math.abs(b - (at ?? b)))[0];
      if (target === undefined) labeled = `\nseen not saved: this look shows no one of its moments${moments.length ? ` (${moments.join(", ")}): look {mode:"reference", ref:"${id}", t:<one of them>, seen:"<kinds>: <what you see>"}` : ""}.`;
      else {
        try {
          const saved = await ctx.inspire({ project: projectId }, `seen ${id} @${target} ${input.seen.trim()}`, "");
          labeled = `\n${saved.text}`;
          labeledNext = saved.nextCall ?? null;
        } catch (error) { labeled = `\nseen not saved: ${error.message}`; }
      }
    }
    return { image: { png: made.png }, text: `reference ${id} strips (${where}): ${rows}. Each row: 6 frames 1/12 s apart from 0.25 s before the moment, 240 px wide.${take ? `\nyour take: ${take}` : ""}\n${REFERENCE_LOOKUP}${origin ? `\n${origin}` : ""}${labeled}`, extra: { ref: id, strips: made.shown }, nextCall: labeledNext ?? labelCall };
  }

  // look {mode:"source", layer, t?, width?}: the whole source frame of a video layer at scene time
  // t (default the middle of its Play range), with a % grid, the scene's crop on it and the
  // subject boxes (the agent's, from mark_subject, and Apple Vision's on a Mac), beside the result.
  // look {mode:"source", layer:"<an imported video's file name>"}: the whole clip before it is in
  // the video, 12 frames spread over the file (file seconds on each): one sheet, no FFmpeg sheets.
  // times:[…] (file seconds) draws those frames instead, for a video layer too.
  const sourceSrc = (item) => item.src ?? `/api/media/${item.id}`;

  // One line naming a clip's measured events (footage/events.mjs; measured once, kept beside the
  // file): "events (file s): impact 1.5 contact right · light 3.08 from 3 · …".
  async function clipEventsOf(src) {
    const id = mediaIdFromSource(src);
    if (!id || !deps.mediaRoot) return null;
    const record = ((await deps.listMedia?.()) ?? []).find((item) => item.id === id);
    if (!record) return null;
    const measured = await footageCache.video(path.join(deps.mediaRoot, id), { width: record.width, height: record.height, duration: record.duration });
    return Array.isArray(measured.events) ? measured.events : null;
  }

  async function clipEventsLine(src, record) {
    const id = mediaIdFromSource(src);
    if (!id || !deps.mediaRoot) return "events: not measured (not in kino's media folder)";
    let measured;
    try { measured = await footageCache.video(path.join(deps.mediaRoot, id), { width: record.width, height: record.height, duration: record.duration }); }
    catch (error) { return `events: not measured (${String(error?.message ?? error).split("\n")[0].slice(0, 120)})`; }
    if (!Array.isArray(measured.events)) return `events: not measured (${measured.eventsError ?? "unknown"})`;
    const shown = [...measured.events].sort((a, b) => b.confidence - a.confidence).slice(0, 12).sort((a, b) => a.t - b.t);
    const words = shown.map((event) => (event.kind === "impact" ? `impact ${sec(event.t)} ${event.how}${event.dir ? ` ${event.dir}` : ""}${event.frames ? ` ${event.frames}f` : ""}`
      : event.kind === "light" ? `light ${sec(event.t)} from ${sec(event.from)}`
        : `motion ${event.dir} ${sec(event.t)}-${sec(event.to)}`));
    const drawn = measured.drawing ? `drawn on ${measured.drawing.frames}s (${measured.drawing.perSecond} drawings a second)` : null;
    const more = measured.events.length > shown.length ? ` (the ${shown.length} surest of ${measured.events.length})` : "";
    return `events (file s)${more}: ${[...words, ...(drawn ? [drawn] : [])].join(" · ") || "no impacts, light changes or steady motion found"}.`;
  }

  // The text burned into a clip's frames (backend/footage/burned-text.mjs) as one line: kept on its
  // record, else read now through the frame facts (videoFacts, one at a time), else null.
  async function burnedTextOf(src, record) {
    // A screen recording kino made: its lettering is what it shows (check skips it too).
    if (record?.recording) return null;
    const id = mediaIdFromSource(src);
    // A record read before static overlays were measured (version 1) is read again once.
    const kept = burnedTextCurrent(record) ? record.burnedText : null;
    // A record read by an older reader answers with that read while it is read again in the
    // background: a read decodes the whole file and reads are one at a time, so look waited for its
    // file and every file a check had queued (5 to 7 s each for 24 to 30 s 1440p clips). Only a
    // file never read is waited for.
    if (!kept && record?.burnedText && id && deps.videoFacts) {
      Promise.resolve(deps.videoFacts(id, record)).catch(() => null);
      return burnedTextLine(record.burnedText);
    }
    const burned = kept ?? (id && deps.videoFacts ? (await Promise.resolve(deps.videoFacts(id, record)).catch(() => null))?.burnedText : null) ?? record?.burnedText;
    return burnedTextLine(burned);
  }

  async function clipOverview(input, { fonts, document = null, state = null }, src = null) {
    if (!src) {
      const wanted = String(input.layer).trim().toLowerCase();
      const bare = (name) => String(name ?? "").toLowerCase().replace(/\.[a-z0-9]+$/, "");
      const media = (await deps.listMedia?.()) ?? [];
      // A found clip's code (F4.13, as look source lists it) names its file; one of this project's first.
      const coded = media.filter((entry) => foundClipTag(entry, state?.footage)?.label.toLowerCase() === wanted);
      const item = media.find((entry) => [entry.id, entry.src, entry.name].some((value) => String(value ?? "").toLowerCase() === wanted))
        ?? coded.find((entry) => !document || mediaAllowedIn(entry, document.id)) ?? coded[0]
        ?? media.find((entry) => bare(entry.name) === bare(wanted));
      src = item ? sourceSrc(item) : null;
    }
    const record = src ? await mediaRecord(src) : null;
    if (!(record?.width > 0 && record?.height > 0 && record?.duration > 0) || record.hasVideo === false || /^(audio|image)\//.test(String(record.mime ?? ""))) return null;
    const asked = Array.isArray(input.times) && input.times.length ? input.times : null;
    if (asked && !asked.every((time) => Number.isFinite(time) && time >= 0)) throw new AgentError("bad_input", "times are file seconds (0 or more).");
    const last = Math.max(0, record.duration - 1 / 30);
    const count = asked ? Math.min(asked.length, 24) : 12;
    const times = asked ? asked.slice(0, 24).map((time) => sec(Math.min(time, last))) : Array.from({ length: count }, (_, index) => sec(((index + 0.5) / count) * record.duration));
    const scene = parseDocument(createDocument({ id: "source-view", name: "source", scenes: [createScene({
      id: "overview", name: "overview", width: record.width, height: record.height, duration: record.duration, background: "#000000",
      layers: [createLayer("video", { id: "source", name: "source", src, x: 0, y: 0, width: record.width, height: record.height,
        mediaStart: 0, mediaOffset: 0, mediaSourceDuration: record.duration, volume: 0 })],
    })] })).scenes[0];
    // A shot's edge frames (a whip, flash, black or card frame the shot finder marks): a tile on one says edge.
    const edges = edgeSpans(record.shots);
    const onEdge = (time) => edges.some((edge) => time >= edge.from - 1e-3 && time < edge.to - 1e-3);
    const image = await look.sheetImage({ scene, fonts, key: sceneKey(scene, fonts) }, { times, labels: times.map((time, index) => `${index + 1} · ${time}s${onEdge(time) ? " · edge" : ""}`) });
    const edgeLine = edges.length ? `edge frames (file s; whip, flash, black or card frames at a shot's start or end, which imports and boards leave out): ${edges.slice(0, 8).map((edge) => `${sec(edge.from)}-${sec(edge.to)} (${edge.frames} at a shot's ${edge.where})`).join(" · ")}${edges.length > 8 ? ` +${edges.length - 8}` : ""}.` : null;
    // The clip's own sound, as a layer of this file shows it (heard lines, language, sounds).
    const heard = document ? await clipSoundLine(src, document) : null;
    const soundLine = heard?.text ? `sound: ${heard.text} (file s)` : null;
    const burned = await burnedTextOf(src, record);
    const text = asked
      ? [`source ${record.name} (${record.width}×${record.height}, ${sec(record.duration)} s): file ${times.join(", ")} s${asked.length > 24 ? " (the first 24)" : ""}.`, ...(edgeLine ? [edgeLine] : []), ...(soundLine ? [soundLine] : []), ...(burned ? [burned] : [])].join("\n")
      : [`source ${record.name} (${record.width}×${record.height}, ${sec(record.duration)} s): the whole clip in ${count} frames, labeled with file seconds.`,
        await clipEventsLine(src, record),
        ...(edgeLine ? [edgeLine] : []),
        ...(soundLine ? [soundLine] : []),
        ...(burned ? [burned] : []),
        `Exact frames: times:[…] (file seconds). For a crop, add it as a layer and look {mode:"source", layer, t}.`].join("\n");
    return { image, text, extra: { ...(heard?.said.length ? { heard: heard.said } : {}), file: { src, name: record.name, width: record.width, height: record.height, duration: record.duration }, times } };
  }

  // The lines a video file says (engine/speech.js clipLines), from its saved transcript only: [] for
  // a song, a file with no transcript yet or one with no line. With `make`, whisper reads it first.
  async function savedLinesOf(src, document, most = 3, make = false) {
    const id = mediaIdFromSource(src);
    if (!id || !deps.mediaRoot) return [];
    const file = path.join(deps.mediaRoot, id);
    try {
      if (!existsSync(file) || await ctx.isMusicFile(file)) return [];
      const layer = { src };
      // A transcript heard before the brief's names changed still says what the clip says.
      const saved = await transcripts.saved?.(file, document, layer, { any: true });
      // With make (look source), a clip with voice is also heard in its own language once
      // (transcribe.mjs heard; a saved language check or transcript is read, not made again).
      if (!make || saved?.language) return clipLines(saved, { most });
      const english = saved ?? await transcripts.get(file, document, layer);
      return clipLines((await transcripts.heard?.(file, document, layer, english).catch(() => null)) ?? english, { most });
    } catch { return []; }
  }

  // A video file's {lufs, voice} for look source, from its saved transcript (null for a song, a
  // missing file or no sound).
  async function clipSoundOf(src, document) {
    const id = mediaIdFromSource(src);
    if (!id || !deps.mediaRoot) return null;
    const file = path.join(deps.mediaRoot, id);
    try {
      if (!existsSync(file) || await ctx.isMusicFile(file)) return null;
      const lufs = await ctx.clipLufs(file);
      if (lufs === null) return null;
      const saved = await transcripts.saved?.(file, document, { src }, { any: true });
      const read = saved ? readClipSound(saved) : null;
      const sounds = await ctx.clipSounds(file);
      return { lufs, voice: read?.voice ?? [], ...(read?.language ? { language: read.language, p: read.p } : {}), sounds };
    } catch { return null; }
  }

  // What a file says and how loud it is, as look source writes it: {said, text} (text "" for a song
  // or a silent file). Reads the transcript once if it has none yet (savedLinesOf make).
  async function clipSoundLine(src, document) {
    const said = await savedLinesOf(src, document, 3, true);
    const sound = await clipSoundOf(src, document);
    return { said, text: sound ? clipSoundText({ ...sound, lines: said }, 3) : said.length ? clipLinesText(said, 3) : "" };
  }

  // Lines the video's footage says that no layer plays: from saved transcripts only (import, compose,
  // a full check or look source {layer} make them). Null when a footage layer plays speech, when
  // none says a line, or when these lines were already named (state.linesNamed). Otherwise
  // {text, key}: the line to say once, with the call that keeps one. A line the layer plays only
  // part of, or misses by LINE_NEAR seconds or less, is named with the file seconds it plays, so
  // the trim can move; so is a line on a layer not at speed 1 (keep_line needs speed 1). The song
  // alone stays a valid choice: no finding, no next call.
  async function linesToName(document, codes, state) {
    const scene = videoScene(document);
    if (!scene) return null;
    // One entry a line of a file: the layer that plays most of it (a whole line at speed 1 first).
    const found = new Map();
    for (const layer of scene.layers) {
      if ((layer.type !== "video" && layer.type !== "audio") || !layer.src || layer.enabled === false) continue;
      // Every line of the file: a short line this layer does not play must not hide one it does.
      const lines = await savedLinesOf(layer.src, document, Infinity);
      if (!lines.length) continue;
      // The same predicate as the speech checks (quality.mjs heardSpeech): a layer at volume 0 is not heard.
      if (Number(layer.volume ?? 1) > 0 || (layer.animations ?? []).some((animation) => animation?.to && "volume" in animation.to)) return null;
      const range = mediaPlaybackRange(layer, scene.duration);
      if (!range) continue;
      const slowed = isRemapped(layer);
      // The file seconds the layer plays (a layer at another speed reads them off its sound clock).
      const ends = slowed ? [range.offset, mediaSoundTime(layer, range.end)] : [range.offset, range.offset + range.duration];
      const plays = [Math.min(...ends), Math.max(...ends)];
      for (const line of lines) {
        const overlap = Math.min(plays[1], line.end) - Math.max(plays[0], line.start);
        if (overlap < -LINE_NEAR) continue;
        const whole = !slowed && line.start >= plays[0] - 1e-6 && line.end <= plays[1] + 1e-6;
        const at = (file) => Math.round((range.start + file - range.offset) * 10) / 10;
        // Why keep_line cannot take the line as the layer plays it (it needs speed 1, forwards, every frame).
        const how = slowed ? remapReason(layer) : "";
        const entry = { layer: refName(layer.id, codes), src: layer.src, text: line.text, whole, overlap, plays, line, from: at(line.start), to: at(line.end),
          speed: slowed ? constantSpeed(layer) : 1, how, mediaStart: layer.mediaStart ?? 0, sceneStart: range.start, offset: range.offset };
        const key = `${layer.src} ${line.start}`;
        const known = found.get(key);
        if (!known || (entry.whole - known.whole || entry.overlap - known.overlap) > 0) found.set(key, entry);
      }
    }
    if (!found.size) return null;
    // Whole lines in scene order, then lines at speed 1 (only the trim moves), each by how much of it plays.
    const named = [...found.values()].sort((a, b) => (b.whole - a.whole) || (a.whole ? a.from - b.from : !!a.how - !!b.how || b.overlap - a.overlap));
    const key = createHash("sha256").update(JSON.stringify(named.map((line) => [line.src, line.text]))).digest("hex").slice(0, 16);
    if (state?.linesNamed === key) return null;
    const file = (seconds) => seconds.toFixed(1);
    const shown = named.slice(0, 3).map((line) => `${line.layer} "${line.text.replaceAll('"', "'")}" ${line.whole ? `${line.from}-${line.to} s`
      : `plays ${file(line.plays[0])}-${file(line.plays[1])}, line at ${file(line.line.start)}-${file(line.line.end)}${line.how ? ` (${line.how})` : ""}`}`);
    // The song to dip: a music layer that is not one of the clips with lines.
    const talking = new Set(named.map((line) => line.src));
    const song = scene.layers.find((layer) => !talking.has(layer.src) && isMusicLayer(layer, scene));
    const duck = song ? { duck: refName(song.id, codes) } : {};
    const [first] = named;
    // keep_line {line} finds the words the layer plays: a cut-off line at speed 1 gets its trim
    // moved in the same edit (the layer keeps its length unless the line is longer). A line
    // clipLines shortened ("…") is kept by its scene seconds, since its words are not all shown.
    const trim = first.whole || first.how ? null : lineTrim(first);
    // Scene seconds of a file second: after the trim, mediaStart plays file second mediaOffset.
    const sceneAt = (seconds, step) => Math[step]((trim ? first.mediaStart + seconds - trim.offset : first.sceneStart + seconds - first.offset) * 100) / 100;
    const what = first.text.endsWith("…") ? { from: sceneAt(first.line.start, "floor"), to: sceneAt(first.line.end, "ceil") } : { line: first.text };
    const ops = [...(trim ? [{ op: "update_layer", layer: first.layer, properties: trim.properties }] : []),
      { op: "keep_line", layer: first.layer, ...what, ...duck }, { op: "isolate_voice", layer: first.layer }];
    const keep = first.how
      ? ` To keep one, set its layer to speed 1, forwards, then trim it to the line and keep_line ${JSON.stringify({ op: "keep_line", layer: first.layer, line: first.text, ...duck })}.`
      : ` Keep one under the song: edit ${JSON.stringify({ ops })}.`;
    const text = `lines: your clips say ${named.length} line${named.length === 1 ? "" : "s"} and none is heard: ${shown.join(" · ")}${named.length > 3 ? ` +${named.length - 3} more` : ""}.${keep} The song alone is a choice too.`;
    return { text, key };
  }

  // Why keep_line cannot take a layer as it plays (it needs speed 1, forwards, every frame).
  const remapReason = (layer) => constantSpeed(layer) !== 1 ? `speed ${constantSpeed(layer)}` : isReversed(layer) ? "backwards" : "speed animated or own frame rate";

  // The lines the scene's clips say within the stretch each plays, from saved transcripts only:
  // [{layer, src, text, from, to (scene s), heard (the layer is not at volume 0), slowed,
  // how, speedAnimations (when slowed)}].
  // With partial, a line the layer plays 0.3 s or more of comes too ({partial: true}, from/to the
  // part it plays): speech_unplayed hears a clip trimmed into a line (run 6's scream clip).
  async function sceneLines(scene, document, codes, { partial = false } = {}) {
    const found = [];
    for (const layer of scene.layers) {
      if ((layer.type !== "video" && layer.type !== "audio") || !layer.src || layer.enabled === false) continue;
      const lines = await savedLinesOf(layer.src, document, Infinity);
      const range = lines.length ? mediaPlaybackRange(layer, scene.duration) : null;
      if (!range) continue;
      // The same predicate as the speech checks (quality.mjs heardSpeech): a layer at volume 0 is not heard.
      const heard = Number(layer.volume ?? 1) > 0 || (layer.animations ?? []).some((animation) => animation?.to && "volume" in animation.to);
      const slowed = isRemapped(layer);
      // The file seconds the layer plays: a layer at another speed reads them off its sound clock.
      const ends = slowed ? [range.offset, mediaSoundTime(layer, range.end)] : [range.offset, range.offset + range.duration];
      const plays = [Math.min(...ends), Math.max(...ends)];
      for (const line of lines) {
        const whole = line.start >= plays[0] - 1e-6 && line.end <= plays[1] + 1e-6;
        const part = !whole && partial && Math.min(plays[1], line.end) - Math.max(plays[0], line.start) >= 0.3;
        if (!whole && !part) continue;
        // Scene seconds of a file second, to 0.01 (a slowed layer maps it back through its clock).
        const at = (file, step) => {
          const time = slowed ? mediaSceneTime(layer, file) : range.start + file - range.offset;
          return Number.isFinite(time) ? Math[step](time * 100) / 100 : null;
        };
        const times = whole ? [at(line.start, "floor"), at(line.end, "ceil")] : [at(Math.max(plays[0], line.start), "ceil"), at(Math.min(plays[1], line.end), "floor")];
        if (times.some((time) => time == null)) continue;
        const [from, to] = times.sort((a, b) => a - b);
        found.push({ layer: refName(layer.id, codes), layerId: layer.id, src: layer.src, text: line.text, from, to, heard, slowed, ...(part ? { partial: true } : {}),
          ...(slowed ? { how: remapReason(layer), speedAnimations: speedAnimations(layer).map((animation) => refName(animation.id, codes)) } : {}) });
      }
    }
    return found.sort((a, b) => a.from - b.from);
  }

  const nameLinesOnce = (projectId, key) => agentState.update(projectId, (draft) => { draft.linesNamed = key; });

  // look {mode:"source"} with no layer: every clip and picture of the project (imported for it or
  // on a layer), 3 to 6 frames each, laid out by clips-sheet.mjs planClips; page:n past one page.
  // The person's own files come first; found clips (footage-finder) follow, one block per video
  // they came from ("F1: 12 shots"), one frame a shot (footage-finder/sheet.mjs groupClips).
  async function clipsOverview(input, { document, codes, fonts, state }) {
    const used = new Map();
    for (const scene of document.scenes) for (const layer of scene.layers) {
      if (!["video", "image"].includes(layer.type) || typeof layer.src !== "string") continue;
      used.set(layer.src, [...(used.get(layer.src) ?? []), refName(layer.id, codes)]);
    }
    const media = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => /^(video|image)\//.test(String(item.mime ?? ""))
      && (mediaAllowedIn(item, document.id) || used.has(sourceSrc(item))));
    const clips = [];
    for (const item of media) {
      const record = await mediaRecord(sourceSrc(item));
      if (!(record?.width > 0 && record?.height > 0)) continue;
      const video = /^video\//.test(String(record.mime ?? item.mime)) && record.hasVideo !== false && record.duration > 0;
      // The person's own clips come first (groupClips), then found clips grouped by video.
      clips.push({ src: sourceSrc(item), name: record.name ?? item.name, record, video, layers: used.get(sourceSrc(item)) ?? [], tag: foundClipTag(item, state?.footage) });
    }
    if (!clips.length) throw new AgentError("not_found", 'No clips or pictures in this project yet: project {action:"import", file} brings one in.');
    clips.sort((a, b) => String(a.name).localeCompare(String(b.name), undefined, { numeric: true }));
    const entries = groupClips(clips);
    const own = entries.filter((entry) => !entry.group).length;
    const middle = (clip) => (clip.video ? sec(clip.record.duration / 2) : 0);
    const { blocks, pages } = planClips(entries.map((entry) => {
      const [clip] = entry.clips;
      return { width: clip.record.width, height: clip.record.height, duration: clip.video ? clip.record.duration : 0,
        ...(entry.group ? { times: entry.clips.slice(0, GROUP_TILES_MOST).map(middle) } : {}) };
    }));
    const pageNumber = Math.min(pages.length, Math.max(1, Math.round(Number(input.page) || 1)));
    const page = pages[pageNumber - 1];
    const clipScene = (clip) => parseDocument(createDocument({ id: "source-view", name: "source", scenes: [createScene({
      id: "clip", name: "clip", width: clip.record.width, height: clip.record.height, duration: clip.video ? clip.record.duration : 1, background: "#000000",
      layers: [clip.video
        ? createLayer("video", { id: "source", name: "source", src: clip.src, x: 0, y: 0, width: clip.record.width, height: clip.record.height, mediaStart: 0, mediaOffset: 0, mediaSourceDuration: clip.record.duration, volume: 0 })
        : createLayer("image", { id: "source", name: "source", src: clip.src, x: 0, y: 0, width: clip.record.width, height: clip.record.height })],
    })] })).scenes[0];
    const layersOf = (list) => [...new Set(list.flatMap((clip) => clip.layers))];
    const drawn = [];
    for (const place of page.places) {
      const entry = entries[place.index];
      const times = blocks[place.index].times;
      if (entry.group) {
        // One frame a found shot, from the middle of its clip.
        const tiles = [];
        for (const [index, clip] of entry.clips.slice(0, GROUP_TILES_MOST).entries()) {
          const scene = clipScene(clip);
          const [frame] = await look.frames({ scene, fonts, key: sceneKey(scene, fonts) }, [times[index]], place.tile.width);
          tiles.push({ png: frame.png, label: clip.tag.label });
        }
        const layers = layersOf(entry.clips);
        drawn[place.index] = { header: `${entry.group}: ${entry.clips.length} shot${entry.clips.length === 1 ? "" : "s"}${layers.length ? ` · ${layers.join(", ")}` : ""}`, tiles };
        continue;
      }
      const [clip] = entry.clips;
      const { record } = clip;
      const scene = clipScene(clip);
      const frames = await look.frames({ scene, fonts, key: sceneKey(scene, fonts) }, times, place.tile.width);
      drawn[place.index] = {
        header: `${place.index + 1} ${clip.name}${clip.video ? ` · ${sec(record.duration)} s` : ""}${clip.layers.length ? ` · ${clip.layers.join(", ")}` : ""}`,
        tiles: frames.map((frame, index) => ({ png: frame.png, label: clip.video ? `${times[index]}s` : "picture" })),
      };
    }
    const png = await look.clipsImage(page, drawn);
    const first = page.places[0].index + 1, last = page.places.at(-1).index + 1;
    const found = entries.filter((entry) => entry.group);
    const foundCount = found.reduce((sum, entry) => sum + entry.clips.length, 0);
    const counted = [`${own} file${own === 1 ? "" : "s"}`, ...(found.length ? [`${foundCount} found clip${foundCount === 1 ? "" : "s"} from ${found.length} video${found.length === 1 ? "" : "s"}`] : [])].join(", ");
    const lines = [`source: ${counted}${pages.length > 1 ? `, page ${pageNumber} of ${pages.length} (${first}–${last}; page:n for the rest)` : ""}. Each block: number, file, length, layers; frames labeled with file seconds${found.length ? "; found clips: one frame a shot, by shot code" : ""}.`,
      ...entries.map((entry, index) => {
        if (entry.group) {
          const layers = layersOf(entry.clips);
          return `${groupLine(entry)}${layers.length ? ` · ${layers.join(", ")}` : ""}`;
        }
        const [clip] = entry.clips;
        return `${index + 1} ${clip.name} ${clip.record.width}×${clip.record.height}${clip.video ? ` ${sec(clip.record.duration)} s` : " picture"}${clip.layers.length ? ` · ${clip.layers.join(", ")}` : ""}`;
      }),
      `Exact frames of one: look {mode:"source", layer:"<file name or shot code>", times:[…]} (file seconds); it also reads what the clip says.`];
    // The lines the clips say, from saved transcripts only (look source {layer} or compose made them).
    const heard = [];
    for (const clip of clips.filter((each) => each.video)) {
      for (const line of await savedLinesOf(clip.src, document, 1)) heard.push({ clip: clip.tag?.label ?? clip.name, ...line });
    }
    heard.sort((a, b) => (a.end - a.start) - (b.end - b.start));
    const heardShown = heard.slice(0, 4);
    if (heardShown.length) lines.splice(lines.length - 1, 0, `heard (shortest first): ${heardShown.map((entry) => `${entry.clip} "${entry.text.replaceAll('"', "'")}" ${entry.start.toFixed(1)}-${entry.end.toFixed(1)} s`).join(" · ")}`);
    // The best moments, ranked once the clips are measured (look {mode:"heroes"}).
    lines.splice(lines.length - 1, 0, ...await heroesLines(document, state).catch(() => []));
    const clipFacts = (clip) => ({ src: clip.src, name: clip.name, ...(clip.video ? { duration: clip.record.duration } : {}), layers: clip.layers });
    return { image: { png }, text: lines.join("\n"), extra: {
      ...(heardShown.length ? { heard: heardShown } : {}),
      clips: entries.map((entry, index) => (entry.group
        ? { group: entry.group, shots: entry.clips.map((clip) => ({ code: clip.tag.label, ...clipFacts(clip) })) }
        : { n: index + 1, ...clipFacts(entry.clips[0]) })),
      page: pageNumber, pages: pages.length } };
  }

  // Selects (footage/heroes.mjs): the project's video files (imported for it or on a layer), each
  // with its moments. measure true measures a clip not measured yet (the footage measure, once,
  // kept beside the file); otherwise only kept moments count. Answers {heroes, files, unmeasured}.
  async function projectHeroes(document, state, { measure = false, lines = false, most = null } = {}) {
    if (!deps.mediaRoot) return { heroes: [], files: 0, unmeasured: 0 };
    const used = new Set();
    for (const scene of document.scenes) for (const layer of scene.layers) if (layer.type === "video" && typeof layer.src === "string") used.add(layer.src);
    const media = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => /^video\//.test(String(item.mime ?? ""))
      && item.hasVideo !== false && item.duration > 0 && (mediaAllowedIn(item, document.id) || used.has(sourceSrc(item))));
    const files = [];
    let unmeasured = 0;
    // A found clip's look: its scan shot's SigLIP vector against the shipped highlight and plain
    // prompts (heroes.mjs highlightScore). Each scan is read once a call, only while measuring.
    const scans = new Map();
    const highlightOf = async (item) => {
      const id = String(item.footage?.candidate ?? "").replace(/^clip:/, "");
      if (!id || item.footage?.shot == null || !deps.footage?.readScan) return null;
      if (!scans.has(id)) scans.set(id, Promise.resolve().then(() => deps.footage.readScan(id)).catch(() => null));
      const shot = (await scans.get(id))?.shots?.find((entry) => entry.n === Number(item.footage.shot));
      return highlightScore(decodeVector(shot?.vector), await heroPrompts());
    };
    for (const listed of media) {
      // Measuring also reads the clip's burned-in text once (kept on its record) so a moment inside a
      // subtitle ranks below a clean one; a clip already read (its subtitles: a read missing only words will do), or ranked with measure off, reads nothing.
      const read = measure && !burnedSubtitlesCurrent(listed) && deps.videoFacts ? (await Promise.resolve(deps.videoFacts(listed.id, listed)).catch(() => null))?.burnedText : null;
      const item = read ? { ...listed, burnedText: read } : listed;
      const file = path.join(deps.mediaRoot, item.id);
      const make = measure ? async () => {
        const size = { width: item.width, height: item.height, duration: item.duration };
        let measured = await footageCache.video(file, size);
        // A clip measured before the camera share was kept: read its flow alone once (one decode slot).
        if (measured.vision?.flow && !measured.samples?.some((sample) => Number.isFinite(sample.camera))) {
          const flow = await measureFootage(file, { ...size, events: false, cameraOnly: true }).catch(() => null);
          const camera = new Map((flow?.samples ?? []).map((sample) => [sample.t, sample.camera]));
          measured = { ...measured, samples: measured.samples.map((sample) => (camera.has(sample.t) ? { ...sample, camera: camera.get(sample.t) } : sample)) };
        }
        const loudness = item.hasAudio === false ? null : await footageCache.sound(file).catch(() => null);
        const highlight = await highlightOf(item);
        return fileMoments(measured, { loudness, shots: item.shots }).map((moment) => ({ ...moment, highlight }));
      } : null;
      const moments = await heroCache.moments(file, make).catch(() => null);
      if (!moments) { unmeasured += 1; continue; }
      const src = sourceSrc(item);
      files.push({ src, name: foundClipTag(item, state?.footage)?.label ?? item.name, moments, subtitles: subtitleRanges(item.burnedText),
        ...(lines ? { lines: await savedLinesOf(src, document, Infinity) } : {}) });
    }
    return { heroes: rankHeroes(files, most ? { most, perFile: most } : undefined), files: media.length, unmeasured };
  }

  // Where the edit plays each file: [{src, from, to (file s), at (file s → scene s)}].
  function filePlays(document) {
    const scene = videoScene(document);
    if (!scene) return [];
    return scene.layers.filter((layer) => layer.type === "video" && layer.src && layer.enabled !== false).flatMap((layer) => {
      const range = mediaPlaybackRange(layer, scene.duration);
      if (!range) return [];
      const slowed = isRemapped(layer);
      const ends = slowed ? [range.offset, mediaSoundTime(layer, range.end)] : [range.offset, range.offset + range.duration];
      return [{ src: layer.src, from: Math.min(...ends), to: Math.max(...ends), at: (file) => (slowed ? mediaSceneTime(layer, file) : range.start + file - range.offset) }];
    });
  }

  // The heroes: block of look source (kept moments only, never a measure): the top 5. With
  // places (the board, whose extra lines have a small budget): only where the top 3 are in the
  // edit, and nothing before they are ranked.
  async function heroesLines(document, state, { places = false } = {}) {
    const { heroes, files, unmeasured } = await projectHeroes(document, state);
    if (!files) return [];
    const picks = Array.isArray(state?.heroPicks) ? state.heroPicks : [];
    if (places) {
      // Only the agent's picks are placed: a raw rank is candidates, not heroes.
      if (!picks.length) return heroes.length ? [HEROES_NOT_PICKED] : [];
      // The song's sections under the edit, from its kept music map (no decode).
      const scene = videoScene(document);
      const maps = scene ? await ctx.musicMapsFor(scene).catch(() => ({})) : {};
      const line = heroPlacesLine(heroPlaces(picks, filePlays(document)), { song: scene ? songPlaces(songPieces(scene, maps), maps) : null });
      return line ? [line] : [];
    }
    if (!heroes.length) return [`hero candidates: not ranked yet (${files} clip${files === 1 ? "" : "s"} not measured): look {mode:"heroes"} measures them once and shows the candidates.`];
    return [`hero candidates (measured rank, file s; ${heroes.length} ranked${unmeasured ? `, ${unmeasured} clip${unmeasured === 1 ? "" : "s"} not measured` : ""}; ${picks.length ? `picked: ${picks.map((pick) => `${pick.name} ${pick.t.toFixed(1)} s`).join(", ")}` : 'pick 3 by eye: look {mode:"heroes"}'}):`,
      ...heroes.slice(0, 5).map((hero, index) => `  ${heroLine(hero, index)}`)];
  }

  // look {mode:"heroes"}: the project's best moments, ranked (footage/heroes.mjs), measuring each
  // clip not measured yet once; strips of the top HERO_STRIPS (3 frames each, 0.3 s apart).
  const HERO_STRIPS = 10;

  async function heroesLook(input, { document, fonts, state }) {
    const started = Date.now();
    const { heroes, files, unmeasured } = await projectHeroes(document, state, { measure: true, lines: true });
    if (!files) throw new AgentError("not_found", 'No video clips in this project yet: project {action:"import", file} brings one in.');
    if (!heroes.length) throw new AgentError("failed", `None of the ${files} clips could be measured, so no moments are ranked.`);
    // pick:[n, n, n]: the agent's 3 strongest by eye, by candidate number, kept in its state for the board.
    if (input.pick !== undefined) {
      const numbers = Array.isArray(input.pick) ? input.pick : [input.pick];
      if (!numbers.length || numbers.length > HEROES_PLACED || numbers.some((n) => !Number.isInteger(n) || n < 1 || n > heroes.length) || new Set(numbers).size !== numbers.length) {
        throw new AgentError("bad_input", `pick is 1 to ${HEROES_PLACED} different candidate numbers from 1 to ${heroes.length}, strongest first: look {mode:"heroes", pick:[4, 9, 2]}.`);
      }
      const picks = numbers.map((n) => ({ src: heroes[n - 1].src, name: heroes[n - 1].name, t: heroes[n - 1].t }));
      await agentState.update(document.id, (draft) => { draft.heroPicks = picks; });
      return { image: {}, text: `heroes picked (saved; the board says where they are): ${picks.map((pick, index) => `${index + 1} ${pick.name} ${pick.t.toFixed(1)} s`).join(" · ")}. Put them on the hook, the turn and the payoff.`,
        extra: { picks } };
    }
    const shown = heroes.slice(0, HERO_STRIPS);
    const tile = { width: 256, height: 144 };
    const tiles = [];
    for (const [index, hero] of shown.entries()) {
      const record = await mediaRecord(hero.src);
      if (!(record?.width > 0 && record?.height > 0 && record?.duration > 0)) continue;
      const scene = parseDocument(createDocument({ id: "source-view", name: "source", scenes: [createScene({
        id: "hero", name: "hero", width: record.width, height: record.height, duration: record.duration, background: "#000000",
        layers: [createLayer("video", { id: "source", name: "source", src: hero.src, x: 0, y: 0, width: record.width, height: record.height, mediaStart: 0, mediaOffset: 0, mediaSourceDuration: record.duration, volume: 0 })],
      })] })).scenes[0];
      const last = Math.max(0, record.duration - 1 / 30);
      const times = [hero.t - 0.3, hero.t, hero.t + 0.3].map((time) => sec(Math.min(last, Math.max(0, time))));
      const frames = await look.frames({ scene, fonts, key: sceneKey(scene, fonts) }, times, tile.width);
      // Each frame cut to 16:9 from its middle, so no clip is stretched.
      const wide = record.width / record.height > 16 / 9;
      const crop = wide ? { x: (record.width - (record.height * 16) / 9) / 2, y: 0, width: (record.height * 16) / 9, height: record.height }
        : { x: 0, y: (record.height - (record.width * 9) / 16) / 2, width: record.width, height: (record.width * 9) / 16 };
      frames.forEach((frame, at) => tiles.push({ png: frame.png, crop: { ...crop, sceneWidth: record.width }, label: at === 1 ? `${index + 1} ${hero.name} ${times[1]}s` : `${times[at]}s` }));
    }
    const image = await look.tilesImage(tiles, { tile, columns: 6 });
    const seconds = Math.round((Date.now() - started) / 100) / 10;
    const text = [`heroes: ${heroes.length} candidates from ${files - unmeasured} clip${files - unmeasured === 1 ? "" : "s"} (file s), by measured rank (each % is its rank among all moments); a rank is not a pick. Strips: the first ${shown.length}, 3 frames 0.3 s apart (${seconds} s${unmeasured ? `; ${unmeasured} clip${unmeasured === 1 ? "" : "s"} could not be measured` : ""}).`,
      ...heroes.map(heroLine),
      `Pick the ${HEROES_PLACED} strongest by what the frames show (a landing, an impact, a reveal), not by rank, and save them: look {mode:"heroes", pick:[<n>, <n>, <n>]}. The board says where they are.`].join("\n");
    return { image, text, extra: { heroes: heroes.map(({ src, name, t, score, reason }) => ({ src, name, t, score, reason })) },
      nextCall: { tool: "look", input: { mode: "heroes", pick: ["<n>", "<n>", "<n>"] } } };
  }

  // look {mode:"source", ref:"F1"}: a scanned found video's saved shot sheet, labeled F1.<shot>.
  async function footageSheetLook(input, state) {
    if (!deps.footage) throw new AgentError("failed", "The footage finder is not available here.");
    let shown;
    try { shown = await footageSheet(input.ref, { footage: state?.footage ?? null, finder: deps.footage }); }
    catch (error) {
      if (!(error instanceof FootageError)) throw error;
      throw Object.assign(new AgentError(error.code, error.message), error.nextCall ? { nextCall: error.nextCall } : {});
    }
    const image = shown.tiles ? await look.tilesImage(shown.tiles, { tile: shown.tile, columns: shown.columns }) : {};
    return { image, text: shown.text, extra: shown.data, nextCall: shown.nextCall };
  }

  // A look at a layer's source is written down: sourceLooks[layerId] = {src, at: [file seconds]},
  // the last 40 seconds looked at per layer (a 4 s shot marked every 0.5 s needs 9 and more) and at
  // most 200 layers (the oldest layer is dropped). A checker can then tell a crop kino saw from one
  // it only computed.
  const MAX_LOOKS = 40;

  async function recordSourceLook(projectId, layer, fileTime) {
    await agentState.update(projectId, (state) => {
      const looks = state.sourceLooks ??= {};
      const before = looks[layer.id]?.src === layer.src ? looks[layer.id].at : [];
      delete looks[layer.id];
      looks[layer.id] = { src: layer.src, at: [...before, fileTime].slice(-MAX_LOOKS) };
      const ids = Object.keys(looks);
      for (const id of ids.slice(0, Math.max(0, ids.length - 200))) delete looks[id];
    });
  }

  async function sourceLook(input, { document, codes, resolver, fonts, state: agentFacts }) {
    if ((input.layer == null || input.layer === "") && input.ref != null && String(input.ref).trim() !== "") return footageSheetLook(input, agentFacts);
    if (input.layer == null || input.layer === "") return clipsOverview(input, { document, codes, fonts, state: agentFacts });
    let layerId;
    try { layerId = resolver.resolve(String(input.layer), "layer"); } catch (error) {
      const overview = await clipOverview(input, { fonts, document, state: agentFacts });
      if (overview) return overview;
      throw error;
    }
    const layerScene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId));
    const layer = layerScene.layers.find((item) => item.id === layerId);
    const name = refName(layerId, codes);
    if (layer.type === "video" && Array.isArray(input.times) && input.times.length) {
      const frames = await clipOverview(input, { fonts, document }, layer.src);
      if (frames) return frames;
    }
    if (layer.type !== "video") throw new AgentError("bad_input", `source needs a video layer; ${name} is ${/^[aeiou]/.test(layer.type) ? "an" : "a"} ${layer.type} layer (zoom shows any layer).`);
    const record = await mediaRecord(layer.src);
    if (!(record?.width > 0 && record?.height > 0)) throw new AgentError("not_found", `${name}'s file is not in kino's media library; import it with project {action:"import", file}.`);
    const range = mediaPlaybackRange(layer, layerScene.duration);
    const t = ctx.clampTime(input.t ?? sec(range ? (range.start + range.end) / 2 : layerScene.duration / 2), layerScene);
    const asked = Number(input.width ?? SOURCE_EDGE);
    const edge = Math.round(Math.min(SOURCE_EDGE_RANGE[1], Math.max(SOURCE_EDGE_RANGE[0], Number.isFinite(asked) ? asked : SOURCE_EDGE)));
    const long = Math.max(record.width, record.height);
    const panel = { width: Math.max(2, Math.round((record.width * edge) / long)), height: Math.max(2, Math.round((record.height * edge) / long)) };
    const state = mediaFrameState(layer, t);
    const fileTime = Number(state.sourceTime.toFixed(3));
    const onScreen = state.visible && layer.visible !== false;

    // The file's shot at that moment, numbered as look sheet numbers the scene's shots (a trimmed
    // clip's first shot in the scene may be its file's second); the file's own number when not.
    const found = await fileShots(layer.src);
    const index = found.shots ? found.shots.findIndex((item, at) => fileTime < item.end || at === found.shots.length - 1) : -1;
    const fileShot = index >= 0 ? found.shots[index] : null;
    const result = await ctx.prepare(document, layerScene.id, fonts);
    let shot = null;
    if (fileShot) {
      const inScene = (await shotsOf(result.scene)).shots;
      const at = inScene.findIndex((item, place) => t < item.end || place === inScene.length - 1);
      shot = { n: at + 1, of: inScene.length, file: [fileShot.start, fileShot.end], scene: [inScene[at].start, inScene[at].end],
        ...(at !== index ? { fileShot: { n: index + 1, of: found.shots.length } } : {}) };
    }

    const crop = cropOnSource(layerScene, layer, t, record);
    if (!crop) throw new AgentError("bad_input", `${name} has no size at ${t}s, so it shows no part of its file.`);
    const marked = layer.subjectBoxes;
    const onThisFile = marked?.src === layer.src ? marked.boxes : [];
    const agentBoxes = boxesAt(layer, fileTime);
    const percent = (share) => Math.round(share * 100);
    const span = ([from, to]) => `${sec(from)}–${sec(to)}`;

    // The source frame: the file alone in a scene its own size, at that moment.
    const sourceScene = parseDocument(createDocument({ id: "source-view", name: "source", scenes: [createScene({
      id: "source", name: "source", width: record.width, height: record.height, duration: 1, background: "#000000",
      layers: [createLayer("video", { id: "source", name: "source", src: layer.src, x: 0, y: 0, width: record.width, height: record.height,
        mediaStart: 0, mediaOffset: fileTime, mediaSourceDuration: layer.mediaSourceDuration || record.duration || 0, volume: 0 })],
    })] })).scenes[0];
    const header = `${name} · file ${sec(fileTime)} s · ${shot ? `shot ${shot.n} of ${shot.of}` : "shot unknown"}`;
    const image = await look.sourceImage({ scene: sourceScene, fonts, key: sceneKey(sourceScene, fonts) }, result, {
      time: t, panel, header, quad: crop.quad, caption: `result ${layerScene.width}×${layerScene.height} @${t}s`,
      boxes: agentBoxes.map((entry) => ({ by: "agent", box: entry.box })),
      vision: (picture) => visionBoxes(picture).catch((error) => ({ skipped: `Apple Vision failed: ${String(error?.message ?? error).split("\n")[0].slice(0, 160)}` })),
    });

    await recordSourceLook(document.id, layer, fileTime);

    const boxes = [...agentBoxes.map((entry) => ({ by: "agent", at: entry.at, box: entry.box })), ...(image.vision?.boxes ?? []).map((entry) => ({ by: "vision", at: fileTime, box: entry.box }))]
      .map((entry) => ({ ...entry, inside: Number(insideShare(entry.box, crop.bounds).toFixed(2)) }));
    const listed = (entries) => entries.map((entry) => `${entry.by} [${entry.box.join(", ")}] ${percent(entry.inside)}% in the crop`).join(", ");
    let agentText;
    if (agentBoxes.length) agentText = listed(boxes.filter((entry) => entry.by === "agent"));
    else if (marked && marked.src !== layer.src) agentText = `${marked.boxes.length} marked on another file (before replace_media): mark again`;
    else {
      const inShot = fileShot ? onThisFile.filter((entry) => entry.at >= fileShot.start - 1e-6 && entry.at <= fileShot.end + 1e-6) : [];
      const times = (entries) => `${entries.slice(0, 6).map((entry) => sec(entry.at)).join(", ")}${entries.length > 6 ? ", …" : ""} s`;
      agentText = inShot.length ? `none at this frame (marked in this shot at file ${times(inShot)})`
        : onThisFile.length ? `none at this frame (marked at file ${times(onThisFile)})` : "none marked yet";
    }
    const vision = image.vision?.skipped ? { skipped: image.vision.skipped } : { boxes: image.vision?.boxes ?? [] };
    const visionText = vision.skipped ? `vision: skipped (${vision.skipped})`
      : vision.boxes.length ? listed(boxes.filter((entry) => entry.by === "vision")) : "vision: no subject found";
    const [x0, y0, x1, y1] = crop.bounds.map(Math.round);
    const lines = [
      `source ${name} @${t}s${onScreen ? "" : ` (not on screen at ${t} s)`}: file ${sec(fileTime)} s of ${record.name} (${record.width}×${record.height}), ${shot
        ? `shot ${shot.n} of ${shot.of} (file ${span(shot.file)} s, scene ${span(shot.scene)} s${shot.fileShot ? `; the file's shot ${shot.fileShot.n} of ${shot.fileShot.of}` : ""})` : `shot unknown (${found.reason})`}`,
      `crop: x ${x0}–${x1}%, y ${y0}–${y1}% of the source (dashed${crop.covers < 0.99 ? `; the clip covers ${percent(crop.covers)}% of the frame` : ""}); the result is on the right`,
      `boxes: ${agentText} · ${visionText}`,
    ];
    // What this file says (read once if needed; a song says none), and that the layer does not play it.
    // Its level and the voice whisper heard but could not read (engine/speech.js readClipSound).
    const { said, text: soundText } = await clipSoundLine(layer.src, document);
    if (soundText) lines.push(`sound: ${soundText} (file s)${Number(layer.volume ?? 1) === 0 ? " (muted here)" : ""}`);
    const burned = await burnedTextOf(layer.src, record);
    if (burned) lines.push(burned);
    if (!agentBoxes.length) lines.push(`mark the subject: edit mark_subject {layer:"${name}", t:${t}, box:[x, y, w, h]} (% of the source; x, y top-left)`);
    const extra = {
      ...(said.length ? { heard: said } : {}),
      layer: name, t, file: { src: layer.src, name: record.name, width: record.width, height: record.height, time: fileTime },
      shot, crop: crop.bounds, covers: crop.covers, boxes, vision,
    };
    return { image, text: lines.join("\n"), extra };
  }

  return { clipEventsOf, fileShots, footageSearchOn, heroesLines, heroesLook, linesToName, mediaRecord, nameLinesOnce, projectHeroes, referenceLook, savedLinesOf, sceneLines, shotFileNames, shotsOf, songSearchOn, soundFilesFor, soundSearchOn, sourceLook };
}
