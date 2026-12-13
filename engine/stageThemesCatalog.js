// Pure JavaScript catalog, validation, rotation, and easter-egg rules for kino Stage Themes.
// Shared by engine, backend pack installer, frontend dashboard, and the future Rust + GPUI port.
// Plain JavaScript only: zero Node or DOM APIs.

export const STAGE_THEME_SCHEMA_VERSION = 1;

export const STAGE_MODES = Object.freeze(["rotate", "pinned", "plain"]);
export const STAGE_MOTIONS = Object.freeze(["ambient", "still"]);
export const STAGE_ALIGNMENTS = Object.freeze(["center", "left"]);
export const STAGE_THEME_MODES = Object.freeze(["dark", "light", "adaptive"]);

export const STAGE_PACK_LIMITS = Object.freeze({
  maxFiles: 30,
  maxBytes: 25 * 1024 * 1024,
  maxCatalogBytes: 256 * 1024,
  minScrim: 0,
  maxScrim: 0.7,
  minScrimPercent: 0,
  maxScrimPercent: 70,
  allowedAssetFiles: Object.freeze([
    "manifest.json",
    "loop.mp4",
    "poster.webp",
    "hero.svg",
    "backdrop.css",
  ]),
});

// All 5 D03-family Tahoe glass dock layouts, in default picker order.
export const DOCK_LAYOUTS = Object.freeze([
  Object.freeze({
    id: "tahoe-glass",
    label: "Tahoe Glass",
    shortLabel: "Glass",
    description: "Single frosted glass dock with mode pills floating cleanly above.",
    defaultOrder: 0,
    defaultCta: "Make it",
  }),
  Object.freeze({
    id: "split-islands",
    label: "Split Islands",
    shortLabel: "Islands",
    description: "Prompt and launch controls split into two balanced glass islands.",
    defaultOrder: 1,
    defaultCta: "Roll",
  }),
  Object.freeze({
    id: "two-tier-console",
    label: "Two-Tier Console",
    shortLabel: "Console",
    description: "Prompt bar stacked over a calm lower glass shelf for format and agent controls.",
    defaultOrder: 2,
    defaultCta: "Start",
  }),
  Object.freeze({
    id: "sculpted-cradle",
    label: "Sculpted Cradle",
    shortLabel: "Cradle",
    description: "Taller two-row frosted glass cradle with room for multi-line direction.",
    defaultOrder: 3,
    defaultCta: "Go",
  }),
  Object.freeze({
    id: "whisper-rail",
    label: "Whisper + Mode Rail",
    shortLabel: "Rail",
    description: "Slim bottom dock with a quiet vertical mode rail parked on the right edge.",
    defaultOrder: 4,
    defaultCta: "Roll",
  }),
]);

export const DOCK_LAYOUT_IDS = Object.freeze(DOCK_LAYOUTS.map((layout) => layout.id));

