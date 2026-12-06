// Canonical list of kino's studio capabilities, document capability detection, and vivid
// plain-English live activity headlines for agent tool calls.
// Shared by the server and the dashboard: plain JavaScript, zero Node or DOM APIs.

export const STUDIO_CAPABILITIES = Object.freeze([
  Object.freeze({
    id: "3d-scene",
    label: "3D scene",
    shortLabel: "3D",
    summary: "Interactive 3D scenes, lighting, and GLB models.",
  }),
  Object.freeze({
    id: "rive",
    label: "Rive animation",
    shortLabel: "Rive",
    summary: "Rigged vector characters, icons, and state machines.",
  }),
  Object.freeze({
    id: "hand-drawn",
    label: "Hand-drawn",
    shortLabel: "Hand-drawn",
    summary: "Pressure-tapered pen lines, hatching, and frame poses.",
  }),
  Object.freeze({
    id: "line-art-trace",
    label: "Line-art trace",
    shortLabel: "Line art",
    summary: "Vector line art and ink contours traced from images or clips.",
  }),
  Object.freeze({
    id: "cut-out",
    label: "Subject cut-out",
    shortLabel: "Cut-out",
    summary: "Foreground subject isolation for layered depth and outlines.",
  }),
  Object.freeze({
    id: "object-track",
    label: "Object tracking",
    shortLabel: "Tracking",
    summary: "Motion tracking, pinned callouts, and camera stabilization.",
  }),
  Object.freeze({
    id: "screen-recording",
    label: "Screen recording",
    shortLabel: "Recording",
    summary: "Screen capture with click zoom, smooth pointer, and click rings.",
  }),
  Object.freeze({
    id: "optical-flow",
    label: "Optical-flow slow-mo",
    shortLabel: "Slow-mo",
    summary: "Smooth slow-motion blending and footage motion blur.",
  }),
  Object.freeze({
    id: "voice-isolation",
    label: "Voice isolation",
    shortLabel: "Audio",
    summary: "Background noise cleanup, voice leveling, and speech captions.",
  }),
  Object.freeze({
    id: "beat-sync",
    label: "Beat sync",
    shortLabel: "Beat sync",
    summary: "Music analysis and cuts locked to beats and drops.",
  }),
  Object.freeze({
    id: "color-grade",
    label: "Color grade",
    shortLabel: "Color",
    summary: "Color looks, selective hue ranges, LUTs, and film finish.",
  }),
  Object.freeze({
    id: "particles-light",
    label: "Particles & light",
    shortLabel: "Particles",
    summary: "Embers, sparks, dust, light rays, film burn, and glow.",
  }),
]);

const CAPABILITY_BY_ID = new Map(STUDIO_CAPABILITIES.map((cap) => [cap.id, cap]));

const HAND_DRAWN_FILLS = new Set(["hatch", "crosshatch", "scribble"]);
const COLOR_GRADE_EFFECTS = new Set([
  "color-look",
  "color-ranges",
  "color-grade",
  "color-wheels",
  "curves",
  "lut",
  "white-balance",
]);
const PARTICLES_LIGHT_EFFECTS = new Set([
  "embers",
  "sparks",
  "snow",
  "dust",
  "rain",
  "streaks",
  "bokeh",
  "fog",
  "light-rays",
  "light-leaks",
  "lens-flare",
  "film-burn",
  "lightning",
  "glow",
]);
const CUTOUT_MOVES = new Set(["energy-aura", "rim-light", "backdrop-flash"]);

