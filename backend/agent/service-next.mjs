// Next-call suggestion planner, final gate summary, and error recovery suggestions.
import { NEEDS_WAIVER, openNeeds } from "./needs.mjs";
import { personClipCount } from "../footage-finder/actions.mjs";
import { VIEWER_UNDER } from "./viewer.mjs";
import { riveLayerOp } from "../../engine/rivePlayer.js";
import { isStillFormat } from "../../engine/stillFrame.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { createResolver } from "./refs.mjs";
import { exampleFor } from "./op-examples.mjs";
import { refName, sec } from "./describe.mjs";
import { hasBrief, lengthTarget, lockNeeded, realEdit, REFERENCE_SKIP_UNDER, REFERENCES_WANTED, videoFacts } from "./brief.mjs";
import { MAX_FOOTAGE } from "./footage.mjs";
import { openStops, openWords, statusMove, waitingStop, waivedLine } from "./stops.mjs";
import { activeApproval } from "./board.mjs";
import { BOARD_BUILD, boardBuilt } from "./board-build.mjs";
import { editableField, inspectTargets } from "./inspect.mjs";
import { CRITIQUE_WAIVER, critiqueOf, critiqueWanted } from "./critique.mjs";
import { blocksFinal, FINAL_GATES } from "../../engine/quality/index.js";
import { signatureRanges } from "../../engine/quality/rules/signature.js";
import { judgeLost } from "./judge.mjs";
import { shapeOf } from "../../engine/footage/layout.js";
import { namedShape } from "../../engine/quality/rules/shape.js";
import { call as nextOf, callText, cleanInput, fixOpsOf, missingFieldCall, opWithName, originFootage, originFootageNext, STATUS_CALL, withSuggestion } from "./next-call.mjs";
import { ADVICE_VERBS, AgentError, checkCall, plural, REFERENCE_WAIVER } from "./service-help.mjs";

