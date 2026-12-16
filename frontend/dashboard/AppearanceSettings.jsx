// Settings -> Appearance: calm two-column layout inspired by godspeed's Appearance pane.
// Controls sit on the left (Theme, Stage Background + Dark layer slider, Dock Layout picker),
// a live miniature Preview card sits on the right, and the Stage Packs manager sits below.
import React, { useEffect, useMemo, useRef, useState } from "react";
import "./appearanceSettings.css";
import { getSetting, setSetting } from "../browserStorage.js";
import {
  installStageThemeFolder,
  installStageThemePack,
  listStageThemes,
  stageThemeAssetUrl,
  stageThemeRegistry,
  uninstallStageTheme,
} from "./api.js";
import { Switch } from "./controls.jsx";
import { bytes } from "./format.js";
import { showTheme, startTheme, switchTheme, THEMES } from "./theme.js";

const THEME_STORAGE_KEY = "dashboard.theme";

export const APPEARANCE_DEFAULTS = Object.freeze({
  dockLayout: "tahoe-glass",
  stageMode: "rotate",
  pinnedStageId: "rain-glass",
  scrimOpacity: 22,
  stageMotion: "ambient",
  easterEggs: true,
  unlockedStages: [],
  disabledStages: [],
});

export const DOCK_LAYOUT_OPTIONS = Object.freeze([
  { id: "tahoe-glass", label: "Tahoe Glass", detail: "Single frosted dock with mode tabs above" },
  { id: "split-islands", label: "Split Islands", detail: "Two balanced floating glass islands" },
  { id: "two-tier-console", label: "Two-Tier Console", detail: "Prompt bar over a lower control shelf" },
  { id: "sculpted-cradle", label: "Sculpted Cradle", detail: "Tall two-row glass cradle for longer briefs" },
  { id: "whisper-rail", label: "Whisper + Mode Rail", detail: "Slim bottom dock with right-edge mode rail" },
]);

export const STAGE_MODE_OPTIONS = Object.freeze([
  { value: "rotate", label: "Rotate on return" },
  { value: "pinned", label: "Pinned" },
  { value: "plain", label: "Plain" },
]);

export const THEME_OPTIONS = Object.freeze([
  { value: "dark", label: "Dark" },
  { value: "light", label: "Light" },
  { value: "system", label: "System" },
]);

export const FALLBACK_STAGE_THEMES = Object.freeze([
  { id: "rain-glass", name: "Rain Glass", tagline: "what's the edit?", alignment: "center", accent: "#7aa6d4", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_240_000, gradient: "linear-gradient(155deg, #1b2838 0%, #0d131c 62%, #090c12 100%)" },
  { id: "still-water", name: "Still Water", tagline: "put it on screen.", alignment: "center", accent: "#8eb2c4", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_180_000, gradient: "linear-gradient(160deg, #18232d 0%, #0d1218 65%, #070a0e 100%)" },
  { id: "mist-pine", name: "Mist Pine", tagline: "cut starts here.", alignment: "left", accent: "#689f87", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_310_000, gradient: "linear-gradient(145deg, #132824 0%, #0c1716 62%, #080d0d 100%)" },
  { id: "silk-shadow", name: "Silk Shadow", tagline: "roll something good.", alignment: "center", accent: "#b2b8c4", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_090_000, gradient: "linear-gradient(155deg, #21242b 0%, #101216 64%, #07080a 100%)" },
  { id: "studio-glass", name: "Studio Glass", tagline: "say the vision.", alignment: "center", accent: "#6f9cc4", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_210_000, gradient: "linear-gradient(150deg, #1a2d40 0%, #0f1823 64%, #090e15 100%)" },
  { id: "concrete", name: "Concrete", tagline: "start from scratch.", alignment: "center", accent: "#a3a6ad", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_150_000, gradient: "linear-gradient(155deg, #26292e 0%, #16181c 62%, #0d0f12 100%)" },
  { id: "seascape", name: "Seascape", tagline: "what's in your head?", alignment: "center", accent: "#6d88ad", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_380_000, gradient: "linear-gradient(160deg, #192436 0%, #0e1522 65%, #090d16 100%)" },
  { id: "long-shutter", name: "Long Shutter", tagline: "make it move.", alignment: "center", accent: "#b6c2d4", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_290_000, gradient: "linear-gradient(140deg, #1f2530 0%, #11151d 60%, #080a0f 100%)" },
  { id: "monolith", name: "Monolith", tagline: "frame one.", alignment: "center", accent: "#8f9ba8", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_120_000, gradient: "linear-gradient(155deg, #23272e 0%, #14171c 64%, #0b0d11 100%)" },
  { id: "horizon", name: "Horizon", tagline: "show me the scene.", alignment: "center", accent: "#7889ab", scrim: 22, builtin: true, installed: true, easterEgg: false, sizeBytes: 1_260_000, gradient: "linear-gradient(165deg, #1b2234 0%, #101522 66%, #080a12 100%)" },
]);

