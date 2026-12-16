// First-Open / New Video stage: full-bleed ambient StageBackdrop (Blender loop or still poster,
// or calm plain architectural surface), bespoke hero SVG lettering in the open upper 65%,
// rotating editions + easter-egg unlocks, and the 5-layout Tahoe glass PromptBox dock.
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../client.js";
import { projectPosterUrl } from "./api.js";
import { ago, cut } from "./format.js";
import { recentProjects } from "./projectRows.js";
import { boxChat } from "./agentView.js";
import { PromptBox } from "./promptBox.jsx";
import { StageBackdrop, clampScrimOpacity, computeParallaxTransform } from "./StageBackdrop.jsx";
import { useDocumentHidden } from "./useDocumentHidden.js";
import { dimensionsForFormat, matchFormatPreset } from "../../engine/blocks/formats.js";
import { projectFps } from "../../engine/frameRate.js";

const DEFAULT_PROJECT_NAMES = new Set(["", "new file", "new video", "untitled"]);
const SESSION_LAST_ID_KEY = "kino.stage.lastEditionId";
const SESSION_VISIT_KEY = "kino.stage.visitCount";
const KONAMI_SEQUENCE = [
  "arrowup", "arrowup", "arrowdown", "arrowdown",
  "arrowleft", "arrowright", "arrowleft", "arrowright",
  "b", "a",
];

export const VALID_DOCK_LAYOUTS = Object.freeze([
  "tahoe-glass",
  "split-islands",
  "two-tier-console",
  "sculpted-cradle",
  "whisper-rail",
]);

/** Resilient built-in catalog used before /api/stage-themes responds or if offline. */
export const FALLBACK_STAGE_THEMES = Object.freeze([
  {
    id: "rain-glass",
    name: "Rain Glass",
    tagline: "what's the edit?",
    placeholder: "Drop footage or pitch the vibe...",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#7ba7d7",
    scrim: 0.22,
    videoUrl: "/api/stage-themes/rain-glass/loop.mp4",
    posterUrl: "/api/stage-themes/rain-glass/poster.webp",
    heroUrl: "/api/stage-themes/rain-glass/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "long-shutter",
    name: "Long Shutter",
    tagline: "make it move.",
    placeholder: "Describe the pacing, clips, or beat...",
    cta: "Roll",
    mode: "dark",
    dock: "split-islands",
    alignment: "center",
    accent: "#98a9bc",
    scrim: 0.24,
    videoUrl: "/api/stage-themes/long-shutter/loop.mp4",
    posterUrl: "/api/stage-themes/long-shutter/poster.webp",
    heroUrl: "/api/stage-themes/long-shutter/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "seascape",
    name: "Seascape",
    tagline: "what's in your head?",
    placeholder: "Sketch the mood, tempo, or story...",
    cta: "Start",
    mode: "dark",
    dock: "two-tier-console",
    alignment: "center",
    accent: "#6c9ac4",
    scrim: 0.22,
    videoUrl: "/api/stage-themes/seascape/loop.mp4",
    posterUrl: "/api/stage-themes/seascape/poster.webp",
    heroUrl: "/api/stage-themes/seascape/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "concrete",
    name: "Concrete",
    tagline: "start from scratch.",
    placeholder: "Build a scene, title card, or edit...",
    cta: "Start",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#a3aeb8",
    scrim: 0.24,
    videoUrl: "/api/stage-themes/concrete/loop.mp4",
    posterUrl: "/api/stage-themes/concrete/poster.webp",
    heroUrl: "/api/stage-themes/concrete/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "still-water",
    name: "Still Water",
    tagline: "put it on screen.",
    placeholder: "Describe the cut or drop clips here...",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#77a5c8",
    scrim: 0.22,
    videoUrl: "/api/stage-themes/still-water/loop.mp4",
    posterUrl: "/api/stage-themes/still-water/poster.webp",
    heroUrl: "/api/stage-themes/still-water/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "studio-glass",
    name: "Studio Glass",
    tagline: "say the vision.",
    placeholder: "Tell your agent what you're making...",
    cta: "Shoot",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#72a6d4",
    scrim: 0.22,
    videoUrl: "/api/stage-themes/studio-glass/loop.mp4",
    posterUrl: "/api/stage-themes/studio-glass/poster.webp",
    heroUrl: "/api/stage-themes/studio-glass/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "mist-pine",
    name: "Mist Pine",
    tagline: "cut starts here.",
    placeholder: "Drop footage or set the opening frame...",
    cta: "Roll",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "left",
    accent: "#6ea89b",
    scrim: 0.20,
    videoUrl: "/api/stage-themes/mist-pine/loop.mp4",
    posterUrl: "/api/stage-themes/mist-pine/poster.webp",
    heroUrl: "/api/stage-themes/mist-pine/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "silk-shadow",
    name: "Silk Shadow",
    tagline: "roll something good.",
    placeholder: "Describe the rhythm, transitions, or look...",
    cta: "Go",
    mode: "dark",
    dock: "sculpted-cradle",
    alignment: "center",
    accent: "#9ca6b4",
    scrim: 0.24,
    videoUrl: "/api/stage-themes/silk-shadow/loop.mp4",
    posterUrl: "/api/stage-themes/silk-shadow/poster.webp",
    heroUrl: "/api/stage-themes/silk-shadow/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "monolith",
    name: "Monolith",
    tagline: "frame one.",
    placeholder: "Set the opening shot or drop assets...",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#8f9eae",
    scrim: 0.24,
    videoUrl: "/api/stage-themes/monolith/loop.mp4",
    posterUrl: "/api/stage-themes/monolith/poster.webp",
    heroUrl: "/api/stage-themes/monolith/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "horizon",
    name: "Horizon",
    tagline: "show me the scene.",
    placeholder: "Pitch the sequence or drop a clip...",
    cta: "Roll",
    mode: "dark",
    dock: "whisper-rail",
    alignment: "center",
    accent: "#7298c4",
    scrim: 0.22,
    videoUrl: "/api/stage-themes/horizon/loop.mp4",
    posterUrl: "/api/stage-themes/horizon/poster.webp",
    heroUrl: "/api/stage-themes/horizon/hero.svg",
    builtin: true,
    easterEgg: false,
  },
  {
    id: "angel-hour",
    name: "Angel Hour",
    tagline: "get in the timeline.",
    placeholder: "Frame it sharp. Drop clips or call the shots...",
    cta: "Start",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#89a5c2",
    scrim: 0.24,
    videoUrl: "",
    posterUrl: "/api/stage-themes/angel-hour/poster.webp",
    heroUrl: "/api/stage-themes/angel-hour/hero.svg",
    builtin: true,
    easterEgg: true,
  },
  {
    id: "late-night-cut",
    name: "Late Night Cut",
    tagline: "locked in.",
    placeholder: "3am timeline. Describe the cut...",
    cta: "Roll",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#73a2b8",
    scrim: 0.26,
    videoUrl: "",
    posterUrl: "/api/stage-themes/late-night-cut/poster.webp",
    heroUrl: "/api/stage-themes/late-night-cut/hero.svg",
    builtin: true,
    easterEgg: true,
  },
]);