const THREE_PATTERN = /(?:from\s+["']three(?:\/[^"']*)?["']|\bTHREE\b|\bGLTFLoader\b)/;
const RIVE_PATTERN = /(?:from\s+["'][^"']*rive[^"']*["']|\bRiveCanvas\b|\b@rive-app\b)/i;
const GLB_PATTERN = /\.gl(?:b|tf)(?:$|\?)/i;
const RIV_PATTERN = /\.riv(?:$|\?)/i;
const VOICE_NAME_PATTERN = /\b(voice|vocal|vocals|narration|narrator|speech|dialogue|interview|voiceover|vo)\b/i;
const MUSIC_NAME_PATTERN = /\b(music|song|beat|beats|soundtrack|bgm)\b/i;

function isRecord(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function hasFileValue(values, pattern) {
  if (!isRecord(values)) return false;
  return Object.values(values).some((entry) => typeof entry === "string" && pattern.test(entry));
}

function hasInputType(inputs, type) {
  if (!Array.isArray(inputs)) return false;
  return inputs.some((input) => isRecord(input) && input.type === type);
}

function hasActiveFinish(finish) {
  if (finish === true) return true;
  if (!isRecord(finish)) return false;
  return Object.values(finish).some((value) => (typeof value === "number" && value > 0) || value === true);
}

function isScript3d(script, inputs, values) {
  return (typeof script === "string" && THREE_PATTERN.test(script))
    || hasInputType(inputs, "model")
    || hasFileValue(values, GLB_PATTERN);
}

function isScriptRive(script, inputs, values) {
  return (typeof script === "string" && RIVE_PATTERN.test(script))
    || hasInputType(inputs, "rive")
    || hasFileValue(values, RIV_PATTERN);
}

function hasHandDrawnFields(fields) {
  if (!isRecord(fields)) return false;
  if (typeof fields.penSize === "number" && fields.penSize > 0) return true;
  if (typeof fields.penBoil === "number" && fields.penBoil > 0) return true;
  if (fields.doodle && fields.doodle !== false) return true;
  if (fields.poses && fields.poses !== false) return true;
  if (typeof fields.fillStyle === "string" && HAND_DRAWN_FILLS.has(fields.fillStyle)) return true;
  return false;
}

function hasPosesAnimation(layer) {
  return (layer.animations ?? []).some((animation) =>
    isRecord(animation) && (animation.name === "Poses" || (typeof animation.id === "string" && animation.id.endsWith("-poses"))));
}

function hasOpticalFlow(layer) {
  if (typeof layer.mediaMotionBlur === "number" && layer.mediaMotionBlur > 0) return true;
  if (layer.mediaFrameBlend && layer.mediaFrameBlend !== "off" && layer.mediaFrameBlend !== "none") return true;
  return false;
}

function hasVoiceIsolation(layer) {
  if (layer.voiceCleanup && layer.voiceCleanup !== "off") return true;
  if (typeof layer.voiceLevel === "number" && layer.voiceLevel !== 0) return true;
  if (typeof layer.voiceLift === "number" && layer.voiceLift > 0) return true;
  if (typeof layer.voiceShift === "number" && layer.voiceShift !== 0) return true;
  if (layer.isolatedVoice) return true;
  return false;
}

/**
 * Inspects a kino document and returns only the studio capabilities genuinely used in it,
 * in canonical STUDIO_CAPABILITIES order. Empty or plain documents return [].
 */
export function projectStudioCapabilities(document) {
  const scenes = Array.isArray(document?.scenes) ? document.scenes : [];
  if (!scenes.length) return [];
  const found = new Set();

  const boardBeatCut = Array.isArray(document?.board?.shots)
    && document.board.shots.some((shot) => isRecord(shot) && shot.pacing === "beat_cut");

  for (const scene of scenes) {
    if (!isRecord(scene)) continue;
    const layers = Array.isArray(scene.layers) ? scene.layers : [];
    const moves = Array.isArray(scene.moves) ? scene.moves : [];
    const tracks = Array.isArray(scene.tracks) ? scene.tracks : [];
    const markers = Array.isArray(scene.markers) ? scene.markers : [];

    if (tracks.length > 0) found.add("object-track");
    if (hasActiveFinish(scene.finish)) found.add("color-grade");

    const hasBeatMarkers = markers.some((marker) => {
      const name = String(marker?.name ?? marker?.label ?? "");
      return /^song-|^beat\b/i.test(name);
    });
    if (hasBeatMarkers) found.add("beat-sync");

    for (const move of moves) {
      const name = String(move?.name ?? "");
      if (name === "screen-recording") found.add("screen-recording");
      if (CUTOUT_MOVES.has(name)) found.add("cut-out");
      if (name === "voice-type") found.add("voice-isolation");
      if (name === "light-sweep") found.add("particles-light");
    }

    const pathParents = new Set(
      layers.filter((layer) => layer?.type === "path" && layer.parentId).map((layer) => layer.parentId),
    );

    let hasAudioLayer = false;
    for (const layer of layers) {
      if (!isRecord(layer)) continue;

      if (layer.type === "script") {
        if (isScript3d(layer.script, layer.inputs, layer.values)) found.add("3d-scene");
        if (isScriptRive(layer.script, layer.inputs, layer.values)) found.add("rive");
      }
      if (typeof layer.src === "string" && RIV_PATTERN.test(layer.src)) found.add("rive");

      if (hasHandDrawnFields(layer) || hasPosesAnimation(layer)) found.add("hand-drawn");

      if (layer.lineArt || layer.traced || layer.traceSource || layer.sourceKind === "trace") {
        found.add("line-art-trace");
      } else if (layer.type === "group" && pathParents.has(layer.id) && /^trace(?:-\d+)?$/i.test(String(layer.name ?? ""))) {
        found.add("line-art-trace");
      }

      if (
        layer.cutoutOf
        || layer.cutout
        || layer.subjectBox
        || (typeof layer.src === "string" && /[-_]cutout\b/i.test(layer.src))
      ) {
        found.add("cut-out");
      }

      if (isRecord(layer.pin) || layer.stabilized) found.add("object-track");
      if (layer.recording) found.add("screen-recording");
      if (hasOpticalFlow(layer)) found.add("optical-flow");

      if (hasVoiceIsolation(layer)) found.add("voice-isolation");

      if (layer.type === "audio") {
        hasAudioLayer = true;
        const audioName = String(layer.name ?? "");
        if (VOICE_NAME_PATTERN.test(audioName)) found.add("voice-isolation");
        if (MUSIC_NAME_PATTERN.test(audioName) || (Array.isArray(layer.beats) && layer.beats.length > 0) || layer.song?.grid) {
          found.add("beat-sync");
        }
      }

      for (const animation of layer.animations ?? []) {
        if (!isRecord(animation)) continue;
        const effect = animation.kind === "effect" ? animation.effect : null;
        if (!effect) continue;
        if (effect === "edge-lines") found.add("line-art-trace");
        if (COLOR_GRADE_EFFECTS.has(effect)) found.add("color-grade");
        if (PARTICLES_LIGHT_EFFECTS.has(effect)) found.add("particles-light");
      }
    }

    if (hasAudioLayer && (markers.length > 0 || boardBeatCut)) found.add("beat-sync");
  }

  return STUDIO_CAPABILITIES.filter((cap) => found.has(cap.id));
}

// --------------------------------------------------------------- live call activity

const MAX_NAME_LENGTH = 24;

function cleanText(text) {
  return String(text ?? "")
    .replace(/\p{C}/gu, " ")
    .replace(/[a-z][a-z0-9+.-]*:\/\/\S*/gi, "a link")
    .split(/\s+/)
    .map((word) => (/^(?:~|\.{0,2})\/|^[A-Za-z]:\\|\/.*\//.test(word) ? baseName(word) : word))
    .join(" ")
    .trim();
}

function baseName(value) {
  const parts = String(value ?? "").replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length ? parts[parts.length - 1] : String(value ?? "");
}

function shortName(text) {
  const cleaned = cleanText(text);
  if (!cleaned) return "";
  return cleaned.length > MAX_NAME_LENGTH ? `${cleaned.slice(0, MAX_NAME_LENGTH - 1).trimEnd()}…` : cleaned;
}

function resolveName(ref, kind, document, codes) {
  if (typeof ref !== "string" || !ref.trim()) return "";
  const idFromCode = codes?.byCode?.[ref] ?? null;
  const scenes = Array.isArray(document?.scenes) ? document.scenes : [];
  if (kind === "scene") {
    const scene = scenes.find((entry) => entry?.id === ref || (idFromCode && entry?.id === idFromCode) || entry?.name === ref);
    return shortName(scene?.name || (scene?.id && codes?.byId?.[scene.id]) || ref);
  }
  const layers = scenes.flatMap((scene) => (Array.isArray(scene?.layers) ? scene.layers : []));
  const layer = layers.find((entry) => entry?.id === ref || (idFromCode && entry?.id === idFromCode) || entry?.name === ref);
  return shortName(layer?.name || (layer?.id && codes?.byId?.[layer.id]) || ref);
}

function withTarget(prefix, target) {
  return target ? `${prefix} ${target}`.trim() : prefix.trim();
}

function activityOfOp(op, document, codes) {
  if (!isRecord(op)) return null;
  const opName = String(op.op ?? op.type ?? "");
  const layerType = op.layerType ?? (op.op ? op.type : undefined);
  const props = isRecord(op.properties) ? op.properties : {};
  const rawName = op.name ?? props.name ?? "";
  const layerRef = op.layer ?? op.layerId ?? op.media ?? "";
  const target = typeof layerRef === "string" && layerRef
    ? (/^\/api\/media\/|[/\\]/.test(layerRef) ? shortName(baseName(layerRef)) : resolveName(layerRef, "layer", document, codes))
    : shortName(rawName);

  if (opName === "add_layer" && layerType === "script") {
    const script = props.script ?? op.script;
    const inputs = props.inputs ?? op.inputs;
    const values = props.values ?? op.values;
    const labelName = shortName(rawName);
    if (isScript3d(script, inputs, values)) {
      return { id: "3d-scene", tag: "3D", headline: withTarget("Building 3D scene", labelName) };
    }
    if (isScriptRive(script, inputs, values)) {
      return { id: "rive", tag: "Rive", headline: withTarget("Adding Rive animation", labelName) };
    }
    return { id: "3d-scene", tag: "Custom", headline: withTarget("Coding custom graphic", labelName) };
  }

  if ((opName === "add_layer" || opName === "update_layer") && (hasHandDrawnFields(props) || hasHandDrawnFields(op))) {
    const labelName = opName === "update_layer" ? target : shortName(rawName);
    return { id: "hand-drawn", tag: "Hand-drawn", headline: withTarget("Drawing hand-made art", labelName) };
  }

  if ((opName === "add_layer" || opName === "update_layer") && (hasOpticalFlow(props) || hasOpticalFlow(op))) {
    const labelName = opName === "update_layer" ? target : shortName(rawName);
    return { id: "optical-flow", tag: "Slow-mo", headline: withTarget("Applying optical-flow slow-mo to", labelName) };
  }

  if ((opName === "add_layer" || opName === "update_layer") && (hasVoiceIsolation(props) || hasVoiceIsolation(op))) {
    const labelName = opName === "update_layer" ? target : shortName(rawName);
    return { id: "voice-isolation", tag: "Audio", headline: withTarget("Cleaning voice in", labelName) };
  }

  if (opName === "trace_image") {
    return { id: "line-art-trace", tag: "Line art", headline: target ? `Tracing line art from ${target}` : "Tracing line art" };
  }

  if (opName === "cut_out") {
    return { id: "cut-out", tag: "Cut-out", headline: target ? `Cutting out subject from ${target}` : "Cutting out subject" };
  }

  if (opName === "track" || opName === "pin") {
    return { id: "object-track", tag: "Tracking", headline: target ? `Tracking object in ${target}` : "Tracking object" };
  }

  if (opName === "stabilize") {
    return { id: "object-track", tag: "Stabilize", headline: withTarget("Stabilizing footage", target) };
  }

  if (opName === "isolate_voice") {
    return { id: "voice-isolation", tag: "Audio", headline: target ? `Isolating voice in ${target}` : "Isolating voice" };
  }

  if (opName === "fit_music" || opName === "detect_beats") {
    return { id: "beat-sync", tag: "Beat sync", headline: "Syncing cuts to music" };
  }

  if (opName === "move" && op.name === "screen-recording") {
    return { id: "screen-recording", tag: "Recording", headline: "Polishing screen recording" };
  }

  if (opName === "add_animation" && typeof op.effect === "string") {
    if (op.effect === "edge-lines") {
      return { id: "line-art-trace", tag: "Line art", headline: target ? `Tracing line art on ${target}` : "Tracing line art" };
    }
    if (COLOR_GRADE_EFFECTS.has(op.effect)) {
      return { id: "color-grade", tag: "Color", headline: target ? `Grading color on ${target}` : "Grading color" };
    }
    if (PARTICLES_LIGHT_EFFECTS.has(op.effect)) {
      return { id: "particles-light", tag: "Particles", headline: target ? `Adding light & particles to ${target}` : "Adding light & particles" };
    }
  }

  if (opName === "update_scene" && hasActiveFinish(props.finish ?? op.finish)) {
    return { id: "color-grade", tag: "Color", headline: "Applying film finish" };
  }

  return null;
}

/**
 * Maps an agent tool call to a vivid plain-English studio activity `{ id, tag, headline }`,
 * or null when the call is an ordinary edit/read.
 */
export function studioActivityOfCall(verb, input = {}, { document = null, codes = null } = {}) {
  const asked = isRecord(input) ? input : {};

  if (verb === "edit") {
    const ops = Array.isArray(asked.ops) ? asked.ops : [];
    for (const op of ops) {
      const activity = activityOfOp(op, document, codes);
      if (activity) return activity;
    }
    return null;
  }

  if (verb === "project") {
    const action = asked.action ?? "list";
    if (action === "record") {
      return { id: "screen-recording", tag: "Recording", headline: "Recording your screen" };
    }
    if (action === "import") {
      const file = shortName(baseName(asked.file ?? asked.name ?? ""));
      if (GLB_PATTERN.test(file)) {
        return { id: "3d-scene", tag: "3D", headline: withTarget("Importing 3D model", file) };
      }
      if (RIV_PATTERN.test(file)) {
        return { id: "rive", tag: "Rive", headline: withTarget("Importing Rive animation", file) };
      }
    }
    return null;
  }

  if (verb === "check") {
    return { id: "check", tag: "Checking", headline: "Checking video quality" };
  }

  if (verb === "render" && (asked.action ?? "start") === "start") {
    const quality = asked.quality === "final" ? "final" : "draft";
    return { id: "render", tag: "Rendering", headline: `Rendering ${quality} video` };
  }

  return null;
}

export function studioCapabilityById(id) {
  return CAPABILITY_BY_ID.get(id) ?? null;
}