export const FALLBACK_CURATED_PACKS = Object.freeze([
  { id: "tokyo-overpass", name: "Tokyo Overpass", tagline: "wet sodium overpass mist", author: "kino community", sizeBytes: 1_420_000, accent: "#6b88a8", repo: "bayshores/kino-stage-packs", tag: "v1", path: "packs/tokyo-overpass" },
  { id: "alpine-fog", name: "Alpine Fog", tagline: "quiet high-pass drift", author: "kino community", sizeBytes: 1_190_000, accent: "#7c9994", repo: "bayshores/kino-stage-packs", tag: "v1", path: "packs/alpine-fog" },
  { id: "slate-atrium", name: "Slate Atrium", tagline: "north skylight over stone", author: "kino community", sizeBytes: 1_080_000, accent: "#8d98a6", repo: "bayshores/kino-stage-packs", tag: "v1", path: "packs/slate-atrium" },
  { id: "tidal-glass", name: "Tidal Glass", tagline: "slow coastal swell in blue", author: "kino community", sizeBytes: 1_360_000, accent: "#5c85a8", repo: "bayshores/kino-stage-packs", tag: "v1", path: "packs/tidal-glass" },
]);

const GRADIENT_BY_ID = new Map(FALLBACK_STAGE_THEMES.map((item) => [item.id, item.gradient]));

/** Normalizes `settings.appearance` with safe defaults and bounds. */
export function normalizeAppearance(raw) {
  const src = raw && typeof raw === "object" ? raw : {};
  const dockIds = new Set(DOCK_LAYOUT_OPTIONS.map((item) => item.id));
  const modeIds = new Set(STAGE_MODE_OPTIONS.map((item) => item.value));
  const scrimRaw = Number(src.scrimOpacity);
  const scrimOpacity = Number.isFinite(scrimRaw) ? Math.min(70, Math.max(0, Math.round(scrimRaw))) : APPEARANCE_DEFAULTS.scrimOpacity;
  return {
    dockLayout: dockIds.has(src.dockLayout) ? src.dockLayout : APPEARANCE_DEFAULTS.dockLayout,
    stageMode: modeIds.has(src.stageMode) ? src.stageMode : APPEARANCE_DEFAULTS.stageMode,
    pinnedStageId: typeof src.pinnedStageId === "string" && src.pinnedStageId.trim() ? src.pinnedStageId.trim() : APPEARANCE_DEFAULTS.pinnedStageId,
    scrimOpacity,
    stageMotion: src.stageMotion === "still" ? "still" : "ambient",
    easterEggs: src.easterEggs !== false,
    unlockedStages: Array.isArray(src.unlockedStages) ? src.unlockedStages.filter((id) => typeof id === "string") : [],
    disabledStages: Array.isArray(src.disabledStages) ? src.disabledStages.filter((id) => typeof id === "string") : [],
  };
}

/** Reads the current theme preference: "dark", "light", or "system". */
export function readThemeChoice(storage) {
  const stored = getSetting(THEME_STORAGE_KEY, storage);
  if (THEMES.includes(stored)) return stored;
  return "system";
}

/** Applies "dark", "light", or "system" immediately without flipping layout or sending unknown settings keys. */
export function applyThemeChoice(choice, { origin = null, still = false, doc = globalThis.document, storage } = {}) {
  if (choice === "system") {
    setSetting(THEME_STORAGE_KEY, "", storage);
    const resolved = startTheme({ stored: "" });
    showTheme(resolved, doc?.documentElement);
    return resolved;
  }
  const target = choice === "light" ? "light" : "dark";
  switchTheme(target, { origin, still, doc, storage });
  return target;
}

/** Normalizes a backend `/api/stage-themes` response (array or `{ themes, curated }`). */
export function normalizeThemePayload(payload) {
  const list = Array.isArray(payload) ? payload : Array.isArray(payload?.themes) ? payload.themes : [];
  const themes = list
    .filter((entry) => entry && typeof entry.id === "string")
    .map((entry) => ({
      id: entry.id,
      name: entry.name || entry.id,
      tagline: entry.tagline || "",
      alignment: entry.alignment === "left" ? "left" : "center",
      accent: entry.accent || "#7aa6d4",
      scrim: Number.isFinite(Number(entry.scrim)) ? Number(entry.scrim) : 22,
      builtin: Boolean(entry.builtin),
      installed: entry.installed !== false,
      easterEgg: Boolean(entry.easterEgg),
      sizeBytes: Number.isFinite(Number(entry.sizeBytes)) ? Number(entry.sizeBytes) : 0,
      posterUrl: entry.posterUrl || entry.urls?.poster || (entry.files?.poster ? stageThemeAssetUrl(entry.id, entry.files.poster) : entry.poster ? stageThemeAssetUrl(entry.id, entry.poster) : stageThemeAssetUrl(entry.id, "poster.webp")),
      heroUrl: entry.heroUrl || entry.urls?.hero || (entry.files?.hero ? stageThemeAssetUrl(entry.id, entry.files.hero) : entry.hero ? stageThemeAssetUrl(entry.id, entry.hero) : stageThemeAssetUrl(entry.id, "hero.svg")),
      gradient: GRADIENT_BY_ID.get(entry.id) || `linear-gradient(155deg, ${entry.accent || "#243040"}33 0%, #0d1118 68%, #07090e 100%)`,
    }));
  const curated = Array.isArray(payload?.packs) ? payload.packs : Array.isArray(payload?.curated) ? payload.curated : null;
  return { themes, curated };
}

