// The building-block operations an agent sends in `edit` (plan §3.4):
//   recipe, compose, variants, pick_variant          make layers and scenes from recipes
//   place, align, distribute, stack, fit             lay layers out (blocks-layout.mjs)
//   set_cue, remove_cue                              named moments that timing can point at
//   set_brand, remove_brand                          brand kits (colours, fonts, logos, feel)
//   make_template, use_template, retime              templates with protected timing
//   shift                                            ripple insert or remove time (engine/speech.js)
//   mark_subject                                     the subject's box on a video's source frame
//   frame_shot                                       kino's own crop (or blurred backdrop) for a hand-placed video
//   split_image                                      a screenshot cut into pieces in place (engine/splitImage.js)
//   board                                            the storyboard (engine/board.js)
// Pre-flight translation lives in blocks-translate.mjs, storyboard ops in blocks-board.mjs,
// scene/camera/timing/template/subject ops in blocks-ops.mjs, and shared helpers in blocks-helpers.mjs.
import { createLayer, createScene, parseDocument } from "../../engine/model.js";
import { nextScenePosition } from "../../engine/sceneLayout.js";
import { composeScene } from "../../engine/blocks/compose.js";
import { buildVideoFormat } from "../../engine/blocks/videoFormats.js";
import { runRecipe, settingsFrom, SETTING_KEYS } from "../../engine/blocks/recipe.js";
import { placeMove, readMoveInput, removeMove, runMove } from "../../engine/blocks/move.js";
import { withCues } from "../../engine/cues.js";
import { footageCueTime } from "../../engine/footageCues.js";
import { MOVES, moveOf } from "../../engine/blocks/moves/index.js";
import { recipeOf, TRANSITION_NAMES } from "../../engine/blocks/recipes/index.js";
import { applyTransition } from "../../engine/blocks/recipes/transitions.js";
import { LOOK_NAMES, lookOf, seededLook, styleFor } from "../../engine/blocks/looks.js";
import { FORMATS, parseFormat } from "../../engine/blocks/formats.js";
import { entranceWindow, resolveAt } from "../../engine/blocks/timing.js";
import { FEELS } from "../../engine/blocks/tokens.js";
import { prepareFontPatches } from "../font-selection.mjs";
import { closest } from "./refs.mjs";
import { createLayoutOps } from "./blocks-layout.mjs";
import { projectSeed } from "../../engine/deck.js";
import { composeLenient, deckComposition, deckFinish } from "../../engine/blocks/deckVariant.js";
import { planEdit } from "../../engine/footage/plan.js";
import { cardLines } from "../../engine/footage/cards.js";
import { footageCues, footageOps } from "../../engine/footage/ops.js";
import { footageBrand, guessTreatment, treatmentFromPick, treatmentNamed } from "../../engine/footage/treatments.js";
import {
  COMPOSE_KEYS, EXTRA_KEYS, LEGACY_LOOK, MOVE_KEYS, PRINTABLE, compositionInput, copyLayers,
  copyText, idBase, idsInDocument, idsInLayers, markedSubjects, mediaFinder, moveInputOf,
  newVariantSet, problem, projectFaces, projectTitle, rawCopyFields, readCompose, rolesOf, round,
  sameAssertion, sceneLabel, sceneOf, setAssertions, slug, suffixFootageOps, variantSet,
} from "./blocks-helpers.mjs";
import {
  BLOCK_OPERATION_TYPES, BOARD_MOVE_ALIASES, blockCreatedIds, blockReferencedIds, blockRules,
  blocksLibraryText, composeRefusal, isBlockOperation, movesLibraryText, needsTiming,
  referenceHelp, translateBlock,
} from "./blocks-translate.mjs";
import { createBoardOps } from "./blocks-board.mjs";
import { createBlockOps } from "./blocks-ops.mjs";

export {
  BLOCK_OPERATION_TYPES, BOARD_MOVE_ALIASES, blockCreatedIds, blockReferencedIds, blockRules,
  blocksLibraryText, composeRefusal, isBlockOperation, movesLibraryText, needsTiming,
  projectFaces, projectTitle, referenceHelp, translateBlock, variantSet,
};