/** Normalize a theme record from /api/stage-themes or fallback into a uniform shape. */
export function normalizeStageTheme(raw) {
  if (!raw || typeof raw !== "object" || !raw.id) return null;
  const id = String(raw.id);
  const videoUrl = raw.videoUrl ?? raw.urls?.video ?? (raw.video ? `/api/stage-themes/${id}/${raw.video}` : "");
  const posterUrl = raw.posterUrl ?? raw.urls?.poster ?? (raw.poster ? `/api/stage-themes/${id}/${raw.poster}` : "");
  const heroUrl = raw.heroUrl ?? raw.urls?.hero ?? (raw.hero ? `/api/stage-themes/${id}/${raw.hero}` : "");
  return {
    id,
    name: String(raw.name || id),
    tagline: String(raw.tagline || "what's the edit?"),
    placeholder: String(raw.placeholder || "Describe your video, or drop footage..."),
    cta: String(raw.cta || "Make it"),
    mode: raw.mode === "light" ? "light" : "dark",
    dock: VALID_DOCK_LAYOUTS.includes(raw.dock) ? raw.dock : "tahoe-glass",
    alignment: raw.alignment === "left" ? "left" : "center",
    accent: typeof raw.accent === "string" && raw.accent.startsWith("#") ? raw.accent : "#7ba7d7",
    scrim: Number.isFinite(Number(raw.scrim)) ? Number(raw.scrim) : 0.22,
    videoUrl: String(videoUrl || ""),
    posterUrl: String(posterUrl || ""),
    heroUrl: String(heroUrl || ""),
    builtin: raw.builtin !== false,
    easterEgg: Boolean(raw.easterEgg),
  };
}