/** Custom inline geometric SVG mini-schematic for each of the 5 D03-family dock layouts. */
export function DockSchematic({ layoutId }) {
  return (
    <svg className="apr-dock-svg" viewBox="0 0 128 80" aria-hidden="true" focusable="false">
      <rect x="0" y="0" width="128" height="80" fill="#0d121a" />
      <rect x="8" y="8" width="26" height="6" rx="3" fill="rgba(220,232,246,0.16)" />
      <rect x="92" y="8" width="28" height="6" rx="3" fill="rgba(220,232,246,0.16)" />
      <rect x="40" y="27" width="48" height="6" rx="3" fill="rgba(232,240,250,0.22)" />
      {layoutId === "tahoe-glass" ? (
        <>
          <rect x="34" y="47" width="18" height="5" rx="2.5" fill="rgba(180,204,230,0.34)" />
          <rect x="55" y="47" width="18" height="5" rx="2.5" fill="rgba(220,232,246,0.14)" />
          <rect x="76" y="47" width="18" height="5" rx="2.5" fill="rgba(220,232,246,0.14)" />
          <rect x="16" y="56" width="96" height="16" rx="7" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.26)" strokeWidth="1" />
          <rect x="90" y="60" width="17" height="8" rx="4" fill="#6b96c4" />
        </>
      ) : layoutId === "split-islands" ? (
        <>
          <rect x="38" y="47" width="16" height="5" rx="2.5" fill="rgba(180,204,230,0.34)" />
          <rect x="57" y="47" width="16" height="5" rx="2.5" fill="rgba(220,232,246,0.14)" />
          <rect x="76" y="47" width="14" height="5" rx="2.5" fill="rgba(220,232,246,0.14)" />
          <rect x="14" y="56" width="58" height="16" rx="7" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.26)" strokeWidth="1" />
          <rect x="76" y="56" width="38" height="16" rx="7" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.26)" strokeWidth="1" />
          <rect x="94" y="60" width="15" height="8" rx="4" fill="#8298b2" />
        </>
      ) : layoutId === "two-tier-console" ? (
        <>
          <rect x="16" y="44" width="96" height="14" rx="6" fill="rgba(220,232,246,0.16)" stroke="rgba(220,232,246,0.28)" strokeWidth="1" />
          <rect x="91" y="47" width="16" height="8" rx="3.5" fill="#5e8ec2" />
          <rect x="20" y="61" width="88" height="11" rx="5" fill="rgba(220,232,246,0.1)" stroke="rgba(220,232,246,0.2)" strokeWidth="1" />
        </>
      ) : layoutId === "sculpted-cradle" ? (
        <>
          <rect x="16" y="44" width="96" height="28" rx="8" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.26)" strokeWidth="1" />
          <rect x="24" y="50" width="44" height="4" rx="2" fill="rgba(220,232,246,0.26)" />
          <rect x="24" y="61" width="22" height="5" rx="2.5" fill="rgba(220,232,246,0.16)" />
          <rect x="88" y="59" width="18" height="8" rx="3.5" fill="#6b96c4" />
        </>
      ) : (
        <>
          <rect x="110" y="24" width="10" height="32" rx="4" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.24)" strokeWidth="1" />
          <rect x="112" y="28" width="6" height="5" rx="2" fill="#8cb7e0" />
          <rect x="112" y="36" width="6" height="5" rx="2" fill="rgba(220,232,246,0.22)" />
          <rect x="112" y="44" width="6" height="5" rx="2" fill="rgba(220,232,246,0.22)" />
          <rect x="18" y="58" width="84" height="14" rx="6" fill="rgba(220,232,246,0.14)" stroke="rgba(220,232,246,0.26)" strokeWidth="1" />
          <rect x="82" y="61" width="15" height="8" rx="3.5" fill="#6b96c4" />
        </>
      )}
    </svg>
  );
}

