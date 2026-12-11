import { normalizeQualityLayerFields } from "./qualityFields.js";
import { normalizeBlockLayerFields } from "./blockFields.js";
import { normalizeAskShows, normalizeSubjectBoxes } from "./sourceView.js";
import { normalizePin } from "./pin.js";
import { normalizeRecording } from "./recording.js";
import { normalizeFill } from "./paintValidation.js";
import { normalizeTextStyleRanges } from "./textStyleRanges.js";
import { MAX_MEDIA_SECONDS, MAX_TIME } from "./schema.js";
import { normalizeTextLoop } from "./textLoop.js";
import { normalizeLetterJitter } from "./letterJitter.js";
import { parsePath, interpolatePath } from "./vectorPath.js";
import { normalizeShadowList } from "./stackedShadows.js";
import { STACKED_STROKE_TYPES, normalizeStrokeList } from "./stackedStrokes.js";
import { normalizeMaterial } from "./typeMaterial.js";
import { LETTER_SPACING_LIMIT } from "./letterSpacing.js";
import { normalizeAxes } from "./fontAxes.js";
import { LINE_HEIGHT_MAX, LINE_HEIGHT_MIN } from "./lineHeight.js";
import { legacyBoxStyles } from "./boxStyles.js";
import { BACKDROP_STYLE_KEYS, normalizeBackdropStyle } from "./backdropStyles.js";
import { flattenAnimations } from "./animationTree.js";
import { LOWPASS_MIN, LOWPASS_OPEN } from "./lowpass.js";
import { HIGHPASS_MAX, HIGHPASS_MIN } from "./highpass.js";
import { MORPH_MAX, MORPH_MIN } from "./morphCut.js";
import { TRIM_KEYS, TRIM_LAYER_TYPES } from "./strokeTrim.js";
import { REPEAT_KEYS, REPEAT_LAYER_TYPES, repeatRange } from "./repeater.js";
import { MODIFIER_CHOICES, MODIFIER_CHOICE_KEYS, MODIFIER_KEYS, MODIFIER_LAYER_TYPES, modifierRange } from "./shapeModifiers.js";
import { MASK_MODES } from "./maskVisibility.js";
import { LOG_PROFILES } from "./footageLog.js";
import {
  MAX_MEDIA_FRAME_RATE, MAX_MEDIA_SPEED, MAX_SHUTTER_ANGLE, MAX_VOLUME, MEDIA_INTERPOLATIONS, MEDIA_PITCHES, MEDIA_TIMING_TYPES, MIN_MEDIA_FRAME_RATE, MIN_MEDIA_SPEED,
} from "./mediaTime.js";
import { normalizeScriptInputs, normalizeScriptValues, scriptProblem } from "./scriptLayer.js";
import {
  MAX_ANIMATIONS_PER_LAYER, MAX_ANIMATIONS_TOTAL, MAX_COORDINATE, MAX_DIMENSION, MAX_LAYERS_TOTAL, MAX_STRING_LENGTH,
  fail, requireArray, requireBoolean, requireFontSource, requireId, requireInteger, requireNumber, requireOneOf, requireRecord, requireString, uid,
} from "./validate.js";
import { normalizeAnimation, normalizeShadow, normalizeTrimValue, requirePerspective, requireTilt } from "./modelAnimations.js";

export const LAYER_TYPES = new Set([
  "rectangle",
  "ellipse",
  "star",
  "text",
  "image",
  "video",
  "path",
  "group",
  "audio",
  "component",
  // A picture drawn by the agent's own module (scriptLayer.js).
  "script",
]);
const STROKE_ALIGNMENTS = ["center", "inside", "outside"];
const PATH_FILL_RULES = ["nonzero", "evenodd"];
const MEDIA_FREEZE = ["none", "first", "last", "both"];
const TIMING_TYPE_NAMES = { video: "video", audio: "audio", image: "GIF image" };