/** Normalize dock layout ID to one of the 5 supported D03-family dock layouts. */
export function resolveDockLayout(value, fallback = "tahoe-glass") {
  if (VALID_DOCK_LAYOUTS.includes(value)) return value;
  if (VALID_DOCK_LAYOUTS.includes(fallback)) return fallback;
  return "tahoe-glass";
}

/** Detect tasteful secret prompt phrases for easter-egg stage unlocks. */
export function matchSecretPhrase(input = "") {
  const lower = String(input).toLowerCase();
  if (lower.includes("get in the timeline")) return "angel-hour";
  if (lower.includes("locked in") || /\b3\s*am\b/.test(lower)) return "late-night-cut";
  return null;
}

/** Return the eligible stage editions respecting disabledStages and unlocked easter eggs. */
export function eligibleStageThemes(themes, { unlockedStages = [], disabledStages = [], easterEggs = true } = {}) {
  const list = Array.isArray(themes) ? themes : [];
  const disabled = new Set(Array.isArray(disabledStages) ? disabledStages : []);
  const unlocked = new Set(Array.isArray(unlockedStages) ? unlockedStages : []);
  const active = list.filter((entry) => {
    if (!entry?.id || disabled.has(entry.id)) return false;
    if (entry.easterEgg) return Boolean(easterEggs) && unlocked.has(entry.id);
    return true;
  });
  if (active.length > 0) return active;
  return list.filter((entry) => entry?.id && !entry.easterEgg);
}

/** Pick the active Stage Theme according to mode, rotation history, and optional late-night surprise. */
export function selectStageEdition({
  themes = FALLBACK_STAGE_THEMES,
  stageMode = "rotate",
  pinnedStageId = "rain-glass",
  explicitId = "",
  lastId = "",
  visitCount = 0,
  unlockedStages = [],
  disabledStages = [],
  easterEggs = true,
  hour = null,
} = {}) {
  if (stageMode === "plain") return null;
  const all = Array.isArray(themes) && themes.length ? themes : FALLBACK_STAGE_THEMES;
  if (explicitId) {
    const direct = all.find((entry) => entry.id === explicitId);
    if (direct) return direct;
  }
  const pool = eligibleStageThemes(all, { unlockedStages, disabledStages, easterEggs });
  if (pool.length === 0) return null;

  if (stageMode === "pinned") {
    return all.find((entry) => entry.id === pinnedStageId) ?? pool[0];
  }

  // Rare 2am to 4am local-time surprise on return visits when easter eggs are enabled.
  if (easterEggs && typeof hour === "number" && hour >= 2 && hour < 4 && visitCount >= 3 && visitCount % 4 === 0) {
    const lateNight = all.find((entry) => entry.id === "late-night-cut");
    if (lateNight && lateNight.id !== lastId) return lateNight;
  }

  if (pool.length === 1) return pool[0];

  const nonRepeating = pool.filter((entry) => entry.id !== lastId);
  const candidates = nonRepeating.length > 0 ? nonRepeating : pool;
  const idx = Math.abs(Math.trunc(Number(visitCount) || 0)) % candidates.length;
  return candidates[idx];
}

/** Cycle cleanly to the next installed stage edition (never repeating the current one if > 1 exist). */
export function nextStageEdition(themes, currentId, options = {}) {
  const pool = eligibleStageThemes(themes, options);
  if (pool.length === 0) return null;
  const index = pool.findIndex((entry) => entry.id === currentId);
  return pool[(index + 1 + pool.length) % pool.length];
}

function readReducedMotion() {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  try { return window.matchMedia("(prefers-reduced-motion: reduce)").matches; } catch { return false; }
}

function readSessionStorage(key) {
  try { return globalThis.sessionStorage?.getItem(key) ?? ""; } catch { return ""; }
}

function writeSessionStorage(key, value) {
  try { globalThis.sessionStorage?.setItem(key, String(value)); } catch {}
}

/**
 * First-Open / New Video canvas: calm full-bleed Blender stage backdrop, bespoke hero SVG,
 * rotating editions + easter eggs, and the 5-layout Tahoe glass PromptBox dock.
 */
/**
 * The home screen's recent videos: up to four of the person's other videos, newest first, each a
 * poster with its name and age. One click opens it. A video with no poster shows a plain tile.
 */
