// Soundtrack topic, music maps/grids/mix readouts, board pace, and borrowed rhythm.
import { readFile } from "node:fs/promises";
import { scanIdOf } from "../footage-finder/actions.mjs";
import { shotsNeeded } from "../footage-finder/needs.mjs";
import { cleanShot } from "../footage-finder/score.mjs";
import { projectFps } from "../../engine/frameRate.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { closest } from "./refs.mjs";
import { sec } from "./describe.mjs";
import { madeNamesIn } from "../../engine/deck.js";
import { usedNames } from "../../engine/moveBank.js";
import { mainScene } from "../../engine/board.js";
import { boardCueLines, boardPaceFacts, boardStoryCues, builtBoard, sceneCueShows } from "./board-pace.mjs";
import { cueDisagreement } from "../../engine/footage/cueShows.js";
import { videoScene } from "./quality.mjs";
import { isMusicLayer } from "../../engine/quality/rules/sound.js";
import { steadyBeat } from "../audio-analysis.mjs";
import { createMusicMaps } from "../music-map.mjs";
import { joinsText, songJoins } from "../../engine/musicMap.js";
import { heardAt, songPlays } from "../../engine/songPlay.js";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { cueRise, cueRiseText, CUES_READ, endingText, keptLinesOf, presenceText, quietShare, quietText, songEnding, songPresence } from "../../engine/mixReadout.js";
import { endOnHitOps, hitsAround, hitsText, holdsText, RING_MIN, ringingHit } from "../../engine/songEvents.js";
import { songSections } from "../../engine/footage/pace.js";
import { songListMove } from "./song-step.mjs";
import { compareText, compareToStory, exploreLanes, junkTitle, keepCandidates, licenseTag } from "../soundtrack.mjs";
import { rankSongs } from "../songTaste.mjs";
import { dot, LANES } from "../music-embed.mjs";
import { LIMITER_CEILING_DB } from "../audio-levels.mjs";
import { numbersLine, refId, rhythmCues } from "../inspire.mjs";
import { lendNote, lendSkeleton, referenceSkeleton, seedOf } from "../skeleton.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, BORROW_HELP, plural, SONG_WAIT_MS, soundError } from "./service-help.mjs";