export function layerDefaults(type, id = uid()) {
  return {
    id,
    name: type[0].toUpperCase() + type.slice(1),
    type,
    parentId: null,
    x: 100,
    y: 100,
    width: 320,
    height: 180,
    rotation: 0,
    scaleX: 1,
    scaleY: 1,
    skewX: 0,
    opacity: 1,
    fill: type === "text" ? "#171717" : "#6c7cff",
    // Fill on/off. Off keeps the paint in `fill` for turning it back on (paints.js isFillEnabled).
    fillEnabled: type !== "group",
    stroke: "#000000",
    strokeWidth: 0,
    strokeAlign: "center",
    radius: 0,
    cornerRadii: null,
    donut: 0,
    sweep: 1,
    startAngle: 0,
    spikes: 5,
    starThickness: 0.382,
    visible: true,
    locked: false,
    // The aspect-ratio lock: editing width or height keeps the layer's proportions. Only the
    // editor uses it; drawing and exports ignore it.
    lockAspect: false,
    blur: 0,
    blendMode: "normal",
    isMask: false,
    isMaskGroup: false,
    clipContent: false,
    playbackWindows: [],
    shadow: null,
    text: type === "text" ? "Text" : "",
    fontFamily: "Inter",
    fontSource: "",
    fontSize: 48,
    fontWeight: 400,
    fontStyle: "normal",
    lineHeight: 1.2,
    letterSpacing: 0,
    textAlign: "left",
    verticalAlign: "top",
    textResize: "fixed",
    textCase: "normal",
    kerning: true,
    ligatures: true,
    path: "",
    ...(type === "path" ? { fillRule: "nonzero" } : {}),
    src: "",
    mediaStart: 0,
    mediaDuration: 0,
    mediaOffset: 0,
    mediaFreeze: "none",
    mediaSourceDuration: 0,
    volume: 1,
    animations: [],
    ...(type === "component" ? { componentSceneId: "", componentStart: 0, componentVisibility: "both", componentBackgroundEnabled: true, clipContent: true } : {}),
    ...(type === "script" ? { script: "", inputs: [], values: {} } : {}),
  };
}

// A layer's anchor: [x, y] percent of its box, -1000 to 1000 each.
function readLayerAnchor(value, path) {
  const list = requireArray(value, path, 2);
  if (list.length !== 2) fail(path, "must be [x, y]: percent of the box (0 0 top-left, 50 50 center, 100 100 bottom-right)");
  return list.map((entry, index) => requireNumber(entry, `${path}[${index}]`, -1_000, 1_000));
}

function requireSoundLayer(layer, fieldPath) {
  if (layer.type !== "video" && layer.type !== "audio")
    fail(fieldPath, `needs a video or audio layer; a ${layer.type} layer has no sound`);
}

function normalizeOptionalCutoff(layer, key, min, max, path) {
  if (layer[key] === null) delete layer[key];
  if (layer[key] === undefined) return;
  const fieldPath = `${path}.${key}`;
  requireSoundLayer(layer, fieldPath);
  layer[key] = requireNumber(layer[key], fieldPath, 0, max);
  if (layer[key] > 0 && layer[key] < min)
    fail(fieldPath, `must be 0 (off) or from ${min} to ${max} Hz`);
}

function normalizeTextErrorField(layer, key, normalizer, path, typeMessage) {
  if (layer[key] == null || (key === "jitter" && layer[key] === false)) { delete layer[key]; return; }
  if (layer.type !== "text") fail(`${path}.${key}`, typeMessage);
  try { layer[key] = normalizer(layer[key]); }
  catch (error) {
    const [, suffix = "", why] = /^(\.\w+)? ?(.*)$/.exec(error.message);
    fail(`${path}.${key}${suffix}`, why);
  }
}

/**
 * Clip speed and time remapping (mediaTime.js): mediaSpeed, mediaReverse, mediaFrameRate,
 * mediaInterpolation and mediaPitch. All are optional; null removes one, and a layer without
 * them plays its file at speed 1, forwards, showing every frame.
 */
