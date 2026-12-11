// Viewer look/report/gate and critique look/notes/verdict/packet gates.
import { access, mkdir, readdir, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { lowpassSampler } from "../../engine/animation.js";
import { isSubjectEdit } from "./subject-edit.mjs";
import { captionSpoilers, captionWindows, directionMiss, heardLines, heardText, musicSections, openStoryBugs, parseIntents, parseViewer, SHOW_FIRST, SPOILER_WAIVER, VIEWER_PER_SHEET, VIEWER_PROTOCOL, VIEWER_RECENT, VIEWER_ROUNDS, VIEWER_TILE, VIEWER_UNDER, VIEWER_WAIVER, viewerBarProtocol, viewerGap, viewerRounds, viewerTimes, writePacket } from "./viewer.mjs";
import { isStillFormat } from "../../engine/stillFrame.js";
import { projectFps } from "../../engine/frameRate.js";
import { refName, sec } from "./describe.mjs";
import { hasBrief, realEdit, videoFacts } from "./brief.mjs";
import { originWord } from "./treatments.mjs";
import { askShown } from "../../engine/quality/rules/ask.js";
import { BRIEF_RULES, triageFindings } from "./checks.mjs";
import { addVerdict, anchorLines, barOf, barPairs, barTimeAt, parseVerdict } from "./bar.mjs";
import { BAR_PROTOCOL, barGap, blocksRender, CRITIQUE_ROUNDS, CRITIQUE_WAIVER, critiqueDirectionKey, critiqueOf, critiqueProtocol, critiqueQuestions, critiqueSpine, critiqueTimes, critiqueWanted, lineText, openCritique, parseCritique, personCall, staleCritique, upLines } from "./critique.mjs";
import { plateChanges } from "../../engine/quality/techniques.js";
import { styleContext } from "../../engine/styleSpec.js";
import { ideaLines, signatureRanges } from "../../engine/quality/rules/signature.js";
import { songJoins } from "../../engine/musicMap.js";
import { evenTimes, SEAM_MERGE, SEAM_OFFSETS } from "./look.mjs";
import { kinoTimeline } from "../../engine/quality/kinoTimeline.js";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { speechPieces, speechWords } from "../../engine/speech.js";
import { call as nextOf, STATUS_CALL } from "./next-call.mjs";
import { AgentError, plural } from "./service-help.mjs";

export function createServiceViewerCritique(ctx) {
  const { agentDirectory, agentState, caller, look, now, store, transcripts } = ctx;
  // ---- the viewer test (viewer.mjs) ---------------------------------------------------------
  // look {mode:"viewer"} makes the packet a fresh agent watches (frames every 0.5 s, 9 to a
  // sheet, and heard.txt); notes intents and notes viewer keep the beats and the reports; a final
  // render waits for a recent pass (refuseWithoutViewer). kino never calls a model itself.

  // What a first-time viewer hears in a scene: each voice's words (its transcript, made when
  // missing) as lines, and each song's stretches, muffled or full. Muted sound is left out.
  // saved:true reads saved transcripts only (never makes one) and also returns the words.
  async function viewerHeard(scene, document, { saved = false } = {}) {
    const words = [];
    const music = [];
    const missing = [];
    const done = new Set();
    const audible = (layer) => Number(layer.volume ?? 1) > 0 || (layer.animations ?? []).some((animation) => animation?.to && "volume" in animation.to);
    for (const layer of scene.layers) {
      if (!["audio", "video"].includes(layer.type) || !layer.src || layer.enabled === false || done.has(layer) || !audible(layer)) continue;
      let pieces;
      try { pieces = speechPieces(scene, layer); } catch { pieces = [layer]; }
      for (const piece of pieces) done.add(piece);
      let file;
      try { file = ctx.mediaFileOf(pieces[0]); } catch { continue; }
      if (await ctx.isMusicFile(file)) {
        for (const piece of pieces) {
          const range = mediaPlaybackRange(piece, scene.duration);
          if (range) music.push(...musicSections(range, lowpassSampler(piece), 0.1, piece.src));
        }
        continue;
      }
      let transcript;
      try { transcript = saved ? await transcripts.saved?.(file, document, pieces[0]) : await transcripts.get(file, document, pieces[0]); } catch (error) {
        missing.push({ voice: pieces[0].name, why: String(error.message).split("\n")[0].slice(0, 120) });
        continue;
      }
      if (!transcript) continue;
      for (const word of speechWords(scene, pieces, transcript)) if (!word.unclear) words.push({ voice: pieces[0].name, start: word.start, end: word.end, text: word.text });
    }
    // How each song edit sounds (engine/musicMap.js songJoins, from the song's kept map: nothing is
    // decoded here) and where the picture cuts are, for heard.txt's join lines.
    let joins;
    let cuts = null;
    const fps = projectFps(document);
    if (!saved && music.length) {
      const maps = await ctx.musicMapsFor(scene).catch(() => ({}));
      if (Object.keys(maps).length) {
        joins = songJoins(scene, maps).filter((join) => join.kind === "jump" || join.kind === "gap" || join.kind === "song change");
        if (joins.length) {
          try { cuts = plateChanges(kinoTimeline(document, scene.id, { fonts: await ctx.fontsFor(document), fps })).map((change) => change.at); } catch { cuts = null; }
        }
      }
    }
    return { lines: heardLines(words, captionWindows(scene)), music: music.sort((a, b) => a.start - b.start), missing, ...(joins ? { joins, cuts, fps } : {}), ...(saved ? { words } : {}) };
  }

  const intentsCall = () => nextOf("notes", { action: "intents", beats: [{ from: 0, to: 5, intent: "<what the viewer should know or feel after this beat>" }] });

  // The viewer packet with the intents in the same call (viewerLook saves them first).
  const viewerWithIntentsCall = (sceneField = {}) => nextOf("look", { mode: "viewer", ...sceneField, beats: [{ from: 0, to: 5, intent: "<what the viewer should know or feel after this beat>" }] });

  // Viewer sheets of `source` at `times` (9 to a sheet, each frame labeled with its time).
  async function sheetsOf(source, list) {
    const out = [];
    for (let index = 0; index < list.length; index += VIEWER_PER_SHEET) {
      const chunk = list.slice(index, index + VIEWER_PER_SHEET);
      out.push((await look.sheetImage(source, { times: chunk, longEdge: VIEWER_TILE, labels: chunk.map((time) => `${time.toFixed(1)}s`) })).png);
    }
    return out;
  }

  // A scene's viewer sheets and heard.txt text (no bar).
  async function viewerSheets(document, scene, prepared) {
    const times = viewerTimes(scene.duration);
    // Every sheet's frames in one render first: each video is decoded once, not once a sheet.
    await look.drawAhead?.(prepared, times, { longEdge: VIEWER_TILE });
    const pngs = await sheetsOf(prepared, times);
    return { pngs, heard: heardText({ duration: scene.duration, sheets: pngs.length, ...(await viewerHeard(scene, document)) }) };
  }

  // Whether the viewer gate asks a new packet of this scene now (intents written, no fix due, no
  // bar): look critique then carries the viewer's sheets too, one helper for both.
  async function viewerJoins(document, state, scene, revision) {
    if (barOf(state.verdicts) || !(state.story?.intents?.[scene.id] ?? wholeIntents(state, scene, revision))) return false;
    const needed = await viewerNeeded(document, state, revision, [scene]);
    return Boolean(needed && !needed.gap.fix && !needed.gap.spoiler);
  }

  async function viewerLook({ record, codes, fonts, scene, state, beats }) {
    const document = record.document;
    const projectId = document.id;
    const sceneName = refName(scene.id, codes);
    // Intents in the same call (look {mode:"viewer", beats}) are saved before the packet is made,
    // so they still come before any viewer watches: one call instead of notes intents + look
    // viewer (the ceiling study's directors were asked both, a/b/c result.md FRICTION).
    let given = null;
    if (beats !== undefined) {
      try { given = { beats: parseIntents(beats, scene.duration), rev: record.revision }; } catch (error) { throw Object.assign(new AgentError("bad_input", error.message), { nextCall: intentsCall() }); }
    }
    const intents = given ?? state.story?.intents?.[scene.id] ?? wholeIntents(state, scene, record.revision);
    if (!intents) throw Object.assign(new AgentError("intents_needed", `Write what each beat of ${sceneName} should leave the viewer knowing or feeling first (notes {action:"intents", beats:[{from, to, intent}]}), before any viewer watches it.`), { nextCall: intentsCall() });
    ctx.noteLive({ sceneId: scene.id, range: [0, scene.duration] }, [{ sceneId: scene.id, range: [0, scene.duration] }]);
    const prepared = await ctx.prepare(document, scene.id, fonts);
    const times = viewerTimes(scene.duration);
    const { pngs, heard: ownHeard } = await viewerSheets(document, scene, prepared);
    let heardWords = ownHeard;
    // With a bar: the bar's frames at the same story points as each of this cut's (same density),
    // blind as cut A or B; which one is the bar changes with the revision (position bias).
    const bar = await barCut(state);
    const barSide = bar ? (record.revision % 2 ? "A" : "B") : null;
    if (bar) {
      const spine = styleContext(state.brief?.style ?? null)?.spine ?? [];
      const barTimes = times.map((time) => barTimeAt(time, { duration: scene.duration, barDuration: bar.duration, spine, barSpine: bar.spine }));
      await look.drawAhead?.(bar.prepared, barTimes, { longEdge: VIEWER_TILE });
      const theirs = await sheetsOf(bar.prepared, barTimes);
      const barHeard = heardText({ duration: bar.duration, sheets: theirs.length, ...(await viewerHeard(bar.scene, bar.document)) });
      const ours = pngs.splice(0);
      pngs.push(...(barSide === "A" ? [...theirs, ...ours] : [...ours, ...theirs]));
      heardWords = barSide === "A" ? `Cut A\n${barHeard}\n\nCut B\n${heardWords}` : `Cut A\n${heardWords}\n\nCut B\n${barHeard}`;
    }
    const half = pngs.length / 2;
    const sheetRange = (from, to) => `${String(from).padStart(2, "0")} to ${String(to).padStart(2, "0")}`;
    // Beside the look images (out/<project>), the folder a subagent may read: a packet kept
    // elsewhere was refused to a sandboxed critic, which had to copy it first.
    const folder = path.join(agentDirectory, "out", encodeURIComponent(projectId), `viewer-${scene.id}-r${record.revision}`);
    const packet = await writePacket(folder, pngs, heardWords);
    const prompt = `Read ${packet.heard}, then the sheets ${folder}/sheet-01.jpg to sheet-${String(pngs.length).padStart(2, "0")}.jpg in order.\n${VIEWER_PROTOCOL}${bar ? `\n${viewerBarProtocol(sheetRange(1, half), sheetRange(half + 1, pngs.length))}` : ""}`;
    const heardShown = heardWords.split("\n");
    const idea = ideaLines(styleContext(state.brief?.style));
    const lines = [
      `viewer packet ${sceneName} rev ${record.revision}: ${plural(pngs.length, "sheet")} of ${VIEWER_PER_SHEET} frames (every 0.5 s) and heard.txt in ${folder}`,
      ...(!bar && critiqueAsks(state, document, scene, record.revision) ? ['The critic asks too: look {mode:"critique"} carries these sheets for one subagent to do both; use it instead.'] : []),
      "Start a fresh subagent that never saw the brief, the plan or this chat, and give it only this prompt:",
      "---", prompt, "---",
      `Then match its answer against your ${intents.beats.length === 1 ? "1 beat's intent" : `${plural(intents.beats.length, "beat")}' intents`} (yourself, or a second fresh agent given the intents and the answer), and record both: notes {action:"viewer", rev:${record.revision}, report:"<its whole answer>", matches:[{beat:1, got:"yes"|"partly"|"no", note}], bugs:[{at, what}]}. A bug is a story problem with its time: confusion, a missed beat, a drag, too much to read.`,
      // The idea and signature, for the match only (never in the viewer's packet).
      ...(idea.length ? [`Match it against the idea too (did its "moment you cared most" land on the signature?): ${idea.join(" · ")}`] : []),
      "heard.txt:", ...heardShown.slice(0, 40), ...(heardShown.length > 40 ? [`... ${heardShown.length - 40} more lines in heard.txt`] : []),
    ];
    return ctx.done(projectId, { text: lines.join("\n"),
      nextCall: nextOf("notes", { action: "viewer", rev: record.revision, report: "<the fresh viewer's whole answer>", matches: intents.beats.map((_, index) => ({ beat: index + 1, got: "<yes|partly|no>", note: "<what its answer shows>" })), bugs: [] }),
      data: { rev: record.revision, mode: "viewer", folder, sheets: packet.sheets, heard: packet.heard, prompt } },
    { change(draft) {
      draft.story ??= {};
      const at = now();
      // Intents sent with this call, or the whole-scene beat of a video with no brief, are saved
      // at the packet's own time (viewerReport refuses intents newer than the packet).
      if (given || !draft.story.intents?.[scene.id]) draft.story.intents = { ...(draft.story.intents ?? {}), [scene.id]: { ...intents, at } };
      const kept = (draft.story.packets ?? []).filter((entry) => !(entry.rev === record.revision && entry.sceneId === scene.id));
      draft.story.packets = [...kept, { rev: record.revision, sceneId: scene.id, at, ...(barSide ? { barSide } : {}) }].slice(-6);
    } });
  }

  // A video with no brief (built by direct edits) owes no brief-only steps: its viewer matches
  // one beat, the whole scene, instead of intents the agent writes first. null with a brief.
  function wholeIntents(state, scene, revision) {
    if (hasBrief(state.brief)) return null;
    return { beats: [{ from: 0, to: scene.duration, intent: "the whole video (no brief: what does it leave you knowing or feeling?)" }], rev: revision, whole: true };
  }

  // notes {action:"intents", scene?, beats:[{from, to, intent}]}: what each beat should leave the
  // viewer knowing or feeling, written before any viewer report.
  async function notesIntents(record, input, codes) {
    const state = await agentState.read(record.document.id);
    const scene = ctx.sceneFor(record.document, codes, input.scene, state.focus);
    let beats;
    try { beats = parseIntents(input.beats, scene.duration); } catch (error) { throw Object.assign(new AgentError("bad_input", error.message), { nextCall: intentsCall() }); }
    const sceneField = record.document.scenes.length > 1 ? { scene: refName(scene.id, codes) } : {};
    return ctx.done(record.document.id, { text: `intents saved for ${refName(scene.id, codes)}: ${beats.map((beat, index) => `${index + 1}. ${beat.from}-${beat.to}s`).join(" · ")}. look {mode:"viewer"} makes the packet a fresh viewer watches.`,
      nextCall: nextOf("look", { mode: "viewer", ...sceneField }), data: { beats } },
    { change(draft) {
      draft.story ??= {};
      draft.story.intents = { ...(draft.story.intents ?? {}), [scene.id]: { beats, rev: record.revision, at: now() } };
    } });
  }

  // notes {action:"viewer", rev, report, matches, bugs}: a fresh viewer's report on a packet of
  // rev, matched against the intents saved before that packet.
  async function notesViewer(record, input, codes) {
    const state = await agentState.read(record.document.id);
    const scene = ctx.sceneFor(record.document, codes, input.scene, state.focus);
    const report = viewerReport(state, scene, refName(scene.id, codes), input);
    const nextCall = report.bugs.length || report.warns.length ? STATUS_CALL : nextOf("render", { action: "start", quality: "final", wait: true });
    return ctx.done(record.document.id, { text: report.text, nextCall, data: report.data }, { change: report.change });
  }

  // A viewer's report on the rev `input.rev` packet (look viewer, or look critique carrying it),
  // matched against the intents saved before it: {entry, bugs, warns, text, data, change}.
  // `again` names the next packet's look mode.
  function viewerReport(state, scene, sceneName, input, again = "viewer") {
    const intents = state.story?.intents?.[scene.id];
    if (!intents) throw Object.assign(new AgentError("intents_needed", `${sceneName} has no intents: write them before any viewer watches (notes {action:"intents", beats}).`), { nextCall: intentsCall() });
    const rev = Number(input.rev);
    const packet = (state.story?.packets ?? []).find((entry) => entry.rev === rev && entry.sceneId === scene.id);
    if (!packet) throw Object.assign(new AgentError("bad_input", `There is no viewer packet of ${sceneName} at rev ${input.rev ?? "?"}: rev is the revision look {mode:"viewer"} made the packet of.`), { nextCall: nextOf("look", { mode: "viewer" }) });
    if (intents.at > packet.at) throw Object.assign(new AgentError("bad_input", `The intents changed after the rev ${rev} packet was made: make a new packet (look {mode:"${again}"}) and give it to a new fresh viewer.`), { nextCall: nextOf("look", { mode: again }) });
    let parsed;
    try { parsed = parseViewer(input, intents.beats, scene.duration, { bar: Boolean(packet.barSide) }); } catch (error) { throw new AgentError("bad_input", error.message); }
    if (parsed.prefer) parsed.prefer.bar = parsed.prefer.cut === packet.barSide;
    const entry = { rev, sceneId: scene.id, ...parsed, at: now() };
    const all = openStoryBugs(entry, intents.beats);
    const bugs = all.filter((bug) => !bug.warn);
    // The keep-watching dips and long drags: open story bugs at warning level (no render hold).
    const warns = all.filter((bug) => bug.warn);
    const miss = directionMiss(entry, signatureRanges(state.brief?.style));
    const count = (got) => parsed.matches.filter((match) => match.got === got).length;
    const scores = parsed.scores ? ` · keep ${parsed.scores.start}/${parsed.scores.middle}/${parsed.scores.end}` : "";
    const head = `viewer report saved for ${sceneName} rev ${rev}: beats yes ${count("yes")} · partly ${count("partly")} · no ${count("no")}${scores}`;
    const warnText = [...warns.map((bug) => `  warn @${bug.at}s ${bug.what}`), ...(miss ? [`  ${miss}`] : [])];
    const later = warnText.length ? `\nStory warnings (fix before the final render; they hold nothing):\n${warnText.join("\n")}` : "";
    const round = viewerRounds({ viewers: [...(state.story?.viewers ?? []), entry] }, scene.id);
    const after = round >= VIEWER_ROUNDS
      ? `Fix them (${SHOW_FIRST}); this was viewer round ${round} of ${VIEWER_ROUNDS}, so no new viewer is asked for: after an edit for them a final render no longer waits on them (a cut changed over ${VIEWER_RECENT} revisions is watched again).`
      : `Fix them (${SHOW_FIRST}), then one new packet (look {mode:"${again}"}, round ${round + 1} of ${VIEWER_ROUNDS}) for a new fresh viewer; a final render waits until then.`;
    const text = bugs.length
      ? `${head}; ${plural(bugs.length, "open story bug")}:\n${bugs.map((bug) => `  @${bug.at}s ${bug.what}`).join("\n")}\n${after}${later}`
      : `${head}; no open story bugs.${later || " A final render may go ahead."}`;
    return { entry, bugs, warns, text, data: { rev, bugs, ...(warns.length ? { warnings: warns } : {}), ...(miss ? { miss } : {}) },
      change(draft) {
        draft.story ??= {};
        draft.story.viewers = [...(draft.story.viewers ?? []), entry].slice(-10);
      } };
  }

  // Whether a scene tells something a viewer test can check: footage, or a voice with words.
  async function hasFootageOrSpeech(scene, document) {
    for (const layer of scene.layers) {
      if (!layer.src || layer.enabled === false) continue;
      if (layer.type === "video") return true;
      if (layer.type !== "audio") continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      if (await ctx.isMusicFile(file)) continue;
      const transcript = transcripts.saved ? await transcripts.saved(file, document, layer).catch(() => null) : null;
      if ((transcript?.words?.length ?? 0) >= 3) return true;
    }
    return false;
  }

  // The first scene a final render would hold for a viewer pass: {scene, gap} or null. Short
  // scenes, scenes without footage or speech, cut-short renders and waived scenes go ahead.
  async function viewerNeeded(document, state, revision, scenes, options = {}) {
    const waivers = document.checkWaivers ?? [];
    for (const scene of scenes) {
      if (scene.duration < VIEWER_UNDER) continue;
      if (Number.isFinite(options?.duration) && options.duration < scene.duration - 0.01) continue;
      if (waivers.some((waiver) => waiver.code === VIEWER_WAIVER && (waiver.target === "*" || waiver.target === scene.id))) continue;
      if (!(await hasFootageOrSpeech(scene, document))) continue;
      // A caption before the last beat that names what the ending reveals is a story bug too,
      // unless the voice says those words then (a speech caption) or it is waived.
      const spoilers = await spoilersOf(scene, document, state, waivers);
      if (spoilers.length) return { scene, gap: { why: `the caption "${spoilers[0].text.slice(0, 60)}" at ${spoilers[0].start} s gives away the ending (${spoilers[0].words.slice(0, 3).join(", ")}) before its last beat`, bugs: spoilers.map((spoiler) => ({ at: spoiler.start, layer: spoiler.id, what: `caption spoils the ending (${spoiler.words.join(", ")}): show it instead, or say less` })), spoiler: true }, intents: true };
      const gap = viewerGap(state.story, scene.id, revision);
      if (gap) return { scene, gap, intents: Boolean(state.story?.intents?.[scene.id] ?? wholeIntents(state, scene, revision)) };
    }
    return null;
  }

  // Captions that spoil the ending (viewer.mjs captionSpoilers), with saved transcripts read only
  // when one is flagged. A scene or caption waived with code "spoiler" is skipped.
  async function spoilersOf(scene, document, state, waivers) {
    const skip = waivers.filter((waiver) => waiver.code === SPOILER_WAIVER).map((waiver) => waiver.target);
    if (skip.includes("*") || skip.includes(scene.id)) return [];
    const beats = state.story?.intents?.[scene.id]?.beats;
    if (!captionSpoilers(scene, beats, { waived: skip }).length) return [];
    const { words } = await viewerHeard(scene, document, { saved: true });
    return captionSpoilers(scene, beats, { heard: words, waived: skip });
  }

  // The viewer gate: a final render of a video 15 s or longer with footage or speech waits for a
  // fresh viewer's report on a recent revision with no open story bugs. Calls the person made or
  // allowed in the app go ahead, like the review gate.
  async function refuseWithoutViewer(record, scenes, { codes, format, options }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you" || isStillFormat(format)) return;
    const state = await agentState.read(record.document.id);
    const needed = await viewerNeeded(record.document, state, record.revision, scenes, options);
    if (!needed) return;
    const name = refName(needed.scene.id, codes);
    const sceneField = record.document.scenes.length > 1 ? { scene: name } : {};
    const skip = "A draft render is allowed now.";
    if (needed.gap.spoiler) {
      const caption = refName(needed.gap.bugs[0].layer, codes);
      throw Object.assign(new AgentError("viewer_needed", `${name}: ${needed.gap.why}. Fix the caption (show it, or leave out the ending's words); the check runs again on the next render.`, { next: `edit ${caption} at ${needed.gap.bugs[0].at} s.` }),
        { nextCall: viewerFixCall(needed.gap) });
    }
    if (needed.gap.fix) throw Object.assign(new AgentError("viewer_needed", `${name}: ${needed.gap.why}. Fix them first; ${needed.gap.last ? `that was viewer round ${VIEWER_ROUNDS}, so after the edit nothing waits on them` : "a new viewer watches the changed cut"}.`, { next: `edit the cut at those times${needed.gap.last ? "" : ', then look {mode:"viewer"}'}. ${skip}` }),
      { nextCall: viewerFixCall(needed.gap) });
    // The critic asks too: look critique carries the viewer's sheets, one subagent for both.
    const joined = needed.intents && !barOf(state.verdicts) && critiqueAsks(state, record.document, needed.scene, record.revision);
    const asks = joined ? 'look {mode:"critique"} (it carries the viewer\'s sheets too)' : 'look {mode:"viewer"}';
    throw Object.assign(new AgentError("viewer_needed", `${name}: ${needed.gap.why}. A final render needs a fresh viewer's report (${asks}, then notes {action:"${joined ? "critique" : "viewer"}"}) with no open story bugs.`, {
      next: `${needed.intents ? "" : "send your beats' intents with it (look {mode:\"viewer\", beats:[{from, to, intent}]}), "}${asks} and give its prompt to one fresh subagent. ${skip}`,
    }), { nextCall: !needed.intents ? viewerWithIntentsCall(sceneField) : joined ? critiqueCall(sceneField) : nextOf("look", { mode: "viewer", ...sceneField }) });
  }

  // The fix a viewer's open story bug asks for, before another viewer watches.
  function viewerFixCall(gap) {
    const bug = gap.bugs[0];
    return nextOf("edit", { ops: [`<${gap.spoiler ? "show it, or leave the ending's words out of the caption" : "show it, a caption last"}: @${bug.at}s ${String(bug.what).slice(0, 140)}>`] });
  }

  // ---- the fresh-eyes critic (critique.mjs) -------------------------------------------------
  // look {mode:"critique"} writes the packet a fresh critic reads (packet.txt and the pages);
  // notes {action:"critique", rev, lines} records its P0/P1/P2 lines; a final render waits while
  // the latest round has a P0 (refuseOpenCritique). kino never calls a model itself.
  const CRITIQUE_FRAMES = 9;

 // frames on a page, like a viewer sheet
  const CRITIQUE_SEAMS = 4;

 // cuts on a seam page
  const critiqueWaived = (document, sceneId) => (document.checkWaivers ?? []).some((waiver) => waiver.code === CRITIQUE_WAIVER && (waiver.target === "*" || waiver.target === sceneId));

  const critiqueCall = (fields = {}) => nextOf("look", { mode: "critique", ...fields });

  // After the last critic round the open lines go to the person: the critique stop (stops.mjs).
  const critiqueStopCall = () => nextOf("notes", { action: "checkpoint", id: "critique" });

  // What a critic line is judged against now (critique.mjs staleReason): the scene's length and layer ids.
  const critiqueNow = (document, sceneId) => {
    const scene = document.scenes.find((entry) => entry.id === sceneId);
    return scene ? { duration: scene.duration, ids: new Set((scene.layers ?? []).map((layer) => layer.id)) } : null;
  };

  // The pictures on screen at `at` (seconds) in a scene, [{id, name}]: video shots and images (a
  // product promo's screenshot is its shot; an image with no Play range counts for the whole scene).
  // Saved with each critic line so a line about a picture deleted since is dropped, not held open.
  const shotsAt = (scene, at) => (scene?.layers ?? []).filter((layer) => (layer.type === "video" || layer.type === "image") && layer.enabled !== false && layer.visible !== false)
    .filter((layer) => { const range = mediaPlaybackRange(layer, scene.duration); return range && range.start <= at + 1e-6 && at < range.end - 1e-6; })
    .map((layer) => ({ id: layer.id, name: layer.name ?? layer.id }));

  // A scene's open P0 lines as they stand now, or null: none, waived, about something deleted since,
  // or answered by the person at the critique stop (kept, or a fix they asked for that an edit since has made).
  function critiqueStanding(state, document, sceneId, revision) {
    if (critiqueWaived(document, sceneId)) return null;
    const open = openCritique(critiqueOf(state, sceneId), critiqueNow(document, sceneId));
    const call = personCall(state, sceneId, open);
    if (!open || (call && (!call.fix || revision > call.rev))) return null;
    return { ...open, call };
  }

  // Whether the critic gate asks a new packet of this scene now: a real edit's first round, or a
  // re-read of P0s an edit since has fixed (rounds left, no person's call).
  function critiqueAsks(state, document, scene, revision) {
    if (critiqueWaived(document, scene.id)) return false;
    const open = critiqueStanding(state, document, scene.id, revision);
    if (open) return !open.call && open.rounds < CRITIQUE_ROUNDS && open.rev < revision;
    return critiqueWanted(scene, critiqueOf(state, scene.id)) && realEdit(state, videoFacts(document));
  }

  // What notes checkpoint {id:"critique"} asks: the first scene whose last critic round left lines
  // that would cut a designed moment the person has not answered ({sceneId, scene, rev, lines}), or null.
  async function critiqueToAsk(record) {
    const state = await agentState.read(record.document.id);
    const codes = await ctx.syncCodes(record.document.id, record.document);
    // Open P0s are a fix list (they ride on the final render's receipt), never the person's stop:
    // only a critic's line that would delete or shrink a designed moment is the person's call.
    for (const scene of record.document.scenes) {
      if (critiqueWaived(record.document, scene.id)) continue;
      const asks = critiqueQuestions(critiqueOf(state, scene.id), critiqueNow(record.document, scene.id));
      if (asks && !personCall(state, scene.id, asks)) return { sceneId: scene.id, scene: refName(scene.id, codes), rev: asks.rev, lines: asks.lines.map(lineText), question: true, ideas: critiqueIdeas(state, scene.id) };
    }
    return null;
  }

  // The latest round's UP lines (ideas that would raise the edit), as text for the critique stop.
  function critiqueIdeas(state, sceneId) {
    const record = critiqueOf(state, sceneId);
    return upLines((record.last ?? record.rounds.at(-1))?.lines ?? []).map(lineText);
  }

  // A page of a packet look {mode:"critique"} already wrote (same rev and stretch), or null.
  async function savedCritiquePage(folder, page) {
    const names = await readdir(folder).catch(() => []);
    // heard.txt: a viewer-carrying packet whose packet.txt is still held back.
    if (!names.includes("packet.txt") && !names.includes("heard.txt")) return null;
    const sheets = names.filter((name) => /^sheet-\d+\.jpg$/.test(name)).sort();
    if (!sheets.length) return null;
    const number = Math.min(Math.max(1, page), sheets.length);
    const file = path.join(folder, sheets[number - 1]);
    return { number, file, count: sheets.length, data: await readFile(file) };
  }

  // A critique packet's folder (whole scene unless a stretch).
  const critiqueFolder = (projectId, sceneId, rev, stretch = "") => path.join(agentDirectory, "out", encodeURIComponent(projectId), `critique-${sceneId}-r${rev}${stretch}`);

  // Where a viewer-carrying packet keeps packet.txt (the brief) until the helper's viewer part is
  // in viewer.txt: outside the folder, so that part is written before the brief can be read.
  const heldPacket = (folder) => path.join(agentDirectory, "held", `${encodeURIComponent(path.relative(path.join(agentDirectory, "out"), folder))}.txt`);

  const holding = new Map();

  // Moves the held packet.txt into the folder once viewer.txt has words; true when it is there.
  async function releasePacket(folder) {
    const report = await readFile(path.join(folder, "viewer.txt"), "utf8").catch(() => "");
    if (!report.trim()) return false;
    await rename(heldPacket(folder), path.join(folder, "packet.txt")).catch(() => {});
    return access(path.join(folder, "packet.txt")).then(() => true, () => false);
  }

  function holdPacket(folder) {
    clearInterval(holding.get(folder));
    const until = Date.now() + 3 * 3600_000;
    let busy = false;
    const timer = setInterval(async () => {
      if (busy) return;
      busy = true;
      const free = await releasePacket(folder).catch(() => false);
      busy = false;
      if (free || Date.now() > until) { clearInterval(timer); holding.delete(folder); }
    }, 250);
    timer.unref?.();
    holding.set(folder, timer);
  }

  // The direction a critic judges by: the story spine and style bible, else the brief's lines.
  function critiqueDirection(brief) {
    const spec = brief?.style ?? null;
    const context = styleContext(spec);
    // The idea and its signature first: the critic judges the edit against its own idea.
    const lines = [...ideaLines(context)];
    if (context?.spine?.length) {
      lines.push("Story spine (each beat's purpose):");
      for (const beat of context.spine) lines.push(`  ${beat.role} ${beat.from}-${beat.to}s: ${beat.purpose ?? ""}${beat.uses?.length ? ` (uses ${beat.uses.join(", ")})` : ""}`);
    } else {
      lines.push("Brief (no story spine yet):");
      for (const [key, field] of Object.entries(brief?.fields ?? {}).slice(0, 8)) {
        const value = typeof field?.text === "string" ? field.text : typeof field === "string" ? field : null;
        if (value) lines.push(`  ${key}: ${value.slice(0, 200)}`);
      }
      if (lines.length === 1) lines.push("  (no brief saved)");
    }
    if (spec?.fonts) lines.push(`Fonts by role: ${Object.entries(spec.fonts).map(([role, font]) => `${role} ${font?.family ?? "?"}${font?.size ? ` ${font.size}` : ""}`).join(" · ")}`);
    if (spec?.accent?.color) lines.push(`Accent: ${spec.accent.color}${spec.accent.share != null ? ` on at most ${Math.round(spec.accent.share * 100)}% of the frame` : ""}`);
    if (spec?.moves?.length) lines.push(`Named moves: ${spec.moves.map((move) => `${move.tag} (${move.where ?? "anywhere"})`).join(" · ")}`);
    if (context?.wants.length || context?.avoids.length) lines.push(`Style: wants ${context.wants.join(", ") || "-"} · avoids ${context.avoids.join(", ") || "-"}`);
    if (context?.rejected.length) lines.push(`Rejected by the person (must not appear): ${context.rejected.map((text) => `"${text}"`).join(", ")}`);
    return { lines, spine: context?.spine ?? [] };
  }

  async function critiqueLook(input, { record, codes, fonts, scene, state }) {
    const document = record.document;
    const projectId = document.id;
    const sceneName = refName(scene.id, codes);
    const sceneField = document.scenes.length > 1 ? { scene: sceneName } : {};
    const kept = critiqueOf(state, scene.id);
    if (kept.rounds.length >= CRITIQUE_ROUNDS && !kept.rounds.some((round) => round.rev === record.revision)) {
      // Open lines the person already answered (a fix still to make, or kept) are not asked again.
      // One round is the critic's (CRITIQUE_ROUNDS): its open lines are a fix list, never a gate.
      const open = critiqueStanding(state, document, scene.id, record.revision);
      throw Object.assign(new AgentError("critique_rounds", `${sceneName} had its critic round (${plural(CRITIQUE_ROUNDS, "round")} a story); another is not asked for. ${open ? `Its open lines are a fix list: ${open.lines.slice(0, 3).map(lineText).join(" | ")}` : "Nothing it found is still open."} The final render does not wait on them; its receipt lists what is open.`, {
        next: open ? "Make the fixes you agree with, then render final." : "Go on to the final render.",
      }), { nextCall: open ? nextOf("edit", { ops: [`<the edit for: ${open.lines[0].change}>`] }) : ctx.FINAL_CALL });
    }
    const range = input.from != null || input.to != null ? ctx.stretchBounds(input, scene) : { from: 0, to: scene.duration };
    const inRange = (time) => time >= range.from - 1e-6 && time <= range.to + 1e-6;
    const whole = range.from <= 1e-6 && range.to >= scene.duration - 1e-6;
    // Beside the look images, so a sandboxed critic subagent can read it (as the viewer packet).
    const folder = critiqueFolder(projectId, scene.id, record.revision, whole ? "" : `-${sec(range.from)}-${sec(range.to)}`);
    // page:n of a packet made at this rev: the saved page, not every page drawn again.
    const saved = input.page != null && kept.packets.some((packet) => packet.rev === record.revision) ? await savedCritiquePage(folder, input.page) : null;
    if (saved) {
      return ctx.done(projectId, { text: `critique packet ${sceneName} rev ${record.revision}: page ${saved.number} of ${saved.count} (saved) in ${folder}\nimage ${saved.file}`,
        images: [{ path: saved.file, mime: "image/jpeg", data: input.inline === false ? undefined : saved.data.toString("base64") }],
        nextCall: nextOf("notes", { action: "critique", rev: record.revision, lines: ["<the critic's lines, as it wrote them>"], ...sceneField }),
        data: { rev: record.revision, mode: "critique", folder, page: saved.number, pages: saved.count } });
    }
    ctx.noteLive({ sceneId: scene.id, range: [range.from, range.to] }, [{ sceneId: scene.id, range: [range.from, range.to] }]);
    const direction = critiqueDirection(state.brief);
    const notesOpen = (state.notes ?? []).filter((note) => note.status !== "resolved").slice(-12);
    const { findings, ask: askPoint } = await ctx.findingsFor(document, { fonts, codes, sceneId: scene.id, pixels: false });
    // What the ask points to and which shot shows it, as the check judged it: the critic weighs notes against it.
    if (askPoint) direction.lines.push(askPoint.replace(/^Your ask/, "The ask").replace("what you asked for", "what the person asked for"));
    const briefTier = findings.filter((finding) => !finding.waived && (finding.severity === "error" || BRIEF_RULES.has(finding.rule)));
    const { listed } = triageFindings(briefTier.filter((finding) => finding.at == null || inRange(finding.at)), 12);
    const { text: trace } = await ctx.motionLook(range, { document, codes, fonts, scene });
    // The pages: seams across each cut (footage cuts and full-frame plate changes), then the
    // frames around each finding and each beat boundary.
    const prepared = await ctx.prepare(document, scene.id, fonts);
    const footageCuts = (await ctx.shotsOf(prepared.scene)).shots.slice(1).map((shot) => shot.start);
    const cutTimes = [];
    for (const time of [...footageCuts, ...(await ctx.reviewPlateCuts(document, scene.id, fonts, record.revision))].sort((a, b) => a - b))
      if (inRange(time) && !cutTimes.some((other) => Math.abs(other - time) <= SEAM_MERGE + 1e-6)) cutTimes.push(sec(time));
    const seams = cutTimes.slice(0, 24).map((time, index) => ({ n: index + 1, time }));
    const moments = critiqueTimes({ findings: listed, spine: direction.spine, duration: scene.duration }).filter((entry) => inRange(entry.time)).slice(0, 36);
    // When the viewer gate asks too, its sheets (a frame every 0.5 s) and heard.txt come first, for
    // the same helper; the moments are then frames on those sheets, not pages of their own.
    const viewer = whole && await viewerJoins(document, state, scene, record.revision) ? await viewerSheets(document, scene, prepared) : null;
    const intents = viewer ? state.story?.intents?.[scene.id] ?? null : null;
    const first = viewer ? viewer.pngs.length : 0;
    const sheetName = (number) => `sheet-${String(number).padStart(2, "0")}.jpg`;
    const viewerTimeList = viewer ? viewerTimes(scene.duration) : [];
    // Where a moment is on the viewer sheets: the nearest frame ("sheet 3 frame 5").
    const viewerFrame = (time) => {
      const index = viewerTimeList.reduce((best, at, n) => (Math.abs(at - time) < Math.abs(viewerTimeList[best] - time) ? n : best), 0);
      return `sheet ${Math.floor(index / VIEWER_PER_SHEET) + 1} frame ${(index % VIEWER_PER_SHEET) + 1}`;
    };
    // The seam rows' frames in one render, then the moments' (another size): each video is
    // decoded once for all the pages, not once a page.
    await look.drawAhead?.(prepared, seams, { seams: true });
    if (!viewer) await look.drawAhead?.(prepared, moments.map((entry) => entry.time), { longEdge: VIEWER_TILE });
    const pages = [];
    for (let index = 0; index < seams.length; index += CRITIQUE_SEAMS) {
      const chunk = seams.slice(index, index + CRITIQUE_SEAMS);
      pages.push({ png: (await look.seamImage(prepared, chunk)).png, about: `seams, a row a cut, frames at ${SEAM_OFFSETS.join(" ")} s across it: cut ${chunk.map((seam) => `${seam.n} @${seam.time}s`).join(", ")}`,
        ask: "After each cut, does the eye know where to look? Does the brightness hold across it (no accidental flash or dip; a planned flash on a hit is fine)? Does anything pop, jump or vanish?" });
    }
    for (let index = 0; !viewer && index < moments.length; index += CRITIQUE_FRAMES) {
      const chunk = moments.slice(index, index + CRITIQUE_FRAMES);
      const beats = direction.spine.filter((beat) => chunk.some((entry) => entry.time >= beat.from - 0.3 && entry.time <= beat.to + 0.3));
      pages.push({ png: (await look.sheetImage(prepared, { times: chunk.map((entry) => entry.time), longEdge: VIEWER_TILE, labels: chunk.map((entry) => `${entry.time}s ${entry.why}`.slice(0, 44)) })).png,
        about: `frames: ${chunk.map((entry) => `${entry.time}s (${entry.why})`).join(", ")}`,
        ask: `Does any element hang at the frame edge? Can every text be read? Does each beat do its purpose${beats.length ? ` (${beats.map((beat) => `${beat.role}: ${beat.purpose ?? "?"}`).join("; ")})` : ""}?` });
    }
    if (!pages.length && !viewer) pages.push({ png: (await look.sheetImage(prepared, { times: evenTimes(range.from, range.to, CRITIQUE_FRAMES), longEdge: VIEWER_TILE })).png, about: "frames spread over the stretch", ask: "Does the eye know where to look? Can every text be read?" });
    // The bar first (bar.mjs): this cut and the person's best earlier cut at the same story points.
    const bar = whole ? await barCut(state) : null;
    if (bar) {
      const { pairs, ours, theirs } = await barPages(prepared, scene, direction.spine, bar);
      pages.unshift({ png: ours, about: `THIS CUT at the story points: ${pairs.map((pair) => `${pair.why} ${pair.at}s`).join(", ")}`, ask: "Compare it with the next page, frame by frame." },
        { png: theirs, about: `THE BAR (${bar.name} rev ${bar.verdict.rev}, ${sec(bar.duration)} s) at the same points: ${pairs.map((pair) => `${pair.barAt}s`).join(", ")}`, ask: "Which cut is better at each point, and why, specifically (captions, cut timing, devices, title and end card)?" });
    }
    const packet = [
      `Video ${sceneName}, ${sec(scene.duration)} s, ${scene.width}x${scene.height}; this packet covers ${sec(range.from)}-${sec(range.to)}s at rev ${record.revision} (critic round ${Math.min(kept.rounds.length + 1, CRITIQUE_ROUNDS)} of ${CRITIQUE_ROUNDS}).`,
      ...direction.lines,
      ...anchorLines(state.verdicts),
      notesOpen.length ? "The person's open notes:" : "The person's open notes: none",
      ...notesOpen.map((note) => `  ${note.time != null ? `@${note.time}s ` : ""}"${note.text.slice(0, 200)}"`),
      listed.length ? "Gates and findings about the brief (kino's checks):" : "Gates and findings about the brief: none open",
      ...listed.map((finding) => `  ${finding.at != null ? `t=${finding.at}` : "whole"} ${finding.severity === "error" ? "GATE" : "brief"} ${finding.rule} ${finding.ref}: ${String(finding.message ?? "").slice(0, 160)}`),
      "Pages (read in order; answer each page's questions):",
      ...pages.map((page, index) => `  page ${first + index + 1} = ${sheetName(first + index + 1)}: ${page.about}\n    ${page.ask}`),
      ...(viewer && moments.length ? [`Moments, on the viewer sheets (${sheetName(1)} to ${sheetName(first)}): ${moments.map((entry) => `${entry.time}s (${entry.why}) ${viewerFrame(entry.time)}`).join(", ")}`,
        `    Does any element hang at the frame edge? Can every text be read? Does each beat do its purpose${direction.spine.length ? ` (${direction.spine.map((beat) => `${beat.role}: ${beat.purpose ?? "?"}`).join("; ")})` : ""}?`] : []),
      "Motion trace (from the model, 0.5 s a line):",
      trace,
    ].join("\n");
    const all = [...(viewer?.pngs ?? []), ...pages.map((page) => page.png)];
    const written = await writePacket(folder, all, packet, "packet.txt");
    const heardFile = viewer ? path.join(folder, "heard.txt") : null;
    if (viewer) {
      await writeFile(heardFile, `${viewer.heard}\n`, { mode: 0o600 });
      // packet.txt waits outside until the helper writes viewer.txt (holdPacket).
      await mkdir(path.dirname(heldPacket(folder)), { recursive: true, mode: 0o700 });
      await rename(written.heard, heldPacket(folder));
      holdPacket(folder);
    }
    // The first critic page is shown (a viewer sheet when there is none).
    const pageNumber = Math.min(Math.max(1, input.page ?? (pages.length ? first + 1 : 1)), all.length);
    const file = await look.save(projectId, "critique", all[pageNumber - 1]);
    const images = [{ path: file, mime: "image/png", data: input.inline === false ? undefined : all[pageNumber - 1].toString("base64") }];
    const critic = `${bar ? `${BAR_PROTOCOL}\n` : ""}${critiqueProtocol({ subject: isSubjectEdit(state, videoFacts(record.document)) })}`;
    const viewerFile = path.join(folder, "viewer.txt");
    const prompt = viewer
      ? `Two parts. Part 1, the viewer: read ${heardFile}, then ${folder}/${sheetName(1)} to ${sheetName(first)}.\n${VIEWER_PROTOCOL}\nWrite that report, whole, to ${viewerFile}. Only then does packet.txt appear beside it (if not yet, wait a second).\nPart 2, the critic: read ${written.heard}${pages.length ? `, then ${sheetName(first + 1)} to ${sheetName(all.length)}` : ""}.\n${critic}\nYour answer is part 2's lines only. If you cannot write files, answer with part 1 only.`
      : `Read ${written.heard}, then ${folder}/sheet-01.jpg to ${sheetName(all.length)} in order.\n${critic}`;
    const shown = packet.split("\n");
    const idea = viewer ? ideaLines(styleContext(state.brief?.style)) : [];
    const record_ = viewer
      ? [`Then read ${viewerFile} (its part 1) and record both in one call: notes {action:"critique", rev:${record.revision}, lines:[its answer], matches:[{beat, got:"yes"|"partly"|"no", note}], bugs:[{at, what}]}; kino takes the report from viewer.txt.${intents?.beats?.length ? ` Match it against your ${plural(intents.beats.length, "beat")}' intents yourself.` : ""} Its P0s and story bugs are a fix list; the final render does not wait on them. Answered part 1 only: notes {action:"critique", rev:${record.revision}, report:"<its answer>"}.`,
        ...(idea.length ? [`Match it against the idea too (did its "moment you cared most" land on the signature?): ${idea.join(" · ")}`] : [])]
      : [`Then record its lines as they came: notes {action:"critique", rev:${record.revision}, lines:["P0 t=..."]}. One round: its P0s are a fix list, and the final render does not wait on them.`];
    const lines = [
      `critique packet ${sceneName} rev ${record.revision}: ${viewer ? `the viewer's ${plural(first, "sheet")} and heard.txt, then ` : ""}${plural(pages.length, "page")} (${plural(seams.length, "seam")}, ${plural(moments.length, "moment")}) and packet.txt in ${folder}; page ${pageNumber} shown${all.length > 1 ? `, look {mode:"critique", page} for others` : ""}`,
      "Start one fresh subagent that never saw this chat; give it only this prompt:", "---", prompt, "---",
      ...record_,
      "packet.txt:", ...shown.slice(0, 40), ...(shown.length > 40 ? [`... ${shown.length - 40} more lines in packet.txt`] : []),
      `image ${file}`,
    ];
    const viewerFields = viewer ? { matches: intents.beats.map((_, index) => ({ beat: index + 1, got: "<yes|partly|no>", note: "<what its answer shows>" })), bugs: [] } : {};
    return ctx.done(projectId, { text: lines.join("\n"), images,
      nextCall: nextOf("notes", { action: "critique", rev: record.revision, lines: ["<the critic's lines, as it wrote them>"], ...viewerFields, ...sceneField }),
      data: { rev: record.revision, mode: "critique", folder, packet: written.heard, pages: written.sheets, page: pageNumber, seams: seams.length, moments: moments.length, prompt, ...(viewer ? { viewer: { sheets: first, heard: heardFile } } : {}) } },
    { change(draft) {
      draft.critique ??= {};
      const entry = draft.critique[scene.id] ?? { packets: [], rounds: [] };
      entry.packets = [...entry.packets.filter((item) => item.rev !== record.revision), { rev: record.revision, at: now(), ...(bar ? { bar: true } : {}), ...(viewer ? { viewer: true, sheets: all.length } : {}) }].slice(-4);
      draft.critique[scene.id] = entry;
      if (!viewer) return;
      // The viewer's packet too, so notes viewer accepts this rev as well.
      draft.story ??= {};
      const kept = (draft.story.packets ?? []).filter((item) => !(item.rev === record.revision && item.sceneId === scene.id));
      draft.story.packets = [...kept, { rev: record.revision, sceneId: scene.id, at: now(), critique: true }].slice(-6);
    } });
  }

  // notes {action:"critique", rev, lines}: a fresh critic's lines on the rev-`rev` packet.
  async function notesCritique(record, input, codes) {
    const state = await agentState.read(record.document.id);
    const scene = ctx.sceneFor(record.document, codes, input.scene, state.focus);
    const sceneName = refName(scene.id, codes);
    const sceneField = record.document.scenes.length > 1 ? { scene: sceneName } : {};
    const kept = critiqueOf(state, scene.id);
    const rev = Number(input.rev);
    if (!kept.packets.some((packet) => packet.rev === rev))
      throw Object.assign(new AgentError("bad_input", `There is no critique packet of ${sceneName} at rev ${input.rev ?? "?"}: rev is the revision look {mode:"critique"} made the packet of.`), { nextCall: critiqueCall(sceneField) });
    const last = kept.last ?? kept.rounds.at(-1);
    if (last && last.rev >= rev && last.lines.some(blocksRender))
      throw Object.assign(new AgentError("bad_input", `rev ${last.rev}'s critic found P0 lines: fix them, then a new packet (look {mode:"critique"}) for a fresh critic to re-read.`), { nextCall: critiqueCall(sceneField) });
    const rounds = kept.rounds.filter((round) => round.rev !== rev);
    if (rounds.length >= CRITIQUE_ROUNDS) throw Object.assign(new AgentError("critique_rounds", `${sceneName} already had its critic round: its lines are a fix list, and the final render does not wait on them.`), { nextCall: ctx.FINAL_CALL });
    // A packet that carried the viewer's sheets: the helper's viewer part is in viewer.txt.
    const packetEntry = kept.packets.find((packet) => packet.rev === rev);
    const carried = packetEntry?.viewer && !(state.story?.viewers ?? []).some((entry) => entry.rev === rev && entry.sceneId === scene.id);
    const folder = critiqueFolder(record.document.id, scene.id, rev);
    if (carried && input.report != null && input.lines == null) {
      // A helper that could not write files answered part 1 only: save it, free packet.txt.
      await writeFile(path.join(folder, "viewer.txt"), `${String(input.report).trim()}\n`, { mode: 0o600 });
      if (!await releasePacket(folder)) throw new AgentError("bad_input", `The rev ${rev} packet is gone: make a new one (look {mode:"critique"}).`);
      const prompt = `Read ${path.join(folder, "packet.txt")}, then ${folder}/sheet-01.jpg to sheet-${String(packetEntry.sheets ?? 1).padStart(2, "0")}.jpg in order.\n${critiqueProtocol({ subject: isSubjectEdit(state, videoFacts(record.document)) })}`;
      return ctx.done(record.document.id, { text: `viewer part saved for ${sceneName} rev ${rev}; packet.txt is ready. Start one fresh subagent that never saw this chat; give it only this prompt:\n---\n${prompt}\n---\nThen record: notes {action:"critique", rev:${rev}, lines:[its answer], matches, bugs}.`,
        nextCall: nextOf("notes", { action: "critique", rev, lines: ["<the critic's lines, as it wrote them>"], matches: [{ beat: 1, got: "<yes|partly|no>", note: "<what it shows>" }], bugs: [], ...sceneField }), data: { rev, prompt } });
    }
    const fileReport = carried ? (await readFile(path.join(folder, "viewer.txt"), "utf8").catch(() => "")).trim() : "";
    let parsed;
    const moves = (Array.isArray(state.brief?.style?.moves) ? state.brief.style.moves : []).map((move) => move?.tag).filter(Boolean);
    const signatures = signatureRanges(state.brief?.style);
    const packetDocument = rev === record.revision ? record.document : await store.getProjectRevision(record.document.id, rev).catch(() => null);
    const packetScene = packetDocument?.scenes?.find((entry) => entry.id === scene.id);
    // The word the ask points to (kino's origin search), and when a shot is marked as showing it the
    // seconds that shot plays in the packet's cut: a line that moves or cuts it is labeled (critique.mjs
    // movesAsked). Only a label: no word, no label.
    const pointsTo = originWord(state.origin);
    const shownAsk = pointsTo && packetScene ? askShown(packetScene, [pointsTo.word], state.sourceLooks ?? {}) : null;
    const shotRange = shownAsk ? mediaPlaybackRange(shownAsk.layer, packetScene.duration) : null;
    const askedShot = pointsTo ? { word: pointsTo.word, ...(shotRange ? { from: shotRange.start, to: shotRange.end } : {}) } : null;
    try { parsed = parseCritique(input.lines, scene.duration, { moves, signatures, asked: askedShot }); } catch (error) { throw new AgentError("bad_input", error.message); }
    // Each line keeps the shots on screen at its time in the packet's cut, so a line about a shot
    // deleted later is dropped instead of held open (critique.mjs staleReason).
    if (packetScene) parsed = parsed.map((line) => (["P0", "P1", "P2"].includes(line.level) && !line.generic && !line.bar ? { ...line, shots: shotsAt(packetScene, line.at) } : line));
    // A packet that showed the bar needs the critic's BAR line (a bar saved later waits at the gate).
    const bar = kept.packets.find((packet) => packet.rev === rev)?.bar ? barOf(state.verdicts) : null;
    if (bar && !parsed.some((line) => line.level === "BAR" || line.bar))
      throw Object.assign(new AgentError("bad_input", `This project has a bar (rev ${bar.rev}): the critic's first line compares with it, "BAR better|worse · <why, specifically>". Ask the critic for that line.`), { nextCall: critiqueCall(sceneField) });
    // A round with no P0 ("none", or only P1/P2 lines) clears the gate, so it must be about the
    // video as it is: not a packet edited past.
    if (!parsed.some(blocksRender) && rev !== record.revision)
      throw Object.assign(new AgentError("bad_input", `The video changed since the rev ${rev} packet (it is rev ${record.revision} now): a round with no P0 says nothing about it. Make a new packet for a fresh critic.`), { nextCall: critiqueCall(sceneField) });
    const round = { rev, lines: parsed, at: now(), direction: critiqueDirectionKey(state.brief), spine: critiqueSpine(state.brief) };
    const count = (level) => parsed.filter((line) => line.level === level).length;
    // A P0 that would delete or shrink a designed moment is a question for the person, not a gate.
    const p0 = parsed.filter(blocksRender);
    // The same answer records the viewer's report: viewer.txt, written before packet.txt was there.
    const report = fileReport || input.report;
    if (carried && report == null)
      throw Object.assign(new AgentError("bad_input", `The rev ${rev} packet carried the viewer's sheets, and ${path.join(folder, "viewer.txt")} is empty: its helper wrote no part 1. Give the packet to a new fresh subagent.`), { nextCall: critiqueCall(sceneField) });
    const viewer = report != null ? viewerReport(state, scene, sceneName, { ...input, report }, p0.length ? "critique" : "viewer") : null;
    const goAhead = viewer?.bugs.length ? "" : "A final render may go ahead.";
    const asks = parsed.filter((line) => line.ask);
    const number = rounds.length + 1;
    const head = `critique round ${number} of ${CRITIQUE_ROUNDS} saved for ${sceneName} rev ${rev}: P0 ${count("P0")} · P1 ${count("P1")} · P2 ${count("P2")}${count("UP") ? ` · UP ${count("UP")}` : ""}`;
    const after = number >= CRITIQUE_ROUNDS
      ? "That was the critic round. Make the changes you agree with (P1 too when cheap), keeping what each says stays; then render final: it does not wait on these lines, and its receipt lists the ones still open."
      : "Make each P0's exact change (P1 too when cheap), keeping what it says stays; then look {mode:\"critique\"} for a fresh critic to re-read.";
    const listedLines = [...p0, ...parsed.filter((line) => line.level === "P1" && !line.ask).slice(0, 5)].map((line) => `  ${lineText(line)}`);
    const asked = asks.length ? `\n${asks.length} ${asks.length === 1 ? "line would" : "lines would"} cut or flatten a designed moment (a transition, flash, freeze, typed text, set piece, signature, reveal or payoff): not yours to change; ask the person, notes {action:"checkpoint", id:"critique"}:\n${asks.map((line) => `  ${lineText(line)}`).join("\n")}` : "";
    // The elevation pass: suggestions that raise the edit, never a gate. They stay in the round's
    // record (state critique), and the critique stop shows them to the person.
    const ups = upLines(parsed);
    const own = parsed.find((line) => line.level === "OWN");
    const only = isSubjectEdit(state, videoFacts(record.document)) ? "only this subject" : "only this product";
    const ownText = own ? `\n${only[0].toUpperCase()}${only.slice(1)}: ${lineText(own)} (make it land harder, never cut it).` : parsed.some((line) => line.generic) ? "" : `\nThe critic did not say which moment ${only} could have: ask it for an OWN or GENERIC line next round.`;
    const raise = (ups.length ? `\nTo raise it (suggestions, not gates; act on the best one):\n${ups.slice(0, 6).map((line) => `  ${lineText(line)}`).join("\n")}` : `\nNo UP lines: the critic skipped the elevation pass${number < CRITIQUE_ROUNDS ? "; ask it for UP lines next round" : ""}.`) + ownText;
    // The fix list is read against the idea: what the person asked for is the fixed point.
    const ideaText = String(state.brief?.fields?.idea?.text ?? "").replace(/["\n]+/g, " ").trim().slice(0, 80);
    const text = (p0.length ? `${head}; fix list${ideaText ? ` against the idea "${ideaText}"` : ""}, worst first:\n${listedLines.join("\n")}\n${after}` : `${head}; ${asks.length ? "no P0 to fix" : "no P0"}. ${listedLines.length ? `Worth fixing:\n${listedLines.join("\n")}\n` : ""}${goAhead}`) + raise + asked + (viewer ? `\n${viewer.text}` : "");
    // The person's questions (the ask path) come first; then the first fix.
    const nextCall = asks.length ? critiqueStopCall() : !p0.length ? (viewer?.bugs.length ? viewerFixCall(viewer) : ctx.FINAL_CALL)
      : nextOf("edit", { ops: [`<the edit for: ${p0[0].change}>`] });
    return ctx.done(record.document.id, { text, nextCall, data: { rev, round: number, lines: parsed, ...(viewer ? { viewer: viewer.data } : {}) } },
      { change(draft) {
        draft.critique ??= {};
        const entry = draft.critique[scene.id] ?? { packets: [], rounds: [] };
        entry.rounds = [...entry.rounds.filter((item) => item.rev !== rev), round];
        draft.critique[scene.id] = entry;
        viewer?.change(draft);
      } });
  }

  // notes {action:"verdict", of?, rev, words, wrong?, best?}: the person's verdict on a cut, in
  // their words; best:true makes it the bar the critic and viewer compare against (bar.mjs).
  async function notesVerdict(record, input, meta) {
    const projectId = record.document.id;
    if (input.rev === undefined) {
      const verdicts = (await agentState.read(projectId)).verdicts ?? [];
      const lines = anchorLines(verdicts);
      return ctx.done(projectId, { text: lines.length ? lines.join("\n") : 'No verdicts saved: notes {action:"verdict", of, rev, words, wrong?, best?} saves the person\'s words on a cut.', data: { verdicts } });
    }
    let verdict;
    try { verdict = parseVerdict(input, projectId); } catch (error) { throw new AgentError("bad_input", error.message); }
    const of = await store.getProject(verdict.of);
    if (!of) throw new AgentError("unknown_project", `No project "${verdict.of}" to hold that verdict.`);
    if (verdict.best && !(of.revision === verdict.rev || await store.getProjectRevision(of.document.id, verdict.rev)))
      throw new AgentError("not_found", `rev ${verdict.rev} of ${of.document.name} is no longer kept, so it cannot be the bar (history lists what is).`);
    const saved = { ...verdict, of: of.document.id, at: now(), by: meta.by === "you" ? "you" : "agent" };
    const text = `${verdict.best ? "bar" : "verdict"} saved: ${of.document.name} rev ${verdict.rev}: "${verdict.words}". ${verdict.best ? "The critic and the viewer now compare every cut with it; a final render needs the critic's BAR better." : "The critic reads it as an anchor."}`;
    return ctx.done(projectId, { text, data: { verdict: saved } }, { change(draft) { draft.verdicts = addVerdict(draft.verdicts, saved); } });
  }

  // The bar's cut, ready to draw ({verdict, name, prepared, duration, spine}), or null.
  async function barCut(state) {
    const verdict = barOf(state?.verdicts);
    if (!verdict) return null;
    const of = await store.getProject(verdict.of);
    const document = of && (of.revision === verdict.rev ? of.document : await store.getProjectRevision(of.document.id, verdict.rev));
    const scene = document?.scenes?.[0];
    if (!scene) return null;
    const context = styleContext((await agentState.read(of.document.id)).brief?.style ?? null);
    return { verdict, name: of.document.name, document, scene, duration: scene.duration, spine: context?.spine ?? [], prepared: await ctx.prepare(document, scene.id, await ctx.fontsFor(document)) };
  }

  // The bar's comparison pages: this cut and the bar at the same story points (one sheet each).
  async function barPages(prepared, scene, spine, bar) {
    const pairs = barPairs({ duration: scene.duration, barDuration: bar.duration, spine, barSpine: bar.spine });
    const labels = (key) => pairs.map((pair) => `${pair[key]}s ${pair.why}`.slice(0, 44));
    return {
      pairs,
      ours: (await look.sheetImage(prepared, { times: pairs.map((pair) => pair.at), longEdge: VIEWER_TILE, labels: labels("at") })).png,
      theirs: (await look.sheetImage(bar.prepared, { times: pairs.map((pair) => pair.barAt), longEdge: VIEWER_TILE, labels: labels("barAt") })).png,
    };
  }

  // The passes a final render no longer waits on: it renders and its receipt names what they still
  // ask (render's fold). Run 8's final render was held by these with no defect open.
  const FOLDED_GATES = Object.freeze(["review_needed", "viewer_needed", "critique_needed", "bar_needed", "critique_open"]);

  // "critic P0 t=4.6 dropped (scarf is deleted)": the latest round's lines about something gone, for
  // the final render's receipt (critique.mjs staleCritique). The person's calls skip them like the rest.
  async function staleCriticNotes(record, scenes) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you") return [];
    const state = await agentState.read(record.document.id);
    return scenes.flatMap((scene) => staleCritique(critiqueOf(state, scene.id), critiqueNow(record.document, scene.id))
      .map(({ line, rev, why }) => `critic ${line.level} t=${line.at} from rev ${rev} dropped (${why})`)).slice(0, 3);
  }

  // The critic pass (folded into the final render, FOLDED_GATES): what a scene's latest critic round
  // still asks. The person's calls, stills, cut-short renders and a waive_check {code:"critique"} skip it.
  async function refuseOpenCritique(record, scenes, { codes, format, options }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you" || isStillFormat(format)) return;
    const state = await agentState.read(record.document.id);
    for (const scene of scenes) {
      if (Number.isFinite(options?.duration) && options.duration < scene.duration - 0.01) continue;
      if (critiqueWaived(record.document, scene.id)) continue;
      const open = critiqueStanding(state, record.document, scene.id, record.revision);
      // A real edit (realEdit: a brief and past a rough pass) needs one critic round before its
      // final render: skipping the critic must not be easier than heeding it.
      if (!open && critiqueWanted(scene, critiqueOf(state, scene.id)) && realEdit(state, videoFacts(record.document))) {
        const name = refName(scene.id, codes);
        throw Object.assign(new AgentError("critique_needed", `${name} has had no critic round: a fresh critic reads it before the final render.`, {
          next: `look {mode:"critique"${record.document.scenes.length > 1 ? `, scene:"${name}"` : ""}}, give its packet to a fresh subagent (the critique reference), then notes critique. A draft render is allowed now.`,
        }), { nextCall: critiqueCall(record.document.scenes.length > 1 ? { scene: name } : {}) });
      }
      const below = !open && barGap(critiqueOf(state, scene.id), barOf(state.verdicts));
      if (below) {
        const name = refName(scene.id, codes);
        throw Object.assign(new AgentError("bar_needed", `${name}: ${below.why}.`, {
          next: `look {mode:"critique"} shows it beside the bar for a fresh critic. A draft render is allowed now.`,
        }), { nextCall: critiqueCall(record.document.scenes.length > 1 ? { scene: name } : {}) });
      }
      if (!open) continue;
      const name = refName(scene.id, codes);
      const last = open.rounds >= CRITIQUE_ROUNDS;
      const next = open.call ? `The person asked for the fix (${open.call.id}): make it, then render.`
        : last ? 'Both critic rounds are used, so a fix alone does not clear them: ask the person, notes {action:"checkpoint", id:"critique"}.'
          : `Make the change: ${open.lines[0].change}; then look {mode:"critique"} for a fresh critic to re-read.`;
      throw Object.assign(new AgentError("critique_open", `${name}: rev ${open.rev}'s critic found ${plural(open.lines.length, "P0 line")}: ${open.lines.slice(0, 3).map(lineText).join(" | ")}${open.lines.length > 3 ? " | ..." : ""}`, {
        next: `${next} A draft render is allowed now.`,
      }), { nextCall: open.call ? nextOf("edit", { ops: [`<the edit for: ${open.lines[0].change}>`] }) : last ? critiqueStopCall() : critiqueCall(record.document.scenes.length > 1 ? { scene: name } : {}) });
    }
  }

  return { critiqueCall, critiqueLook, critiqueStanding, critiqueToAsk, FOLDED_GATES, hasFootageOrSpeech, notesCritique, notesIntents, notesVerdict, notesViewer, refuseOpenCritique, refuseWithoutViewer, staleCriticNotes, viewerLook };
}
