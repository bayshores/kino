// Frontend studio state helpers: detects real studio capabilities used in a project document,
// maps active agent calls/chat state to plain-English live stage pills, and defines the 1-click
// Studio Picker entries for the Chat composer. Self-contained so the dashboard builds cleanly;
// mirrors engine/studioCapabilities.js for seamless integration.

/** Canonical studio superpowers matching engine/studioCapabilities.js. */
export const STUDIO_CAPABILITIES = [
  { id: "3d-scene", label: "3D scene", shortLabel: "3D", summary: "Three.js 3D scenes and models" },
  { id: "rive", label: "Rive animation", shortLabel: "Rive", summary: "Rigged vector animations" },
  { id: "hand-drawn", label: "Hand-drawn", shortLabel: "Hand-drawn", summary: "Pen strokes, boil, hatching, and poses" },
  { id: "line-art-trace", label: "Line-art trace", shortLabel: "Line art", summary: "Traced contours and edge lines" },
  { id: "cut-out", label: "Subject cut-out", shortLabel: "Cut-out", summary: "Subject isolation and bright outlines" },
  { id: "object-track", label: "Object tracking", shortLabel: "Tracking", summary: "Motion tracking and pinned callouts" },
  { id: "screen-recording", label: "Screen recording", shortLabel: "Recording", summary: "Mac screen capture with click zoom" },
  { id: "optical-flow", label: "Optical-flow slow-mo", shortLabel: "Slow-mo", summary: "Smooth frame blending and motion blur" },
  { id: "voice-isolation", label: "Voice isolation", shortLabel: "Audio", summary: "Dialogue isolation and clean voice" },
  { id: "beat-sync", label: "Beat sync", shortLabel: "Beat sync", summary: "Cuts and motion locked to music beats" },
  { id: "color-grade", label: "Color grade", shortLabel: "Color", summary: "Film looks and tonal color grading" },
  { id: "particles-light", label: "Particles & light", shortLabel: "FX", summary: "Particles, light rays, and film burn" },
];

const CAPABILITY_BY_ID = new Map(STUDIO_CAPABILITIES.map((cap) => [cap.id, cap]));

/** Studio tools offered in the Chat composer's 1-click "+" Studio Picker popover. */
export const STUDIO_PICKER_TOOLS = [
  { id: "3d-scene", label: "3D scene", hint: "Three.js scenes and 3D models", prompt: "Add a 3D scene for " },
  { id: "rive", label: "Rive animation", hint: "Rigged vector motion and icons", prompt: "Add a Rive animation for " },
  { id: "hand-drawn", label: "Hand-drawn", hint: "Pen strokes, hatching, and poses", prompt: "Draw a hand-drawn illustration of " },
  { id: "line-art-trace", label: "Line-art trace", hint: "Trace clean line art from footage", prompt: "Trace line art from " },
  { id: "cut-out", label: "Subject cut-out", hint: "Isolate a subject with an outline", prompt: "Cut out the subject in " },
  { id: "object-track", label: "Object tracking", hint: "Pin labels to moving objects", prompt: "Track and pin a callout to " },
  { id: "screen-recording", label: "Screen recording", hint: "Capture screen with click zoom", prompt: "Record my screen showing " },
  { id: "voice-and-beats", label: "Voice & beat sync", hint: "Clean dialogue and cut to the beat", prompt: "Sync cuts to the music beat and clean the voice in " },
];

function collectEffects(item) {
  const list = [];
  if (Array.isArray(item?.effects)) list.push(...item.effects);
  if (Array.isArray(item?.filters)) list.push(...item.filters);
  return list;
}

function effectName(effect) {
  return String(effect?.type ?? effect?.name ?? effect?.kind ?? "").toLowerCase();
}

function scriptSource(layer) {
  return `${layer?.code ?? ""}\n${layer?.source ?? ""}\n${layer?.script ?? ""}\n${layer?.src ?? ""}`;
}

/**
 * Inspects actual scenes, layers, effects, tracks, audio, and finish in `document` and returns
 * only the studio capabilities genuinely used in the video (empty array when none are used).
 */