/** The building-block runner the agent service calls for each block op. */
export function createBlockRunner({ fontsFor, listMedia, fontCatalog, operationContext, deckDeals = null, footageFacts = null, footageDeck = null, runOps = null, pictureAlpha = null, clipEvents = null, styleType = null, savedRefs = null, subjectSamples = null, shotColor = null, matchExposure = null, liftShots = null, deblockShots = null, boardPace = null, boardType = null, songGrid = null }) {
  async function fontsOf(document, work) { return work.fonts ??= await fontsFor(document); }
  async function mediaOf(document, work) {
    work.mediaList ??= await listMedia();
    return mediaFinder(work.mediaList, document.id);
  }

  // The brand kit for an op: the one named, or the only one (null when there are none).
  function brandOf(document, name) {
    const brands = document.brands ?? [];
    if (name === undefined || name === null) return brands.length === 1 ? brands[0] : null;
    const found = brands.find((brand) => brand.name === name) ?? brands.find((brand) => brand.name.toLowerCase() === String(name).toLowerCase());
    if (!found) throw problem(`No brand kit "${name}".${brands.length ? "" : " set_brand makes one."}`, closest(String(name), brands.map((brand) => brand.name)));
    return found;
  }

  // The type the project picked, read on every build so a block made again keeps it: the brand
  // kit's fonts, else the style spec's as [display, body], else none. {fonts, note (for the receipt)}.
  async function typeFor(document, brand) {
    if (brand?.fonts?.length) return { fonts: brand.fonts, note: `type from the brand kit ${brand.name}` };
    const spec = await styleType?.(document);
    const style = spec?.fonts;
    const face = style?.display?.family ? style.display : style?.caption?.family ? style.caption : null;
    if (face) {
      const body = style.caption?.family ? style.caption : face;
      return { fonts: [{ family: face.family }, { family: body.family }], note: `type from the style spec: ${face.family}${body.family === face.family ? "" : ` and ${body.family}`}` };
    }
    // A type direction written before any reference type label is the agent's guess: the note says so,
    // and points at the references' lettering (library fonts lists faces from the labels first).
    // With labels (run 8 had two when this note came, and the agent then searched the catalog by name),
    // the note names the fonts call that ranks faces from them.
    if (spec?.type) return { fonts: null, note: `the picked type is ${spec.typeLabeled === false ? "a guess (no reference type label yet) " : ""}'${spec.type}': set style.fonts or set_font to a face for it${spec.typeLabeled === false ? '; label a reference moment type, then library {topic:"fonts"} ranks faces from it' : spec.typeLabeled ? '; library {topic:"fonts"} ranks faces from your reference type labels' : ""}` };
    return { fonts: null, note: null };
  }

  // The look for an op that was given none: the project's seed picks it. {look, note (which look and why)}.
  function lookPick(document, type) {
    const look = seededLook(projectSeed(document.id));
    return { look, note: `look ${look} (seeded${type.note ? `; ${type.note}` : ": no type picked yet; pick from your references"})` };
  }

  // The receipt says which look was picked and why, once for each answer.
  function noteLook(work, who, pick) {
    work.lookNotes ??= new Set();
    if (work.lookNotes.has(pick.note)) return;
    work.lookNotes.add(pick.note);
    work.notes.push(`${who}: ${pick.note}`);
  }

  // The fonts as faces ready to draw (the brand kit's, else `fontList`), downloading them first when needed.
  async function facesOf(document, brand, lookName, text, work, fontList = brand?.fonts) {
    if (!fontList?.length) return null;
    const fonts = await fontsOf(document, work);
    const look = lookOf(lookName);
    const face = async (font, slot, weight) => {
      const layer = { id: `brand-${slot}`, type: "text", text: `${PRINTABLE}${text}`, fontFamily: font.family, fontWeight: weight, fontStyle: "normal", fontSource: "", animations: [], textStyleRanges: [] };
      const [patch] = await prepareFontPatches([layer], { family: font.family, weight }, { fonts, catalog: fontCatalog });
      return { fontFamily: patch.fontFamily, fontSource: patch.fontSource, fontWeight: patch.fontWeight, fontStyle: patch.fontStyle };
    };
    try {
      return {
        display: await face(fontList[0], "display", fontList[0].weight ?? look.fonts.display.weight),
        body: await face(fontList[1] ?? fontList[0], "body", fontList[1]?.weight ?? look.fonts.body.weight),
      };
    } catch (error) { throw problem(`${brand?.fonts === fontList ? `Brand ${brand.name}'s` : "The style spec's"} font: ${error.message}`); }
  }

  // A font family a move's font field asks for, ready to draw, or null when kino has none by that name.
  async function askedFace(document, family, text, work, weight = 700) {
    const fonts = await fontsOf(document, work);
    const layer = { id: "move-font", type: "text", text: `${PRINTABLE}${text}`, fontFamily: family, fontWeight: weight, fontStyle: "normal", fontSource: "", animations: [], textStyleRanges: [] };
    try {
      const [patch] = await prepareFontPatches([layer], { family, weight }, { fonts, catalog: fontCatalog });
      return { fontFamily: patch.fontFamily, fontSource: patch.fontSource, fontWeight: patch.fontWeight, fontStyle: patch.fontStyle };
    } catch { return null; }
  }

  // The alpha grids of the pictures a move names, and of the pictures inside a group it names.
  async function alphasOf(scene, input) {
    const named = new Set(Object.values(input).filter((value) => typeof value === "string"));
    const grids = new Map();
    if (!pictureAlpha || !named.size) return grids;
    for (const layer of scene.layers) {
      if (layer.type !== "image" || grids.has(layer.src)) continue;
      let hit = false;
      for (let at = layer; at && !hit; at = scene.layers.find((entry) => entry.id === at.parentId)) hit = named.has(at.id);
      if (hit) grids.set(layer.src, await pictureAlpha(layer.src).catch(() => null));
    }
    return grids;
  }

  function logoOf(brand, media) {
    const logo = brand?.logos?.[0];
    if (!logo) return null;
    if (logo.text) return { text: logo.text };
    try { return { media: media(logo.media ?? logo.src) }; }
    catch (error) { throw problem(`Brand ${brand.name}'s logo: ${error.message}`); }
  }

  const ops = createBlockOps({
    fontsOf, mediaOf, facesOf, operationContext, subjectSamples, songGrid,
    applyCompose: (...args) => applyCompose(...args),
  });
  const layout = createLayoutOps({
    fontsOf, problem, sceneOf, faceTarget: ops.faceTarget, subjectTarget: ops.subjectTarget, splitCopy: ops.splitCopy,
  });
  const boardOps = createBoardOps({ fontsOf, listMedia, fontCatalog, runOps, savedRefs, liftShots, boardPace, boardType });

  // ---- recipe -------------------------------------------------------------------------------
  async function applyTransitionOp(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    const group = (ref, side) => {
      const id = scene.layers.some((layer) => layer.id === ref) ? ref : (() => { try { return work.resolver?.resolve(ref, "layer"); } catch { return null; } })();
      const layers = scene.layers.filter((layer) => layer.recipe?.instance === id && layer.recipe.name !== "mask-wipe");
      if (!layers.length) throw problem(`${side} must name a recipe in scene ${scene.id}.`, closest(String(ref), scene.layers.filter((layer) => layer.recipe && !layer.recipe.part).map((layer) => layer.id)));
      return layers;
    };
    const outgoing = group(operation.out, "out");
    const incoming = group(operation.in, "in");
    const fonts = await fontsOf(document, work);
    const settings = incoming.find((layer) => !layer.recipe.part)?.recipe.settings ?? {};
    const composition = scene.composition ?? {};
    // The look the incoming recipe saved (a new recipe always saves one; none is an older document).
    const look = settings.look ?? composition.look ?? LEGACY_LOOK;
    const brand = brandOf(document, settings.brand ?? composition.brand);
    const reduced = operation.reduced ?? settings.reduced ?? composition.reduced ?? false;
    const faces = await facesOf(document, brand, look, "", work);
    const style = styleFor({ look, brand, frame: { width: scene.width, height: scene.height }, faces, feel: settings.feel ?? composition.feel ?? null });
    const firstIn = Math.min(...incoming.map((layer) => entranceWindow(layer, fonts)?.[0] ?? Infinity));
    const outReady = Math.max(...outgoing.map((layer) => entranceWindow(layer, fonts)?.[1] ?? 0));
    const lookup = ops.timeLookup(document, scene, fonts, work);
    const at = operation.at !== undefined ? resolveAt(operation.at, lookup) : round(Math.max(0, (Number.isFinite(firstIn) ? firstIn : outReady) - 0.2));
    if (at < outReady - 1e-6) throw problem(`${operation.name} at ${at} s would start before ${operation.out} has finished entering (${round(outReady)} s). Give at ${round(outReady + 0.5)} or later.`);
    const barId = `${operation.id}-bar`;
    scene.layers = scene.layers.filter((layer) => layer.id !== barId);
    const bars = applyTransition(operation.name, { style, frame: { width: scene.width, height: scene.height }, reduced }, { outgoing, incoming, at, id: operation.id });
    const clash = idsInLayers(bars).find((id) => idsInDocument(document).has(id));
    if (clash) throw problem(`The ID ${clash} is already used; give the transition another id.`);
    scene.layers.push(...bars);
    work.notes.push(`${operation.name}: ${operation.out} → ${operation.in} at ${at} s`);
  }

  async function applyRecipe(document, operation, work) {
    if (TRANSITION_NAMES.includes(operation.name)) return applyTransitionOp(document, operation, work);
    const scene = sceneOf(document, operation.sceneId);
    const previous = scene.layers.filter((layer) => layer.recipe?.instance === operation.id);
    const main = previous.find((layer) => !layer.recipe.part && layer.id === operation.id);
    if (!main && document.scenes.some((item) => item.layers.some((layer) => layer.id === operation.id)))
      throw problem(`${operation.id} is a layer no recipe made here; give the recipe a new id.`);
    if (main && main.recipe.name !== operation.name)
      throw problem(`${operation.id} was made by recipe ${main.recipe.name}; use name "${main.recipe.name}" to change it, or give a new id.`);
    // A beat of a composition is changed in the composition, which is composed again.
    const beatIndex = scene.composition?.beats?.findIndex((beat) => beat.id === operation.id) ?? -1;
    if (beatIndex >= 0) {
      const extra = ["at", "look", "brand", "feel", "role", "reduced"].filter((key) => operation[key] !== undefined);
      if (extra.length) throw problem(`${operation.id} is beat ${beatIndex + 1} of the composition; ${extra.join(", ")} belong to compose {scene:"${scene.id}"}.`);
      const beat = { ...scene.composition.beats[beatIndex], ...rawCopyFields(recipeOf(operation.name), operation, scene.composition.beats[beatIndex]) };
      for (const key of SETTING_KEYS) if (operation[key] !== undefined) beat[key] = operation[key];
      if (operation.dur !== undefined) beat.dur = operation.dur;
      for (const key of Object.keys(beat)) if (beat[key] === null) delete beat[key];
      const beats = scene.composition.beats.map((entry, index) => (index === beatIndex ? beat : entry));
      return applyCompose(document, { type: "compose", sceneId: scene.id, beats }, work);
    }

    const definition = recipeOf(operation.name);
    const stored = main?.recipe.settings ?? {};
    const raw = { copy: rawCopyFields(definition, operation, stored.copy ?? {}).copy };
    for (const key of SETTING_KEYS) {
      const value = operation[key] !== undefined ? operation[key] : stored[key];
      if (value !== undefined && value !== null) raw[key] = value;
    }
    // A new recipe without a seed takes the project's seed, so two projects get different layouts
    // (a recipe made before this keeps its old default, 1, and its layout).
    if (raw.seed === undefined && !main) raw.seed = projectSeed(document.id);
    const settings = settingsFrom(definition, raw);
    const extras = {};
    for (const key of EXTRA_KEYS) {
      const value = operation[key] !== undefined ? operation[key] : stored[key];
      if (value !== undefined && value !== null) extras[key] = value;
    }
    const composition = scene.composition ?? {};
    const brand = brandOf(document, extras.brand ?? composition.brand);
    // No look anywhere: a recipe made before looks were seeded stays crisp; a new one takes the
    // brand's or the style spec's type, else the project's seed picks (and the recipe saves it).
    // The picked type is read on every build (a saved look does not stop it); a legacy recipe keeps
    // only its brand's fonts.
    let look = extras.look ?? composition.look;
    const legacy = !look && main;
    const type = await typeFor(document, brand);
    if (legacy) look = LEGACY_LOOK;
    else if (!look) {
      const pick = lookPick(document, type);
      look = extras.look = pick.look;
      noteLook(work, `recipe ${operation.id}`, pick);
    }
    const feel = extras.feel ?? composition.feel ?? null;
    const reduced = extras.reduced ?? composition.reduced ?? false;
    const media = await mediaOf(document, work);
    const fonts = await fontsOf(document, work);
    const faces = await facesOf(document, brand, look, copyText(settings.copy), work, legacy ? brand?.fonts : type.fonts);
    const frame = { width: scene.width, height: scene.height };
    const style = styleFor({ look, brand, frame, faces, feel });

    const others = { ...scene, layers: scene.layers.filter((layer) => layer.recipe?.instance !== operation.id) };
    const skip = new Set(previous.map((layer) => layer.id));
    const start = resolveAt(extras.at ?? "auto", ops.timeLookup(document, others, fonts, work, skip));
    const end = extras.dur !== undefined ? round(start + extras.dur) : null;
    if (end !== null && end > scene.duration + 1e-6)
      throw problem(`${operation.id} would end at ${end} s, after the scene ends (${scene.duration} s). Start it earlier, shorten dur, or lengthen the scene (retime {scene, duration}).`);
    const made = runRecipe(definition, { id: operation.id, settings, style, frame, fonts, start, end, holdUntil: scene.duration, media, logo: logoOf(brand, media), reduced, ...(extras.role ? { role: extras.role } : {}) });
    if (end === null && start + made.staying > scene.duration + 1e-6)
      throw Object.assign(problem(`${operation.id} needs ${made.staying} s from ${start} s to enter and be read, past the scene's end (${scene.duration} s). Start it earlier or lengthen the scene (retime {scene, duration}).`), { staying: made.staying });

    const taken = idsInDocument(document);
    for (const id of idsInLayers(previous)) taken.delete(id);
    const clash = idsInLayers(made.layers).find((id) => taken.has(id));
    if (clash) throw problem(`The ID ${clash} is already used; give the recipe another id.`);
    const top = made.layers.find((layer) => layer.id === operation.id);
    top.recipe = { ...top.recipe, settings: { ...top.recipe.settings, ...extras } };

    const at = scene.layers.findIndex((layer) => layer.recipe?.instance === operation.id);
    const kept = scene.layers.filter((layer) => layer.recipe?.instance !== operation.id);
    scene.layers = at >= 0 ? [...kept.slice(0, at), ...made.layers, ...kept.slice(at)] : [...kept, ...made.layers];
    setAssertions(scene, [...(scene.assertions ?? []).filter((assertion) => !skip.has(assertion.target)), ...made.assertions]);
    work.notes.push(`recipe ${operation.id}${main ? " (made again)" : ""}: ${made.layers.length} layers, ${start}–${end ?? scene.duration} s${made.notes.length ? `; ${made.notes.join("; ")}` : ""}`);
  }

  // ---- move ---------------------------------------------------------------------------------
  async function cueFactsOf(document, scene, at) {
    const events = [];
    const clips = scene.layers.filter((layer) => layer.type === "video" && layer.src).slice(0, 12);
    for (const layer of clips) {
      let measured = null;
      try { measured = clipEvents ? await clipEvents(layer.src) : null; } catch { measured = null; }
      for (const event of measured ?? []) {
        if (event.kind !== "impact" && event.kind !== "light") continue;
        try {
          const placed = footageCueTime(document, layer.id, event.t);
          if (!placed.shown || placed.layer.id !== layer.id) continue;
          const from = event.from !== undefined ? footageCueTime(document, layer.id, event.from).time : undefined;
          events.push({ ...event, at: round(placed.time), media: event.t, layer: layer.id, ...(from !== undefined ? { from: round(from) } : {}) });
        } catch { /* a clip with an animated speed has no steady time: its events are left out */ }
      }
    }
    return { at, cues: document.cues ?? [], events };
  }

  // A move builds a set piece from the scene's layers (engine/blocks/move.js). The same id again
  // removes what it made before and makes it again from its saved settings plus the changes.
  async function applyMove(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    const definition = moveOf(operation.name);
    const stored = scene.moves?.find((entry) => entry.id === operation.id) ?? null;
    if (!stored && document.scenes.some((item) => item.moves?.some((entry) => entry.id === operation.id)))
      throw problem(`The move ${operation.id} is in another scene; give scene, or a new id.`);
    if (stored && (MOVES[stored.name]?.name ?? stored.name) !== definition.name)
      throw problem(`${operation.id} was made by move ${stored.name}; use name "${stored.name}" to change it, or give a new id.`);
    // The cues a move wrote (roll: <id>.1, <id>.2, ... <id>.land) go with it and come back with it.
    // Only the names on its record go, so a cue the agent set itself (hook.hit) stays.
    const dropMoveCues = () => {
      if (!document.cues?.length || !stored?.cues?.length) return;
      document.cues = withCues(document.cues, [], { names: stored.cues });
      if (!document.cues.length) delete document.cues;
    };
    if (operation.remove) {
      const before = scene.layers.length;
      removeMove(scene, operation.id);
      dropMoveCues();
      work.notes.push(`removed move ${operation.id}: ${before - scene.layers.length} of its layers and the animations it put on your layers (your layers keep their place in the stack)`);
      return;
    }
    const given = moveInputOf(definition, operation);
    const settings = { ...(stored?.settings ?? {}) };
    for (const key of MOVE_KEYS) if (operation[key] !== undefined) settings[key] = operation[key];
    for (const [key, value] of Object.entries(given)) settings[key] = value;
    for (const key of Object.keys(settings)) if (settings[key] === null) delete settings[key];
    const input = readMoveInput(definition, Object.fromEntries(Object.keys(definition.fields).filter((key) => settings[key] !== undefined).map((key) => [key, settings[key]])));
    if (definition.needsAt && settings.at === undefined) throw problem(`${definition.name} needs at: when it starts.`);

    // What the move made before is taken away first, so it times itself against the rest.
    removeMove(scene, operation.id);
    const composition = scene.composition ?? {};
    const brand = brandOf(document, settings.brand ?? composition.brand);
    // No look anywhere: a move made before looks were seeded stays crisp; a new one is seeded and saves it.
    let look = settings.look ?? composition.look;
    const legacy = !look && stored;
    const type = await typeFor(document, brand);
    if (legacy) look = LEGACY_LOOK;
    else if (!look) {
      const pick = lookPick(document, type);
      look = settings.look = pick.look;
      noteLook(work, `move ${operation.id}`, pick);
    }
    const media = await mediaOf(document, work);
    const fonts = await fontsOf(document, work);
    // A move writes in the brand's fonts, else in the font the project's own text uses (captions
    // and titles match the rest of the video), else the style spec's, else in the look's fonts.
    const faces = await facesOf(document, brand, look, copyText(input), work) ?? projectFaces(document) ?? (legacy ? null : await facesOf(document, brand, look, copyText(input), work, type.fonts));
    const frame = { width: scene.width, height: scene.height };
    const style = styleFor({ look, brand, frame, faces, feel: settings.feel ?? composition.feel ?? null });
    const start = resolveAt(settings.at ?? "auto", ops.timeLookup(document, scene, fonts, work));
    // A move at a cue (a beat, hit, accent or song section) lands on it: its peak, impact or cut
    // sits on the cue's time, so it starts that much earlier (motion that started on hits trailed
    // them by 3 to 4 frames). align:"start" keeps it starting there; seconds start there unless align says.
    const align = settings.align ?? (definition.lands && typeof settings.at === "string" && /^\s*cue:/.test(settings.at) ? "land" : "start");
    const alphas = await alphasOf(scene, input);
    // The faces measured in each named clip's file, so a pane or an inset is cropped on them.
    const subjects = new Map();
    const namedIds = Object.values(input).flatMap((value) => (Array.isArray(value) ? value : [value])).filter((value) => typeof value === "string");
    // impact-accent hit reads the hue and subject of its shot, often not named: the top-level clips and pictures playing at its start.
    const hitShot = definition.name === "impact-accent" && input.kind === "hit";
    if (hitShot && !input.layer) for (const layer of scene.layers) if ((layer.type === "video" || layer.type === "image") && !layer.parentId && !layer.cutoutOf
      && (layer.type === "image" || ((layer.mediaStart ?? 0) <= start + 1e-6 && (!(layer.mediaDuration > 0) || start < (layer.mediaStart ?? 0) + layer.mediaDuration)))) namedIds.push(layer.id);
    for (const layer of scene.layers) if (layer.type === "video" && namedIds.includes(layer.id) && subjectSamples) subjects.set(layer.id, (await subjectSamples(layer).catch(() => null)) ?? []);
    // The dominant hue of each named clip or picture at the move's start (backdrop-flash color "auto").
    const hues = new Map();
    // A color field set to "auto" measures; one with auto:true measures when no color is given (auto:"asked" only when set to "auto").
    const asksHue = settings.color === "auto" || (definition.fields.color?.auto === true && settings.color == null) || hitShot;
    if (asksHue && shotColor)
      for (const layer of scene.layers) if ((layer.type === "video" || layer.type === "image") && namedIds.includes(layer.id) && !layer.cutoutOf) hues.set(layer.id, await shotColor(layer, start).catch(() => null));
    // font (push-through-type, a display face at 700) or fontFamily (caption-words, body text at
    // 600); a fontWeight alone loads that weight of the body font the move would use.
    const weightFamily = typeof input.fontFamily === "string" ? input.fontFamily
      : typeof input.fontWeight === "number" ? style.fonts.body?.fontFamily : undefined;
    const fontFaces = typeof input.font === "string" ? { [input.font]: await askedFace(document, input.font, copyText(input), work) }
      : typeof weightFamily === "string" ? { [weightFamily]: await askedFace(document, weightFamily, copyText(input), work, input.fontWeight ?? 600) } : {};
    const cueFacts = definition.needsCue ? await cueFactsOf(document, scene, settings.at) : null;
    // A move that picks by how a clip holds its drawings (velocity) reads the library records.
    if (definition.readsHolds) work.mediaList ??= await listMedia();
    let made;
    try {
      made = runMove(definition, {
        cueFacts, fps: document.fps ?? null,
        holds: (src) => work.mediaList?.find((entry) => entry.src === src || `/api/media/${entry.id}` === src)?.holds ?? null,
        id: operation.id, input, scene, style, fonts, start, align, dur: settings.dur ?? null, media, logo: logoOf(brand, media),
        reduced: settings.reduced ?? composition.reduced ?? false, seed: settings.seed ?? 1, brandFonts: Boolean(faces), bpm: document.rhythm?.bpm ?? null,
        alpha: (src) => alphas.get(src) ?? null, samples: (layerId) => subjects.get(layerId) ?? [], shotColor: (layerId) => hues.get(layerId) ?? null, fontFaces: Object.fromEntries(Object.entries(fontFaces).filter(([, face]) => face)),
        fileSize: (src) => {
          const item = work.mediaList?.find((entry) => entry.src === src || `/api/media/${entry.id}` === src);
          return item?.width > 0 && item?.height > 0 ? { width: item.width, height: item.height } : null;
        },
      });
    } catch (error) { throw problem(error.message, error.suggestions ?? []); }
    const taken = idsInDocument(document);
    const newIds = [...idsInLayers(made.added.map((entry) => entry.layer)), ...made.animations.map((entry) => entry.animation.id)];
    const clash = newIds.find((id) => taken.has(id));
    if (clash) throw problem(`The ID ${clash} is already used; give the move another id.`);
    placeMove(scene, { id: operation.id, name: definition.name, settings }, made);
    dropMoveCues();
    if (made.cues.length) document.cues = withCues(document.cues, made.cues.map((cue) => ({ name: cue.name, time: round(cue.time), kind: "marker" })));
    const touched = [...new Set(made.animations.map((entry) => entry.layerId))];
    const cueNote = made.cues.length ? `; cues ${made.cues[0].name} to ${made.cues.at(-1).name} (a sound on each: at "cue:${made.cues[0].name}")` : "";
    // Only the cut-outs that were made (an optional one is skipped where no engine or subject is found).
    const cutsMade = (operation.cutoutMade ?? []).filter((cut) => scene.layers.some((layer) => layer.id === cut.id)).map((cut) => cut.text);
    const cutNote = cutsMade.length ? `; made the subject ${cutsMade.join(", ")}` : "";
    // Which layers the move made (up to 6 by name), so the receipt need not be read from the outline.
    const madeIds = made.added.map((entry) => entry.layer.id);
    const madeNames = madeIds.length ? ` (${madeIds.slice(0, 6).join(", ")}${madeIds.length > 6 ? `, +${madeIds.length - 6} more` : ""})` : "";
    const again = stored ? (operation.replaces ? " (replaced: the same move on the same layers at the same time)" : " (made again)") : "";
    const earlier = operation.earlier;
    const earlierNote = earlier && !stored ? `; ${earlier.id} on the same layers stays${earlier.settings?.at !== undefined ? ` at ${JSON.stringify(earlier.settings.at)}` : ""} (to move it instead: {op:"move", name:"${definition.name}", id:"${earlier.id}", at:${JSON.stringify(settings.at ?? made.start)}}, then {op:"move", name:"${definition.name}", id:"${operation.id}", remove:true})` : "";
    // The three times worth a look, as a ready call (GAPS friction 3: a director looked one time
    // at a time): the start, the middle (a guess at the peak: the move's own timing has no
    // single peak) and the end, side by side in one look. Left out for a move under 0.1 s.
    const span = Number(made.end) - Number(made.start);
    // A landed move's middle frame is its landing point, the one moment that must read on the hit.
    const landing = made.landing;
    const middleTime = landing ? round(landing.at + (landing.late ?? 0)) : round(Number(made.start) + span / 2);
    const lookNote = span >= 0.1 ? `; look {"mode":"frame","times":[${[made.start, middleTime, made.end].join(",")}]}` : "";
    const landNote = landing ? `; lands on ${round(landing.at)} s (${definition.lands.on}; starts ${landing.offset} s before it)` : "";
    work.notes.push(`move ${operation.id}${again}: ${made.start}–${made.end} s${landNote}; ${made.added.length} new layer${made.added.length === 1 ? "" : "s"}${madeNames}${touched.length ? `, animates ${touched.join(", ")}` : ""}${cutNote}; ${made.tags.join(", ")}${made.notes.length ? `; ${made.notes.join("; ")}` : ""}${cueNote}${earlierNote}${lookNote}`);
    // Once per edit: how many moves were landed on their hits, and how to start one there instead.
    if (landing) {
      const landed = (work.landed ??= { count: 0, index: work.notes.length });
      if (landed.count === 0) work.notes.push("");
      landed.count += 1;
      work.notes[landed.index] = `${landed.count} move${landed.count === 1 ? " lands on its hit" : "s land on their hits"} (peak, impact or cut on the at, so each starts earlier); align:"start" on a move starts it on its at instead`;
    }
  }

  // ---- compose and variants -----------------------------------------------------------------
  async function applyCompose(document, operation, work) {
    const existing = operation.sceneId ? sceneOf(document, operation.sceneId) : null;
    if (existing && !existing.composition && existing.layers.length)
      throw problem(`Scene ${existing.id} already has layers that compose did not make. Compose into a new scene (leave scene out and give id), or delete its layers first.`);
    const input = compositionInput(operation, existing);
    // A new composition without a seed takes the project's seed (engine/deck.js projectSeed).
    if (input.seed === undefined) input.seed = projectSeed(document.id);
    const reduced = Boolean(input.reduced);
    // No look given (and none saved on the scene): the project's seed picks the look, saved on the
    // scene so making it again keeps it. The picked type (brand kit, else style spec) is read on
    // every build, so composing again keeps it too.
    const type = await typeFor(document, brandOf(document, input.brand));
    const pick = input.look === undefined ? lookPick(document, type) : null;
    if (pick) input.look = pick.look;
    const composition = readCompose(input);
    const brand = brandOf(document, composition.brand);
    const media = await mediaOf(document, work);
    const fonts = await fontsOf(document, work);
    const faces = await facesOf(document, brand, composition.look, copyText(composition.beats), work, brand?.fonts?.length ? brand.fonts : type.fonts);
    const sceneId = existing?.id ?? operation.newSceneId;
    // The project's first, empty scene takes the video type as its name ("Promo").
    if (existing && !existing.composition && operation.name === undefined && composition.type) existing.name = composition.type[0].toUpperCase() + composition.type.slice(1);
    const base = existing ? idBase(existing) : sceneId;
    const old = existing?.composition;
    const replaced = new Set(old ? [...(old.backdrop ?? []), ...old.beats.map((beat) => beat.id), ...old.beats.filter((beat) => beat.transition).map((beat) => `${beat.id}-${beat.transition}-bar`)] : []);
    const kept = (existing?.layers ?? []).filter((layer) => !replaced.has(layer.recipe?.instance ?? layer.id));
    const taken = idsInDocument(document, sceneId);
    for (const id of idsInLayers(kept)) taken.add(id);
    let made;
    try {
      made = composeScene({ ...composition, ...(brand ? { brand: brand.name } : {}) }, { fonts, media, brand, faces, logo: logoOf(brand, media), sceneId: base, taken, reduced, ownRoles: rolesOf(kept) });
    } catch (error) { throw Object.assign(problem(error.message), { beat: error.beat, least: error.least, needed: error.needed }); }
    const backdrop = made.layers.filter((layer) => !layer.recipe).map((layer) => layer.id);
    const saved = { ...made.composition, ...(reduced ? { reduced: true } : {}), backdrop };
    const layers = [...made.layers, ...kept];
    const ids = new Set(idsInLayers(layers));
    const keptAssertions = (existing?.assertions ?? []).filter((assertion) => ids.has(assertion.target) && (assertion.other === undefined || ids.has(assertion.other)) && !made.assertions.some((entry) => sameAssertion(entry, assertion)));
    let scene = existing;
    if (!scene) {
      scene = createScene({ ...nextScenePosition(document.scenes), id: sceneId, name: operation.name ?? (composition.type ? composition.type[0].toUpperCase() + composition.type.slice(1) : "Composition") });
      document.scenes.push(scene);
    } else if (operation.name !== undefined) scene.name = operation.name;
    Object.assign(scene, { width: made.frame.width, height: made.frame.height, duration: made.duration, background: made.background, backgroundEnabled: true, layers, composition: saved });
    setAssertions(scene, [...keptAssertions, ...made.assertions]);
    if (composition.type) document.videoType = composition.type;
    const beats = made.beats.map((beat) => `${beat.id} ${beat.start}–${beat.end}`).join(", ");
    work.notes.push(`compose ${sceneLabel(scene)}: ${made.frame.width}×${made.frame.height} ${made.duration} s, ${pick ? pick.note : composition.look}${brand ? ` + ${brand.name}` : ""}; beats ${beats}${kept.length ? `; kept your ${kept.length} other layer${kept.length === 1 ? "" : "s"} on top` : ""}`);
    work.notes.push(...made.notes);
    return made;
  }

  // A format's compose, made longer where its copy needs more reading time, then its music
  // under the whole video and a cue at each section (engine/blocks/videoFormats.js).
  async function applyFormat(document, operation, work) {
    const { formatName, formatMusic, formatCues, ...rest } = operation;
    const plan = Object.fromEntries(COMPOSE_KEYS.filter((key) => key !== "type" && rest[key] !== undefined).map((key) => [key, rest[key]]));
    let scene = null;
    const { made, compose } = await buildVideoFormat({ compose: plan }, async (fitted) => {
      const trial = structuredClone(document);
      const result = await applyCompose(trial, { ...rest, ...fitted }, work);
      Object.assign(document, trial);
      scene = sceneOf(document, rest.sceneId ?? rest.newSceneId);
      return result;
    });
    if (formatMusic) {
      work.mediaList ??= await listMedia();
      const text = String(formatMusic);
      const sounds = work.mediaList.filter((item) => /^(audio|video)\//.test(String(item.mime ?? "")));
      const file = sounds.find((item) => item.id === text || item.src === text || String(item.name ?? "").toLowerCase() === text.toLowerCase());
      if (!file) throw problem(`No imported sound "${text}" for the music slot (library {topic:"media"} lists them).`, closest(text, sounds.map((item) => item.name)));
      scene.layers = scene.layers.filter((layer) => layer.id !== `${scene.id}-music`);
      scene.layers.push(createLayer("audio", { id: `${scene.id}-music`, name: "Music", src: file.src ?? `/api/media/${file.id}`, mediaSourceDuration: file.duration ?? 0, mediaDuration: scene.duration, volume: 0.8 }));
    }
    const cues = formatCues.map((cue) => ({ name: cue.name, time: round(made.beats[cue.beat].start), kind: "marker" }));
    document.cues = withCues(document.cues, cues);
    const longer = compose.duration > plan.duration + 1e-6 ? `; ${round(compose.duration - plan.duration)} s longer than planned so the copy can be read` : "";
    work.notes.push(`format ${formatName}: cues ${cues.map((cue) => `${cue.name} ${cue.time}`).join(", ")}${formatMusic ? "; music under it" : ""}${longer}`);
  }

  // A whole edit from footage (engine/footage/): the service measures the material (footageFacts),
  // plan.js plans the edit, ops.js writes it as ordinary ops, and runOps applies them, so every
  // layer is one an agent can change. Composing the scene again replaces what it made before and
  // keeps the agent's own layers. Returns the new document.
  async function applyFootage(document, operation, work) {
    if (!footageFacts || !runOps) throw problem("compose {footage} needs kino's agent service.");
    const existing = operation.sceneId ? sceneOf(document, operation.sceneId) : null;
    if (existing && existing.layers.length && !existing.footage)
      throw problem(`Scene ${existing.id} already has layers; compose {footage} builds into a new scene: leave scene out and give id, or delete its layers first.`);
    const saved = existing?.footage ?? {};
    const input = { footage: operation.footage };
    for (const key of ["music", "voice", "treatment", "pace", "accents", "cards", "cardGap", "duration", "format", "seed", "title", "end", "lines"]) {
      const value = operation[key] !== undefined ? operation[key] : saved[key];
      if (value !== undefined && value !== null) input[key] = value;
    }
    const facts = await footageFacts(document, input);
    // Subjects marked on these files anywhere in the project frame the crops (plan.js).
    const marks = markedSubjects(document);
    for (const clip of facts.clips) if (marks.has(clip.src)) clip.subjects = marks.get(clip.src);
    const sized = existing && !existing.footage && FORMATS[`${existing.width}x${existing.height}`] ? `${existing.width}x${existing.height}` : "16:9";
    const frame = parseFormat(input.format ?? sized);
    const seed = input.seed ?? projectSeed(document.id);
    const spoken = facts.clips.some((clip) => clip.words?.length) || Boolean(facts.voice?.words?.length);
    const allWords = [...facts.clips.flatMap((clip) => clip.words ?? []), ...(facts.voice?.words ?? [])].map((word) => word.text).join(" ");
    const material = {
      known: true, fromLayers: false, video: facts.clips.some((clip) => clip.kind !== "picture"), pictures: true, pictureCount: facts.clips.length,
      text: spoken, numbers: /\d/.test(allWords), sound: Boolean(facts.music || facts.voice || facts.clips.some((clip) => clip.sound)),
      device: facts.clips.some((clip) => /screen|recording|\brec\b/i.test(clip.name) || (clip.height >= 1.8 * clip.width)),
    };
    const dealt = footageDeck ? await footageDeck(document, { seed: input.seed, material }) : { deck: null, pick: null };
    const deck = dealt?.deck ?? null;
    const speechSeconds = facts.clips.reduce((total, clip) => total + (clip.words ?? []).reduce((sum, word) => sum + (word.end - word.start), 0), 0);
    const footageSeconds = facts.clips.reduce((total, clip) => total + (clip.out - clip.in), 0);
    const treatment = treatmentNamed(input.treatment) ?? treatmentFromPick(dealt?.pick) ?? guessTreatment({ speechShare: facts.voice ? 1 : speechSeconds / Math.max(1, Math.min(60, footageSeconds)), bpm: facts.music?.analysis?.bpm ?? null, deck, seed });
    const brand = brandOf(document, undefined);
    const titleText = input.title ?? brand?.logos?.find((logo) => logo.text)?.text ?? brand?.name ?? projectTitle(document.name);
    // endRoom: seconds the end card's recipe needs to enter and be read (measured below); left out, the plan keeps its usual end.
    const planFor = (endRoom) => {
      try {
        // The person's saved words (source {name, text}) lift the spoken lines that share them (engine/footage/lines.js).
        const message = (document.sources ?? []).map((entry) => entry.text).join(" ");
        return planEdit({ clips: facts.clips, music: facts.music, voice: facts.voice, frame, duration: input.duration, treatment, deck, seed, title: titleText, end: input.end ?? null, pace: input.pace ?? null, accents: input.accents, cards: input.cards, cardGap: input.cardGap, lines: input.lines, message, endRoom });
      } catch (error) { throw problem(error.message); }
    };
    let plan = planFor(undefined);

    // The scene: new, or emptied of what compose {footage} made in it before.
    let scene = existing;
    if (!scene) {
      scene = createScene({ ...nextScenePosition(document.scenes), id: operation.newSceneId, name: operation.name ?? "Edit" });
      document.scenes.push(scene);
    } else {
      const moveLayers = scene.layers.filter((layer) => layer.move && (saved.moves ?? []).includes(layer.move.instance)).map((layer) => layer.id);
      for (const id of saved.moves ?? []) removeMove(scene, id);
      const gone = new Set([...(saved.made ?? []), ...moveLayers]);
      // What check {fix:"auto"} added for those layers goes too (a plate "<layer>-plate", a backdrop).
      const made = [...gone];
      for (const layer of scene.layers) if (made.some((id) => layer.id.startsWith(`${id}-`))) gone.add(layer.id);
      for (let grew = true; grew;) {
        grew = false;
        for (const layer of scene.layers) if (layer.parentId && gone.has(layer.parentId) && !gone.has(layer.id)) { gone.add(layer.id); grew = true; }
      }
      scene.layers = scene.layers.filter((layer) => !gone.has(layer.id));
      if (operation.name !== undefined) scene.name = operation.name;
    }
    Object.assign(scene, { width: frame.width, height: frame.height, duration: plan.duration, background: "#0A0A0C", backgroundEnabled: true });
    const kept = new Set(scene.layers.map((layer) => layer.id));
    const keptMoves = new Set((scene.moves ?? []).map((entry) => entry.id));
    scene.footage = { ...input, treatment: plan.treatment, made: [], moves: [] };
    const clips = new Map(facts.clips.map((clip) => [clip.key, clip]));
    // Beside another footage scene, its names take a suffix (a format variant's own, or the scene's id).
    const elsewhere = new Set(document.scenes.filter((item) => item !== scene).flatMap((item) => item.layers.map((layer) => layer.id)));
    // Without a brand kit, the edit gets one from its treatment: fonts that are not a default, an
    // accent; titles, captions and the end card use it (set_brand can change it later).
    // With saved references the kit keeps colors and motion but no fonts: the type comes from what they show.
    const fromRefs = brand ? false : Boolean((await savedRefs?.(document))?.length);
    const opsOf = (forPlan) => {
      let list = footageOps(forPlan, clips, { scene: document.scenes.length > 1 ? scene.id : null });
      let tail = "";
      if (operation.suffix || list.some((op) => elsewhere.has(op.name) || elsewhere.has(op.id))) {
        tail = operation.suffix ?? `-${slug(scene.id)}`;
        list = suffixFootageOps(list, tail);
      }
      const kit = brand ? null : footageBrand(forPlan.treatment, seed, { fonts: !fromRefs });
      if (kit) list.unshift({ op: "set_brand", name: slug(titleText) || "edit", ...kit, ...(titleText ? { logos: [{ text: titleText }] } : {}) });
      return { list, tail, kit };
    };
    let { list: opsList, tail: suffix, kit } = opsOf(plan);
    const endOp = opsList.find((op) => op.op === "recipe" && op.id === `end-card${suffix}`);
    if (endOp) {
      const probe = parseDocument(document);
      probe.scenes.find((item) => item.id === scene.id).duration = 1;
      const staying = await runOps(probe, [...opsList.filter((op) => op.op === "set_brand"), { ...endOp, at: 0 }]).then(() => undefined, (error) => error.staying);
      if (staying !== undefined && plan.endCard.at + 0.1 + staying > plan.duration + 1e-6) {
        plan = planFor(staying);
        scene.duration = plan.duration;
        work.notes.push(`end card starts at ${round(plan.endCard.at + 0.1)} s: its words need ${staying} s to enter and be read, so the body is that much shorter (the length stays ${plan.duration} s)`);
        ({ list: opsList, tail: suffix, kit } = opsOf(plan));
      }
    }
    if (kit) work.notes.push(fromRefs
      ? `brand ${slug(titleText) || "edit"} made for this edit: colors only, accent ${kit.colors.accent}; fonts come from your references: library {topic:"fonts", search:"<the type your reference strip shows, e.g. condensed bold sans>"}`
      : `brand ${slug(titleText) || "edit"} made for this edit: ${kit.fonts.map((font) => font.family).join(" and ")}, accent ${kit.colors.accent}`);
    let next;
    try { next = await runOps(parseDocument(document), opsList); }
    catch (error) { throw problem(`compose {footage} could not build its plan: ${error.message}`); }
    const built = next.scenes.find((item) => item.id === scene.id);
    // The song's seams and rests (fitted, as fit_music writes them) and the end card's moment as
    // cues. The end card's cue is where its first entrance really starts (the recipe's own lead).
    const endStarts = (built.layers.find((layer) => layer.id === `end-card${suffix}`)?.animations ?? []).map((animation) => animation.start).filter(Number.isFinite);
    const planned = footageCues(plan, { suffix, endCardStart: endStarts.length ? Math.min(...endStarts) : null });
    if (planned.length) next.cues = withCues(next.cues, planned, plan.song && !suffix ? { kinds: ["marker"], prefix: "song-" } : {});
    built.footage.made = built.layers.filter((layer) => !kept.has(layer.id) && !layer.parentId).map((layer) => layer.id);
    built.footage.moves = (built.moves ?? []).map((entry) => entry.id).filter((id) => !keptMoves.has(id));
    // The new shots carry those marks, so check (crop_no_subject) sees whether each crop keeps its subject.
    for (const layer of built.layers)
      if (layer.type === "video" && !layer.subjectBoxes && marks.has(layer.src)) layer.subjectBoxes = { src: layer.src, boxes: marks.get(layer.src) };
    const label = sceneLabel(built);
    work.notes.push(`compose ${label} from footage: ${frame.width}×${frame.height} ${plan.duration} s, ${plan.treatment}${plan.pace ? `, ${plan.pace} pace` : ""}, ${plan.shots.length} shots, ${plan.captions.length} caption runs${plan.title ? ", title" : ""}${plan.endCard.text ? ", end card" : ""}${plan.music ? ", music ducked under speech" : ""}`);
    work.notes.push(...cardLines(plan.cards));
    work.notes.push(...facts.notes);
    // The spoken lines heard and left out, each with the call that keeps it (the plan shows only 2 lines outside a dry run).
    work.notes.push(...(plan.spokenLines ?? []));
    work.plan = plan.words;
    // match:false keeps the footage's own exposure (compose matches it to the references by default).
    work.footage = { sceneId: built.id, match: operation.match !== false };
    return parseDocument(next);
  }

  // variants {vary:"format"} of a compose {footage} scene: the same footage, music and treatment
  // composed again in each format as a new scene beside it; the service then runs check
  // {fix:"auto"} on each (work.finishScenes).
  async function applyFootageFormats(document, operation, work) {
    const source = sceneOf(document, operation.sceneId);
    if (source.variant && source.variant.of !== source.id) throw problem(`${sceneLabel(source)} is a variant of ${source.variant.of}; make variants of ${source.variant.of}.`);
    const set = newVariantSet(document, source, "format");
    const saved = source.footage;
    const prefix = idBase(source);
    // Your own layers (not made by compose {footage} or a move) come along, in proportion to the
    // new frame; moves you added are left out and the note names them.
    const made = new Set(saved.made ?? []);
    const byId = new Map(source.layers.map((layer) => [layer.id, layer]));
    const rootOf = (layer) => { while (layer.parentId && byId.has(layer.parentId)) layer = byId.get(layer.parentId); return layer; };
    const own = source.layers.filter((layer) => { const root = rootOf(layer); return !made.has(root.id) && !root.move; });
    const movesLeft = (source.moves ?? []).map((entry) => entry.id).filter((id) => !(saved.moves ?? []).includes(id));
    // A compose {footage} earlier in this same edit keeps its own finish report (work.footage).
    const { footage: composed, plan: words } = work;
    let next = document;
    const scenes = [];
    for (const [index, format] of operation.formats.entries()) {
      const wanted = operation.newSceneIds?.[index];
      let id = wanted && !next.scenes.some((scene) => scene.id === wanted) ? wanted : null;
      for (let number = 2; !id; number += 1) if (!idsInDocument(next).has(`${prefix}-v${number}`)) id = `${prefix}-v${number}`;
      const label = `Format ${format}`;
      const suffix = id.startsWith(prefix) ? id.slice(prefix.length) : `-${id}`;
      const op = { type: "compose", footage: saved.footage, format, newSceneId: id, name: `${source.name} · ${label}`.slice(0, 120), suffix };
      for (const key of ["music", "voice", "treatment", "pace", "accents", "cards", "cardGap", "duration", "seed", "title", "end", "lines"]) if (saved[key] !== undefined && saved[key] !== null) op[key] = saved[key];
      next = structuredClone(await applyFootage(next, op, work));
      // Beside the original, in format order.
      const scene = next.scenes.find((item) => item.id === id);
      next.scenes.splice(next.scenes.indexOf(scene), 1);
      next.scenes.splice(next.scenes.findIndex((item) => item.id === source.id) + 1 + index, 0, scene);
      const copies = copyLayers(own, suffix, idsInDocument(next));
      for (const layer of copies.filter((item) => !item.parentId)) {
        layer.x = Math.round((layer.x + layer.width / 2) * scene.width / source.width - layer.width / 2);
        layer.y = Math.round((layer.y + layer.height / 2) * scene.height / source.height - layer.height / 2);
      }
      scene.layers.push(...copies);
      scene.variant = { of: source.id, set, label, vary: "format" };
      (work.finishScenes ??= []).push(id);
      scenes.push(scene);
    }
    next.scenes.find((item) => item.id === source.id).variant = { of: source.id, set, label: "Original", vary: "format" };
    if (composed) Object.assign(work, { footage: composed, plan: words });
    else { delete work.footage; delete work.plan; }
    const ownCount = own.filter((layer) => !layer.parentId).length;
    const ownNote = ownCount ? `; your ${ownCount} own layer${ownCount === 1 ? "" : "s"} came along` : "";
    const movesNote = movesLeft.length ? `; moves left out (add them again on each): ${movesLeft.join(", ")}` : "";
    work.notes.push(`variants ${set}: ${scenes.map((scene) => `${scene.id} (${scene.variant.label})`).join(", ")}${ownNote}${movesNote}. look {mode:"variants", scene:"${scenes[0].id}"} shows them beside the original; pick_variant {scene} marks the one to keep.`);
    return parseDocument(next);
  }

  async function applyVariants(document, operation, work) {
    const source = sceneOf(document, operation.sceneId);
    if (!source.composition) throw problem(`variants works on a scene made by compose; ${source.id} was not.`);
    if (source.variant && source.variant.of !== source.id) throw problem(`${source.id} is a variant of ${source.variant.of}; make variants of ${source.variant.of}.`);
    const base = compositionInput({}, source);
    const vary = operation.vary;
    const changes = [];
    if (vary === "layout") {
      for (let index = 1; changes.length < operation.count; index += 1) {
        const step = 7 * index;
        changes.push({ label: `Layout ${index + 1}`, input: { ...base, seed: (base.seed ?? 1) + step, beats: base.beats.map((beat) => (beat.seed !== undefined ? { ...beat, seed: beat.seed + step } : beat)) } });
      }
    } else if (vary === "timing") {
      const current = base.feel ?? brandOf(document, base.brand)?.motion ?? lookOf(base.look ?? "crisp").feel;
      for (const feel of Object.keys(FEELS).filter((name) => name !== current).slice(0, operation.count)) changes.push({ label: `Feel: ${feel}`, input: { ...base, feel } });
    } else if (vary === "deck") {
      // Each variant is the composition made again with one of the project's next decks.
      const deals = deckDeals ? await deckDeals(document, operation.count) : [];
      if (!deals.length) throw problem('vary "deck" needs the project\'s deck: notes {action:"deck"} deals one.');
      for (const deck of deals) {
        const { input, applied } = deckComposition(base, deck);
        const names = [...deck.cards.map((card) => card.tag), ...(deck.setPiece ? [deck.setPiece.name] : [])];
        // A label is at most 80 characters: whole card names, then "+N".
        let label = `Deck ${deck.seed}: ${names.join(", ")}`;
        for (let kept = names.length - 1; label.length > 80 && kept > 0; kept -= 1) label = `Deck ${deck.seed}: ${names.slice(0, kept).join(", ")} +${names.length - kept}`;
        changes.push({ label, input, deck, applied, names });
      }
    } else if (vary === "format") {
      for (const format of operation.formats) changes.push({ label: `Format ${format}`, input: { ...base, format } });
    } else {
      for (const look of LOOK_NAMES.filter((name) => name !== (base.look ?? "crisp")).slice(0, operation.count)) changes.push({ label: `Look: ${look}`, input: { ...base, look } });
    }
    const set = newVariantSet(document, source, vary);
    const media = await mediaOf(document, work);
    const fonts = await fontsOf(document, work);
    const made = [];
    const backdropIds = new Set(source.composition.backdrop ?? []);
    const own = source.layers.filter((layer) => !layer.recipe && !backdropIds.has(layer.id));
    let insertAt = document.scenes.indexOf(source) + 1;
    const prefix = idBase(source);
    for (const [index, change] of changes.entries()) {
      const wanted = operation.newSceneIds?.[index];
      let id = wanted && !document.scenes.some((scene) => scene.id === wanted) ? wanted : null;
      for (let number = 2; !id; number += 1) if (!idsInDocument(document).has(`${prefix}-v${number}`)) id = `${prefix}-v${number}`;
      const suffix = id.startsWith(prefix) ? id.slice(prefix.length) : `-${id}`;
      const composition = readCompose(change.input);
      const brand = brandOf(document, composition.brand);
      const faces = await facesOf(document, brand, composition.look, copyText(composition.beats), work, (await typeFor(document, brand)).fonts);
      const taken = idsInDocument(document);
      const copies = copyLayers(own, suffix, taken);
      for (const layerId of idsInLayers(copies)) taken.add(layerId);
      const env = { fonts, media, brand, faces, logo: logoOf(brand, media), sceneId: prefix, taken, suffix, renumber: true, reduced: Boolean(change.input.reduced), ownRoles: rolesOf(own) };
      let result;
      let finish = null;
      try {
        if (change.deck) {
          // A beat whose recipe does not offer the deck's entrance keeps its own.
          ({ result } = composeLenient({ ...composition, ...(brand ? { brand: brand.name } : {}) }, (input) => composeScene(input, { ...env, taken: new Set(taken) })));
          const used = new Set([...taken, ...idsInLayers(result.layers)]);
          finish = deckFinish(result.layers, change.deck, { frame: result.frame, duration: result.duration, id: `${prefix}-deck${suffix}`, taken: used });
        } else result = composeScene({ ...composition, ...(brand ? { brand: brand.name } : {}) }, env);
      } catch (error) { throw problem(`${change.label}: ${error.message}`); }
      if (finish) {
        result.layers.push(...finish.layers);
        const shown = new Set([...change.applied, ...finish.applied]);
        const left = change.names.filter((name) => !shown.has(name));
        work.notes.push(`${id}: deck ${change.deck.seed} built ${[...shown].join(", ") || "its seed only"}${left.length ? `; left to build: ${left.join(", ")}` : ""}`);
      }
      const backdrop = result.layers.filter((layer) => !layer.recipe).map((layer) => layer.id);
      if (vary === "format") {
        // Your own layers keep their place in proportion to the new frame; check says if one no longer fits.
        for (const layer of copies.filter((item) => !item.parentId)) {
          layer.x = Math.round((layer.x + layer.width / 2) * result.frame.width / source.width - layer.width / 2);
          layer.y = Math.round((layer.y + layer.height / 2) * result.frame.height / source.height - layer.height / 2);
        }
        (work.finishScenes ??= []).push(id);
      }
      const scene = createScene({
        ...nextScenePosition(document.scenes), ...(source.drift ? { drift: { ...source.drift } } : {}), id, name: `${source.name} · ${change.label}`.slice(0, 120),
        width: result.frame.width, height: result.frame.height, duration: result.duration, background: result.background,
        layers: [...result.layers, ...copies],
        composition: { ...result.composition, ...(change.input.reduced ? { reduced: true } : {}), backdrop },
        variant: { of: source.id, set, label: change.label, vary, ...(change.deck ? { deck: { seed: change.deck.seed, reroll: change.deck.reroll, cards: change.deck.cards.map((card) => card.tag), setPiece: change.deck.setPiece?.name ?? null } } : {}) },
      });
      setAssertions(scene, result.assertions);
      document.scenes.splice(insertAt, 0, scene);
      insertAt += 1;
      made.push(scene);
    }
    source.variant = { of: source.id, set, label: "Original", vary };
    work.notes.push(`variants ${set}: ${made.map((scene) => `${scene.id} (${scene.variant.label})`).join(", ")}. look {mode:"variants", scene:"${made[0].id}"} shows them beside the original; pick_variant {scene} marks the one to keep.`);
  }

  function applyPickVariant(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    if (!scene.variant) throw problem(`${scene.id} is not a variant. variants {scene} makes some.`);
    for (const item of document.scenes) {
      if (item.variant?.set !== scene.variant.set) continue;
      if (item.id === scene.id) item.variant = { ...item.variant, picked: true };
      else { const { picked, ...rest } = item.variant; item.variant = rest; }
    }
    const others = document.scenes.filter((item) => item.variant?.set === scene.variant.set && item.id !== scene.id).map((item) => item.id);
    work.notes.push(`picked ${scene.id} (${scene.variant.label}). The others stay: ${others.join(", ")}; delete_scene removes one.`);
  }

  // Unified runner for renderer-backed footage grading/deblocking ops.
  const rendererOp = (name, runner) => async (document, operation, work) => {
    if (!runner) throw problem(`${name} needs kino's renderer, which this server does not have.`);
    const result = await runner(parseDocument(document), operation);
    document.scenes = result.document.scenes;
    work.notes.push(...result.lines);
  };

  const APPLY = {
    recipe: applyRecipe, move: applyMove, compose: applyCompose, variants: applyVariants, pick_variant: applyPickVariant,
    place: layout.place, align: layout.align, distribute: layout.distribute, stack: layout.stack, fit: layout.fit,
    set_cue: ops.applySetCue, remove_cue: ops.applyRemoveCue, set_brand: ops.applySetBrand, remove_brand: ops.applyRemoveBrand,
    make_template: ops.applyMakeTemplate, use_template: ops.applyUseTemplate, retime: ops.applyRetime, shift: ops.applyShift,
    mark_subject: ops.applyMarkSubject, split_image: ops.applySplitImage, board: boardOps.applyBoard, source: ops.applySource,
    frame: ops.applyFrame, frame_shot: ops.applyFrameShot,
    match_references: rendererOp("match_references", matchExposure),
    lift_dark: rendererOp("lift_dark", liftShots),
    deblock_upscaled: rendererOp("deblock_upscaled", deblockShots),
  };

  return {
    handles(operation) { return isBlockOperation(operation?.type) || needsTiming(operation); },
    /** Runs one op on a copy of `document` and returns the checked result. */
    async apply(document, operation, work) {
      work.notes ??= [];
      const next = structuredClone(document);
      if (needsTiming(operation)) return ops.applyTiming(next, operation, work);
      if (operation.type === "compose" && operation.from === "board") return boardOps.applyFromBoard(next, work);
      if (operation.type === "compose" && operation.footage) {
        try { return await applyFootage(next, operation, work); }
        catch (error) { throw composeRefusal(error, document); }
      }
      if (operation.type === "compose" && operation.formatName) { await applyFormat(next, operation, work); return parseDocument(next); }
      if (operation.type === "variants" && operation.vary === "format" && !sceneOf(next, operation.sceneId).composition) return applyFootageFormats(next, operation, work);
      await APPLY[operation.type](next, operation, work);
      return parseDocument(next);
    },
  };
}
