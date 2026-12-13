// Full-bleed ambient stage backdrop for kino's First-Open / New Video screen.
// Renders the active Stage Theme's Blender loop.mp4 or poster.webp with GPU-only crossfade,
// configurable Dark layer scrim (0 to 70%), subtle pointer parallax (<= 10px), and plain-surface
// fallback. Immediately pauses video decode when hidden, still, or under prefers-reduced-motion.
import React, { useEffect, useRef, useState } from "react";

const MAX_PARALLAX_PX = 10;
const CROSSFADE_MS = 480;

/** Clamp Dark layer scrim opacity percentage to the Appearance setting range (0..70). */
export function clampScrimOpacity(value, fallback = 22) {
  const num = Number(value);
  if (!Number.isFinite(num)) return Math.max(0, Math.min(70, Math.round(fallback)));
  return Math.max(0, Math.min(70, Math.round(num)));
}

/** True only when live video decode should be active for the stage backdrop. */
export function shouldPlayStageVideo({
  stageMode = "rotate",
  stageMotion = "ambient",
  still = false,
  hidden = false,
  reducedMotion = false,
  videoUrl = "",
} = {}) {
  if (stageMode === "plain") return false;
  if (stageMotion === "still") return false;
  if (still || hidden || reducedMotion) return false;
  return Boolean(videoUrl);
}

/** Pure GPU transform string for subtle pointer parallax (clamped to <= 10px). */
export function computeParallaxTransform(nx = 0, ny = 0, enabled = true) {
  if (!enabled) return "translate3d(0px, 0px, 0)";
  const clampedX = Math.max(-1, Math.min(1, Number(nx) || 0));
  const clampedY = Math.max(-1, Math.min(1, Number(ny) || 0));
  const tx = Math.round(clampedX * -MAX_PARALLAX_PX * 10) / 10;
  const ty = Math.round(clampedY * -MAX_PARALLAX_PX * 10) / 10;
  return `translate3d(${tx}px, ${ty}px, 0) scale(1.03)`;
}

function BackdropMediaLayer({
  edition,
  canPlayVideo,
  paused,
  fadingOut = false,
}) {
  const videoRef = useRef(null);
  const [posterFailed, setPosterFailed] = useState(false);
  const [videoFailed, setVideoFailed] = useState(false);
  const [videoReady, setVideoReady] = useState(false);

  const editionId = edition?.id ?? "";
  const videoUrl = edition?.videoUrl ?? "";
  const posterUrl = edition?.posterUrl ?? "";
  const accent = edition?.accent ?? "#74a9e8";

  useEffect(() => {
    setPosterFailed(false);
    setVideoFailed(false);
    setVideoReady(false);
  }, [editionId, videoUrl, posterUrl]);

  const showVideo = canPlayVideo && !fadingOut && !videoFailed && Boolean(videoUrl);

  // Immediately pause video whenever hidden, still, reduced motion, or document.hidden fires.
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return undefined;

    const syncPlayback = () => {
      const docHidden = typeof document !== "undefined" && (document.hidden === true || document.visibilityState === "hidden");
      if (paused || !showVideo || docHidden) {
        try { video.pause(); } catch {}
      } else {
        try {
          const playResult = video.play();
          if (playResult && typeof playResult.catch === "function") playResult.catch(() => {});
        } catch {}
      }
    };

    syncPlayback();
    if (typeof document !== "undefined" && document.addEventListener) {
      document.addEventListener("visibilitychange", syncPlayback);
      return () => {
        document.removeEventListener("visibilitychange", syncPlayback);
        try { video.pause(); } catch {}
      };
    }
    return () => {
      try { video.pause(); } catch {}
    };
  }, [paused, showVideo, videoUrl]);

  const showPoster = Boolean(posterUrl) && !posterFailed;

  return (
    <div
      className={`stage-backdrop-layer${fadingOut ? " is-exiting" : " is-active"}${videoReady ? " has-video" : ""}`}
      data-stage-edition={editionId}
      style={{ "--stage-tint": accent }}
    >
      <div className="stage-ambient-wash" />
      {showPoster ? (
        <img
          className="stage-poster-img"
          src={posterUrl}
          alt=""
          draggable={false}
          decoding="async"
          onError={() => setPosterFailed(true)}
        />
      ) : null}
      {showVideo ? (
        <video
          ref={videoRef}
          className="stage-loop-video"
          src={videoUrl}
          poster={showPoster ? posterUrl : undefined}
          autoPlay
          loop
          muted
          playsInline
          preload="metadata"
          disablePictureInPicture
          disableRemotePlayback
          onCanPlay={() => setVideoReady(true)}
          onError={() => setVideoFailed(true)}
        />
      ) : null}
    </div>
  );
}

/**
 * Ambient Stage Backdrop: renders Blender loop.mp4 or poster.webp with Dark layer scrim,
 * smooth crossfade between editions, and zero-CPU pause when hidden/still/reduced-motion.
 */
export function StageBackdrop({
  edition = null,
  stageMode = "rotate",
  stageMotion = "ambient",
  scrimOpacity = 22,
  still = false,
  hidden = false,
  reducedMotion = false,
  parallaxRef = null,
}) {
  const isPlain = stageMode === "plain" || !edition;
  const clampedScrim = clampScrimOpacity(scrimOpacity, edition?.scrim != null ? Math.round(edition.scrim * 100) : 22);
  const canPlayVideo = shouldPlayStageVideo({
    stageMode,
    stageMotion,
    still,
    hidden,
    reducedMotion,
    videoUrl: edition?.videoUrl ?? "",
  });
  const paused = !canPlayVideo;

  const [previous, setPrevious] = useState(null);
  const lastEditionRef = useRef(edition);

  useEffect(() => {
    const prev = lastEditionRef.current;
    lastEditionRef.current = edition;
    if (isPlain || still || reducedMotion || !prev || !edition || prev.id === edition.id) {
      setPrevious(null);
      return undefined;
    }
    setPrevious(prev);
    const timer = setTimeout(() => setPrevious(null), CROSSFADE_MS);
    return () => clearTimeout(timer);
  }, [edition?.id, isPlain, still, reducedMotion]);

  if (isPlain) {
    return (
      <div className="stage-backdrop is-plain" data-stage-mode="plain" aria-hidden="true">
        <div className="stage-plain-surface" />
      </div>
    );
  }

  return (
    <div
      className={`stage-backdrop${paused ? " is-paused" : ""}${still || reducedMotion ? " is-still" : ""}`}
      data-stage-mode={stageMode}
      data-stage-id={edition.id}
      aria-hidden="true"
    >
      <div className="stage-parallax-plane" ref={parallaxRef}>
        {previous ? (
          <BackdropMediaLayer
            key={`prev-${previous.id}`}
            edition={previous}
            canPlayVideo={false}
            paused
            fadingOut
          />
        ) : null}
        <BackdropMediaLayer
          key={`cur-${edition.id}`}
          edition={edition}
          canPlayVideo={canPlayVideo}
          paused={paused}
        />
      </div>
      <div
        className="stage-scrim"
        style={{ "--stage-scrim": (clampedScrim / 100).toFixed(2) }}
      />
      <div className="stage-vignette" />
    </div>
  );
}