export function projectStudioCapabilities(document) {
  if (!document || !Array.isArray(document.scenes) || !document.scenes.length) return [];
  const found = new Set();

  if (Array.isArray(document.audio?.beats) && document.audio.beats.length > 0) found.add("beat-sync");

  for (const scene of document.scenes) {
    if (!scene || typeof scene !== "object") continue;
    if (Array.isArray(scene.tracks) && scene.tracks.length > 0) found.add("object-track");
    if (Array.isArray(scene.beats) && scene.beats.length > 0) found.add("beat-sync");
    if (scene.finish && typeof scene.finish === "object" && Object.keys(scene.finish).length > 0) found.add("color-grade");

    for (const fx of collectEffects(scene)) {
      const name = effectName(fx);
      if (name === "color-look" || name === "color-ranges" || name === "lut") found.add("color-grade");
      if (name === "edge-lines" || name === "line-art") found.add("line-art-trace");
      if (name === "particles" || name === "light-rays" || name === "film-burn" || name === "lens-flare") found.add("particles-light");
    }

    for (const layer of scene.layers ?? []) {
      if (!layer || typeof layer !== "object") continue;
      const type = String(layer.type ?? "").toLowerCase();
      const src = String(layer.src ?? layer.value ?? layer.file ?? "").toLowerCase();
      const code = type === "script" ? scriptSource(layer) : "";

      if (
        (type === "script" && (/\bthree\b|GLTFLoader|THREE\.|\.glb\b|\.gltf\b/i.test(code))) ||
        /\.(glb|gltf)(\?|$)/i.test(src) ||
        type === "3d"
      ) {
        found.add("3d-scene");
      }

      if (
        (type === "script" && /\brive\b|\.riv\b/i.test(code)) ||
        /\.riv(\?|$)/i.test(src) ||
        type === "rive"
      ) {
        found.add("rive");
      }

      if (
        Number(layer.penSize) > 0 ||
        Boolean(layer.penBoil) ||
        Boolean(layer.doodle) ||
        (Array.isArray(layer.poses) && layer.poses.length > 0) ||
        ["hatch", "crosshatch", "scribble"].includes(String(layer.fillStyle ?? "").toLowerCase())
      ) {
        found.add("hand-drawn");
      }

      if (Boolean(layer.traced) || Boolean(layer.sourceTrace) || type === "trace") {
        found.add("line-art-trace");
      }

      if (Boolean(layer.cutout) || Boolean(layer.subjectCutout) || Boolean(layer.matte) || type === "cutout") {
        found.add("cut-out");
      }

      if (Boolean(layer.pin) || Boolean(layer.trackId) || Boolean(layer.tracked)) {
        found.add("object-track");
      }

      if (Boolean(layer.recording) || type === "recording" || Boolean(layer.cursorTrack) || (Array.isArray(layer.clicks) && layer.clicks.length > 0)) {
        found.add("screen-recording");
      }

      if (Boolean(layer.mediaMotionBlur) || Boolean(layer.mediaFrameBlend) || Boolean(layer.opticalFlow)) {
        found.add("optical-flow");
      }

      if (Boolean(layer.voiceIsolated) || Boolean(layer.isolateVoice) || Boolean(layer.denoiseVoice)) {
        found.add("voice-isolation");
      }

      if (
        (Array.isArray(layer.beats) && layer.beats.length > 0) ||
        Boolean(layer.beatSync) ||
        (Array.isArray(layer.animations) && layer.animations.some((anim) => Boolean(anim?.onBeat || anim?.beatLock)))
      ) {
        found.add("beat-sync");
      }

      if (type === "particles") found.add("particles-light");

      for (const fx of collectEffects(layer)) {
        const name = effectName(fx);
        if (name === "edge-lines" || name === "line-art") found.add("line-art-trace");
        if (name === "cutout" || name === "subject-outline" || name === "outline-glow") found.add("cut-out");
        if (name === "color-look" || name === "color-ranges" || name === "lut") found.add("color-grade");
        if (name === "particles" || name === "light-rays" || name === "film-burn" || name === "lens-flare") found.add("particles-light");
      }
    }
  }

  return STUDIO_CAPABILITIES.filter((cap) => found.has(cap.id));
}

function cleanHeadline(raw, fallback) {
  const text = String(raw ?? "").replace(/\s+/g, " ").trim().replace(/[.]+$/, "");
  if (!text) return fallback;
  const capped = text.charAt(0).toUpperCase() + text.slice(1);
  return capped.length > 56 ? `${capped.slice(0, 55).trimEnd()}…` : capped;
}

/**
 * Classifies a verb + label/why/op string into a plain-English studio activity badge
 * `{ id, tag, headline }`. Reflects only real tool/call information.
 */
