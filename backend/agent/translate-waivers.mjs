// Waiver validation and target resolution extracted from backend/agent/translate.mjs.
// Handles waive_check and unwaive_check rules, person-quote verification, target globs/scenes,
// and coverage notes.
import { RULES } from "../../engine/quality/index.js";
import { closest, ReferenceError } from "./refs.mjs";
import { refId } from "../inspire.mjs";
import { DRAWN_HOLD_SECONDS, RANGE_ROW_WORDS, isDrawnHoldWaiver, rangeRowsOf } from "./checks.mjs";
import { plural } from "./describe.mjs";

// Findings about what a viewer sees: the agent fixes them; only the person's words keep one.
export const VIEWER_WAIVERS = new Set(["screen_unreadable", "frozen_picture", "frozen_screen", "frozen_footage", "held_static", "hook_readable", "text_slides", "template_end", "ending_seen", "clip_reuse", "music_stall", "crop_no_subject", "shape_guess"]);
// Findings about a face or a subject cut by the frame: waivable only on named layers looked at.
export const SUBJECT_WAIVERS = new Set(["head_cut_off", "narrow_window"]);

// Findings that cover a whole scene (a still hold, text over a still, the ending, a stalled song):
// the person's words keep one by naming the scene. SCENE_ONLY ones never name a layer, so a
// waiver on a layer would be saved and cover nothing: it is refused with a sentence saying so.
const SCENE_WIDE_WAIVERS = new Set(["held_static", "hook_readable", "text_slides", "ending_seen", "music_stall"]);
const SCENE_ONLY_WAIVERS = new Set(["text_slides", "ending_seen", "music_stall", "reference_kinds"]);
// Waiver codes that are not rules in the registry: the gates (review.mjs, viewer.mjs, needs.mjs,
// brief.mjs, critique.mjs, footage-finder/step.mjs, service.mjs REFERENCE_WAIVER) and the findings
// of checks.mjs and av-offset.mjs.
const WHOLE_VIDEO_GATES = ["review", "reference", "viewer", "needs", "treatments", "critique", "footage", "spoiler"];
const WAIVER_GATES = [...WHOLE_VIDEO_GATES,
  "missing_media", "empty_text", "off_canvas", "past_scene_end", "missing_font", "missing_glyphs", "av_offset"];
// Rules another chain adds to the registry (engine/quality/index.js): known by name before they land.
const NEW_RULE_CODES = ["shape_guess", "narrow_window", "ask_unmet"];
// Every code a waiver may name: the rule registry, the gates and the new rules.
const KNOWN_WAIVER_CODES = new Set([...RULES.map((entry) => entry.code), ...WAIVER_GATES, ...NEW_RULE_CODES]);
// Names and codes become IDs, in place.
// A refused waiver, with its code and the video layers it named (a layer, a list, a glob, "*", or
// the layers of a scene), as layer IDs. The service answers with the fix for them.
// Waivers whose reason must name a reference moment the agent labeled type (library inspire "seen").
const TYPE_EVIDENCE_WAIVERS = new Set(["default_font", "type_seen"]);
// How near (seconds) the named moment must be to a labeled one.
const TYPE_MOMENT_GAP = 0.5;

