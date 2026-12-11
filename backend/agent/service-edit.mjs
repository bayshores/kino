// Edit verb, refusal tracking, patch/retry flow, font application, and change receipts.
import { isDeepStrictEqual } from "node:util";
import { applyOperations } from "../../engine/operations.js";
import { offGridTimes } from "../../engine/projectSettings.js";
import { parseDocument } from "../../engine/model.js";
import { documentChanges } from "../../engine/documentChanges.js";
import { fpsLabel, nearestFrame, onFrame, projectFps } from "../../engine/frameRate.js";
import { fontTargetLayers, withFontPatches } from "../../engine/fontDocuments.js";
import { prepareFontPatches } from "../font-selection.mjs";
import { faceAtCallNotes } from "./face-at-call.mjs";
import { dropMadeMedia } from "../derived-media.mjs";
import { deferredReceipt } from "./cutout-operation.mjs";
import { createOperationRequest } from "../operation-request.mjs";
import { ConflictError } from "../store.mjs";
import { assignCodes, closest, createResolver, documentObjects, ReferenceError } from "./refs.mjs";
import { seeThrough } from "./picture-alpha.mjs";
import { touchedLayers } from "./live.mjs";
import { translateAll } from "./translate.mjs";
import { isScriptOp, scriptExampleFor } from "./op-examples.mjs";
import { moveRetry } from "./move-retry.mjs";
import { animationSpan, isRandomId, refName, sec } from "./describe.mjs";
import { missingCharactersHelp } from "./font-help.mjs";
import { hasBrief } from "./brief.mjs";
import { spanCutNotes } from "./span-cuts.mjs";
import { drawnSpeedNotes } from "./drawn-speed.mjs";
import { overriddenValues } from "./overridden-values.mjs";
import { animationJumps, moveHandEdits } from "./jumps.mjs";
import { pivotNotes } from "./pivot-notes.mjs";
import { coverNotes, importedNames, liftFootage, liftNotes, textUnderNotes, unseenPresetNotes } from "./silent-receipts.mjs";
import { checkSummary, liveWaivers, pairWaiverNotes, waiverNotes } from "./checks.mjs";
import { shotsChanged } from "../../engine/quality/variety.js";
import { silentLine, soundsCall } from "./silent-hits.mjs";
import { readMediaSource } from "../export.mjs";
import { testDrawScriptLayers } from "../script-layer-frames.mjs";
import { changedStretches, newFindingsLine } from "./review.mjs";
import { shutterNote } from "./shutter-notes.mjs";
import { call as nextOf, callText, opWithName } from "./next-call.mjs";
import { AgentError, capCache, dryRunOfOps, effectSettingRetry, exampleOf, MISSING_LIST, notMade, plural, ranges, RECEIPT_LIST, REFUSAL_LIST, REFUSED_KEEP_MS, REFUSED_KEPT, rulesFor, TIMES_LIST, valueFix } from "./service-help.mjs";