function normalizeMediaTiming(layer, path) {
  for (const [key, types] of Object.entries(MEDIA_TIMING_TYPES)) {
    if (layer[key] === null) delete layer[key];
    if (layer[key] === undefined) continue;
    if (!types.includes(layer.type))
      fail(`${path}.${key}`, `needs a ${types.map((type) => TIMING_TYPE_NAMES[type]).join(" or ")} layer; a ${layer.type} layer has none`);
  }
  if (layer.mediaSpeed !== undefined)
    layer.mediaSpeed = requireNumber(layer.mediaSpeed, `${path}.mediaSpeed`, MIN_MEDIA_SPEED, MAX_MEDIA_SPEED);
  if (layer.mediaFrameRate !== undefined)
    layer.mediaFrameRate = requireNumber(layer.mediaFrameRate, `${path}.mediaFrameRate`, MIN_MEDIA_FRAME_RATE, MAX_MEDIA_FRAME_RATE);
  // frameRate ("on twos"): the layer, or a group with everything in it, is drawn at this many
  // pictures a second, motion and effects alike (render.js steppedContext). null removes it.
  if (layer.frameRate === null) delete layer.frameRate;
  if (layer.frameRate !== undefined) {
    if (layer.type === "audio") fail(`${path}.frameRate`, "needs a layer that is drawn; a sound has no pictures");
    layer.frameRate = requireNumber(layer.frameRate, `${path}.frameRate`, 1, 120);
  }
  if (layer.mediaInterpolation !== undefined)
    requireOneOf(layer.mediaInterpolation, MEDIA_INTERPOLATIONS, `${path}.mediaInterpolation`, `must be ${MEDIA_INTERPOLATIONS.join(", ")}`);
  if (layer.mediaPitch !== undefined)
    requireOneOf(layer.mediaPitch, MEDIA_PITCHES, `${path}.mediaPitch`, `must be ${MEDIA_PITCHES.join(" or ")}`);
  if (layer.mediaMotionBlur !== undefined)
    layer.mediaMotionBlur = requireNumber(layer.mediaMotionBlur, `${path}.mediaMotionBlur`, 0, MAX_SHUTTER_ANGLE);
  if (layer.mediaReverse !== undefined) {
    requireBoolean(layer.mediaReverse, `${path}.mediaReverse`);
    // Backwards needs an end to start from: a Play duration, or the file's length.
    if (layer.mediaReverse && !(layer.mediaDuration > 0) && !(layer.type !== "image" && layer.mediaSourceDuration > 0))
      fail(`${path}.mediaReverse`, layer.type === "image"
        ? "needs a Play range: give the GIF a mediaDuration first"
        : "needs a known end: set mediaDuration, or mediaSourceDuration (the length importing the file answered)");
  }
}

// A script layer's module, inputs and their values (scriptLayer.js); other layers have none.
function normalizeScriptFields(layer, raw, path) {
  if (layer.type !== "script") {
    for (const key of ["script", "inputs", "values"])
      if (Object.hasOwn(raw, key)) fail(`${path}.${key}`, `only a script layer has ${key}; this is a ${layer.type} layer`);
    return;
  }
  const problem = scriptProblem(layer.script);
  if (problem) fail(`${path}.script`, problem);
  layer.inputs = normalizeScriptInputs(layer.inputs, `${path}.inputs`);
  layer.values = normalizeScriptValues(layer.inputs, layer.values, `${path}.values`);
}