export function createServiceNext(ctx) {
  const { agentState, caller, deps, judge, store } = ctx;
  // ---- one exact next call (next-call.mjs) -------------------------------------------------
  // Every answer ends with the most likely next call. A handler that knows it sets
  // reply.nextCall ({tool, input}); otherwise it comes from the verb, the answer and the
  // project: the direction (brief, plan, stops), then the build steps (buildNext).

  // A first compose for an empty video: its shape and length (the brief's, when it has one).
  // Never the brief's message as a text slide (that reads as cheap): with imported
  // clips, an edit cut from them; else a hero beat on the product's picture, or a beat the agent
  // picks to show its idea.
  // The format compose is told: the shape the person named (plays_on said by them), else the
  // shape most of the listed clips share (more than half of 2 or more), else the scene's own
  // ratio. The scene's ratio alone repeated a guess back to the agent as if it were settled.
  const FORMAT_OF_SHAPE = { portrait: "9:16", landscape: "16:9", square: "1:1" };

  function namedFormat(playsOn) {
    if (playsOn?.by !== "you") return null;
    if (FORMAT_OF_SHAPE[playsOn.named]) return FORMAT_OF_SHAPE[playsOn.named];
    // A line saved before kino stored `named`: read the person's own words (the quote).
    return FORMAT_OF_SHAPE[playsOn.named === undefined ? namedShape(playsOn.quote) : null] ?? null;
  }

  function clipsFormat(listed) {
    if (listed.length < 2) return null;
    const counts = new Map();
    for (const item of listed) {
      if (!(item.width > 0 && item.height > 0)) continue;
      const shape = shapeOf(item.width, item.height);
      counts.set(shape, (counts.get(shape) ?? 0) + 1);
    }
    const [shape, count] = [...counts].sort((a, b) => b[1] - a[1])[0] ?? [];
    return shape && count * 2 > listed.length ? FORMAT_OF_SHAPE[shape] : null;
  }

  async function composeCall(document, state) {
    // A storyboard in the project is what the first build follows, whatever else is imported.
    if (document.board?.shots?.length) return nextOf("edit", { ops: [{ ...BOARD_BUILD }] });
    const scene = document.scenes.find((entry) => !entry.isComponent) ?? document.scenes[0];
    const ratio = scene ? scene.width / scene.height : 16 / 9;
    const sceneFormat = ratio > 1.2 ? "16:9" : ratio < 0.8 ? "9:16" : "1:1";
    const target = lengthTarget(state.brief)?.seconds;
    const duration = target ?? sec(scene?.duration ?? 15);
    const media = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => mediaAllowedIn(item, document.id) && typeof item.name === "string");
    const listed = media.filter((item) => /^video\//.test(item.mime ?? "")).slice(0, MAX_FOOTAGE);
    const clips = listed.map((item) => item.name);
    const format = namedFormat(state.brief?.fields?.plays_on) ?? clipsFormat(listed) ?? sceneFormat;
    // Footage sends a length only when the brief sets one: without it the planner sizes the
    // edit to the speech worth hearing (footage/plan.js), not to the empty scene's default.
    if (clips.length) return nextOf("edit", { ops: [{ op: "compose", footage: clips, format, ...(target >= 6 ? { duration: target } : {}) }] });
    const picture = await ctx.productPicture(document.id);
    const hero = picture ? { recipe: "device-slide", media: picture, text: "<what it shows>" }
      : { recipe: '<a beat that shows your idea: library {topic:"blocks"}>', text: "<its words>" };
    // No fixed closing recipe: the last beat answers this video's hook (a named end card became every ending).
    return nextOf("edit", { ops: [{ op: "compose", format, duration, beats: [hero, { recipe: '<a recipe for the beat that answers your hook: library {topic:"blocks"}>', text: "<its words>" }] }] });
  }

  // The build steps, in order: an empty video gets a compose; then check {fix:"auto"} on this
  // revision; a blocking error's own fix; the stops; look review until every moment is
  // reviewed; then the final render. The direction (brief, plan, a waiting stop) comes first.
  // advice:false (the answer to a read or a write while building) leaves out the brief's
  // advice (a playback, guessed lines, the plan, references, material, a stop before the
  // check): status and notes say it. A video with no brief, a waiting stop's answer and a
  // redo's fix still come first.
  async function buildNext(projectId, { advice = true, suggestion = null } = {}) {
    const record = projectId ? await store.getProject(String(projectId)).catch(() => null) : null;
    if (!record || record.trashedAt) return nextOf("project", { action: "list" });
    const document = record.document;
    const state = await agentState.read(document.id);
    const video = await ctx.directionFacts(document);
    const move = statusMove(state, video, ctx.stopRulesNow());
    if (move.call && (advice || !hasBrief(state.brief) || !isAdvice(move.call))) return move.call;
    // Past a rough first pass with no locked direction: edit receipts name the lock call too.
    const lock = lockNeeded(state, video);
    if (lock) return lock.call;
    // An approved storyboard not yet on the timeline: build it as planned (run 8 T318 named a
    // footage compose that never read the board). The direction's own steps stay first: the
    // build's gates (references, treatments) would refuse it before them.
    if (activeApproval(state) && !boardBuilt(document)) return nextOf("edit", { ops: [{ ...BOARD_BUILD }] });
    // A saved board the stop still asks about: the ask, even in an edit receipt (advice:false),
    // where a build call would only be refused with board_needed (run 8 T254 and T299 named a
    // footage compose here, after the board was saved and before it was asked).
    if (document.board?.shots?.length && move.call?.input?.action === "checkpoint" && move.call.input.id === "board") return move.call;
    if (!hasLayers(document)) return await composeCall(document, state);
    // An edit receipt's own suggestion (its sound line's place_sounds, silent-hits.mjs): after the
    // direction's steps and the build, before the check of the new revision. A receipt whose
    // check has errors carries none.
    if (suggestion) return suggestion;
    if (state.checked?.rev !== record.revision) return checkCall(state);
    const codes = await ctx.syncCodes(document.id, document);
    const fonts = await ctx.fontsFor(document);
    if (state.checked.errors) {
      const { findings } = await ctx.findingsFor(document, { fonts, codes });
      const blocking = findings.find((finding) => finding.severity === "error" && !finding.waived);
      // Every blocking error with a ready fix goes in the one edit (the first finding's fix leads).
      if (blocking?.fix && typeof blocking.fix === "object") return nextOf("edit", { ops: fixOpsOf(findings, FIX_OPS_MOST) });
      // A finding that carries its own ready call (reference_kinds: the library search for the missing kind) names it.
      if (blocking?.call?.tool) return nextOf(blocking.call.tool, blocking.call.input);
      if (blocking) return nextOf("inspect", { targets: [String(blocking.ref)] });
    }
    // A warning that holds only the final render (FINAL_GATES: signature_missing): its fix comes
    // before the passes a new edit would redo, so the next call never walks into the refusal.
    if (state.brief?.style?.idea || signatureRanges(state.brief?.style).length) {
      const { findings } = await ctx.findingsFor(document, { fonts, codes });
      const held = findings.find((finding) => finding.severity === "warn" && blocksFinal(finding) && (finding.final === true || FINAL_GATES.includes(finding.rule)));
      if (held) return nextOf("edit", { ops: [`<the edit for: ${String(held.fix?.text ?? held.message).slice(0, 160)}>`] });
    }
    // What the material's own facts offer (material-steps.mjs), once each: never a gate.
    const material = await ctx.materialNext(record, state);
    if (material) return material;
    // The rest are the final render's gates, in finalGates' order (the first one still open).
    const [gate] = await finalGates(record, { first: true });
    return gate?.call ?? FINAL_CALL;
  }

  const FIX_OPS_MOST = 6;

  const FINAL_CALL = nextOf("render", { action: "start", quality: "final", wait: true });

  // The scenes a final render of the whole video renders: not components, not other variants.
  const wholeScenes = (document) => document.scenes.filter((scene) => !scene.isComponent && !(scene.variant && scene.variant.of !== scene.id));

  // Every final-render gate still open, [{code, words, call}], in the order that redoes the least
  // work: a waiting stop, the direction lock and the needs, the stops the person's settings still
  // ask, then the passes that lead to edits (intents and the viewer, the critic), then the check
  // of the result, look review and versus on the rev that renders. The same conditions
  // as the render's refusals (refuseWithoutLock ... refuseWithoutNeeds), without the person's own
  // calls and stills, which skip them. Check errors only pixels find (contrast) show up at the
  // render's own check. `first` stops at the first gate (buildNext); `scenes` and `options` are
  // the render's (a cut-short render skips the whole-video gates).
  async function finalGates(record, { scenes = null, options = {}, first = false, given = null } = {}) {
    const document = record.document;
    const state = await agentState.read(document.id);
    const codes = await ctx.syncCodes(document.id, document);
    const fonts = await ctx.fontsFor(document);
    const rendered = scenes ?? wholeScenes(document);
    const whole = rendered.filter((scene) => !(Number.isFinite(options?.duration) && options.duration < scene.duration - 0.01));
    const sceneField = (scene) => (document.scenes.length > 1 ? { scene: refName(scene.id, codes) } : {});
    const waivers = document.checkWaivers ?? [];
    const waived = (code, scene) => waivers.some((waiver) => waiver.code === code && (waiver.target === "*" || waiver.target === scene.id));
    const gates = [];
    const add = (code, words, call, named = "") => { gates.push({ code, words, call, ...(named ? { named } : {}) }); return first; };
    const waiting = waitingStop(state);
    if (waiting && add("stops_open", `${waiting.id} waits: end your turn`, nextOf("notes", { action: "answer", id: waiting.id, rev: waiting.rev, words: "<their reply, word for word>", read_as: "approve" }), `the person's answer to ${waiting.id} (end your turn)`)) return gates;
    const lock = lockNeeded(state, videoFacts(document));
    if (lock && add("direction_needed", "notes brief (lock the direction)", lock.call, `style bible: ${lock.left.join(", ")}`)) return gates;
    if (whole.length && !whole.some((scene) => waived(NEEDS_WAIVER, scene))) {
      const open = openNeeds(state.needs);
      if (open.length) { if (add("needs_open", `notes needs (${open.map((need) => need.id).join(" ")})`, ctx.needNextCall(open[0]), `needs answered (${open.map((need) => need.id).join(" ")})`)) return gates; }
      else if (!state.needs?.checked && hasBrief(state.brief)) {
        for (const scene of whole) {
          if (scene.duration < VIEWER_UNDER || !(await ctx.hasFootageOrSpeech(scene, document))) continue;
          if (add("needs_unchecked", "notes needs (check the material)", ctx.needsAskCall(state), "the material checked")) return gates;
          break;
        }
      }
    }
    // The stops this project's settings still ask (rough, color, sound): each leads to its pass's
    // edits, which the viewer, critic, review and versus would have to see again.
    const stops = openStops(state, await ctx.videoFactsFor(document), ctx.stopRulesNow()).filter((stop) => stop.kind !== waiting?.kind);
    if (stops.length && add("stops_open", `notes checkpoint ${stops.map((stop) => stop.kind).join(", ")}`, nextOf("notes", { action: "checkpoint", id: stops[0].kind }), `stop ${stops.map(openWords).join(", ")}`)) return gates;
    // The critic round is offered once (a real edit with none yet); the render never waits on it,
    // nor on the viewer, the critic's open lines or look review: they fold into its receipt (FOLDED_GATES).
    for (const scene of whole) {
      if (waived(CRITIQUE_WAIVER, scene) || ctx.critiqueStanding(state, document, scene.id, record.revision)) continue;
      if (critiqueWanted(scene, critiqueOf(state, scene.id)) && realEdit(state, videoFacts(document))) {
        if (add("critique_needed", "look critique, a fresh subagent, notes critique (offered once; the render does not wait on it)", ctx.critiqueCall(sceneField(scene)))) return gates;
        break;
      }
    }
    const { findings } = given ? { findings: given } : await ctx.findingsFor(document, { fonts, codes });
    const real = await ctx.isRealEdit(document);
    const blocking = findings.filter((finding) => blocksFinal(finding, real));
    if (blocking.length) {
      const fixable = blocking.find((finding) => finding.severity === "error" && finding.fix && typeof finding.fix === "object");
      const call = fixable ? nextOf("edit", { ops: [fixable.fix].flat() }) : nextOf("check", { fix: "auto" });
      if (add("check_failed", `check fix:"auto", then fix ${plural(blocking.length, "finding")} (${[...new Set(blocking.map((finding) => finding.rule))].slice(0, 3).join(", ")})`, call)) return gates;
    }
    // Nothing blocks: the final render runs its own full check, so a separate check call is not
    // a missing step (the probe on run 6 listed it while the render went ahead without it). Look
    // review is not a step either: the render's receipt names the moments not reviewed.
    if (whole.length && !whole.every((scene) => waived(REFERENCE_WAIVER, scene))) {
      const versus = nextOf("look", { mode: "versus" });
      if (!(await judge.hasSaved(document.id))) {
        if (deps.inspire && whole.some((scene) => scene.duration >= REFERENCE_SKIP_UNDER) && add("reference_needed", `library inspire (save ${REFERENCES_WANTED}; the final render runs look versus)`, nextOf("library", { topic: "inspire", search: await ctx.findSearchFor(document.id) }), `${REFERENCES_WANTED} saved reference edits`)) return gates;
      } else if (state.firstBuild && !(await ctx.savedIds(document.id)).some((id) => state.firstBuild.saved.includes(id) || state.firstBuild.studied.includes(id))) {
        if (add("reference_needed", 'waive_check reference (references saved after the build)', nextOf("edit", { ops: [{ op: "waive_check", code: REFERENCE_WAIVER, target: "*", reason: "<built before the references; the person knows>" }] }), "references saved before the build (or a waiver)")) return gates;
      // Not seen beside them yet is no step: the final render runs look versus itself.
      } else if (judgeLost(state, record.revision) && add("reference_needed", "look versus (the person's judge picked the references)", versus, "the edit seen beside the references")) return gates;
    }
    return gates;
  }

  // What a final render needs beyond the warnings the counts already name: every open gate but
  // the check (its warnings are counted) and the critic round (offered once; the render never waits
  // on it), each by name with the tool and action that clears it. The full calls are in the
  // refusal and in the "to final:" line's next. Nothing when nothing is missing.
  const NOT_NEEDS = ["check_failed", "critique_needed"];

  const shortCall = (call) => {
    const input = call?.input ?? {};
    return [call?.tool, input.action ?? input.mode ?? input.topic ?? input.ops?.[0]?.op, input.action === "checkpoint" ? input.id : null].filter(Boolean).join(" ");
  };

  // The style bible's fonts against the faces on screen: the role_font_drift findings that hold
  // layers to the bible's face. A director who changed faces after the bible was written (set_font)
  // gets which layers differ, the one call that writes what is on screen into the bible, and the
  // one call that sets the layers back; which one is the agent's choice. null when none differ.
  function bibleFontGap(findings, document, codes, state) {
    const style = state?.brief?.style;
    if (!style?.fonts || !Object.keys(style.fonts).length) return null;
    const byCode = new Map(document.scenes.flatMap((scene) => scene.layers ?? []).map((layer) => [refName(layer.id, codes), layer]));
    const fonts = {};
    const parts = [];
    const ops = [];
    const names = [];
    for (const finding of findings) {
      if (finding.rule !== "role_font_drift" || finding.waived || !String(finding.required).startsWith("the style bible's")) continue;
      const sets = [finding.fix].flat().filter((op) => op?.op === "set_font");
      if (!sets.length) continue;
      const role = String(finding.measured).split(" in ")[0].replace(/ \(voice.*$/, "");
      const key = role === "speech" ? (style.fonts.quote ? "quote" : "caption") : role;
      const ids = [...new Set(sets.flatMap((op) => op.layerIds ?? []))];
      const counts = new Map();
      for (const id of ids) { const family = byCode.get(id)?.fontFamily; if (family) counts.set(family, (counts.get(family) ?? 0) + 1); }
      const screen = [...counts].sort((a, b) => b[1] - a[1])[0]?.[0];
      if (!screen || fonts[key]) continue;
      fonts[key] = { family: screen };
      // The rule reads each caption track as its own voice (round 5: three keep_line lines, one
      // finding naming the first only), so setting back only the named layers left the other lines
      // in the new face. The layers with the same role field, in the same face and within a quarter of
      // a named layer's size go back with them, each beside a named layer of its weight (else its own
      // weight: set_font takes the nearest).
      const same = (a, b) => String(a ?? "").trim().toLowerCase() === String(b ?? "").trim().toLowerCase();
      const named = ids.map((id) => byCode.get(id)).filter(Boolean);
      const alike = (layer) => named.some((other) => other.role && other.role === layer.role && Math.abs((layer.fontSize ?? 0) - (other.fontSize ?? 0)) <= 0.25 * (other.fontSize ?? 0));
      const back = sets.map((op) => ({ ...op, layerIds: [...(op.layerIds ?? [])] }));
      for (const [code, layer] of byCode) {
        if (ids.includes(code) || layer.type !== "text" || !alike(layer) || !same(layer.fontFamily, screen)) continue;
        const twin = back.find((op) => op.layerIds.some((id) => byCode.get(id)?.fontWeight === layer.fontWeight));
        if (twin) twin.layerIds.push(code);
        else back.push({ op: "set_font", layerIds: [code], family: sets[0].family, ...(layer.fontWeight ? { weight: Number(layer.fontWeight) } : {}) });
        ids.push(code);
      }
      ops.push(...back);
      names.push(...ids);
      parts.push(`${key} ${ids.slice(0, 3).join(" ")}${ids.length > 3 ? ` +${ids.length - 3}` : ""} in ${screen} (bible ${sets[0].family})`);
    }
    if (!parts.length) return null;
    const by = style.by === "you" ? { by: "you", quote: "<their words approving it>" } : { by: "guessed" };
    return { words: parts.join("; "), layers: names, update: nextOf("notes", { action: "brief", fields: { style: { fonts, ...by } } }), back: nextOf("edit", { ops }) };
  }

  // The counts line's extra: "a final render also needs: stop board (C2 waiting) (notes checkpoint board), ...", or "".
  async function finalNeedsNote(record, findings) {
    try {
      const document = record.document;
      const gates = (await finalGates(record, { given: findings })).filter((gate) => !NOT_NEEDS.includes(gate.code));
      const gap = bibleFontGap(findings, document, await ctx.syncCodes(document.id, document), await agentState.read(document.id));
      const items = [...gates.map((gate) => `${gate.named ?? gate.words}${gate.call ? ` (${shortCall(gate.call)})` : ""}`),
        ...(gap ? [`style fonts differ on screen: ${gap.words} (update the bible: notes brief; or set the layers back: edit set_font)`] : [])];
      if (!items.length) return "";
      return `a final render also needs: ${items.slice(0, 4).join(", ")}${items.length > 4 ? `, +${items.length - 4}` : ""}`;
    } catch { return ""; }
  }

  // The gates as one line: "to final: 1) notes intents 2) look viewer, ... 3) render final".
  // `calls`: each step with its ready call, in the order to send them (the final render's refusal).
  const toFinalLine = (gates, lead = "to final:", calls = false) => `${lead} ${[...gates.map((gate) => (calls && gate.call ? `${gate.words}: ${callText(gate.call)}` : gate.words)), "render final"].map((words, index) => `${index + 1}) ${words}`).join(" ")}`;

  // A final render's refusal with every gate still open named after its own words (finalGates);
  // its code and next call stay. The refusing gate is listed even when only the render's own
  // check (with pixels) found it. Other errors pass through unchanged.
  async function withOpenGates(error, record, scenes, options) {
    const meta = caller.getStore() ?? {};
    if (!(error instanceof AgentError)) return error;
    // The person's own render, or one they approved, lists no gates, but still sees what is waived.
    // The person's own render: the dashboard shows the waived checks as chips beside this sentence.
    if (meta.by === "you") return error;
    if (meta.reviewed || meta.approved) {
      error.message = `${error.message}${await waivedNote(record.document)}`;
      return error;
    }
    let gates;
    try { gates = await finalGates(record, { scenes, options }); } catch { return error; }
    // A still waits only for the stops and the check.
    if (isStillFormat(options.format)) gates = gates.filter((gate) => ["stops_open", "check_failed", "check"].includes(gate.code));
    const family = (code) => code.replace(/_(needed|open|unchecked|failed)$/, "");
    if (!gates.some((gate) => family(gate.code) === family(error.code)))
      gates.unshift({ code: error.code, words: error.code === "check_failed" ? 'check fix:"auto", then fix the findings named here' : `clear ${error.code}` });
    let fonts = "";
    try {
      const document = record.document;
      const { findings } = await ctx.findingsFor(document, { fonts: await ctx.fontsFor(document), codes: await ctx.syncCodes(document.id, document) });
      const gap = bibleFontGap(findings, document, await ctx.syncCodes(document.id, document), await agentState.read(document.id));
      if (gap) fonts = ` The style bible's fonts differ from the screen (${gap.words}); update the bible to the screen: ${callText(gap.update)} or set the layers back: ${callText(gap.back)}.`;
    } catch { /* the gates above stand without it */ }
    error.message = `${error.message} ${toFinalLine(gates, "A final render still needs:", true)}.${fonts}${await waivedNote(record.document)}`;
    return error;
  }

  // " 39 waived (crop_no_subject 17, held_static 9).": how many findings the agent called fine, shown at
  // the last step (the final gate's refusal and the final render's receipt); "" when none is waived.
  async function waivedNote(document) {
    const line = waivedLine(await ctx.waiversInUse(document));
    return line ? ` ${line}.` : "";
  }

  // The fixed call for a refusal: the code's own step, the suggestion kino made (didYouMean)
  // put in place of what was sent, or reading the project.
  async function errorNext(verb, asked, data, projectId) {
    const suggestion = Array.isArray(data.didYouMean) ? data.didYouMean[0] : null;
    switch (data.error) {
      case "unknown_verb": return suggestion ? nextOf(suggestion, asked) : STATUS_CALL;
      case "unknown_project": case "no_project": case "archived": return nextOf("project", { action: "list" });
      case "exists": return asked.id ? nextOf("project", { action: "open", id: asked.id }) : STATUS_CALL;
      case "no_previous_look": return nextOf("look", {});
      case "check_failed": return nextOf("check", { fix: "auto" });
      case "conflict": return STATUS_CALL;
      default: break;
    }
    if (suggestion) {
      // The name kino could not find, as its reason quotes it ("box"), is swapped where it was
      // sent (targets: ["box"]); otherwise the closest top-level word (a mode, an action).
      const missing = /"([^"]+)"/.exec(data.reason ?? "")?.[1];
      const fixed = (missing && opWithName(asked, missing, suggestion)) || withSuggestion(asked, suggestion);
      if (fixed) return nextOf(verb, fixed);
    }
    if (verb === "edit" && data.type) return nextOf("library", { topic: "op", name: data.type });
    // A call refused for a field it lacks: the same call with that field as a slot to fill.
    const filled = data.error === "bad_input" ? missingFieldCall(verb, asked) : null;
    if (filled) return filled;
    return projectId ? buildNext(projectId) : STATUS_CALL;
  }

  // The direction's advice calls (brief.mjs nextMove), not a waiting stop's answer or a redo's
  // fix. A stop to ask still comes in the build steps, after the check (openStops).
  const isAdvice = (next) => (next.tool === "notes" && ["brief", "set_plan", "needs", "checkpoint"].includes(next.input?.action))
    || (next.tool === "library" && (next.input?.topic === "inspire" || next.input?.topic === "footage"));

  // A video with something on screen (a layer that is not audio, outside components).
  const hasLayers = (document) => document.scenes.some((scene) => !scene.isComponent && (scene.layers ?? []).some((layer) => layer.type !== "audio"));

  // An edit of what the agent just read: the layer or animation `target` names first (a name,
  // code or selector), with its first field when an edit sets that field. A scene, or nothing
  // found, leaves the layer for the agent to name.
  // Several targets (an inspect of 2 or more layers) give one op each in the same edit, so the
  // agent changes them in one call, not one per layer (at most INSPECT_OPS_MOST).
  const INSPECT_OPS_MOST = 4;

  async function changeCall(record, target, field) {
    const targets = (Array.isArray(target) ? target : [target]).filter((each) => each != null && each !== "").slice(0, INSPECT_OPS_MOST);
    const found = [];
    if (targets.length) {
      const codes = await ctx.syncCodes(record.document.id, record.document);
      const resolver = createResolver(record.document, codes);
      for (const each of targets) {
        try {
          const { first } = inspectTargets(resolver, codes, { targets: [each] });
          if (first && !found.some((entry) => entry.name === first.name)) found.push(first);
        } catch { /* not found */ }
      }
    }
    const ops = (found.length ? found : [null]).map((first) => {
      const kind = first?.kind === "animation" ? "animation" : "layer";
      const properties = { [editableField(kind, field) ? field : "<field>"]: "<new value>" };
      if (kind === "animation") return { op: "update_animation", animation: first.name, properties };
      return { op: "update_layer", layer: first?.kind === "layer" ? first.name : "<the layer to change>", properties };
    });
    return nextOf("edit", { ops });
  }

  // When state.origin names a word the subject is known for and the person gave no footage of their
  // own, a footage search, a footage scan or an inspire search is followed by the footage search for
  // "<about quote> <word>" and then a scan wanting the word (next-call.mjs originFootage). Else null.
  async function originFootageFor(projectId) {
    const record = await store.getProject(String(projectId)).catch(() => null);
    if (!record) return {};
    const state = await agentState.read(record.document.id).catch(() => null);
    if (!state?.origin?.words?.length) return {};
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    return { state, found: originFootage({ origin: state.origin, about: state.brief?.fields?.about, footage: state.footage, personClips: personClipCount(record.document, media) }) };
  }

  async function originFootageCall(input, reply, projectId) {
    if (!["footage", "inspire"].includes(input?.topic)) return null;
    const { state, found } = await originFootageFor(projectId);
    return originFootageNext({ found, topic: input.topic, input, footage: state?.footage, reply });
  }

  // The next call for an answer that did not name one.
  async function nextCallFor(verb, input, reply, projectId) {
    // The subject's origin footage comes before the answer's own next call (originFootageCall).
    if (!reply.isError && verb === "library" && projectId) {
      const origin = await originFootageCall(input, reply, projectId);
      if (origin) return origin;
    }
    if (reply.nextCall) return reply.nextCall;
    const data = reply.data ?? {};
    const asked = cleanInput(input);
    if (data.held || data.crew) return STATUS_CALL;
    // A write refused while a stop waits: the stop's own next call (record their reply).
    if (data.waiting && !reply.isError) return buildNext(projectId);
    if (data.status === "awaiting_approval") return verb === "render" && data.id ? nextOf("render", { action: "wait", job: data.id }) : STATUS_CALL;
    if (reply.isError) return errorNext(verb, asked, data, projectId);
    if (!projectId) {
      const first = data.projects?.[0];
      return first ? nextOf("project", { action: "open", id: first.id }) : nextOf("project", { action: "create", id: "<short-id>", name: "<name>", width: 1920, height: 1080, duration: 15 });
    }
    if (verb === "render") {
      const job = data.job ? ctx.renders.get(String(data.job)) : null;
      if (job && !["done", "failed", "canceled"].includes(data.status)) return nextOf("render", { action: "wait", job: job.id });
      if (job?.quality === "final" && data.status === "done") return STATUS_CALL;
    }
    if (verb === "project") {
      if (asked.action === "import" && typeof data.src === "string" && /\.riv$/i.test(data.src)) {
        // A Rive file plays in a script layer with kino's player, as big as the video.
        const record = await store.getProject(String(projectId)).catch(() => null);
        const scene = record?.document?.scenes?.[0];
        return nextOf("edit", { ops: [riveLayerOp(data.src, scene ? { width: scene.width, height: scene.height } : {})] });
      }
      if (asked.action === "import" && typeof data.src === "string") {
        const layerType = data.kind === "audio" || /\.(mp3|wav|m4a|aac|ogg|flac|opus)$/i.test(data.src) ? "audio" : /\.(png|jpe?g|gif|webp|svg|avif)$/i.test(data.src) ? "image" : "video";
        return nextOf("edit", { ops: [{ op: "add_layer", layerType, name: layerType === "audio" ? "music" : "clip",
          properties: { src: data.src, ...(layerType === "video" && typeof data.log === "string" ? { log: data.log } : {}) } }] });
      }
      if (["list", "duplicate"].includes(asked.action) && data.projects?.[0]) return nextOf("project", { action: "open", id: data.projects[0].id });
      if (asked.action === "archive") return nextOf("project", { action: "list" });
    }
    if (verb === "library" && asked.topic === "op") {
      const name = Array.isArray(asked.name) ? asked.name[0] : String(asked.name ?? "").split(",")[0].trim();
      const example = name ? exampleFor(name) : null;
      if (example) return nextOf("edit", { ops: [example] });
    }
    if (verb === "history" && (asked.action ?? "list") !== "list") return nextOf("look", { mode: "changed" });
    if (verb === "check" && data.autoFixes && !data.applied) return nextOf("check", { fix: "auto" });
    // A read leads to a change of what was read: the inspected layer, or what a look showed
    // (after a check of this revision). A review, versus, viewer or changed look follows the
    // build steps, and so does every answer while a stop waits for the person, and on a video
    // with nothing on screen yet (its brief, then a compose).
    const reads = verb === "inspect" || (verb === "look" && !["review", "versus", "viewer", "changed"].includes(asked.mode));
    const record = reads ? await store.getProject(String(projectId)).catch(() => null) : null;
    const state = record ? await agentState.read(record.document.id) : null;
    if (state && !waitingStop(state) && hasLayers(record.document)) {
      if (verb === "inspect") {
        // layer and layers name the targets too (kino inspect layer=title).
        const named = asked.targets ?? asked.layers ?? asked.layer;
        const targets = Array.isArray(named) ? named : String(named ?? "").split(",").map((name) => name.trim());
        const fields = Array.isArray(asked.fields) ? asked.fields : typeof asked.fields === "string" ? asked.fields.split(",") : [];
        return changeCall(record, targets, String(fields[0] ?? "").split(",")[0].trim());
      }
      if (state.checked?.rev !== record.revision) return checkCall(state);
      return changeCall(record, asked.anim ?? asked.layer);
    }
    return buildNext(projectId, { advice: ADVICE_VERBS.includes(verb) || (verb === "library" && asked.topic === "guide"), suggestion: reply.suggestion ?? null });
  }

  return { buildNext, FINAL_CALL, finalGates, finalNeedsNote, hasLayers, nextCallFor, originFootageFor, toFinalLine, waivedNote, withOpenGates };
}
