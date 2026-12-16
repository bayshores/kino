// [1] The stage pane: paused exact export PNGs, live playback via ScenePreview with smooth
// reduced-resolution light-ray handovers, cached preview segments, overlays, note pins,
// live studio activity pills, and the playback transport bar.
import React, { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Tooltip } from "./tooltip.jsx";
import { ScenePreview } from "../components/ScenePreview.jsx";
import { layerBounds } from "../layerBounds.js";
import { expandComponents } from "../../engine/linkedComponents.js";
import { calmLightAnimations } from "../../engine/effects/light.js";
import { frameUrl } from "./api.js";
import { heavyLiveEffects, heavyLiveEffectsAt, reducedLayout } from "./liveResolution.js";
import { clock, cut } from "./format.js";
import { StagePresence } from "./presence.jsx";
import { newestPresence, serverNow } from "./presence.js";
import { thumbnails } from "./thumbnails.js";
import { NO_PICK, previewPick } from "./previewPick.js";
import { PreviewVideos } from "./previewCache.jsx";
import { useGpuFallback } from "./gpuState.js";
import { boxChat, shownAgent } from "./agentView.js";
import { FirstOpenCanvas } from "./FirstOpenCanvas.jsx";
import { noteDot, noteNumber, snapNote } from "./noteSpot.js";
import { RenderDock } from "./live.jsx";
import { externalMcpSession, studioActivityOfLive } from "./studioState.js";
import { Icon, Menu, Pane, PlayTime, useShownTime } from "./panes.jsx";

const RENDER_STEP = 64;
const PAN_STEP = 40;
const FPS_COUNT_MS = 500;
const START_HOLD_MS = 400;
const VIDEO_HOLD_MS = 1500;
const HAVE_CURRENT_DATA = 2;
const PREPARE_SECONDS = 0.5;
const PREPARE_STEP = 0.1;

const videosHavePicture = (videos) => videos.every((video) => !video.getAttribute("src") || video.error || (video.readyState >= HAVE_CURRENT_DATA && !video.seeking));

function soundWords(sound) {
  if (!sound) return "";
  if (sound.mix === "loading") return "sound loading…";
  if (sound.mix === "error") return "no sound (see below)";
  return { none: "no sound in this scene", on: "sound on", starting: "sound starting…", blocked: "sound blocked", unavailable: "no sound: this browser has no Web Audio", ready: "sound ready" }[sound.state] ?? "";
}

/** True once two display frames have passed since `key` last changed (and is not null). */
function useSettled(key) {
  const [settledKey, setSettledKey] = useState(null);
  useEffect(() => {
    if (key == null) {
      setSettledKey(null);
      return undefined;
    }
    let second = 0;
    const first = requestAnimationFrame(() => { second = requestAnimationFrame(() => setSettledKey(key)); });
    return () => { cancelAnimationFrame(first); cancelAnimationFrame(second); };
  }, [key]);
  return key != null && settledKey === key;
}