function normalizeTextFields(layer, type, path) {
  layer.text = requireString(layer.text, `${path}.text`, MAX_STRING_LENGTH);
  if (layer.textStyleRanges !== undefined) {
    if (type !== "text") fail(`${path}.textStyleRanges`, "only text layers can have style ranges");
    layer.textStyleRanges = normalizeTextStyleRanges(layer.text, layer.textStyleRanges, `${path}.textStyleRanges`);
  } else delete layer.textStyleRanges;
  layer.fontFamily = requireString(layer.fontFamily, `${path}.fontFamily`, 256);
  layer.fontSource = requireFontSource(layer.fontSource, `${path}.fontSource`);
  layer.fontSize = requireNumber(layer.fontSize, `${path}.fontSize`, 0.1, 10_000);
  layer.fontWeight = requireNumber(layer.fontWeight, `${path}.fontWeight`, 1, 1_000);
  requireOneOf(layer.fontStyle, ["normal", "italic"], `${path}.fontStyle`, "must be normal or italic");
  // A multiple of the font size (lineHeight.js).
  layer.lineHeight = requireNumber(layer.lineHeight, `${path}.lineHeight`, LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
  // Percent of the font size (letterSpacing.js); version 1 saved pixels (documentMigration.js).
  layer.letterSpacing = requireNumber(layer.letterSpacing, `${path}.letterSpacing`, -LETTER_SPACING_LIMIT, LETTER_SPACING_LIMIT);
  requireOneOf(layer.textAlign, ["left", "center", "right"], `${path}.textAlign`, "must be left, center, or right");
  requireOneOf(layer.verticalAlign, ["top", "middle", "bottom"], `${path}.verticalAlign`, "must be top, middle, or bottom");
  requireOneOf(layer.textResize, ["fixed", "height", "width-height"], `${path}.textResize`, "must be fixed, height, or width-height");
  requireOneOf(layer.textCase, ["normal", "upper", "lower"], `${path}.textCase`, "must be normal, upper, or lower");
  layer.kerning = requireBoolean(layer.kerning, `${path}.kerning`);
  layer.ligatures = requireBoolean(layer.ligatures, `${path}.ligatures`);
  // Optional: digits all one width (OpenType tnum), for a number that counts (count-up).
  if (layer.tabularNumbers !== undefined) layer.tabularNumbers = requireBoolean(layer.tabularNumbers, `${path}.tabularNumbers`);
  // Optional per-unit loop between the in and out animations (textLoop.js); null clears it.
  normalizeTextErrorField(layer, "textLoop", normalizeTextLoop, path, "only text layers loop their letters, words or lines");
  // Optional fixed per-letter tilt and lift (letterJitter.js); null clears it.
  normalizeTextErrorField(layer, "jitter", normalizeLetterJitter, path, "only text layers jitter their letters");
  // Optional variable font axes {wght, wdth, slnt, opsz} (fontAxes.js); null clears them.
  if (layer.axes === null) delete layer.axes;
  else if (layer.axes !== undefined) {
    if (type !== "text") fail(`${path}.axes`, "only text layers have font axes");
    layer.axes = normalizeAxes(layer.axes, `${path}.axes`);
  }
}

function normalizeMediaAndSoundFields(layer, path) {
  layer.src = requireString(layer.src, `${path}.src`, MAX_STRING_LENGTH);
  if (/^\s*(?:javascript|vbscript):/i.test(layer.src))
    fail(`${path}.src`, "script URLs are not allowed");
  layer.mediaStart = requireNumber(layer.mediaStart, `${path}.mediaStart`, 0, MAX_TIME);
  layer.mediaDuration = requireNumber(layer.mediaDuration, `${path}.mediaDuration`, 0, MAX_TIME);
  layer.mediaOffset = requireNumber(layer.mediaOffset, `${path}.mediaOffset`, 0, MAX_MEDIA_SECONDS);
  layer.mediaSourceDuration = requireNumber(layer.mediaSourceDuration, `${path}.mediaSourceDuration`, 0, MAX_MEDIA_SECONDS);
  requireOneOf(layer.mediaFreeze, MEDIA_FREEZE, `${path}.mediaFreeze`, "must be none, first, last, or both");
  layer.volume = requireNumber(layer.volume, `${path}.volume`, 0, MAX_VOLUME);
  // Voice cleanup on export (backend/voice-chain.mjs): optional, false turns it off, null removes it.
  if (layer.voiceCleanup === null) delete layer.voiceCleanup;
  if (layer.voiceCleanup !== undefined) {
    requireSoundLayer(layer, `${path}.voiceCleanup`);
    requireBoolean(layer.voiceCleanup, `${path}.voiceCleanup`);
  }
  // The LUFS the export levels this layer's kept lines to (keep_line over music sets it).
  if (layer.voiceLevel === null) delete layer.voiceLevel;
  if (layer.voiceLevel !== undefined) {
    requireSoundLayer(layer, `${path}.voiceLevel`);
    // Over 0 (to 36, a file leveled before a volume under 1) only with a gain stage (voiceLift).
    layer.voiceLevel = requireNumber(layer.voiceLevel, `${path}.voiceLevel`, -60, 36);
    if (!Number.isFinite(layer.voiceLift) && layer.voiceLevel > 0) layer.voiceLevel = 0;
  }
  // The most (dB) the export may lift the kept lines to voiceLevel (keep_line lift:"gain").
  if (layer.voiceLift === null) delete layer.voiceLift;
  if (layer.voiceLift !== undefined) {
    requireSoundLayer(layer, `${path}.voiceLift`);
    layer.voiceLift = requireNumber(layer.voiceLift, `${path}.voiceLift`, 0, 60);
  }
  // The dB keep_line {level} added to the kept line's level (keepLine.js).
  if (layer.voiceShift === null) delete layer.voiceShift;
  if (layer.voiceShift !== undefined) {
    requireSoundLayer(layer, `${path}.voiceShift`);
    layer.voiceShift = requireNumber(layer.voiceShift, `${path}.voiceShift`, -24, 24);
  }
  normalizeOptionalCutoff(layer, "lowpass", LOWPASS_MIN, LOWPASS_OPEN, path);
  normalizeOptionalCutoff(layer, "highpass", HIGHPASS_MIN, HIGHPASS_MAX, path);
  // Morph cut into this speech piece, in seconds (morphCut.js): optional, 0 is off, null removes it.
  if (layer.morphIn === null) delete layer.morphIn;
  if (layer.morphIn !== undefined) {
    if (layer.type !== "video") fail(`${path}.morphIn`, `needs a video layer (a piece of a cut speech video); a ${layer.type} layer has no picture to morph`);
    layer.morphIn = requireNumber(layer.morphIn, `${path}.morphIn`, 0, MORPH_MAX);
    if (layer.morphIn > 0 && layer.morphIn < MORPH_MIN) fail(`${path}.morphIn`, `must be 0 (off) or from ${MORPH_MIN} to ${MORPH_MAX} seconds`);
  }
  normalizeMediaTiming(layer, path);
  // Log footage converted to Rec.709 (footageLog.js); absent or null is the picture as decoded.
  if (layer.log == null) delete layer.log;
  else if (layer.type !== "video") fail(`${path}.log`, `needs a video layer; a ${layer.type} layer has none`);
  else if (!LOG_PROFILES.includes(layer.log)) fail(`${path}.log`, `must be ${LOG_PROFILES.map((name) => `"${name}"`).join(" or ")}, or null for none`);
  // How many times larger than normal the recorded app drew its UI (screen_unreadable); 1 or null is normal.
  if (layer.uiZoom == null || layer.uiZoom === 1) delete layer.uiZoom;
  else if (layer.type !== "video") fail(`${path}.uiZoom`, `needs a video layer (a screen recording); a ${layer.type} layer has none`);
  else layer.uiZoom = requireNumber(layer.uiZoom, `${path}.uiZoom`, 1, 4);
}

export function normalizeLayer(raw, path, animationIds, counters) {
  requireRecord(raw, path);
  const type = raw.type;
  if (!LAYER_TYPES.has(type))
    fail(`${path}.type`, `unsupported layer type "${String(type)}"`);
  const layer = { ...layerDefaults(type, raw.id ?? null), ...raw, type };
  delete layer._textClips;
  if (raw.inactiveBoxStyles !== undefined) {
    const styles = requireArray(raw.inactiveBoxStyles, `${path}.inactiveBoxStyles`, 3);
    const allowed = legacyBoxStyles(type);
    if (styles.some((style) => !allowed.includes(style)) || new Set(styles).size !== styles.length)
      fail(`${path}.inactiveBoxStyles`, "must list distinct previously unused fill, stroke, or corners styles for this layer type");
    if (!styles.length) delete layer.inactiveBoxStyles;
  }
  if (raw.legacyStyleOverrides !== undefined && (type !== "component" || raw.legacyStyleOverrides !== true))
    fail(`${path}.legacyStyleOverrides`, "is only a migration marker on component instances");
  // Older documents always showed a video's first frame before Play and held its last frame after.
  // null (an update_layer clearing the field) means "none": no frame is held.
  if (raw.mediaFreeze === undefined) layer.mediaFreeze = type === "video" ? "both" : "none";
  else if (raw.mediaFreeze === null) layer.mediaFreeze = "none";
  layer.id = requireId(layer.id, `${path}.id`);
  if (counters.layerIds.has(layer.id))
    fail(`${path}.id`, `duplicate layer ID "${layer.id}"`);
  counters.layerIds.add(layer.id);
  counters.layers += 1;
  if (counters.layers > MAX_LAYERS_TOTAL)
    fail(path, `document cannot contain more than ${MAX_LAYERS_TOTAL} layers`);

  layer.name = requireString(layer.name, `${path}.name`, 256);
  if (layer.parentId !== null)
    layer.parentId = requireId(layer.parentId, `${path}.parentId`);
  layer.x = requireNumber(layer.x, `${path}.x`, -MAX_COORDINATE, MAX_COORDINATE);
  layer.y = requireNumber(layer.y, `${path}.y`, -MAX_COORDINATE, MAX_COORDINATE);
  layer.width = requireNumber(layer.width, `${path}.width`, 0.001, MAX_DIMENSION);
  layer.height = requireNumber(layer.height, `${path}.height`, 0.001, MAX_DIMENSION);
  layer.rotation = requireNumber(layer.rotation, `${path}.rotation`, -360_000, 360_000);
  layer.scaleX = requireNumber(layer.scaleX, `${path}.scaleX`, -1_000, 1_000);
  layer.scaleY = requireNumber(layer.scaleY, `${path}.scaleY`, -1_000, 1_000);
  layer.skewX = requireNumber(layer.skewX, `${path}.skewX`, -89.999, 89.999);
  // Optional skewY (absent is 0) and anchor [x%, y%]: the pivot of rotation, scale and skew.
  if (layer.skewY === null || layer.skewY === 0) delete layer.skewY;
  if (layer.skewY !== undefined) layer.skewY = requireNumber(layer.skewY, `${path}.skewY`, -89.999, 89.999);
  if (layer.anchor === null) delete layer.anchor;
  if (layer.anchor !== undefined) layer.anchor = readLayerAnchor(layer.anchor, `${path}.anchor`);
  // 2.5D tilt (tilt.js): optional; null removes it.
  for (const key of ["rotateX", "rotateY", "perspective"]) {
    if (layer[key] === null) delete layer[key];
    if (layer[key] === undefined) continue;
    if (layer.type === "audio") fail(`${path}.${key}`, "needs a layer that is drawn; audio layers have no tilt");
    layer[key] = key === "perspective" ? requirePerspective(layer[key], `${path}.${key}`) : requireTilt(layer[key], `${path}.${key}`);
  }
  layer.opacity = requireNumber(layer.opacity, `${path}.opacity`, 0, 1);
  layer.fill = normalizeFill(layer.fill, `${path}.fill`);
  layer.fillEnabled = requireBoolean(layer.fillEnabled, `${path}.fillEnabled`);
  layer.stroke = normalizeFill(layer.stroke, `${path}.stroke`);
  layer.strokeWidth = requireNumber(layer.strokeWidth, `${path}.strokeWidth`, 0, 10_000);
  requireOneOf(layer.strokeAlign, STROKE_ALIGNMENTS, `${path}.strokeAlign`, "must be center, inside, or outside");
  layer.radius = requireNumber(layer.radius, `${path}.radius`, 0, MAX_DIMENSION);
  if (layer.cornerRadii !== null) {
    const radii = requireArray(layer.cornerRadii, `${path}.cornerRadii`, 4);
    if (radii.length !== 4) fail(`${path}.cornerRadii`, "must be null or contain four corner radii");
    layer.cornerRadii = radii.map((radius, index) => requireNumber(radius, `${path}.cornerRadii[${index}]`, 0, MAX_DIMENSION));
  }
  for (const key of TRIM_KEYS) {
    if (layer[key] == null) { delete layer[key]; continue; }
    if (!TRIM_LAYER_TYPES.has(type)) fail(`${path}.${key}`, "only rectangle, ellipse, star and path layers have trim paths and dashes");
    layer[key] = normalizeTrimValue(key, layer[key], `${path}.${key}`);
  }
  for (const key of REPEAT_KEYS) {
    if (layer[key] == null) { delete layer[key]; continue; }
    if (!REPEAT_LAYER_TYPES.has(type)) fail(`${path}.${key}`, "only rectangle, ellipse, star, path, text and group layers have a repeater");
    layer[key] = requireNumber(layer[key], `${path}.${key}`, ...repeatRange(key));
  }
  for (const key of [...MODIFIER_KEYS, ...MODIFIER_CHOICE_KEYS]) {
    if (layer[key] == null) { delete layer[key]; continue; }
    if (!MODIFIER_LAYER_TYPES.has(type)) fail(`${path}.${key}`, "only rectangle, ellipse, star and path layers have shape modifiers (zig zag, offset, twist, bloat, round corners)");
    if (MODIFIER_CHOICES[key]) {
      if (!MODIFIER_CHOICES[key].includes(layer[key])) fail(`${path}.${key}`, `must be ${MODIFIER_CHOICES[key].map((choice) => `"${choice}"`).join(" or ")}`);
    } else layer[key] = requireNumber(layer[key], `${path}.${key}`, ...modifierRange(key));
  }
  layer.donut = requireNumber(layer.donut, `${path}.donut`, 0, 1);
  layer.sweep = requireNumber(layer.sweep, `${path}.sweep`, 0, 1);
  layer.startAngle = requireNumber(layer.startAngle, `${path}.startAngle`, -360_000, 360_000);
  layer.spikes = requireInteger(layer.spikes, `${path}.spikes`, 0, 1_000);
  layer.starThickness = requireNumber(layer.starThickness, `${path}.starThickness`, 0, 1);
  layer.visible = requireBoolean(layer.visible, `${path}.visible`);
  layer.locked = requireBoolean(layer.locked, `${path}.locked`);
  layer.lockAspect = requireBoolean(layer.lockAspect, `${path}.lockAspect`);
  layer.blur = requireNumber(layer.blur, `${path}.blur`, 0, 1_000);
  for (const styleKey of BACKDROP_STYLE_KEYS) {
    if (layer[styleKey] == null) { delete layer[styleKey]; continue; }
    if (type === "audio") fail(`${path}.${styleKey}`, "audio layers cannot have backdrop styles");
    layer[styleKey] = normalizeBackdropStyle(styleKey, layer[styleKey], `${path}.${styleKey}`);
  }
  if (typeof layer.blendMode !== "string" || !/^[a-z-]{1,64}$/.test(layer.blendMode))
    fail(`${path}.blendMode`, "must be a simple blend-mode name");
  layer.isMask = requireBoolean(layer.isMask, `${path}.isMask`);
  layer.isMaskGroup = requireBoolean(layer.isMaskGroup, `${path}.isMaskGroup`);
  if (layer.isMaskGroup && type !== "group") fail(`${path}.isMaskGroup`, "only a group can be a mask group");
  if (layer.maskInvert == null) delete layer.maskInvert;
  else layer.maskInvert = requireBoolean(layer.maskInvert, `${path}.maskInvert`);
  if (layer.maskMode == null) delete layer.maskMode;
  else if (!MASK_MODES.includes(layer.maskMode)) fail(`${path}.maskMode`, `must be ${MASK_MODES.map((mode) => `"${mode}"`).join(" or ")}`);
  layer.clipContent = requireBoolean(layer.clipContent, `${path}.clipContent`);
  if (layer.aboveLetterbox == null) delete layer.aboveLetterbox;
  else layer.aboveLetterbox = requireBoolean(layer.aboveLetterbox, `${path}.aboveLetterbox`);
  normalizeQualityLayerFields(layer, path);
  normalizeBlockLayerFields(layer, path);
  if (layer.pin == null) delete layer.pin;
  else layer.pin = normalizePin(layer.pin, `${path}.pin`);
  if (layer.subjectBoxes == null) delete layer.subjectBoxes;
  else layer.subjectBoxes = normalizeSubjectBoxes(layer.subjectBoxes, `${path}.subjectBoxes`, type);
  if (layer.askShows == null) delete layer.askShows;
  else layer.askShows = normalizeAskShows(layer.askShows, `${path}.askShows`, type);
  if (layer.recording == null) delete layer.recording;
  else if (type !== "video") fail(`${path}.recording`, "only a video layer keeps a screen recording");
  else layer.recording = normalizeRecording(layer.recording, `${path}.recording`);
  if (!Array.isArray(layer.playbackWindows) || layer.playbackWindows.length > 32)
    fail(`${path}.playbackWindows`, "must be an array of at most 32 playback windows");
  layer.playbackWindows = layer.playbackWindows.map((window, index) => {
    const label = `${path}.playbackWindows[${index}]`;
    requireRecord(window, label);
    const start = requireNumber(window.start, `${label}.start`, 0, MAX_TIME * 32);
    const end = requireNumber(window.end, `${label}.end`, start, MAX_TIME * 32);
    requireOneOf(window.visibility, ["during", "before", "after", "both"], `${label}.visibility`, "must be a component visibility mode");
    return { start, end, visibility: window.visibility, hold: requireBoolean(window.hold, `${label}.hold`) };
  });
  if (type === "component") {
    layer.componentSceneId = requireId(layer.componentSceneId, `${path}.componentSceneId`);
    layer.componentStart = requireNumber(layer.componentStart, `${path}.componentStart`, 0, MAX_TIME);
    layer.componentBackgroundEnabled = requireBoolean(layer.componentBackgroundEnabled, `${path}.componentBackgroundEnabled`);
    requireOneOf(layer.componentVisibility, ["during", "before", "after", "both"], `${path}.componentVisibility`, "must be a component visibility mode");
  } else if (Object.hasOwn(layer, "componentBackgroundEnabled")) {
    fail(`${path}.componentBackgroundEnabled`, "only a component instance can switch its source background off");
  }
  if (Object.hasOwn(layer, "componentOverrides")) {
    if (layer.componentOverrides === undefined) delete layer.componentOverrides;
    else if (type !== "component")
      fail(`${path}.componentOverrides`, "only a component instance can override layers of its main component");
  }
  if (layer.shadow !== null) layer.shadow = normalizeShadow(layer.shadow, `${path}.shadow`);
  if (layer.shadows == null) delete layer.shadows;
  else if (type === "audio") fail(`${path}.shadows`, "audio layers are not drawn, so they have no shadows");
  else {
    layer.shadows = normalizeShadowList(layer.shadows, `${path}.shadows`);
    if (!layer.shadows) delete layer.shadows;
  }
  if (layer.strokes == null) delete layer.strokes;
  else if (!STACKED_STROKE_TYPES.has(type)) fail(`${path}.strokes`, "only text, rectangle, ellipse, star and path layers take a strokes list");
  else {
    layer.strokes = normalizeStrokeList(layer.strokes, `${path}.strokes`);
    if (!layer.strokes) delete layer.strokes;
  }
  if (layer.material == null) delete layer.material;
  else if (type !== "text") fail(`${path}.material`, "only text layers take a material (wear, texture, print)");
  else {
    layer.material = normalizeMaterial(layer.material, `${path}.material`);
    if (!layer.material) delete layer.material;
  }
  normalizeTextFields(layer, type, path);
  layer.path = requireString(layer.path, `${path}.path`, MAX_STRING_LENGTH);
  if (layer.convertedFrom !== undefined) {
    if (type !== "path" || !["rectangle", "ellipse", "star"].includes(layer.convertedFrom))
      fail(`${path}.convertedFrom`, "must identify a rectangle, ellipse, or star converted to a path");
  }
  if (type === "path") {
    try { parsePath(layer.path); } catch (error) { fail(`${path}.path`, error.message); }
    requireOneOf(layer.fillRule, PATH_FILL_RULES, `${path}.fillRule`, "must be nonzero or evenodd");
  } else if (Object.hasOwn(raw, "fillRule")) {
    fail(`${path}.fillRule`, "only a path layer can have a fill rule");
  }
  normalizeMediaAndSoundFields(layer, path);
  normalizeScriptFields(layer, raw, path);
  const animations = requireArray(layer.animations, `${path}.animations`, MAX_ANIMATIONS_PER_LAYER);
  counters.animations += animations.length;
  if (counters.animations > MAX_ANIMATIONS_TOTAL)
    fail(path, `document cannot contain more than ${MAX_ANIMATIONS_TOTAL} animations`);
  const beforeAnimationIds = animationIds.size;
  layer.animations = animations.map((animation, index) =>
    normalizeAnimation(animation, `${path}.animations[${index}]`, animationIds, layer),
  );
  if (animationIds.size - beforeAnimationIds > MAX_ANIMATIONS_PER_LAYER)
    fail(`${path}.animations`, `cannot contain more than ${MAX_ANIMATIONS_PER_LAYER} operations including group members`);
  // An explicit Morph may start with a different topology from the design path. Automatic
  // starts instead inherit the preceding enabled path, so validate that topology too.
  if (layer.type === "path") {
    let currentPath = layer.path;
    const ordered = flattenAnimations(layer.animations).map((animation, index) => ({ animation, index }))
      .sort((a, b) => a.animation.start - b.animation.start || a.index - b.index);
    for (const { animation } of ordered) {
      if (!Object.hasOwn(animation.to ?? {}, "path")) continue;
      if (animation.fromCurrent === true) {
        try { interpolatePath(currentPath, animation.to.path, 0.5); }
        catch (error) { fail(`${path}.animations.${animation.id}.fromCurrent`, `current path cannot morph to this endpoint: ${error.message}`); }
      }
      if (animation.enabled !== false) currentPath = animation.to.path;
    }
  }
  return layer;
}