/** Miniature live dock rendered inside the Preview card, responding immediately to layout changes. */
function MiniPreviewDock({ layoutId }) {
  if (layoutId === "split-islands") {
    return (
      <div className="apr-mini-dock-wrap" data-mini-dock={layoutId}>
        <div className="apr-mini-modes">
          <span className="apr-mini-mode-chip is-on" />
          <span className="apr-mini-mode-chip" />
          <span className="apr-mini-mode-chip" />
        </div>
        <div className="apr-mini-islands">
          <div className="apr-mini-glass apr-mini-island">
            <span className="apr-mini-prompt-line" />
          </div>
          <div className="apr-mini-glass apr-mini-island">
            <span className="apr-mini-mode-chip" />
            <span className="apr-mini-key" />
          </div>
        </div>
      </div>
    );
  }
  if (layoutId === "two-tier-console") {
    return (
      <div className="apr-mini-dock-wrap" data-mini-dock={layoutId}>
        <div className="apr-mini-tier">
          <div className="apr-mini-glass apr-mini-tier-top">
            <span className="apr-mini-prompt-line" />
            <span className="apr-mini-key" />
          </div>
          <div className="apr-mini-glass apr-mini-tier-bottom">
            <span className="apr-mini-mode-chip is-on" />
            <span className="apr-mini-mode-chip" />
            <span className="apr-mini-mode-chip" />
          </div>
        </div>
      </div>
    );
  }
  if (layoutId === "sculpted-cradle") {
    return (
      <div className="apr-mini-dock-wrap" data-mini-dock={layoutId}>
        <div className="apr-mini-glass apr-mini-cradle">
          <span className="apr-mini-prompt-line" />
          <div className="apr-mini-cradle-foot">
            <div className="apr-mini-modes">
              <span className="apr-mini-mode-chip is-on" />
              <span className="apr-mini-mode-chip" />
            </div>
            <span className="apr-mini-key" />
          </div>
        </div>
      </div>
    );
  }
  if (layoutId === "whisper-rail") {
    return (
      <div className="apr-mini-dock-wrap" data-mini-dock={layoutId}>
        <div className="apr-mini-glass apr-mini-whisper">
          <span className="apr-mini-prompt-line" />
          <span className="apr-mini-key" />
        </div>
      </div>
    );
  }
  return (
    <div className="apr-mini-dock-wrap" data-mini-dock="tahoe-glass">
      <div className="apr-mini-modes">
        <span className="apr-mini-mode-chip is-on" />
        <span className="apr-mini-mode-chip" />
        <span className="apr-mini-mode-chip" />
      </div>
      <div className="apr-mini-glass apr-mini-bar">
        <span className="apr-mini-prompt-line" />
        <span className="apr-mini-key" />
      </div>
    </div>
  );
}

/** Thumbnail image with graceful atmospheric fallback when an edition has no local webp yet. */
function PackThumbImage({ src, alt }) {
  const [failed, setFailed] = useState(false);
  useEffect(() => { setFailed(false); }, [src]);
  if (!src || failed) return null;
  return <img src={src} alt={alt} loading="lazy" onError={() => setFailed(true)} />;
}

/** Hero SVG inside Live Preview with graceful crisp typographic fallback. */
function MiniHeroArt({ src, tagline }) {
  const [failed, setFailed] = useState(false);
  useEffect(() => { setFailed(false); }, [src]);
  if (!src || failed) {
    return <span className="apr-mini-hero-text">{tagline || "what's the edit?"}</span>;
  }
  return <img className="apr-mini-hero-img" src={src} alt="" onError={() => setFailed(true)} />;
}