// Metadata for all 10 core editions + 2 unlockable secret easter-egg editions.
export const BUILTIN_STAGE_THEMES = Object.freeze([
  Object.freeze({
    version: 1,
    id: "rain-glass",
    name: "Rain Glass",
    tagline: "what's the edit?",
    placeholder: "describe a cut, drop a clip, or start rough",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#8ab4f8",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["glass", "rain", "studio", "calm"]),
  }),
  Object.freeze({
    version: 1,
    id: "long-shutter",
    name: "Long Shutter",
    tagline: "make it move.",
    placeholder: "drop footage or describe the rhythm",
    cta: "Roll",
    mode: "dark",
    dock: "split-islands",
    alignment: "center",
    accent: "#a3b8cc",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["motion", "brutalist", "kinetic", "concrete"]),
  }),
  Object.freeze({
    version: 1,
    id: "seascape",
    name: "Seascape",
    tagline: "what's in your head?",
    placeholder: "rough idea, beat, or a half-formed scene",
    cta: "Start",
    mode: "dark",
    dock: "two-tier-console",
    alignment: "center",
    accent: "#7ba4c7",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["ocean", "night", "calm", "horizon"]),
  }),
  Object.freeze({
    version: 1,
    id: "concrete",
    name: "Concrete",
    tagline: "start from scratch.",
    placeholder: "blank timeline, describe the first shot",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#b0b7bf",
    scrim: 0.24,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["architecture", "gallery", "minimal", "daylight"]),
  }),
  Object.freeze({
    version: 1,
    id: "still-water",
    name: "Still Water",
    tagline: "put it on screen.",
    placeholder: "give me the vibe, pacing, or a clip",
    cta: "Roll",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#89b0c9",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["water", "basalt", "calm", "overhead"]),
  }),
  Object.freeze({
    version: 1,
    id: "studio-glass",
    name: "Studio Glass",
    tagline: "say the vision.",
    placeholder: "what are we cutting tonight?",
    cta: "Start",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#89b4d4",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["glass", "softbox", "studio", "frosted"]),
  }),
  Object.freeze({
    version: 1,
    id: "mist-pine",
    name: "Mist Pine",
    tagline: "cut starts here.",
    placeholder: "outline the arc or drop in a song",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "left",
    accent: "#78a898",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["forest", "mist", "editorial", "left-aligned"]),
  }),
  Object.freeze({
    version: 1,
    id: "silk-shadow",
    name: "Silk Shadow",
    tagline: "roll something good.",
    placeholder: "pitch a scene, mood, or timing cue",
    cta: "Go",
    mode: "dark",
    dock: "sculpted-cradle",
    alignment: "center",
    accent: "#aeb8c4",
    scrim: 0.24,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["fabric", "darkroom", "spotlight", "tactile"]),
  }),
  Object.freeze({
    version: 1,
    id: "monolith",
    name: "Monolith",
    tagline: "frame one.",
    placeholder: "start with one strong opening shot",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#9aa8b8",
    scrim: 0.24,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["architecture", "titanium", "minimal", "geometric"]),
  }),
  Object.freeze({
    version: 1,
    id: "horizon",
    name: "Horizon",
    tagline: "show me the scene.",
    placeholder: "wide opening, pacing note, or raw clip",
    cta: "Roll",
    mode: "dark",
    dock: "whisper-rail",
    alignment: "center",
    accent: "#8fa5c4",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    builtin: true,
    easterEgg: false,
    tags: Object.freeze(["desert", "65mm", "twilight", "wide"]),
  }),
  Object.freeze({
    version: 1,
    id: "angel-hour",
    name: "Angel Hour",
    tagline: "get in the timeline.",
    placeholder: "sync ratio 100%, drop the opening cut",
    cta: "Start",
    mode: "dark",
    dock: "two-tier-console",
    alignment: "center",
    accent: "#7b9bb8",
    scrim: 0.26,
    video: null,
    poster: "poster.webp",
    hero: "hero.svg",
    stylesheet: "backdrop.css",
    author: "kino",
    builtin: true,
    easterEgg: true,
    tags: Object.freeze(["secret", "brutalist", "twilight", "angular"]),
    backdrop: Object.freeze({
      base: "#090c11",
      mid: "#131c28",
      glow: "#22344a",
      angle: 148,
    }),
  }),
  Object.freeze({
    version: 1,
    id: "late-night-cut",
    name: "Late Night Cut",
    tagline: "locked in.",
    placeholder: "3am timeline, no filler, just the cut",
    cta: "Roll",
    mode: "dark",
    dock: "whisper-rail",
    alignment: "center",
    accent: "#7fa69d",
    scrim: 0.28,
    video: null,
    poster: "poster.webp",
    hero: "hero.svg",
    stylesheet: "backdrop.css",
    author: "kino",
    builtin: true,
    easterEgg: true,
    tags: Object.freeze(["secret", "3am", "editorial", "studio"]),
    backdrop: Object.freeze({
      base: "#080a0d",
      mid: "#11171b",
      glow: "#1f2e2c",
      angle: 162,
    }),
  }),
]);

export const CORE_STAGE_THEME_IDS = Object.freeze(
  BUILTIN_STAGE_THEMES.filter((theme) => !theme.easterEgg).map((theme) => theme.id),
);

export const SECRET_STAGE_THEME_IDS = Object.freeze(
  BUILTIN_STAGE_THEMES.filter((theme) => theme.easterEgg).map((theme) => theme.id),
);

// Curated downloadable community pack catalog schema.
// Keeps core app lean while supporting 100+ modular remote packs with lightweight preview tokens.
export const CURATED_PACK_REGISTRY = Object.freeze({
  schemaVersion: 1,
  repo: "bayshores/kino-stage-packs",
  defaultTag: "v1",
  indexPath: "catalog.json",
});