/** Polls `isReady(elapsedMs)` once per RAF until true, then invokes `onDone()`. */
function useWaitForReady(active, isReady, onDone) {
  const checkRef = useRef(isReady);
  const doneRef = useRef(onDone);
  checkRef.current = isReady;
  doneRef.current = onDone;
  useEffect(() => {
    if (!active) return undefined;
    const began = performance.now();
    let frame = 0;
    const tick = (now) => {
      if (checkRef.current(now - began)) doneRef.current();
      else frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [active]);
}

/** Its children as they were the last time `hold` was false: React skips them while held. */
function Held({ hold, children }) {
  const last = useRef(children);
  if (!hold) last.current = children;
  return last.current;
}

/**
 * Smaller compositor-isolated live picture used when heavy light-ray effects play on a large
 * stage (liveResolution.js). Waits out of sight for two frames so Chromium locks its raster
 * scale at ~1280x720 before scaling up with transform.
 */
function ReducedPicture({ shown, drawn = false, layout, stageWidth, stageHeight, children }) {
  const transform = shown ? `scale(${stageWidth / layout.width}, ${stageHeight / layout.height})` : "translate(-200%, 0)";
  return (
    <div className="live-picture live-layer" style={{ width: layout.width, height: layout.height, transform }}>
      <Held hold={!shown && !drawn}>{children}</Held>
    </div>
  );
}

function sceneLayerName(scene, id) {
  const layer = scene?.layers?.find((entry) => entry.id === id);
  return layer?.name || id;
}

function stopLoading(image) {
  image.onload = image.onerror = null;
  image.removeAttribute("src");
}

function StageTransport({
  scene, playing, time, shownTime, timeStore, data, marks, overlays, overFrame,
  onKey, onSeek, onUnmark, onClearMarks, onToggleOutlines,
}) {
  const scrub = (event) => {
    const rect = event.currentTarget.getBoundingClientRect();
    onSeek?.(Math.max(0, Math.min(scene.duration, ((event.clientX - rect.left) / Math.max(1, rect.width)) * scene.duration)));
  };
  return (
    <div className="stage-transport" role="group" aria-label="Playback and view">
      <span className="transport-buttons">
        <Tooltip label="One frame back" shortcut=",">
          <button type="button" className="tb icon-button" onClick={() => onKey("frame-back")} aria-label="One frame back" aria-keyshortcuts=","><Icon name="frame-back" /></button>
        </Tooltip>
        <Tooltip label={playing ? "Pause" : "Play"} shortcut="Space">
          <button type="button" className="tb icon-button play-button" onClick={() => onKey("play")} aria-label={playing ? "Pause" : "Play"} aria-keyshortcuts="Space"><Icon name={playing ? "pause" : "play"} /></button>
        </Tooltip>
        <Tooltip label="One frame forward" shortcut=".">
          <button type="button" className="tb icon-button" onClick={() => onKey("frame-forward")} aria-label="One frame forward" aria-keyshortcuts="."><Icon name="frame-forward" /></button>
        </Tooltip>
        <span className="transport-time"><PlayTime timeStore={timeStore} playing={playing} time={time} duration={scene.duration} /></span>
      </span>
      <span className="scrub" role="slider" tabIndex={0} aria-label="Scrub" aria-valuemin={0} aria-valuemax={scene.duration} aria-valuenow={Math.round(shownTime * 100) / 100}
        aria-valuetext={`${clock(shownTime)} of ${clock(scene.duration)}`}
        onPointerDown={(event) => { if (event.button !== 0) return; event.currentTarget.setPointerCapture(event.pointerId); scrub(event); }}
        onPointerMove={(event) => { if (event.buttons & 1) scrub(event); }}
        onKeyDown={(event) => {
          const step = { ArrowRight: 0.1, ArrowLeft: -0.1 }[event.key];
          if (step === undefined) return;
          event.preventDefault(); event.stopPropagation();
          onSeek?.(Math.max(0, Math.min(scene.duration, time + step)));
        }}>
        <span className="scrub-done" style={{ transform: `scaleX(${Math.max(0, Math.min(1, shownTime / Math.max(0.001, scene.duration)))})` }} />
        {(data.agent?.notes ?? []).filter((note) => note.time != null && (!note.sceneId || note.sceneId === scene.id)).map((note) => (
          <span key={note.id} className={`scrub-note${note.status === "resolved" ? " done" : ""}`} style={{ left: `${Math.min(100, (note.time / Math.max(0.001, scene.duration)) * 100)}%` }} aria-hidden="true" />
        ))}
        {marks.filter((mark) => mark.scene === scene.id).map((mark) => {
          const at = (value) => `${Math.min(100, (value / Math.max(0.001, scene.duration)) * 100)}%`;
          return (
            <React.Fragment key={mark.id}>
              {mark.b > mark.a ? <span className={`scrub-mark-range ${mark.kind}`} style={{ left: at(mark.a), width: `calc(${at(mark.b)} - ${at(mark.a)})` }} aria-hidden="true" /> : null}
              <Tooltip label={`${mark.kind} ${mark.a === mark.b ? `${mark.b}` : `${mark.a} to ${mark.b}`} s (click removes)`} side="top">
                <button type="button" className={`scrub-mark ${mark.kind}`} aria-label={`Remove ${mark.kind} mark at ${mark.b} s`}
                  style={{ left: at(mark.b) }} onPointerDown={(event) => event.stopPropagation()} onClick={(event) => { event.stopPropagation(); onUnmark?.(mark); }} />
              </Tooltip>
            </React.Fragment>
          );
        })}
      </span>
      <span className="transport-marks" role="group" aria-label="Your marks">
        <Tooltip label="Good moment" shortcut="m">
          <button type="button" className="tb icon-button mark-chip good" onClick={() => onKey("mark-good")} aria-label="Good moment" aria-keyshortcuts="m"><Icon name="mark-good" /></button>
        </Tooltip>
        <Tooltip label="Bad moment" shortcut="M">
          <button type="button" className="tb icon-button mark-chip bad" onClick={() => onKey("mark-bad")} aria-label="Bad moment" aria-keyshortcuts="Shift+M"><Icon name="mark-bad" /></button>
        </Tooltip>
        <Tooltip label="Comment on frame" shortcut="n">
          <button type="button" className="tb icon-button mark-chip note" onClick={() => onKey("note")} aria-label="Comment on frame" aria-keyshortcuts="n"><Icon name="note" /></button>
        </Tooltip>
        {marks.length ? (
          <Tooltip label="Clear marks and viewing">
            <button type="button" className="tb icon-button mark-clear" onClick={() => onClearMarks?.()} aria-label="Clear my marks and viewing"><Icon name="close" /></button>
          </Tooltip>
        ) : null}
      </span>
      <span className="transport-view" role="group" aria-label="On the frame" style={overFrame}>
        <Tooltip label="Safe area guides" shortcut="s" side="top">
          <button type="button" className="tb" aria-pressed={Boolean(overlays.safe)} onClick={() => onKey("safe")} aria-keyshortcuts="s"><Icon name="safe" />safe</button>
        </Tooltip>
        <Tooltip label="Composition grid" shortcut="g" side="top">
          <button type="button" className="tb" aria-pressed={Boolean(overlays.grid)} onClick={() => onKey("grid")} aria-keyshortcuts="g"><Icon name="grid" />grid</button>
        </Tooltip>
        <Tooltip label={overlays.findings || overlays.marks ? "Hide check and agent boxes" : "Show check and agent boxes"} shortcut="b" side="top">
          <button type="button" className="tb boxes-button" aria-pressed={Boolean(overlays.findings || overlays.marks)} onClick={onToggleOutlines} aria-keyshortcuts="b">
            <Icon name="boxes" />boxes</button>
        </Tooltip>
      </span>
    </div>
  );
}

/**
 * The stage: exact server-rendered PNG frame when paused; live ScenePreview + audio mix when
 * playing, with smooth video/light-ray handovers, overlays, note pins, and FirstOpenCanvas when empty.
 */
export const StagePane = memo(function StagePane({
  data, scene, time, rev, checkpoint, full, playing, fps, overlays, findings, selectedLayer, onPin, onFrameShown,
  timeStore, fontVersion, sound, onSoundOn, still, onToggleOutlines, onKey, onScene, onZoomPane, onNow, phone, onSeek,
  need = null, draft = null, previewList = null, soundTime = null, marks = [], onUnmark, onClearMarks,
  onChat, onChatStop, dragging = false, stagedMedia = [], initialPrompt = "", onInitialPromptConsumed,
  onAttachFiles, onRemoveMedia, onOpenMcpSettings, onChangeVideoSpec, onOpenProject,
  stageOffstage = false, onStageEditionChange, onUnlockStage, ...pane
}) {
  const wrapRef = useRef(null);
  const labelRef = useRef(null);
  const gpu = useGpuFallback();
  const [box, setBox] = useState({ width: 0, height: 0 });
  const [shown, setShown] = useState(null);
  const [failed, setFailed] = useState("");
  const loading = useRef(null);
  const [drag, setDrag] = useState(null);
  const [sceneMenuOpen, setSceneMenuOpen] = useState(false);
  const [zoomMenuOpen, setZoomMenuOpen] = useState(false);
  const toolbarMenuOpen = sceneMenuOpen || zoomMenuOpen;

  // Live Studio Activity overlay with single timeout wake on expiry (zero idle CPU).
  const [lingerTick, setLingerTick] = useState(0);
  const stageNow = serverNow(data.live);
  const externalMcp = useMemo(
    () => externalMcpSession(data, shownAgent(data, stageNow), stageNow),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [data, lingerTick],
  );
  const activePresence = useMemo(() => {
    const entries = Object.values(data.live?.latest ?? {});
    return entries.find((entry) => entry?.phase === "start") ?? newestPresence(data.live);
  }, [data.live]);
  const liveActivity = useMemo(
    () => (checkpoint ? null : studioActivityOfLive({
      presence: activePresence,
      chat: boxChat(data),
      recording: data.recording,
      renders: data.renders,
      projectId: data.projectId,
      isExternalMcp: externalMcp.active,
      now: stageNow,
      document: data.record?.document ?? null,
      codes: data.agent?.codes ?? null,
    })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [checkpoint, activePresence, data.chat, data.chatNew, data.projectId, data.recording, data.renders, data.record?.document, data.agent?.codes, externalMcp.active, lingerTick],
  );
  useEffect(() => {
    if (!Number.isFinite(liveActivity?.expiresAt)) return undefined;
    const wait = Math.max(0, liveActivity.expiresAt - serverNow(data.live)) + 15;
    const timer = setTimeout(() => setLingerTick((count) => count + 1), wait);
    return () => clearTimeout(timer);
  }, [liveActivity?.expiresAt, data.live]);
  const [pillActivity, setPillActivity] = useState(liveActivity);
  useEffect(() => {
    if (liveActivity) { setPillActivity(liveActivity); return undefined; }
    if (still) { setPillActivity(null); return undefined; }
    const timer = setTimeout(() => setPillActivity(null), 180);
    return () => clearTimeout(timer);
  }, [liveActivity, still]);

  // Tactile 420 ms frame-land pulse whenever an agent edit advances the open project's revision.
  const prevRevRef = useRef({ projectId: data.projectId, rev });
  const [landRev, setLandRev] = useState(null);
  useEffect(() => {
    const prev = prevRevRef.current;
    prevRevRef.current = { projectId: data.projectId, rev };
    if (still || checkpoint || !data.projectId || prev.projectId !== data.projectId) return undefined;
    if (!Number.isFinite(prev.rev) || !Number.isFinite(rev) || rev <= prev.rev) return undefined;
    setLandRev(rev);
    const timer = setTimeout(() => setLandRev((cur) => (cur === rev ? null : cur)), 450);
    return () => clearTimeout(timer);
  }, [data.projectId, rev, checkpoint, still]);

  const [zoom, setZoom] = useState("fit");
  const clockTime = useShownTime(timeStore, playing, time);
  const pick = scene && previewList ? previewPick(previewList, { projectId: data.projectId, sceneId: scene.id, rev, time: clockTime }) : NO_PICK;
  const [covered, setCovered] = useState(false);
  if (covered && !playing) setCovered(false);
  const cached = covered && Boolean(pick.show);
  const liveTime = cached ? pick.liveAt : clockTime;
  const livePlaying = playing && !cached;
  const [afterPlay, setAfterPlay] = useState(false);
  const live = Boolean(scene) && (playing || afterPlay);

  const onScreen = useRef(clockTime);
  const [measured, setMeasured] = useState(null);
  useEffect(() => {
    if (!playing) { setMeasured(null); return undefined; }
    setAfterPlay(true);
    const started = performance.now();
    const shownAt = [];
    let last = onScreen.current;
    let frame = 0;
    const check = (now) => {
      if (onScreen.current !== last) { last = onScreen.current; shownAt.push(now); }
      frame = requestAnimationFrame(check);
    };
    frame = requestAnimationFrame(check);
    const timer = setInterval(() => {
      const now = performance.now();
      while (shownAt.length && now - shownAt[0] >= 1000) shownAt.shift();
      const span = Math.min(1000, now - started);
      setMeasured(Math.min(fps, Math.round((shownAt.length * 1000) / span)));
    }, FPS_COUNT_MS);
    return () => { cancelAnimationFrame(frame); clearInterval(timer); };
  }, [playing, fps]);

  const playingRef = useRef(playing);
  playingRef.current = playing;
  useEffect(() => {
    const element = wrapRef.current;
    const label = labelRef.current;
    if (!element) return undefined;
    const measure = (entries = []) => {
      const width = element.clientWidth;
      const height = Math.max(0, element.clientHeight - (label?.offsetHeight ?? 0));
      if (width === 0 && height === 0) return;
      const update = () => setBox((old) => (old.width === width && old.height === height ? old : { width, height }));
      if (playingRef.current && entries.some((entry) => entry.target === element) && !label?.offsetHeight) flushSync(update);
      else update();
    };
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    if (label) observer.observe(label);
    return () => observer.disconnect();
  }, []);

  const fits = Boolean(scene) && zoom === "fit" && box.height > 0;
  useEffect(() => {
    const grid = wrapRef.current?.closest(".panes.screening");
    if (!grid || !fits) return undefined;
    grid.style.setProperty("--well-h", `${box.height}px`);
    return () => grid.style.removeProperty("--well-h");
  }, [fits, box.height]);

  const aspect = scene ? scene.width / scene.height : 16 / 9;
  const displayWidth = Math.max(0, zoom === "fit" ? Math.min(box.width, box.height * aspect) : (scene?.width ?? 0) * zoom);
  const displayHeight = displayWidth / aspect;
  const ratio = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  const draftWidth = Math.max(RENDER_STEP, Math.min(1920, Math.ceil((displayWidth * ratio) / RENDER_STEP) * RENDER_STEP));
  const width = scene ? (full ? Math.min(1920, scene.width) : Math.min(draftWidth, Math.min(1920, scene.width))) : 0;
  const height = scene ? Math.round((width * scene.height) / scene.width) : 0;
  const frameTime = Math.round(time * fps) / fps;
  const wanted = scene && data.projectId && displayWidth > 0 ? frameUrl({ projectId: data.projectId, sceneId: scene.id, time: frameTime, width, rev }) : null;

  useEffect(() => {
    if (loading.current && loading.current.url !== wanted) {
      stopLoading(loading.current.image);
      loading.current = null;
    }
    if (!wanted || wanted === shown || playing) { if (!loading.current) thumbnails.stage({ waiting: false }); return; }
    if (loading.current) return;
    const image = new Image();
    loading.current = { url: wanted, image };
    thumbnails.stage({ waiting: true });
    const done = () => { if (loading.current?.image === image) { loading.current = null; thumbnails.stage({ waiting: false, ready: true }); } };
    image.onload = () => {
      const show = () => { if (loading.current?.image !== image) return; done(); setShown(wanted); setFailed(""); onFrameShown?.(wanted); };
      image.decode().then(show, show);
    };
    image.onerror = () => { done(); setFailed("This frame could not be rendered."); };
    image.src = wanted;
  }, [wanted, shown, playing, onFrameShown]);
  useEffect(() => { thumbnails.stage({ playing }); }, [playing]);
  useEffect(() => () => {
    if (loading.current) stopLoading(loading.current.image);
    loading.current = null;
    thumbnails.stage({ waiting: false });
  }, []);
  useEffect(() => {
    if (!playing && afterPlay && (wanted === shown || failed || !wanted)) setAfterPlay(false);
  }, [playing, afterPlay, wanted, shown, failed]);

  const sceneLayers = useMemo(() => {
    if (!scene) return [];
    try { return expandComponents(data.record.document, scene.id).layers; }
    catch { return []; }
  }, [scene, data.record?.document]);
  const calmed = Boolean(still) && sceneLayers.some((layer) => calmLightAnimations(layer.animations) !== layer.animations);
  const heavy = useMemo(() => {
    try { return heavyLiveEffects(sceneLayers, { calmLight: Boolean(still) }); }
    catch { return []; }
  }, [sceneLayers, still]);
  const layout = live && heavy.length > 0 ? reducedLayout({ width: displayWidth * ratio, height: displayHeight * ratio, aspect, ratio }) : null;
  const layoutKey = layout ? `${layout.deviceWidth}×${layout.deviceHeight}@${ratio}` : null;
  const settled = useSettled(layoutKey);
  let heavyNow = [];
  if (layout) {
    try { heavyNow = heavyLiveEffectsAt(sceneLayers, clockTime, { calmLight: Boolean(still) }); }
    catch { heavyNow = []; }
  }
  const needsReduced = heavyNow.length > 0;
  const reduced = settled && needsReduced;
  const readying = playing && needsReduced && !settled;
  const skipPrewarm = useMemo(() => (layout ? (at) => {
    try { return heavyLiveEffectsAt(sceneLayers, at, { calmLight: Boolean(still) }).length > 0; }
    catch { return false; }
  } : undefined), [Boolean(layout), sceneLayers, still]);

  const exactShown = Boolean(shown) && shown === wanted && !failed;
  const hasVideo = sceneLayers.some((layer) => layer.type === "video");

  // Seamless handover for document edits while playing a scene with video.
  const liveDocument = data.record?.document;
  const [livePictures, setLivePictures] = useState({ shown: liveDocument, next: null, key: 0 });
  if (livePictures.shown !== liveDocument && livePictures.next !== liveDocument) {
    const keeps = live && hasVideo && Boolean(livePictures.shown?.scenes?.some((entry) => entry.id === scene?.id));
    setLivePictures(keeps ? { ...livePictures, next: liveDocument } : { shown: liveDocument, next: null, key: livePictures.key });
  }
  const nextRef = useRef(null);
  useWaitForReady(
    Boolean(livePictures.next),
    (waited) => {
      const videos = [...(nextRef.current?.querySelectorAll("video") ?? [])];
      return (videos.length && videosHavePicture(videos)) || waited >= VIDEO_HOLD_MS;
    },
    () => setLivePictures((value) => (value.next ? { shown: value.next, next: null, key: value.key + 1 } : value)),
  );
  if (!live && livePictures.next) setLivePictures({ shown: livePictures.next, next: null, key: livePictures.key });
  const beforeScene = livePictures.next ? livePictures.shown.scenes.find((entry) => entry.id === scene?.id) ?? scene : scene;

  // Start hold: keep exact paused frame over live video/rays until first frame decodes.
  const [hold, setHold] = useState(false);
  const [holdFor, setHoldFor] = useState(playing);
  if (holdFor !== playing) {
    setHoldFor(playing);
    setHold(playing && exactShown && (needsReduced || hasVideo));
  }
  const holding = hold && playing;
  const pictureReady = useRef(false);
  pictureReady.current = !needsReduced || settled;
  useWaitForReady(
    holding,
    (waited) => {
      const loaded = videosHavePicture([...(wrapRef.current?.querySelectorAll(".stage-live video") ?? [])]);
      return (pictureReady.current || waited >= START_HOLD_MS) && (loaded || waited >= VIDEO_HOLD_MS);
    },
    () => setHold(false),
  );

  // Handover when leaving reduced-resolution light rays back to full resolution with video.
  const fullRef = useRef(null);
  const lastSmall = useRef(null);
  if (reduced) lastSmall.current = { key: layoutKey, layout, sceneId: scene?.id };
  const [handover, setHandover] = useState(null);
  const [wasReduced, setWasReduced] = useState(reduced);
  if (wasReduced !== reduced) {
    setWasReduced(reduced);
    setHandover(!reduced && playing && !needsReduced && hasVideo ? lastSmall.current : null);
  }
  const handing = handover && playing && !reduced && handover.sceneId === scene?.id && (layoutKey == null || layoutKey === handover.key) ? handover : null;
  useWaitForReady(
    Boolean(handing),
    (waited) => videosHavePicture([...(fullRef.current?.querySelectorAll("video") ?? [])]) || waited >= START_HOLD_MS,
    () => setHandover(null),
  );

  const small = layout ?? handing?.layout ?? null;
  const smallKey = layoutKey ?? handing?.key ?? null;
  const smallShown = reduced || Boolean(handing);
  let prepare = false;
  if (layout && !needsReduced && hasVideo) {
    try {
      for (let ahead = PREPARE_STEP; ahead <= PREPARE_SECONDS + 1e-6 && !prepare; ahead += PREPARE_STEP)
        prepare = heavyLiveEffectsAt(sceneLayers, clockTime + ahead, { calmLight: Boolean(still) }).length > 0;
    } catch { prepare = false; }
  }
  const shownTime = holding ? time : clockTime;
  useLayoutEffect(() => { onScreen.current = shownTime; }, [shownTime]);

  const scale = scene ? displayWidth / scene.width : 1;
  const toScene = (event) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const drawn = scene && rect.width > 0 ? rect.width / scene.width : scale;
    return { x: Math.round((event.clientX - rect.left) / drawn), y: Math.round((event.clientY - rect.top) / drawn) };
  };
  const boxStyle = (area) => ({ left: area.x * scale, top: area.y * scale, width: Math.max(2, area.width * scale), height: Math.max(2, area.height * scale) });
  const boundsCache = new Map();
  const layerBox = (layerIds) => {
    if (!scene || !layerIds?.length) return null;
    try {
      const found = layerBounds(data.record.document, scene, layerIds, shownTime, { cache: boundsCache });
      return found ? { x: found.x + scene.width / 2, y: found.y + scene.height / 2, width: found.width, height: found.height } : null;
    } catch { return null; }
  };
  const pointingArea = selectedLayer ? layerBox([selectedLayer]) : null;
  const pins = (data.agent?.notes ?? []).filter((note) => note.status !== "resolved" && note.area && (!note.sceneId || note.sceneId === scene?.id) &&
    (note.time == null || Math.abs(note.time - shownTime) < 0.75));
  const drafting = draft && draft.onStage && (!draft.sceneId || draft.sceneId === scene?.id) ? draft : null;
  const draftDot = drafting ? noteDot(drafting) : null;
  const dotStyle = (dot) => ({ left: dot.x * scale, top: dot.y * scale });
  const margin = scene ? Math.round(Math.min(scene.width, scene.height) * 0.05) : 0;

  const smallFor = heavyNow.length ? heavyNow : heavy;
  const smallNote = smallShown ? `drawn at ${small.deviceWidth}×${small.deviceHeight}` : "";
  const liveLabel = (note) => [cached ? "cached" : "live", `${measured ?? "…"}/${fps}fps`, note, `rev ${rev}`, soundWords(sound), calmed ? "light bursts calmed (reduced motion)" : ""].filter(Boolean).join(" · ");
  const label = !scene ? "" : playing
    ? liveLabel(smallNote && `${smallNote} while playing${smallFor.length ? ` (${smallFor.join(", ")})` : ""}`)
    : `preview ${width}×${height} · ${fps}fps · ${full ? "full" : "draft"} · rev ${rev}${checkpoint ? ` · ${checkpoint} checkpoint` : ""} · exact frame`;
  const facts = !scene ? "" : playing ? liveLabel(smallNote) : label.replace(/^preview /, "").replace(/ · exact frame$/, "");
  const scenes = data.record?.document?.scenes ?? [];
  const sceneName = scene ? cut(scene.name || scene.id, 24) : "";
  const hasMenu = Boolean(scene) && scenes.length > 1;
  const zooms = [{ value: "fit", label: "Fit" }, ...[0.25, 0.5, 1, 2].map((value) => ({ value, label: `${value * 100}%` }))];
  const zoomLabel = zooms.find((entry) => entry.value === zoom)?.label ?? "Fit";
  const scrolls = Boolean(scene) && zoom !== "fit";
  const pan = (event) => {
    const step = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    if (!step || event.target !== event.currentTarget) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.scrollBy({ left: step[0] * PAN_STEP, top: step[1] * PAN_STEP });
  };
  const overFrame = scene && zoom === "fit" && displayWidth > 0 ? { "--frame-w": `${displayWidth}px` } : undefined;
  const toolbar = scene ? (
    <div className={`stage-toolbar${toolbarMenuOpen ? " menu-open" : ""}`} style={overFrame}>
      {hasMenu ? <Menu id="scene-menu" label={sceneName} ariaLabel={`Scene: ${sceneName}`} listLabel="Scenes" title="Show another scene" shortcut="{ }"
        value={scene.id} options={scenes.map((entry) => ({ value: entry.id, label: cut(entry.name || entry.id, 24) }))} onPick={onScene} onOpenChange={setSceneMenuOpen} className="scene-menu" />
        : <span className="scene-name">{sceneName}</span>}
      <span className="stage-label" title={label}>{String(facts).split(" · ").map((fact, index) => (
        <React.Fragment key={index}>{index > 0 ? " " : null}<span>{fact}</span></React.Fragment>
      ))}</span>
      {checkpoint ? (
        <Tooltip label="Back to now" shortcut="Esc">
          <button type="button" className="tb tb-box" aria-label={`Back to now from the ${checkpoint} checkpoint (Esc)`}
            onClick={(event) => {
              event.currentTarget.closest("section.pane")?.focus();
              onNow();
            }}>now</button>
        </Tooltip>
      ) : null}
      {gpu.software ? (
        <Tooltip label="GPU process quit; kino draws on CPU until restarted">
          <button type="button" className="tb tb-box gpu-chip" onClick={gpu.restart}
            aria-label="kino is drawing on the CPU after a GPU problem, which is slow. Restart kino">CPU drawing, restart</button>
        </Tooltip>
      ) : null}
      <span className="toolbar-gap" />
      <Menu id="stage-zoom" label={zoomLabel.toLowerCase()} ariaLabel={`Stage zoom: ${zoomLabel}`} listLabel="Stage zoom"
        title="Zoom frame (fit or 25 to 200%)" value={zoom} options={zooms} onPick={setZoom} onOpenChange={setZoomMenuOpen} className="zoom-menu stage-zoom" />
      {phone ? null : (
        <Tooltip label={pane.zoomed ? "Restore panes" : "Fill window with stage"} shortcut={pane.zoomed ? "_" : "+"}>
          <button type="button" className="tb icon-button" aria-pressed={Boolean(pane.zoomed)} onClick={onZoomPane}
            aria-label={pane.zoomed ? "Restore the panes" : "Fill the window with the stage"} aria-keyshortcuts={pane.zoomed ? "_" : "+"}><Icon name={pane.zoomed ? "restore" : "expand"} /></button>
        </Tooltip>
      )}
    </div>
  ) : null;

  return (
    <Pane {...pane} number={1} name="stage" className={`p-stage${need ? " needs" : ""}`} labelId="pane-1-title" facts={null} title={null}>
      {toolbar}
      <div className="stage-well">
        <span className="corner tl" aria-hidden="true" /><span className="corner tr" aria-hidden="true" /><span className="corner bl" aria-hidden="true" /><span className="corner br" aria-hidden="true" />
        {need && scene ? <span className="stage-mode" aria-hidden="true">▶ preview</span> : null}
        <div className={`stage-wrap${scrolls ? " scrolls" : ""}`} ref={wrapRef} style={{ "--stage-aspect": aspect }}
          {...(scrolls ? { tabIndex: 0, role: "region", "aria-label": `The frame at ${zoomLabel}: the arrow keys scroll it`, onKeyDown: pan } : {})}>
          <div className="stage-group" style={scene ? { width: displayWidth } : undefined}>
            {!scene ? (
              <FirstOpenCanvas
                data={data}
                connected={Boolean(data?.agents?.length)}
                still={still}
                dragging={dragging}
                stagedMedia={stagedMedia}
                initialPrompt={initialPrompt}
                onInitialPromptConsumed={onInitialPromptConsumed}
                onAttachFiles={onAttachFiles}
                onRemoveMedia={onRemoveMedia}
                onOpenMcpSettings={onOpenMcpSettings}
                onChangeVideoSpec={onChangeVideoSpec}
                onOpenProject={onOpenProject}
                offstage={stageOffstage}
                onStageEditionChange={onStageEditionChange}
                onUnlockStage={onUnlockStage}
                onSend={onChat}
                onStop={onChatStop}
              />
            ) : (
              <div className="stage" style={{ width: displayWidth, height: displayHeight }}
                role="img" aria-label={`${label}. Click something to write a note about it, or drag a box.`}
                onPointerDown={(event) => { if (event.button !== 0) return; event.currentTarget.setPointerCapture(event.pointerId); const at = toScene(event); setDrag({ from: at, to: at }); }}
                onPointerMove={(event) => { if (drag) setDrag({ ...drag, to: toScene(event) }); }}
                onPointerUp={(event) => {
                  if (!drag) return;
                  const to = toScene(event);
                  const x = Math.max(0, Math.min(drag.from.x, to.x)), y = Math.max(0, Math.min(drag.from.y, to.y));
                  const area = { x, y, width: Math.max(1, Math.abs(to.x - drag.from.x)), height: Math.max(1, Math.abs(to.y - drag.from.y)) };
                  setDrag(null);
                  if (area.width < 4 && area.height < 4) {
                    const snap = snapNote(data.record?.document, scene, drag.from, shownTime);
                    onPin(snap.area, { layer: snap.layerId, point: snap.point });
                  } else onPin(area, { point: { x: Math.round(area.x + area.width / 2), y: Math.round(area.y + area.height / 2) } });
                }}>
                {(!live || holding) && shown ? <img src={shown} alt="" draggable={false} className={holding ? "holding" : undefined} /> : null}
                {live && !reduced && !(holding && needsReduced) ? (
                  <div className="stage-live" aria-hidden="true" ref={fullRef}>
                    {livePictures.next ? (
                      <div key={livePictures.key + 1} className="live-picture getting-ready" ref={nextRef}>
                        <Held hold={false}>
                          <ScenePreview document={livePictures.next} scene={scene} time={liveTime} design={false} playing={livePlaying} fontVersion={fontVersion} audio="external" calmLight={Boolean(still)} skipPrewarm={skipPrewarm} />
                        </Held>
                      </div>
                    ) : null}
                    <div key={livePictures.key} className={`live-picture${livePictures.next ? " before-edit" : ""}`}>
                      <Held hold={readying}>
                        <ScenePreview document={livePictures.next ? livePictures.shown : data.record.document} scene={beforeScene} time={liveTime} design={false} playing={livePlaying} fontVersion={fontVersion} audio="external" calmLight={Boolean(still)} skipPrewarm={skipPrewarm} />
                      </Held>
                    </div>
                  </div>
                ) : null}
                {small ? (
                  <div className="stage-live" aria-hidden="true">
                    <ReducedPicture key={smallKey} shown={smallShown} drawn={prepare} layout={small} stageWidth={displayWidth} stageHeight={displayHeight}>
                      <ScenePreview document={data.record.document} scene={scene} time={liveTime} design={false} playing={livePlaying} fontVersion={fontVersion} audio="external" calmLight={Boolean(still)} />
                    </ReducedPicture>
                  </div>
                ) : null}
                {previewList ? <PreviewVideos pick={pick} time={clockTime} soundTime={soundTime} playing={playing} onCover={setCovered} /> : null}
                <div className="overlay" aria-hidden="true">
                  {overlays.grid ? <div className="grid-lines" style={{ backgroundSize: `${displayWidth / 12}px ${displayHeight / 6}px` }} /> : null}
                  {overlays.safe ? <div className="safe-area" style={boxStyle({ x: margin, y: margin, width: scene.width - margin * 2, height: scene.height - margin * 2 })} /> : null}
                  {overlays.findings ? findings.map((finding, index) => {
                    const area = layerBox([finding.layerId]);
                    return area ? <div key={index} className={`finding-box ${finding.severity}`} style={boxStyle(area)} title={finding.text} /> : null;
                  }) : null}
                  {pointingArea ? <div className="pointing-box" style={boxStyle(pointingArea)} /> : null}
                  {checkpoint ? null : <StagePresence live={data.live} sceneId={scene.id} scenes={scenes} layerBox={layerBox} boxStyle={boxStyle} still={still} playing={playing} marks={overlays.marks !== false} hold={Boolean(data.hold?.on)} externalMcp={externalMcp} />}
                  {pins.map((note) => (
                    <React.Fragment key={note.id}>
                      {note.area.width > 1 || note.area.height > 1 ? <div className="note-area" style={boxStyle(note.area)} /> : null}
                      <div className="note-pin" style={dotStyle(noteDot(note))} title={note.text}>{noteNumber(note.id)}</div>
                    </React.Fragment>
                  ))}
                  {drafting?.area && (drafting.area.width > 1 || drafting.area.height > 1) ? (
                    <div className="note-area drafting" style={boxStyle(drafting.area)}>
                      {drafting.layer ? <span className="note-layer">{sceneLayerName(scene, drafting.layer)}</span> : null}
                    </div>
                  ) : null}
                  {draftDot ? <div className="note-pin drafting" style={dotStyle(draftDot)} /> : null}
                  {drag ? <div className="drag-box" style={boxStyle({ x: Math.min(drag.from.x, drag.to.x), y: Math.min(drag.from.y, drag.to.y), width: Math.abs(drag.to.x - drag.from.x), height: Math.abs(drag.to.y - drag.from.y) })} /> : null}
                </div>
                {liveActivity?.active ? (
                  <div className={`stage-work-sweep${still ? " still" : ""}`} aria-hidden="true">
                    <span className="stage-work-sweep-bar" />
                  </div>
                ) : null}
                {pillActivity || (!playing && wanted && wanted !== shown && !failed) ? (
                  <div className="stage-corner-br">
                    {pillActivity ? (
                      <div className="stage-work-pill-anchor" aria-hidden="true">
                        <div className={`stage-work-pill${pillActivity.settled ? " is-settled" : ""}${!liveActivity ? " is-leaving" : ""}${still ? " still" : ""}`} data-studio={pillActivity.id}>
                          {pillActivity.source === "mcp" ? <span className="stage-work-mcp">MCP</span> : null}
                          <span className="stage-work-tag">{pillActivity.tag}</span>
                          <span className="stage-work-text">{pillActivity.headline}</span>
                        </div>
                      </div>
                    ) : null}
                    {!playing && wanted && wanted !== shown && !failed ? <span className="rendering" role="status">Rendering</span> : null}
                  </div>
                ) : null}
                {landRev != null ? <div key={`land-${landRev}`} className="stage-land-pulse" aria-hidden="true" /> : null}
                {!phone ? <RenderDock data={data} still={still} /> : null}
              </div>
            )}
            <div ref={labelRef}>
              {failed || (scene && sound?.mix === "error") ? (
                <p className="stage-notes">
                  {failed ? <span className="err" role="alert">{failed}</span> : null}
                  {scene && sound?.mix === "error" ? <span className="err">{sound.error}</span> : null}
                </p>
              ) : null}
              {playing && sound?.state === "blocked" ? (
                <p className="sound-blocked" role="alert">
                  <span className="warn">{sound.blocked}</span>
                  <button type="button" className="tb tb-box" onClick={onSoundOn}>turn sound on</button>
                </p>
              ) : null}
            </div>
          </div>
        </div>
      </div>
      {scene ? (
        <StageTransport
          scene={scene}
          playing={playing}
          time={time}
          shownTime={shownTime}
          timeStore={timeStore}
          data={data}
          marks={marks}
          overlays={overlays}
          overFrame={overFrame}
          onKey={onKey}
          onSeek={onSeek}
          onUnmark={onUnmark}
          onClearMarks={onClearMarks}
          onToggleOutlines={onToggleOutlines}
        />
      ) : null}
    </Pane>
  );
});