export function createServiceEdit(ctx) {
  const { agentState, byYou, deps, fontCatalog, now, operationContext, store } = ctx;
  const refused = new Map();

  let refusedCount = 0;

  // The receipt fields for what add_captions, detect_beats, add_sequence, duck_audio,
  // isolate_voice and cut_out reported. detect_beats names the animations on cues that moved by their IDs;
  // the agent gets their names. A duck_audio adds its dips to the ones already on the layer, so only
  // the last duck_audio of a layer reports (its summary lists every dip); with replace:true its
  // `replaced` says which op's dips are gone. `operations` (the translated
  // ops, one entry per op the agent sent) gives that op's number.
  function reportFields(reports, codes, operations = []) {
    const fields = {};
    const duckOf = (operation) => `${operation.sceneId}/${operation.layerId}`;
    const lastDuck = new Map();
    for (const [operation] of reports) if (operation.type === "duck_audio") lastDuck.set(duckOf(operation), operation);
    const opNumber = (operation) => operations.findIndex((entry) => entry === operation || (Array.isArray(entry) && entry.includes(operation)));
    const replaced = new Map();
    for (const [operation, found] of reports) {
      if (operation.type !== "duck_audio" || lastDuck.get(duckOf(operation)) === operation) continue;
      const last = lastDuck.get(duckOf(operation));
      const number = opNumber(operation);
      replaced.set(last, [...(replaced.get(last) ?? []), `${number >= 0 ? `op ${number}` : "an earlier duck_audio"} (${found.summary ?? "its dips"})`]);
    }
    for (const [operation, found] of reports) {
      // update_layer and update_layers moved a layer's presets with it (engine/presetMove.js).
      if (found.presetsMoved) {
        (fields.movedWithLayer ??= []).push(...found.presetsMoved.map(({ layerId, animationId, name, what }) => `${refName(animationId, codes)}${name ? ` (${name})` : ""}${what ? ` ${what}` : ""} with ${refName(layerId, codes)}`));
        continue;
      }
      // add_animation of a draw-on on a doodle with no easing named: the hand-drawn easing it got (engine/doodle.js).
      if (found.handDrawn) {
        (fields.handDrawn ??= []).push(`${refName(found.handDrawn.layerId, codes)}: no easing given, so the draw-on runs at a hand's speed (slow start, then even; easing [${found.handDrawn.easing.join(", ")}]); send easing to choose another`);
        continue;
      }
      // update_scene with a new duration: whole-scene animations that now end with the scene (engine/sceneLength.js).
      if (found.sceneLength) {
        const { was, now: length, animations } = found.sceneLength;
        const named = animations.map(({ layerId, animationId, name }) => `${refName(animationId, codes)}${name ? ` (${name})` : ""} on ${layerId === "background" ? "the background" : refName(layerId, codes)}`);
        fields.sceneLength = {
          ...fields.sceneLength, was, now: length,
          endsWithScene: named.slice(0, 12), ...(named.length > 12 ? { more: named.length - 12 } : {}), note: `${plural(named.length, "animation")} ran the whole scene (0 to ${was} s) and now run 0 to ${length} s`,
        };
        continue;
      }
      // A scene's length changed (update_scene, fit_music): the full-frame pictures that hid at its old end hide at the new one; the others are named.
      if (found.layerFollow) {
        const { was, now: length, moved, left, more } = found.layerFollow;
        const name = (id) => refName(id, codes);
        fields.sceneLength = {
          was, now: length, ...fields.sceneLength,
          lastShot: {
            ...(moved.length ? { moved: moved.map((entry) => `${name(entry.layerId)} Hide ${entry.from} to ${entry.to} s${entry.holds ? ` (its clip plays until ${entry.holds.from} s: it holds its last frame ${entry.holds.seconds} s)` : ""}`) } : {}),
            ...(left.length ? { left: left.map((entry) => `${name(entry.layerId)} (${entry.why})`) } : {}),
            ...(more ? { more } : {}),
          },
        };
        continue;
      }
      // The edit changed the video's or the music's length under a board that tiled it: its last shot followed, or the one call that does it.
      if (found.boardFollow) {
        const board = found.boardFollow;
        fields.sceneLength = { ...fields.sceneLength, board: board.shot
          ? `shot ${board.shot} now ends at ${board.to} s (was ${board.from} s); the board is one revision newer`
          : `the saved board ends at ${board.from} s and the song or video now ends at ${board.to} s: a change over 1 s is not followed. One call: edit {ops:[{op:"board", end:${board.to}}]}` };
        continue;
      }
      const key = { add_captions: "captions", detect_beats: "beats", fit_music: "music", add_sequence: "sequence", duck_audio: "duck", isolate_voice: "voice", cut_out: "cutout", track: "track", pin: "pin", stabilize: "stabilize", cut_speech: "speech", sync_clips: "sync", match_color: "color", place_broll: "broll", keep_line: "keepLine", place_sounds: "sounds", song_move: "songMoves" }[operation.type];
      if (!key) continue;
      if (operation.type === "duck_audio" && lastDuck.get(duckOf(operation)) !== operation) continue;
      let report = found.cuesMoved
        ? { ...found, cuesMoved: found.cuesMoved.map((entry) => ({ ...entry, animation: refName(entry.animation, codes) })) }
        : found;
      // A later duck_audio adds its dips to the earlier ones (its summary lists them all); only replace:true removes them.
      if (replaced.has(operation) && operation.replace === true) {
        report = { ...report, replaced: `This duck_audio {replace:true} removed the dips of ${replaced.get(operation).join(" and ")}.` };
      }
      fields[key] = fields[key] === undefined ? report : [].concat(fields[key], report);
    }
    return fields;
  }

  // A problem found while translating (an unknown name, a bad value) as an agent answer.
  function translationProblem(error) {
    const isReference = error.cause instanceof ReferenceError;
    const details = { op: error.index, type: error.type, safeToRetry: true };
    if (error.suggestions.length) details.didYouMean = error.suggestions;
    const rules = rulesFor(error.type);
    if (rules && !isReference) details.rules = rules;
    // An unknown name needs the right name, not another op.
    const example = isReference ? undefined : exampleOf(error.type, error, error.layer);
    if (example) details.example = example;
    // look_first keeps its own code: the agent looks at the shot, then waives or marks it.
    const problem = new AgentError(isReference ? "unknown_ref" : error.code === "look_first" ? "look_first" : "op_failed", `Operation ${error.index}${error.type ? ` (${error.type})` : ""}: ${error.message}`, details);
    // The names that were not found ({kind, ref} each), for the refusal's `missing` list (not
    // sent on their own): one, or one for each part of an op such as delete_layer {layers:[…]}.
    if (error.waive) problem.waive = error.waive;
    if (Array.isArray(error.missing)) problem.missing = error.missing;
    else if (isReference && !error.cause.ambiguous && typeof error.cause.ref === "string" && error.cause.kind) problem.missing = [{ kind: error.cause.kind, ref: error.cause.ref }];
    return problem;
  }

  // Keeps a refused edit's operations so `edit {retry, fix}` can send them again.
  function rememberRefused(projectId, ops) {
    const cutoff = now() - REFUSED_KEEP_MS;
    for (const [code, entry] of refused) if (entry.at < cutoff) refused.delete(code);
    const code = `E${++refusedCount}`;
    refused.set(code, { projectId, ops: structuredClone(ops), at: now() });
    capCache(refused, REFUSED_KEPT);
    return code;
  }

  // One answer for every problem of an edit: the first in full (with the op's rules), up to
  // four more in a line each, and the ops that were not tried because they use what a
  // refused op makes. Nothing is saved; `retry` resends the edit with only the fixes.
  function refusal(projectId, ops, problems, blocked, waiverCall = null) {
    problems.sort((a, b) => (a.details.op ?? -1) - (b.details.op ?? -1));
    const [first, ...rest] = problems;
    const code = rememberRefused(projectId, ops);
    const details = { ...first.details };
    const reasonOf = (problem) => problem.message.replace(/^Operation \d+(?: \([^)]*\))?(?::| was refused:) /, "");
    if (rest.length) details.alsoRefused = rest.slice(0, REFUSAL_LIST - 1).map((problem) => ({
      op: problem.details.op, type: problem.details.type, reason: reasonOf(problem),
      ...(problem.details.didYouMean?.length ? { didYouMean: problem.details.didYouMean } : {}),
    }));
    if (rest.length > REFUSAL_LIST - 1) details.moreRefused = rest.length - (REFUSAL_LIST - 1);
    // Every name that was not found, by kind, even past the problems listed one by one, so a
    // script that deletes what it built can see at once which of its names are already gone.
    const missing = {};
    let names = 0;
    for (const entry of problems.flatMap((problem) => problem.missing ?? [])) {
      if (names >= MISSING_LIST || missing[entry.kind]?.includes(entry.ref)) continue;
      (missing[entry.kind] ??= []).push(entry.ref);
      names += 1;
    }
    if (names >= 2 || (names && details.moreRefused)) details.missing = missing;
    if (blocked.size) details.notTried = `ops ${ranges([...blocked.keys()])} use what a refused op makes`;
    details.retry = code;
    // Said plainly (GAPS Friction 1: product-film sent 2 more calls naming layers a refused edit
    // would have made): nothing of this edit exists until the retry is saved.
    // Only for an edit of several ops: a one-op refusal already says it (and stays short).
    const made = Array.isArray(ops) && ops.length > 1 ? notMade(ops) : [];
    if (made.length) details.notMade = `Nothing was saved: ${made.slice(0, 6).join(", ")}${made.length > 6 ? ` and ${made.length - 6} more` : ""} ${made.length === 1 ? "does" : "do"} not exist yet. The next call resends every op.`;
    const opNumber = first.details.op ?? "<op number>";
    details.next = `Nothing was saved. edit {retry:"${code}", fix:{"${opNumber}": {fields to change}}} resends the ${ops.length} ops with your fixes (op numbers count from 0 as in "Operation N"; a whole op replaces it, null drops it; a field set to null is removed; key ${ops.length} adds an op after them).`;
    // A refused waiver answers with the fix of what it tried to waive, not an example waive_check.
    if (waiverCall && first.waive) {
      delete details.example;
      details.next = `Nothing was saved. The finding needs its fix, not a waiver: ${callText(waiverCall)}`;
    }
    const message = problems.length > 1 ? `${plural(problems.length, "operation")} refused. ${first.message}` : first.message;
    return Object.assign(new AgentError(first.code, message, details), { nextCall: waiverCall && first.waive ? waiverCall : retryCall(code, ops, problems) });
  }

  // The fix a refused waiver (waive_check on a viewer or face-cut code) answers with. A cut face or
  // a narrow window: kino's own framing of the layers named (frame_shot), or mark_subject for a shot
  // an animation moves (frame_shot would fight it). Any other code: check {fix:"auto"} when its
  // finding has an auto fix, else the finding's own fix op, else check {rules:[code]} (its words). Null when the edit refused no waiver.
  const FRAME_WAIVERS = new Set(["crop_no_subject", "head_cut_off", "narrow_window"]);

  async function waiverFixCall(document, problems, codes) {
    const refused = problems.filter((problem) => problem.waive);
    if (!refused.length) return null;
    const { findings } = await ctx.findingsFor(document, { fonts: await ctx.fontsFor(document), codes }).catch(() => ({ findings: [] }));
    const layers = [...new Set(refused.filter((problem) => FRAME_WAIVERS.has(problem.waive.code)).flatMap((problem) => problem.waive.layers))].map((id) => refName(id, codes));
    if (FRAME_WAIVERS.has(refused[0].waive.code) && layers.length) {
      const moves = (ref) => findings.some((finding) => finding.moves && finding.ref === ref);
      const still = layers.filter((ref) => !moves(ref));
      if (still.length) return nextOf("edit", { ops: [{ op: "frame_shot", layers: still }] });
      return nextOf("edit", { ops: [{ op: "mark_subject", layer: layers[0], t: "<seconds into the file>", box: "<[x, y, width, height] in % of the file>" }] });
    }
    const own = findings.filter((finding) => finding.rule === refused[0].waive.code && !finding.waived);
    if (own.some((finding) => finding.auto)) return nextOf("check", { fix: "auto" });
    const fix = own.find((finding) => finding.fix && typeof finding.fix === "object")?.fix;
    if (fix) return nextOf("edit", { ops: [fix].flat() });
    // A finding whose fix is words only (a hint), or none left: check lists it with those words.
    return nextOf("check", { rules: [refused[0].waive.code] });
  }

  // The call that resends a refused edit with each refused op fixed as kino would: a name it
  // could not find replaced by the one it suggests, else the working example of that op (built
  // from what was sent where possible). An op kino has no fix for is dropped (null), so the rest
  // still go in; with nothing to fix it, the op's rules.
  function retryCall(code, ops, problems) {
    const fix = {};
    const list = Array.isArray(ops) ? ops : [ops];
    for (const problem of problems) {
      const index = problem.details?.op;
      if (!Number.isInteger(index) || fix[index] !== undefined) continue;
      const sent = list[index];
      const suggestion = problem.details.didYouMean?.[0];
      const named = suggestion && problem.missing?.length ? opWithName(sent, problem.missing[0].ref, suggestion) : null;
      const value = named ? undefined : valueFix(sent, problem.message);
      if (named) fix[index] = named;
      else if (value !== undefined) fix[index] = value;
      // The example stands in only for an op of its own kind: an inline animation's add_animation
      // example never replaces the agent's add_layer (its name, text and other animations).
      else if (problem.details.example && !(problem.details.example.op === "add_animation" && sent?.op !== "add_animation")) fix[index] = problem.details.example;
    }
    if (!Object.keys(fix).length) {
      const type = problems[0]?.details?.type;
      return type ? nextOf("library", { topic: "op", name: type }) : nextOf("library", { topic: "op" });
    }
    return nextOf("edit", { retry: code, fix });
  }

  // Op fields where null is a value with a meaning (it removes something), so a fix keeps it.
  const NULL_MEANS = { source: ["text"], mark_subject: ["box"] };

  // A refused op with fix's fields changed; a field fixed to null is removed.
  function patchOp(operation, fields) {
    const patched = { ...operation, ...fields };
    const kept = NULL_MEANS[patched.op ?? patched.type] ?? [];
    for (const [key, value] of Object.entries(fields)) if (value === null && !kept.includes(key)) delete patched[key];
    return patched;
  }

  // The operations of an edit: `ops`, or a refused edit (`retry`) with `fix` applied and
  // `ops` added at the end.
  function editOperations(input, projectId) {
    if (input.retry === undefined) {
      if (input.fix !== undefined) throw new AgentError("bad_input", "fix goes with retry, the code of a refused edit (such as E1).");
      // operations is another name for ops; with neither, the edit was a crash ("Cannot read
      // properties of undefined").
      const alias = input.ops === undefined ? ["operations", "changes"].find((key) => input[key] !== undefined) : undefined;
      const ops = alias ? input[alias] : input.ops;
      if (ops === undefined || ops === null)
        throw Object.assign(new AgentError("bad_input", "edit needs ops: a list of {op, …}, such as ops:[{op:\"update_layer\", layer:\"title\", properties:{x:200}}]. library {topic:\"op\", name} gives an op's fields."),
          { nextCall: nextOf("library", { topic: "op", name: "<the op's name, such as add_layer>" }) });
      // One op sent on its own is a list of one (edit reports it in fixed).
      if (typeof ops === "object" && !Array.isArray(ops) && (ops.op ?? ops.type) !== undefined) return Object.assign([ops], { wrapped: true, alias });
      return Array.isArray(ops) && alias ? Object.assign([...ops], { alias }) : ops;
    }
    const code = String(input.retry).toUpperCase();
    const saved = refused.get(code);
    if (!saved || saved.projectId !== projectId || saved.at < now() - REFUSED_KEEP_MS)
      throw new AgentError("not_found", `No refused edit ${input.retry} in this project (refused edits are kept for 30 minutes). Send ops instead.`,
        { didYouMean: closest(code, [...refused.keys()]) });
    const fix = input.fix ?? {};
    if (!fix || typeof fix !== "object" || Array.isArray(fix))
      throw new AgentError("bad_input", 'fix is an object such as {"3": {"easing":"smooth"}}: op number → fields to change (a field null removes it), a whole op (with op) to replace it, a list of ops, or null to drop it.');
    const result = saved.ops.map((operation) => [operation]);
    // A key past the last op adds a whole op (or a list of ops) after the refused ones, in key order.
    const added = [];
    for (const [key, value] of Object.entries(fix).sort(([a], [b]) => Number(a) - Number(b))) {
      const index = Number(key);
      const past = Number.isInteger(index) && index >= saved.ops.length;
      if (past && value && typeof value === "object" && (Array.isArray(value) || value.op !== undefined || value.type !== undefined)) { added.push(...[value].flat()); continue; }
      if (!Number.isInteger(index) || index < 0 || past)
        throw new AgentError("bad_input", `fix key "${key}" is not an op number of ${code} (0 to ${saved.ops.length - 1}). Op numbers count from 0, as in "Operation N". A key from ${saved.ops.length} on adds ops after them: {"${saved.ops.length}": {"op": …}} or a list of ops.`);
      if (value === null) result[index] = [];
      else if (Array.isArray(value)) result[index] = value;
      else if (value && typeof value === "object") result[index] = [value.op !== undefined || value.type !== undefined ? value : patchOp(saved.ops[index], value)];
      else throw new AgentError("bad_input", `fix "${key}" must be an object, a list of ops, or null.`);
    }
    const extra = input.ops === undefined ? [] : Array.isArray(input.ops) ? input.ops : [input.ops];
    return [...result.flat(), ...added, ...extra];
  }

  async function applySetFont(document, operation, index, fontsCache) {
    const requested = operation.layerIds ?? (operation.layerId ? [operation.layerId] : []);
    if (!requested.length) throw operationFailed(index, operation, "set_font", new Error("set_font needs layerIds (or layerId)."));
    const fonts = fontsCache.fonts ??= await ctx.fontsFor(document);
    const byScene = new Map();
    const layerIds = [];
    // Layers that are not text (a background, a group) are skipped and named in the receipt's
    // notes, so a font set on "every layer" still works; with no text layer at all it is refused.
    const skipped = [];
    const name = (id) => (isRandomId(id) ? fontsCache.resolver?.codeOf(id) ?? id : id);
    for (const id of new Set(requested)) {
      const scene = document.scenes.find((entry) => entry.layers.some((layer) => layer.id === id));
      if (!scene) throw operationFailed(index, operation, "set_font", new Error(`No layer "${id}".`));
      const type = scene.layers.find((layer) => layer.id === id).type;
      if (type !== "text") { skipped.push(`${name(id)} (${type})`); continue; }
      layerIds.push(id);
      if (!byScene.has(scene.id)) byScene.set(scene.id, []);
      byScene.get(scene.id).push(id);
    }
    if (!layerIds.length)
      throw operationFailed(index, operation, "set_font", new Error(`set_font sets the font of text layers, and ${skipped.join(", ")} ${skipped.length === 1 ? "is" : "are"} not text.`));
    if (skipped.length) fontsCache.notes?.push(`op ${index} set_font skipped ${skipped.join(", ")}: not text`);
    const choice = { family: operation.family, ...(operation.weight !== undefined ? { weight: operation.weight } : {}), ...(operation.style !== undefined ? { style: operation.style } : {}) };
    let next = document;
    const lacking = []; // the errors of layers whose face lacks some of their characters
    const weightNotes = []; // a weight the family lacks: its nearest is set and named in notes
    try {
      for (const [sceneId, ids] of byScene) {
        // One layer at a time, so one refusal names every layer that lacks a character.
        const patches = [];
        for (const layer of fontTargetLayers(next, sceneId, ids)) {
          try { patches.push(...await prepareFontPatches([layer], choice, { fonts, catalog: fontCatalog, notes: weightNotes })); }
          catch (error) {
            if (error?.code !== "FONT_MISSING_CHARACTERS" || !error.layer) throw error;
            lacking.push(error);
          }
        }
        if (patches.length) next = withFontPatches(next, sceneId, patches, fonts);
      }
    } catch (error) { throw operationFailed(index, operation, "set_font", error); }
    if (lacking.length) {
      // The face is set anyway: only the characters it lacks are drawn in the first font that has
      // them (a textStyleRanges range), and the note names both (GAPS Friction 1: one glyph
      // refused a whole film-trailer edit, whose "instead" then worked as pasted). Refused only
      // when no font kino can find has them.
      const ref = (id) => (isRandomId(id) ? fontsCache.resolver?.codeOf(id) ?? id : id);
      const help = await missingCharactersHelp(lacking.map((error) => ({ layer: error.layer, layerRef: ref(error.layer.id),
        characters: error.characters, choice: error.face })), { fonts, catalog: fontCatalog, opNumber: index });
      if (!help.instead) throw await missingCharactersRefusal(index, operation, layerIds, choice, lacking, fonts, fontsCache.resolver);
      const sceneOf = (id) => next.scenes.find((scene) => scene.layers.some((layer) => layer.id === id))?.id;
      const fallback = help.instead.map((entry, at) => ({ type: "update_layer", sceneId: sceneOf(lacking[at].layer.id), layerId: lacking[at].layer.id, properties: entry.properties }));
      try { next = parseDocument(applyOperations(next, fallback, await operationContext(next, fallback))); }
      catch (error) { throw operationFailed(index, operation, "set_font", error); }
      const said = help.message.replace(/ "instead" keeps[\s\S]*$/, "");
      fontsCache.notes?.push(`op ${index} set_font set ${choice.family}. ${said} Only those characters are drawn in the first font named (a textStyleRanges range on ${help.instead.map((entry) => entry.layerId).join(", ")}); update_layer textStyleRanges changes it.`);
    }
    for (const line of weightNotes) fontsCache.notes?.push(`op ${index} set_font: ${line}`);
    return next;
  }

  // set_font chose a face that lacks some of the layers' characters (such as "∞"). The refusal
  // names fonts that have them (glyphs checked) and, in `instead`, the ops to send in its place:
  // set_font for the layers that are fine, and for each other layer an update_layer with the
  // chosen face and a textStyleRanges range for just the characters it lacks.
  async function missingCharactersRefusal(index, operation, layerIds, choice, lacking, fonts, resolver) {
    const ref = (id) => (isRandomId(id) ? resolver?.codeOf(id) ?? id : id);
    const help = await missingCharactersHelp(lacking.map((error) => ({ layer: error.layer, layerRef: ref(error.layer.id),
      characters: error.characters, choice: error.face })), { fonts, catalog: fontCatalog, opNumber: index });
    const refused = operationFailed(index, operation, "set_font", new Error(help.message));
    refused.details.field = "family";
    if (help.instead) {
      const failed = new Set(lacking.map((error) => error.layer.id));
      const others = layerIds.filter((id) => !failed.has(id)).map(ref);
      const ops = [...(others.length ? [{ op: "set_font", layerIds: others, ...choice }] : []), ...help.instead];
      refused.details.instead = ops.length === 1 ? ops[0] : ops;
    }
    return refused;
  }

  function operationFailed(index, operation, type, error) {
    // "document.scenes[0].layers[1].role must be …" names the field as the op has it: "role must be …".
    const reason = (error instanceof Error ? error.message : String(error)).replace(/\bdocument\.scenes\[\d+\](?:\.layers\[\d+\])?\./g, "");
    const details = { safeToRetry: true };
    if (index != null) Object.assign(details, { op: index, type });
    if (error?.suggestions?.length) details.didYouMean = error.suggestions;
    // isolate_voice: which voice error it was (the reason says what to send instead).
    if (error?.voiceError) details.voiceError = error.voiceError;
    // cut_out: which cut-out error it was (CUTOUT_RUNNING: send the same edit again later).
    if (error?.cutoutError) details.cutoutError = error.cutoutError;
    // board: which storyboard problem it was (missing_layer, gap, overlap or bad_shot).
    if (error?.boardError) details.boardError = error.boardError;
    // recipe that stays to the end: the seconds it needs (compose {footage} sizes its end card from it).
    if (error?.staying !== undefined) details.staying = error.staying;
    const rules = rulesFor(type);
    if (rules) details.rules = rules;
    // A preset on a sound layer (engine/presetCatalog.js): the retry is the same op as a fade, the
    // one preset sound takes, not the usual slide example (study b/result.md 8).
    const soundFade = type === "add_animation" && operation && typeof operation === "object" && /on a sound layer only preset-fade works/.test(reason)
      ? (({ parameters: _parameters, ...rest }) => ({ ...rest, preset: "preset-fade", mode: operation.mode === "in" ? "in" : "out" }))(operation) : null;
    // An op that works once one field is added (move_layers mask:true): that op is the example.
    // A refused move: the agent's own op with the failing field fixed or named (move-retry.mjs).
    const ownMove = type === "move" && !error?.example && !error?.noExample && !error?.retryWith ? moveRetry(operation, reason, error?.suggestions) : null;
    // A refused script layer edit ends with a script layer example, not the usual rectangle one.
    const scriptRetry = index != null && !error?.example && !error?.noExample && !error?.retryWith && isScriptOp(type, operation)
      ? scriptExampleFor(type, typeof operation?.layer === "string" ? operation.layer : undefined) : null;
    const example = index == null ? undefined : soundFade ?? ownMove ?? scriptRetry ?? (error?.retryWith && operation && typeof operation === "object" ? { ...operation, ...error.retryWith }
      : (!error?.example && !error?.noExample && effectSettingRetry(type, operation, error))
        || exampleOf(type, error, typeof operation?.layer === "string" ? operation.layer : undefined, operation?.name));
    if (example) details.example = example;
    return new AgentError("op_failed", index == null ? `The operations were refused together: ${reason}` : `Operation ${index} (${type}) was refused: ${reason}`, details);
  }

  // Readable names for created things: "hero-title": "L3", "hero-title.in": "A5". Things with
  // no readable name are listed only by code, as ranges ("A7-A12, L4").
  function createdNames(after, ids, codes) {
    const objects = documentObjects(after);
    const animationName = new Map();
    for (const entry of objects.animations) {
      if (!entry.layer || refName(entry.id, codes) !== entry.id) {
        const sameKind = objects.animations.filter((other) => other.layer && other.layer.id === entry.layer?.id && other.parents.length === 0 && other.animation.kind === entry.animation.kind);
        if (entry.layer && entry.parents.length === 0 && sameKind.length === 1 && /^[a-z]/i.test(entry.animation.kind ?? ""))
          animationName.set(entry.id, `${refName(entry.layer.id, codes)}.${entry.animation.kind}`);
        // A second custom animation of a layer is named by the name the agent gave it
        // ("dot2.Back"), when that name finds only it.
        else if (entry.layer && entry.parents.length === 0 && !entry.animation.preset && typeof entry.animation.name === "string") {
          const job = entry.animation.name.toLowerCase();
          const same = objects.animations.filter((other) => other.layer?.id === entry.layer.id && other.parents.length === 0
            && (other.animation.kind === job || String(other.animation.name ?? "").toLowerCase() === job));
          if (job && !job.includes(".") && same.length === 1) animationName.set(entry.id, `${refName(entry.layer.id, codes)}.${entry.animation.name}`);
        }
      }
    }
    const named = {};
    const unnamed = [];
    let more = 0;
    for (const id of ids) {
      const code = codes.byId[id] ?? id;
      const name = animationName.get(id) ?? (refName(id, codes) === id ? id : null);
      if (!name || name === code) unnamed.push(code);
      else if (Object.keys(named).length < RECEIPT_LIST) named[name] = code;
      else more += 1;
    }
    return { named, unnamed: ranges(unnamed), more };
  }

  // Each name the edit gave that was already in use, and the ID it got instead
  // ({renamed:{"r80":"r80-2"}}), always in full: the created list stops at RECEIPT_LIST names.
  // A name given to several new things lists each ID.
  function renamedNames(renamed, after) {
    if (!renamed?.length) return {};
    const objects = documentObjects(after);
    const made = new Set([...objects.scenes, ...objects.layers, ...objects.animations].map((entry) => entry.id));
    const result = {};
    for (const { name, id } of renamed) {
      if (!made.has(id)) continue;
      result[name] = result[name] === undefined ? id : [result[name]].flat().concat(id);
    }
    return Object.keys(result).length ? { renamed: result } : {};
  }

  // How many changed (or removed) things the receipt leaves out of its list: `changedMore: 12`.
  function listedMore(list, changes) {
    const more = Math.max(0, changes[list].length - RECEIPT_LIST) + (changes[`${list}More`] ?? 0);
    return more ? { [`${list}More`]: more } : {};
  }

  // The start and end of each animation the edit made or retimed: at most TIMES_LIST, and
  // `more` counts the rest. An animation whose times did not change is left out.
  const SHOW_HIDE_KINDS = new Set(["in", "out", "show", "hide"]);

  function animationTimes(before, after, ids, codes) {
    const wanted = new Set(ids);
    const key = (entry) => `${entry.scene.id}/${entry.id}`;
    const old = new Map(documentObjects(before).animations.map((entry) => [key(entry), animationSpan(entry.animation, entry.offset).join()]));
    const times = {};
    // Which of them shows a layer (in, show) and which hides it (out, hide): study b/result.md 9
    // moved a caption's hide thinking it was its show.
    const kinds = {};
    let more = 0;
    for (const entry of documentObjects(after).animations) {
      if (!wanted.has(entry.id)) continue;
      const span = animationSpan(entry.animation, entry.offset);
      if (old.get(key(entry)) === span.join()) continue;
      if (Object.keys(times).length < TIMES_LIST) {
        times[refName(entry.id, codes)] = span;
        if (SHOW_HIDE_KINDS.has(entry.animation.kind)) kinds[refName(entry.id, codes)] = entry.animation.kind;
      } else more += 1;
    }
    return { times, kinds, more };
  }

  // On a project with its own frame rate, the receipt's times as frames ("at 20 fps: A1 f12–f30"),
  // a time between two frames named with the frame that first shows it; and an fps change says
  // which times it moved off the new grid. A project without a rate gets no note.
  function projectFrameNote(before, after, times, codes) {
    if (after.fps == null) return null;
    const fps = projectFps(after), label = fpsLabel(fps);
    if (before.fps !== after.fps) {
      const off = offGridTimes(after, fps);
      const words = off.map((item) => `${refName(item.id, codes)} ${item.field} ${sec(item.time)}s (f${(item.time * fps).toFixed(1)})`);
      return `project now ${label} fps${off.length ? `; off its frames: ${words.join(", ")}${off.length >= 8 ? " and more" : ""}: each shows from the next frame, or move it to a whole frame (at:"f12")` : "; every animation time sits on its frames"}`;
    }
    // The saved times, not the receipt's rounded ones: 1.5015 (frame 36 at 23.976) shows as 1.5.
    const exact = new Map(documentObjects(after).animations.map((entry) => {
      const start = (entry.offset ?? 0) + (entry.animation.start ?? 0);
      return [refName(entry.id, codes), [start, start + (entry.animation.duration ?? 0)]];
    }));
    const frame = (time) => onFrame(time, fps) ? `f${nearestFrame(time, fps)}` : `f${Math.ceil((time * fps) - 1e-6)} (${sec(time)}s is between frames)`;
    const entries = Object.keys(times).filter((name) => exact.has(name)).map((name) => {
      const [start, end] = exact.get(name);
      return `${name} ${frame(start)}${end > start ? `–${frame(end)}` : ""}`;
    });
    return entries.length ? `at ${label} fps: ${entries.join(", ")}` : null;
  }

  // How many keys each keyed animation the edit made or changed has: `keys: {A1: 4}`.
  function animationKeyCounts(after, ids, codes) {
    const wanted = new Set(ids);
    const counts = {};
    for (const entry of documentObjects(after).animations) {
      if (!wanted.has(entry.id) || !entry.animation.keys?.length || Object.keys(counts).length >= TIMES_LIST) continue;
      counts[refName(entry.id, codes)] = entry.animation.keys.length;
    }
    return Object.keys(counts).length ? { keys: counts } : {};
  }

  function changedSince(before, after, codes) {
    const changes = documentChanges(before, after);
    const name = (id) => refName(id, codes);
    return [...changes.created, ...changes.changed, ...changes.removed].slice(0, RECEIPT_LIST).map(name);
  }

  // An edit that is not saved (refused, a dry run, waiting) leaves no library file it made
  // (isolate_voice's stems; the stem cache in <data>/voice stays, so a resend is quick).
  async function edit(input) {
    const made = { ids: [], saved: false };
    try { return await editOnce(dryRunOfOps(input), made); }
    finally { if (!made.saved && made.ids.length) await dropMadeMedia(deps.mediaRoot, made.ids); }
  }

  // Opaque full-frame footage this edit added over words that show at the same time goes under them
  // (silent-receipts.mjs liftFootage); a layer an order op of this edit names stays where it put it.
  async function liftOpaqueFootage(before, after, translation, codes, resolver, work) {
    const lifted = new Set();
    const kept = new Set(translation.operations.filter((operation) => ["move_layers", "reorder_layer"].includes(operation.type))
      .flatMap((operation) => [...(operation.layerIds ?? []), operation.layerId, operation.referenceId]).filter(Boolean));
    let lift = liftFootage(before, after, { kept });
    const unread = lift.sources.slice(0, 12);
    const clearFiles = new Set();
    for (const src of unread) if (await seeThrough(deps.mediaRoot, src).catch(() => false)) clearFiles.add(src);
    if (clearFiles.size) lift = liftFootage(before, after, { kept, seeThrough: clearFiles });
    // A default never fails the edit: a reorder the engine refuses (a mask that would stop
    // masking its layer) is left out, and the cover notes still name the pair with the call.
    let moved = null;
    if (lift.ops.length) {
      try {
        moved = parseDocument(applyOperations(after, lift.ops, await operationContext(after, lift.ops)));
      } catch {
        moved = null;
      }
    }
    if (moved) {
      after = moved;
      for (const move of lift.moves) lifted.add(move.footage);
      const liftCodes = assignCodes(codes, after, resolver.reserved);
      work.notes.push(...liftNotes(lift.moves, (id) => refName(id, liftCodes)));
    }
    return { after, lifted };
  }

  // Collects post-edit diagnostics (fonts, findings, silent hits, cover/under notes, waivers,
  // script checks) and builds the compact receipt object for editOnce().
  async function collectEditReceipt({ projectId, record, input, ops, before, after, codes, resolver, translation, work, editBag, lifted, stale }) {
    const changes = documentChanges(before, after);
    const fonts = await ctx.fontsFor(after);
    const afterCodes = assignCodes(codes, after, resolver.reserved);
    // A face this edit named that is not loaded: the face drawn now and the one call that loads it,
    // said here rather than first at the render (face-at-call.mjs); a face held locally is set at once.
    const fontWas = new Map((before.scenes ?? []).flatMap((scene) => scene.layers ?? []).map((layer) => [layer.id, ["fontFamily", "fontWeight", "fontStyle", "fontSource"].map((field) => layer[field] ?? "").join("|")]));
    const namedFaces = (after.scenes ?? []).flatMap((scene) => scene.layers ?? []).filter((layer) => layer.type === "text"
      && fontWas.get(layer.id) !== ["fontFamily", "fontWeight", "fontStyle", "fontSource"].map((field) => layer[field] ?? "").join("|"));
    // A catalog face at exactly the weight a layer names is loaded here (set_font's own load), not left to a second call.
    const loadFace = async (layer, off) => (await prepareFontPatches([layer], { family: off.family, weight: off.weight, style: off.style }, { fonts, catalog: fontCatalog }))[0];
    work.notes.push(...await faceAtCallNotes(namedFaces, { fonts, catalog: fontCatalog, nameOf: (layer) => refName(layer.id, afterCodes), load: loadFace }));
    const { findings, unchecked, stale: staleWaivers, uses } = await ctx.findingsFor(after, { fonts, codes: afterCodes, lookMoves: work.pictureMoves });
    // Moves this edit made or changed that land on the song's hits with no sound (silent-hits.mjs):
    // one line, and the call that sounds them all as the next unless something outranks it.
    const silent = input.dry_run === true ? null : await ctx.silentMovesOf(before, after, changes, uses, afterCodes).catch(() => null);
    const soundNext = silent && !findings.some((finding) => finding.severity === "error" && !finding.waived) ? soundsCall(silent.scene) : null;
    // mark_subject: whether crop_no_subject still holds for each layer this edit marked, and what it needs.
    for (const [layerId, mark] of work.marks ?? []) {
      const open = findings.find((finding) => finding.rule === "crop_no_subject" && !finding.waived && finding.ref === refName(layerId, afterCodes));
      const tail = !open ? "crop_no_subject: not flagged for this layer in the check just now"
        : `crop_no_subject: still ${open.severity}, ${open.markNeeds ?? `at ${open.at} s: ${open.message}`}`;
      work.notes[mark.index] = `${work.notes[mark.index]}; ${tail}`;
    }
    // The findings this edit brought into the stretch it changed, so a regression shows at once.
    const removedLayers = (before.scenes ?? []).flatMap((scene) => (scene.layers ?? []).filter((layer) => changes.removed.includes(layer.id)).map((layer) => ({ sceneId: scene.id, layerId: layer.id })));
    const stretches = changedStretches(before, after, [...touchedLayers(before, after), ...removedLayers], changes.changed);
    const newFindings = stretches.size ? newFindingsLine((await ctx.findingsFor(before, { fonts, codes })).findings, findings, stretches) : null;
    const created = createdNames(after, changes.created, afterCodes);
    const timed = animationTimes(before, after, [...changes.created, ...changes.changed], afterCodes);
    const frameNote = projectFrameNote(before, after, timed.times, afterCodes);
    if (frameNote) work.notes.push(frameNote);
    // A value update_layer set that an animation draws over (opacity 0 under a fade-in).
    const covered = new Set();
    const hides = [];
    const overridden = overriddenValues(after, translation.operations, (id) => refName(id, afterCodes), before, covered, hides);
    if (overridden.length) (work.warnings ??= []).push(...overridden);
    // Opacity 0 that shows nothing: the receipt's next call is the one edit that hides the layer.
    const hideCall = hides.length ? nextOf("edit", { ops: hides }) : null;
    // cut_outs still being made: the ops that waited for them were not applied; the call sends them again.
    const deferred = work.deferred?.length ? deferredReceipt(work.deferred) : null;
    const deferredCall = deferred ? nextOf("edit", { ops: deferred.indexes.map((index) => ops[index]) }) : null;
    // An animation this edit added or changed that starts away from where its layer is drawn
    // (not on a place a line above already joins).
    const jumps = animationJumps(after, translation.operations, (id) => refName(id, afterCodes), before, covered);
    if (jumps.length) (work.warnings ??= []).push(...jumps);
    const handEdits = moveHandEdits(after, translation.operations, (id) => refName(id, afterCodes));
    if (handEdits.length) (work.warnings ??= []).push(...handEdits);
    // A scale or turn this edit added says where it pivots (pivot-notes.mjs).
    work.notes.push(...pivotNotes(after, translation.operations, (id) => refName(id, afterCodes), before));
    // Things that show nothing or cover something, said once in the receipt (silent-receipts.mjs).
    const nameOf = (id) => refName(id, afterCodes);
    const unseen = unseenPresetNotes(after, translation.operations, nameOf);
    if (unseen.length) (work.warnings ??= []).push(...unseen);
    const svgNames = importedNames(after, translation.operations, changes.created, nameOf);
    if (svgNames) (work.notes ??= []).push(svgNames);
    // A made clip or picture with an alpha channel lets what is under it show: no cover note for it.
    const madeIds = new Set(changes.created);
    const madeFiles = [...new Set((after.scenes ?? []).flatMap((scene) => scene.layers ?? []).filter((layer) => madeIds.has(layer.id) && (layer.type === "video" || layer.type === "image") && layer.src).map((layer) => layer.src))];
    const clear = new Set();
    for (const src of madeFiles.slice(0, 12)) if (await seeThrough(deps.mediaRoot, src).catch(() => false)) clear.add(src);
    for (const { note } of coverNotes(before, after, changes.created, nameOf, { seeThrough: clear, lifted })) (work.notes ??= []).push(note);
    // Words this edit made or gave a new span, under footage that was already there (the fact and the one call).
    let under = textUnderNotes(before, after, changes.created, nameOf, { seeThrough: clear });
    const unread = [...new Set(under.flatMap((entry) => entry.sources))].filter((src) => src && !clear.has(src)).slice(0, 12);
    for (const src of unread) if (await seeThrough(deps.mediaRoot, src).catch(() => false)) clear.add(src);
    if (unread.some((src) => clear.has(src))) under = textUnderNotes(before, after, changes.created, nameOf, { seeThrough: clear });
    for (const { note } of under) (work.notes ??= []).push(note);
    // A rule this edit waived past the limit is likely kino's mistake: say so in the receipt.
    const waivedCodes = translation.operations.filter((operation) => operation.type === "waive_check").map((operation) => operation.code);
    const waiverNote = waivedCodes.length ? waiverNotes(liveWaivers(after.checkWaivers, staleWaivers), { codes: waivedCodes }) : [];
    // A jump_cut waiver on either piece of a pair waives the pair: the receipt names the pair it silenced.
    if (waivedCodes.includes("jump_cut")) work.notes.push(...pairWaiverNotes(findings, translation.operations, (id) => refName(id, afterCodes)));
    // Spoken lines of the footage that no layer plays: named once, here or in status (linesToName).
    const lineNote = await ctx.linesToName(after, afterCodes, await agentState.read(projectId));
    if (lineNote) work.notes.push(lineNote.text);
    // Motion blur: what the project's shutter does once set, or one line on a fast move while it is off.
    const shutter = shutterNote(before, after, translation.operations, changes.created);
    if (shutter) work.notes.push(shutter);
    work.notes.push(...await ctx.glowThresholdNotes(after, [...changes.created, ...changes.changed], nameOf));
    // A footage layer whose span of its file runs across the file's own cut (saved shots only).
    work.notes.push(...await spanCutNotes({ before, after, ids: [...changes.created, ...changes.changed], nameOf, fileShots: async (src) => (await ctx.fileShots(src, { saved: true })).shots }));
    // A footage layer slowed over drawn footage: its interpolation, why, and the measured hold.
    work.notes.push(...await drawnSpeedNotes({ before, after, ids: [...changes.created, ...changes.changed], nameOf, holdsOf: async (src) => (await ctx.mediaRecord(src))?.holds ?? null }));
    // Bare background at the end of a scene given another length, and a picture this edit moved or scaled so that it leaves a strip uncovered (engine/quality/bareGaps.js).
    const touched = new Set([...changes.created, ...changes.changed]);
    for (const scene of after.scenes ?? []) {
      const was = (before.scenes ?? []).find((item) => item.id === scene.id);
      if (was && was.duration !== scene.duration) work.notes.push(...await ctx.bareGapLines(scene, afterCodes, { only: "end" }));
      if (touched.size && scene.layers?.some((layer) => touched.has(layer.id))) work.notes.push(...ctx.bareStripLines(scene, afterCodes, { ids: touched, than: was }));
      // How much the scene repeats itself, when this edit added, removed or moved a shot (a fact, never a finding).
      if (shotsChanged(was, scene)) { const variety = await ctx.varietyLineFor(after, scene, { onlyNarrow: true }); if (variety) work.notes.push(variety); }
    }
    // The song joins this edit made or changed: bar phase, phrase edges, energy step, key, click risk (music map).
    work.notes.push(...await ctx.songJoinNotes(before, after, new Set([...changes.created, ...changes.changed]), nameOf).catch(() => []));
    // A script layer this edit added or changed is drawn at 3 times; a failure or an empty
    // picture is one line (script-layer-frames.mjs testDrawScriptLayers). Silent when it drew fine.
    const scriptLines = await testDrawScriptLayers(before, after, { renderer: deps.scriptRenderer,
      mediaRoot: deps.mediaRoot, readImage: (src, label) => readMediaSource(src, deps.mediaRoot, label) });
    if (scriptLines.length) (work.warnings ??= []).push(...scriptLines);
    const receipt = {
      ...(input.dry_run ? { dryRun: true, wouldBeRev: record.revision + 1 } : {}),
      created: created.named,
      ...(created.unnamed ? { createdCodes: created.unnamed } : {}),
      ...(created.more ? { createdMore: created.more } : {}),
      ...renamedNames(resolver.renamed, after),
      changed: changes.changed.slice(0, RECEIPT_LIST).map((id) => refName(id, afterCodes)),
      ...listedMore("changed", changes),
      removed: changes.removed.slice(0, RECEIPT_LIST).map((id) => refName(id, codes)),
      ...listedMore("removed", changes),
      ...(Object.keys(timed.times).length ? { times: timed.times } : {}),
      ...(Object.keys(timed.kinds).length ? { kinds: timed.kinds } : {}),
      ...(timed.more ? { timesMore: timed.more } : {}),
      ...animationKeyCounts(after, [...changes.created, ...changes.changed], afterCodes),
      ...(resolver.fixes.length ? { fixed: [...new Set(resolver.fixes)] } : {}),
      ...(work.notes.length || resolver.notes.length || waiverNote.length ? { notes: [...work.notes, ...new Set(resolver.notes), ...waiverNote] } : {}),
      // compose {footage}: the plan in words (all of it in a dry run).
      ...(work.plan ? { plan: input.dry_run ? work.plan : work.plan.slice(0, 2) } : {}),
      ...(work.finished ? { finished: work.finished } : {}),
      ...(deferred ? { deferred: deferred.shown } : {}),
      ...(stale ? { rebased: true } : {}),
      ...reportFields(editBag.reports, afterCodes, translation.operations),
      check: checkSummary(findings, { unchecked, real: await ctx.isRealEdit(after) }),
      ...(newFindings ? { newFindings } : {}),
      ...(silent ? { sound: silentLine(silent.count, silent.scene, silent.songMoves) } : {}),
      ...(work.warnings?.length ? { warnings: [...new Set(work.warnings)] } : {}),
      ...(work.summaries?.length ? { summaries: work.summaries.map((summary) => ({ ...summary, ...(input.dry_run ? { preview: true } : {}) })) } : {}),
    };
    return { changes, receipt, lineNote, deferredCall, hideCall, soundNext };
  }

  async function editOnce(input, made) {
    let record = await ctx.projectFor(input);
    const projectId = record.document.id;
    const ops = await ctx.withBorrowedRhythm(editOperations(input, projectId), record.document, { dryRun: input.dry_run === true });
    const typeLines = await ctx.typeByJob(ops, record.document, projectId);
    // Deleting a scene needs your approval (D3). bulk_create with deleteMissing:true deletes the
    // variants its CSV leaves out, so that edit asks once it knows which scenes go (below).
    const opList = Array.isArray(ops) ? ops : [ops];
    const bulkDeletes = input.dry_run !== true && opList.some((op) => (op?.op ?? op?.type) === "bulk_create" && op.deleteMissing === true);
    const sceneDeletes = input.dry_run === true || bulkDeletes ? [] : opList.filter((op) => (op?.op ?? op?.type) === "delete_scene");
    if (sceneDeletes.length) {
      const waiting = await ctx.approvalFor([{ kind: "delete-scene", summary: `deleting ${sceneDeletes.map((op) => op.sceneId ?? op.scene ?? "a scene").join(", ")} in ${projectId}` }], projectId, "edit", input);
      if (waiting) return waiting;
    }
    const baseRevision = input.rev;
    if (baseRevision !== undefined && (!Number.isSafeInteger(baseRevision) || baseRevision < 1))
      throw new AgentError("bad_input", "rev must be a positive whole number (or left out to edit the latest version).");
    if (baseRevision > record.revision)
      throw new AgentError("bad_input", `rev ${baseRevision} is newer than the project (rev ${record.revision}).`, { currentRev: record.revision });
    const request = input.request_id === undefined ? undefined
      : createOperationRequest({ requestId: input.request_id, revision: baseRevision ?? 0, operations: ops }, "owner");
    if (request) {
      const first = await store.getOperationResult(projectId, request);
      if (first?.agentReceipt) return { project: projectId, data: { ...first.agentReceipt, repeated: true }, receipt: true };
    }

    for (let attempt = 0; ; attempt += 1) {
      const editBag = { reports: new Map() };
      const before = record.document;
      const codes = await ctx.syncCodes(projectId, before);
      const resolver = await ctx.waiverReferences(createResolver(before, codes), before, ops);
      if (ops.alias) resolver.fixes.push(`${ops.alias} → ops`);
      if (ops.wrapped) resolver.fixes.push("ops {…} → [{…}]");
      const stale = baseRevision !== undefined && baseRevision < record.revision;
      let after, work, translation;
      try {
        try { translation = translateAll(ops, resolver, before); }
        catch (error) { throw new AgentError("bad_input", error.message, { safeToRetry: true }); }
        const problems = translation.problems.map(translationProblem);
        // `work` is shared by set_font, the block ops, detect_beats, isolate_voice and cut_out: fonts, media, notes, reports, the names and the cut_outs' deadline.
        work = { resolver, notes: [...typeLines, ...(ops.lent ?? [])], reports: editBag.reports, labelSkips: [...(typeLines.said ?? [])], madeMedia: made.ids, pictureMoves: [] };
        after = await ctx.applyAll(before, translation.operations, ops, work, problems, translation.blocked);
        if (problems.length) throw refusal(projectId, ops, problems, translation.blocked, await waiverFixCall(before, problems, codes));
        // The order and board gates (below) decide on the built edit before its finishing check
        // renders it: a refused compose {footage} then skips the check (most of a 10.6 s refusal).
        if ((work.footage || work.finishScenes?.length) && input.dry_run !== true) await ctx.refuseUnbuilt(projectId, before, after);
        // compose {footage}: check fixes the new edit before it is saved, in this same revision.
        if (work.footage && input.dry_run !== true) {
          const fixed = await ctx.finishFootage(after, work.footage.sceneId, codes, 8, { match: work.footage.match });
          after = fixed.document;
          work.finished = fixed.finished;
        }
        // variants {vary:"format"}: the same for each new format, with what is left per scene.
        if (work.finishScenes?.length && input.dry_run !== true) {
          // A compose {footage} in the same edit keeps its report, under its scene.
          const composed = work.finished ? (({ next, ...left }) => left)(work.finished) : null;
          work.finished = composed ? { [refName(work.footage.sceneId, codes)]: composed } : {};
          for (const sceneId of work.finishScenes) {
            const fixed = await ctx.finishFootage(after, sceneId, codes, 3);
            after = fixed.document;
            const { next, ...left } = fixed.finished;
            work.finished[refName(sceneId, codes)] = left;
          }
          const errors = Object.values(work.finished).some((entry) => entry.errors);
          work.finished.next = errors ? 'check {scene} (fix the errors it lists), then look {mode:"variants"}' : 'look {mode:"variants"}, then look {mode:"review", scene} on each';
        }
        // The board's kept clip sound (shot sound {keep}): the layer this edit placed for that shot keeps it.
        if (after.board) after = await ctx.keepBoardSound(before, after, work);
        if (after.board && JSON.stringify(after.board) !== JSON.stringify(before.board)) work.notes.push(...await ctx.boardSoundNotes(after));
      } catch (error) {
        // An edit written against an older version that no longer applies is a conflict:
        // say what moved instead of sending the whole project back.
        // A gate's refusal (order_needed, board_needed) is no conflict: it would refuse at any revision.
        if (stale && error instanceof AgentError && !["order_needed", "board_needed"].includes(error.code)) {
          const old = await store.getProjectRevision(projectId, baseRevision).catch(() => null);
          throw new AgentError("conflict", `The project changed since rev ${baseRevision} and your operations no longer apply (${error.message}).`, {
            currentRev: record.revision, ...(old ? { changedIds: changedSince(old, before, codes) } : {}),
            next: "Read status (it shows only what changed), then send the edit again without rev.", safeToRetry: false,
          });
        }
        throw error;
      }
      let lifted;
      ({ after, lifted } = await liftOpaqueFootage(before, after, translation, codes, resolver, work));
      // The idea before the template (brief.mjs orderStep): on a briefed video, an edit that adds
      // visual layers or animations waits for the references, the treatments and the signature.
      // Only the first build waits: a video already built (before this order existed, or by the
      // person) takes further changes without being sent back to its treatments.
      const building = ctx.buildsSomething(before, after);
      await ctx.refuseUnbuilt(projectId, before, after);
      // The edit is worked out but not saved: ask about every scene it would remove. The approval
      // keeps their ids, so the allowed edit asks again if it would then remove any other scene.
      if (bulkDeletes) {
        const removed = before.scenes.filter((scene) => !after.scenes.some((entry) => entry.id === scene.id));
        const names = removed.map((scene) => `${refName(scene.id, codes)} ('${scene.name}')`);
        const waiting = removed.length ? await ctx.approvalFor([{ kind: "delete-scene", targets: removed.map((scene) => scene.id),
          summary: `deleting ${plural(removed.length, "scene")} in ${projectId}: ${names.slice(0, 8).join(", ")}${names.length > 8 ? `, and ${names.length - 8} more` : ""}` }], projectId, "edit", input) : null;
        if (waiting) return waiting;
      }
      // A layer an always note keeps stays: the person decides (notes stopped).
      await ctx.keptLayersCheck(projectId, before, after, codes, { dryRun: input.dry_run === true });

      const { changes, receipt, lineNote, deferredCall, hideCall, soundNext } = await collectEditReceipt({
        projectId, record, input, ops, before, after, codes, resolver, translation, work, editBag, lifted, stale,
      });
      if (input.dry_run) {
        const finish = await ctx.finishCall(projectId);
        return { receipt: true, project: projectId, data: { ...receipt, rev: record.revision, turn: finish.turn, inbox: finish.inbox } };
      }
      // An edit that changes nothing saves no revision (a read-only call never writes the project).
      if (isDeepStrictEqual(before, after)) {
        const finish = await ctx.finishCall(projectId);
        return { receipt: true, project: projectId, data: { rev: record.revision, ...receipt, unchanged: true, notes: ["nothing changed, so no revision was saved", ...(receipt.notes ?? [])], turn: finish.turn, inbox: finish.inbox } };
      }
      const actor = byYou() ? "you" : "agent";
      let updated;
      try {
        updated = await ctx.saveDocument(projectId, before, after, record.revision, { request, actor, resultMetadata: { changes, agentReceipt: { rev: record.revision + 1, ...receipt } } });
        made.saved = true;
      } catch (error) {
        // Someone saved between reading and saving: run the same operations on their version once.
        if (error instanceof ConflictError && attempt === 0) { record = await ctx.projectFor({ project: projectId }); continue; }
        throw error;
      }
      if (!updated.document && updated.agentReceipt)
        return { project: projectId, data: { ...updated.agentReceipt, repeated: true }, receipt: true };
      // The references saved at a briefed video's first build: the final render's reference gate
      // counts only these and the ones studied before it (refuseWithoutReference).
      const savedAtBuild = building ? await ctx.savedIds(projectId) : null;
      await agentState.update(projectId, (state) => {
        if (savedAtBuild && !state.firstBuild && hasBrief(state.brief)) state.firstBuild = { rev: updated.revision, saved: savedAtBuild, studied: [...(state.studied ?? [])] };
        state.codes = assignCodes(state.codes, updated.document, resolver.reserved);
        if (lineNote) state.linesNamed = lineNote.key;
        // A file made with the same picture (isolate_voice on a video): the looks at the old file count for it.
        for (const move of work.pictureMoves ?? []) {
          const look = state.sourceLooks?.[move.layerId];
          if (look?.src === move.from) look.also = [...new Set([...(look.also ?? []), move.to])].slice(-8);
        }
        // The skipped type labels this saved edit said (unsaidSkips): not said again for this project.
        if (work.labelSkips?.length) state.labelSkipsSaid = [...new Set([...(state.labelSkipsSaid ?? []), ...work.labelSkips])].slice(-40);
        // The layers this edit moved (placedByYou); check's own auto-fix edit does not count.
        if (!ctx.autoFixEdits.has(input)) state.placed = { rev: updated.revision, ids: ctx.movedLayers(before, updated.document) };
        // The agent hears about an edit the person made from the command line.
        if (actor === "you") state.inbox.push({ kind: "edit", text: `you edited ${plural(ops.length, "op")} (rev ${record.revision}→${updated.revision})${receipt.changed.length ? `: ${receipt.changed.slice(0, 8).join(", ")}` : ""}` });
      });
      const board = await ctx.settleBoardAfter(projectId, before, updated);
      const finish = await ctx.finishCall(projectId, { edit: { before: record.revision, after: updated.revision, ops: ops.length, at: new Date(now()).toISOString() } });
      return { receipt: true, project: projectId, ...(deferredCall ? { nextCall: deferredCall } : hideCall ? { nextCall: hideCall } : {}), ...(soundNext ? { suggestion: soundNext } : {}), data: { rev: updated.revision, ...receipt, ...(board ? { board } : {}), ...(finish.turn ? { turn: finish.turn } : {}), inbox: finish.inbox } };
    }
  }

  // The edit verb: an edit with a board op first settles the frame's shape (shapeBeforeBoard), and
  // its answer, a receipt or a refusal, carries the line that says so.
  async function editVerb(input) {
    const shaped = await ctx.shapeBeforeBoard(input).catch(() => null);
    if (!shaped) return edit(input);
    // The rev the agent read was the latest: kino's own shape change is not a conflict.
    const sent = shaped.to !== undefined && input.rev === shaped.from ? { ...input, rev: shaped.to } : input;
    try {
      const reply = await edit(sent);
      return reply?.data ? { ...reply, data: { ...reply.data, shape: shaped.line } } : reply;
    } catch (error) {
      if (error instanceof AgentError) error.details = { ...error.details, shape: shaped.line };
      throw error;
    }
  }

  return { applySetFont, changedSince, edit, editOperations, editVerb, operationFailed, refusal, translationProblem };
}
