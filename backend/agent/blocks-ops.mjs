// Timing, 2D camera framing, image splitting, cues, brands, templates, retiming, ripple shifts,
// subject marking, face/subject placement targets, frame_shot, and source operations extracted
// from backend/agent/blocks.mjs.
import { applyOperations } from "../../engine/operations.js";
import { parseDocument } from "../../engine/model.js";
import { hasMediaPlay, mediaFrameState, mediaPlaybackRange } from "../../engine/playback.js";
import { MAX_ASK_SHOWS, MAX_PART, MAX_SUBJECT_BOXES, SAME_MOMENT, subjectBox, subjectOnScene } from "../../engine/sourceView.js";
import { facePartPoint, pickFace } from "../../engine/footage/faceParts.js";
import { cutoutOnScene } from "../../engine/subjectRoom.js";
import { duplicateLayers } from "../../engine/layerClipboard.js";
import { moveCutsToEvents, snapText } from "../../engine/songEvents.js";
import { moveBeatCues } from "../../engine/beatCues.js";
import { shiftScene } from "../../engine/speech.js";
import { nextScenePosition } from "../../engine/sceneLayout.js";
import { animationTreeEntries } from "../../engine/animationTree.js";
import { retimeBehavior } from "../../engine/behavior.js";
import { footageCueTime } from "../../engine/footageCues.js";
import { MAX_TIME } from "../../engine/schema.js";
import { animationWindow, entranceWindow, lastEntranceEnd, parseAt, resolveAt } from "../../engine/blocks/timing.js";
import { projectFps } from "../../engine/frameRate.js";
import { applyGeometryOperation } from "./reach-geometry.mjs";
import { closest } from "./refs.mjs";
import { frameTransform } from "../../engine/camera.js";
import { homeCamera } from "../../engine/blocks/moves/plane.js";
import { groupLayers } from "../../engine/grouping.js";
import { geometryOf } from "../../engine/arrange.js";
import { splitImage } from "../../engine/splitImage.js";
import { evaluateLayer } from "../../engine/animation.js";
import { SOURCE_LIMITS } from "../../engine/sources.js";
import { frameShot } from "../../engine/footage/layout.js";
import { markWays, MARK_ZOOM_MOST } from "../../engine/footage/burned.js";
import { isRecord } from "../../engine/numbers.js";
import { raiseHiddenCopies } from "./silent-receipts.mjs";
import { followBoardCuts } from "./blocks-board.mjs";
import {
  composedBeats, copiedIds, copyLayers, idBase, idsInDocument, idsInLayers, markPlaces,
  problem, round, sceneLabel, sceneOf, slug,
} from "./blocks-helpers.mjs";