export function AppearanceSettings({
  settings,
  onSave,
  onThemeChange = null,
  initialThemes = null,
  initialCurated = null,
  stageThemeApi = null,
}) {
  const apiClient = stageThemeApi ?? {
    list: listStageThemes,
    registry: stageThemeRegistry,
    installFolder: installStageThemeFolder,
    installPack: installStageThemePack,
    uninstall: uninstallStageTheme,
  };
  const appearance = useMemo(() => normalizeAppearance(settings?.appearance), [settings?.appearance]);
  const [themeChoice, setThemeChoice] = useState(() => readThemeChoice());
  const [draftScrim, setDraftScrim] = useState(appearance.scrimOpacity);
  const [themes, setThemes] = useState(() => {
    if (Array.isArray(initialThemes) && initialThemes.length) return normalizeThemePayload(initialThemes).themes;
    return FALLBACK_STAGE_THEMES.map((item) => ({
      ...item,
      posterUrl: stageThemeAssetUrl(item.id, "poster.webp"),
      heroUrl: stageThemeAssetUrl(item.id, "hero.svg"),
    }));
  });
  const [curatedPacks, setCuratedPacks] = useState(() => (Array.isArray(initialCurated) ? initialCurated : FALLBACK_CURATED_PACKS));
  const [previewId, setPreviewId] = useState(appearance.pinnedStageId);
  const [previewPosterFailed, setPreviewPosterFailed] = useState(false);
  const [folderOpen, setFolderOpen] = useState(false);
  const [folderPath, setFolderPath] = useState("");
  const [browseOpen, setBrowseOpen] = useState(false);
  const [registryLoading, setRegistryLoading] = useState(false);
  const [registryNote, setRegistryNote] = useState("");
  const [busyId, setBusyId] = useState("");
  const [status, setStatus] = useState(null);
  const folderInputRef = useRef(null);

  useEffect(() => { setDraftScrim(appearance.scrimOpacity); }, [appearance.scrimOpacity]);
  useEffect(() => { setPreviewId(appearance.pinnedStageId); }, [appearance.pinnedStageId]);

  // Keep Theme selector synced if the person flips dark/light from the Topbar.
  useEffect(() => {
    const root = globalThis.document?.documentElement;
    if (!root || typeof MutationObserver === "undefined") return undefined;
    const sync = () => setThemeChoice(readThemeChoice());
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, []);

  // Load live installed packs from /api/stage-themes (keeps fallback list cleanly if backend route is absent).
  const refreshThemes = async () => {
    try {
      const payload = await apiClient.list();
      const normalized = normalizeThemePayload(payload);
      if (normalized.themes.length) setThemes(normalized.themes);
      if (normalized.curated && normalized.curated.length) setCuratedPacks(normalized.curated);
      if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
        window.dispatchEvent(new CustomEvent("kino:stage-themes-updated"));
      }
    } catch {
      /* Fallback built-in metadata stays visible without noisy errors. */
    }
  };

  useEffect(() => {
    if (Array.isArray(initialThemes)) return undefined;
    let active = true;
    apiClient.list().then((payload) => {
      if (!active) return;
      const normalized = normalizeThemePayload(payload);
      if (normalized.themes.length) setThemes(normalized.themes);
      if (normalized.curated && normalized.curated.length) setCuratedPacks(normalized.curated);
    }).catch(() => {});
    return () => { active = false; };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const visibleThemes = useMemo(
    () => themes.filter((pack) => !pack.easterEgg || appearance.unlockedStages.includes(pack.id) || pack.id === appearance.pinnedStageId),
    [themes, appearance.unlockedStages, appearance.pinnedStageId],
  );

  const previewPack = useMemo(
    () => visibleThemes.find((pack) => pack.id === previewId) ?? visibleThemes[0] ?? FALLBACK_STAGE_THEMES[0],
    [visibleThemes, previewId],
  );

  useEffect(() => { setPreviewPosterFailed(false); }, [previewPack?.posterUrl]);

  const activeLayout = useMemo(
    () => DOCK_LAYOUT_OPTIONS.find((item) => item.id === appearance.dockLayout) ?? DOCK_LAYOUT_OPTIONS[0],
    [appearance.dockLayout],
  );

  const installedIds = useMemo(() => new Set(themes.map((pack) => pack.id)), [themes]);

  const saveAppearance = (patch) => onSave?.({ appearance: patch });

  const pickTheme = (choice, event) => {
    const box = event?.currentTarget?.getBoundingClientRect?.();
    const still = Boolean(globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
    const resolved = applyThemeChoice(choice, {
      origin: box ? { x: box.left + box.width / 2, y: box.top + box.height / 2 } : null,
      still,
    });
    setThemeChoice(choice);
    onThemeChange?.(choice, resolved);
  };

  const commitScrim = (value) => {
    const next = Math.min(70, Math.max(0, Math.round(Number(value) || 0)));
    setDraftScrim(next);
    if (next !== appearance.scrimOpacity) saveAppearance({ scrimOpacity: next });
  };

  const handleInstallFolder = async (targetPath) => {
    const clean = String(targetPath ?? "").trim();
    if (!clean) {
      setStatus({ kind: "error", text: "Enter a folder path containing manifest.json." });
      return;
    }
    setBusyId("folder");
    setStatus({ kind: "info", text: "Installing pack from folder..." });
    try {
      const reply = await apiClient.installFolder(clean);
      await refreshThemes();
      const installedId = reply?.theme?.id || reply?.id || "";
      if (installedId) setPreviewId(installedId);
      setFolderPath("");
      setFolderOpen(false);
      setStatus({ kind: "info", text: reply?.theme?.name ? `Installed ${reply.theme.name}.` : "Stage pack installed." });
    } catch (error) {
      setStatus({ kind: "error", text: error?.message || "Could not install pack from that folder." });
    } finally {
      setBusyId("");
    }
  };

  const handlePickFolderClick = async () => {
    const picker = globalThis.window?.kinoDesktop?.pickStageThemeFolder;
    if (typeof picker === "function") {
      try {
        const chosen = await picker();
        if (chosen && typeof chosen === "string") {
          await handleInstallFolder(chosen);
          return;
        }
        if (chosen && typeof chosen?.path === "string" && chosen.path) {
          await handleInstallFolder(chosen.path);
          return;
        }
        if (chosen?.canceled) return;
      } catch (error) {
        setStatus({ kind: "error", text: error?.message || "Folder picker could not open. Paste a folder path below." });
      }
    }
    setFolderOpen((open) => !open);
    setTimeout(() => folderInputRef.current?.focus(), 0);
  };

  const handleToggleBrowse = async () => {
    const nextOpen = !browseOpen;
    setBrowseOpen(nextOpen);
    if (!nextOpen || Array.isArray(initialCurated) || typeof apiClient.registry !== "function") return;
    setRegistryLoading(true);
    setRegistryNote("");
    try {
      const payload = await apiClient.registry();
      if (Array.isArray(payload?.packs) && payload.packs.length) setCuratedPacks(payload.packs);
      if (payload?.error) setRegistryNote(payload.error);
    } catch {
      setRegistryNote("Showing built-in catalog offline.");
    } finally {
      setRegistryLoading(false);
    }
  };

  const handleInstallCurated = async (pack) => {
    setBusyId(`curated:${pack.id}`);
    setStatus({ kind: "info", text: `Installing ${pack.name}...` });
    try {
      await apiClient.installPack({ id: pack.id, repo: pack.repo, tag: pack.tag, path: pack.path });
      await refreshThemes();
      setPreviewId(pack.id);
      setStatus({ kind: "info", text: `Installed ${pack.name}.` });
    } catch (error) {
      setStatus({ kind: "error", text: error?.message || `Could not install ${pack.name}.` });
    } finally {
      setBusyId("");
    }
  };

  const handleUninstall = async (pack) => {
    if (pack.builtin) return;
    setBusyId(`remove:${pack.id}`);
    setStatus({ kind: "info", text: `Removing ${pack.name}...` });
    try {
      await apiClient.uninstall(pack.id);
      setThemes((prev) => prev.filter((item) => item.id !== pack.id));
      if (previewId === pack.id) setPreviewId(APPEARANCE_DEFAULTS.pinnedStageId);
      if (appearance.pinnedStageId === pack.id) saveAppearance({ pinnedStageId: APPEARANCE_DEFAULTS.pinnedStageId });
      setStatus({ kind: "info", text: `Removed ${pack.name}.` });
    } catch (error) {
      setStatus({ kind: "error", text: error?.message || `Could not remove ${pack.name}.` });
    } finally {
      setBusyId("");
    }
  };

  const handlePinEdition = (id) => {
    setPreviewId(id);
    saveAppearance({ stageMode: "pinned", pinnedStageId: id });
  };

  const isPlain = appearance.stageMode === "plain";
  const isPreviewPinned = appearance.stageMode === "pinned" && appearance.pinnedStageId === previewPack?.id;
  const sliderPct = `${Math.round((draftScrim / 70) * 100)}%`;

  return (
    <div className="apr-root" data-appearance-root>
      <div className="apr-top">
        <div className="apr-controls">
          <section className="apr-card" aria-labelledby="apr-theme-title">
            <h3 id="apr-theme-title" className="apr-card-title">Theme</h3>
            <div role="radiogroup" id="set-appearance-theme" className="apr-seg" aria-labelledby="apr-theme-title">
              {THEME_OPTIONS.map((option) => {
                const on = themeChoice === option.value;
                return (
                  <label key={option.value} className="apr-seg-opt" data-on={on ? "true" : undefined}>
                    <input
                      type="radio"
                      name="apr-theme"
                      value={option.value}
                      checked={on}
                      onChange={(event) => pickTheme(option.value, event)}
                    />
                    <span>{option.label}</span>
                  </label>
                );
              })}
            </div>
            <p className="apr-note">Your theme stays locked even when stage styles rotate.</p>
          </section>

          <section className="apr-card" aria-labelledby="apr-stage-title">
            <h3 id="apr-stage-title" className="apr-card-title">Stage background</h3>
            <div role="radiogroup" id="set-appearance-stage-mode" className="apr-seg" aria-label="Stage background mode">
              {STAGE_MODE_OPTIONS.map((option) => {
                const on = appearance.stageMode === option.value;
                return (
                  <label key={option.value} className="apr-seg-opt" data-on={on ? "true" : undefined}>
                    <input
                      type="radio"
                      name="apr-stage-mode"
                      value={option.value}
                      checked={on}
                      onChange={() => saveAppearance({ stageMode: option.value })}
                    />
                    <span>{option.label}</span>
                  </label>
                );
              })}
            </div>

            <div className="apr-slider-block">
              <label className="apr-field-label" htmlFor="set-appearance-scrim">Dark layer</label>
              <div className="apr-slider-row">
                <input
                  id="set-appearance-scrim"
                  className="apr-range"
                  type="range"
                  min={0}
                  max={70}
                  step={1}
                  value={draftScrim}
                  style={{ "--slider-pct": sliderPct }}
                  aria-label="Dark layer"
                  aria-valuetext={`${draftScrim}%`}
                  onChange={(event) => setDraftScrim(Number(event.target.value))}
                  onPointerUp={(event) => commitScrim(event.currentTarget.value)}
                  onKeyUp={(event) => commitScrim(event.currentTarget.value)}
                  onBlur={(event) => commitScrim(event.currentTarget.value)}
                />
                <span className="apr-slider-val" data-scrim-readout>{draftScrim}%</span>
              </div>
            </div>

            <div className="apr-inline-row">
              <span id="apr-motion-label" className="apr-field-label">Motion</span>
              <div role="radiogroup" id="set-appearance-motion" className="apr-seg-compact" aria-labelledby="apr-motion-label">
                {[
                  { value: "ambient", label: "Ambient loop" },
                  { value: "still", label: "Still frame" },
                ].map((option) => {
                  const on = appearance.stageMotion === option.value;
                  return (
                    <label key={option.value} className="apr-seg-opt" data-on={on ? "true" : undefined}>
                      <input
                        type="radio"
                        name="apr-stage-motion"
                        value={option.value}
                        checked={on}
                        onChange={() => saveAppearance({ stageMotion: option.value })}
                      />
                      <span>{option.label}</span>
                    </label>
                  );
                })}
              </div>
            </div>

            <div className="apr-inline-row">
              <div className="apr-inline-copy">
                <label className="apr-field-label" htmlFor="set-appearance-eggs">Easter eggs</label>
                <span className="apr-inline-sub">Unlock rare late-night and hidden stage editions</span>
              </div>
              <Switch
                id="set-appearance-eggs"
                checked={appearance.easterEggs}
                onChange={(event) => saveAppearance({ easterEggs: event.target.checked })}
              />
            </div>
          </section>

          <section className="apr-card" aria-labelledby="apr-dock-title">
            <div className="apr-card-head">
              <h3 id="apr-dock-title" className="apr-card-title">Dock layout</h3>
              <span className="apr-card-count">{activeLayout.label}</span>
            </div>
            <div role="radiogroup" id="set-appearance-dock" className="apr-dock-grid" aria-labelledby="apr-dock-title">
              {DOCK_LAYOUT_OPTIONS.map((option) => {
                const on = appearance.dockLayout === option.id;
                return (
                  <label
                    key={option.id}
                    className="apr-dock-tile"
                    data-dock-option={option.id}
                    data-on={on ? "true" : undefined}
                    title={option.detail}
                  >
                    <input
                      type="radio"
                      name="apr-dock-layout"
                      value={option.id}
                      checked={on}
                      onChange={() => saveAppearance({ dockLayout: option.id })}
                    />
                    <DockSchematic layoutId={option.id} />
                    <span className="apr-dock-name">{option.label}</span>
                  </label>
                );
              })}
            </div>
          </section>
        </div>

        <div className="apr-preview-col">
          <section className="apr-card apr-preview-card" aria-labelledby="apr-preview-title">
            <div className="apr-card-head">
              <h3 id="apr-preview-title" className="apr-card-title">Preview</h3>
              <span className={`apr-chip${isPreviewPinned ? " is-pinned" : ""}`}>
                {isPlain ? "Plain" : isPreviewPinned ? "Pinned" : appearance.stageMode === "rotate" ? "Rotating" : "Previewing"}
              </span>
            </div>

            <div
              className="apr-stage-frame"
              data-live-preview
              data-plain={isPlain ? "true" : undefined}
              data-preview-edition={previewPack?.id || ""}
              data-preview-dock={appearance.dockLayout}
              style={isPlain ? undefined : { background: previewPack?.gradient }}
            >
              {!isPlain && previewPack?.posterUrl && !previewPosterFailed ? (
                <img
                  className="apr-stage-poster"
                  src={previewPack.posterUrl}
                  alt=""
                  onError={() => setPreviewPosterFailed(true)}
                />
              ) : null}
              {!isPlain ? (
                <div
                  className="apr-stage-scrim"
                  data-preview-scrim
                  style={{ opacity: draftScrim / 100 }}
                />
              ) : null}
              <div className="apr-stage-chrome" aria-hidden="true">
                <div className="apr-mini-topbar">
                  <span className="apr-mini-pill">kino New video</span>
                  <span className="apr-mini-pill">{isPlain ? "Plain" : previewPack?.name}</span>
                </div>
                <div className="apr-mini-hero" data-align={previewPack?.alignment || "center"}>
                  {isPlain ? (
                    <span className="apr-mini-hero-text">{previewPack?.tagline || "what's the edit?"}</span>
                  ) : (
                    <MiniHeroArt src={previewPack?.heroUrl} tagline={previewPack?.tagline} />
                  )}
                </div>
                <MiniPreviewDock layoutId={appearance.dockLayout} />
                {appearance.dockLayout === "whisper-rail" ? (
                  <div className="apr-mini-rail">
                    <span className="apr-mini-rail-item is-on" />
                    <span className="apr-mini-rail-item" />
                    <span className="apr-mini-rail-item" />
                  </div>
                ) : null}
              </div>
            </div>

            <div className="apr-preview-meta">
              <div className="apr-preview-facts">
                <span className="apr-preview-name">{isPlain ? "Plain studio" : previewPack?.name}</span>
                <span className="apr-preview-sub">{activeLayout.label}</span>
                {!isPlain ? <span className="apr-preview-sub">{draftScrim}% dark layer</span> : null}
              </div>
              {!isPlain && previewPack && !isPreviewPinned ? (
                <button
                  type="button"
                  className="apr-btn"
                  onClick={() => handlePinEdition(previewPack.id)}
                >
                  Pin this edition
                </button>
              ) : null}
            </div>
          </section>
        </div>
      </div>

      <section className="apr-card apr-packs-card" aria-labelledby="apr-packs-title">
        <div className="apr-card-head">
          <div className="apr-preview-facts">
            <h3 id="apr-packs-title" className="apr-card-title">Stage packs</h3>
            <span className="apr-card-count">{visibleThemes.length} installed</span>
          </div>
          <div className="apr-packs-actions">
            <button
              type="button"
              id="apr-install-folder-btn"
              className="apr-btn"
              disabled={busyId === "folder"}
              onClick={handlePickFolderClick}
            >
              {busyId === "folder" ? "Installing..." : "Install from folder"}
            </button>
            <button
              type="button"
              id="apr-browse-packs-btn"
              className={`apr-btn${browseOpen ? " is-active" : ""}`}
              aria-expanded={browseOpen}
              onClick={handleToggleBrowse}
            >
              {browseOpen ? "Hide packs" : "Browse packs"}
            </button>
          </div>
        </div>

        {folderOpen ? (
          <form
            className="apr-folder-form"
            onSubmit={(event) => {
              event.preventDefault();
              handleInstallFolder(folderPath);
            }}
          >
            <label htmlFor="apr-folder-input" className="sr-only">Stage theme folder path</label>
            <input
              ref={folderInputRef}
              id="apr-folder-input"
              className="apr-folder-input"
              type="text"
              spellCheck={false}
              placeholder="Folder path with manifest.json (macOS, Windows, or Linux)"
              value={folderPath}
              onChange={(event) => setFolderPath(event.target.value)}
            />
            <button type="submit" className="apr-btn is-active" disabled={busyId === "folder"}>
              {busyId === "folder" ? "Installing..." : "Install"}
            </button>
            <button type="button" className="apr-btn" onClick={() => setFolderOpen(false)}>Cancel</button>
          </form>
        ) : null}

        {status ? (
          <div className={`apr-banner${status.kind === "error" ? " is-error" : ""}`} role="status">
            <span>{status.text}</span>
            <button type="button" className="apr-btn" onClick={() => setStatus(null)}>Dismiss</button>
          </div>
        ) : null}

        {browseOpen ? (
          <div className="apr-browse" aria-label="Curated community packs">
            <div className="apr-card-head">
              <span className="apr-field-label">Curated community packs</span>
              <span className="apr-card-count">
                {registryLoading ? "Refreshing catalog..." : registryNote || "No account needed"}
              </span>
            </div>
            <div className="apr-browse-grid">
              {curatedPacks.map((pack) => {
                const alreadyInstalled = installedIds.has(pack.id);
                const installing = busyId === `curated:${pack.id}`;
                return (
                  <div key={pack.id} className="apr-browse-row" data-curated-id={pack.id}>
                    <div className="apr-browse-left">
                      <span
                        className="apr-browse-swatch"
                        style={{ background: `linear-gradient(145deg, ${pack.accent || "#6b88a8"} 0%, #141922 100%)` }}
                        aria-hidden="true"
                      />
                      <div className="apr-browse-text">
                        <span className="apr-pack-name">{pack.name}</span>
                        <span className="apr-pack-tagline">{pack.tagline}</span>
                        {pack.sizeBytes > 0 ? <span className="apr-pack-size">{bytes(pack.sizeBytes)}</span> : null}
                      </div>
                    </div>
                    <button
                      type="button"
                      className={`apr-btn${alreadyInstalled ? "" : " is-active"}`}
                      disabled={installing}
                      onClick={() => handleInstallCurated(pack)}
                    >
                      {installing ? "Installing..." : alreadyInstalled ? "Update" : "Install"}
                    </button>
                  </div>
                );
              })}
            </div>
          </div>
        ) : null}

        <div className="apr-packs-grid" role="list" aria-label="Installed stage packs">
          {visibleThemes.map((pack) => {
            const isPinned = appearance.stageMode === "pinned" && appearance.pinnedStageId === pack.id;
            const isPreviewing = previewPack?.id === pack.id;
            const removing = busyId === `remove:${pack.id}`;
            return (
              <article
                key={pack.id}
                role="listitem"
                className="apr-pack-card"
                data-pack-id={pack.id}
                data-selected={isPreviewing ? "true" : undefined}
              >
                <div className="apr-pack-thumb" style={{ background: pack.gradient }}>
                  <PackThumbImage src={pack.posterUrl} alt={`${pack.name} preview`} />
                  {isPinned ? <span className="apr-chip is-pinned apr-pack-thumb-chip">Pinned</span> : null}
                </div>
                <div className="apr-pack-info">
                  <div className="apr-pack-top">
                    <span className="apr-pack-name">{pack.name}</span>
                    <span className="apr-chip">{pack.builtin ? "Built-in" : "Installed"}</span>
                  </div>
                  <span className="apr-pack-tagline">{pack.tagline}</span>
                  {pack.sizeBytes > 0 ? <span className="apr-pack-size">{bytes(pack.sizeBytes)}</span> : null}
                </div>
                <div className="apr-pack-foot">
                  <button
                    type="button"
                    className={`apr-btn${isPreviewing ? " is-active" : ""}`}
                    onClick={() => setPreviewId(pack.id)}
                  >
                    {isPreviewing ? "Previewing" : "Preview"}
                  </button>
                  <button
                    type="button"
                    className={`apr-btn${isPinned ? " is-active" : ""}`}
                    onClick={() => handlePinEdition(pack.id)}
                  >
                    {isPinned ? "Pinned" : "Pin"}
                  </button>
                  {!pack.builtin ? (
                    <button
                      type="button"
                      className="apr-btn is-danger"
                      disabled={removing}
                      onClick={() => handleUninstall(pack)}
                    >
                      {removing ? "Removing..." : "Uninstall"}
                    </button>
                  ) : null}
                </div>
              </article>
            );
          })}
        </div>
      </section>
    </div>
  );
}
