// Export and render job lifecycle, queueing, persistence, cancellation, and formatting.
import { access, copyFile, mkdir, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { randomUUID } from "node:crypto";
import { exportFrameTime, exportProfile } from "../../engine/exportOptions.js";
import { isStillFormat } from "../../engine/stillFrame.js";
import { fpsLabel, parseFps, readFps } from "../../engine/frameRate.js";
import { closest } from "./refs.mjs";
import { refName, sec } from "./describe.mjs";
import { finishLog, stepsLine } from "./step-log.mjs";
import { mainScene } from "../../engine/board.js";
import { cutFacts, cutLines } from "../../engine/cutFacts.js";
import { openFindingLines } from "./checks.mjs";
import { videoScene } from "./quality.mjs";
import { houseMoments, houseStructure, houseType } from "../house-memory.mjs";
import { blocksFinal, tasteNotes } from "../../engine/quality/index.js";
import { sceneNeedsChromium } from "../raster-policy.mjs";
import { rendererIsProcessor } from "../render-devices.mjs";
import { plannedFrameCount } from "../export-batches.mjs";
import { drawnSeconds, estimateWords, renderEstimate } from "./render-estimate.mjs";
import { avOffsetFinding } from "./av-offset.mjs";
import { describeLevels } from "../audio-levels.mjs";
import { captionEvents, writeCaptionFiles } from "./caption-export.mjs";
import { DRAFT_LIMIT_BYTES, pruneDraftRenders, renderStem } from "./render-prune.mjs";
import { renderCreditsFile } from "../publish.mjs";
import { fastPreviewOptions, rangeCaptions, renderRange } from "../render-range.mjs";
import { AgentError, checkOutFolder, compact, plural, RENDER_WAIT_MS } from "./service-help.mjs";

export function createServiceRender(ctx) {
  const { agentDirectory, caller, deps, exportBatches, now, store } = ctx;
  const renders = new Map();

  const reservedRenderIds = new Set();

  const renderStartLines = new Map();

  let savedExportsCache = null;

  async function projectCreateDefaults() {
    const fromDeps = { ...(deps.renderDefaults?.() ?? {}), ...(deps.exportDefaults?.() ?? {}) };
    if (fromDeps.aspect !== undefined && fromDeps.resolution !== undefined && fromDeps.fps !== undefined) {
      return fromDeps;
    }
    if (!agentDirectory) return fromDeps;
    const file = path.join(agentDirectory, "dashboard.json");
    try {
      const info = await stat(file);
      if (!savedExportsCache || savedExportsCache.mtimeMs !== info.mtimeMs || savedExportsCache.size !== info.size) {
        const stored = JSON.parse(await readFile(file, "utf8"));
        const exp = stored?.settings?.exports && typeof stored.settings.exports === "object" ? stored.settings.exports : {};
        savedExportsCache = { mtimeMs: info.mtimeMs, size: info.size, exports: exp };
      }
      return { ...savedExportsCache.exports, ...fromDeps };
    } catch {
      return fromDeps;
    }
  }

  const RENDERS_KEPT = deps.rendersKept ?? 100;

  let renderStateLoaded, nextRenderId = 1;

  let renderStateWrite = Promise.resolve();

  function allocateRenderId() {
    while (renders.has(`R${nextRenderId}`) || reservedRenderIds.has(`R${nextRenderId}`)) nextRenderId += 1;
    const id = `R${nextRenderId}`;
    nextRenderId += 1;
    reservedRenderIds.add(id);
    return id;
  }

  function serializeRenderStart(projectId, run) {
    const key = String(projectId);
    const result = (renderStartLines.get(key) ?? Promise.resolve()).then(run);
    const ended = result.catch(() => {});
    renderStartLines.set(key, ended);
    ended.then(() => { if (renderStartLines.get(key) === ended) renderStartLines.delete(key); });
    return result;
  }

  // Draft renders in kino's own folder have a size limit, checked at most once a minute after a
  // render finishes (render-prune.mjs).
  const DRAFT_LIMIT = deps.renderDraftLimit ?? DRAFT_LIMIT_BYTES;

  let lastPrune = 0;

  // ---- render -----------------------------------------------------------------------------
  // The export batch behind a job, or null once it finished and was removed (get throws then).
  function batchOf(job) {
    try { return exportBatches.get(job.batchId); } catch { return null; }
  }

  function renderSummary(job) {
    const batch = batchOf(job);
    const snapshot = batch ? exportBatches.snapshot(batch) : null;
    const items = snapshot?.jobs ?? [];
    const item = items.find(entry => entry.status === "failed") ?? items.find(entry => entry.status !== "completed") ?? items[0];
    return { snapshot, item, items, terminal: items.length > 0 && items.every(entry => ["completed", "failed", "canceled"].includes(entry.status)) };
  }

  function isRenderActive(job) {
    if (!job || job.canceled || ["done", "failed", "canceled"].includes(job.status)) return false;
    const { items, terminal } = renderSummary(job);
    return items.length > 0 && !terminal;
  }

  function activeRendersFor(projectId, excludeJobId = null) {
    return [...renders.values()].filter((entry) => entry.projectId === projectId && entry.id !== excludeJobId && isRenderActive(entry));
  }

  function formatActiveRender(job) {
    const data = renderData(job);
    const pct = data.progress != null ? `, ${Math.round(data.progress * 100)}%` : "";
    const queued = data.queuePosition ? `, queue ${data.queuePosition}` : "";
    return `${job.id} (${job.quality} rev ${job.rev} ${job.format}${pct}${queued})`;
  }

  async function cancelRenderJob(job) {
    // Cancel and finishRender never overlap: cancel removes the batch folder that finishRender
    // copies the files out of. A save that already started ends first.
    while (job.finishing) await job.finishing.catch(() => {});
    if (["done", "failed", "canceled"].includes(job.status) || renderSummary(job).terminal) {
      await finishRender(job);
      return false;
    }
    // Still rendering: cancel wins. job.canceled is set before any await, so finishRender
    // (called when the batch stops, or by wait) never starts copying.
    job.canceled = true;
    const batch = batchOf(job);
    if (batch) {
      await exportBatches.action(batch, { type: "cancel" }).catch(() => {});
      await exportBatches.remove(job.batchId).catch(() => {});
    }
    job.status = "canceled";
    await saveRenderState();
    deps.onRenderChange?.("cancel", job);
    return true;
  }

  async function cancelProjectRenders(projectId) {
    await loadRenderState();
    const active = activeRendersFor(String(projectId));
    let canceled = 0;
    for (const job of active) {
      if (await cancelRenderJob(job).catch(() => false)) canceled += 1;
    }
    return canceled;
  }

  // A restart keeps completed paths and explains interrupted jobs. A new start can
  // reuse completed scene segments; it never pretends an interrupted job succeeded.
  async function loadRenderState() {
    renderStateLoaded ??= (async () => {
      try {
        const saved = JSON.parse(await readFile(path.join(agentDirectory, "render-jobs.json"), "utf8"));
        for (const entry of Array.isArray(saved.jobs) ? saved.jobs.slice(-RENDERS_KEPT) : []) {
          if (!/^R\d+$/.test(entry.id) || typeof entry.projectId !== "string") continue;
          const job = { ...entry, batchId: null };
          if (!["done", "failed", "canceled"].includes(job.status)) {
            job.status = "failed"; job.error = "The app stopped during this render. Start it again to reuse completed scene segments.";
          }
          renders.set(job.id, job); nextRenderId = Math.max(nextRenderId, Number(job.id.slice(1)) + 1);
        }
      } catch (error) { if (error.code !== "ENOENT") renders.clear(); }
    })();
    return renderStateLoaded;
  }

  // Only the newest RENDERS_KEPT jobs are kept, as a restart keeps them (loadRenderState): the
  // dashboard's render queue reads every kept job each second, and each holds its caption events.
  // A job still running is never dropped.
  function forgetOldRenders() {
    for (const [id, job] of renders) {
      if (renders.size <= RENDERS_KEPT) break;
      if (["done", "failed", "canceled"].includes(job.status) && !job.finishing) renders.delete(id);
    }
  }

  function saveRenderState() {
    const jobs = [...renders.values()].slice(-RENDERS_KEPT).map(({ finishing, startKey, ...job }) => job);
    const serialized = JSON.stringify({ jobs });
    renderStateWrite = renderStateWrite.catch(() => {}).then(async () => {
      await mkdir(agentDirectory, { recursive: true, mode: 0o700 });
      const temporary = path.join(agentDirectory, `render-jobs-${randomUUID()}.tmp`);
      await writeFile(temporary, serialized, { mode: 0o600 });
      await rename(temporary, path.join(agentDirectory, "render-jobs.json"));
    });
    return renderStateWrite;
  }

  // After a render saved into kino's own folder: the oldest drafts go when the drafts pass the
  // limit, at most once a minute. The job remembers what went, for its receipt. Never on launch.
  async function pruneOldDrafts(job) {
    if (job.out || now() - lastPrune < 60_000) return;
    lastPrune = now();
    const known = new Map();
    const busy = new Set();
    for (const other of renders.values()) {
      if (!["done", "failed", "canceled"].includes(other.status)) busy.add(other.id);
      for (const file of other.files ?? []) known.set(renderStem(file.path), other.quality);
    }
    try {
      const pruned = await pruneDraftRenders({ root: path.join(agentDirectory, "renders"), limit: DRAFT_LIMIT, known, busy });
      if (pruned.count) job.pruned = pruned;
    } catch { /* a folder that cannot be listed is tried again after the next render */ }
  }

  function compactValidation(validation) {
    if (!validation) return undefined;
    return { ok: validation.ok, method: validation.method, facts: validation.facts,
      checks: Object.fromEntries(Object.entries(validation.checks).map(([name, check]) => [name, check.status])) };
  }

  // Saves the rendered revision's layout moments to the house memory (seen_before reads them in
  // other projects). A failure is only a warning: the render itself is done.
  async function rememberRender(job) {
    if (!deps.house) return;
    try {
      const record = await store.getProject(job.projectId);
      const document = !record ? null : job.rev === record.revision ? record.document : await store.getProjectRevision(job.projectId, job.rev);
      if (!document) return;
      const fonts = await ctx.fontsFor(document);
      await deps.house.record({ projectId: job.projectId, name: document.name, rev: job.rev, moments: houseMoments(document, { fonts }), structure: houseStructure(document, videoScene(document), { fonts }), type: houseType(document, videoScene(document), { fonts }) });
    } catch (error) { job.warnings = [...(job.warnings ?? []), `house memory not saved: ${error.message}`]; }
  }

  async function finishRender(job) {
    if (job.finishing) return job.finishing;
    // A job that cancel took over saves nothing: cancel removes its batch folder (render cancel).
    if (job.canceled) return;
    const { items, terminal } = renderSummary(job);
    if (["done", "failed", "canceled"].includes(job.status) || !terminal) return;
    job.finishing = (async () => {
      try {
        const batch = batchOf(job);
        const directory = job.out ?? path.join(agentDirectory, "renders", encodeURIComponent(job.projectId));
        await mkdir(directory, { recursive: true, mode: 0o700 });
        const files = [];
        for (const item of items.filter(entry => entry.status === "completed")) {
          const file = exportBatches.file(batch, item.id);
          const suffix = items.length > 1 ? `-${files.length + 1}` : "";
          const target = path.join(directory, `${job.projectId}-r${job.rev}-${job.quality}-${job.id}${suffix}.${file.extension}`);
          const temporary = `${target}.${randomUUID()}.tmp`;
          await copyFile(file.path, temporary); await rename(temporary, target);
          files.push({ scene: item.sceneId, path: target, size: item.size, width: item.width, height: item.height,
            fps: item.fps ?? job.fps, cached: Boolean(item.cached), renderedFrames: item.cached ? 0 : file.renderedFrames,
            // An MP4 drawn in segments: how many of its 2 s segments were reused (export-segments.mjs).
            ...(!item.cached && file.segments ? { segments: file.segments } : {}),
            validation: compactValidation(item.validation ?? file.validation),
            ...(file.outputAudit ? { outputAudit: compactValidation(file.outputAudit) } : {}),
            ...(file.graphics ? { graphics: file.graphics } : {}), ...(file.videoEncoder ? { videoEncoder: file.videoEncoder } : {}),
            ...(file.loudness ? { loudness: file.loudness } : {}),
            ...(file.motion ? { motion: { stills: file.motion.stills, jumps: file.motion.jumps } } : {}), warnings: item.warnings ?? [] });
          const saved = files.at(-1);
          // Brightness and hue at each cut of the rendered file, beside the saved references' (cutLines).
          if (file.motion?.luma?.length && file.motion.cuts?.length) {
            try { const facts = await renderedCutFacts(job, item, saved.fps, file.motion); if (facts) saved.cutFacts = facts; }
            catch { /* a file without these facts renders and answers as before */ }
          }
          // Captions in the video also go into .srt and .vtt files beside it (caption-export.mjs).
          const captions = job.captions?.[item.sceneId];
          if (captions?.length) {
            try { saved.captionFiles = await writeCaptionFiles(target, captions); }
            catch (error) { saved.warnings = [...saved.warnings, `caption files not written: ${error.message}`]; }
          }
          // A final video's credits: a ready-to-paste description block beside it (publish.mjs creditsText).
          if (job.publish?.credits) {
            try {
              const creditsFile = `${target.replace(/\.[a-z0-9]+$/i, "")}.credits.txt`;
              await writeFile(creditsFile, job.publish.credits, { mode: 0o600 });
              saved.creditsFile = creditsFile;
            } catch (error) { saved.warnings = [...saved.warnings, `credits file not written: ${error.message}`]; }
          }
          // The same credits as data, per file: project import of this file reads them (publish.mjs).
          const creditsJson = job.publish?.creditsJson?.[item.sceneId];
          if (creditsJson) {
            try {
              const file = `${target.replace(/\.[a-z0-9]+$/i, "")}.credits.json`;
              await writeFile(file, JSON.stringify({ ...creditsJson, size: item.size }), { mode: 0o600 });
              saved.creditsJson = { path: file, count: creditsJson.credits.length };
            } catch (error) { saved.warnings = [...saved.warnings, `credits.json not written: ${error.message}`]; }
          } else await rm(`${target.replace(/\.[a-z0-9]+$/i, "")}.credits.json`, { force: true }).catch(() => {}); // a render with no credits leaves none from an older file of the same name
          // After a final render with sound: are the picture and the sound in step (ITU-R BT.1359)?
          if (job.quality === "final" && ["mp4", "webm", "mov"].includes(job.format)) {
            try { const finding = await avOffsetFinding(target); if (finding) saved.avOffset = finding; }
            catch (error) { saved.avOffset = { severity: "warn", rule: "av_offset", message: `The sound sync could not be measured: ${error.message}` }; }
          }
        }
        if (job.publish) delete job.publish.creditsJson; // written beside each file; not kept in the saved job list
        job.files = files; job.path = files.length === 1 ? files[0].path : undefined;
        job.size = files.reduce((sum, file) => sum + file.size, 0);
        job.warnings = [...files.flatMap(file => file.warnings), ...(job.captionWarnings ?? [])];
        job.cachedScenes = files.filter(file => file.cached).map(file => file.scene);
        job.redrawnScenes = files.filter(file => !file.cached).map(file => file.scene);
        job.status = items.some(item => item.status === "failed") ? "failed" : items.some(item => item.status === "canceled") ? "canceled" : "done";
        job.error = items.filter(item => item.error).map(item => item.error).join("; ");
        // What the next estimate learns from: how long this took and how much video it drew.
        job.finishedAt = now(); job.drawnSeconds = Math.round(drawnSeconds(files) * 100) / 100;
        await pruneOldDrafts(job);
        await saveRenderState();
        if (job.status === "done") await rememberRender(job);
      } catch (error) {
        job.status = "failed";
        job.error = `Could not save the rendered files: ${error?.message ?? String(error)}`;
        job.finishedAt ??= now();
        await saveRenderState().catch(() => {});
      } finally {
        if (job.batchId) await exportBatches.remove(job.batchId).catch(() => {});
        deps.onRenderChange?.("finish", job);
      }
    })();
    try { await job.finishing; } finally { delete job.finishing; }
  }

  function renderData(job) {
    const { item, items } = renderSummary(job);
    const ended = ["done", "failed", "canceled"].includes(job.status);
    const rawStatus = ended ? job.status : item?.status ?? "gone";
    const saving = !ended && rawStatus === "completed";
    const status = saving ? "saving" : rawStatus;
    const stage = ended ? undefined : saving ? "saving" : item?.stage;
    const queuePosition = ended || saving ? undefined : item?.queuePosition;
    return { job: job.id, status,
      stage, queuePosition, progress: saving ? 1 : item?.progress,
      // Measured on this render: its frames drawn per second so far (render-estimate.mjs secondsLeft).
      ...(item?.secondsLeft != null && !ended && !saving ? { secondsLeft: item.secondsLeft } : {}),
      ...(job.range ? { range: job.range } : {}),
      ...(job.path ? { path: job.path, size: job.size } : {}), ...(job.files ? { files: job.files, cachedScenes: job.cachedScenes, redrawnScenes: job.redrawnScenes } : {}),
      ...(job.files?.length === 1 && job.files[0].captionFiles ? { captionFiles: job.files[0].captionFiles } : {}),
      ...(job.files?.length === 1 && job.files[0].avOffset ? { avOffset: job.files[0].avOffset } : {}),
      ...(items.length ? { scenes: items.map(entry => ({ scene: entry.sceneId, status: entry.status, cached: entry.cached, stage: entry.stage })) } : {}),
      ...(job.error || item?.error ? { error: job.error || item.error } : {}) };
  }

  // Every render job, for the dashboard's render queue.
  async function renderJobs() {
    const list = [];
    for (const job of renders.values()) {
      // finishRender saves each job's files once, however many callers ask together.
      await finishRender(job).catch(() => {});
      const data = renderData(job);
      list.push({ id: job.id, projectId: job.projectId, quality: job.quality, format: job.format, rev: job.rev, width: job.width, height: job.height,
        fps: job.fps, duration: job.duration, startedAt: new Date(job.startedAt).toISOString(), finishedAt: job.finishedAt ? new Date(job.finishedAt).toISOString() : null,
        by: job.by ?? "agent", client: job.client ?? null,
        status: data.status, stage: data.stage ?? null, queuePosition: data.queuePosition ?? null,
        progress: data.status === "done" || data.status === "saving" ? 1 : data.progress ?? null, secondsLeft: data.secondsLeft ?? null,
        path: job.path ?? job.files?.[0]?.path ?? null, size: job.size ?? null, files: (job.files ?? []).map(file => ({ scene: file.scene, path: file.path, size: file.size })),
        error: data.error ?? null, avOffset: job.files?.find(file => file.avOffset)?.avOffset ?? null });
    }
    return list;
  }

  // "passed", or which checks warned, such as audioPeak when the sound clips.
  function fileChecksText(validation) {
    if (!validation?.ok) return "unavailable";
    const warned = Object.entries(validation.checks ?? {}).filter(([, status]) => status === "warn").map(([name]) => name);
    return warned.length ? `passed with warnings (${warned.join(", ")})` : "passed";
  }

  // What drew a file and what encoded it (export.mjs result graphics and videoEncoder), such as
  // "drawn on Apple M3 Pro (Metal) (graphics card), 1 frame at once; encoded with h264_videotoolbox,
  // standard quality", or "encoded with libx264 (NVENC cannot encode frames this small: 128x72), standard
  // quality" when hardware could not encode it. A scene without effects that need Chromium is drawn by Resvg, on the processor.
  function drawnText(file) {
    const parts = [];
    const graphics = file.graphics;
    if (!graphics) parts.push("drawn on the processor by Resvg (no effect here needs the graphics card)");
    else {
      const where = !graphics.renderer ? "a renderer that did not say which" : rendererIsProcessor(graphics.renderer) ? `the ${graphics.renderer}`
        : `${graphics.renderer} (${graphics.card === false ? "processor" : "graphics card"})`;
      parts.push(`drawn on ${where}, ${plural(graphics.workers ?? 1, "frame")} at once`);
    }
    if (file.videoEncoder) parts.push(`encoded with ${file.videoEncoder.ffmpegEncoder}${file.videoEncoder.reason ? ` (${file.videoEncoder.reason})` : ""}, ${file.videoEncoder.quality} quality`);
    return parts.join("; ");
  }

  // The picture at each cut of a rendered file (engine/cutFacts.js cutFacts), from the brightness and
  // hue of every frame its motion facts kept, with a short summary of the project's measured
  // references (numbers.picture) to print beside it. The list of cuts is kept to CUTS_KEPT.
  // Frame times are the export's own (exportFrameTime), the clock the cut times were put on.
  const CUTS_KEPT = 40;

  async function renderedCutFacts(job, item, fps, motion) {
    const rate = parseFps(fps);
    if (!rate) return null;
    const levels = motion.luma.map((y, index) => ({ t: exportFrameTime(index, rate), y, hue: motion.hue?.[index] ?? null }));
    const turn = job.turn && job.turn.scene === item.sceneId ? job.turn.at : null;
    const facts = cutFacts({ cuts: motion.cuts, levels, turn, seconds: levels.length / rate });
    const refs = [];
    let older = 0;
    for (const id of deps.inspire?.reference ? await ctx.savedIds(job.projectId) : []) {
      const numbers = (await deps.inspire.reference(id, { full: true }).catch(() => null))?.numbers;
      const picture = numbers?.picture;
      if (picture && Number.isFinite(picture.jumpMedian)) refs.push({ jumpMedian: picture.jumpMedian, big10: picture.big10 });
      // Measured before cut facts were kept: counted, so the line says how many are not in the range.
      else if (Array.isArray(numbers?.cuts) && numbers.cuts.length) older += 1;
    }
    return { ...facts, jumps: facts.jumps.slice(0, CUTS_KEPT), cutCount: facts.jumps.length, refs, older };
  }

  // The stills and brightness jumps measured on the rendered file (render-output-audit.mjs motionFacts).
  function motionText(motion, scene) {
    const stills = motion.stills.map((still) => `${sec(still.from)}-${sec(still.to)} s`);
    const jumps = motion.jumps.map((jump) => `${sec(jump.at)}-${sec(jump.until)} s (${jump.from} to ${jump.to})`);
    return `in the file${scene ? ` ${scene}` : ""}: ${[stills.length ? `still picture ${stills.join(", ")}` : "", jumps.length ? `brightness jumps off a cut ${jumps.join(", ")}` : ""].filter(Boolean).join("; ")}`;
  }

  function renderText(job) {
    const data = renderData(job);
    const parts = [`${job.id} ${job.quality} ${data.status} rev ${job.rev} ${job.width}×${job.height} ${fpsLabel(job.fps)}fps ${sec(job.duration)}s`];
    if (data.queuePosition) parts.push(`queue position ${data.queuePosition}`);
    if (data.progress != null) parts.push(`${Math.round(data.progress * 100)}%`);
    if (data.secondsLeft != null) parts.push(`${estimateWords(data.secondsLeft)} left`);
    for (const file of job.files ?? []) parts.push(`${file.cached ? "reused" : "rendered"} ${file.scene}: ${file.path} (${Math.round(file.size / 1024)} KB${Number.isInteger(file.renderedFrames) ? `, ${file.renderedFrames} new frames` : ""}${file.segments ? `, ${file.segments.reused} of ${file.segments.total} segments reused` : ""}), file checks ${fileChecksText(file.validation)}${file.outputAudit ? `, decoded output audit ${file.outputAudit.ok ? "passed" : "failed"}` : ""}`);
    for (const file of job.files ?? []) if (file.validation?.facts?.audioLevels)
      parts.push(`sound${job.files.length > 1 ? ` ${file.scene}` : ""}: ${describeLevels(file.validation.facts.audioLevels, file.loudness)}`);
    for (const file of job.files ?? []) parts.push(`${job.files.length > 1 ? `${file.scene}: ` : ""}${drawnText(file)}`);
    for (const file of job.files ?? []) if (file.captionFiles) parts.push(`captions ${file.captionFiles.join(", ")}`);
    if (job.publish?.line && data.status === "done") parts.push(`${job.publish.line}${job.files?.some((file) => file.creditsFile) ? ` Credits file: ${job.files.filter((file) => file.creditsFile).map((file) => file.creditsFile).join(", ")}.` : ""}`);
    for (const file of job.files ?? []) if (file.creditsJson) parts.push(`${job.files.length > 1 ? `${file.scene}: ` : ""}credits: ${file.creditsJson.count} in ${file.creditsJson.path}; project import of this file attaches them to the new project (media credits lists them).`);
    for (const file of job.files ?? []) if (file.motion?.stills.length || file.motion?.jumps.length) parts.push(motionText(file.motion, job.files.length > 1 ? file.scene : null));
    for (const file of job.files ?? []) if (file.cutFacts) parts.push(...cutLines(file.cutFacts, file.cutFacts.refs, { older: file.cutFacts.older, label: `${job.quality} ${job.id}${job.files.length > 1 ? ` ${file.scene}` : ""}` }));
    for (const file of job.files ?? []) if (file.avOffset) parts.push(`${file.avOffset.severity === "error" ? "E" : file.avOffset.severity === "warn" ? "W" : "ok"} av_offset${job.files.length > 1 ? ` ${file.scene}` : ""}: ${file.avOffset.message}`);
    if (job.pruned) parts.push(`pruned ${plural(job.pruned.count, "old draft")} (${job.pruned.bytes >= 1e9 ? `${(job.pruned.bytes / 1e9).toFixed(1)} GB` : job.pruned.bytes >= 1e6 ? `${Math.round(job.pruned.bytes / 1e6)} MB` : `${Math.max(1, Math.round(job.pruned.bytes / 1e3))} KB`})`);
    if (data.error) parts.push(`error: ${data.error}`);
    if (job.warnings?.length) parts.push(`warnings: ${job.warnings.map(entry => typeof entry === "string" ? entry : entry.message).join("; ")}`);
    return parts.join(" · ");
  }

  async function render(input) {
    await loadRenderState();
    const action = input.action ?? "start";
    if (action === "queue") {
      const record = await ctx.projectFor(input);
      const projectJobs = [...renders.values()].filter(job => job.projectId === record.document.id);
      const activeJobs = projectJobs.filter(isRenderActive);
      const recentFinished = projectJobs.filter(job => !isRenderActive(job)).slice(-Math.max(0, 20 - activeJobs.length));
      const shownIds = new Set([...activeJobs, ...recentFinished].map(job => job.id));
      const jobs = projectJobs.filter(job => shownIds.has(job.id));
      for (const job of jobs) await finishRender(job);
      const stillActive = jobs.filter(isRenderActive);
      const lines = jobs.map(job => {
        const data = renderData(job);
        const pct = isRenderActive(job) && data.progress != null ? ` ${Math.round(data.progress * 100)}%` : "";
        return `${job.id} ${job.quality} rev ${job.rev} ${job.format} ${data.status}${pct}${data.queuePosition ? ` · queue ${data.queuePosition}` : ""}${job.files ? ` · ${job.files.length} file(s), ${job.cachedScenes?.length ?? 0} reused` : ""}${data.error ? ` · ${data.error.slice(0, 180)}` : ""}`;
      });
      const header = stillActive.length ? `Active renders (${stillActive.length}): ${stillActive.map(formatActiveRender).join(", ")}\n` : "";
      return ctx.done(record.document.id, { text: lines.length ? `${header}${lines.join("\n")}` : "No render jobs yet.",
        data: { activeCount: stillActive.length, jobs: jobs.map(job => { const data = renderData(job); return { job: data.job, rev: job.rev, quality: job.quality, format: job.format, status: data.status, stage: data.stage, queuePosition: data.queuePosition, progress: data.progress }; }) } });
    }
    if (action === "start") {
      const initialRecord = await ctx.projectFor(input);
      const projectId = initialRecord.document.id;
      const started = await serializeRenderStart(projectId, async () => {
        const record = await ctx.projectFor({ project: projectId });
        const codes = await ctx.syncCodes(projectId, record.document);
        const scenes = input.scene === "all" ? record.document.scenes.filter(scene => !scene.isComponent) : [ctx.sceneFor(record.document, codes, input.scene)];
        if (!scenes.length || scenes.length > 20) throw new AgentError("bad_input", "Render between 1 and 20 scenes at a time.");
        const scene = scenes[0];
        const quality = input.quality ?? "draft";
        if (!["draft", "final"].includes(quality)) throw new AgentError("bad_input", "quality is draft or final.");
        if (input.options != null && (typeof input.options !== "object" || Array.isArray(input.options)))
          throw new AgentError("bad_input", "options must be an export-settings object.");
        checkOutFolder(input.out);
        // Your export defaults from the dashboard settings fill in what the agent leaves out.
        const defaults = deps.renderDefaults?.() ?? {};
        let fast;
        try { fast = fastPreviewOptions(input, defaults); }
        catch (error) { throw new AgentError("bad_input", error.message); }
        const format = input.options?.profile ? exportProfile(input.options.profile).format : input.format ?? input.options?.format ?? defaults.format ?? "mp4";
        if (!["mp4", "webm", "mov", "gif", "png", "jpeg", "apng", "png-sequence", "lottie"].includes(format)) throw new AgentError("bad_input", "Use mp4, webm, mov, gif, png, jpeg, apng, png-sequence or lottie.");
        // Ordinary drafts retain motion fidelity. An explicit fast review trades that for a
        // 15fps cap; source timing stays unchanged. fps may be fractional (frameRate.js).
        // The project's own rate comes before the person's export default: a 20 fps edit drafts at
        // 20, not 30 (recreate GAPS item 3); render's own fps still wins.
        const asked = readFps(input.fps ?? input.options?.fps ?? (input.preview === "fast" ? 15 : record.document.fps ?? defaults.fps ?? 30), (message) => new AgentError("bad_input", message));
        const fps = quality === "draft" ? Math.min(input.preview === "fast" ? 15 : 30, asked) : asked;
        // width, height or size given beside quality (`kino render quality=draft width=1920`) is read
        // as options gives it: a draft renders at that size (export-batches.mjs askedDraftScale).
        // loudness beside quality is options.loudness too (it was ignored, so the render used "auto").
        const sized = Object.fromEntries(["width", "height", "size", "loudness"].filter((key) => input[key] !== undefined && input.options?.[key] === undefined).map((key) => [key, input[key]]));
        const options = { ...input.options, ...sized, format, renderQuality: quality, fps, ...(format === "png-sequence" ? { sequenceArchive: true } : {}),
          ...(quality === "draft" && defaults.draftWidth && input.options?.draftWidth === undefined ? { draftWidth: defaults.draftWidth } : {}),
          ...(quality === "draft" ? { draftFps: fps } : {}),
          ...(input.motionBlur !== undefined ? { motionBlur: input.motionBlur } : {}), ...(input.dither !== undefined ? { dither: input.dither } : {}),
          ...fast, ...(input.preview === "fast" ? { shutterAngle: 0 } : {}),
          ...(input.from !== undefined ? { from: input.from } : {}), ...(input.to !== undefined ? { to: input.to } : {}) };
        let range;
        try {
          range = renderRange(scene, options);
          if (range && scenes.length !== 1) throw new Error("Choose one scene for a render range.");
        } catch (error) { throw new AgentError("bad_input", error.message); }
        const outFolder = input.out ?? (defaults.folder || null);
        const directory = outFolder ? path.resolve(String(outFolder)) : path.join(agentDirectory, "renders", encodeURIComponent(projectId));
        const startKey = JSON.stringify([projectId, record.revision, quality, format, scenes.map((entry) => entry.id), range ?? null, fps, directory]);
        const activeMatch = activeRendersFor(projectId).find((entry) => entry.startKey === startKey);
        if (activeMatch) return { existing: activeMatch };
        const fonts = await ctx.fontsFor(record.document);
        // Loudness "auto" (the default) follows the saved references' measured LUFS (export.mjs planMasterLimiter).
        delete options.referenceLoudness;
        if ((options.loudness ?? "auto") === "auto") {
          const references = await ctx.referenceLoudness(projectId);
          if (references.length) options.referenceLoudness = references;
        }
        // A draft waits for the storyboard too (never asked), for the agent's calls only.
        if (quality === "draft") await ctx.refuseDraftBeforeBoard(record);
        // The final render's gates, in the order they refuse. A refusal keeps its code and next call
        // and names every gate still open, in finalGates' order, so the agent plans them at once.
        let versusText = "";
        // What a final render no longer waits on, said on its receipt: taste warnings, the review,
        // viewer and critic passes still open, and critic lines about something deleted since.
        const openNotes = [];
        const fold = async (step) => {
          try { await step(); } catch (error) {
            if (!(error instanceof AgentError) || !ctx.FOLDED_GATES.includes(error.code)) throw error;
            openNotes.push(`${error.code.replace(/_(needed|open)$/, "")}: ${String(error.message).split(/(?<=\.)\s/)[0].replace(/\.$/, "").slice(0, 200)}`);
          }
        };
        if (quality === "final") try {
          // The direction lock comes before the stops: they are judged against the locked story.
          await ctx.refuseWithoutLock(record, { format });
          await ctx.refuseFinalWhileStopsOpen(record);
          // The final-render gate: no final render while an error is open (not fixed, not waived with
          // a reason), nor in a real edit a warning. Advice (info) does not hold it. A still (one PNG
          // frame) is held as a sketch is: the video's motion warnings are not in it.
          const real = !isStillFormat(format) && await ctx.isRealEdit(record.document);
          for (const scene of scenes) {
            const { findings } = await ctx.findingsFor(record.document, { fonts, codes, sceneId: scene.id, pixels: true, outputFps: fps });
            const blocking = findings.filter((finding) => blocksFinal(finding, real));
            if (blocking.length)
              throw new AgentError("check_failed", `${plural(blocking.length, "open finding")} in ${refName(scene.id, codes)} block a final render (fix each):\n${openFindingLines(blocking).map((line) => `  ${line}`).join("\n")}`, {
                next: 'check {fix:"auto"} applies the safe fixes; fix the rest with edit. A draft render is allowed now.',
              });
            const taste = tasteNotes(findings);
            if (taste) openNotes.push(`taste: ${taste}`);
          }
          // The review, viewer and critic passes fold into the final render (run 8: they held it with
          // the clock running out; run 8 trace, critic notes): what they still ask is on the receipt.
          await fold(() => ctx.refuseUnreviewed(record, scenes, { fonts, codes, format, options }));
          await fold(() => ctx.refuseWithoutViewer(record, scenes, { codes, format, options }));
          await fold(() => ctx.refuseOpenCritique(record, scenes, { codes, format, options }));
          openNotes.push(...(await ctx.staleCriticNotes(record, scenes)));
          // The needs gate: every need answered and done (notes needs).
          await ctx.refuseWithoutNeeds(record, scenes, { format, options });
          // The reference gate, last: your frames beside the saved references. When this revision
          // was not seen beside them, kino runs look versus here and the answer carries its lines.
          versusText = (await ctx.refuseWithoutReference(record, scenes, { format, options })) ?? "";
        } catch (error) {
          throw await ctx.withOpenGates(error, record, scenes, options);
        }
        // Your approval (D3): a final render above the frame limit, or one that overwrites a file.
        const id = allocateRenderId();
        try {
          const extension = { "png-sequence": "zip", lottie: "json", jpeg: "jpg" }[format] ?? format;
          // The same names finishRender gives the files.
          const targets = scenes.map((entry, index) => path.join(directory, `${projectId}-r${record.revision}-${quality}-${id}${scenes.length > 1 ? `-${index + 1}` : ""}.${extension}`));
          // The frames the exporter will draw, with options.duration and playback direction.
          const frames = quality === "final" ? scenes.reduce((sum, entry) => sum + plannedFrameCount(entry, options), 0) : 0;
          const frameLimit = deps.approvals?.limits?.().finalRenderFrames ?? Infinity;
          const existing = [];
          for (const target of targets) if (await access(target).then(() => true, () => false)) existing.push(target);
          const waiting = await ctx.approvalFor([
            quality === "final" && frames > frameLimit ? { kind: "final-render", summary: `a final ${format} of ${scenes.length > 1 ? plural(scenes.length, "scene") : refName(scene.id, codes)} at rev ${record.revision} (${frames} frames, over ${frameLimit})`,
              // What the dashboard's action strip says about the render it asks for ("02:50 1080p60 mp4").
              spec: { seconds: Math.round((frames / fps) * 100) / 100, frames, fps, format, width: scenes[0].width, height: scenes[0].height, scenes: scenes.length } } : null,
            existing.length ? { kind: "overwrite-export", summary: `overwriting ${existing.join(", ")} with rev ${record.revision}` } : null,
          ], projectId, "render", input, record.revision);
          if (waiting) return { waiting };
          // Starting a newer revision's render cancels superseded older-revision renders on this project
          // so stale drafts never keep burning CPU/GPU beside the new export.
          const canceledSuperseded = [];
          for (const older of activeRendersFor(projectId)) {
            if (older.rev < record.revision && (older.quality === "draft" || older.quality === quality)) {
              if (await cancelRenderJob(older)) canceledSuperseded.push({ job: older.id, rev: older.rev, quality: older.quality });
            }
          }
          const remainingActive = activeRendersFor(projectId);
          // A final render's publish line and credits text, read from the files' stored credits (publish.mjs).
          const videoFile = ["mp4", "webm", "mov"].includes(format);
          const sources = await ctx.renderSources(record.document, scenes, range);
          const publish = quality === "final" ? await ctx.finalSources(record.document, sources.all, videoFile ? `${path.basename(targets[0]).replace(/\.[a-z0-9]+$/i, "")}.credits.txt` : "") : null;
          // Every render of one picture or video file (a draft too) lists the credits of what it plays in a .credits.json beside it
          // (publish.mjs renderCreditsFile): importing the file into another project brings them along.
          const creditsJson = {};
          if (["mp4", "webm", "mov", "gif", "apng", "png", "jpeg"].includes(format)) for (const entry of scenes) if (sources.byScene[entry.id].sources.length)
            creditsJson[entry.id] = renderCreditsFile(sources.byScene[entry.id], { project: projectId, rev: record.revision, render: id });
          // Captions in each scene also go into .srt and .vtt files beside its video (caption-export.mjs),
          // cut at options.duration. Only videos get them: a still, GIF, APNG or Lottie file has no
          // caption track, and a reversed or boomerang GIF does not follow the scene's clock.
          const writesCaptions = ["mp4", "webm", "mov"].includes(format) && (options.playbackDirection ?? "normal") === "normal";
          let captions = null;
          const captionWarnings = [];
          if (writesCaptions) for (const entry of scenes) {
            try {
              const events = rangeCaptions(captionEvents(record.document, entry.id, { fonts, fps, duration: range?.to ?? options.duration }), range);
              if (events.length) (captions ??= {})[entry.id] = events;
            } catch (error) { captionWarnings.push(`caption files not made for ${refName(entry.id, codes)}: ${error.message}`); }
          }
          // The song's turn (board pace facts), for the cut facts' brightness ranges before and after it.
          // Read before exportBatches.create so zero awaits sit between batch creation and renders.set.
          let turn = null;
          if (["mp4", "webm", "mov"].includes(format) && !range) {
            const foundTurn = (await ctx.boardPaceFor(record.document).catch(() => null))?.turn;
            if (foundTurn) turn = { at: foundTurn.at, scene: mainScene(record.document)?.id };
          }
          const batch = await exportBatches.create({ document: record.document, sceneIds: scenes.map(scene => scene.id), options, fonts, grantId: null });
          let job;
          try {
            const snapshot = exportBatches.snapshot(batch).jobs[0];
            job = { id, batchId: batch.id, projectId, rev: record.revision, quality, format, startedAt: now(), status: "queued",
              width: snapshot.width, height: snapshot.height, fps: snapshot.fps ?? fps, duration: snapshot.duration, ...(range ? { range } : {}), out: outFolder ? directory : null,
              by: caller.getStore()?.by === "you" ? "you" : "agent", client: caller.getStore()?.client ?? null,
              ...(publish || Object.keys(creditsJson).length ? { publish: { ...(publish ? { line: publish.line } : {}), ...(publish && videoFile ? { credits: publish.credits } : {}), ...(Object.keys(creditsJson).length ? { creditsJson } : {}) } } : {}),
              ...(captions ? { captions } : {}),
              ...(captionWarnings.length ? { captionWarnings } : {}),
              ...(turn ? { turn } : {}),
              startKey };
            renders.set(job.id, job);
            reservedRenderIds.delete(job.id);
            forgetOldRenders();
          } catch (error) {
            await exportBatches.action(batch, { type: "cancel" }).catch(() => {});
            await exportBatches.remove(batch.id).catch(() => {});
            throw error;
          }
          deps.onRenderChange?.("start", job);
          await saveRenderState();
          // Save finished files even when the client disconnects before calling wait.
          void Promise.resolve(batch.running).then(() => finishRender(job)).catch(async error => {
            job.status = "failed"; job.error = `Could not save the rendered files: ${error.message}`;
            await saveRenderState().catch(() => {});
          });
          // Learned from this computer's last finished renders of this project, else of renders drawn
          // the same way (render-estimate.mjs); wait then says the time left from this render's own speed.
          const estimate = renderEstimate([...renders.values()], { quality, seconds: scenes.reduce((sum, scene) => sum + scene.duration, 0), fps: job.fps,
            width: job.width, height: job.height, projectId, chromium: scenes.some(sceneNeedsChromium) }).seconds;
          const others = record.document.scenes.filter(entry => !scenes.some(scene => entry.id === scene.id) && !entry.isComponent).length;
          const note = (others ? ` The other ${plural(others, "scene")} ${others === 1 ? "is" : "are"} not in this file; scene:"all" exports each scene as its own file.` : scenes.length > 1 ? " Each scene produces its own file." : "")
            + (canceledSuperseded.length ? ` Canceled superseded ${plural(canceledSuperseded.length, "render")}: ${canceledSuperseded.map((entry) => `${entry.job} (${entry.quality} rev ${entry.rev})`).join(", ")}.` : "")
            + (remainingActive.length ? ` Also active on this project: ${remainingActive.map(formatActiveRender).join(", ")}.` : "")
            + (quality === "final" ? (job.publish?.line ? ` ${job.publish.line}` : "") + await ctx.waivedNote(record.document) : "")
            + (openNotes.length ? `\nOpen notes (not gates; fix what you agree with and render again): ${openNotes.join(" · ")}.` : "")
            + (versusText ? `\nkino ran look versus for rev ${record.revision} (the reference gate):\n${versusText}` : "");
          return { job, quality, format, estimate, range, others, canceledSuperseded, remainingActive, note };
        } finally {
          reservedRenderIds.delete(id);
        }
      });
      if (started.waiting) return started.waiting;
      if (started.existing) {
        const existing = started.existing;
        if (input.wait === true) {
          const waited = await render({ ...input, action: "wait", job: existing.id });
          return { ...waited, data: { ...waited.data, alreadyRunning: true } };
        }
        const data = renderData(existing);
        return ctx.done(projectId, {
          text: `${existing.id} is already running: ${renderText(existing)}. render {action:"wait", job:"${existing.id}"} returns checked files.`,
          data: { job: existing.id, alreadyRunning: true, status: data.status, ...(data.stage ? { stage: data.stage } : {}), ...(data.queuePosition != null ? { queuePosition: data.queuePosition } : {}), ...(existing.range ? { range: existing.range } : {}) },
        });
      }
      const { job, quality, format, estimate, range, others, canceledSuperseded, remainingActive, note } = started;
      // wait:true: one call starts the render and answers like wait (up to 55 s); a render that is
      // still running then says so, and render {action:"wait", job} picks it up.
      if (input.wait === true) {
        const waited = await render({ ...input, action: "wait", job: job.id });
        const running = !["done", "failed", "canceled"].includes(job.status) && !renderSummary(job).terminal;
        const extra = [running ? `Still running: render {action:"wait", job:"${job.id}"} returns the files.` : "", note.trim()].filter(Boolean);
        return extra.length ? { ...waited, text: `${waited.text}\n${extra.join(" ")}` } : waited;
      }
      return ctx.done(projectId, { text: `${job.id} queued: ${quality} ${format} ${job.width}×${job.height}, ${estimateWords(estimate)}. render {action:"wait", job:"${job.id}"} returns checked files.${note}`,
        data: { job: job.id, eta_s: estimate, ...(range ? { range } : {}), ...(others ? { otherScenes: others } : {}), ...(canceledSuperseded.length ? { canceled: canceledSuperseded } : {}), ...(remainingActive.length ? { otherActive: remainingActive.map((entry) => entry.id) } : {}) } });
    }
    // wait blocks up to timeout_s (55 s at most) for the job, or for the person's answer first.
    let waitUntil = null;
    if (action === "wait") {
      const timeout = Number(input.timeout_s ?? 55);
      if (!Number.isFinite(timeout) || timeout < 0) throw new AgentError("bad_input", "timeout_s must be a nonnegative number.");
      waitUntil = now() + Math.min(timeout * 1000, RENDER_WAIT_MS);
    }
    if (/^q\d+$/i.test(String(input.job ?? "")) && deps.approvals?.get) {
      let approval = deps.approvals.get(String(input.job));
      if (!approval) throw new AgentError("not_found", `No approval ${input.job}.`);
      // wait on a request the person has not answered: block until they answer (or it is allowed
      // and its render starts), instead of answering at once. The server log showed agents polling
      // one request hundreds of times; only the person's click moves it.
      const unanswered = (entry) => entry.status === "pending" || (entry.status === "allowed" && !entry.result);
      while (waitUntil !== null && unanswered(approval) && now() < waitUntil) {
        await new Promise((resolve) => setTimeout(resolve, 250));
        approval = deps.approvals.get(approval.id) ?? approval;
      }
      // Cancel withdraws a request that still waits for the person: the dashboard stops asking.
      if (action === "cancel" && approval.status === "pending") {
        const canceled = await deps.approvals.cancel?.(approval.id);
        if (canceled) return ctx.done(approval.projectId, { text: `${approval.id} canceled: the person is no longer asked about ${approval.summary}.`, data: { id: approval.id, status: "canceled" } });
        approval = deps.approvals.get(approval.id);
      }
      if (approval.status !== "allowed" || !approval.result?.job || !renders.has(approval.result.job)) {
        // Nothing renders for it (yet): say why, and leave a share link's URL for wait.
        if (action === "cancel") {
          const why = approval.status === "allowed" && !approval.result ? "was just allowed and its call is still starting; cancel it again in a moment"
            : `is ${approval.status}${approval.result ? ` (${approval.result.text})` : ""}`;
          return ctx.done(approval.projectId, { text: `Nothing to cancel: ${approval.id} ${why}.`, data: { id: approval.id, status: approval.status } });
        }
        const data = { id: approval.id, status: approval.status === "pending" ? "awaiting_approval" : approval.status, summary: approval.summary,
          ...(approval.rev === undefined ? {} : { rev: approval.rev }),
          ...(approval.note ? { note: approval.note } : {}), ...(approval.result ? { result: approval.result.text } : {}) };
        if (approval.status === "pending") {
          const asked = Date.parse(approval.createdAt ?? "");
          const minutes = Number.isFinite(asked) ? Math.max(0, Math.round((now() - asked) / 60_000)) : null;
          data.next = `Only the person can answer it, in the kino app or in the chat${minutes === null ? "" : ` (asked ${minutes} min ago)`}; asking again does not speed it up. Tell them it waits for them, then keep working or end your turn: the answer arrives in your inbox. When they answer in the chat, record their words: notes {action:"answer", id:"${approval.id}", words:"<their words>", read_as:"approve"}. Do not poll; one wait blocks up to 55 s.`;
        }
        // An allowed share link: this answer is the one place its URL appears (it is never saved).
        if ((approval.kinds ?? [approval.kind]).includes("share-link") && approval.result && !approval.result.isError) {
          const link = deps.approvals.takeShareLink?.(approval.id);
          if (link) Object.assign(data, link);
          else data.next = `Its URL is given once, in the first wait answer, and not kept after a restart. If it was lost: project {action:"manage", id:"${approval.projectId}", options:{resource:"shares", action:"list"}}, revoke that link, and ask for a new one.`;
        }
        return ctx.done(approval.projectId, { text: compact(data), data });
      }
      input = { ...input, job: approval.result.job };
    }
    const job = renders.get(String(input.job ?? [...renders.keys()].at(-1) ?? ""));
    if (!job) throw new AgentError("not_found", input.job ? `No render job ${input.job}.` : "No render jobs yet.", { didYouMean: input.job ? closest(String(input.job), [...renders.keys()]) : [] });
    if (action === "cancel") {
      if (!(await cancelRenderJob(job))) {
        return ctx.done(job.projectId, { text: `Nothing to cancel: ${renderText(job)}`, data: renderData(job) });
      }
      return { text: `${job.id} canceled.`, data: { job: job.id, status: "canceled" } };
    }
    if (action === "wait") {
      for (;;) {
        const { item, terminal } = renderSummary(job);
        if (["done", "failed", "canceled"].includes(job.status) || !item || terminal) break;
        if (now() > waitUntil) break;
        await new Promise((resolve) => setTimeout(resolve, 200));
      }
    } else if (action !== "status" && action !== "list") throw new AgentError("bad_input", `Unknown render action "${action}".`, { didYouMean: closest(action, ["start", "status", "wait", "cancel"]) });
    await finishRender(job);
    // A final render that came out gets the step line (minutes and calls per step) and marks the
    // video finished, so its log counts in the ranges (step-log.mjs stepRanges).
    const finalDone = job.quality === "final" && renderData(job).status === "done";
    const steps = finalDone ? stepsLine(await ctx.stepLogNow(job.projectId)) : "";
    const otherActive = activeRendersFor(job.projectId, job.id);
    const otherActiveText = otherActive.length ? ` · also active (${otherActive.length}): ${otherActive.map(formatActiveRender).join(", ")}` : "";
    const replyData = renderData(job);
    if (otherActive.length) {
      replyData.otherActive = otherActive.map((entry) => ({
        job: entry.id, rev: entry.rev, quality: entry.quality, format: entry.format,
        status: renderData(entry).status, progress: renderData(entry).progress ?? null,
      }));
    }
    return ctx.done(job.projectId, { text: `${steps ? `${renderText(job)} · ${steps}` : renderText(job)}${otherActiveText}`, data: replyData },
      finalDone ? { change(draft) { draft.stepLog = finishLog(draft.stepLog, new Date(now()).toISOString()); } } : undefined);
  }

  return { activeRendersFor, cancelProjectRenders, formatActiveRender, loadRenderState, projectCreateDefaults, render, renderData, renderJobs, renders };
}