// What each person-words waiver is about, and the fix to try first (the default text is for what viewers see).
const PERSON_WORDS_ABOUT = {
  crop_no_subject: { about: "who stays in the frame", fix: "mark_subject the part you mean, or frame_shot the layer (kino's own crop)" },
  shape_guess: { about: "the frame's shape", fix: 'ask which shape they want and save it as plays_on by "you" with their quote, or make the scene the shape the footage has' },
};
const HANDED_OVER = /^\s*(?:it'?s\s+)?(?:your call|up to you|you decide|you pick|whatever you think|ok(?:ay)?|yes|approve[ds]?|looks good|fine)[\s.!]*$/i;

const validPersonQuote = (quote, minWords) => Boolean(quote) && !HANDED_OVER.test(quote) && quote.split(/\s+/).length >= minWords;
const withPersonQuote = (reason, quote, fallback) => `${String(reason ?? "").trim() || fallback} (the person: "${quote.slice(0, 200)}")`;

/**
 * default_font or type_seen: throws unless the reason names "yt:<id> @<seconds>" where <id> is a
 * saved reference (seenRefs: [{id, seen:[{at, kinds}]}], inspire savedFingerprints labeled) with a
 * moment labeled kind type within TYPE_MOMENT_GAP. The refusal lists the labeled moments to pick from.
 */
function typeMomentProblem(operation, seenRefs) {
  const code = operation.code;
  const typed = seenRefs.map((ref) => ({ id: refId(ref.id) ?? ref.id, at: (ref.seen ?? []).filter((entry) => (entry?.kinds ?? []).includes("type") && Number.isFinite(entry.at)).map((entry) => entry.at) }));
  const anyTyped = typed.find((ref) => ref.at.length);
  const example = anyTyped ? `"as in ${anyTyped.id} @${anyTyped.at[0]}"` : '"as in yt:<id> @<seconds>"';
  const label = 'library {topic:"inspire", name:"seen yt:<id> @<seconds> type: <what the type is>"}';
  const named = [...String(operation.reason ?? "").matchAll(/\byt:([\w-]{6,})\s*@\s*(\d+(?:\.\d+)?)/gi)].map((match) => ({ id: refId(`yt:${match[1]}`), at: Number(match[2]) }));
  if (named.some((pair) => typed.some((ref) => ref.id === pair.id && ref.at.some((at) => Math.abs(at - pair.at) <= TYPE_MOMENT_GAP)))) return;
  if (!anyTyped) throw new Error(`${code} names a moment you labeled type ("as in yt:<id> @<seconds>"); none of your saved references has one. Label what you see first: ${label}, or take the finding's fix.`);
  if (!named.length) throw new Error(`${code} names a moment you labeled type (${example}) in its reason.`);
  const [first] = named;
  const ref = typed.find((entry) => entry.id === first.id);
  const where = !ref ? `${first.id} is not a saved reference (labeled type: ${anyTyped.id} @${anyTyped.at.join(", ")})`
    : `${first.id} @${first.at} is not one (labeled: ${ref.at.length ? ref.at.join(", ") : `none; label it with ${label}`})`;
  throw new Error(`${code} names a moment you labeled type (${example}); ${where}.`);
}

function refusedWaiver(error, operation, resolver, document) {
  const ids = new Set();
  for (const ref of [operation.target].flat()) {
    if (typeof ref !== "string") continue;
    try {
      if (/[*?]/.test(ref)) resolver.matchAll(ref, "layer").forEach((id) => ids.add(id));
      else ids.add(resolver.resolve(ref, "layer"));
    } catch {
      try {
        const sceneId = resolver.resolve(ref, "scene");
        (document?.scenes ?? []).find((scene) => scene.id === sceneId)?.layers.forEach((layer) => ids.add(layer.id));
      } catch { /* a name that is neither: nothing to offer for it */ }
    }
  }
  const layers = [...ids].filter((id) => resolver.layerTypeOf(id) === "video");
  return Object.assign(error, { waive: { code: operation.code, layers } });
}

function validateWaiveCheck(operation, resolver, document) {
  const code = operation.code;
  const targetsStar = operation.target === "*" || (Array.isArray(operation.target) && operation.target.includes("*"));
  const refuseStar = (message) => { throw refusedWaiver(new Error(message), operation, resolver, document); };

  if (typeof code === "string" && code && !KNOWN_WAIVER_CODES.has(code)) {
    const suggestions = closest(code, [...KNOWN_WAIVER_CODES]);
    throw Object.assign(new Error(`waive_check: "${code}" is not a check rule or a gate. Did you mean ${suggestions.join(", ")}? library {topic:"rules"} lists the rules.`), { suggestions });
  }
  // shape_guess: only the person naming a shape keeps one (brief plays_on), so no waiver passes it.
  if (code === "shape_guess")
    throw new Error('shape_guess is kept only by the person naming a shape: notes {action:"brief", fields:{plays_on:{text:"<the shape>", by:"you", quote:"<their words naming it>"}}}. Else take its fix (check names the update_scene + frame_shot call).');
  // A reference_range waiver keeps only the rows its reason names (brightness, darks, brights, color, pace).
  if (code === "reference_range" && !rangeRowsOf(operation.reason).length)
    throw new Error(`waive_check reference_range keeps only the rows its reason names: say which (${RANGE_ROW_WORDS}) and why; the others stay open.`);
  // default_font and type_seen: the reason names a moment of a saved reference that was labeled type.
  if (TYPE_EVIDENCE_WAIVERS.has(code) && resolver.seenRefs?.length) typeMomentProblem(operation, resolver.seenRefs);

  // A drawn hold (checks.mjs DRAWN_HOLD): the agent may keep it on named layers; target:"*" stays refused.
  const drawnHold = !operation.quote && isDrawnHoldWaiver(operation);
  if (drawnHold && targetsStar) refuseStar(`waive_check ${code} names the layers whose drawn hold is meant, not target:"*".`);
  if (drawnHold) resolver.notes?.push(`waive_check ${code} (drawn hold) keeps holds under ${DRAWN_HOLD_SECONDS} s on ${[operation.target].flat().join(", ")}${code === "frozen_footage" ? " where the file itself holds the pose (its measured line says so); a stop the edit made or" : ";"} a longer still stays open`);

  // What a viewer sees (an unreadable screen, a frozen picture, slides, a template end) is the person's call.
  if (VIEWER_WAIVERS.has(code) && !drawnHold) {
    const quote = typeof operation.quote === "string" ? operation.quote.trim() : "";
    const own = PERSON_WORDS_ABOUT[code];
    // frozen_picture on drawn animation: the agent's own way to keep a held cel (checks.mjs DRAWN_HOLD).
    const drawnRoute = ["frozen_picture", "frozen_footage"].includes(code) ? ` A held cel of drawn animation (under ${DRAWN_HOLD_SECONDS} s) is yours to keep: say "drawn hold" in reason, on the named layers.` : "";
    if (!validPersonQuote(quote, 4))
      throw refusedWaiver(new Error(`${code} is ${own ? `about ${own.about}` : "what viewers see"}: fix it (${own ? own.fix : 'its finding\'s fix, or check {fix:"auto"}'}), do not waive it. Only the person can keep it: when they asked for it in their own words, send waive_check with quote (their words about this, word for word; "your call" is not one) and the layers it covers.${drawnRoute}`), operation, resolver, document);
    if (targetsStar) refuseStar(`waive_check ${code} names the layers the person kept, not target:"*".`);
    operation.reason = withPersonQuote(operation.reason, quote, "the person kept it");
  }
  // A face cut by the frame can be meant (a feet shot), so these stay waivable by named layers, never "*".
  if (SUBJECT_WAIVERS.has(code) && targetsStar)
    refuseStar(`waive_check ${code} names the layers whose cut is meant (look {mode:"source"} shows each), not target:"*".`);
  // soft_upscale: a picture blown up past 2x is per layer too; one "*" would keep every blurry clip.
  if (code === "soft_upscale" && targetsStar)
    refuseStar('waive_check soft_upscale names the layers whose softness is meant (look {mode:"source"} shows each), not target:"*".');

  // ask_unmet: the video never shows what the person's subject search found everywhere; reason must name the word.
  if (code === "ask_unmet") {
    const words = (resolver.origin?.words ?? []).map((entry) => String(entry?.word ?? "")).filter(Boolean);
    if (!words.length) throw new Error("waive_check ask_unmet: this project has no origin word (the subject search found none), so there is nothing to waive.");
    const reason = String(operation.reason ?? "");
    const said = (word) => new RegExp(`(?<![\\p{L}\\p{N}])${word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\p{L}\\p{N}])`, "iu").test(reason);
    if (!words.some(said)) throw new Error(`waive_check ask_unmet names the origin word in its reason (${words.map((word) => `"${word}"`).join(", ")}) and why the video does without it.`);
  }
  // no_music: silence is the person's call. Their words (quote) mark the waiver as theirs.
  if (code === "no_music" && typeof operation.quote === "string") {
    const quote = operation.quote.trim();
    if (validPersonQuote(quote, 3)) operation.reason = withPersonQuote(operation.reason, quote, "the person asked for silence");
  }
  // effect_fit: an effect kept on purpose still has a reason in the song or the footage (a named cue).
  if (code === "effect_fit") {
    const named = /cue:([^\s,;)]+)/.exec(String(operation.reason ?? ""))?.[1];
    if (!named || !(document?.cues ?? []).some((cue) => cue.name === named))
      throw new Error(`waive_check effect_fit names the cue that motivates the effect in its reason ("on the punch at cue:<name>")${named ? `; there is no cue ${named}` : ""}. No cue motivates it: take the effect off.`);
  }
  // type_seen: kino has no default type look, so a look kept from the last project must name a project reference.
  if (code === "type_seen") {
    const named = [...String(operation.reason ?? "").matchAll(/\byt:([\w-]{6,})/gi)].map((match) => match[1]);
    // Both sides as reference ids (refId: a link or a bare id becomes yt:<id>), matched exactly.
    const own = new Set((resolver.references ?? []).map(refId).filter(Boolean));
    if (!named.length) throw new Error('waive_check type_seen names the reference that chose this type in its reason ("set like the title in yt:<id>"). No reference chose it: take the type from your references and this footage instead.');
    if (!named.some((id) => own.has(refId(`yt:${id}`))))
      throw new Error(`waive_check type_seen names yt:${named[0]}, which is not a reference of this project (a style line's ref or a saved Inspire reference). Save it (library inspire, name "save yt:${named[0]}", take "<what this edit takes>") and study it, or take the type from the references this project has.`);
  }
  // reference_kinds: the edit lacks a kind its own references show; plain on purpose requires the person's stored quote.
  if (code === "reference_kinds") {
    const spans = [...String(operation.reason ?? "").matchAll(/["“]([^"”]{3,})["”]/g)].map((match) => match[1].trim()).sort((a, b) => b.length - a.length);
    const quote = (typeof operation.quote === "string" ? operation.quote.trim() : "") || spans[0] || "";
    const fixFirst = 'check {rules:["reference_kinds"]} names each kind your references show and the library search for it: make your own version, not a copy.';
    if (!validPersonQuote(quote, 3))
      throw new Error(`${fixFirst} Plain on purpose is the person's call: send waive_check {code:"reference_kinds", target:"<scene>", reason:"<why>", quote:"<their words, as they typed them>"} (3 or more words, not "your call").`);
    const problem = resolver.storedQuoteProblem ? resolver.storedQuoteProblem(quote) : { missing: true };
    if (problem)
      throw new Error(`${fixFirst} The quote "${quote.slice(0, 80)}" is not in the person's stored words: ${problem.missing ? 'no message of theirs is stored; save it first (notes brief ask:"<their message, pasted whole>")' : problem.none ? 'ask is "none", so only a logged reply counts' : `closest: "${problem.closest}"`}. Copy their exact words, or take the fix.`);
    // Their words must say what is plain, not only be theirs ("make it hit hard" keeps nothing plain).
    const unclear = resolver.plainQuoteProblem?.(quote);
    if (unclear)
      throw new Error(`${fixFirst} The quote "${quote.slice(0, 80)}" is theirs but does not say what is plain (name a kind such as type, text, color, effects, graphics or overlay, or say plain, raw, simple, clean, minimal, just cuts, as is). ${unclear.closest ? `Closest of their sentences that does: "${unclear.closest}".` : "None of their stored sentences does: take the fix."}`);
    operation.reason = withPersonQuote(operation.reason, quote, "the person asked for it plain");
  }
  delete operation.quote;
  if (code === "reference_range") operation.detail = rangeRowsOf(operation.reason).join("+");
  else if (operation.detail !== undefined && typeof operation.detail !== "string") delete operation.detail;
}

/** Validates waive_check / unwaive_check, resolves target IDs/globs, and records batch notes. */
export function resolveWaiver(operation, type, resolver, document) {
  if (type !== "waive_check" && type !== "unwaive_check") return;
  const resolve = (value, kind, hint) => resolver.resolve(value, kind, hint);
  if (type === "waive_check") validateWaiveCheck(operation, resolver, document);

  if (operation.target !== "*" && (typeof operation.target === "string" || Array.isArray(operation.target))) {
    const sceneOnly = type === "waive_check" && SCENE_ONLY_WAIVERS.has(operation.code);
    const needsScene = () => new Error(`waive_check ${operation.code}: its finding covers a whole scene and names no layer, so a layer waiver would cover nothing. Name the scene the person kept (target:"s1", with their quote).`);
    const one = (ref) => {
      if (sceneOnly && typeof ref === "string" && /[*?]/.test(ref)) throw needsScene();
      if (typeof ref === "string" && /[*?]/.test(ref)) {
        const matched = resolver.matchAll(ref, "layer");
        if (!matched.length) throw new ReferenceError(`No layer name matches "${ref}".`, { ref, kind: "layer" });
        // "**", "?*" or "s*" is "*" in disguise: a glob that reaches every layer of the project covers
        // shots nobody looked at, so these codes refuse it (a lone layer in a one-layer project is fine).
        if (type === "waive_check" && (VIEWER_WAIVERS.has(operation.code) || SUBJECT_WAIVERS.has(operation.code))) {
          const everyLayer = resolver.matchAll("*", "layer").length;
          if (!/[^*?]/.test(ref) || (everyLayer > 1 && matched.length >= everyLayer))
            throw refusedWaiver(new Error(`waive_check ${operation.code} names the layers whose cut or look is meant: the glob "${ref}" reaches every layer of the project, like target:"*". Name the layers (a list, or a glob that leaves some out, such as "shot-*").`), operation, resolver, document);
        }
        return matched;
      }
      // A name that is both a layer and a scene (a shot layer named "s1" in scene s1): a scene-wide
      // finding is waived on its scene; any other waiver must say which, so it is never saved on
      // the wrong one and left matching nothing.
      // Only an exact scene match counts: a near-miss guess ("rain" for scene "main") is no twin.
      let sceneToo = null;
      if (type === "waive_check" && typeof ref === "string") {
        const fixed = resolver.fixes.length;
        try { sceneToo = resolve(ref, "scene"); } catch { sceneToo = null; }
        if (resolver.fixes.length > fixed) { resolver.fixes.length = fixed; sceneToo = null; }
      }
      if (sceneToo && (sceneOnly || SCENE_WIDE_WAIVERS.has(operation.code) || WHOLE_VIDEO_GATES.includes(operation.code))) return [sceneToo];
      let layerId;
      try { layerId = resolve(ref, "layer"); } catch (error) {
        let scene;
        try { scene = resolve(ref, "scene"); } catch { throw error; }
        // A scene covers every layer in it, shots nobody looked at: these name layers (whole-scene findings name the scene).
        if (type === "waive_check" && !SCENE_WIDE_WAIVERS.has(operation.code) && (VIEWER_WAIVERS.has(operation.code) || SUBJECT_WAIVERS.has(operation.code)))
          throw refusedWaiver(new Error(`waive_check ${operation.code} names layers, not the scene "${ref}": a scene waiver covers every shot in it. Name the layers (a list, or a glob such as "shot-*").`), operation, resolver, document);
        return [scene];
      }
      if (sceneOnly) throw needsScene();
      if (sceneToo && sceneToo !== layerId)
        throw new Error(`waive_check ${operation.code}: "${ref}" names both a layer and a scene. Name the layer by its code (${resolver.codeOf?.(layerId) ?? layerId}) or the scene by its name (${resolver.nameOf?.("scene", sceneToo) ?? sceneToo}), whichever its finding names.`);
      return [layerId];
    };
    if (!operation.target.length || (Array.isArray(operation.target) && operation.target.includes("*")))
      throw new Error(`${type} target names layers or scenes (a list, or a glob such as "arch-*"); target:"*" alone waives the whole project.`);
    const ids = [...new Set([operation.target].flat().flatMap(one))];
    operation.target = ids.length === 1 ? ids[0] : ids;
    // A waiver keeps a shot the agent looked at. Callers that do not record looks leave
    // resolver.sourceLooks undefined: nothing is refused then.
    const unlooked = type === "waive_check" && SUBJECT_WAIVERS.has(operation.code) && resolver.sourceLooks ? ids.find((id) => !resolver.sourceLooks[id]) : null;
    if (unlooked) {
      const name = resolver.nameOf("layer", unlooked) ?? unlooked;
      throw Object.assign(new Error(`${operation.code} on ${name}: look at its source first (look {mode:"source", layer:"${name}"}): a waiver keeps a shot you looked at; marking what you see (mark_subject) clears it without one.`), { code: "look_first" });
    }
  }

  const keys = [operation.target].flat().map((target) => `${operation.code} ${target}`);
  if (type === "waive_check") {
    for (const key of keys) (resolver.batchWaivers ??= new Set()).add(key);
    // A waiver on "*" or on every layer of a per-layer rule covers shots nobody looked at: allowed,
    // but the receipt says how many layers it covers.
    const everyLayer = new Set(resolver.matchAll("*", "layer"));
    const perLayer = KNOWN_WAIVER_CODES.has(operation.code) && !WHOLE_VIDEO_GATES.includes(operation.code) && !SCENE_ONLY_WAIVERS.has(operation.code);
    const covers = operation.target === "*" ? everyLayer.size : [operation.target].flat().filter((id) => everyLayer.has(id)).length;
    if (perLayer && covers && (operation.target === "*" || (covers >= everyLayer.size && everyLayer.size > 1)))
      resolver.notes.push(`waive_check ${operation.code} covers ${plural(covers, "layer")}`);
  } else {
    const had = new Set([...(document?.checkWaivers ?? []).map((waiver) => `${waiver.code} ${waiver.target}`), ...(resolver.batchWaivers ?? [])]);
    if (!keys.some((key) => had.has(key))) resolver.fixes.push(`unwaive_check: no ${operation.code} waiver on ${[operation.target].flat().map((id) => resolver.nameOf("layer", id) ?? resolver.nameOf("scene", id) ?? id).join(", ")}, nothing to remove`);
  }
}
