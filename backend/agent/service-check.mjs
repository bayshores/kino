// Status, project listing, quality checks, auto-fix simulation, and target inspection.
import { readFile } from "node:fs/promises";
import { needsLine } from "./needs.mjs";
import { reactionLines } from "./reactions.mjs";
import { projectFps, readFps } from "../../engine/frameRate.js";
import { createResolver, ReferenceError } from "./refs.mjs";
import { pointingText } from "./labels.mjs";
import { translateAll } from "./translate.mjs";
import { refName, sec } from "./describe.mjs";
import { projectOutline } from "./outline.mjs";
import { lengthTarget, realEdit, videoFacts } from "./brief.mjs";
import { cardCall, deckStatusLine, loadMoves } from "./deck.mjs";
import { openStops, statusLines, topRules, waitingStop } from "./stops.mjs";
import { controlsLine } from "./controls.mjs";
import { pickedEnding } from "./treatments.mjs";
import { inspectTargets } from "./inspect.mjs";
import { checkDocument, checkReport, checkSummary, explainMissingGlyphs, groupFixLines, liveWaivers, mergeFindings, staleWaiverLine, stopsNote, waivedRefs, waiverNotes } from "./checks.mjs";
import { videoScene } from "./quality.mjs";
import { techniquesLine } from "../../engine/quality/techniques.js";
import { sceneReturnsLine } from "../../engine/quality/returns.js";
import { madeLine } from "../../engine/quality/madeShare.js";
import { SILENT_MIN, silentLine } from "./silent-hits.mjs";
import { namesFamily } from "../../engine/styleSpec.js";
import { blocksFinal } from "../../engine/quality/index.js";
import { soundIsMusic } from "../audio-analysis.mjs";
import { askQueueLine } from "./tries.mjs";
import { cropLine } from "../../engine/quality/rules/footage.js";
import { describeMixFix, describeMixPeaks, restCallFor } from "../audio-levels.mjs";
import { cueListText, isCueTarget } from "./cue-list.mjs";
import { cutTargetFrom, isCutTarget } from "./cut-list.mjs";
import { AgentError, alwaysLine, capCache, compact, FIRST_LINES, plural, SPEECH_BUDGET, SPEECH_BUDGET_MIN, SPEECH_BUDGET_ONE, SPEECH_TARGET, TAKE_SHOWN } from "./service-help.mjs";