export const CURATED_STAGE_PACKS = Object.freeze([
  Object.freeze({
    id: "tokyo-overpass",
    name: "Tokyo Overpass",
    tagline: "cut through the noise.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/tokyo-overpass",
    dock: "split-islands",
    alignment: "center",
    sizeBytes: 1_240_000,
    tags: Object.freeze(["night", "motion", "urban", "wet"]),
    palette: Object.freeze({ bg: "#0a0e14", surface: "#141d29", accent: "#88aac8", ink: "#eef3f8" }),
    preview: Object.freeze({ angle: 142, scrim: 0.24, hasVideo: true }),
  }),
  Object.freeze({
    id: "brutalist-atrium",
    name: "Brutalist Atrium",
    tagline: "shape the silence.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/brutalist-atrium",
    dock: "tahoe-glass",
    alignment: "left",
    sizeBytes: 980_000,
    tags: Object.freeze(["concrete", "architecture", "editorial", "minimal"]),
    palette: Object.freeze({ bg: "#0d0f12", surface: "#1c2026", accent: "#b6bec8", ink: "#f2f4f7" }),
    preview: Object.freeze({ angle: 128, scrim: 0.22, hasVideo: true }),
  }),
  Object.freeze({
    id: "cobalt-darkroom",
    name: "Cobalt Darkroom",
    tagline: "pull the print.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/cobalt-darkroom",
    dock: "two-tier-console",
    alignment: "center",
    sizeBytes: 1_120_000,
    tags: Object.freeze(["analog", "darkroom", "film", "studio"]),
    palette: Object.freeze({ bg: "#070b14", surface: "#111b2e", accent: "#6d98d0", ink: "#ebf1f8" }),
    preview: Object.freeze({ angle: 155, scrim: 0.26, hasVideo: true }),
  }),
  Object.freeze({
    id: "glacier-drift",
    name: "Glacier Drift",
    tagline: "hold the frame.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/glacier-drift",
    dock: "whisper-rail",
    alignment: "center",
    sizeBytes: 1_360_000,
    tags: Object.freeze(["ice", "calm", "ambient", "wide"]),
    palette: Object.freeze({ bg: "#091016", surface: "#152532", accent: "#9cc2d9", ink: "#f0f6fa" }),
    preview: Object.freeze({ angle: 165, scrim: 0.2, hasVideo: true }),
  }),
  Object.freeze({
    id: "wet-asphalt",
    name: "Wet Asphalt",
    tagline: "drop the track.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/wet-asphalt",
    dock: "split-islands",
    alignment: "center",
    sizeBytes: 1_410_000,
    tags: Object.freeze(["rain", "street", "kinetic", "night"]),
    palette: Object.freeze({ bg: "#0a0c10", surface: "#181d26", accent: "#8ea0b5", ink: "#edf2f7" }),
    preview: Object.freeze({ angle: 135, scrim: 0.25, hasVideo: true }),
  }),
  Object.freeze({
    id: "aluminum-grid",
    name: "Aluminum Grid",
    tagline: "snap to the beat.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/aluminum-grid",
    dock: "sculpted-cradle",
    alignment: "left",
    sizeBytes: 860_000,
    tags: Object.freeze(["metal", "studio", "geometric", "minimal"]),
    palette: Object.freeze({ bg: "#0c0e11", surface: "#1c2026", accent: "#a8b2bd", ink: "#f1f4f8" }),
    preview: Object.freeze({ angle: 120, scrim: 0.22, hasVideo: true }),
  }),
  Object.freeze({
    id: "night-ferry",
    name: "Night Ferry",
    tagline: "let it breathe.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/night-ferry",
    dock: "tahoe-glass",
    alignment: "center",
    sizeBytes: 1_290_000,
    tags: Object.freeze(["ocean", "mist", "night", "calm"]),
    palette: Object.freeze({ bg: "#070c10", surface: "#122029", accent: "#7ea8b8", ink: "#ebf3f7" }),
    preview: Object.freeze({ angle: 160, scrim: 0.24, hasVideo: true }),
  }),
  Object.freeze({
    id: "substation-fog",
    name: "Substation Fog",
    tagline: "build the tension.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/substation-fog",
    dock: "two-tier-console",
    alignment: "center",
    sizeBytes: 1_180_000,
    tags: Object.freeze(["fog", "industrial", "brutalist", "mood"]),
    palette: Object.freeze({ bg: "#090c0e", surface: "#171f23", accent: "#88a4a0", ink: "#edf3f2" }),
    preview: Object.freeze({ angle: 150, scrim: 0.26, hasVideo: true }),
  }),
  Object.freeze({
    id: "cel-ink-studio",
    name: "Cel Ink Studio",
    tagline: "draw the keyframe.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/cel-ink-studio",
    dock: "sculpted-cradle",
    alignment: "left",
    sizeBytes: 740_000,
    tags: Object.freeze(["editorial", "ink", "2d", "anime"]),
    palette: Object.freeze({ bg: "#0b0d10", surface: "#191d24", accent: "#96aec4", ink: "#f2f5f8" }),
    preview: Object.freeze({ angle: 132, scrim: 0.22, hasVideo: false }),
  }),
  Object.freeze({
    id: "salt-flat-dusk",
    name: "Salt Flat Dusk",
    tagline: "wide open frame.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/salt-flat-dusk",
    dock: "whisper-rail",
    alignment: "center",
    sizeBytes: 1_310_000,
    tags: Object.freeze(["horizon", "65mm", "twilight", "calm"]),
    palette: Object.freeze({ bg: "#090c14", surface: "#182032", accent: "#91a6c9", ink: "#eef2f8" }),
    preview: Object.freeze({ angle: 170, scrim: 0.2, hasVideo: true }),
  }),
  Object.freeze({
    id: "monsoon-window",
    name: "Monsoon Window",
    tagline: "stay with the shot.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/monsoon-window",
    dock: "tahoe-glass",
    alignment: "center",
    sizeBytes: 1_450_000,
    tags: Object.freeze(["rain", "glass", "ambient", "jade"]),
    palette: Object.freeze({ bg: "#080d0d", surface: "#132221", accent: "#7ea69d", ink: "#edf5f3" }),
    preview: Object.freeze({ angle: 145, scrim: 0.24, hasVideo: true }),
  }),
  Object.freeze({
    id: "obsidian-prism",
    name: "Obsidian Prism",
    tagline: "bend the light.",
    author: "kino-community",
    repo: "bayshores/kino-stage-packs",
    tag: "v1",
    path: "packs/obsidian-prism",
    dock: "split-islands",
    alignment: "center",
    sizeBytes: 1_050_000,
    tags: Object.freeze(["glass", "optical", "studio", "minimal"]),
    palette: Object.freeze({ bg: "#080a0f", surface: "#161b26", accent: "#9cb0c9", ink: "#f0f4f9" }),
    preview: Object.freeze({ angle: 138, scrim: 0.24, hasVideo: true }),
  }),
]);