export function createBlockOps({ fontsOf, mediaOf, facesOf, operationContext, subjectSamples, songGrid, applyCompose }) {
  // Answers the names in an `at` value, inside one scene.
  function timeLookup(document, scene, fonts, work, skip = new Set()) {
    const find = (ref) => {
      for (const layer of scene.layers) {
        if (layer.id === ref) return { layer };
        for (const { animation, offset } of animationTreeEntries(layer.animations ?? []))
          if (animation?.id === ref) return { layer, animation, offset: offset ?? 0 };
      }
      return null;
    };
    return {
      span(ref) {
        let found = skip.has(ref) ? null : find(ref);
        if (!found && work.resolver) {
          for (const kind of ["animation", "layer"]) {
            try { found = find(work.resolver.resolve(ref, kind)); } catch { /* try the other kind */ }
            if (found) break;
          }
        }
        if (!found) {
          const names = idsInLayers(scene.layers.filter((layer) => !skip.has(layer.id)));
          throw problem(`No layer or animation "${ref}" in scene ${scene.id}.`, closest(ref, names));
        }
        // animationTreeEntries already gives a grouped animation its scene time.
        if (found.animation) return animationWindow(found.layer, found.animation, fonts);
        const window = entranceWindow(found.layer, fonts);
        if (!window) throw problem(`${ref} has no animations to time from; use a number or another layer.`);
        return window;
      },
      cue(name) {
        const cue = (document.cues ?? []).find((entry) => entry.name === name);
        if (!cue) throw problem(`No cue "${name}".${document.cues?.length ? "" : " set_cue {name, at} makes one."}`, closest(name, (document.cues ?? []).map((entry) => entry.name)));
        // A footage cue follows its clip as earlier ops in this edit left it.
        if (cue.layer !== undefined) {
          try { return Math.min(MAX_TIME, Math.max(0, round(footageCueTime(document, cue.layer, cue.media).time))); } catch { return cue.time; }
        }
        return cue.time;
      },
      auto() { return lastEntranceEnd(scene, fonts, { skip }); },
      // at:"f12" counts frames at the project's rate (timing.js resolveAt).
      fps: projectFps(document),
    };
  }

  // duplicate_layers {at, vary?}: copy n at the n-th time (seconds, cue:x, f12, after:x ...).
  async function applyDuplicateAt(document, operation, work) {
    const ids = Array.isArray(operation.layerIds) ? operation.layerIds : [];
    const scene = (operation.sceneId ? document.scenes.find((item) => item.id === operation.sceneId) : null)
      ?? document.scenes.find((item) => item.layers.some((layer) => layer.id === ids[0]));
    if (!scene) throw problem(`No layer "${ids[0]}".`);
    // One time (at:8 or at:"cue:drop") is one copy, as at:[8].
    const written = Array.isArray(operation.at) ? operation.at : [operation.at];
    const fonts = await fontsOf(document, work);
    const lookup = timeLookup(document, scene, fonts, work);
    operation.at = written.map((value) => round(resolveAt(value, lookup)));
    const made = await applyGeometryOperation(document, { ...operation, sceneId: scene.id }, { fonts });
    const root = scene.layers.find((layer) => layer.id === ids[0]);
    const cues = written.map((value, index) => (typeof value === "string" ? `${value.replace(/^cue:/, "")} at ${operation.at[index]}` : null)).filter(Boolean);
    const varied = Object.entries(operation.vary ?? {}).map(([key, values]) => `${key} ${values[0]} to ${values[values.length - 1]}`);
    work.notes.push(`${root?.name ?? ids[0]}: the original at ${round(made.first)} s (its Show), copies at ${operation.at.join(" ")} s${cues.length ? ` (${cues.join(", ")})` : ""}${varied.length ? `; ${varied.join(", ")} in time order` : ""}`);
    // What each copy took: the animations moved with its Show, the ones kept whole, the ones left on the original, the ones cut.
    const { moved = [], whole = [], left = [], cut = [] } = made.report ?? {};
    const list = (names) => `${names.slice(0, 6).join(", ")}${names.length > 6 ? ` and ${names.length - 6} more` : ""}`;
    const parts = [
      moved.length ? `moved with it: ${list(moved)}` : null,
      whole.length ? `kept whole scene (0-${scene.duration} s): ${list(whole)}` : null,
      left.length ? `left on the original (put there by a recorded move; withMoves:true copies them): ${list(left)}` : null,
      cut.length ? `cut to the scene: ${list(cut)}` : null,
    ].filter(Boolean);
    if (parts.length) work.notes.push(`${root?.name ?? ids[0]} copies: ${parts.join("; ")}`);
    // A copy fully under a full-frame layer above it is placed above that layer (or the note says it is hidden).
    const raised = raiseHiddenCopies(made.document, scene.id, made.rootIds ?? []);
    work.notes.push(...raised.notes);
    return raised.document === made.document ? made.document : parseDocument(raised.document);
  }

  async function applyTiming(document, raw, work) {
    const operation = structuredClone(raw);
    if (operation.type === "duplicate_layers") return applyDuplicateAt(document, operation, work);
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.layerId))
      ?? (operation.sceneId ? sceneOf(document, operation.sceneId) : null);
    if (!scene) throw problem(`No layer "${operation.layerId}".`);
    const fonts = await fontsOf(document, work);
    const lookup = timeLookup(document, scene, fonts, work);
    if (operation.type === "add_animation") {
      const value = operation.at ?? (operation.animation ? operation.animation.start : operation.start);
      const time = resolveAt(value, lookup);
      delete operation.at;
      if (operation.animation) operation.animation = { ...operation.animation, start: time };
      else operation.start = time;
    } else {
      operation.properties = { ...operation.properties, start: resolveAt(operation.properties.start, lookup) };
    }
    const context = await operationContext(document, [operation]);
    return parseDocument(applyOperations(document, [operation], context));
  }

  // A cut-out of the footage (cut_out marks it cutoutOf; a masked-type subject made before that)
  // sits on the footage's own pixels, so the camera carries it, and every layer stacked between
  // them: a title behind the subject is inside the shot. Left behind, the cut-out stays still
  // while the shot moves and the subject shows twice. Hiding the cut-out when masked-type ends
  // would not do: the camera can move during the title, and a cut-out can serve other titles.
  // Only layers outside groups, as the footage is when frame makes its camera.
  function cutoutSpan(scene, layer) {
    const roots = scene.layers.filter((item) => !item.parentId);
    const ids = new Set(roots.filter((item) => item.cutoutOf === layer.id).map((item) => item.id));
    for (const entry of scene.moves ?? []) if (entry.name === "masked-type" && entry.settings?.layer === layer.id && entry.settings.subject) ids.add(entry.settings.subject);
    const places = roots.map((item, index) => (ids.has(item.id) ? index : -1)).filter((index) => index >= 0);
    if (!places.length) return [];
    const at = roots.indexOf(layer), low = Math.min(at, ...places), high = Math.max(at, ...places);
    return roots.slice(low, high + 1).filter((item) => item !== layer).map((item) => item.id);
  }

  // A ui-plane's swing flat was placed in the frame: the camera goes home over it, so the plane lands flat at 90%.
  function planeLands(group, scene, work) {
    if (homeCamera(group, scene.layers, { width: scene.width, height: scene.height })) work.notes.push(`frame: ${group.id} goes home over the ui-plane swing, so the plane lands flat at 90% of the frame`);
  }

  // frame: the layer's group (or a new <layer>-camera group around it) moves so a region of the
  // layer fills the frame or sits at a spot: an instant step (cut) or an expo-out move.
  async function applyFrame(document, operation, work) {
    const fonts = await fontsOf(document, work);
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.layerId));
    if (!scene) throw problem(`No layer "${operation.layerId}".`, closest(String(operation.layerId), document.scenes.flatMap((item) => item.layers.map((layer) => layer.id))));
    if (operation.sceneId && operation.sceneId !== scene.id) throw problem(`${operation.layerId} is not in scene ${operation.sceneId}.`);
    const layerOf = (id) => scene.layers.find((item) => item.id === id);
    let group = layerOf(layerOf(operation.layerId).parentId);
    if (!group) {
      const taken = idsInDocument(document);
      let id = `${operation.layerId}-camera`;
      for (let number = 2; taken.has(id); number += 1) id = `${operation.layerId}-camera-${number}`;
      const layer = layerOf(operation.layerId);
      // A ui-plane's light falloff is a copy of the plane's box moved with it: the camera carries it too.
      const falloff = scene.layers.filter((item) => item.move?.name === "ui-plane" && item.move.part === "falloff" && !item.parentId
        && (layer.animations ?? []).some((animation) => String(animation.id ?? "").startsWith(`${item.move.instance}.plane-`)));
      const carried = cutoutSpan(scene, layer);
      try { scene.layers = groupLayers(document, scene.id, [...new Set([layer.id, ...falloff.map((item) => item.id), ...carried])], { name: `${layer.name || layer.id} camera`, id, fonts }).layers; }
      catch (error) { throw problem(error.message); }
      group = layerOf(id);
      work.notes.push(`frame: made the camera group ${id} around ${[layer.id, ...carried].join(", ")} (nothing looks different)`);
    }
    const layer = layerOf(operation.layerId);
    const time = resolveAt(operation.at, timeLookup(document, scene, fonts, work));
    if (time < 0 || time >= scene.duration) throw problem(`at is ${round(time)} s, outside the scene (0 to ${round(scene.duration)} s).`);
    let target;
    try { target = frameTransform({ group, layer, geometry: geometryOf(layer, document.scenes, fonts), layers: scene.layers, rect: operation.rect, to: operation.to ?? "center", frame: { width: scene.width, height: scene.height }, evaluate: (item) => evaluateLayer(item, time) }); }
    catch (error) { throw problem(error.message); }
    if (!(target.scaleX >= 0.05 && target.scaleX <= 40)) throw problem(`That framing scales ${group.id} by ${target.scaleX}; pick a rect between about 3% and 100% of the layer.`);
    const now = evaluateLayer(group, time);
    const from = { x: round(now.x), y: round(now.y), scaleX: round(now.scaleX ?? 1, 4), scaleY: round(now.scaleY ?? 1, 4) };
    const taken = idsInDocument(document);
    let id = `${group.id}.frame`;
    for (let number = 2; taken.has(id); number += 1) id = `${group.id}.frame-${number}`;
    const cut = operation.cut === true;
    if (cut && time < 0.001) {
      // A cut at the scene's start has no frame before it to step from: the group starts framed
      // (an animation clamped to 0 would show the wide shot on frame 0, a one-frame flash).
      Object.assign(group, target);
      work.notes.push(`frame ${layer.id} [${operation.rect.join(", ")}] at 0 s: ${group.id} starts at ${round(target.scaleX / (from.scaleX || 1), 2)}x of its framing before`);
      planeLands(group, scene, work);
      return;
    }
    // A cut is an instant step that ends at `at`, so the frame at that time shows the new
    // framing; speed_jump and the other motion rules treat a step under half a frame as a jump
    // on purpose.
    const start = cut ? Math.max(0, round(time - 0.001)) : round(time);
    const duration = cut ? 0.001 : Math.min(operation.dur ?? 0.7, round(scene.duration - time));
    group.animations = [...(group.animations ?? []), {
      id, name: cut ? "Camera cut" : "Camera move", kind: "custom", start, duration, easing: cut ? "linear" : "expo-out",
      unit: "layer", stagger: 0, order: "forward", from, to: target,
    }];
    const ratio = round(target.scaleX / (from.scaleX || 1), 2);
    work.notes.push(`frame ${layer.id} [${operation.rect.join(", ")}] at ${round(time)} s: ${cut ? "cut" : `${round(duration)} s move`} on ${group.id} to ${ratio}x of its framing before (${id})`);
    planeLands(group, scene, work);
  }

  // split_image: the picture becomes clipping groups of real pixels in its place (engine/splitImage.js).
  async function applySplitImage(document, operation, work) {
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.layerId));
    if (!scene) throw problem(`No layer "${operation.layerId}".`, closest(String(operation.layerId), document.scenes.flatMap((item) => item.layers.map((layer) => layer.id))));
    if (operation.sceneId && operation.sceneId !== scene.id) throw problem(`${operation.layerId} is not in scene ${operation.sceneId}.`);
    const layer = scene.layers.find((item) => item.id === operation.layerId);
    let source = null;
    if (layer.type === "image" && layer.src) {
      try { source = (await mediaOf(document, work))(layer.src); } catch { source = null; }
    }
    let made;
    try { made = splitImage(scene, layer.id, operation.boxes, { taken: idsInDocument(document), source }); }
    catch (error) { throw problem(error.message); }
    scene.layers = made.layers;
    work.notes.push(...made.notes);
  }

  async function applySetCue(document, operation, work) {
    let time;
    let pin = null;
    if (operation.layerId !== undefined) {
      let placed;
      try { placed = footageCueTime(document, operation.layerId, operation.media); } catch (error) { throw problem(error.message); }
      pin = { layer: placed.layer.id, name: placed.layer.name || placed.layer.id, media: operation.media, shown: placed.shown, raw: placed.time };
      time = Math.min(MAX_TIME, Math.max(0, placed.time));
    } else if (typeof operation.at === "number" || /^\s*\d*\.?\d+\s*$/.test(String(operation.at))) time = Number(operation.at);
    else {
      const fonts = await fontsOf(document, work);
      const parsed = parseAt(operation.at);
      if (parsed.kind === "auto") throw problem("set_cue needs a time; auto has no meaning outside a scene.");
      const name = parsed.kind === "cue" ? null : parsed.whole ?? parsed.target;
      const scene = name ? document.scenes.find((item) => idsInLayers(item.layers).some((id) => id === name || id === parsed.target)) ?? document.scenes[0] : document.scenes[0];
      time = resolveAt(operation.at, timeLookup(document, scene, fonts, work));
    }
    const cues = document.cues ?? [];
    const same = cues.find((cue) => cue.name === operation.name);
    if (same && same.kind !== "marker") throw problem(`The cue ${operation.name} comes from a ${same.kind}; choose another name for your marker.`);
    const cue = { name: operation.name, time: round(time), kind: "marker", ...(pin ? { layer: pin.layer, media: pin.media } : {}) };
    document.cues = [...cues.filter((entry) => entry.name !== operation.name), cue].sort((a, b) => a.time - b.time);
    const where = pin ? ` (${pin.media} s into ${pin.name}'s file${pin.shown ? "" : `; the clip does not show it, it would be at ${round(pin.raw)} s`})` : "";
    work.notes.push(`cue ${operation.name} at ${round(time)} s${where}${same ? " (moved)" : ""}`);
  }

  function applyRemoveCue(document, operation, work) {
    const cue = (document.cues ?? []).find((entry) => entry.name === operation.name);
    if (!cue) throw problem(`No cue "${operation.name}".`, closest(operation.name, (document.cues ?? []).map((entry) => entry.name)));
    if (cue.kind !== "marker") throw problem(`${operation.name} comes from a ${cue.kind}, not a marker you set; it cannot be removed here.`);
    document.cues = document.cues.filter((entry) => entry !== cue);
    work.notes.push(`removed cue ${operation.name}`);
  }

  async function applySetBrand(document, operation, work) {
    const brand = { name: operation.name };
    if (operation.colors !== undefined) {
      brand.colors = {};
      for (const [role, value] of Object.entries(operation.colors)) {
        const short = /^#([\da-f])([\da-f])([\da-f])$/i.exec(String(value));
        brand.colors[role] = short ? `#${short[1]}${short[1]}${short[2]}${short[2]}${short[3]}${short[3]}` : value;
      }
    }
    if (operation.fonts !== undefined) brand.fonts = operation.fonts.map((font) => (typeof font === "string" ? { family: font } : font));
    if (operation.logos !== undefined) {
      const media = await mediaOf(document, work);
      brand.logos = operation.logos.map((logo) => {
        const entry = typeof logo === "string" ? { media: logo } : logo;
        if (!isRecord(entry)) throw problem("Each logo is {media} (an uploaded picture's ID or name) or {text}.");
        if (entry.media !== undefined || entry.src !== undefined) {
          const found = media(entry.media ?? entry.src);
          return { media: found.id, ...(entry.name ? { name: entry.name } : {}) };
        }
        return entry;
      });
    }
    if (operation.motion !== undefined) brand.motion = operation.motion;
    // Checks the colours and the rest before any font is downloaded.
    const brands = [...(document.brands ?? []).filter((entry) => entry.name !== operation.name), brand];
    try { parseDocument({ ...document, brands }); } catch (error) { throw problem(error.message.replace(/^document\.brands\[\d+\]\./, "")); }
    if (brand.fonts?.length) await facesOf(document, brand, "crisp", "", work);
    const existed = (document.brands ?? []).some((entry) => entry.name === operation.name);
    document.brands = brands;
    work.notes.push(`brand ${operation.name} ${existed ? "replaced" : "saved"}${brand.fonts ? `: fonts ${brand.fonts.map((font) => `${font.family}${font.weight ? ` ${font.weight}` : ""}`).join(" / ")}` : ""}`);
  }

  function applyRemoveBrand(document, operation, work) {
    const brands = document.brands ?? [];
    if (!brands.some((brand) => brand.name === operation.name)) throw problem(`No brand kit "${operation.name}".`, closest(operation.name, brands.map((brand) => brand.name)));
    document.brands = brands.filter((brand) => brand.name !== operation.name);
    work.notes.push(`removed brand ${operation.name}`);
  }

  function applyMakeTemplate(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    const length = scene.duration;
    const beats = scene.composition?.beats ? composedBeats(scene) : null;
    let intro = operation.intro ?? (beats && beats[0].end < length / 2 ? beats[0].end : round(length * 0.15));
    let outro = operation.outro ?? (beats && length - beats.at(-1).start < length / 2 ? round(length - beats.at(-1).start) : round(length * 0.15));
    if (intro + outro >= length - 0.5) throw problem(`intro (${intro} s) and outro (${outro} s) leave no middle in a ${length} s scene; make them shorter.`);
    let fields = operation.fields;
    if (fields === undefined) {
      const used = new Set();
      fields = scene.layers.filter((layer) => (layer.type === "text" && layer.role !== "decor") || layer.type === "image").slice(0, 12).map((layer) => {
        let name = slug(layer.recipe ? `${layer.recipe.instance}${layer.recipe.part ? `-${layer.recipe.part}` : ""}` : layer.name ?? layer.id) || "field";
        for (let number = 2; used.has(name); number += 1) name = `${name.replace(/-\d+$/, "")}-${number}`;
        used.add(name);
        return { name, layer: layer.id, property: layer.type === "text" ? "text" : "src" };
      });
    } else {
      fields = fields.map((field) => {
        const layer = scene.layers.find((item) => item.id === field.layer);
        if (!layer) throw problem(`No layer "${field.layer}" in ${scene.id}.`, closest(field.layer, scene.layers.map((item) => item.id)));
        if (typeof field.property !== "string" || layer[field.property] === undefined || isRecord(layer[field.property]) || Array.isArray(layer[field.property]))
          throw problem(`${layer.id} has no simple property "${field.property}" (text, src, fill, fontSize, …).`, closest(String(field.property), Object.keys(layer).filter((key) => !isRecord(layer[key]) && !Array.isArray(layer[key]))));
        return { name: field.name ?? field.property, layer: layer.id, property: field.property };
      });
    }
    scene.template = { length, intro: round(intro), outro: round(outro), fields };
    work.notes.push(`template ${sceneLabel(scene)}: ${length} s, intro ${round(intro)} s and outro ${round(outro)} s keep their timing; fields ${fields.map((field) => field.name).join(", ") || "none"}`);
  }

  /**
   * Changes a scene's length. Times in the first `intro` seconds stay, times in the last `outro`
   * seconds move with the end, and the middle stretches. Short animations (1 s or less) keep
   * their length, and an exit stays tied to its end.
   */
  function retimeScene(document, scene, duration, work, { newScene = false } = {}) {
    const length = scene.duration;
    const starts = new Map(scene.layers.map((layer) => [layer, layer.mediaStart]));
    // A Speed animation decides which moment of the file plays when (mediaTime.js); beat cues
    // follow the file through the animations as they were.
    const animationsBefore = new Map(scene.layers.map((layer) => [layer, layer.animations]));
    const template = scene.template ?? { length, intro: round(length * 0.15), outro: round(length * 0.15), fields: [] };
    const { intro, outro } = template;
    if (duration < intro + outro + 0.5) throw problem(`A ${duration} s scene leaves no middle between the ${intro} s intro and ${outro} s outro; make it at least ${round(intro + outro + 0.5)} s.`);
    const middle = length - intro - outro;
    const scale = (duration - intro - outro) / middle;
    const map = (time) => round(time <= intro ? time : time >= length - outro ? time + duration - length : intro + (time - intro) * scale);
    const clamp = (time) => Math.min(duration, Math.max(0, time));
    const retimeList = (list) => (list ?? []).map((animation) => {
      if (!animation || typeof animation.start !== "number") return animation;
      const span = animation.kind === "composed" ? Math.max(0, ...(animation.animations ?? []).map((member) => (member.start ?? 0) + (member.duration ?? 0))) : animation.duration ?? 0;
      const end = animation.start + span;
      if (animation.kind === "composed" || span <= 1) {
        const start = animation.kind === "out" ? map(end) - span : map(animation.start);
        return { ...animation, start: round(clamp(Math.min(start, duration - span))) };
      }
      const start = clamp(map(animation.start));
      const newLength = round(Math.max(0.05, clamp(map(end)) - start));
      return { ...animation, start, duration: newLength, ...(animation.behavior ? { behavior: retimeBehavior(animation.behavior, span, newLength) } : {}) };
    });
    for (const layer of scene.layers) {
      layer.animations = retimeList(layer.animations);
      // A component plays its scene from componentStart, and a video or sound plays from
      // mediaStart: both move like the Show around them, so a sequence part still starts its
      // clock when it appears.
      if (layer.type === "component" && typeof layer.componentStart === "number") layer.componentStart = map(layer.componentStart);
      if (hasMediaPlay(layer) && typeof layer.mediaStart === "number") layer.mediaStart = map(layer.mediaStart);
    }
    scene.backgroundAnimations = retimeList(scene.backgroundAnimations);
    if (scene.assertions) scene.assertions = scene.assertions.map((assertion) => (typeof assertion.time === "number" ? { ...assertion, time: clamp(map(assertion.time)) } : assertion));
    // Planned stills (rests) move with the moments they cover; one squeezed to nothing, or onto
    // the one before it, is dropped (rests may not touch).
    if (scene.rests) {
      scene.rests = scene.rests.map((rest) => ({ at: clamp(map(rest.at)), until: clamp(map(rest.until)) }))
        .filter((rest, index, list) => rest.until > rest.at && (!index || rest.at > list[index - 1].until));
      if (!scene.rests.length) delete scene.rests;
    }
    scene.duration = round(duration);
    if (scene.template) scene.template = { ...scene.template, length: round(duration) };
    if (scene.composition) scene.composition = { ...scene.composition, duration: round(duration) };
    work.notes.push(`retime ${sceneLabel(scene)}: ${length} s → ${round(duration)} s (first ${intro} s and last ${outro} s keep their timing)`);
    // Beat and onset cues found in a sound move with it (a new scene's sounds have none yet).
    const cueNote = newScene ? null : moveBeatCues(document, scene, starts, length, animationsBefore);
    if (cueNote) work.notes.push(cueNote);
  }

  async function applyUseTemplate(document, operation, work) {
    const source = sceneOf(document, operation.template);
    if (!source.template) throw problem(`${source.id} is not a template; make_template {scene:"${source.id}"} makes it one.`);
    const id = operation.newSceneId;
    if (document.scenes.some((scene) => scene.id === id)) throw problem(`A scene ${id} exists already.`);
    const taken = idsInDocument(document);
    const base = idBase(source);
    let suffix = id.startsWith(base) ? id.slice(base.length) : `-${id}`;
    if (!suffix || [...copiedIds(source.layers, suffix).values()].some((copy) => taken.has(copy))) suffix = `-${id}`;
    const map = copiedIds(source.layers, suffix);
    const clash = [...map.values()].find((value) => taken.has(value));
    if (clash) throw problem(`The ID ${clash} is already used; give use_template another id.`);
    const scene = structuredClone(source);
    Object.assign(scene, nextScenePosition(document.scenes), { id, name: operation.name ?? `${source.name} copy`.slice(0, 120) });
    delete scene.variant;
    scene.layers = copyLayers(source.layers, suffix, taken);
    if (scene.assertions) scene.assertions = scene.assertions.map((assertion) => ({ ...assertion, target: map.get(assertion.target) ?? assertion.target, ...(assertion.other ? { other: map.get(assertion.other) ?? assertion.other } : {}) }));
    scene.template = { ...scene.template, fields: scene.template.fields.map((field) => ({ ...field, layer: map.get(field.layer) ?? field.layer })) };
    if (scene.composition) {
      scene.composition = { ...scene.composition, beats: scene.composition.beats.map((beat) => ({ ...beat, id: `${beat.id}${suffix}` })), backdrop: (scene.composition.backdrop ?? []).map((layerId) => map.get(layerId) ?? layerId) };
    }
    const values = operation.values ?? {};
    const names = scene.template.fields.map((field) => field.name);
    let media = null;
    for (const [name, value] of Object.entries(values)) {
      const field = scene.template.fields.find((entry) => entry.name === name);
      if (!field) throw problem(`The template has no field "${name}". Fields: ${names.join(", ")}.`, closest(name, names));
      const layer = scene.layers.find((item) => item.id === field.layer);
      if (field.property === "src" && layer.type === "image") {
        media ??= await mediaOf(document, work);
        const found = media(value);
        layer.src = found.src;
      } else {
        if (typeof value !== typeof layer[field.property]) throw problem(`${name} takes ${typeof layer[field.property] === "string" ? "text" : `a ${typeof layer[field.property]}`}.`);
        layer[field.property] = value;
      }
    }
    // Copy that changes no longer matches what the recipe or composition was given.
    if (Object.keys(values).length) delete scene.composition;
    const at = document.scenes.indexOf(source) + 1;
    document.scenes.splice(at, 0, scene);
    work.notes.push(`use_template ${sceneLabel(source)} → ${id}${Object.keys(values).length ? `, set ${Object.keys(values).join(", ")}` : ""}`);
    if (operation.duration !== undefined && operation.duration !== scene.duration) retimeScene(document, scene, operation.duration, work, { newScene: true });
  }

  async function applyRetime(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    if (operation.snap === "song") {
      const song = await songGrid?.(document, scene);
      if (!song?.grid) { work.notes.push(`snap to song: no change (no song with saved beats in ${sceneLabel(scene)}; detect_beats or fit_music measures one)`); return; }
      const result = moveCutsToEvents(scene, { from: operation.from, to: operation.to, reach: operation.reach ?? null, grid: song.grid });
      work.notes.push(snapText(result));
      followBoardCuts(document, scene, result.moved);
      return;
    }
    if (!scene.template && scene.composition) {
      await applyCompose(document, { type: "compose", sceneId: scene.id, duration: operation.duration }, work);
      return;
    }
    retimeScene(document, scene, operation.duration, work);
  }

  async function applyShift(document, operation, work) {
    const scene = sceneOf(document, operation.sceneId);
    const plain = typeof operation.at === "number" || /^\s*\d*\.?\d+\s*$/.test(String(operation.at));
    const at = round(plain ? Number(operation.at) : resolveAt(operation.at, timeLookup(document, scene, await fontsOf(document, work), work)));
    let receipt;
    try { receipt = shiftScene(document, scene, at, round(operation.by)); }
    catch (error) { throw problem(error.message); }
    work.notes.push(`shift ${sceneLabel(scene)}: ${Object.values(receipt).join("; ")}`);
  }

  // One receipt line per layer, however many marks the edit makes (an edit may hold 200 ops):
  // the op's own line for one mark, else how many, over which file seconds, and the layer's total.
  function noteMark(work, layerId, { name, at, removed, total, line }) {
    work.marks ??= new Map();
    let mark = work.marks.get(layerId);
    if (!mark) {
      mark = { index: work.notes.push(line) - 1, marked: 0, removed: 0, from: at, to: at };
      work.marks.set(layerId, mark);
    }
    mark[removed ? "removed" : "marked"] += 1;
    mark.from = Math.min(mark.from, at);
    mark.to = Math.max(mark.to, at);
    if (mark.marked + mark.removed === 1) return;
    const shown = (seconds) => Number(seconds.toFixed(2));
    const done = [mark.marked && `${mark.marked} agent boxes marked`, mark.removed && `${mark.removed} removed`].filter(Boolean).join(", ");
    work.notes[mark.index] = `mark_subject ${name}: ${done} at file ${shown(mark.from)}–${shown(mark.to)} s · ${total}`;
  }

  // The box is kept at the file moment the layer shows at t (sourceView.js), on the file the
  // layer plays now: boxes marked on an earlier file (before replace_media) are dropped.
  function applyMarkSubject(document, operation, work) {
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.layerId));
    if (!scene) throw problem(`No layer "${operation.layerId}".`, closest(String(operation.layerId), document.scenes.flatMap((item) => item.layers.map((layer) => layer.id))));
    const layer = scene.layers.find((item) => item.id === operation.layerId);
    const name = layer.name || layer.id;
    if (layer.type !== "video") throw problem(`mark_subject needs a video layer; ${name} is ${/^[aeiou]/.test(layer.type) ? "an" : "a"} ${layer.type} layer.`);
    const t = operation.t;
    const looked = t === undefined && operation.lookedAt?.src === layer.src ? operation.lookedAt.at : null;
    if (looked === null && (typeof t !== "number" || !Number.isFinite(t) || t < 0 || t > scene.duration)) {
      // The refusal names the layer's own span in scene seconds, so the next call can be sent as it is.
      const range = mediaPlaybackRange(layer, scene.duration);
      const [from, to] = [round(range?.start ?? 0), round(range?.end ?? scene.duration)];
      const middle = round((from + to) / 2);
      const said = t === undefined ? `No t and no look at ${name} yet: t is scene seconds` : "t is scene seconds";
      // retryWith: the answer's next resends this op with t in the layer's span (not the op's generic
      // example on a layer named "footage", which a weak agent sends as it is and fails again).
      throw Object.assign(problem(`${said}, from 0 to ${round(scene.duration)}. ${name} shows from ${from} to ${to} s (look {mode:"source", layer:"${name}", t:${middle}} first, then mark_subject {layer:"${name}", t:${middle}, box}; without t kino uses your last look at ${name}).`), { retryWith: { t: middle } });
    }
    const at = looked !== null ? round(looked) : round(mediaFrameState(layer, t).sourceTime);
    if (looked !== null) work.notes.push(`mark_subject ${name}: no t, so at your last look (file ${Number(at.toFixed(2))} s)`);
    const boxes = layer.subjectBoxes?.src === layer.src ? layer.subjectBoxes.boxes : [];
    const others = boxes.filter((entry) => Math.abs(entry.at - at) > SAME_MOMENT + 1e-9);
    const count = (number) => `${number} ${number === 1 ? "box" : "boxes"} on this layer`;
    const shown = (seconds) => Number(seconds.toFixed(2));
    // shows names what of the person's ask this frame shows (the origin word ask_unmet names). It is
    // kept apart from the subject (layer.askShows): the thing the ask points to may stand in the
    // background, and a box around it must not move the crop off the face. Alone (no box) it marks
    // only that; with a box the box marks the subject as usual; box:null removes the shows mark.
    const shows = operation.shows === undefined || operation.shows === null ? null : typeof operation.shows === "string" ? operation.shows.trim() : "";
    if (shows !== null && (shows.length < 1 || shows.length > 30)) throw problem('shows is 1-30 characters naming what of their ask this frame shows (the word ask_unmet names), such as shows:"tower".');
    const askMarks = layer.askShows?.src === layer.src ? layer.askShows.marks : [];
    const askOthers = askMarks.filter((entry) => Math.abs(entry.at - at) > SAME_MOMENT + 1e-9);
    if (shows && operation.box === null) {
      if (askOthers.length === askMarks.length) throw problem(`There is no shows mark at file ${shown(at)} s to remove.`);
      if (askOthers.length) layer.askShows = { src: layer.src, marks: askOthers };
      else delete layer.askShows;
      work.notes.push(`mark_subject ${name}: removed the shows mark at file ${shown(at)} s`);
      return;
    }
    if (shows && operation.box === undefined) {
      if (askOthers.length >= MAX_ASK_SHOWS) throw problem(`${name} has ${MAX_ASK_SHOWS} shows marks, the most kept.`);
      layer.askShows = { src: layer.src, marks: [...askOthers, { at, what: shows }].sort((a, b) => a.at - b.at) };
      work.notes.push(`mark_subject ${name}: shows "${shows}" at file ${shown(at)} s (the subject boxes are unchanged)`);
      return;
    }
    if (operation.box === null) {
      if (others.length === boxes.length) {
        const times = boxes.map((entry) => shown(entry.at));
        throw problem(`There is no box at file ${shown(at)} s to remove (${times.length ? `boxes at ${times.length > 8 ? `${times.slice(0, 8).join(", ")}, …` : times.join(", ")} s` : "no boxes on this layer"}).`);
      }
      if (others.length) layer.subjectBoxes = { src: layer.src, boxes: others };
      else delete layer.subjectBoxes;
      noteMark(work, layer.id, { name, at, removed: true, total: count(others.length),
        line: `mark_subject ${name}: removed the box at file ${shown(at)} s · ${count(others.length)}` });
      return;
    }
    // Four numbers from 0 to 1 are a fraction box (many vision tools give those): a subject under
    // 1% of the frame in its top-left corner is not what was meant.
    if (Array.isArray(operation.box) && operation.box.length === 4 && operation.box.every((value) => typeof value === "number" && value >= 0 && value <= 1)) {
      const percent = operation.box.map((value) => round(value * 100));
      throw problem(`box is in % of the source frame (0–100), not 0–1: [${percent.join(", ")}], not [${operation.box.join(", ")}].`);
    }
    const box = subjectBox(operation.box);
    if (!box) throw problem('box is [x, y, w, h] in % of the source frame (look {mode:"source"} draws the grid), such as [40, 10, 25, 80]: each from 0 to 100, w and h above 0, x + w and y + h at most 100.');
    if (others.length >= MAX_SUBJECT_BOXES) throw problem(`${name} has ${MAX_SUBJECT_BOXES} subject boxes, the most kept; remove some with box:null.`);
    const part = operation.part === undefined || operation.part === null ? null : typeof operation.part === "string" ? operation.part.trim() : "";
    if (part !== null && (part.length < 1 || part.length > MAX_PART)) throw problem(`part is 1-${MAX_PART} characters naming the part you mean (eyes), or leave it out for the whole subject; yours is ${part.length}.`);
    if (shows && askOthers.length >= MAX_ASK_SHOWS) throw problem(`${name} has ${MAX_ASK_SHOWS} shows marks, the most kept.`);
    layer.subjectBoxes = { src: layer.src, boxes: [...others, { at, box, by: "agent", ...(part ? { part } : {}) }].sort((a, b) => a.at - b.at) };
    if (shows) layer.askShows = { src: layer.src, marks: [...askOthers, { at, what: shows }].sort((a, b) => a.at - b.at) };
    noteMark(work, layer.id, { name, at, removed: false, total: count(others.length + 1),
      line: `mark_subject ${name}: agent box [${box.join(", ")}]${part ? ` (${part})` : ""}${shows ? ` and shows "${shows}"` : ""} at file ${shown(at)} s · ${count(others.length + 1)}` });
  }

  // Reads the layer's own marks and the faces a full check saved (never a new decode). Returns
  // {x, y, edge, time, faceWidth, line}: the point, whether the layers' center or bottom goes on it,
  // the face box's width on screen (to size type against) and the receipt's words for the source.
  async function faceTarget(document, scene, operation, work, layers) {
    const footage = scene.layers.find((layer) => layer.id === operation.of);
    if (!footage) throw problem(`No video layer "${operation.of}" in ${sceneLabel(scene)} (the layers placed are there).`, closest(String(operation.of), scene.layers.filter((layer) => layer.type === "video").map((layer) => layer.name || layer.id)));
    const name = footage.name || footage.id;
    if (footage.type !== "video") throw problem(`place {on} needs a video layer in of; ${name} is ${/^[aeiou]/.test(footage.type) ? "an" : "a"} ${footage.type} layer.`);
    const fonts = await fontsOf(document, work);
    // Default: the earliest entrance among the placed layers (0 when none has one).
    const entrances = layers.map((layer) => entranceWindow(layer, fonts)?.[0]).filter((start) => Number.isFinite(start));
    const time = operation.at !== undefined ? resolveAt(operation.at, timeLookup(document, scene, fonts, work)) : (entrances.length ? Math.min(...entrances) : 0);
    if (!(time >= 0 && time <= scene.duration)) throw problem(`at is ${round(time)} s, outside the scene (0 to ${round(scene.duration)} s).`);
    const sourceTime = mediaFrameState(footage, time).sourceTime;
    let size = null;
    try { const file = (await mediaOf(document, work))(footage.src); if (file?.width > 0 && file?.height > 0) size = { width: file.width, height: file.height }; } catch { /* drawn as the box's shape */ }
    const marks = footage.subjectBoxes?.src === footage.src ? footage.subjectBoxes.boxes : [];
    const samples = (await subjectSamples?.(footage).catch(() => null)) ?? [];
    const found = pickFace({ marks, samples, sourceTime, on: operation.on, size });
    const t = round(time);
    // No face: the refusal names the mark call (its own example would place on a slot instead).
    if (!found)
      throw Object.assign(problem(`No face on ${name} near file ${round(sourceTime)} s (no mark there${samples.length ? ", and kino found no face in the saved samples" : ", and no faces measured yet: check measures them in camera footage, drawn faces are mostly missed"}). Look at the frame (look {mode:"source", layer:"${name}", t:${t}}), mark the head: mark_subject {layer:"${name}", t:${t}, box:[x, y, w, h], part:"face"} (or part:"${operation.on === "above-head" ? "face" : operation.on}" for the part itself), then place again.`), { noExample: true });
    const { point, edge } = facePartPoint(found, operation.on, { offset: operation.offset });
    const spot = subjectOnScene(scene, footage, time, [point[0], point[1], 0, 0], size);
    const face = subjectOnScene(scene, footage, time, found.box, size);
    if (!spot || !face) throw problem(`${name} has no size at ${t} s.`);
    const shares = found.how === "part" ? null : facePartPoint(found, operation.on, {}).point;
    const how = found.how === "part"
      ? `your ${operation.on === "between-eyes" ? "eyes" : operation.on} mark at file ${round(found.at)} s (exact)`
      : `${found.how === "head" ? "your head mark" : "the face kino found"} at file ${round(found.at)} s, an estimate from the box${shares && operation.on !== "above-head" ? ` (${operation.on} at ${Math.round(((shares[1] - found.box[1]) / found.box[3]) * 100)}% of its height)` : ""}: look {mode:"frame", t:${t}} confirms it; offset:[x, y] (% of the face box)${["face", "above-head"].includes(operation.on) ? "" : ` or mark_subject {part:"${operation.on}"}`} corrects it`;
    return { x: spot.x0, y: spot.y0, edge, time: t, faceWidth: Math.round(face.x1 - face.x0), line: `${{ "between-eyes": "between the eyes", "above-head": "above the head" }[operation.on] ?? `on the ${operation.on}`} of ${name} at ${t} s: ${how}` };
  }

  // A layer shows at `at` when it and every group around it are visible, with their opacities
  // multiplied over 0.01 (text a group fades in is not on screen before the group is; a cut-out
  // its group hides covers nothing).
  function shownWithGroups(scene, layer, at) {
    const byId = new Map(scene.layers.map((item) => [item.id, item]));
    let opacity = 1;
    for (let item = layer, depth = 0; item && depth < 64; item = byId.get(item.parentId), depth += 1) {
      const state = evaluateLayer(item, at);
      if (item.visible === false || state.visible === false) return false;
      opacity *= Math.max(0, Math.min(1, Number.isFinite(state.opacity) ? state.opacity : 1));
    }
    return opacity > 0.01;
  }

  // The run of seconds the placed text is on screen around `time` (sampled every 0.1 s over the
  // scene; the run holding `time`, else the first after it, else the last before it), as range
  // [start, end] and up to 24 times spread over it (shownWithGroups).
  function holdOf(scene, layers, time) {
    const step = 0.1;
    const shown = (at) => layers.some((layer) => shownWithGroups(scene, layer, at));
    const runs = [];
    for (let index = 0; index * step <= scene.duration + 1e-9; index += 1) {
      const at = Math.min(scene.duration, index * step);
      if (!shown(at)) continue;
      const last = runs.at(-1);
      if (last && at - last[1] <= step + 1e-9) last[1] = at;
      else runs.push([at, at]);
    }
    const run = runs.find(([start, end]) => time >= start - step && time <= end + step) ?? runs.find(([start]) => start >= time) ?? runs.at(-1) ?? [time, time];
    const count = Math.min(24, Math.round((run[1] - run[0]) / step) + 1);
    const times = count < 2 ? [run[0]] : Array.from({ length: count }, (_, index) => Math.round((run[0] + ((run[1] - run[0]) * index) / (count - 1)) * 1000) / 1000);
    return { range: [round(run[0]), round(run[1])], times };
  }

  // A cut_out copy's measured subjectBox (shares of its box), else a video layer's mark_subject
  // boxes nearest the moment (the faces a full check saved when there is no mark). around:"subject"
  // takes the topmost cut-out above the text, else the topmost marked shot showing then.
  // The subject is measured at each sampled second the text is on screen (its run of shown
  // frames around `time`), so a subject that moves is cleared for the whole hold: moments [{t, box}].
  // Returns {box: {x0, y0, x1, y1} (at `time`, boxTime rounded), time (where the text is measured: at, else the end
  // of its entrance), moments, hold: [start, end], name, behind, line}.
  async function subjectTarget(document, scene, operation, work, layers) {
    const fonts = await fontsOf(document, work);
    const windows = layers.map((layer) => entranceWindow(layer, fonts)).filter(Boolean);
    const time = operation.at !== undefined ? resolveAt(operation.at, timeLookup(document, scene, fonts, work)) : (windows.length ? Math.min(...windows.map((window) => window[0])) : 0);
    if (!(time >= 0 && time <= scene.duration)) throw problem(`at is ${round(time)} s, outside the scene (0 to ${round(scene.duration)} s).`);
    const t = round(time);
    const settled = operation.at !== undefined || !windows.length ? time : Math.min(scene.duration, Math.max(...windows.map((window) => window[1])));
    const top = Math.max(...layers.map((layer) => scene.layers.indexOf(layer)));
    const isCover = (layer) => Boolean(layer.cutoutOf) && Array.isArray(layer.subjectBox) && layer.subjectBox.length === 4;
    const marksOf = (layer) => (layer.type === "video" && layer.subjectBoxes?.src === layer.src ? layer.subjectBoxes.boxes : []);
    const shows = (layer, at = time) => {
      if (!shownWithGroups(scene, layer, at)) return false;
      const range = layer.type === "video" ? mediaPlaybackRange(layer, scene.duration) : null;
      return !range || (at >= range.start - 1e-6 && at <= range.end + 1e-6);
    };
    const hold = holdOf(scene, layers, time);
    let pick;
    if (operation.around === "subject") {
      pick = scene.layers.filter((layer, index) => index > top && isCover(layer) && shows(layer)).at(-1)
        ?? scene.layers.filter((layer) => !layer.cutoutOf && marksOf(layer).length && shows(layer)).at(-1);
      if (!pick) throw problem(`No marked subject shows with ${layers.map((layer) => layer.name || layer.id).join(", ")} at ${t} s: mark_subject {layer:"<shot>", t:${t}, box:[x, y, w, h]} on the shot under it (or cut_out it), then place again; or around:"<shot>".`);
    } else {
      pick = scene.layers.find((layer) => layer.id === operation.around);
      if (!pick) throw problem(`${operation.around} is not in ${sceneLabel(scene)} (the layers placed are there).`);
    }
    const name = pick.name || pick.id;
    const behind = scene.layers.indexOf(pick) > top;
    // The subject's box at each second of the hold the subject shows, and at `time`.
    const over = (boxAt) => {
      const box = boxAt(time);
      if (!box) throw problem(`${name} has no size at ${t} s.`);
      const moments = hold.times.filter((at) => shows(pick, at)).map((at) => ({ t: at, box: boxAt(at) })).filter((moment) => moment.box);
      return { box, boxTime: t, time: settled, moments, hold: hold.range };
    };
    if (isCover(pick)) return { ...over((at) => cutoutOnScene(scene, pick, at)), name, behind, line: `the measured subject of the cut-out ${name}` };
    if (pick.type !== "video") throw problem(`around needs a video layer with a mark_subject box or a cut_out copy; ${name} is ${/^[aeiou]/.test(pick.type) ? "an" : "a"} ${pick.type} layer.`);
    let size = null;
    try { const file = (await mediaOf(document, work))(pick.src); if (file?.width > 0 && file?.height > 0) size = { width: file.width, height: file.height }; } catch { /* drawn as the box's shape */ }
    const marks = marksOf(pick);
    const samples = marks.length ? [] : (await subjectSamples?.(pick).catch(() => null)) ?? [];
    // The file box ([x, y, w, h] in %) the marks (else the faces kino found) give at file second sourceTime.
    const fileBox = (sourceTime) => {
      let boxes = [], how, face = false;
      if (marks.length) {
        const nearest = marks.reduce((best, entry) => (Math.abs(entry.at - sourceTime) < Math.abs(best.at - sourceTime) ? entry : best));
        const moment = marks.filter((entry) => Math.abs(entry.at - nearest.at) <= SAME_MOMENT + 1e-9);
        face = !moment.some((entry) => !entry.part);
        boxes = (face ? moment : moment.filter((entry) => !entry.part)).map((entry) => entry.box);
        how = `your mark at file ${round(nearest.at)} s`;
      } else {
        const found = pickFace({ marks: [], samples, sourceTime, on: "face", size });
        if (found) { boxes = [found.box]; how = `the face kino found at file ${round(found.at)} s`; face = true; }
      }
      if (!boxes.length) return null;
      const x0 = Math.min(...boxes.map((box) => box[0])), y0 = Math.min(...boxes.map((box) => box[1]));
      // A face (part marks or a found face) has its body under it: the box runs to the picture's
      // bottom, so text set "below" does not land on the chest.
      const x1 = Math.max(...boxes.map((box) => box[0] + box[2])), y1 = face ? 100 : Math.max(...boxes.map((box) => box[1] + box[3]));
      if (face) how += ", a face taken down to the picture's bottom for the body under it";
      return { box: [x0, y0, x1 - x0, y1 - y0], how };
    };
    const first = fileBox(mediaFrameState(pick, time).sourceTime);
    if (!first) throw Object.assign(problem(`No subject marked on ${name} (look {mode:"source", layer:"${name}", t:${t}}, then mark_subject {layer:"${name}", t:${t}, box:[x, y, w, h]} and place again).`), { noExample: true });
    const boxAt = (at) => {
      const found = at === time ? first : fileBox(mediaFrameState(pick, at).sourceTime);
      return found ? subjectOnScene(scene, pick, at, found.box, size) : null;
    };
    return { ...over(boxAt), name, behind, line: `the subject of ${name} at ${t} s (${first.how})` };
  }

  // The second part of a split: a copy of the text right above it (its animations too), named "<name> 2".
  function splitCopy(document, scene, layer) {
    const taken = new Set(document.scenes.flatMap((item) => item.layers.map((entry) => entry.id)));
    let number = 2;
    while (taken.has(`${layer.id}-${number}`)) number += 1;
    const id = `${layer.id}-${number}`;
    const { document: copied, rootIds } = duplicateLayers(document, scene.id, [layer.id], { ids: new Map([[layer.id, id]]) });
    const copy = copied.scenes.find((item) => item.id === scene.id).layers.find((item) => item.id === rootIds[0]);
    copy.name = `${layer.name || layer.id} ${number}`;
    scene.layers.splice(scene.layers.indexOf(layer) + 1, 0, copy);
    return copy;
  }

  // The file's size comes from its media record and the faces from the saved samples, so the agent
  // names only the layer. A layer kino already framed (its blurred backdrop is there, or the crop
  // would not move) is said so in the receipt, not refused.
  async function applyFrameShot(document, operation, work) {
    const media = await mediaOf(document, work);
    const allIds = () => document.scenes.flatMap((item) => item.layers.map((layer) => layer.id));
    for (const layerId of operation.layerIds) {
      const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId));
      if (!scene) throw problem(`No layer "${layerId}".`, closest(String(layerId), allIds()));
      if (operation.sceneId && operation.sceneId !== scene.id) throw problem(`${layerId} is not in scene ${operation.sceneId}.`);
      const layer = scene.layers.find((item) => item.id === layerId);
      const name = layer.name || layer.id;
      if (layer.type !== "video") throw problem(`frame_shot needs a video layer; ${name} is ${/^[aeiou]/.test(layer.type) ? "an" : "a"} ${layer.type} layer.`);
      let file;
      try { file = media(layer.src); }
      catch { throw problem(`frame_shot needs ${name}'s file in kino's media library (import it with project {action:"import", file} and use its src).`); }
      const size = { width: file.width, height: file.height };
      const samples = (await subjectSamples?.(layer)) ?? [];
      // Logos the footage finder found burned into the file: the crop keeps them out (a reset to the
      // full frame brought one back in a director's draft, .scratch/ceiling/c/result.md friction 2).
      const marks = Array.isArray(file.footage?.marks) ? file.footage.marks.filter((mark) => Array.isArray(mark?.box) && mark.box.length === 4) : [];
      let shot;
      try { shot = frameShot(scene, layer, { size, samples, taken: new Set(allIds()), marks }); }
      catch (error) {
        if (!/is already framed/.test(error.message)) throw problem(error.message);
        const backdrop = error.message.match(/framed: (.+) is its blurred backdrop/)?.[1] ?? "a blurred copy";
        work.notes.push(`frame_shot ${name}: already framed (${backdrop} is its blurred backdrop; delete it to frame again)`);
        continue;
      }
      const same = ["x", "y", "width", "height"].every((key) => Math.abs((layer[key] ?? 0) - shot.patch[key]) <= 1);
      if (shot.kind === "fill" && same) { work.notes.push(`frame_shot ${name}: already framed (kino's crop is where it is)`); continue; }
      let next;
      try { next = applyOperations(document, [{ type: "frame_shot", sceneId: scene.id, layerId, size, samples, ...(marks.length ? { marks } : {}) }]); }
      catch (error) { throw problem(error.message); }
      document.scenes = next.scenes;
      const box = `${shot.patch.width}×${shot.patch.height} at ${shot.patch.x}, ${shot.patch.y}`;
      const on = { mark: "the marked subject", "mark-salient": "the mark and what kino sees around it", face: "the face", salient: "what kino sees (a saliency box)" }[shot.on];
      work.notes.push(shot.kind === "fill"
        ? `frame_shot ${name}: ${on ? `cropped to ${on}` : "filled the frame"} (${box})`
        : `frame_shot ${name}: whole shot as a card (${box}), blurred backdrop ${shot.backdrop.id} added under it`);
      if (shot.marks) work.notes.push(shot.marks.out
        ? `frame_shot ${name}: the mark burned into its ${markPlaces(marks)} stays outside the crop (${shot.marks.zoom}x)`
        : `frame_shot ${name}: the mark burned into its ${markPlaces(marks)} still shows: cropping it out would ${shot.marks.kept === "face" ? "cut the subject" : `need over ${MARK_ZOOM_MOST}x`}. ${markWays(name, marks, { width: scene.width, height: scene.height }, size, shot.patch)}`);
      // No saved faces and no mark: kino framed the file by its size alone. Faces are measured by a full check.
      if (!samples.length && !layer.subjectBoxes?.boxes?.length)
        work.notes.push(`frame_shot ${name}: no faces measured for this file yet, so the frame uses only its size (a full check with pixels on finds faces; then frame_shot again after deleting the backdrop, or mark_subject)`);
      // The op writes the box once; a move or scale animation of the layer keeps its own x, y, width or height.
      const framed = document.scenes.flatMap((item) => item.layers).find((item) => item.id === layerId);
      const moving = (framed?.animations ?? []).filter((animation) => /"(?:x|y|width|height)":/.test(JSON.stringify([animation.from ?? null, animation.to ?? null, animation.keyframes ?? null])));
      if (moving.length)
        work.notes.push(`frame_shot ${name}: ${moving.length} animation${moving.length === 1 ? "" : "s"} on it still move or scale the layer from its old box and pull it off the frame above (delete_animation ${moving.length === 1 ? "it" : "them"}, or update_animation to the new box)`);
    }
  }

  function applySource(document, operation, work) {
    const name = typeof operation.name === "string" ? operation.name.trim() : "";
    if (!name || name.length > SOURCE_LIMITS.name) throw problem(`source name is 1–${SOURCE_LIMITS.name} characters: what the material is, such as "README" or "their message".`);
    const list = document.sources ?? [];
    const at = list.findIndex((entry) => entry.name.toLowerCase() === name.toLowerCase());
    if (operation.text === null) {
      if (at < 0) throw problem(`There is no source "${name}" to remove.`, list.map((entry) => entry.name));
      list.splice(at, 1);
      document.sources = list;
      work.notes.push(`source "${name}" removed · ${list.length} left`);
      return;
    }
    if (typeof operation.text !== "string" || !operation.text.trim()) throw problem("source text is the material itself, copied word for word (null removes the source).");
    if (operation.text.length > SOURCE_LIMITS.text)
      throw problem(`source text is at most ${SOURCE_LIMITS.text} characters (it has ${operation.text.length}): save the parts the video uses, or split it into two sources.`);
    if (at < 0 && list.length >= SOURCE_LIMITS.count) throw problem(`At most ${SOURCE_LIMITS.count} sources: replace one (same name) or remove one (text:null).`, list.map((entry) => entry.name));
    if (at < 0) list.push({ name, text: operation.text });
    else list[at] = { name: list[at].name, text: operation.text };
    document.sources = list;
    work.notes.push(`source "${name}" ${at < 0 ? "saved" : "replaced"}: ${operation.text.length} characters · ${list.length} source${list.length === 1 ? "" : "s"}`);
  }

  return {
    timeLookup, applyTiming, applyFrame, applySplitImage, applySetCue, applyRemoveCue, applySetBrand, applyRemoveBrand,
    applyMakeTemplate, applyUseTemplate, applyRetime, applyShift, applyMarkSubject, applyFrameShot, applySource,
    faceTarget, subjectTarget, splitCopy,
  };
}