export function createServiceCheck(ctx) {
  const { agentState, audioPeaks, beatAnalysis, byYou, caller, deps, fontCatalog, loudnessCurves, now, peopleCache, quality, songShapes, soundBands, store, transcripts, usableSubjects } = ctx;
  // Projects whose check has shown its rules line since kino started.
  const checkRulesShown = new Set();

  // A caller's last plain check per project ({ask, rev, body, at}), so the same check again on
  // the same revision answers in one line (repeatedCheck).
  const lastChecks = new Map();

  // Every check finding: the render checks and the quality rules. `pixels` adds the rules that
  // render frames (contrast, flashing, luma_jump, frozen_picture); edit receipts and status leave them out to stay fast,
  // except on scenes check saw unchanged. `unchecked` is "all" or the names of the scenes whose
  // rendered rules are not in the findings (checkSummary says so).
  // listen:false (the dashboard's own check) renders frames for the pixel rules but reads only
  // saved transcripts, peaks, loudness and people: no whisper and no sound or people decodes.
  // A real edit (realEdit in brief.mjs): every open warning holds its final render, not only the
  // errors (blocksFinal). A long video made of text cards over clips is a real edit too, not a
  // rough pass; a one-card sketch is not.
  async function isRealEdit(document) {
    const state = await agentState.read(document.id).catch(() => null);
    return realEdit(state, videoFacts(document));
  }

  // outputFps defaults to the project's own rate (30 without one), so the edit receipt's check
  // counts, review and check all judge judder on the same grid.
  // lookMoves: [{layerId, from, to}] an unsaved edit's files made with the same picture (isolate_voice), read as saved.
  function movedLooks(looks, moves) {
    if (!moves?.length) return looks;
    const next = { ...looks };
    for (const move of moves) if (next[move.layerId]?.src === move.from) next[move.layerId] = { ...next[move.layerId], also: [...(next[move.layerId].also ?? []), move.to] };
    return next;
  }

  async function findingsFor(document, { fonts, codes, sceneId = null, pixels = false, rules = null, outputFps = projectFps(document), listen = true, lookMoves = [] } = {}) {
    const basic = checkDocument(document, { fonts, mediaRoot: deps.mediaRoot, codes, sceneId });
    // The brief's style spec (notes brief fields.style) sets the style rules; none is kino's default style.
    const saved = await agentState.read(document.id).catch(() => null);
    // A picked treatment's ending rides along (styleContext ending): template_end quotes it.
    const ending = saved?.brief?.style ? pickedEnding(saved.brief.treatments) : null;
    const styleSpec = ending ? { ...saved.brief.style, ending } : saved?.brief?.style ?? null;
    // The project's deck (notes deck): deck_unused counts the cards the video uses.
    const deck = saved?.deck ?? null;
    // Font families the brief names (in any field): off_brand_font holds the texts to them.
    const briefFonts = briefFontFamilies(saved?.brief?.fields, fonts);
    // speech_cut reads each heard sound's word transcript: the saved one, and a full check
    // (pixels) transcribes a file that has none yet.
    // A song (a file kino found a steady beat in) is music, not speech: its lyrics are not checked.
    const transcriptOf = async (layer, { make: asked }) => {
      const make = asked && listen;
      const file = ctx.mediaFileOf(layer);
      if (await soundIsMusic(layer, file, { listen: make, beats: beatAnalysis })) return { music: true };
      return make ? transcripts.get(file, document, layer) : transcripts.saved?.(file, document, layer) ?? null;
    };
    // And hears each cut: the file's waveform peaks (saved ones; a full check makes them).
    const loudnessOf = async (layer, { make: asked }) => {
      const make = asked && listen;
      const file = ctx.mediaFileOf(layer);
      return make ? audioPeaks.get(file) : audioPeaks.saved?.(file) ?? null;
    };
    // The brief's length (notes brief fields.length): the assertions gate holds the video to it.
    const length = lengthTarget(saved?.brief);
    // And finds the people in each clip (saved ones; a full check finds them).
    const peopleOf = async (layer, { make: asked }) => {
      const make = asked && listen;
      // A clip outside kino's media library (a link, a test file) is not measured.
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { return null; }
      // The saved subjects (.subjects-v1) hold the same faces and people as .people-v1 plus where
      // the eye goes; they are read first. Never a new decode for them: a clip with no saved
      // subjects is measured only where people-v1 is (a full check), which saves both.
      const subjects = await usableSubjects(file);
      if (subjects) return subjects;
      if (!make) return peopleCache.saved(file);
      let record = null;
      try { record = JSON.parse(await readFile(`${file}.json`, "utf8")); } catch { record = null; }
      if (!(record?.width > 0 && record?.height > 0)) return null;
      const found = await peopleCache.get(file, { width: record.width, height: record.height, duration: record.duration });
      return (await usableSubjects(file)) ?? found;
    };
    // And the measured loudness in LUFS (voice_under_bed, voice_level_spread): saved ones; a full check measures.
    const levelsOfLayer = async (layer, { make: asked }) => {
      const make = asked && listen;
      const file = ctx.mediaFileOf(layer);
      return make ? loudnessCurves.get(file) : loudnessCurves.saved(file);
    };
    // A song's saved shape (.song file, never a new measure): reference_range reads its loudest change.
    const songOf = async (layer) => (await songShapes.saved?.(ctx.mediaFileOf(layer))) ?? null;
    // A song's band hits (music_follow): saved ones; a full check measures them (one decode a file).
    const bandsOf = async (layer, { make: asked }) => {
      const file = ctx.mediaFileOf(layer);
      return asked && listen ? soundBands.get(file) : soundBands.saved(file);
    };
    // The lines the clips say (saved transcripts only), heard or muted: reference_range names them.
    // {partial: true} adds lines a layer plays only part of (speech_unplayed).
    const clipLinesOf = async (doc, scene, options) => (await ctx.sceneLines(scene, doc, codes, options)).map(({ layer, layerId, text, from, to, slowed, how, speedAnimations: speeds, partial }) => ({ layer, layerId, text, from, to, ...(slowed ? { slowed, how, speedAnimations: speeds } : {}), ...(partial ? { partial } : {}) }));
    const asks = askedItems(saved);
    // listen:false (the dashboard's own check) never starts a reference's voice measure either.
    const checked = await quality.check(document, { fonts, codes, sceneId, pixels, listen, outputFps, styleSpec, deck, briefFonts, length, asks, transcriptOf, loudnessOf, levelsOf: levelsOfLayer, songOf, bandsOf, clipLines: clipLinesOf, peopleOf, heroesOf: async (doc) => (await ctx.projectHeroes(doc, saved, { most: 40 })).heroes, soundSearch: ctx.songSearchOn(), origin: saved?.origin ?? null, playsOn: saved?.brief?.fields?.plays_on ?? null, sourceLooks: movedLooks(saved?.sourceLooks ?? {}, lookMoves) });
    const findings = mergeFindings(basic, checked.findings, { document, codes });
    const missed = checked.unchecked ?? [];
    const unchecked = missed.length && missed.length === checked.scenes ? "all" : missed.map((id) => refName(id, codes));
    return { findings: rules ? findings.filter((finding) => rules.includes(finding.rule)) : findings, notes: checked.notes, ms: checked.ms, unchecked, techniques: checked.techniques ?? {}, uses: checked.uses ?? {}, styleSpec, stale: listen ? checked.stale ?? [] : [], crops: checked.crops ?? null, ask: checked.ask ?? "", made: checked.made ?? null };
  }

  // The made line (engine/quality/madeShare.js) of a findingsFor result: "" with nothing measured.
  const madeTextOf = (result) => (result?.made?.frames ? madeLine(result.made, { refs: result.made.refs, deck: result.made.deck }) : "");

  // status, look sheet and look review print it only with something to set it beside (a deck or labeled references).
  const madeBesideOf = (result) => (result?.made?.refs?.length || result?.made?.deck ? madeTextOf(result) : "");

  // The project's waivers that still silence a finding (stale ones left out): what the waived
  // counts at a stop and at the final render count.
  async function waiversInUse(document) {
    const codes = await ctx.syncCodes(document.id, document);
    const { stale } = await findingsFor(document, { fonts: await ctx.fontsFor(document), codes }).catch(() => ({ stale: [] }));
    return liveWaivers(document.checkWaivers, stale);
  }

  // What the person asked for, in their own words, for request_unmet: the brief lines they said
  // (by "you"; never is checked the other way round) and their notes still open. `guessed` adds
  // the brief's guessed lines too (the sound line keeps quiet when any line says no sound effects).
  function askedItems(saved, { guessed = false } = {}) {
    const fields = saved?.brief?.fields ?? {};
    const brief = ["message", "look_sound", "key_moment", "never"].filter((name) => fields[name]?.by === "you" || (guessed && fields[name]?.text))
      .map((name) => ({ id: `brief ${name}`, field: name, text: fields[name].quote || fields[name].text }));
    const notes = (saved?.notes ?? []).filter((note) => note.from === "you" && note.text && !["dismissed", "rejected", "deleted"].includes(note.status))
      .map((note) => ({ id: note.id, note: true, text: note.text }));
    return [...brief, ...notes];
  }

  // The loaded font families the brief's fields name ("captions in JetBrains Mono"), longest first.
  function briefFontFamilies(fields, fonts) {
    // The "never" field and a negated mention ("no Space Mono") do not choose a font.
    const said = Object.entries(fields ?? {}).filter(([name]) => name !== "never").map(([, field]) => String(field?.text ?? "")).join("\n");
    if (!said.trim()) return [];
    const families = [...new Set((fonts?.faces ?? []).map((face) => face.family).filter(Boolean))].sort((a, b) => b.length - a.length);
    return families.filter((family) => namesFamily(said, family));
  }

  // ---- status -----------------------------------------------------------------------------
  async function status(input) {
    if (!input.project && !(await ctx.readCurrent())) return listProjects();
    let record;
    try { record = await ctx.projectFor(input); }
    catch (error) {
      if (error.code === "unknown_project" && !input.project) { ctx.clearCurrent(); return listProjects(); }
      throw error;
    }
    const projectId = record.document.id;
    const document = record.document;
    const codes = await ctx.syncCodes(projectId, document);
    await ctx.stops.live(record);
    await ctx.settleBoardNow(record);
    const state = await agentState.read(projectId);
    const focus = ctx.sceneFor(document, codes, input.scene, state.focus);
    const fonts = await ctx.fontsFor(document);
    const checkedNow = await findingsFor(document, { fonts, codes });
    const { findings, unchecked } = checkedNow;
    // How much of the video carries a made element (a fact, beside the deck line).
    const madeText = madeBesideOf(checkedNow);
    // The dashboard's selection carries the line it showed you, word for word.
    const selected = deps.pointing?.(projectId);
    const pointing = selected ? (selected.line ?? pointingText(selected, { codes })) : null;
    const deck = await ctx.deckFor(projectId, document);
    const deckLine = deck ? deckStatusLine(deck.deck, deck.basis) : "";
    const always = alwaysLine(state.notes, codes);
    const needs = needsLine(state.needs);
    // Spoken lines of the footage that no layer plays: status says them while it is true (run 6 cut
    // the once-only note out of a receipt and never heard of it again); an edit receipt says them once.
    const lineNote = await ctx.linesToName(document, codes, null);
    if (lineNote) await ctx.nameLinesOnce(projectId, lineNote.key);
    // Past the build (built and checked once, no stop waiting, the storyboard stop not open): every
    // gate left before the final render. A gate that fails to work out leaves the line out.
    const prebuild = waitingStop(state) || openStops(state, await ctx.directionFacts(document), ctx.stops.rules()).some((stop) => stop.kind === "board");
    const finalNote = ctx.hasLayers(document) ? await ctx.finalNeedsNote(record, findings) : "";
    const toFinal = ctx.hasLayers(document) && state.checked && !prebuild ? await ctx.finalGates(record).then(ctx.toFinalLine, () => "") : "";
    const takes = await takesLine(projectId);
    // The open scene's moves on the song's hits with no sound (silent-hits.mjs), from this check's uses.
    const focusScene = document.scenes.find((scene) => scene.id === focus.id && !scene.isComponent);
    const silentCount = focusScene ? await ctx.silentHitsIn(document, focusScene, checkedNow.uses?.[focus.id], state).catch(() => 0) : 0;
    const soundLine = silentCount >= SILENT_MIN ? `sound: ${silentLine(silentCount, refName(focus.id, codes), ctx.songMovesOffered(document, focusScene, checkedNow.uses?.[focus.id]))}` : "";
    // The song's sections and its joins off the phrase grid, from its kept .song result (the music map).
    const musicLine = await ctx.musicLineFor(document, focusScene).catch(() => "");
    // What waits for the person: approvals, the questions asked in the app, active renders, and a hold on agent writes.
    const waiting = deps.approvals?.pending?.(projectId) ?? [];
    const activeRenders = ctx.activeRendersFor(projectId);
    const extra = [
      waiting.length ? `awaiting the person's approval: ${waiting.slice(0, 5).map((entry) => `${entry.id} ${entry.summary}`).join("; ")}` : "",
      activeRenders.length ? `renders running (${activeRenders.length}): ${activeRenders.map(ctx.formatActiveRender).join(", ")}` : "",
      askQueueLine(state),
      deps.hold?.().on ? "HOLD: the person paused agent writes; reads still work." : "",
      // What the person did while watching in the app (reactions.mjs): facts, at most 3 lines.
      ...reactionLines(state, document, record.revision, { name: (id) => refName(id, codes) }),
    ].filter(Boolean);
    // The checks, what waits and the inbox (added by the entry point at `early.at`) come right
    // after the direction block, before the plan and the layer rows.
    const outline = projectOutline(record, {
      codes, focus: focus.id, page: input.page ?? 1, seen: state.seen ?? {}, full: input.full === true, notices: extra,
      plan: state.plan, checks: `${checkSummary(findings, { unchecked, real: await isRealEdit(document) })}${finalNote ? ` · ${finalNote}` : ""}`, pointing, direction: [...statusLines(state, await ctx.directionFacts(document), ctx.stops.rules()), ...(controlsLine(state.brief?.controls) ? [controlsLine(state.brief.controls)] : []), ...(takes ? [takes] : []), ...(toFinal ? [toFinal] : []), ...(deckLine ? [deckLine] : []), ...(madeText ? [madeText] : []), ...(always ? [always] : []), ...(needs ? [needs] : []), ...(lineNote ? [lineNote.text] : []), ...(soundLine ? [soundLine] : []), ...(musicLine ? [musicLine] : [])],
    });
    const stop = waitingStop(state);
    ctx.noteLive({ sceneId: focus.id });
    return ctx.done(projectId, { text: outline.text, early: { at: outline.at }, data: { project: projectId, rev: record.revision, focus: refName(focus.id, codes), ...(stop ? { waiting: stop.id } : {}) } },
      { change(draft) { draft.seen = outline.shown; draft.focus = focus.id; } });
  }

  // What the edit takes from each saved reference (a save's take), in one line: "takes: yt:a
  // pacing ...; yt:b type ...", each cut to TAKE_SHOWN characters; "" with none (or no inspire).
  async function takesLine(projectId) {
    const takes = Object.entries((await deps.inspire?.savedTakes?.(projectId).catch(() => null)) ?? {});
    return takes.length ? `takes: ${takes.map(([id, take]) => `${id} ${take.length > TAKE_SHOWN ? `${take.slice(0, TAKE_SHOWN - 1)}…` : take}`).join("; ")}` : "";
  }

  async function listProjects() {
    const projects = await store.listProjects();
    if (!projects.length)
      return { text: "No projects yet. project create {id, name, width, height, duration} makes one.", data: { projects: [] } };
    const lines = [`${plural(projects.length, "project")} (none open; project open {id} or status {project})`];
    // A video in a folder says so: the folder is the job it belongs to (project create {folder}).
    const folders = projects.some((project) => project.folderId) ? new Map((await store.listFolders()).map((folder) => [folder.id, folder.name])) : new Map();
    for (const project of projects.slice(0, 30))
      lines.push(`  ${project.id} '${project.name}'${folders.has(project.folderId) ? ` in '${folders.get(project.folderId)}'` : ""} ${plural(project.sceneCount, "scene")} updated ${project.updatedAt.slice(0, 16).replace("T", " ")}`);
    if (projects.length > 30) lines.push(`  +${projects.length - 30} more`);
    return { text: lines.join("\n"), data: { projects: projects.map(({ id, name, sceneCount, updatedAt }) => ({ id, name, sceneCount, updatedAt })) } };
  }

  // ---- check and inspect -------------------------------------------------------------------
  async function check(input) {
    let record = await ctx.projectFor(input);
    const projectId = record.document.id;
    let codes = await ctx.syncCodes(projectId, record.document);
    const scene = input.scene ? ctx.sceneFor(record.document, codes, input.scene) : null;
    // fix:true means the same as fix:"auto".
    if (input.fix === true) input = { ...input, fix: "auto" };
    if (input.fix !== undefined && input.fix !== "auto") throw new AgentError("bad_input", 'fix is "auto" (apply the fixes marked auto), or left out: check {fix:"auto"}.');
    // rules: a list of rule codes limits the check; true only asks for the rules line.
    const rules = input.rules == null || input.rules === true ? null : (Array.isArray(input.rules) ? input.rules : [input.rules]).map(String);
    const options = { codes, sceneId: scene?.id, pixels: input.pixels !== false, listen: input.listen !== false, rules, outputFps: input.fps == null ? projectFps(record.document) : readFps(input.fps, (message) => new AgentError("bad_input", message)) };
    // A settled brief has a deck by the time the video is checked (deck_unused counts it).
    const dealt = await ctx.deckFor(projectId, record.document);
    ctx.noteLive({ sceneId: scene?.id ?? null });
    let fonts = await ctx.fontsFor(record.document);
    let result = await findingsFor(record.document, { ...options, fonts });
    let applied = null;
    // The mix before check {fix:"auto"} turned its limiter places down, and whether it did.
    let mixBefore = null, mixTrimmed = false;
    if (input.fix === "auto") {
      const keep = placedByYou(await agentState.read(projectId), codes, record.document);
      // The missing_glyphs fix (a range in a font that has the characters) is worked out first so it can be applied.
      await explainMissingGlyphs(result.findings, record.document, { fonts, catalog: fontCatalog, codes });
      const outcome = await autoFix(record.document, result.findings, { ...options, fonts, keep });
      // The mix's limiter places (the "mix:" line): each place's xN on the layers playing there,
      // over its span (engine/peakTrim.js). Layers another fix of this check changes wait for the next one.
      // rules limits the fixes too: the mix's places are turned down only without rules or with "mix" among them.
      const mixRule = !rules || rules.includes("mix");
      const mixScene = !options.listen || !mixRule ? null : scene ? record.document.scenes.find((item) => item.id === scene.id) : videoScene(record.document);
      mixBefore = mixScene ? await ctx.mixPeaksOf(mixScene, { perLayer: true, projectId }) : null;
      // When the default render's "auto" gain alone keeps every peak under the ceiling (not held by
      // them), those places only matter at loudness "off": the mix keeps its shape.
      const autoClears = mixBefore?.auto && !mixBefore.auto.places && !mixBefore.auto.held;
      if (mixBefore?.places.length && autoClears)
        outcome.dropped.push(`mix: loudness "auto" (the render default) adds ${mixBefore.auto.gainDb} dB first, so the limiter never works; the xN on the "mix:" line are for loudness "off"`);
      else if (mixBefore?.places.length) {
        const trim = await ctx.mixPlan(mixScene, record.document, mixBefore.places);
        const touched = new Set(outcome.ops.flatMap((op) => [op.layerId, op.layer, ...(op.layerIds ?? [])]).filter(Boolean));
        const names = (id) => [id, mixScene.layers.find((layer) => layer.id === id)?.name];
        if (trim.ops.some((op) => names(op.layerId).some((ref) => touched.has(ref)))) outcome.dropped.push("mix: another fix changes those layers; check {fix:\"auto\"} again turns the peaks down");
        else if (trim.ops.length) { outcome.ops.push(...trim.ops); outcome.fixed.push(...trim.fixed); mixTrimmed = trim.trimmed; }
        outcome.dropped.push(...trim.dropped);
      }
      if (outcome.ops.length) {
        let receipt;
        const fixEdit = { project: projectId, ops: outcome.ops };
        autoFixEdits.add(fixEdit);
        try { receipt = await ctx.edit(fixEdit); }
        catch (error) {
          if (!(error instanceof AgentError)) throw error;
          throw new AgentError(error.code, `The auto fixes could not be saved, so none were: ${error.message}`, { fixes: outcome.fixed });
        }
        applied = { ops: outcome.ops.length, rev: receipt.data.rev, fixed: outcome.fixed, dropped: outcome.dropped };
        record = await ctx.projectFor({ project: projectId });
        codes = await ctx.syncCodes(projectId, record.document);
        fonts = await ctx.fontsFor(record.document);
        result = await findingsFor(record.document, { ...options, codes, fonts });
        // The mix measured again (kept for the "mix:" line below): the places before and after.
        const afterScene = scene ? record.document.scenes.find((item) => item.id === scene.id) : videoScene(record.document);
        const mixAfter = mixTrimmed ? await ctx.mixPeaksOf(afterScene, { projectId }) : null;
        // The places left, and the one call that clears them (another check {fix:"auto"}, or one edit).
        // A place nothing changed at keeps the layers' own peaks measured before (the fix's rerun measures them the same).
        const samePlaying = (a, b) => JSON.stringify((a.playing ?? []).map((clip) => [clip.layerId, clip.volume])) === JSON.stringify((b.playing ?? []).map((clip) => [clip.layerId, clip.volume]));
        const placesLeft = (mixAfter?.places ?? []).map((place) => {
          const measured = mixBefore.places.find((item) => item.at === place.at && samePlaying(item, place));
          return measured ? { ...place, playing: measured.playing, restDbfs: measured.restDbfs } : place;
        });
        const restCall = placesLeft.length ? restCallFor(placesLeft, await ctx.mixPlan(afterScene, record.document, placesLeft), afterScene.layers, { bed: await ctx.bedOf(afterScene, record.document), duration: afterScene.duration }) : "";
        if (mixAfter) applied.mix = describeMixFix(mixBefore, mixAfter, mixTrimmed, { restCall });
      } else applied = { ops: 0, fixed: [], dropped: outcome.dropped };
      // Whether the last fix:"auto" applied anything: next: names a plain check after one that
      // applied nothing (GAPS Friction 5: one rebuild was sent check fix:"auto" 30 times).
      const autoApplied = applied.ops > 0;
      if ((await agentState.read(projectId)).autoApplied !== autoApplied) await agentState.update(projectId, (state) => { state.autoApplied = autoApplied; });
    }
    await explainMissingGlyphs(result.findings, record.document, { fonts, catalog: fontCatalog, codes });
    if (!scene) await ctx.recordDeckUse(projectId, result.techniques);
    const report = checkReport(result.findings, { info: Boolean(rules) });
    const stops = stopsNote(result.findings, await isRealEdit(record.document));
    const finalNote = scene || !ctx.hasLayers(record.document) ? "" : await ctx.finalNeedsNote(record, result.findings);
    const counts = `${report.errors} err · ${report.warnings} warn${stops ? ` · ${stops}` : ""}${report.info ? ` · ${report.info} info` : ""}${report.waived ? ` · ${report.waived} waived` : ""}${finalNote ? ` · ${finalNote}` : ""}`;
    const lines = [`rev ${record.revision} · ${counts}${scene ? ` · ${refName(scene.id, codes)} only` : ""}${options.pixels ? "" : " · pixels off"} · ${result.ms} ms`];
    // A rule waived over and over in one project is likely kino's mistake, not taste. Right after
    // the counts, so an agent that reads only the first lines still sees it.
    for (const note of waiverNotes(liveWaivers(record.document.checkWaivers, result.stale))) lines.push(`note: ${note}`);
    const staleLine = staleWaiverLine(result.stale, (id) => (id === "*" ? "*" : refName(id, codes)));
    if (staleLine) lines.push(staleLine);
    if (applied) lines.push(applied.ops ? appliedLine(applied) : "No auto fixes to apply.");
    if (applied?.mix) lines.push(applied.mix);
    // Why an auto fix was not applied explains the error still open, so it stays under the applied
    // line (the probe on the run 6 copy had it at line 15, past the first 8, before this); the
    // fixed lines go to the tail.
    if (applied) for (const line of groupFixLines(applied.dropped)) lines.push(`  not applied ${line}`);
    // Order (trace-code section 5: agents read the first 8 lines): the counts, the errors, then
    // what decides the next call (advice with the unused deck cards, the fix hint, a short next),
    // then the other findings, the long tail last. Same wording as before; only the order moved.
    const findingLines = report.findings.map((finding) => `${finding.severity === "error" ? "E" : finding.severity === "info" ? "I" : "W"} ${finding.rule} ${finding.ref}${finding.at != null ? ` @${sec(finding.at)}` : ""}: ${finding.message}${finding.fix ? ` fix${finding.auto ? "(auto)" : ""}: ${typeof finding.fix === "string" ? finding.fix : compact(finding.fix)}` : ""}`);
    const summary = [];
    // Advice (info): taste notes in one line; they never block a render.
    if (report.advice) summary.push(`advice (does not block): ${report.advice}. check {rules:[code]} lists one.`);
    // The deck's unused cards by name, with one ready call for the first (trace-code.md section 2:
    // the advice line named only the rule, so run 6 never saw which cards were left).
    const unusedDeck = result.findings.find((finding) => finding.rule === "deck_unused" && !finding.waived && finding.unused?.length);
    if (unusedDeck && report.advice) summary.push(`deck unused: ${unusedDeck.unused.join(", ")}; first: ${cardCall(unusedDeck.unused[0], await loadMoves(), dealt?.deck?.facts?.slots)}`);
    if (!report.errors && !report.warnings) summary.push("Nothing to fix.");
    else if (!applied && report.autoFixes) summary.push(`check {fix:"auto"} applies the ${report.autoFixes} ${report.autoFixes === 1 ? "fix" : "fixes"} marked auto.`);
    const errorCount = report.findings.filter((finding) => finding.severity === "error").length;
    // One slot of the first 8 lines is kept for the short next line.
    const beforeSummary = Math.min(errorCount, Math.max(1, FIRST_LINES - lines.length - summary.length - 1));
    lines.push(...findingLines.slice(0, beforeSummary));
    const earlyAt = lines.length + summary.length;
    lines.push(...summary, ...findingLines.slice(beforeSummary));
    if (report.more) lines.push(`+${report.more} more: ${report.moreByRule}. Fix these first, or check {scene} or {rules}.`);
    // The same names, in the same order (by rule, then ref), as the waived count of status and the receipts (waivedRefs).
    const waivedNames = waivedRefs(result.findings);
    if (waivedNames.length) lines.push(`waived: ${waivedNames.slice(0, 5).join(", ")}${waivedNames.length > 5 ? ", …" : ""}`);
    if (applied) for (const line of applied.fixed) lines.push(`  fixed ${line}`);
    // What the video uses (engine/quality/techniques.js), and whose style the style rules follow.
    lines.push(`techniques: ${techniquesLine(result.techniques, 8)} · style: ${result.styleSpec ? "spec" : "kino default"}`);
    // What comes back in the checked (or main) scene: a fact beside techniques, never a finding.
    const returnsScene = scene ? record.document.scenes.find((item) => item.id === scene.id) : videoScene(record.document);
    if (returnsScene) lines.push(options.pixels ? await ctx.returnsLineFor(returnsScene, record.document, fonts, record.revision) : sceneReturnsLine(returnsScene, { scenes: record.document.scenes }));
    // Where the background shows between two full-frame shots, measured: a fact beside it, never a finding.
    if (returnsScene) lines.push(...await ctx.bareGapLines(returnsScene, codes), ...ctx.bareStripLines(returnsScene, codes));
    // And how much of it is designed, with the deck's unused cards and the references' own share.
    const madeText = returnsScene ? madeTextOf(result) : "";
    if (madeText) lines.push(madeText);
    // And how much it repeats itself (files, reshown stretches, move stacks, card styles): facts and an offer, never a finding.
    if (returnsScene) { const variety = await ctx.varietyLineFor(record.document, returnsScene); if (variety) lines.push(variety); }
    // What plays on the song's drop and section starts, and whether it was shown before: facts.
    if (returnsScene) lines.push(...await ctx.sceneCueLinesFor(record.document, returnsScene, { techniques: result.techniques }).catch(() => []));
    // Where the mix passes the limiter, measured without a render: a fact line when the scene has sound.
    const mix = returnsScene && options.listen ? await ctx.mixPeaksOf(returnsScene, { projectId, heard: true }) : null;
    // What check {fix:"auto"} would turn down (peakTrims planned on the places as measured; its own
    // run measures each layer alone first, so it may pick fewer layers at a place and other factors:
    // a whole-song factor is named only by the fix, never guessed here).
    let mixTail = "";
    if (mix?.places.length && !(mix.auto && !mix.auto.places && !mix.auto.held)) {
      const plan = await ctx.mixPlan(returnsScene, record.document, mix.places);
      const wholes = [...new Set(plan.trimmed.flatMap((place) => place.layers.filter((layer) => layer.whole).map((layer) => String(layer.name).slice(0, 24))))];
      mixTail = `; check {fix:"auto"} turns down ${plan.trimmed.length} of ${mix.places.length} ${mix.places.length === 1 ? "place" : "places"}` +
        (wholes.length ? ` (${wholes.map((name) => `${name} whole`).join(", ")}: its dips would churn or meet a fade; the fix sizes it from each layer measured alone)` : "");
      // The places the fix leaves (a line keep_line leveled, a fade): the one call that clears the worst of them.
      const done = new Set(plan.trimmed.map((place) => place.at));
      const rest = restCallFor(mix.places.filter((place) => !done.has(place.at)), null, returnsScene.layers, { bed: await ctx.bedOf(returnsScene, record.document), duration: returnsScene.duration });
      if (rest) mixTail += `; the rest: ${rest}`;
    }
    // The drop and section cues, the ending and the song's time under half volume, measured (mixReadoutFor).
    const readout = mix ? await ctx.mixReadoutFor(record.document, returnsScene, mix).catch(() => ({ lines: [], quiet: "" })) : null;
    if (mix) lines.push(describeMixPeaks(mix, { tail: "; all of them: look {mode:\"motion\", ref:\"sound\"}" }) + mixTail + readout.quiet, ...readout.lines);
    for (const note of result.notes) lines.push(`note: ${note}`);
    // The rules line comes with the agent's first check of a project since kino started, and
    // with {rules:true}. The dashboard's own checks (by you) do not count.
    if (input.rules === true || !checkRulesShown.has(projectId)) {
      lines.push(report.rules);
      if (!byYou()) { checkRulesShown.add(projectId); capCache(checkRulesShown, 256); }
    }
    // A full check by the agent (every scene and rule, pixels on) is what a stop shows: it is
    // saved for this revision, after any auto fixes. The person's own checks (by you) are not.
    const full = !scene && !rules && options.pixels;
    const saveChecked = (draft) => {
      // cropLine: how many shots are narrow crops and how each was marked, for the stop asks.
      // top: the 3 rules with the most open findings, so a stop names what is open, not a count only.
      const crops = cropLine(result.crops);
      const top = topRules(report.byRule);
      // askLine: what the person's ask points to and which shot shows it, as the check judged it.
      draft.checked = { rev: record.revision, errors: report.errors, warnings: report.warnings, at: new Date(now()).toISOString(), client: caller.getStore()?.client ?? null,
        ...(top.length ? { top } : {}), ...(crops ? { cropLine: crops } : {}), ...(result.ask ? { askLine: result.ask } : {}) };
    };
    const data = { rev: record.revision, ...report, notes: result.notes, ms: result.ms, techniques: result.techniques, ...(applied ? { applied } : {}) };
    const repeat = applied ? null : repeatedCheck(projectId, input, record.revision, lines);
    return ctx.done(projectId, repeat ? { text: `${lines[0]}\n${repeat}`, data: { rev: record.revision, errors: report.errors, warnings: report.warnings, unchanged: true } }
      : { text: lines.join("\n"), data, ...(lines.length >= FIRST_LINES ? { early: { at: earlyAt, next: true } } : {}) }, full ? { change: saveChecked } : undefined);
  }

  // The same check again from the same agent session, on the same revision, with the same
  // findings, within 15 minutes: one line instead of the findings again (the server log had 44
  // such repeats). rules:true always answers in full. CLI calls always answer in full: a shell
  // often runs the same check twice to filter it two ways (kino check | grep), seconds apart.
  const REPEAT_CHECK_MS = 15 * 60_000;

  function repeatedCheck(projectId, input, rev, lines) {
    const meta = caller.getStore() ?? {};
    if (byYou() || meta.client === "cli" || input.rules === true || input.fix) return null;
    const { why, next, ...asked } = input;
    const key = `${projectId}|${meta.client ?? ""}|${meta.session ?? ""}`;
    const ask = JSON.stringify(asked);
    // The first line ends with the time the check took: not part of what it found.
    const body = [lines[0].replace(/ · \d+ ms$/, ""), ...lines.slice(1).filter((line) => !line.startsWith("Rules"))].join("\n");
    const last = lastChecks.get(key);
    const at = now();
    lastChecks.set(key, { ask, rev, body, at: last?.ask === ask && last.rev === rev && last.body === body ? last.at : at });
    capCache(lastChecks, 200);
    if (!last || last.ask !== ask || last.rev !== rev || last.body !== body || at - last.at > REPEAT_CHECK_MS) return null;
    return `Unchanged since your same check ${Math.max(1, Math.round((at - last.at) / 1000))} s ago at this rev: the same findings. check {rules:true} lists them again.`;
  }

  // check's own edits (its auto fixes): they do not count as the agent placing a layer.
  const autoFixEdits = new WeakSet();

  // The applied line names each fix: its rule and layer, and the mix's places by second (each one's
  // layers and factors are on its "fixed mix" line). A mix summary line (a whole song, one dip over
  // several places) is not counted as a fix of its own.
  function appliedLine(applied) {
    const places = applied.fixed.filter((line) => /^mix [\d.]+ s \(/.test(line)).map((line) => line.split(" ")[1]);
    const others = applied.fixed.filter((line) => !line.startsWith("mix ")).map((line) => line.split(":")[0]);
    const count = places.length + others.length;
    const named = [...others.slice(0, 6), ...(others.length > 6 ? [`+${others.length - 6} more`] : []), ...(places.length ? [`mix at ${places.map((at) => `${at} s`).join(", ")}`] : [])];
    return `applied ${count} auto ${count === 1 ? "fix" : "fixes"} in one edit (now rev ${applied.rev}): ${named.join(", ")}; each under fixed below; history can undo it.`;
  }

  // The layers that were there before and whose x or y an edit changed, as ids (new layers are
  // not: a fresh build still gets its auto fixes).
  function movedLayers(before, after) {
    const old = new Map((before.scenes ?? []).flatMap((scene) => (scene.layers ?? []).map((layer) => [layer.id, layer])));
    return (after.scenes ?? []).flatMap((scene) => scene.layers ?? [])
      .filter((layer) => old.has(layer.id) && (old.get(layer.id).x !== layer.x || old.get(layer.id).y !== layer.y)).map((layer) => layer.id).slice(0, 200);
  }

  // The layers check {fix:"auto"} leaves for a warning, as ref -> {why, moveOnly}: the ones the
  // latest edit moved (an auto move could undo the agent's answer to the critic; only
  // moves are held), and the ones a waiver names or the spine's beats use (designed elements:
  // a centered title and app shots could be pulled back to defaults; no fix touches them).
  // Their warnings stay; an error's fix still applies, and so does a push that grows a card in place.
  function placedByYou(state, codes, document) {
    const keep = new Map((state?.placed?.ids ?? []).map((id) => [refName(id, codes), { why: `you placed it (rev ${state.placed.rev})`, moveOnly: true }]));
    const layers = (document?.scenes ?? []).flatMap((scene) => scene.layers ?? []);
    const ids = new Set(layers.map((layer) => layer.id));
    for (const waiver of document?.checkWaivers ?? []) {
      const ref = refName(waiver.target, codes);
      if (ids.has(waiver.target) && keep.get(ref)?.moveOnly !== false) keep.set(ref, { why: `a waiver names it (${waiver.code})`, moveOnly: false });
    }
    for (const beat of Array.isArray(state?.brief?.style?.spine) ? state.brief.style.spine : []) {
      const uses = new Set((beat?.uses ?? []).map((name) => String(name).toLowerCase()));
      for (const layer of layers) {
        const ref = refName(layer.id, codes);
        if (keep.get(ref)?.moveOnly === false || !(uses.has(String(layer.name ?? "").toLowerCase()) || uses.has(layer.id.toLowerCase()) || uses.has(String(ref).toLowerCase()))) continue;
        keep.set(ref, { why: `the spine's ${beat.role} uses it`, moveOnly: false });
      }
    }
    return keep;
  }

  // The fixes check {fix:"auto"} applies: those marked auto, on findings that are not waived, as
  // [{key, ops, refs, line}]: `refs` the layers they change (and the finding's), `line` what the
  // answer says. When two fixes set the same field of the same thing, the first one wins.
  // `skip` holds fixes already tried: they claim nothing, so another fix of the same property
  // (a text_collision move after a refused overlap move) still gets its turn.
  // `keep` (ref -> {why, moveOnly}, placedByYou) holds layers a warning's fix leaves alone (only
  // its move, for moveOnly): `held` gets one line for each.
  function autoFixGroups(findings, taken = new Set(), skip = new Set(), keep = null, held = null) {
    const groups = [];
    for (const finding of findings) {
      if (!finding.auto || finding.waived || !finding.fix || typeof finding.fix !== "object") continue;
      if (skip.has(`${finding.rule} ${finding.ref}`)) continue;
      const ops = Array.isArray(finding.fix) ? finding.fix : [finding.fix];
      const target = (op) => op.animationId ?? op.layerId ?? op.properties?.name ?? op.sceneId ?? "";
      const keys = ops.flatMap((op) => Object.keys(op.properties ?? {}).map((key) => `${op.op} ${target(op)} ${key}`));
      // One fix moves a layer per round: two worked out from the same document (a cut_off_at_rest
      // move and a frozen_screen push) would each write the old position, and the picture jumps.
      // The next round's fix starts from the moved layer.
      const moves = (values) => values && typeof values === "object" && ("x" in values || "y" in values);
      const moving = ops.filter((op) => moves(op.properties) || moves(op.properties?.from) || moves(op.properties?.to) || moves(op.animation?.from) || moves(op.animation?.to));
      if (finding.ref && moving.length) keys.push(`position ${finding.ref}`);
      // A push (held_static's end card growing in place over its hold) moves no layer back.
      if (finding.severity !== "error" && !finding.push && keep) {
        const touched = [finding.ref, ...ops.flatMap((op) => [op.layerId, ...(op.layerIds ?? [])])];
        const kept = touched.find((ref) => keep.get(ref)?.moveOnly === false)
          ?? (moving.length ? [finding.ref, ...moving.map((op) => op.layerId)].find((ref) => keep.has(ref)) : undefined);
        if (kept) { held?.add(`${finding.rule} ${finding.ref}: left ${moving.length ? "where" : "alone:"} ${keep.get(kept).why}; the warning stays`); continue; }
      }
      if (keys.some((key) => taken.has(key))) continue;
      for (const key of keys) taken.add(key);
      const refs = new Set([finding.ref, ...ops.flatMap((op) => [op.layerId, ...(op.layerIds ?? []), op.properties?.name])].filter(Boolean));
      groups.push({ key: `${finding.rule} ${finding.ref}`, ops, refs, line: `${finding.rule} ${finding.ref}${finding.why ? `: ${finding.why}` : ""}` });
    }
    return groups;
  }

  // The document `ops` would make, worked out but not saved (an edit's dry run). Throws the
  // refusal an edit would give.
  async function simulateOps(document, ops, codes) {
    const resolver = await ctx.waiverReferences(createResolver(document, codes), document, ops);
    let translation;
    try { translation = translateAll(ops, resolver, document); }
    catch (error) { throw new AgentError("bad_input", error.message); }
    const problems = translation.problems.map(ctx.translationProblem);
    const after = await ctx.applyAll(document, translation.operations, ops, { resolver, notes: [], reports: new Map() }, problems, translation.blocked);
    if (problems.length) throw problems[0];
    return after;
  }

  // The findings in `after` that `before` does not have (by rule and layer, counted) and that stop a
  // final render (blocksFinal, the function the render asks): every error, and in a real edit the
  // warnings but taste ones. A fix that raises one is dropped with its name (the halo that raised text_glow).
  function addedErrors(before, after, real = true) {
    const counts = new Map();
    const key = (finding) => `${finding.rule}|${finding.ref}`;
    for (const finding of before) if (blocksFinal(finding, real)) counts.set(key(finding), (counts.get(key(finding)) ?? 0) + 1);
    return after.filter((finding) => {
      if (!blocksFinal(finding, real)) return false;
      const left = counts.get(key(finding)) ?? 0;
      counts.set(key(finding), left - 1);
      return left <= 0;
    });
  }

  // True when a finding is about one of `refs`: its layer, or a layer its message names.
  function mentions(finding, refs) {
    if (refs.has(finding.ref)) return true;
    return [...refs].some((ref) => new RegExp(`(^|[^\\w-])${String(ref).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}([^\\w-]|$)`).test(finding.message ?? ""));
  }

  /**
   * check {fix:"auto"}: the safe fixes, proven safe before they are saved. Every fix must apply on
   * its own; then all of them are worked out together and checked (pixels too, when the check has
   * them). A fix that brings a new error (a moved caption now over low contrast, a plate that
   * touches another text) is dropped, with the reason, and the rest checked again. Fixes the first
   * ones make possible (a brand font after a fallback weight) get up to two more rounds. Returns {ops,
   * fixed, dropped}: the ops for one edit, and one short line for each fix kept or dropped.
   */
  async function autoFix(document, findings, options) {
    const { codes, fonts } = options;
    const real = await isRealEdit(document);
    const full = { ...options, rules: null };
    let base = document;
    let baseFindings = options.rules ? (await findingsFor(document, { ...full, fonts })).findings : findings;
    const held = new Set();
    let pending = autoFixGroups(findings, new Set(), new Set(), options.keep, held);
    const tried = new Set(pending.map((group) => group.key));
    const kept = [];
    const dropped = [];
    for (let round = 0; round < 3 && pending.length; round += 1) {
      const usable = [];
      for (const group of pending) {
        try { await simulateOps(base, group.ops, codes); usable.push(group); }
        catch (error) { dropped.push(`${group.key}: refused (${String(error.message).slice(0, 120)})`); }
      }
      let candidates = usable;
      for (let attempt = 0; candidates.length && attempt < 3; attempt += 1) {
        let after;
        try { after = await simulateOps(base, candidates.flatMap((group) => group.ops), codes); }
        catch (error) {
          // Each applies alone but not together: the last one gives way.
          dropped.push(`${candidates.at(-1).key}: refused with the others (${String(error.message).slice(0, 120)})`);
          candidates = candidates.slice(0, -1);
          continue;
        }
        const checked = await findingsFor(after, { ...full, fonts: await ctx.fontsFor(after), codes });
        const added = addedErrors(baseFindings, checked.findings, real);
        // A fix that leaves its own finding in place is not kept either: so the next
        // check {fix:"auto"} does not stack another change on the same thing.
        const still = added.length ? [] : candidates.filter((group) => checked.findings.some((finding) => !finding.waived
          && `${finding.rule} ${finding.ref}` === group.key));
        if (still.length) {
          for (const group of still) dropped.push(`${group.key}: it did not clear the finding`);
          // Tried with others, it may have been undone by one of them: the next round tries it again.
          if (candidates.length > still.length) for (const group of still) tried.delete(group.key);
          candidates = candidates.filter((group) => !still.includes(group));
          attempt -= 1;
          continue;
        }
        if (!added.length) {
          kept.push(...candidates);
          base = after;
          baseFindings = checked.findings;
          candidates = [];
          break;
        }
        let blamed = candidates.filter((group) => added.some((finding) => mentions(finding, group.refs)));
        // Several fixes on the same layer are all named: try each alone, and drop only the ones
        // that add an error by themselves (a move onto other text, not the color fix beside it).
        if (blamed.length > 1) {
          const guilty = [];
          for (const group of blamed) {
            try {
              const alone = await simulateOps(base, group.ops, codes);
              const found = await findingsFor(alone, { ...full, fonts: await ctx.fontsFor(alone), codes });
              if (addedErrors(baseFindings, found.findings, real).length) guilty.push(group);
            } catch { guilty.push(group); }
          }
          if (guilty.length) blamed = guilty;
        }
        const out = blamed.length ? blamed : candidates;
        for (const group of out) {
          const cause = added.find((finding) => mentions(finding, group.refs)) ?? added[0];
          dropped.push(`${group.key}: it would add ${cause.rule} on ${cause.ref}${blamed.length ? "" : " (not traced to one fix, so none were applied)"}`);
        }
        candidates = candidates.filter((group) => !out.includes(group));
      }
      for (const group of candidates) dropped.push(`${group.key}: still adds an error after 3 tries`);
      // The next round (up to 3): fixes the kept ones made possible, on findings not tried yet.
      pending = autoFixGroups(baseFindings.filter((finding) => !options.rules || options.rules.includes(finding.rule)), new Set(), tried, options.keep, held);
      for (const group of pending) tried.add(group.key);
    }
    // The saved edit runs every kept op from the start, in one go: a later fix that names
    // something an earlier one made must still find it. One that does not is left out.
    for (let tries = 0; kept.length && tries < 5; tries += 1) {
      try { await simulateOps(document, kept.flatMap((group) => group.ops), codes); break; }
      catch (error) {
        const index = Number(error.details?.op);
        let start = 0;
        const culprit = kept.find((group) => { const inside = index >= start && index < start + group.ops.length; start += group.ops.length; return inside; }) ?? kept.at(-1);
        dropped.push(`${culprit.key}: refused with the others (${String(error.message).slice(0, 120)})`);
        kept.splice(kept.indexOf(culprit), 1);
      }
    }
    const keptKeys = new Set(kept.map((group) => group.key));
    return { ops: kept.flatMap((group) => group.ops), fixed: kept.map((group) => group.line), dropped: [...held, ...dropped.filter((line) => !keptKeys.has(line.split(":")[0]))] };
  }

  async function inspect(input) {
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    const codes = await ctx.syncCodes(projectId, record.document);
    // layer and layers are other names for targets. One string may hold several names with commas
    // ("walk-3,walk-4" from the command line); a comma inside a selector's [...] stays.
    // target is one too; speech:"vo" (or a list) is targets ["speech:vo"].
    const speechGiven = input.speech === undefined ? [] : [input.speech].flat().map((name) => `speech:${String(name).replace(/^speech:/, "")}`);
    const named = input.targets ?? input.target ?? input.layers ?? input.layer;
    const given = speechGiven.length ? [...(named == null ? [] : [named].flat()), ...speechGiven] : named;
    const targets = Array.isArray(given) ? given
      : typeof given === "string" ? given.split(/,(?![^[]*\])/).map((name) => name.trim()).filter(Boolean)
      : given != null ? [given] : [];
    if (!targets.length) throw new AgentError("bad_input", "targets lists 1 to 10 names, codes or selectors, such as [\"hero-title\", \"text[fontSize>40]\"].");
    {
      // The live view outlines the named layers (selectors and cues are left out).
      const resolver = createResolver(record.document, codes);
      const layerIds = targets.flatMap((target) => { try { return [resolver.resolve(String(target), "layer")]; } catch { return []; } });
      const sceneId = record.document.scenes.find((scene) => scene.layers.some((layer) => layer.id === layerIds[0]))?.id ?? null;
      ctx.noteLive({ sceneId, layerIds });
    }
    // A list, or one name or names with commas ("name,fontSize" from the command line). A list item
    // with commas is split too: ["name,width"] is ["name", "width"].
    const fields = Array.isArray(input.fields) ? input.fields.flatMap((name) => String(name).split(",")).map((name) => name.trim()).filter(Boolean)
      : typeof input.fields === "string" ? input.fields.split(",").map((name) => name.trim()).filter(Boolean)
      : undefined;
    if (input.fields != null && !(fields && (fields.length || Array.isArray(input.fields)))) throw new AgentError("bad_input", "fields is a list of field names, such as [\"name\", \"fontSize\"].");
    // "cues", "cues[kind=beat]" and "cues[from=60,to=90]" list document.cues and the rhythm
    // (cue-list.mjs), the earliest ones that fit one answer.
    const speechTargets = targets.filter((target) => SPEECH_TARGET.test(String(target).trim()));
    if (speechTargets.length) {
      // Several transcripts in turn, sharing one budget of words so the answer stays small; the
      // ones that do not fit are named for the next call.
      const texts = [];
      const left = [];
      let budget = SPEECH_BUDGET;
      let words = 0;
      for (const target of speechTargets) {
        if (budget < SPEECH_BUDGET_MIN) { left.push(target); continue; }
        let speech;
        try { speech = await ctx.speechList(record.document, codes, target, Math.min(budget, SPEECH_BUDGET_ONE)); }
        catch (error) {
          if (error instanceof AgentError) throw error;
          throw new AgentError(error instanceof ReferenceError ? "not_found" : "bad_input", error.message.replace(/^speech: /, ""));
        }
        texts.push(speech.text);
        words += speech.words;
        budget -= speech.text.length;
      }
      if (left.length) texts.push(`not shown, to keep this answer short: inspect {targets:${JSON.stringify(left)}}`);
      const rest = targets.filter((target) => !speechTargets.includes(target));
      const others = rest.length ? inspectTargets(createResolver(record.document, codes), codes, { targets: rest, fields }) : null;
      return ctx.done(projectId, { text: [`rev ${record.revision}`, ...texts, ...(others ? [others.text] : [])].join("\n"),
        data: { rev: record.revision, words, ...(left.length ? { notShown: left } : {}), ...(others ? { count: others.count, matched: others.matched } : {}) } });
    }
    // "cuts" and "cuts[from=60]": each cut in the video with the words around it (cut-list.mjs).
    const cutTargets = targets.filter(isCutTarget);
    if (cutTargets.length) {
      if (targets.length > 1) throw new AgentError("bad_input", 'cuts is inspected on its own: inspect {targets:["cuts"]}.');
      const cutList = await ctx.cutListFor(record.document, codes, cutTargetFrom(cutTargets[0]));
      return ctx.done(projectId, { text: `rev ${record.revision}\n${cutList.text}`, data: { rev: record.revision, cuts: cutList.count, ...(cutList.shown < cutList.count ? { shown: cutList.shown } : {}) } });
    }
    const cueTargets = targets.filter(isCueTarget);
    if (cueTargets.length) {
      let cueList;
      try { cueList = cueListText(record.document, cueTargets); }
      catch (error) { throw new AgentError("bad_input", error.message); }
      const rest = targets.filter((target) => !isCueTarget(target));
      const others = rest.length ? inspectTargets(createResolver(record.document, codes), codes, { targets: rest, fields }) : null;
      return ctx.done(projectId, { text: [`rev ${record.revision}`, cueList.text, ...(others ? [others.text] : [])].join("\n"),
        data: { rev: record.revision, cues: cueList.count, ...(cueList.shown < cueList.count ? { shown: cueList.shown } : {}), ...(others ? { count: others.count, matched: others.matched } : {}) } });
    }
    const result = inspectTargets(createResolver(record.document, codes), codes, { targets, fields });
    return ctx.done(projectId, { text: `rev ${record.revision}\n${result.text}`, data: { rev: record.revision, count: result.count, matched: result.matched } });
  }

  return { askedItems, autoFix, autoFixEdits, check, findingsFor, inspect, isRealEdit, listProjects, madeBesideOf, movedLayers, simulateOps, status, waiversInUse };
}