// Rotating creative prompt whispers: understated, crisp, zero cringe slop.
export const PROMPT_WHISPERS = Object.freeze({
  default: Object.freeze([
    "describe a cut, drop a clip, or start rough",
    "give me the pace and the opening shot",
    "one clip, one track, or a blank timeline",
    "sketch the arc in plain words",
    "open with the strongest two seconds",
    "pitch the hook, skip the filler",
    "tell me the rhythm, I will block the cut",
    "rough note, reference link, or raw footage",
    "start with the feeling, tighten the frames later",
    "what hits on frame one?",
  ]),
  lateNight: Object.freeze([
    "3am timeline, no filler, just the cut",
    "quiet room, sharp edit",
    "finish the rough cut before sunrise",
    "locked in, what opens the sequence?",
    "night shift edit, drop the first beat",
  ]),
  angelHour: Object.freeze([
    "sync ratio 100%, drop the opening cut",
    "zero hesitation, put frame one on screen",
    "clean slate, angular pacing, start the sequence",
  ]),
});

export const KONAMI_SEQUENCE = Object.freeze([
  "ArrowUp",
  "ArrowUp",
  "ArrowDown",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "ArrowLeft",
  "ArrowRight",
  "b",
  "a",
]);

export const EASTER_EGG_PILL_CLICKS = 7;
export const LATE_NIGHT_HOUR_START = 2;
export const LATE_NIGHT_HOUR_END = 4;
export const LATE_NIGHT_SURPRISE_CHANCE = 0.18;

export const EASTER_EGG_PHRASES = Object.freeze({
  "get in the timeline": "angel-hour",
  "angel hour": "angel-hour",
  "sync ratio": "angel-hour",
  "third impact": "angel-hour",
  "locked in": "late-night-cut",
  "3am": "late-night-cut",
  "3 am": "late-night-cut",
  "late night cut": "late-night-cut",
});

const EM_DASH = "\u2014";
const CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/;
const PACK_ID_RE = /^[a-z0-9][a-z0-9-]{1,47}$/;
const TAG_RE = /^[a-z0-9][a-z0-9-]{0,23}$/;
const HEX_COLOR_RE = /^#[0-9a-f]{6}$/i;
const KINO_WORD_RE = /\bkino\b/i;
const BANNED_CTA_GLYPHS_RE = /[→←↑↓↗↘↙↖▶▸►▷✦✨➜➔➤]|->|=>/;
const SAFE_VIDEO_FILE_RE = /^[a-z0-9][a-z0-9._-]{0,63}\.(mp4|webm)$/i;
const SAFE_POSTER_FILE_RE = /^[a-z0-9][a-z0-9._-]{0,63}\.(webp|png|jpe?g)$/i;
const SAFE_HERO_FILE_RE = /^[a-z0-9][a-z0-9._-]{0,63}\.svg$/i;
const SAFE_CSS_FILE_RE = /^[a-z0-9][a-z0-9._-]{0,63}\.css$/i;
const SAFE_REPO_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const SAFE_TAG_REF_RE = /^[A-Za-z0-9._/-]{1,64}$/;
const SAFE_REL_PATH_RE = /^[A-Za-z0-9._/-]{1,160}$/;

