// Footage topic, clip import/open preparation, hearing/measuring, and spoken-span queries.
import { stat } from "node:fs/promises";
import path from "node:path";
import { addCandidates, FOOTAGE_RESULT_KEEP_MS, FootageError, markPlaces, parseRef as parseFootageRef, personClipCount, personClipsLine, scanIdOf } from "../footage-finder/actions.mjs";
import { elsewhereLine, knownEdits, withStudies } from "../footage-finder/search.mjs";
import { findCutClips, importedSeconds, planTake, takeText } from "../footage-finder/take.mjs";
import { SAYS_MIN_SECONDS, saysOf } from "../footage-finder/words.mjs";
import { mediaAllowedIn } from "../media-use.mjs";
import { burnedTextCurrent } from "../footage/burned-text.mjs";
import { videoScene } from "./quality.mjs";
import { existsSync } from "node:fs";
import { measureFileLevels } from "../audio-levels.mjs";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { readClipSound, speechWords } from "../../engine/speech.js";
import { call as nextOf } from "./next-call.mjs";
import { AgentError } from "./service-help.mjs";

export function createServiceFootage(ctx) {
  const { agentState, beatAnalysis, byYou, deps, footageActions, footageCache, footageOrigin, peopleCache, songShapes, store, transcripts } = ctx;
  // After an import (index.mjs, on the import queue): what compose {footage} reads first, made with
  // the same calls and inputs footageFacts uses and kept beside the file, so the first compose (and
  // look heroes, whose ranking reads the same two measures) finds them saved. A video: its footage
  // measure and its sound's loudness; a sound: its loudness, beats and song sections. Each cache
  // reads its saved file first. `step(work)` runs each heavy step (backgroundStep: when renders and
  // calls pause, at low priority); a failure is left for first use to meet as it does now.
  async function prepareImported(file, { mime = "", width, height, duration, hasAudio } = {}, { step = (work) => work() } = {}) {
    const kind = String(mime).split("/")[0];
    if (kind === "video" && duration > 0) {
      await step(() => footageCache.video(file, { width: width || 1920, height: height || 1080, duration })).catch(() => null);
      // The burned-in text read (subtitles, marks) is kept on the record once, so check and heroes find it saved.
      if (deps.videoFacts) await step(() => deps.videoFacts(path.basename(file))).catch(() => null);
      // And the people a full check finds (people-v1, subjects-v1): the first full check measured
      // every clip, one at a time (20 1440p screen recordings: 41 s of a 63 s check). Read from the
      // file: Vision's boxes on the check proxy's pictures differ (saliency median 1.5% of the frame).
      if (width > 0 && height > 0) await step(() => peopleCache.get(file, { width, height, duration })).catch(() => null);
      if (hasAudio) await step(() => footageCache.sound(file)).catch(() => null);
    } else if (kind === "audio") {
      await step(() => footageCache.sound(file)).catch(() => null);
      const analysis = await step(() => beatAnalysis.get(file)).catch(() => null);
      if (analysis?.bpm && songShapes?.get) await step(() => songShapes.get(file, analysis.bpm)).catch(() => null);
    }
  }

  // When a project opens (project open, and the open project when the server starts: index.mjs),
  // its clips a full check would otherwise wait on go on the import queue (deps.backgroundQueue: one
  // file at a time, each step at low priority once calls pause): burned-in text not read by the
  // current reader (the check's own test, quality.mjs mediaSizes) and people not found yet. The
  // clips the agent looked at last go first, then the newest imports. Only this project's clips
  // are read, one record each. Answers [{file, text, people}] as queued.
  async function prepareOpened(projectId = null) {
    if (!deps.backgroundQueue || !deps.mediaRoot) return [];
    const wanted = projectId ?? await ctx.readCurrent();
    const record = wanted ? await store.getProject(String(wanted)).catch(() => null) : null;
    if (!record) return [];
    const looks = (await agentState.read(record.document.id).catch(() => null))?.sourceLooks ?? {};
    const lookedAt = Object.values(looks).map((look) => look?.src).reverse();
    const clips = [];
    const seen = new Set();
    for (const scene of record.document.scenes) for (const layer of scene.layers) {
      if (layer.type !== "video" || !layer.src || seen.has(layer.src)) continue;
      seen.add(layer.src);
      const media = await ctx.mediaRecord(layer.src);
      if (!(media?.width > 0 && media?.height > 0) || media.hasVideo === false || media.recording) continue;
      const file = path.join(deps.mediaRoot, mediaIdFromSource(layer.src));
      const text = Boolean(deps.videoFacts) && !burnedTextCurrent(media);
      const people = peopleCache.known ? !(await peopleCache.known(file)) : false;
      if (!text && !people) continue;
      const looked = lookedAt.indexOf(layer.src);
      const imported = looked >= 0 ? 0 : await stat(file).then((info) => info.mtimeMs, () => 0);
      clips.push({ file, id: mediaIdFromSource(layer.src), media, text, people, looked: looked >= 0 ? looked : Infinity, imported });
    }
    clips.sort((a, b) => a.looked - b.looked || b.imported - a.imported);
    for (const clip of clips) {
      const info = { width: clip.media.width, height: clip.media.height, duration: clip.media.duration };
      deps.backgroundQueue(`prepare\n${clip.file}`, async (step) => {
        if (clip.text) await step(() => deps.videoFacts(clip.id)).catch(() => null);
        if (clip.people) await step(() => peopleCache.get(clip.file, info)).catch(() => null);
      });
    }
    return clips.map(({ file, text, people }) => ({ file, text, people }));
  }

  // ---- soundtrack (backend/soundtrack.mjs): songs measured against the story -----------------
  // library {topic:"soundtrack"}: search {search, source?}, like:"<yt id>" (YouTube's mix for it;
  // "" uses the person's liked songs), measure:"<id>", note:{id, why, verdict}, name:"use <id>" or
  // "no <id>" (the person, from the inspire screen; kept as their taste in backend/songTaste.mjs),
  // or nothing (every candidate by fit). Candidates live in the project's agent state
  // (`soundtrack`), with the story they were compared against and each measured song's fit, so
  // the inspire screen draws them (dashboard agentSlice).
  // The video's spoken lines ([[from, to]] seconds) from saved transcripts only (no new
  // transcribing): sung vocals over them count against a song's fit.
  // Each speaking layer's saved transcript words in scene seconds ({layerId: [{start, end}]}), music
  // layers (`skip`) and files aside: look sound's lines (sound-map.mjs heardLines).
  async function spokenWordsByLayer(scene, document, skip = new Set()) {
    const byLayer = {};
    for (const layer of scene.layers ?? []) {
      if (!["audio", "video"].includes(layer.type) || !layer.src || layer.enabled === false || skip.has(layer.id)) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      if (await ctx.isMusicFile(file)) continue;
      const transcript = await transcripts.saved?.(file, document, layer);
      if (!transcript) continue;
      try { byLayer[layer.id] = speechWords(scene, [layer], transcript).filter((word) => !word.unclear).map((word) => ({ start: word.start, end: word.end })); } catch { /* not speech kino can place */ }
    }
    return byLayer;
  }

  async function spokenSpans(scene, document) {
    const words = [];
    for (const layer of scene.layers ?? []) {
      if (!["audio", "video"].includes(layer.type) || !layer.src || layer.enabled === false) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      if (await ctx.isMusicFile(file)) continue;
      const transcript = await transcripts.saved?.(file, document, layer);
      if (!transcript) continue;
      try { words.push(...speechWords(scene, [layer], transcript).filter((word) => !word.unclear)); } catch { /* not speech kino can place */ }
    }
    const spans = [];
    for (const word of words.sort((a, b) => a.start - b.start)) {
      const last = spans.at(-1);
      if (last && word.start - last[1] < 0.6) last[1] = Math.max(last[1], word.end);
      else spans.push([word.start, word.end]);
    }
    return spans;
  }

  // library {topic:"footage"}: the project's found videos (search, scan, note). The answer's
  // update is applied to the saved footage state inside the call's own state update.
  // What this project's inspire already holds (results, saved references, measured patches), so the
  // footage answers can flag a candidate that is someone else's edit (footage-finder/search.mjs). Null when unknown.
  // study(id) reads any video's stored study (no measuring starts), for a patch that stays in place.
  async function footageKnown(projectId) {
    const view = await deps.inspire?.projectView?.(projectId).catch(() => null);
    const study = deps.inspire?.reference ? async (id) => (await deps.inspire.reference(id))?.measuredDoubt ?? "" : null;
    return view ? knownEdits(view, study) : null;
  }

  async function footage(input) {
    if (!footageActions) throw new AgentError("failed", "The footage finder is not available here.");
    if (byYou()) throw new AgentError("chat_only", "The agent searches and scans footage.");
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    const state = await agentState.read(projectId);
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    let reply;
    const song = ({ signal } = {}) => ctx.songNeeds(record.document, media, signal);
    const personClips = personClipCount(record.document, media);
    const word = state.origin?.words?.[0]?.word;
    const origin = word && !personClips ? { word, about: state.brief?.fields?.about?.quote ?? state.brief?.fields?.about?.text ?? "" } : null;
    const known = await footageKnown(projectId);
    // scan:"all": the project's imported found shots are named in its list; like {ref, t} reads a
    // saved reference's kept shot pictures (inspire look vectors).
    const imported = media.filter((item) => item?.footage && mediaAllowedIn(item, projectId)).map((item) => ({ candidate: item.footage.candidate, shot: item.footage.shot, name: item.name }));
    const referenceLook = async (id) => (await deps.inspire?.reference?.(id, { look: true }))?.look ?? null;
    try { reply = await footageOrigin.run(origin, () => footageActions.handle(input, { footage: state.footage ?? null, latest: async () => (await agentState.read(projectId)).footage ?? null, personClips, song, known, imported, referenceLook })); }
    catch (error) {
      if (!(error instanceof FootageError)) throw error;
      throw Object.assign(new AgentError(error.code, error.message), error.nextCall ? { nextCall: error.nextCall } : {});
    }
    const { update, ...answer } = reply;
    // F numbers belong to one project: an answer made without project= says which one it used.
    if (!input.project && typeof answer.text === "string") answer.text = `Project ${record.document.id} (the open one; project=<id> picks another, and its F numbers are its own).\n${answer.text}`;
    return ctx.done(projectId, answer, update ? { change(draft) { draft.footage = update(draft.footage ?? null); } } : undefined);
  }

  // Found-footage imports running now, by project, candidate and the shots or stretch asked (like
  // a footage scan): a repeated call joins the running one or collects its finished result.
  const footageTakes = new Map();

  // A project's imports run one after another (each is a download, then cuts under the heavy decode
  // slot): a call sent while one runs is queued behind it and answers when its own import is done.
  // projectId → {tail (the last queued job's promise), jobs (queued or running, in order)}.
  const footageQueues = new Map();

  // How long an import call waits (queue time and its own run) before it answers "queued/running".
  // 60 s is the brief's number (found-shared); a guess that it stays inside an agent client's tool timeout.
  const FOOTAGE_IMPORT_WAIT_MS = 60_000;

  // The lines each imported clip says in its own sound, for a clip of SAYS_MIN_SECONDS or more
  // that has sound (over -55 LUFS) and that the video's captions say nothing about: whisper reads
  // it once and keeps the transcript beside the file, so compose, checks and keep_line reuse it.
  // Returns {byId: {mediaId: lines}, missing} or null when there is nothing to say (take.mjs takeText).
  // Each entry is {lines, voice, lufs} (engine/speech.js readClipSound plus the clip's integrated
  // loudness): run 8 read 12 of 13 clips as "no speech heard" while every one had sound at -15.9
  // to -43.1 LUFS (.scratch/run8/trace/audio.md L67), so every clip with sound gets its level.
  async function hearClips(media, captions, document) {
    const byId = {};
    let missing = null;
    let fetching = false;
    for (const item of media) {
      const seconds = Number(item.duration) || 0;
      if (item.hasAudio === false || !deps.mediaRoot) continue;
      const file = path.join(deps.mediaRoot, item.id);
      if (!existsSync(file)) continue;
      const lufs = await clipLufs(file);
      if (lufs !== null) byId[item.id] = { lines: [], voice: [], lufs };
      if (!(seconds >= SAYS_MIN_SECONDS)) continue;
      if (captions?.lines && saysOf(captions.lines, Number(item.footage?.cutAt ?? item.footage?.start) || 0, seconds).length) continue;
      try {
        if (!((await footageCache.sound(file)).loud > -55)) continue;
        const english = await transcripts.get(file, document, { src: item.src });
        // A clip with voice is heard once more in its own language, with whisper's English (transcribe.mjs heard).
        const said = (await transcripts.heard?.(file, document, { src: item.src }, english).catch(() => null)) ?? english;
        const { lines, voice, language, p } = readClipSound(said);
        if (said.languageModel === "fetching") fetching = true;
        if (lines.length || voice.length || lufs !== null) byId[item.id] = { lines: lines.sort((a, b) => (a.end - a.start) - (b.end - b.start) || a.start - b.start).slice(0, 3), voice, lufs, ...(language ? { language, p } : {}) };
      } catch (error) {
        if (/install/i.test(String(error?.message))) missing = "no speech model";
      }
    }
    // Sounds besides words for every clip with sound, short ones too (backend/footage/sounds.mjs).
    for (const item of media) if (byId[item.id]) byId[item.id].sounds = await ctx.clipSounds(path.join(deps.mediaRoot, item.id));
    return Object.keys(byId).length || missing ? { byId, missing, ...(fetching ? { fetching: true } : {}) } : null;
  }

  // A clip's integrated loudness (FFmpeg ebur128), or null when it is silent or cannot be read.
  async function clipLufs(file) {
    try { return (await (deps.clipLevels ?? measureFileLevels)(file)).integratedLufs; } catch { return null; }
  }

  // project {action:"import", file:"F1", options:{shots}} (or F1.37, clip:<id>, from/to): shots of a
  // scanned found video become clips for this project (footage-finder/take.mjs), each with its
  // credit and code; the candidate keeps what it imported, for the 15 min a project cap.
  async function footageImport(input) {
    if (!deps.footage?.take) throw new AgentError("failed", "The footage finder is not available here.");
    const footageError = (error) => Object.assign(new AgentError(error.code, error.message), error.nextCall ? { nextCall: error.nextCall } : {});
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    let state = await agentState.read(projectId);
    const file = input.file.trim();
    let asked = parseFootageRef(file);
    const listed = () => (asked && !asked.top ? (state.footage?.candidates ?? []).find((entry) => (asked.code ? entry.code === asked.code : entry.id === asked.id)) : null);
    let candidate = listed();
    // An F code this project does not have is most likely another project's (a/result.md friction 1:
    // F5 sent from the earlier project's answers). The found clips in the media library remember
    // which video each code named: one video → it joins here below, under this project's own code;
    // several → their ids are listed in the not_found answer.
    let otherCode = null;
    let otherIds = [];
    if (!candidate && asked?.code) {
      const library = (await deps.listMedia?.().catch(() => [])) ?? [];
      otherIds = [...new Set(library.filter((item) => item?.footage?.code === asked.code && item.projectId !== projectId && /^clip:yt-/.test(String(item.footage.candidate ?? "")))
        .map((item) => item.footage.candidate))];
      if (otherIds.length === 1) { otherCode = asked.code; asked = { id: otherIds[0] }; }
    }
    // A video another project scanned (its scan is in the data folder, keyed by the video's id) joins
    // this project's list under a new code of its own, so clip:yt-<id> imports at once (found-shared).
    if (!candidate && asked?.id?.startsWith("clip:yt-")) {
      const id = scanIdOf({ id: asked.id });
      const have = await deps.footage.readScan?.(id).catch(() => null);
      if (have?.shots?.length) {
        const videoId = id.slice("yt-".length);
        await agentState.update(projectId, (draft) => {
          const order = draft.footage?.order ?? [];
          draft.footage = addCandidates(draft.footage ?? null, [{ id: asked.id, source: "youtube", videoId, title: have.title ?? "", page: `https://www.youtube.com/watch?v=${videoId}`, license: "unknown",
            scan: { id, shots: have.shots.length, at: have.scannedAt ?? null, ...(have.marks?.length ? { logo: markPlaces(have.marks) } : {}) } }]);
          draft.footage.order = order;
        });
        state = await agentState.read(projectId);
        candidate = listed();
      }
    }
    if (!candidate) {
      const others = otherIds.length > 1 ? ` Other projects used ${asked.code} for ${otherIds.slice(0, 4).join(", ")}: import one of them by that id (file:"clip:yt-<id>").` : "";
      throw Object.assign(new AgentError("not_found", `${file} is not one of this video's found videos: search and scan first, then import the scan's shots.${asked?.code ? ` F codes belong to one project; a video scanned on this computer imports here by its id (file:"clip:yt-<id>"), at once.${others}` : ""}`),
        { nextCall: asked?.id ? nextOf("library", { topic: "footage", scan: file }) : nextOf("library", { topic: "footage" }) });
    }
    // Said first in the answer when another project's code was sent.
    const joinedLine = otherCode ? `${otherCode} is another project's code: its video joined this one as ${candidate.code}.` : "";
    const options = input.options && typeof input.options === "object" ? input.options : {};
    const from = input.from ?? options.from;
    const to = input.to ?? options.to;
    // A repeated call (the agent's tool call timed out or was cancelled) joins the import still
    // running, or collects its finished result, instead of downloading and adding the clips twice.
    const shotsAsked = (Array.isArray(options.shots) ? options.shots : options.shots === undefined ? [] : [options.shots]).map(String).sort();
    const key = `${projectId}\n${candidate.id}\n${JSON.stringify({ file, shots: shotsAsked, from: from ?? null, to: to ?? null })}`;
    let job = footageTakes.get(key);
    if (!job) {
      const scan = candidate.scan ? await deps.footage.readScan(scanIdOf(candidate)).catch(() => null) : null;
      const queue = footageQueues.get(projectId) ?? { tail: Promise.resolve(), jobs: [] };
      footageQueues.set(projectId, queue);
      let pieces;
      // Seconds already queued count toward the project's cap, as they will be imported before this one.
      try { pieces = planTake(candidate, scan, { file, shots: options.shots, from, to, used: importedSeconds(state.footage) + queue.jobs.reduce((sum, each) => sum + each.seconds, 0) }); }
      catch (error) { if (error instanceof FootageError) throw footageError(error); throw error; }
      job = { pieces: pieces.length, code: candidate.code, seconds: pieces.reduce((sum, piece) => sum + piece.end - piece.start, 0), running: false };
      // The job saves what it imported itself, so the 15 min cap counts it even when no call
      // collects the answer.
      // The scan's burned-in marks go on each clip's record (the burned_in_mark check reads them).
      const mine = job;
      const run = async () => {
        mine.running = true;
        try {
          // Pieces a clip in the library already holds (cut from this same video by any project) are
          // reused: only the others are downloaded. The media library is the download cache.
          const library = (await deps.listMedia?.().catch(() => [])) ?? [];
          const { have, missing } = findCutClips(library, candidate, pieces, (item) => Boolean(deps.mediaRoot) && existsSync(path.join(deps.mediaRoot, item.id)));
          // A reused clip another project cut is noted as used here too, so this project's clip sheet,
          // shape and sharing links see it before any layer holds it, and deleting that project keeps it.
          const foreign = have.map((each) => each.item).filter((item) => !mediaAllowedIn(item, projectId));
          if (foreign.length) await Promise.resolve(deps.noteMediaUse?.(projectId, foreign.map((item) => item.id))).catch(() => {});
          const taken = missing.length ? await deps.footage.take(candidate, missing, { projectId, marks: scan?.marks ?? [] }) : { media: [], failed: [] };
          const result = { ...taken, media: [...have.map((each) => each.item), ...taken.media].sort((a, b) => (Number(a.footage?.start) || 0) - (Number(b.footage?.start) || 0)), reused: have.length };
          const seconds = result.media.reduce((sum, item) => sum + (Number(item.duration) || 0), 0);
          const shots = result.media.map((item) => item.footage?.shot).filter((n) => n !== null && n !== undefined);
          if (result.media.length) {
            await agentState.update(projectId, (draft) => {
              const entry = draft.footage?.candidates?.find((each) => each.id === candidate.id);
              if (!entry) return;
              // A shot this project already counted is not counted again (a repeat call reuses its clip).
              const counted = new Set(entry.imported?.shots ?? []);
              const fresh = result.media.filter((item) => item.footage?.shot === null || item.footage?.shot === undefined || !counted.has(item.footage.shot));
              const added = fresh.reduce((sum, item) => sum + (Number(item.duration) || 0), 0);
              entry.imported = { shots: [...new Set([...counted, ...shots])], seconds: Math.round(((Number(entry.imported?.seconds) || 0) + added) * 100) / 100 };
            });
          }
          // What the clips say: the video's captions (kept since the scan, so usually no new request).
          // Only for a clip long enough to carry a line; no captions, or a failure, adds nothing.
          const captions = result.media.some((item) => Number(item.duration) >= SAYS_MIN_SECONDS)
            ? await deps.footage.captions?.(candidate).catch(() => null) : null;
          // And, for a clip the captions say nothing about, what its own sound says (whisper; kept beside the file, so a reused clip is not read twice).
          const heard = await hearClips(result.media, captions, record.document);
          return { value: { ...result, ...(captions?.lines ? { captions } : {}), ...(heard ? { heard } : {}) } };
        } catch (error) { return { error }; }
      };
      job.promise = queue.tail.then(run);
      queue.tail = job.promise;
      queue.jobs.push(job);
      job.promise.finally(() => {
        queue.jobs = queue.jobs.filter((each) => each !== mine);
        if (!queue.jobs.length && footageQueues.get(projectId) === queue) footageQueues.delete(projectId);
        setTimeout(() => { if (footageTakes.get(key) === mine) footageTakes.delete(key); }, FOOTAGE_RESULT_KEEP_MS).unref?.();
      });
      footageTakes.set(key, job);
    }
    let timer;
    const waited = await Promise.race([job.promise, new Promise((resolve) => { timer = setTimeout(() => resolve(null), deps.footageWaitMs ?? FOOTAGE_IMPORT_WAIT_MS); })]);
    clearTimeout(timer);
    const repeat = nextOf("project", { action: "import", file, ...(input.options !== undefined ? { options: input.options } : {}), ...(input.from !== undefined ? { from: input.from } : {}), ...(input.to !== undefined ? { to: input.to } : {}) });
    if (!waited) {
      // Not a refusal and not a blind resend: the import keeps going by itself. Said: where it stands,
      // and how to read its result (the same call returns the finished answer at once, nothing twice).
      const jobs = footageQueues.get(projectId)?.jobs ?? [];
      const ahead = Math.max(0, jobs.indexOf(job));
      const where = job.running ? `running now (${job.pieces} piece${job.pieces === 1 ? "" : "s"}: download, then an exact cut and encode each)` : `queued, ${ahead} import${ahead === 1 ? "" : "s"} of this project ahead of it (${job.pieces} piece${job.pieces === 1 ? "" : "s"})`;
      return ctx.done(projectId, { text: `${candidate.code} import ${where}. It keeps going by itself and the clips join the media list when it ends. Read its result with this same call: it returns the finished answer at once and downloads nothing twice; look {mode:"source"} shows the clips.`,
        data: { importing: candidate.code, queued: !job.running, ahead }, nextCall: repeat });
    }
    // The answer is told once: the next same call imports again.
    if (footageTakes.get(key) === job) footageTakes.delete(key);
    if (waited.error) {
      const error = waited.error;
      if (error?.code === "BOT_CHECK") throw new AgentError("bot_check", 'YouTube asked for a bot check, so kino pauses YouTube downloads for 15 minutes (no cookies are ever sent). Use the person\'s own clips, or Commons: library {topic:"footage", search, source:"commons"}.');
      throw new AgentError("failed", `${candidate.code} could not be imported: ${String(error?.message ?? error).split("\n")[0].slice(0, 240)}`);
    }
    const result = waited.value;
    if (!result.media.length) throw new AgentError("failed", takeText(candidate, result));
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    const lead = personClipsLine(personClipCount(record.document, media));
    // The first footage settles the frame shape (no video layer yet, the person named none).
    const shaped = await ctx.shapeAtImport(projectId).catch(() => "");
    // The video's frame after that, so a burned-in mark's crop numbers fit the scene they go into.
    const marked = result.media.find((item) => item.footage?.marks?.length);
    const frameScene = marked ? videoScene((await store.getProject(projectId).catch(() => null))?.document ?? record.document) : null;
    const frame = frameScene ? { width: frameScene.width, height: frameScene.height } : null;
    const answer = { text: [lead, joinedLine, takeText(candidate, { ...result, frame }), elsewhereLine(candidate, await withStudies(await footageKnown(projectId), [candidate])), shaped].filter(Boolean).join("\n"),
      data: { code: candidate.code, media: result.media.map(({ id, src, name, duration, width, height, footage }) => ({ id, src, name, duration, width, height, shot: footage?.shot ?? null })), failed: result.failed,
        ...(marked ? { marks: marked.footage.marks } : {}) },
      nextCall: nextOf("look", { mode: "source" }) };
    return ctx.done(projectId, answer);
  }

  return { clipLufs, footage, footageImport, prepareImported, prepareOpened, spokenSpans, spokenWordsByLayer };
}