function RecentVideos({ projects, onOpen }) {
  const [missing, setMissing] = useState(() => new Set());
  if (!projects.length) return null;
  return (
    <nav className="home-recent" aria-label="Recent videos">
      {projects.map((project) => {
        const src = projectPosterUrl(project.id, project.revision);
        return (
          <button key={project.id} type="button" className="home-recent-card" data-id={project.id}
            aria-label={`Open ${project.name}`} onClick={() => onOpen(project.id)}>
            {missing.has(src)
              ? <span className="home-recent-poster" aria-hidden="true" />
              : <img className="home-recent-poster" alt="" loading="lazy" decoding="async" src={src}
                  onError={() => setMissing((value) => new Set(value).add(src))} />}
            <span className="home-recent-name">{cut(project.name, 40)}</span>
            {project.updatedAt ? <span className="home-recent-age">{ago(project.updatedAt)} ago</span> : null}
          </button>
        );
      })}
    </nav>
  );
}

export function FirstOpenCanvas({
  data,
  onOpenProject,
  connected = false,
  still = false,
  dragging = false,
  stagedMedia = [],
  initialPrompt = "",
  onInitialPromptConsumed,
  onAttachFiles,
  onRemoveMedia,
  onOpenMcpSettings,
  onChangeVideoSpec,
  onSend,
  onStop,
  // Optional Stage Theme / Appearance wiring props (falls back to data.settings.appearance).
  stageThemes: stageThemesProp = null,
  stageEdition: stageEditionProp = null,
  dockLayout: dockLayoutProp = null,
  stageMode: stageModeProp = null,
  pinnedStageId: pinnedStageIdProp = null,
  scrimOpacity: scrimOpacityProp = null,
  stageMotion: stageMotionProp = null,
  easterEggs: easterEggsProp = null,
  unlockedStages: unlockedStagesProp = null,
  disabledStages: disabledStagesProp = null,
  offstage = false,
  onStageEditionChange,
  onUnlockStage,
}) {
  const [activeStarter, setActiveStarter] = useState(null);
  const [fetchedThemes, setFetchedThemes] = useState(null);
  const [explicitEditionId, setExplicitEditionId] = useState("");
  const [localUnlocked, setLocalUnlocked] = useState([]);
  const [heroFailed, setHeroFailed] = useState(false);
  const [unlockNotice, setUnlockNotice] = useState("");
  const [reducedMotion, setReducedMotion] = useState(() => readReducedMotion());

  const rootRef = useRef(null);
  const parallaxRef = useRef(null);
  const parallaxRafRef = useRef(0);
  const konamiIndexRef = useRef(0);
  const docHidden = useDocumentHidden();
  const hidden = docHidden || Boolean(offstage);

  const appearance = data?.settings?.appearance ?? {};
  const dockLayout = resolveDockLayout(dockLayoutProp ?? appearance.dockLayout, "tahoe-glass");
  const stageMode = stageModeProp ?? appearance.stageMode ?? "rotate";
  const pinnedStageId = pinnedStageIdProp ?? appearance.pinnedStageId ?? "rain-glass";
  const stageMotion = stageMotionProp ?? appearance.stageMotion ?? "ambient";
  const easterEggs = easterEggsProp !== null && easterEggsProp !== undefined
    ? Boolean(easterEggsProp)
    : appearance.easterEggs !== false;
  const disabledStages = disabledStagesProp ?? appearance.disabledStages ?? [];

  const unlockedStages = useMemo(() => {
    const merged = new Set([
      ...(Array.isArray(unlockedStagesProp) ? unlockedStagesProp : []),
      ...(Array.isArray(appearance.unlockedStages) ? appearance.unlockedStages : []),
      ...localUnlocked,
    ]);
    return [...merged];
  }, [unlockedStagesProp, appearance.unlockedStages, localUnlocked]);

  // Subscribe to prefers-reduced-motion changes so video & parallax stop immediately.
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return undefined;
    const mq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const update = () => setReducedMotion(Boolean(mq.matches));
    update();
    if (mq.addEventListener) {
      mq.addEventListener("change", update);
      return () => mq.removeEventListener("change", update);
    }
    return undefined;
  }, []);

  // Load installed Stage Themes from /api/stage-themes unless supplied via props, and refresh if packs change.
  useEffect(() => {
    if (Array.isArray(stageThemesProp) && stageThemesProp.length > 0) return undefined;
    if (typeof fetch !== "function") return undefined;
    let controller = null;
    const loadThemes = () => {
      controller?.abort();
      controller = new AbortController();
      api("/stage-themes", { signal: controller.signal })
        .then((payload) => {
          const list = Array.isArray(payload?.themes) ? payload.themes.map(normalizeStageTheme).filter(Boolean) : [];
          if (list.length > 0) setFetchedThemes(list);
        })
        .catch(() => {});
    };
    loadThemes();
    if (typeof window !== "undefined" && window.addEventListener) {
      window.addEventListener("kino:stage-themes-updated", loadThemes);
      return () => {
        controller?.abort();
        window.removeEventListener("kino:stage-themes-updated", loadThemes);
      };
    }
    return () => controller?.abort();
  }, [stageThemesProp]);

  // Clear temporary cycle override when the user changes stageMode or pinnedStageId in Settings.
  useEffect(() => {
    setExplicitEditionId("");
  }, [stageMode, pinnedStageId]);

  const themes = useMemo(() => {
    if (Array.isArray(stageThemesProp) && stageThemesProp.length > 0) {
      return stageThemesProp.map(normalizeStageTheme).filter(Boolean);
    }
    if (Array.isArray(fetchedThemes) && fetchedThemes.length > 0) return fetchedThemes;
    return FALLBACK_STAGE_THEMES;
  }, [stageThemesProp, fetchedThemes]);

  // Increment rotation counter once per mount of FirstOpenCanvas (i.e. each return to New video).
  const visitMeta = useMemo(() => {
    const prevLast = readSessionStorage(SESSION_LAST_ID_KEY);
    const prevCount = Number(readSessionStorage(SESSION_VISIT_KEY)) || 0;
    const nextCount = prevCount + 1;
    writeSessionStorage(SESSION_VISIT_KEY, nextCount);
    const hour = still ? 12 : new Date().getHours();
    return { lastId: prevLast, visitCount: nextCount, hour };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data?.projectId]);

  const resolvedEdition = useMemo(() => {
    if (stageEditionProp && typeof stageEditionProp === "object") {
      return normalizeStageTheme(stageEditionProp);
    }
    const directId = typeof stageEditionProp === "string" && stageEditionProp
      ? stageEditionProp
      : explicitEditionId;
    return selectStageEdition({
      themes,
      stageMode,
      pinnedStageId,
      explicitId: directId,
      lastId: visitMeta.lastId,
      visitCount: visitMeta.visitCount,
      unlockedStages,
      disabledStages,
      easterEggs,
      hour: visitMeta.hour,
    });
  }, [
    stageEditionProp,
    explicitEditionId,
    themes,
    stageMode,
    pinnedStageId,
    visitMeta.lastId,
    visitMeta.visitCount,
    visitMeta.hour,
    unlockedStages,
    disabledStages,
    easterEggs,
  ]);

  const activeEdition = stageMode === "plain" ? null : resolvedEdition;
  const activeEditionId = activeEdition?.id ?? "";
  const scrimOpacity = clampScrimOpacity(
    scrimOpacityProp ?? appearance.scrimOpacity,
    activeEdition ? Math.round((activeEdition.scrim ?? 0.22) * 100) : 22,
  );

  // Reset hero SVG error flag whenever the active edition changes.
  useEffect(() => {
    setHeroFailed(false);
  }, [activeEditionId, activeEdition?.heroUrl]);

  // Persist last seen edition + notify Topbar / Dashboard listeners cleanly.
  useEffect(() => {
    if (activeEditionId) writeSessionStorage(SESSION_LAST_ID_KEY, activeEditionId);
    onStageEditionChange?.(activeEdition);
    if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
      try {
        window.dispatchEvent(new CustomEvent("kino:stage-edition-changed", {
          detail: { id: activeEditionId, name: activeEdition?.name ?? "Plain", edition: activeEdition },
        }));
      } catch {}
    }
  }, [activeEditionId, activeEdition, onStageEditionChange]);

  const unlockEasterEgg = useCallback((eggId) => {
    if (!easterEggs || !eggId) return;
    const found = themes.find((entry) => entry.id === eggId);
    if (!found) return;
    setLocalUnlocked((prev) => (prev.includes(eggId) ? prev : [...prev, eggId]));
    setExplicitEditionId(eggId);
    setUnlockNotice(found.name);
    onUnlockStage?.(eggId);
  }, [easterEggs, themes, onUnlockStage]);

  useEffect(() => {
    if (!unlockNotice) return undefined;
    const timer = setTimeout(() => setUnlockNotice(""), 2800);
    return () => clearTimeout(timer);
  }, [unlockNotice]);

  // Listen for edition cycle and 7-click secret events from the Topbar edition pill.
  useEffect(() => {
    if (typeof window === "undefined" || !window.addEventListener) return undefined;
    const handleCycle = (event) => {
      if (stageMode === "plain") return;
      const requestedId = event?.detail?.id;
      if (requestedId) {
        setExplicitEditionId(String(requestedId));
        return;
      }
      const next = nextStageEdition(themes, activeEditionId, { unlockedStages, disabledStages, easterEggs });
      if (next) setExplicitEditionId(next.id);
    };
    const handleSecret = (event) => {
      if (!easterEggs) return;
      const target = event?.detail?.id
        || (unlockedStages.includes("angel-hour") ? "late-night-cut" : "angel-hour");
      unlockEasterEgg(target);
    };
    window.addEventListener("kino:stage-edition-cycle", handleCycle);
    window.addEventListener("kino:stage-edition-secret", handleSecret);
    return () => {
      window.removeEventListener("kino:stage-edition-cycle", handleCycle);
      window.removeEventListener("kino:stage-edition-secret", handleSecret);
    };
  }, [stageMode, themes, activeEditionId, unlockedStages, disabledStages, easterEggs, unlockEasterEgg]);

  // Konami code listener (only active while FirstOpenCanvas is mounted and easterEggs enabled).
  useEffect(() => {
    if (!easterEggs || typeof window === "undefined" || !window.addEventListener) return undefined;
    const onKeyDown = (event) => {
      const tag = event.target?.tagName?.toLowerCase();
      if (tag === "textarea" || tag === "input") return;
      const key = String(event.key || "").toLowerCase();
      if (key === KONAMI_SEQUENCE[konamiIndexRef.current]) {
        konamiIndexRef.current += 1;
        if (konamiIndexRef.current === KONAMI_SEQUENCE.length) {
          konamiIndexRef.current = 0;
          unlockEasterEgg("angel-hour");
        }
      } else {
        konamiIndexRef.current = key === KONAMI_SEQUENCE[0] ? 1 : 0;
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [easterEggs, unlockEasterEgg]);

  // Reset GPU parallax transform when hidden, still, plain, or reduced motion.
  const parallaxEnabled = !still && !hidden && !reducedMotion && stageMode !== "plain";
  useEffect(() => {
    if (!parallaxEnabled && parallaxRef.current) {
      parallaxRef.current.style.transform = computeParallaxTransform(0, 0, false);
    }
    return () => {
      if (parallaxRafRef.current) cancelAnimationFrame(parallaxRafRef.current);
    };
  }, [parallaxEnabled]);

  const onPointerMove = (event) => {
    if (!parallaxEnabled) return;
    const node = rootRef.current;
    const plane = parallaxRef.current;
    if (!node || !plane) return;
    const rect = node.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const nx = ((event.clientX - rect.left) / rect.width - 0.5) * 2;
    const ny = ((event.clientY - rect.top) / rect.height - 0.5) * 2;
    if (parallaxRafRef.current) cancelAnimationFrame(parallaxRafRef.current);
    parallaxRafRef.current = requestAnimationFrame(() => {
      if (parallaxRef.current) {
        parallaxRef.current.style.transform = computeParallaxTransform(nx, ny, true);
      }
    });
  };

  const onPointerLeave = () => {
    if (parallaxRafRef.current) cancelAnimationFrame(parallaxRafRef.current);
    if (parallaxRef.current) {
      parallaxRef.current.style.transform = computeParallaxTransform(0, 0, false);
    }
  };

  const handlePromptTextChange = useCallback((value) => {
    if (!easterEggs) return;
    const hit = matchSecretPhrase(value);
    if (hit && hit !== activeEditionId) unlockEasterEgg(hit);
  }, [easterEggs, activeEditionId, unlockEasterEgg]);

  const chat = boxChat(data);
  const running = chat?.state === "starting" || chat?.state === "running";

  const rawName = String(
    data?.record?.document?.name ?? data?.projects?.find((entry) => entry.id === data?.projectId)?.name ?? "",
  ).trim();
  const hasCustomName = Boolean(rawName) && !DEFAULT_PROJECT_NAMES.has(rawName.toLowerCase());
  const heroTitle = hasCustomName ? rawName : (activeEdition?.tagline ?? "what's the edit?");
  const showHeroSvg = !hasCustomName && stageMode !== "plain" && Boolean(activeEdition?.heroUrl) && !heroFailed;
  const heroAlignment = activeEdition?.alignment === "left" ? "left" : "center";
  const recent = useMemo(() => (onOpenProject ? recentProjects(data?.projects, data?.projectId) : []), [data?.projects, data?.projectId, onOpenProject]);

  const videoSpec = useMemo(() => {
    const saved = data?.settings?.exports ?? {};
    const savedAspect = saved.aspect ?? "16:9";
    const savedResolution = saved.resolution ?? "1080p";
    const savedFps = saved.fps ?? 30;
    if (data?.projectId && data?.record?.document) {
      const firstScene = data.record.document.scenes?.[0] ?? null;
      const matched = firstScene
        ? matchFormatPreset(firstScene.width, firstScene.height)
        : { aspect: savedAspect, resolution: savedResolution, ...dimensionsForFormat(savedAspect, savedResolution), custom: false };
      return { ...matched, fps: projectFps(data.record.document) };
    }
    const dims = dimensionsForFormat(savedAspect, savedResolution);
    return {
      aspect: savedAspect,
      resolution: savedResolution,
      width: dims.width,
      height: dims.height,
      custom: false,
      fps: savedFps,
    };
  }, [data?.projectId, data?.record?.document, data?.settings?.exports]);

  const rootClass = [
    "first-run",
    "first-open-canvas",
    stageMode === "plain" ? "is-plain" : "has-stage-backdrop",
    dragging ? "is-dragging" : "",
    running ? "is-running" : "",
    activeStarter ? "has-focus" : "",
    still ? "still" : "",
    hidden ? "is-hidden" : "",
  ].filter(Boolean).join(" ");

  return (
    <div
      ref={rootRef}
      className={rootClass}
      data-starter={activeStarter || ""}
      data-dock={dockLayout}
      data-stage-mode={stageMode}
      data-stage-id={activeEditionId}
      data-align={heroAlignment}
      style={activeEdition?.accent ? { "--stage-accent": activeEdition.accent } : undefined}
      onPointerMove={onPointerMove}
      onPointerLeave={onPointerLeave}
    >
      <StageBackdrop
        edition={activeEdition}
        stageMode={stageMode}
        stageMotion={stageMotion}
        scrimOpacity={scrimOpacity}
        still={still}
        hidden={hidden}
        reducedMotion={reducedMotion}
        parallaxRef={parallaxRef}
      />

      <div className={`first-open-column dock-${dockLayout}${recent.length ? " has-recent" : ""}`}>
        <div
          className={`projection-gate stage-hero-band${heroAlignment === "left" ? " is-left" : ""}`}
          data-align={heroAlignment}
        >
          {showHeroSvg ? (
            <>
              <img
                className="stage-hero-svg"
                src={activeEdition.heroUrl}
                alt={heroTitle}
                draggable={false}
                onError={() => setHeroFailed(true)}
              />
              <h1 className="gate-title sr-only">{heroTitle}</h1>
            </>
          ) : (
            <h1 className="gate-title">{heroTitle}</h1>
          )}
          {unlockNotice ? (
            <span className="stage-unlock-chip" role="status">{unlockNotice}</span>
          ) : null}
        </div>

        <RecentVideos projects={recent} onOpen={onOpenProject} />

        <PromptBox
          chat={chat}
          setting={data?.settings?.agents?.app ?? ""}
          setup={!connected}
          still={still}
          autoFocus={!data?.projectId}
          focusKey={data?.projectId ?? "__empty__"}
          videoSpec={videoSpec}
          onChangeVideoSpec={onChangeVideoSpec}
          initialPrompt={initialPrompt}
          onInitialPromptConsumed={onInitialPromptConsumed}
          stagedMedia={stagedMedia}
          onAttachFiles={onAttachFiles}
          onRemoveMedia={onRemoveMedia}
          onOpenMcpSettings={onOpenMcpSettings}
          onStarterFocus={setActiveStarter}
          onPromptTextChange={handlePromptTextChange}
          dockLayout={dockLayout}
          ctaLabel={activeEdition?.cta}
          placeholder={activeEdition?.placeholder}
          onSend={onSend}
          onStop={onStop}
        />
      </div>
    </div>
  );
}