function isPlainObject(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function isSafeFilename(value, pattern) {
  if (typeof value !== "string") return false;
  if (value.includes("/") || value.includes("\\") || value.includes("..") || value.startsWith(".")) return false;
  return pattern.test(value);
}

function checkTextField(value, { name, min = 1, max = 120 }, errors) {
  if (typeof value !== "string") {
    errors.push(`${name} must be a string.`);
    return "";
  }
  const trimmed = value.trim();
  if (trimmed.length < min || trimmed.length > max) {
    errors.push(`${name} must be between ${min} and ${max} characters.`);
  }
  if (CONTROL_CHARS.test(value)) {
    errors.push(`${name} cannot contain control characters.`);
  }
  if (value.includes(EM_DASH)) {
    errors.push(`${name} cannot contain an em dash.`);
  }
  return trimmed;
}

/**
 * Validates a Stage Theme manifest (v1 JSON spec) identically across backend, frontend, and Rust port.
 * Returns `{ ok: true, manifest, errors: [] }` or `{ ok: false, manifest: null, errors }`.
 */
export function validateStageThemeManifest(raw) {
  const errors = [];
  if (!isPlainObject(raw)) {
    return { ok: false, manifest: null, errors: ["Manifest must be a JSON object."] };
  }

  if (raw.version !== STAGE_THEME_SCHEMA_VERSION) {
    errors.push(`version must be ${STAGE_THEME_SCHEMA_VERSION}.`);
  }

  const id = typeof raw.id === "string" ? raw.id.trim() : "";
  if (!PACK_ID_RE.test(id)) {
    errors.push("id must be 2 to 48 lowercase letters, digits, or hyphens, starting with a letter or digit.");
  }

  const name = checkTextField(raw.name, { name: "name", min: 1, max: 48 }, errors);
  const tagline = checkTextField(raw.tagline, { name: "tagline", min: 1, max: 80 }, errors);
  if (tagline && KINO_WORD_RE.test(tagline)) {
    errors.push('tagline cannot contain "kino" (the top-left brand capsule already shows it).');
  }

  const placeholder = checkTextField(raw.placeholder, { name: "placeholder", min: 1, max: 120 }, errors);
  const cta = checkTextField(raw.cta, { name: "cta", min: 1, max: 24 }, errors);
  if (cta && BANNED_CTA_GLYPHS_RE.test(cta)) {
    errors.push("cta cannot contain arrows, play triangles, or sparkle glyphs.");
  }

  if (!STAGE_THEME_MODES.includes(raw.mode)) {
    errors.push(`mode must be one of: ${STAGE_THEME_MODES.join(", ")}.`);
  }

  if (!DOCK_LAYOUT_IDS.includes(raw.dock)) {
    errors.push(`dock must be one of: ${DOCK_LAYOUT_IDS.join(", ")}.`);
  }

  if (!STAGE_ALIGNMENTS.includes(raw.alignment)) {
    errors.push(`alignment must be one of: ${STAGE_ALIGNMENTS.join(", ")}.`);
  }

  if (typeof raw.accent !== "string" || !HEX_COLOR_RE.test(raw.accent.trim())) {
    errors.push("accent must be a 6-digit hex color like #8ab4f8.");
  }

  if (
    typeof raw.scrim !== "number"
    || !Number.isFinite(raw.scrim)
    || raw.scrim < STAGE_PACK_LIMITS.minScrim
    || raw.scrim > STAGE_PACK_LIMITS.maxScrim
  ) {
    errors.push(`scrim must be a number between ${STAGE_PACK_LIMITS.minScrim} and ${STAGE_PACK_LIMITS.maxScrim}.`);
  }

  const video = raw.video === undefined || raw.video === null || raw.video === "" ? null : raw.video;
  if (video !== null && !isSafeFilename(video, SAFE_VIDEO_FILE_RE)) {
    errors.push("video must be null or a safe relative .mp4/.webm filename.");
  }

  const poster = raw.poster === undefined || raw.poster === null || raw.poster === "" ? null : raw.poster;
  if (poster !== null && !isSafeFilename(poster, SAFE_POSTER_FILE_RE)) {
    errors.push("poster must be null or a safe relative .webp/.png/.jpg filename.");
  }

  const hero = raw.hero === undefined || raw.hero === null || raw.hero === "" ? null : raw.hero;
  if (hero !== null && !isSafeFilename(hero, SAFE_HERO_FILE_RE)) {
    errors.push("hero must be null or a safe relative .svg filename.");
  }

  const stylesheet = raw.stylesheet === undefined || raw.stylesheet === null || raw.stylesheet === "" ? null : raw.stylesheet;
  if (stylesheet !== null && !isSafeFilename(stylesheet, SAFE_CSS_FILE_RE)) {
    errors.push("stylesheet must be null or a safe relative .css filename.");
  }

  const author = checkTextField(raw.author, { name: "author", min: 1, max: 64 }, errors);

  if (raw.builtin !== undefined && typeof raw.builtin !== "boolean") {
    errors.push("builtin must be a boolean when provided.");
  }

  if (raw.easterEgg !== undefined && typeof raw.easterEgg !== "boolean") {
    errors.push("easterEgg must be a boolean when provided.");
  }

  let tags = [];
  if (raw.tags !== undefined) {
    if (!Array.isArray(raw.tags) || raw.tags.length > 8) {
      errors.push("tags must be an array of at most 8 short lowercase tags.");
    } else {
      for (const tag of raw.tags) {
        if (typeof tag !== "string" || !TAG_RE.test(tag)) {
          errors.push(`Invalid tag "${String(tag)}": use lowercase letters, digits, or hyphens.`);
        } else {
          tags.push(tag);
        }
      }
    }
  }

  let backdrop = null;
  if (raw.backdrop !== undefined && raw.backdrop !== null) {
    if (!isPlainObject(raw.backdrop)) {
      errors.push("backdrop must be an object when provided.");
    } else {
      const { base, mid, glow, angle } = raw.backdrop;
      if (typeof base !== "string" || !HEX_COLOR_RE.test(base)) errors.push("backdrop.base must be a 6-digit hex color.");
      if (mid !== undefined && (typeof mid !== "string" || !HEX_COLOR_RE.test(mid))) errors.push("backdrop.mid must be a 6-digit hex color.");
      if (glow !== undefined && (typeof glow !== "string" || !HEX_COLOR_RE.test(glow))) errors.push("backdrop.glow must be a 6-digit hex color.");
      if (angle !== undefined && (typeof angle !== "number" || !Number.isFinite(angle) || angle < 0 || angle > 360)) {
        errors.push("backdrop.angle must be a number from 0 to 360.");
      }
      backdrop = Object.freeze({
        base: typeof base === "string" ? base.toLowerCase() : "#090c11",
        ...(mid ? { mid: mid.toLowerCase() } : {}),
        ...(glow ? { glow: glow.toLowerCase() } : {}),
        ...(angle !== undefined ? { angle } : {}),
      });
    }
  }

  if (errors.length > 0) {
    return { ok: false, manifest: null, errors };
  }

  const manifest = Object.freeze({
    version: STAGE_THEME_SCHEMA_VERSION,
    id,
    name,
    tagline,
    placeholder,
    cta,
    mode: raw.mode,
    dock: raw.dock,
    alignment: raw.alignment,
    accent: raw.accent.trim().toLowerCase(),
    scrim: Number(raw.scrim),
    video,
    poster,
    hero,
    ...(stylesheet ? { stylesheet } : {}),
    author,
    builtin: Boolean(raw.builtin),
    easterEgg: Boolean(raw.easterEgg),
    tags: Object.freeze(tags),
    ...(backdrop ? { backdrop } : {}),
  });

  return { ok: true, manifest, errors: [] };
}

/**
 * Validates one entry from a downloadable curated community pack index.
 */
export function validateCuratedPackEntry(raw) {
  const errors = [];
  if (!isPlainObject(raw)) {
    return { ok: false, entry: null, errors: ["Pack catalog entry must be an object."] };
  }
  const id = typeof raw.id === "string" ? raw.id.trim() : "";
  if (!PACK_ID_RE.test(id)) errors.push("id must match lowercase pack id format.");
  const name = checkTextField(raw.name, { name: "name", min: 1, max: 48 }, errors);
  const tagline = checkTextField(raw.tagline, { name: "tagline", min: 1, max: 80 }, errors);
  if (tagline && KINO_WORD_RE.test(tagline)) errors.push('tagline cannot contain "kino".');
  const author = checkTextField(raw.author, { name: "author", min: 1, max: 64 }, errors);
  if (typeof raw.repo !== "string" || !SAFE_REPO_RE.test(raw.repo)) errors.push("repo must be owner/name.");
  if (typeof raw.tag !== "string" || !SAFE_TAG_REF_RE.test(raw.tag) || raw.tag.includes("..")) errors.push("tag must be a safe git ref.");
  if (
    typeof raw.path !== "string"
    || !SAFE_REL_PATH_RE.test(raw.path)
    || raw.path.startsWith("/")
    || raw.path.includes("..")
    || raw.path.includes("\\")
  ) {
    errors.push("path must be a safe relative folder path inside the pack repo.");
  }
  if (!DOCK_LAYOUT_IDS.includes(raw.dock)) errors.push("dock must be a valid D03 dock layout.");
  if (!STAGE_ALIGNMENTS.includes(raw.alignment)) errors.push("alignment must be center or left.");
  if (!Number.isSafeInteger(raw.sizeBytes) || raw.sizeBytes <= 0 || raw.sizeBytes > STAGE_PACK_LIMITS.maxBytes) {
    errors.push(`sizeBytes must be a positive integer up to ${STAGE_PACK_LIMITS.maxBytes}.`);
  }
  if (!isPlainObject(raw.palette)) {
    errors.push("palette must be an object with bg, surface, accent, and ink hex colors.");
  } else {
    for (const key of ["bg", "surface", "accent", "ink"]) {
      if (typeof raw.palette[key] !== "string" || !HEX_COLOR_RE.test(raw.palette[key])) {
        errors.push(`palette.${key} must be a 6-digit hex color.`);
      }
    }
  }
  const tags = Array.isArray(raw.tags) ? raw.tags.filter((t) => typeof t === "string" && TAG_RE.test(t)) : [];
  if (!Array.isArray(raw.tags) || tags.length !== raw.tags.length || tags.length > 8) {
    errors.push("tags must be an array of up to 8 valid lowercase tags.");
  }
  if (errors.length > 0) return { ok: false, entry: null, errors };
  return {
    ok: true,
    entry: Object.freeze({
      id,
      name,
      tagline,
      author,
      repo: raw.repo,
      tag: raw.tag,
      path: raw.path,
      dock: raw.dock,
      alignment: raw.alignment,
      sizeBytes: raw.sizeBytes,
      tags: Object.freeze(tags),
      palette: Object.freeze({
        bg: raw.palette.bg.toLowerCase(),
        surface: raw.palette.surface.toLowerCase(),
        accent: raw.palette.accent.toLowerCase(),
        ink: raw.palette.ink.toLowerCase(),
      }),
      preview: Object.freeze({
        angle: Number.isFinite(raw.preview?.angle) ? raw.preview.angle : 145,
        scrim: Number.isFinite(raw.preview?.scrim) ? raw.preview.scrim : 0.22,
        hasVideo: Boolean(raw.preview?.hasVideo),
      }),
    }),
    errors: [],
  };
}

export function filterCuratedPacks(packs = CURATED_STAGE_PACKS, { tag = "", query = "" } = {}) {
  const list = Array.isArray(packs) ? packs : [];
  const normTag = typeof tag === "string" ? tag.trim().toLowerCase() : "";
  const normQuery = typeof query === "string" ? query.trim().toLowerCase() : "";
  return list.filter((pack) => {
    if (normTag && (!Array.isArray(pack.tags) || !pack.tags.includes(normTag))) return false;
    if (!normQuery) return true;
    const haystack = [pack.id, pack.name, pack.tagline, pack.author, ...(pack.tags ?? [])]
      .join(" ")
      .toLowerCase();
    return haystack.includes(normQuery);
  });
}

export function getDockLayoutById(id) {
  return DOCK_LAYOUTS.find((layout) => layout.id === id) ?? DOCK_LAYOUTS[0];
}

export function getStageThemeById(id, editions = BUILTIN_STAGE_THEMES) {
  const list = Array.isArray(editions) && editions.length > 0 ? editions : BUILTIN_STAGE_THEMES;
  return list.find((theme) => theme.id === id) ?? null;
}

export function scrimPercentToOpacity(percent) {
  const n = Number(percent);
  if (!Number.isFinite(n)) return 0.22;
  const clamped = Math.max(STAGE_PACK_LIMITS.minScrimPercent, Math.min(STAGE_PACK_LIMITS.maxScrimPercent, n));
  return Math.round(clamped) / 100;
}

export function scrimOpacityToPercent(scrim) {
  const n = Number(scrim);
  if (!Number.isFinite(n)) return 22;
  const clamped = Math.max(STAGE_PACK_LIMITS.minScrim, Math.min(STAGE_PACK_LIMITS.maxScrim, n));
  return Math.round(clamped * 100);
}

function normalizeUnlockedSet(unlockedIds) {
  return new Set(Array.isArray(unlockedIds) ? unlockedIds.filter((id) => typeof id === "string") : []);
}

/**
 * Returns the editions eligible for normal display and rotation.
 * Secret easter-egg editions only join rotation once unlocked (and while easterEggs is enabled).
 */
export function eligibleStageEditions(
  editions = BUILTIN_STAGE_THEMES,
  { unlockedIds = [], disabledIds = [], easterEggs = true } = {},
) {
  const list = Array.isArray(editions) && editions.length > 0 ? editions : BUILTIN_STAGE_THEMES;
  const unlocked = normalizeUnlockedSet(unlockedIds);
  const disabled = normalizeUnlockedSet(disabledIds);
  const filtered = list.filter((theme) => {
    if (!theme || typeof theme.id !== "string") return false;
    if (disabled.has(theme.id)) return false;
    if (!theme.easterEgg) return true;
    return easterEggs && unlocked.has(theme.id);
  });
  return filtered.length > 0 ? filtered : list.filter((theme) => theme && !theme.easterEgg);
}

/**
 * Steps to the next eligible edition when clicking the Topbar Stage Edition pill.
 * Never repeats currentId when at least 2 eligible editions exist.
 */
export function nextStageEdition(editions = BUILTIN_STAGE_THEMES, currentId = null, options = {}) {
  const pool = eligibleStageEditions(editions, options);
  if (pool.length === 0) return null;
  if (pool.length === 1) return pool[0];
  const index = pool.findIndex((theme) => theme.id === currentId);
  if (index === -1) return pool[0];
  return pool[(index + 1) % pool.length];
}

function isLateNightHour(localHour) {
  return typeof localHour === "number"
    && Number.isFinite(localHour)
    && localHour >= LATE_NIGHT_HOUR_START
    && localHour < LATE_NIGHT_HOUR_END;
}

/**
 * Picks the active Stage Theme edition for New Video.
 * - Rotates cleanly on every return without repeating `lastId` twice in a row.
 * - Never flips dark/light UI theme (`preserveTheme: true`, `uiTheme` is returned untouched).
 * - Optionally rolls a rare 2am to 4am surprise unlock when `easterEggs` is enabled.
 */
export function pickStageEdition({
  editions = BUILTIN_STAGE_THEMES,
  mode = "rotate",
  pinnedId = "rain-glass",
  lastId = null,
  visitCount = 0,
  unlockedIds = [],
  disabledIds = [],
  easterEggs = true,
  localHour = null,
  uiTheme = "dark",
  random = null,
  surpriseRoll = null,
} = {}) {
  const list = Array.isArray(editions) && editions.length > 0 ? editions : BUILTIN_STAGE_THEMES;
  const unlocked = normalizeUnlockedSet(unlockedIds);
  const disabled = normalizeUnlockedSet(disabledIds);
  const pool = eligibleStageEditions(list, { unlockedIds, disabledIds, easterEggs });

  if (mode === "plain") {
    return {
      edition: null,
      plain: true,
      uiTheme,
      preserveTheme: true,
      surpriseUnlockedId: null,
    };
  }

  if (mode === "pinned") {
    const pinned = list.find((theme) => theme.id === pinnedId && !disabled.has(theme.id) && (!theme.easterEgg || (easterEggs && unlocked.has(theme.id))))
      ?? pool[0]
      ?? list[0];
    return {
      edition: pinned ?? null,
      plain: false,
      uiTheme,
      preserveTheme: true,
      surpriseUnlockedId: null,
    };
  }

  // Rotate mode: check optional 2am-4am rare surprise roll when easter eggs are enabled.
  if (easterEggs && isLateNightHour(localHour)) {
    const roll = typeof surpriseRoll === "number"
      ? surpriseRoll
      : (typeof random === "function" ? random() : 1);
    if (Number.isFinite(roll) && roll >= 0 && roll < LATE_NIGHT_SURPRISE_CHANCE) {
      const secretCandidates = list.filter((theme) => theme.easterEgg && theme.id !== lastId);
      const preferred = secretCandidates.find((theme) => theme.id === "late-night-cut" && !unlocked.has(theme.id))
        ?? secretCandidates.find((theme) => !unlocked.has(theme.id))
        ?? secretCandidates[0];
      if (preferred) {
        return {
          edition: preferred,
          plain: false,
          uiTheme,
          preserveTheme: true,
          surpriseUnlockedId: unlocked.has(preferred.id) ? null : preferred.id,
        };
      }
    }
  }

  if (pool.length === 0) {
    return { edition: null, plain: true, uiTheme, preserveTheme: true, surpriseUnlockedId: null };
  }
  if (pool.length === 1) {
    return { edition: pool[0], plain: false, uiTheme, preserveTheme: true, surpriseUnlockedId: null };
  }

  const candidates = lastId ? pool.filter((theme) => theme.id !== lastId) : pool;
  let chosen;
  if (typeof random === "function") {
    const rawRand = random();
    const clamped = Number.isFinite(rawRand) ? Math.max(0, Math.min(0.999999, rawRand)) : 0;
    chosen = candidates[Math.floor(clamped * candidates.length)];
  } else {
    const step = Number.isSafeInteger(visitCount) && visitCount >= 0 ? visitCount : 0;
    const nextIdx = lastId
      ? (pool.findIndex((theme) => theme.id === lastId) + 1) % pool.length
      : step % pool.length;
    chosen = pool[nextIdx];
    if (chosen && chosen.id === lastId) {
      chosen = candidates[step % candidates.length];
    }
  }

  return {
    edition: chosen ?? candidates[0],
    plain: false,
    uiTheme,
    preserveTheme: true,
    surpriseUnlockedId: null,
  };
}

/**
 * Picks a rotating creative prompt whisper for the New Video prompt box.
 * Never repeats `lastWhisper` when alternatives exist.
 */
export function pickPromptWhisper({
  editionId = null,
  lastWhisper = null,
  localHour = null,
  easterEggs = true,
  index = 0,
  random = null,
} = {}) {
  let bucket = PROMPT_WHISPERS.default;
  if (easterEggs && editionId === "angel-hour") {
    bucket = PROMPT_WHISPERS.angelHour;
  } else if (easterEggs && (editionId === "late-night-cut" || isLateNightHour(localHour))) {
    bucket = PROMPT_WHISPERS.lateNight;
  }

  const candidates = lastWhisper && bucket.length > 1
    ? bucket.filter((line) => line !== lastWhisper)
    : bucket;

  if (typeof random === "function") {
    const rawRand = random();
    const clamped = Number.isFinite(rawRand) ? Math.max(0, Math.min(0.999999, rawRand)) : 0;
    return candidates[Math.floor(clamped * candidates.length)];
  }

  const step = Number.isSafeInteger(index) && index >= 0 ? index : 0;
  return candidates[step % candidates.length];
}

function normalizePhrase(text) {
  if (typeof text !== "string") return "";
  return text
    .toLowerCase()
    .replace(/[^a-z0-9\s]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function matchesKonamiSuffix(keys) {
  if (!Array.isArray(keys) || keys.length < KONAMI_SEQUENCE.length) return false;
  const tail = keys.slice(-KONAMI_SEQUENCE.length);
  for (let i = 0; i < KONAMI_SEQUENCE.length; i += 1) {
    const expected = KONAMI_SEQUENCE[i];
    const actual = typeof tail[i] === "string" ? tail[i] : "";
    if (expected.length === 1) {
      if (actual.toLowerCase() !== expected) return false;
    } else if (actual !== expected) {
      return false;
    }
  }
  return true;
}

function nextSecretToUnlock(unlocked, preferredOrder = ["angel-hour", "late-night-cut"]) {
  for (const id of preferredOrder) {
    if (!unlocked.has(id)) return id;
  }
  return preferredOrder[0];
}

/**
 * Checks all hidden easter-egg unlock triggers:
 * 1. Clicking the Topbar edition pill 7 times.
 * 2. Entering the Konami key sequence.
 * 3. Typing a secret phrase ("get in the timeline", "locked in", "3am", etc.).
 * 4. Visiting between 2am and 4am local time (rare roll).
 * Immediately returns `{ triggered: false }` when `easterEggs === false`.
 */
export function checkEasterEggTrigger({
  easterEggs = true,
  pillClicks = 0,
  keys = null,
  phrase = "",
  localHour = null,
  roll = null,
  unlockedIds = [],
} = {}) {
  const none = { triggered: false, editionId: null, reason: null, alreadyUnlocked: false };
  if (!easterEggs) return none;

  const unlocked = normalizeUnlockedSet(unlockedIds);

  if (typeof pillClicks === "number" && Number.isFinite(pillClicks) && pillClicks >= EASTER_EGG_PILL_CLICKS) {
    const editionId = nextSecretToUnlock(unlocked, ["angel-hour", "late-night-cut"]);
    return {
      triggered: true,
      editionId,
      reason: "pill-clicks",
      alreadyUnlocked: unlocked.has(editionId),
    };
  }

  if (matchesKonamiSuffix(keys)) {
    const editionId = nextSecretToUnlock(unlocked, ["angel-hour", "late-night-cut"]);
    return {
      triggered: true,
      editionId,
      reason: "konami",
      alreadyUnlocked: unlocked.has(editionId),
    };
  }

  const normalized = normalizePhrase(phrase);
  if (normalized) {
    for (const [triggerPhrase, editionId] of Object.entries(EASTER_EGG_PHRASES)) {
      const pattern = new RegExp(`(?:^| )${triggerPhrase}(?: |$)`);
      if (pattern.test(normalized)) {
        return {
          triggered: true,
          editionId,
          reason: "phrase",
          alreadyUnlocked: unlocked.has(editionId),
        };
      }
    }
  }

  if (isLateNightHour(localHour) && typeof roll === "number" && Number.isFinite(roll) && roll >= 0 && roll < LATE_NIGHT_SURPRISE_CHANCE) {
    const editionId = nextSecretToUnlock(unlocked, ["late-night-cut", "angel-hour"]);
    return {
      triggered: true,
      editionId,
      reason: "late-night-hour",
      alreadyUnlocked: unlocked.has(editionId),
    };
  }

  return none;
}