export function classifyStudioCall({ verb = "", label = "", why = "", studio = null } = {}) {
  if (studio && typeof studio === "object" && studio.tag) {
    return {
      id: studio.id ?? verb ?? "working",
      tag: String(studio.tag),
      headline: cleanHeadline(studio.headline || label || why, "Working in kino"),
    };
  }
  const v = String(verb ?? "").toLowerCase();
  const combined = `${label ?? ""} ${why ?? ""}`.trim();
  const lower = combined.toLowerCase();

  if (/\b(3d|three\.?js|glb|gltf|turntable|mesh|orbit\s+camera)\b/i.test(lower)) {
    return { id: "3d-scene", tag: "3D", headline: cleanHeadline(label || why, "Building 3D scene") };
  }
  if (/\b(rive|\.riv|state\s+machine|rigged)\b/i.test(lower)) {
    return { id: "rive", tag: "Rive", headline: cleanHeadline(label || why, "Updating Rive animation") };
  }
  if (/\b(trace|line[\s-]art|edge[\s-]lines|contour)\b/i.test(lower)) {
    return { id: "line-art-trace", tag: "Line art", headline: cleanHeadline(label || why, "Tracing line art") };
  }
  if (/\b(cut[\s-]?out|isolate\s+subject|subject\s+matte|remove\s+background)\b/i.test(lower)) {
    return { id: "cut-out", tag: "Cut-out", headline: cleanHeadline(label || why, "Isolating subject") };
  }
  if (/\b(hand[\s-]drawn|crosshatch|hatch|pen\s*boil|doodle|poses|wiggle\s+pose|sketch\s+stroke)\b/i.test(lower)) {
    return { id: "hand-drawn", tag: "Hand-drawn", headline: cleanHeadline(label || why, "Drawing strokes") };
  }
  if (/\b(track|tracking|stabiliz\w*|pin\s+to)\b/i.test(lower)) {
    const tag = /stabiliz/i.test(lower) ? "Stabilize" : "Tracking";
    return { id: "object-track", tag, headline: cleanHeadline(label || why, tag === "Stabilize" ? "Stabilizing footage" : "Tracking object") };
  }
  if (/\b(record|screen\s+capture)\b/i.test(lower) || v === "record") {
    return { id: "screen-recording", tag: "Recording", headline: cleanHeadline(label || why, "Capturing screen") };
  }
  if (/\b(optical[\s-]flow|slow[\s-]mo|motion\s+blur|frame\s+blend)\b/i.test(lower)) {
    return { id: "optical-flow", tag: "Slow-mo", headline: cleanHeadline(label || why, "Blending slow-motion frames") };
  }
  if (/\b(isolate[\s_]voice|voice\s+isolation|clean\s+voice|dialogue)\b/i.test(lower)) {
    return { id: "voice-isolation", tag: "Audio", headline: cleanHeadline(label || why, "Isolating voice") };
  }
  if (/\b(fit[\s_]music|beat[\s-]sync|music\s+beat|sync\s+cuts)\b/i.test(lower)) {
    return { id: "beat-sync", tag: "Beat sync", headline: cleanHeadline(label || why, "Syncing cuts to music") };
  }
  if (/\b(color[\s-]look|color[\s-]grade|lut|film\s+look)\b/i.test(lower)) {
    return { id: "color-grade", tag: "Color", headline: cleanHeadline(label || why, "Grading color") };
  }
  if (/\b(particle|light[\s-]ray|film[\s-]burn)\b/i.test(lower)) {
    return { id: "particles-light", tag: "FX", headline: cleanHeadline(label || why, "Adding light and particles") };
  }

  if (v === "check") return { id: "check", tag: "Checking", headline: cleanHeadline(label || why, "Checking quality") };
  if (v === "render") return { id: "render", tag: "Rendering", headline: cleanHeadline(label || why, "Rendering video") };
  if (v === "look") return { id: "look", tag: "Looking", headline: cleanHeadline(label || why, "Inspecting frame") };
  if (v === "edit") return { id: "edit", tag: "Editing", headline: cleanHeadline(label || why, "Updating scene") };
  if (v === "library") return { id: "library", tag: "Library", headline: cleanHeadline(label || why, "Checking studio library") };
  if (v === "inspect") return { id: "inspect", tag: "Inspecting", headline: cleanHeadline(label || why, "Inspecting project") };
  if (v === "project") return { id: "project", tag: "Project", headline: cleanHeadline(label || why, "Updating project") };
  if (v === "notes") return { id: "notes", tag: "Notes", headline: cleanHeadline(label || why, "Updating plan") };
  if (v === "history") return { id: "history", tag: "History", headline: cleanHeadline(label || why, "Restoring revision") };

  return { id: v || "working", tag: "Working", headline: cleanHeadline(label || why, "Working in kino") };
}

/**
 * Computes the live studio activity pill for the Stage overlay from real live state:
 * `presence` (the newest active presence entry), `chat` (`data.chat`), and `recording` (`data.recording`).
 * Returns `{ id, tag, headline, active: true }` when genuinely active, else `null`.
 */
export function studioActivityOfLive({ presence = null, chat = null, recording = null } = {}) {
  if (recording) {
    return { id: "screen-recording", tag: "Recording", headline: "Capturing screen", active: true };
  }
  if (presence?.phase === "start") {
    const info = classifyStudioCall({
      verb: presence.verb,
      label: presence.label,
      why: presence.why,
      studio: presence.studio,
    });
    return { ...info, active: true };
  }
  if (chat?.state === "running" || chat?.state === "starting") {
    if (chat.tool) {
      const info = classifyStudioCall({ verb: chat.tool, label: chat.tool });
      return { ...info, active: true };
    }
    if (chat.words && String(chat.words).trim()) {
      return { id: "thinking", tag: "Thinking", headline: "Writing reply", active: true };
    }
    if (chat.state === "starting") {
      return { id: "starting", tag: "Starting", headline: `Starting ${chat.label || "Agent"}`, active: true };
    }
    return { id: "thinking", tag: "Thinking", headline: "Working on request", active: true };
  }
  return null;
}

/** Looks up a capability record by id (used by "Using:" strips). */
export function capabilityById(id) {
  return CAPABILITY_BY_ID.get(id) ?? null;
}