export function createServiceSoundtrack(ctx) {
  const { agentState, beatAnalysis, byYou, deps, songShapes } = ctx;
  // The music map (engine/musicMap.js): each song's sections on the bar grid and the facts of every join.
  const musicMaps = createMusicMaps({ songShapes, beatAnalysis });

  // {src: map} of the songs a scene plays, from their kept .song results (no decode; `measure` measures an unmeasured one). At most 4 files.
  async function musicMapsFor(scene, { measure = false } = {}) {
    const maps = {};
    for (const layer of scene?.layers ?? []) {
      if (layer.type !== "audio" || !layer.src || layer.src in maps || /^sfx-/.test(String(layer.id)) || Object.keys(maps).length >= 4) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      const name = (await ctx.mediaRecord(layer.src))?.name ?? "the song";
      const map = await (measure ? musicMaps.get(file, name) : musicMaps.saved(file, name)).catch(() => null);
      if (map) maps[layer.src] = map;
    }
    return maps;
  }

  // status's one line: the song's sections and how many joins sit off the phrase grid. "" without a measured song.
  async function musicLineFor(document, scene) {
    if (!scene || scene.isComponent) return "";
    const maps = await musicMapsFor(scene);
    const map = Object.values(maps)[0];
    if (!map) return "";
    const joins = songJoins(scene, maps);
    const off = joins.filter((join) => join.flags.length).length;
    const parts = map.sections.slice(0, 8).map((part) => `${part.kind} ${part.from.toFixed(0)}`).join(", ");
    return `music: ${map.name} ${map.bpm} bpm${map.key ? ` ${map.key.name}` : ""}, ${parts}${map.sections.length > 8 ? ", ..." : ""} (song seconds)${joins.length ? `; ${joins.length} song ${joins.length === 1 ? "join" : "joins"}${off ? `, ${off} off the phrase edge` : ""}` : ""}: look {mode:"motion", ref:"sound"}`;
  }

  // The joins this edit made or changed in the song (facts, never a refusal): the lines for the receipt.
  async function songJoinNotes(before, after, touched, nameOf) {
    const notes = [];
    for (const scene of after.scenes ?? []) {
      if (scene.isComponent) continue;
      const was = (before.scenes ?? []).find((item) => item.id === scene.id);
      const songPiece = (layer) => layer.type === "audio" && layer.src && !/^sfx-/.test(String(layer.id));
      const gone = (was?.layers ?? []).some((layer) => songPiece(layer) && !(scene.layers ?? []).some((item) => item.id === layer.id));
      if (!gone && !(scene.layers ?? []).some((layer) => songPiece(layer) && touched.has(layer.id))) continue;
      const maps = await musicMapsFor(scene);
      if (!Object.keys(maps).length) continue;
      const signature = (join) => `${join.kind} ${join.left?.t} ${join.right?.t} ${join.click.risk}`;
      const old = new Set(was ? songJoins(was, maps, { ref: (layer) => nameOf(layer.id) }).map(signature) : []);
      const fresh = songJoins(scene, maps, { ref: (layer) => nameOf(layer.id) }).filter((join) => !old.has(signature(join)));
      if (fresh.length) notes.push(joinsText(fresh, { limit: 4 }));
    }
    return notes;
  }

  // Songs an explore queued, measured one at a time after its answer (soundtrack.measure keeps its
  // own one-at-a-time queue). Each lands in the project's candidates with its measure and preview.
  // exploring holds the job per project, so a test or the next call can wait for it.
  const exploring = new Map();

  function measureQueued(projectId, ids) {
    const job = (exploring.get(projectId) ?? Promise.resolve()).then(async () => {
      for (const id of ids) {
        const entry = (await agentState.read(projectId)).soundtrack?.candidates?.find((item) => item.id === id);
        if (!entry || entry.measure) continue;
        let measure = null;
        let failed = null;
        try { measure = await deps.soundtrack.measure(entry); } catch (error) { failed = String(error.message ?? error).slice(0, 160); }
        await agentState.update(projectId, (draft) => {
          const item = draft.soundtrack?.candidates?.find((candidate) => candidate.id === id);
          if (!item) return;
          delete item.queued;
          if (measure) item.measure = measure;
          else item.failed = failed;
        });
      }
    }).catch(() => {}).finally(() => {
      if (exploring.get(projectId) === job) exploring.delete(projectId);
    });
    exploring.set(projectId, job);
    return job;
  }

  // The board's pace facts (board-pace.mjs): the music layer's saved .song and .beats (never a
  // decode) and the saved references' cuts and turns. Null without a board. cuesOnly (the board
  // answer, which prints only the cue lines): no beats and no references are read.
  async function boardPaceFor(document, { cuesOnly = false } = {}) {
    if (!document?.board?.shots?.length) return null;
    const scene = mainScene(document);
    const named = scene?.layers?.find((entry) => entry.id === document.board.music);
    let file = null;
    try { file = named ? ctx.mediaFileOf(named) : null; } catch { file = null; }
    let shape = file ? await songShapes.saved?.(file).catch(() => null) : null;
    // With no music named on the board, the cue lines read the scene's song layer (its first audio
    // layer with a saved shape), the one check reads.
    const fallback = named ? null : await sceneSong(document, scene);
    if (fallback) shape = fallback.shape;
    const footage = document.board.shots.some((shot) => typeof shot.media === "string" && shot.media !== "none");
    // The story's cues (the payoff, the longest shot) need footage on the board; the song's need a shape.
    if (cuesOnly && !shape && !footage) return null;
    const analysis = file && !cuesOnly ? await beatAnalysis.saved?.(file).catch(() => null) : null;
    const ids = deps.inspire?.reference && !cuesOnly ? await ctx.savedIds(document.id) : [];
    const refs = [];
    for (const id of ids) refs.push(await deps.inspire.reference(id, { full: true }).catch(() => null));
    const spine = await spineOf(document);
    return boardPaceFacts({ document, shape: shape ?? null, analysis: analysis ?? null, refs: refs.filter(Boolean), media: shape || footage ? await cueMediaFor(document) : {},
      music: fallback?.layer ?? null, spine });
  }

  const spineOf = async (document) => (await agentState.read(document.id).catch(() => null))?.brief?.style?.spine ?? null;

  // The scene's song: its first audio layer with a saved song shape (fit_music measures one), the
  // board's music layer first. {layer, shape} or null.
  async function sceneSong(document, scene) {
    const audio = (scene?.layers ?? []).filter((layer) => layer.type === "audio");
    const ordered = [...audio.filter((layer) => layer.id === document.board?.music), ...audio.filter((layer) => layer.id !== document.board?.music)];
    for (const layer of ordered) {
      let file = null;
      try { file = ctx.mediaFileOf(layer); } catch { file = null; }
      const shape = file ? await songShapes.saved?.(file).catch(() => null) : null;
      if (shape) return { layer, shape };
    }
    return null;
  }

  // Measured facts beside the mix line (engine/mixReadout.js), from the readings the mix line already
  // took (mix.windows, each with its momentary loudness): the mix over the 1 s before and after each
  // song cue in the scene (the drop first) with the loudest kept line before it, how the song ends
  // (its saved beat grid for onsets and bar lines) and how long the picture runs after the sound.
  // { lines, quiet } (quiet: the share-under-half-volume clause for the mix line, or "").
  // The scene's song and its saved events in scene seconds: { song, layer, range, grid, events,
  // fileSeconds } (grid: onsets as times, beats, bars; events: the same with each onset's weight
  // {at, weight}), or null with no song layer. grid and events are null with no saved beat grid.
  async function songGridFor(document, scene) {
    const song = await sceneSong(document, scene);
    const first = song?.layer ?? (await ctx.savedSoundKinds(scene, document)).find((entry) => entry.music)?.layer ?? null;
    // A song cut into pieces (several audio layers of one file): the ending, its hits and its ring are the
    // piece that plays last; the beats, onsets and bar lines are read through every piece (engine/songPlay.js).
    const plays = first ? songPlays(scene, first.src) : [];
    const layer = plays.reduce((last, play) => (!last || play.end > last.end ? play : last), null)?.layer ?? first;
    const range = layer ? mediaPlaybackRange(layer, scene.duration) : null;
    if (!range) return null;
    const straight = (time) => Math.round((range.start + time - range.offset) * 1000) / 1000;
    // The last piece's file plays on past the scene's end, so a hit after the end (an end moved later) counts.
    const through = (time) => {
      if (!plays.length) return [straight(time)];
      const heard = heardAt(plays, time, { fade: false });
      return heard.length || time < range.offset + range.duration ? heard : [straight(time)];
    };
    let grid = null, events = null, fileSeconds = null;
    try {
      const beats = JSON.parse(await readFile(`${ctx.mediaFileOf(layer)}.beats`, "utf8"));
      fileSeconds = Number.isFinite(beats.duration) ? beats.duration : null;
      if (!range.remapped) {
        const weighted = (beats.onsets ?? []).flatMap((onset) => through(onset.time).map((at) => ({ at, weight: Number.isFinite(onset.weight) ? onset.weight : 0 }))).filter((onset) => Number.isFinite(onset.at)).sort((a, b) => a.at - b.at);
        grid = { onsets: weighted.map((onset) => onset.at), beats: (beats.beats ?? []).flatMap(through).sort((a, b) => a - b) };
        events = { onsets: weighted, beats: grid.beats };
      }
    } catch { /* no saved beat grid: the ending says so */ }
    // The song shape's measured bar lines (song-shape.mjs bars.lines), phrases every 4 bars from its
    // first drop (fitMusic.js reads phrases the same way).
    const barLines = song && !range.remapped && Array.isArray(song.shape?.bars?.lines) && song.shape.bars.lines.length >= 2 ? song.shape.bars.lines : null;
    if (barLines) {
      const dropBar = (song.shape.sections ?? []).find((part) => part.kind === "drop" && Number.isInteger(part.bar))?.bar ?? 0;
      const bars = barLines.flatMap((time, index) => through(time).map((at) => ({ at, kind: (index - dropBar) % 4 === 0 ? "phrase" : "bar" }))).sort((a, b) => a.at - b.at);
      grid = { onsets: grid?.onsets ?? [], beats: grid?.beats ?? [], bars };
      events = { onsets: events?.onsets ?? [], beats: events?.beats ?? [], bars };
    }
    return { song, layer, range, plays, grid: events ? events : null, ending: grid, fileSeconds };
  }

  // The scene second the song's file runs out (Infinity when its length is unknown).
  const songPlaysTo = (layer, fileSeconds) => (Number.isFinite(fileSeconds) ? (layer.mediaStart ?? 0) + (fileSeconds - (layer.mediaOffset ?? 0)) / (layer.mediaSpeed > 0 ? layer.mediaSpeed : 1) : Infinity);

  async function mixReadoutFor(document, scene, mix) {
    const none = { lines: [], quiet: "" };
    if (!mix?.windows?.length) return none;
    const found = await songGridFor(document, scene);
    if (!found) return none;
    const { song, layer, range, fileSeconds } = found;
    const grid = found.ending;
    const name = String(layer.name ?? layer.id).slice(0, 24);
    const lines = [];
    // Through every piece of the song file (engine/songPlay.js), so a cut-out part has no drop or outro here.
    const sections = song && found.plays?.length ? songSections(song.shape, { plays: found.plays, to: scene.duration })?.sections ?? [] : [];
    const cues = sections.filter((part) => part.starts !== false && part.from > 0.05 && part.from < scene.duration - 0.05 && part.kind !== "open").map((part) => ({ at: part.from, kind: part.kind }));
    const read = [...cues.filter((cue) => /drop/.test(cue.kind)), ...cues.filter((cue) => !/drop/.test(cue.kind))].slice(0, CUES_READ).sort((a, b) => a.at - b.at);
    const kept = keptLinesOf(scene, (each) => String(each.name ?? each.id).slice(0, 24));
    // Read as a default render plays the mix ("auto"'s gain, then the limiter: a drop the limiter
    // holds down reads as the file will), else at loudness "off" before the limiter.
    const heard = mix.heard?.windows?.length ? mix.heard : null;
    const signedDb = (value) => `${value >= 0 ? "+" : ""}${value} dB`;
    const fit = heard?.trials > 1 ? ` (fitted as a render fits it: ${heard.trials} trials from ${signedDb(heard.first)})` : "";
    // The gain and ceiling come from trial encodes with this computer's MP4 sound encoder, as a default
    // MP4 render runs them (dm5-a and dm5-b, measured against their rendered files: 0.0 LU apart).
    const ceiling = Number.isFinite(heard?.ceiling) ? `at ${Math.round(heard.ceiling * 10) / 10} dBFS, both fitted with trial encodes as an MP4 render fits them` : `at its starting ${LIMITER_CEILING_DB} dBFS`;
    const which = heard ? `the mix as a default render plays it: loudness "auto" ${signedDb(heard.gainDb)}${fit}, then the limiter ${ceiling}` : "the mix at loudness \"off\", before the limiter";
    for (const cue of read) lines.push(`cue: ${cueRiseText(cueRise(heard?.windows ?? mix.windows, cue, kept, { song: layer }))} (momentary 0.4 s readings, energy mean; ${which})`);
    const ending = songEnding({ layer, duration: scene.duration, windows: mix.windows, grid, fileSeconds });
    if (ending) {
      // The strong onsets around the end, phrase and bar lines first, and the one edit that ends on the first.
      const hits = found.grid ? hitsAround(found.grid, scene.duration, { playsTo: songPlaysTo(layer, fileSeconds) }) : [];
      // Once it rings from one of them (an end moved later brings new hits into the 2 s), it says so.
      const rung = ringingHit(layer, hits, scene.duration);
      // The saved shot starts of the videos that end with the scene: a later end plays them on only to their next shot change.
      const seams = new Map();
      if (hits.length && !rung && hits[0].at + RING_MIN > scene.duration + 0.005) {
        for (const picture of scene.layers) {
          if (picture.type !== "video" || !picture.src || !(Math.abs((picture.mediaStart ?? 0) + (picture.mediaDuration ?? 0) - scene.duration) <= 0.02)) continue;
          const { shots } = await ctx.fileShots(picture.src, { saved: true });
          if (Array.isArray(shots)) seams.set(picture.id, shots.map((shot) => shot.start).filter((time) => time > 0));
        }
      }
      const call = hits.length && !rung ? endOnHitOps({ scene, song: layer, hit: hits[0], volume: layer.volume ?? 1, seams }) : null;
      const how = rung ? `; ${name} rings from the hit at ${rung.at} s to the end` : !call ? "" : `; end on ${hits[0].at} (rings to ${call.end} s, fit_music's ring)${holdsText(call.holds)}: edit {ops:${JSON.stringify(call.ops)}}`;
      lines.push(`${endingText(name, ending)}${hits.length ? `; ${hitsText(hits)}${how}` : ""}`);
    }
    lines.push(presenceText(name, songPresence(layer, scene, (entry) => String(entry.name ?? entry.id).slice(0, 24))));
    const line = kept.find((entry) => entry.name !== name) ?? null;
    const call = `edit {dry_run:true, ops:[{op:"keep_line", layer:${JSON.stringify(line?.name ?? "<the line's layer>")}, from:${line ? Math.round(line.start * 100) / 100 : "<s>"}, to:${line && Number.isFinite(line.end) ? Math.round(line.end * 100) / 100 : "<s>"}, lift:true}]}`;
    const quiet = quietText(name, quietShare(layer, scene.duration), call);
    return { lines, quiet: quiet ? `; ${quiet}` : "" };
  }

  // check's cue lines for a built scene: the song's cues (sceneSong) and the story's: the board's
  // payoff and longest shot when the board has footage, else the spine's payoff beat.
  // `techniques` ({tag: count}, this check's): the scene's transitions count as used for the Move Bank.
  async function sceneCueLinesFor(document, scene, { techniques = {} } = {}) {
    const song = await sceneSong(document, scene);
    const spine = await spineOf(document);
    // The board's times are the main scene's, read from the layers compose built (builtBoard), so a
    // later edit moves them (payoff and longest shot need no file names).
    const fromBoard = document.board?.shots?.length && mainScene(document)?.id === scene.id ? boardStoryCues(builtBoard(document.board, scene), { spine }) : [];
    const beat = Array.isArray(spine) ? spine.filter((entry) => entry?.role === "payoff" && Number.isFinite(entry.from)).at(-1) : null;
    const story = fromBoard.length ? fromBoard : beat ? [{ at: beat.from, kind: "payoff beat" }] : [];
    if (!song && !story.length) return [];
    const shows = sceneCueShows({ scene, music: song?.layer ?? null, shape: song?.shape ?? null, media: await cueMediaFor(document), document, story });
    // The drop's human moves (one line) after the cue lines, away from what the scene already uses.
    const lines = [...boardCueLines({ shows }), ...ctx.bankCueLines(shows, { used: usedNames(madeNamesIn(scene), techniques), most: 1, dropOnly: true })];
    // The saved board and the built scene can say different things about one cue (the scene was edited
    // after compose): one line names both and the call that builds the scene from the board again.
    const saved = fromBoard.length && shows ? await boardPaceFor(document, { cuesOnly: true }).catch(() => null) : null;
    const apart = saved?.shows ? cueDisagreement(saved.shows, shows) : null;
    return apart ? [...lines, apart] : lines;
  }

  // For the cue lines (engine/footage/cueShows.js): each file's name, the scan tags of the shot a
  // found clip was imported from, and the scanned shots of this video's found videos that no file
  // of the board or the main scene plays (saved scans only, never a scan).
  async function cueMediaFor(document) {
    const library = (await deps.listMedia?.().catch(() => [])) ?? [];
    const find = (ref) => library.find((item) => (item.src ?? `/api/media/${item.id}`) === ref || item.id === ref || item.name === ref) ?? null;
    const used = new Set([...(document.board?.shots ?? []).map((shot) => shot.media), ...(mainScene(document)?.layers ?? []).filter((layer) => layer.type === "video").map((layer) => layer.src)]
      .map(find).filter((item) => item?.footage).map((item) => `${item.footage.candidate}#${item.footage.shot}`));
    const state = deps.footage?.readScan ? await agentState.read(document.id).catch(() => null) : null;
    const scans = new Map();
    for (const candidate of (state?.footage?.candidates ?? []).filter((entry) => entry.scan)) {
      const scan = await deps.footage.readScan(scanIdOf(candidate)).catch(() => null);
      if (scan?.shots?.length) scans.set(candidate.id, { code: candidate.code, shots: scan.shots });
    }
    const tags = (shot) => ({ light: Number.isFinite(shot.luma) ? Math.round(shot.luma * 255) : null, size: shot.subject ? shot.subject.share * 100 : null,
      face: Number.isFinite(shot.face) || shot.subject?.kind === "face" ? shot.face > 0 || shot.subject?.kind === "face" : null });
    const tagsOf = (ref) => {
      const footage = find(ref)?.footage;
      const shot = footage ? scans.get(footage.candidate)?.shots.find((entry) => entry.n === footage.shot) : null;
      return shot ? tags(shot) : null;
    };
    const pool = [...scans].flatMap(([id, scan]) => scan.shots.filter((shot) => !used.has(`${id}#${shot.n}`) && cleanShot(shot))
      .map((shot) => ({ label: `${scan.code} shot ${shot.n}`, tags: tags(shot) })));
    return { nameOf: (ref) => find(ref)?.name ?? String(ref).split("/").pop(), tagsOf, pool };
  }

  // The shots the video's song needs (footage-finder/needs.mjs): the first audio layer of the video
  // scene that plays like music and whose saved beats are a song's (steadyBeat: a voice scores
  // lower), over the stretch it plays; else the longest credited song of 20 s or more imported for
  // this project (not a library sound effect) with such beats, the whole song. Only the saved
  // .beats and .song files are read, never a decode: a finished scan answers at once, and
  // detect_beats or fit_music measure a song. Null without a measured song.
  async function songNeeds(document, media, signal) {
    const measured = async (file) => {
      if (signal?.aborted) return null;
      const analysis = await beatAnalysis.saved?.(file).catch(() => null);
      if (!steadyBeat(analysis)) return null;
      const shape = await songShapes.saved?.(file).catch(() => null);
      return shape ? { bpm: analysis.bpm, sections: shape.sections, seconds: shape.seconds } : null;
    };
    const scene = videoScene(document);
    const tried = new Set();
    for (const layer of scene?.layers ?? []) {
      if (!isMusicLayer(layer, scene)) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      tried.add(file);
      const song = await measured(file);
      if (!song) continue;
      // Each stretch of the file the video plays (a song cut into pieces has several), their shots together.
      const plays = songPlays(scene, layer.src);
      const needs = (plays.length ? plays : [null]).map((play) => shotsNeeded({ ...song, ...(play ? { from: play.from, to: play.to } : {}) })).filter(Boolean);
      if (needs.length < 2) return needs[0] ?? null;
      return { bpm: needs[0].bpm, shots: needs.reduce((sum, need) => sum + need.shots, 0), import: needs.reduce((sum, need) => sum + need.import, 0), parts: needs.flatMap((need) => need.parts) };
    }
    const songs = media.filter((item) => mediaAllowedIn(item, document.id) && String(item.mime ?? "").startsWith("audio/") && item.credit
      && !/^sfx:/.test(String(item.credit?.id ?? "")) && item.duration >= 20).sort((a, b) => b.duration - a.duration);
    for (const item of songs) {
      let file;
      try { file = ctx.mediaFileOf({ src: item.src ?? `/api/media/${item.id}` }); } catch { continue; }
      if (tried.has(file)) continue;
      const song = await measured(file);
      if (song) return shotsNeeded(song);
    }
    return null;
  }

  const embedBackfills = new Set();

  async function soundtrackChoice(sc, used) {
    const yes = used[1].toLowerCase() === "use";
    if (!byYou()) throw new AgentError("chat_only", `Only the person marks a song ${yes ? "to use" : "as no"}, on the inspire screen. Note your verdict with library {topic:"soundtrack", note:{id, why, verdict}}.`);
    const entry = sc.find(used[2]);
    if (!entry) throw new AgentError("not_found", `${used[2]} is not one of this video's soundtrack candidates.`);
    // Kept as the person's taste across projects: more like the liked ones, fewer like the rest.
    if (deps.songTaste) sc.taste = await (yes ? deps.songTaste.like(entry) : deps.songTaste.reject(entry));
    const text = !yes
      ? `you said no to ${entry.id} '${entry.title}': songs like it now rank lower (library {topic:"soundtrack"})`
      : entry.source === "youtube"
        ? `you liked ${entry.id} '${entry.title}' for the soundtrack: project {action:"import", file:"${entry.id}"}, or more like it (library {topic:"soundtrack", like:"${entry.id}"})`
        : `you picked ${entry.id} '${entry.title}' for the soundtrack: project {action:"import", file:"${entry.id}"}`;
    await agentState.update(sc.projectId, (draft) => { draft.inbox.push({ kind: "soundtrack", text }); });
    const next = sc.kept.map((item) => (yes ? { ...item, picked: item.id === entry.id, ...(item.id === entry.id ? { rejected: false } : {}) }
      : item.id === entry.id ? { ...item, picked: false, rejected: true } : item));
    return sc.save(next, { text: yes ? `Marked ${entry.title} to use: the agent hears it on its next call.` : `No to ${entry.title}: songs like it rank lower.`, data: { [yes ? "picked" : "rejected"]: entry.id } });
  }

  async function soundtrackNote(sc, input) {
    if (byYou()) throw new AgentError("chat_only", "The agent writes why a song fits; you mark one to use.");
    const note = input.note ?? {};
    const entry = sc.find(note.id);
    if (!entry) throw new AgentError("not_found", "note.id is one of this video's candidates (library {topic:\"soundtrack\"} lists them).");
    if (!["pick", "maybe", "no"].includes(note.verdict)) throw new AgentError("bad_input", 'note.verdict is "pick", "maybe" or "no".');
    const why = String(note.why ?? "").replace(/\s+/g, " ").trim();
    if (why.length < 8 || why.length > 300) throw new AgentError("bad_input", "note.why says in 8 to 300 characters why the song fits this story or not (where its drop lands, how its energy follows the beats).");
    const next = sc.kept.map((item) => (item.id === entry.id ? { ...item, note: { verdict: note.verdict, why } } : item));
    return sc.save(next, { text: `${entry.id}: ${note.verdict} saved. The person sees it on the inspire screen.`, data: { id: entry.id, verdict: note.verdict } });
  }

  async function soundtrackMeasure(sc, input) {
    const entry = sc.find(input.measure);
    if (!entry) throw new AgentError("not_found", `${input.measure} is not a candidate yet: library {topic:"soundtrack", search} finds some.`);
    let measure;
    try { measure = await deps.soundtrack.measure(entry); } catch (error) { throw soundError(error); }
    const measured = { ...entry, measure };
    const compare = compareToStory(measure, sc.story);
    const next = sc.kept.map((item) => (item.id === entry.id ? measured : item));
    const sections = measure.sections.map((part) => `${part.kind} ${part.at}s`).join(", ") || "no clear sections";
    const { fit } = (await sc.rankAll(next)).find((item) => item.id === entry.id);
    const f = measure.features;
    const sound = f ? `  sound: ${f.groove} · bass ${f.bass} · bright ${f.brightness} · dense ${f.density} · dynamic ${f.dynamics} · vocals ${f.vocals}${measure.vocalsBy === "guess" ? " (guessed: whisper is not installed)" : ""}: ${measure.vocals.map(([from, to]) => `${from}-${to}s`).slice(0, 8).join(", ") || "none"}` : null;
    return sc.save(next, {
      text: [`measured ${entry.id}: ${measure.bpm ? `${Math.round(measure.bpm)} bpm (beat confidence ${measure.confidence})` : "no steady beat"} · ${measure.seconds}s · ${sections}`, sound, sc.storyLine, compareText(measured, compare), sc.fitWords({ fit }),
        `Write why it fits or not: library {topic:"soundtrack", note:{id:"${entry.id}", why, verdict:"pick"|"maybe"|"no"}}.`].filter(Boolean).join("\n"),
      data: { id: entry.id, bpm: measure.bpm, sections: measure.sections, features: measure.features, vocals: measure.vocals, compare, fit },
    });
  }

  async function soundtrackSong(sc, input) {
    // A song the person named ("Night Drive by Example Artist", or a YouTube link): found via
    // optional yt-dlp, marked picked (the person chose it), and measured in the background.
    if (!deps.soundtrack.findSong) throw new AgentError("failed", "Finding a song by name is not available here.");
    let hit;
    try { hit = await deps.soundtrack.findSong(input.song); } catch (error) { throw soundError(error); }
    const old = sc.find(hit.id);
    const entry = { ...(old ?? hit), picked: true, rejected: false, named: String(input.song).trim().slice(0, 120), ...(old?.measure ? {} : { queued: true }) };
    const next = [...sc.kept.filter((item) => item.id !== entry.id).map((item) => ({ ...item, picked: false })), entry];
    const text = [`found ${entry.id} '${entry.title}' by ${entry.creator} · ${entry.seconds}s for "${entry.named}": picked, since the person named it.`,
      `Import it: project {action:"import", file:"${entry.id}"}${old?.measure ? "" : `; its beats and drop are measured in the background (library {topic:"soundtrack"} shows them)`}.`].join("\n");
    const reply = await sc.save(next, { text, data: { picked: entry.id, title: entry.title, creator: entry.creator, seconds: entry.seconds }, nextCall: nextOf("project", { action: "import", file: entry.id }) });
    if (!old?.measure) measureQueued(sc.projectId, [entry.id]);
    return reply;
  }

  async function soundtrackLike(sc, input) {
    // More like a song: YouTube's mix for it, or for the person's liked YouTube songs.
    const asked = typeof input.like === "string" ? input.like.trim() : "";
    const seeds = asked ? [asked] : sc.taste.liked.filter((entry) => entry.source === "youtube" || /^yt:/.test(entry.id)).slice(0, 3).map((entry) => entry.id);
    if (!seeds.length) throw new AgentError("bad_input", 'like is a YouTube song id (like:"yt:<id>"); with no id it uses the songs the person marked "use", and there are none yet.');
    const skip = new Set([...sc.kept.map((entry) => entry.id), ...sc.taste.rejected.map((entry) => entry.id), ...seeds]);
    const fresh = [];
    const notes = [];
    for (const seed of seeds) {
      let found;
      try { found = await deps.soundtrack.mix(seed); } catch (error) { if (asked) throw soundError(error); notes.push(`${seed}: ${error.message}`); continue; }
      for (const entry of found) if (!skip.has(entry.id)) { skip.add(entry.id); fresh.push({ ...entry, like: seed }); }
    }
    const lines = [`${plural(fresh.length, "new song")} like ${seeds.join(", ")} (YouTube's mix):`,
      ...fresh.map((entry) => `${entry.id} '${entry.title}' by ${entry.creator} · ${entry.seconds}s`), ...notes,
      fresh.length ? 'Measure the likely ones (library {topic:"soundtrack", measure:"<id>"}): measured songs rank by fit to the person\'s taste and the story.' : "Nothing new: try another seed song."];
    return sc.save([...sc.kept, ...fresh], { text: lines.join("\n"), data: { seeds, results: fresh.map(({ url, filetype, ...entry }) => entry), notes } });
  }

  async function soundtrackExplore(sc, input) {
    // Songs by lane from a music catalog (ListenBrainz genre tags, found on YouTube by artist and
    // title), then measured in the background one at a time so the music tab shows previews.
    if (!deps.soundtrack.explore) throw new AgentError("failed", "Explore is not available here.");
    const excluded = [...new Set(sc.kept.filter((entry) => entry.fit?.excluded && entry.fit.lane).map((entry) => entry.fit.lane))];
    let scores = null;
    const vectors = sc.brief ? await sc.textFor(sc.kept) : null;
    if (vectors && vectors.length > LANES.length) {
      const want = vectors[LANES.length];
      const nots = vectors.slice(LANES.length + 1);
      scores = Object.fromEntries(LANES.map((lane, index) => [lane.id, dot(vectors[index], want) - Math.max(0, ...nots.map((not) => dot(vectors[index], not)))]));
    }
    const lanes = exploreLanes({ brief: sc.brief, scores, excluded, count: Number(input.explore?.lanes) || 5 });
    const perLane = Math.max(2, Math.min(3, Number(input.explore?.per) || 2));
    const skip = new Set([...sc.kept.map((entry) => entry.id), ...sc.kept.map((entry) => `${entry.creator} - ${entry.title}`.toLowerCase()), ...sc.taste.rejected.map((entry) => entry.id)]);
    let found;
    try { found = await deps.soundtrack.explore(lanes, { perLane, skip }); } catch (error) { throw soundError(error); }
    const fresh = found.results.filter((entry) => !sc.find(entry.id)).map((entry) => ({ ...entry, queued: true }));
    const lines = [`explored ${lanes.join(", ")}${excluded.length ? ` (closed: ${excluded.join(", ")})` : ""}: ${plural(fresh.length, "song")} queued to measure:`,
      ...fresh.map((entry) => `${entry.id} '${entry.title}' by ${entry.creator} · ${entry.lane} (${entry.tags.join(", ")})`), ...found.notes.slice(0, 6),
      fresh.length ? `Measuring in the background, one at a time (about 20 s each). Wait, then list them ranked: library {topic:"soundtrack"}; a song still "not measured" is not done yet.` : "Nothing new: explore again with other lanes, or a brief."];
    const reply = await sc.save([...sc.kept, ...fresh], { text: lines.join("\n"), data: { lanes, queued: fresh.map((entry) => entry.id), notes: found.notes } });
    measureQueued(sc.projectId, fresh.map((entry) => entry.id));
    return reply;
  }

  async function soundtrackSearch(sc, input, search) {
    let found;
    try { found = await deps.soundtrack.search(search, { source: input.source }); } catch (error) { throw soundError(error); }
    const fresh = found.results.filter((entry) => !sc.find(entry.id));
    const lines = [`${plural(found.results.length, "song")} for "${found.query}":`,
      ...found.results.map((entry) => `${entry.id} '${entry.title}' by ${entry.creator} · ${entry.seconds}s${licenseTag(entry)}`),
      ...found.notes,
      found.results.length ? 'Measure the likely ones: library {topic:"soundtrack", measure:"<id>"}.' : 'Try other mood, genre or tempo words, or a song by name (song:"<title> by <artist>").'];
    if (found.results.some((entry) => entry.source === "openverse")) lines.push("Made using Openverse. Not endorsed or certified by Openverse.");
    // No song in the project yet: next measures one, as the line above says.
    const measureNext = found.results.length && sc.state.brief?.treatments?.picked && (await ctx.songNeeded(sc.record.document))
      ? { nextCall: { tool: "library", input: { topic: "soundtrack", measure: "<id of the likeliest song above>" } } } : {};
    return sc.save([...sc.kept, ...fresh], { ...measureNext, text: lines.join("\n"), data: { results: found.results.map(({ url, filetype, ...entry }) => entry), notes: found.notes } });
  }

  async function soundtrack(input, name, search) {
    if (!deps.soundtrack) throw new AgentError("failed", "Soundtrack search is not available here.");
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    // A plain list while an explore's songs still measure waits for them a little (the whole job,
    // or SONG_WAIT_MS), so "list again" is a few calls, not a poll loop.
    const plainList = !search && !name && ["brief", "note", "measure", "song", "like"].every((key) => input[key] === undefined) && (input.explore === undefined || input.explore === false);
    if (plainList && exploring.has(projectId)) await Promise.race([exploring.get(projectId), new Promise((resolve) => { setTimeout(resolve, deps.songWaitMs ?? SONG_WAIT_MS).unref?.(); })]);
    const state = await agentState.read(projectId);
    const scene = ctx.sceneFor(record.document, state.codes, input.scene, state.focus) ?? record.document.scenes[0];
    const intents = state.story?.intents?.[scene.id]?.beats ?? [];
    const story = { length: sec(scene.duration), beats: intents.map(({ from, to }) => ({ from, to })) };
    // YouTube junk kept from before the junk filter (type beats, BPM tracks, game levels) leaves the
    // list, unless the person picked it.
    const junk = (entry) => entry.source === "youtube" && !entry.picked && junkTitle(entry.title);
    if ((state.soundtrack?.candidates ?? []).some(junk)) {
      await agentState.update(projectId, (draft) => { draft.soundtrack.candidates = draft.soundtrack.candidates.filter((entry) => !junk(entry)); });
    }
    const kept = (state.soundtrack?.candidates ?? []).filter((entry) => !junk(entry));
    const find = (id) => {
      const wanted = String(id ?? "").trim();
      return kept.find((entry) => entry.id === wanted || entry.id === wanted.toLowerCase());
    };
    const sc = { record, projectId, state, story, kept, find, taste: deps.songTaste ? await deps.songTaste.read() : { liked: [], rejected: [] } };
    // Songs measured (or marked) before embeddings existed get one from their kept preview, once, so
    // earlier likes and rejects count by sound too.
    // Off the call (each song waits in the measuring queue, and the model may still be loading): the
    // call answers at once, and the ranking counts the embeddings from the next call.
    let backfillLine = null;
    if (deps.soundtrack?.embedSaved && deps.musicEmbed && !deps.musicEmbed.failed?.()) {
      const missing = [...new Set([...kept.filter((entry) => entry.measure && !entry.measure.embedding), ...sc.taste.liked, ...sc.taste.rejected]
        .filter((entry) => !(entry.measure ? entry.measure.embedding : entry.embedding)).map((entry) => entry.id))].slice(0, 30);
      if (missing.length && !embedBackfills.has(projectId)) {
        embedBackfills.add(projectId);
        backfillLine = `embeddings for ${plural(missing.length, "earlier song")} are being made in the background; the ranking counts them from the next call.`;
        (async () => {
          const found = {};
          for (const id of missing) {
            const embedding = await deps.soundtrack.embedSaved(id).catch(() => null);
            if (embedding) found[id] = embedding;
          }
          if (!Object.keys(found).length) return;
          await agentState.update(projectId, (draft) => {
            for (const entry of draft.soundtrack?.candidates ?? []) if (entry.measure && !entry.measure.embedding && found[entry.id]) entry.measure.embedding = found[entry.id];
          });
          if (deps.songTaste?.fill) await deps.songTaste.fill(found);
        })().catch(() => {}).finally(() => embedBackfills.delete(projectId));
      }
    }
    const spoken = await ctx.spokenSpans(scene, record.document);
    // The brief (library soundtrack brief:{want, not}): CLAP text prompts, saved with the soundtrack.
    let brief = state.soundtrack?.brief ?? null;
    // explore:{want, not} writes the brief in the same call (the song step's one call: song-step.mjs).
    const briefInput = input.brief !== undefined ? input.brief : input.explore && typeof input.explore === "object" && input.explore.want !== undefined ? { want: input.explore.want, not: input.explore.not } : undefined;
    if (briefInput !== undefined) {
      if (byYou()) throw new AgentError("chat_only", "The agent writes the soundtrack brief from your words.");
      const want = String(briefInput?.want ?? "").replace(/\s+/g, " ").trim().slice(0, 160);
      const not = [briefInput?.not ?? []].flat().map((word) => String(word).replace(/\s+/g, " ").trim().slice(0, 80)).filter(Boolean).slice(0, 6);
      if (briefInput !== null && !want) throw new AgentError("bad_input", 'brief is {want:"upbeat, playful, modern electronic", not:["cinematic", "vocals"]}: want is the sound in words (a lane, mood, instruments), each not one thing to avoid. brief:null clears it.');
      brief = briefInput === null ? null : { want, not };
    }
    sc.brief = brief;
    // Lane and brief vectors from CLAP's text model (backend/music-embed.mjs); null when it is off.
    // The text model loads only once a song has an embedding to compare with.
    const embed = deps.musicEmbed ?? null;
    let textJob = null;
    let scored = false;
    // The lanes' vectors ship with kino (answered at once); the brief's words may wait for the text
    // model, so the lanes alone come back (length LANES.length) until it has loaded.
    sc.textFor = (list) => {
      const any = [...list.map((entry) => entry.measure?.embedding), ...sc.taste.liked.map((entry) => entry.embedding), ...sc.taste.rejected.map((entry) => entry.embedding)].some(Boolean);
      if (!embed || !any) return Promise.resolve(null);
      textJob ??= (async () => {
        const lanes = await embed.text(LANES.map((lane) => lane.prompt));
        if (!lanes) return null;
        const words = brief ? await embed.text([brief.want, ...brief.not]) : null;
        return words ? [...lanes, ...words] : lanes;
      })().catch(() => null);
      return textJob;
    };
    // Every measured song's fit and the shortlist's order (backend/songTaste.mjs rankSongs): taste,
    // lane and brief first, story fit inside that.
    sc.rankAll = async (list) => {
      const vectors = await sc.textFor(list);
      const lanes = vectors ? LANES.map((lane, index) => ({ id: lane.id, vector: vectors[index] })) : null;
      scored = Boolean(vectors && brief && vectors.length > LANES.length);
      const briefVectors = scored ? { want: vectors[LANES.length], not: vectors.slice(LANES.length + 1) } : null;
      return rankSongs(list, { taste: sc.taste, compare: (measure) => compareToStory(measure, story), spoken, length: story.length, lanes, brief: briefVectors });
    };
    sc.fitWords = (entry) => (entry.fit ? `  fit ${entry.fit.fit}${entry.fit.why ? ` (${entry.fit.why})` : ""}` : null);
    // Said once when the model could not load (no network on first use).
    // Also said: the brief's words are still loading their model, and earlier songs' embeddings are being made.
    const withNotice = (reply) => {
      const lines = [embed?.notice?.(), embed?.loading?.() ? "the brief's scores wait for CLAP's text model, loading in the background (the first use downloads it); they arrive on a later call." : null, backfillLine].filter(Boolean);
      return lines.length ? { ...reply, text: `${reply.text}\n${lines.join("\n")}` } : reply;
    };
    // shared: the person's "use" and "no" are saved too (the list is theirs as much as the agent's).
    sc.save = async (candidates, reply) => {
      const ranked = await sc.rankAll(keepCandidates(candidates));
      return ctx.done(projectId, withNotice(reply), { shared: true, change(draft) {
        draft.soundtrack = { candidates: ranked, story, ...(brief ? { brief } : {}) };
      } });
    };
    sc.storyLine = `story: ${story.beats.length ? `${plural(story.beats.length, "beat")} from notes intents` : "no intents yet, so the whole scene is one beat"} · ${story.length}s`;
    const briefLine = () => (brief ? `brief: want "${brief.want}"${brief.not.length ? `, not ${brief.not.map((word) => `"${word}"`).join(", ")}` : ""}${scored ? "" : " (scored once songs are measured with embeddings)"}` : null);

    if (input.brief !== undefined) {
      return sc.save(kept, { text: brief ? `brief saved: want "${brief.want}"${brief.not.length ? `, not ${brief.not.map((word) => `"${word}"`).join(", ")}` : ""}. Measured songs rank by it; search with its words.` : "Brief cleared.", data: { brief } });
    }
    const used = /^(use|no)\s+(\S+)$/i.exec(String(name ?? "").trim());
    if (used) return soundtrackChoice(sc, used);
    if (input.note !== undefined) return soundtrackNote(sc, input);
    if (input.measure !== undefined) return soundtrackMeasure(sc, input);
    if (input.song !== undefined) return soundtrackSong(sc, input);
    if (input.like !== undefined) return soundtrackLike(sc, input);
    if (input.explore !== undefined && input.explore !== false) return soundtrackExplore(sc, input);
    if (search) return soundtrackSearch(sc, input, search);

    const measuredRows = (await sc.rankAll(kept)).filter((entry) => entry.fit).sort((a, b) => a.fit.order - b.fit.order);
    const rows = measuredRows.map((entry) => [compareText(entry, compareToStory(entry.measure, story)), sc.fitWords(entry)].join("\n"));
    const tasteLine = `taste: ${plural(sc.taste.liked.length, "liked song")}, ${plural(sc.taste.rejected.length, "rejected song")}${sc.taste.liked.length ? ` (more like them: library {topic:"soundtrack", like:""})` : ""}`;
    // No song in the project yet: the list's own next call measures, waits or imports, and one
    // line says the same (song-step.mjs). Before the pick the sketch round is the step instead.
    const move = state.brief?.treatments?.picked && (await ctx.songNeeded(record.document)) === "pick" ? songListMove(kept, measuredRows) : null;
    const unmeasured = (entry) => `${entry.id} '${entry.title}'${licenseTag(entry)} · ${entry.failed ? `could not be fetched (${String(entry.failed).slice(0, 80)})` : entry.queued ? "measuring" : "not measured"}`;
    return ctx.done(projectId, withNotice({ ...(move ? { nextCall: move.call } : {}), text: kept.length ? [sc.storyLine, briefLine(), tasteLine, ...rows, ...kept.filter((entry) => !entry.measure).map(unmeasured), move?.line].filter(Boolean).join("\n")
      : 'No soundtrack candidates yet: library {topic:"soundtrack", song:"<title> by <artist>"} (a song the person named), search:"<mood, genre, tempo words>", explore:true or like:"yt:<a song the person likes>".', data: { candidates: kept.length, measured: rows.length, ...(brief ? { brief } : {}), ranked: measuredRows.map((entry) => ({ id: entry.id, fit: entry.fit.fit, ...(entry.fit.lane ? { lane: entry.fit.lane } : {}) })) } }));
  }

  // edit {ops:[{op:"borrow_rhythm", ref, fit?, at?, scene?}]}: the reference's cut times as
  // set_cues marks (rhythm-1, …). Only the times come in; the reference is saved in the project.
  async function withBorrowedRhythm(ops, document, { dryRun = false } = {}) {
    if (!Array.isArray(ops) || !ops.some((op) => (op?.op ?? op?.type) === "borrow_rhythm")) return ops;
    if (!deps.inspire) throw new AgentError("failed", "Inspire is not available here.");
    const out = [];
    for (const op of ops) {
      if ((op?.op ?? op?.type) !== "borrow_rhythm") { out.push(op); continue; }
      const id = refId(op.ref);
      if (!id) throw new AgentError("bad_input", `borrow_rhythm needs ref: a reference from library {topic:"inspire"}, such as yt:dQw4w9WgXcQ. ${BORROW_HELP}`);
      const ref = await deps.inspire.reference(id, { full: true });
      if (!ref) throw new AgentError("not_found", `${id} is not in kino's references: search for it first (library {topic:"inspire", search}).`);
      if (!ref.numbers) throw new AgentError("not_ready", `${id} is not measured yet (${numbersLine(ref)}). library {topic:"inspire", name:"${id}"} waits for its numbers.`);
      const wanted = op.scene ?? op.sceneId;
      const scene = wanted === undefined ? document.scenes[0] : document.scenes.find((entry) => entry.id === wanted || entry.name === wanted);
      if (!scene) throw new AgentError("bad_input", `No scene "${wanted}".`, { didYouMean: closest(String(wanted), document.scenes.flatMap((entry) => [entry.id, entry.name].filter(Boolean))) });
      const length = Number(scene.duration) || 0;
      const at = Math.max(0, Number(op.at) || 0);
      // The skeleton (backend/skeleton.mjs) scales to the scene by default; fit:false keeps the measured seconds.
      const fit = op.fit === false ? null : op.fit === true || op.fit === undefined ? Math.max(0, length - at) : Number(op.fit) > 0 ? Number(op.fit) : null;
      // The song's seams (fit_music marks them song-...) are the sections the reference's pace maps onto.
      const seams = (document.cues ?? []).filter((cue) => cue.kind === "marker" && String(cue.name ?? "").startsWith("song-") && Number.isFinite(cue.time)).map((cue) => cue.time);
      const lent = lendFromReference(ref, { document, projectId: document.id, length, at, fit, seams, seed: op.seed, order: op.order });
      const { cues } = lent;
      (out.lent ??= []).push(lent.note);
      const remove = (document.cues ?? []).filter((cue) => cue.kind === "marker" && /^rhythm-\d+$/.test(cue.name) && !cues.some((entry) => entry.name === cue.name)).map((cue) => cue.name);
      out.push({ op: "set_cues", cues, ...(remove.length ? { remove } : {}) });
      if (!dryRun) await deps.inspire.setSaved(document.id, id, true).catch(() => {});
    }
    return Object.assign(out, ops.wrapped ? { wrapped: true } : {}, ops.alias ? { alias: ops.alias } : {});
  }

  // borrow_rhythm's lend (backend/skeleton.mjs): the reference's skeleton onto this scene, snapped to
  // the project's beat cues (else its rhythm), seeded by the project id unless seed is given.
  function lendFromReference(ref, { document, projectId, length, at, fit, seams, seed, order }) {
    const skeleton = referenceSkeleton(ref);
    const beatCues = (document.cues ?? []).filter((cue) => cue.kind === "beat" && Number.isFinite(cue.time)).map((cue) => cue.time);
    const bpm = Number(document.rhythm?.bpm);
    const beats = beatCues.length ? beatCues : bpm > 0 ? Array.from({ length: Math.ceil((length * bpm) / 60) + 1 }, (_, index) => (Number(document.rhythm.offset) || 0) + (index * 60) / bpm) : [];
    const beatsFrom = beatCues.length ? `${beatCues.length} beat cues` : bpm > 0 ? `the project rhythm (${Math.round(bpm)} bpm)` : null;
    const given = Number.isFinite(Number(seed)) && seed !== null && seed !== undefined && seed !== "";
    // A record with no cut list has no skeleton: its section pace is lent as before (rhythmCues).
    if (!skeleton) {
      const old = rhythmCues(ref.numbers, { length, fit, at, seams });
      return { ...old, note: `borrow_rhythm from ${ref.id}: no measured cut list, so its pace per section (scaled ${old.scale}x, no seed): ${old.cues.length} marks rhythm-1 to rhythm-${old.cues.length}` };
    }
    // The shortest lent shot is 6 frames of this project.
    const lent = lendSkeleton(skeleton, { length, at, fit, seams, beats, fps: projectFps(document),
      seed: given ? Math.abs(Math.round(Number(seed))) : seedOf(projectId), order: order === "exact" ? "exact" : "shuffle" });
    lent.seedFrom = given ? "given" : "from the project id; seed:<n> overrides";
    return { ...lent, note: lendNote(skeleton, lent, { ref: ref.id, beatsFrom }) };
  }

  return { boardPaceFor, cueMediaFor, exploring, mixReadoutFor, musicLineFor, musicMapsFor, sceneCueLinesFor, songGridFor, songJoinNotes, songNeeds, soundtrack, withBorrowedRhythm };
}
