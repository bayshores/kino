// Real-time 3D sculptural 35mm chrome Mobius film loop matching scripts/icon-art.py.
// Lazy-loads Three.js inside useEffect with clean fallback to kino-loop.png, continuous
// sprocket travel along the endless Mobius ribbon, 1-bounce chrome self-reflection,
// dual-theme studio lighting (dark obsidian and light editorial negative-fill), and
// strict 0-RAF / 0-CPU pausing when hidden, offscreen, still, or reduced motion.
import React, { useEffect, useRef, useState } from "react";
import "./chromeLoop3D.css";
import kinoLoopUrl from "./kino-loop.png";
import { readDocumentHidden } from "./useDocumentHidden.js";
import { BASE_RX, BASE_RY, BASE_RZ, buildMobiusGeometry, CAMERA_FOV, CAMERA_Z } from "./chromeLoopGeometry.js";
import { buildSoftboxFrames, buildStudioEnvironment, createChromeMaterial } from "./chromeLoopShader.js";

function readIsLightTheme() {
  if (typeof document === "undefined") return false;
  return document.documentElement?.dataset?.theme === "light";
}

function readReducedMotion() {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * Real-time sculptural 35mm chrome Mobius centerpiece for First-Open.
 * Renders inside a <div className="chrome-loop-3d"> filling 100% of its parent.
 */
export function ChromeLoop3D({
  still = false,
  hidden = false,
  active = false,
  running = false,
  dragging = false,
  pointerRef = null,
}) {
  const containerRef = useRef(null);
  const canvasRef = useRef(null);
  const [ready, setReady] = useState(false);

  // Live props synced into a ref so the RAF loop reads them with zero React re-renders.
  const propsRef = useRef({ still, hidden, active, running, dragging, pointerRef });
  propsRef.current = { still, hidden, active, running, dragging, pointerRef };

  // Callback ref allowing prop-change effect to wake or render one frame on state updates.
  const syncLoopRef = useRef(null);

  useEffect(() => {
    syncLoopRef.current?.();
  }, [still, hidden, active, running, dragging]);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    if (!container || !canvas || typeof window === "undefined") return undefined;

    let disposed = false;
    let rafId = 0;
    let inView = true;
    let docHidden = readDocumentHidden();
    let reducedMotion = readReducedMotion();
    let isLight = readIsLightTheme();
    let contextLost = false;
    let width = 0;
    let height = 0;

    let renderer = null;
    let geometry = null;
    let material = null;
    let pmremGenerator = null;
    let pmremDark = null;
    let pmremLight = null;
    let resizeObserver = null;
    let intersectionObserver = null;
    let themeObserver = null;
    let mediaQuery = null;

    let onVisibilityChange = null;
    let onMotionChange = null;
    let onContextLost = null;
    let onContextRestored = null;

    const cleanup = () => {
      disposed = true;
      syncLoopRef.current = null;
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      resizeObserver?.disconnect();
      intersectionObserver?.disconnect();
      themeObserver?.disconnect();
      if (onVisibilityChange && typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      if (mediaQuery && onMotionChange) {
        if (typeof mediaQuery.removeEventListener === "function") {
          mediaQuery.removeEventListener("change", onMotionChange);
        } else if (typeof mediaQuery.removeListener === "function") {
          mediaQuery.removeListener(onMotionChange);
        }
      }
      if (onContextLost) canvas.removeEventListener("webglcontextlost", onContextLost);
      if (onContextRestored) canvas.removeEventListener("webglcontextrestored", onContextRestored);

      geometry?.dispose();
      material?.dispose();
      pmremDark?.dispose();
      pmremLight?.dispose();
      pmremGenerator?.dispose();
      renderer?.dispose();
    };

    import("three")
      .then((THREE) => {
        if (disposed) return;

        try {
          renderer = new THREE.WebGLRenderer({
            canvas,
            alpha: true,
            antialias: true,
            powerPreference: "low-power",
            depth: true,
            stencil: false,
          });
        } catch {
          setReady(false);
          return;
        }

        if (!renderer.getContext()) {
          renderer.dispose();
          renderer = null;
          setReady(false);
          return;
        }

        renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
        renderer.setClearColor(0x000000, 0);
        renderer.toneMapping = THREE.ACESFilmicToneMapping;
        renderer.toneMappingExposure = 1.08;
        renderer.outputColorSpace = THREE.SRGBColorSpace;

        const scene = new THREE.Scene();
        const camera = new THREE.PerspectiveCamera(CAMERA_FOV, 1, 0.5, 60);
        camera.position.set(0, 0, CAMERA_Z);
        camera.lookAt(0, 0, 0);

        const softboxes = buildSoftboxFrames(THREE);
        pmremGenerator = new THREE.PMREMGenerator(renderer);
        pmremGenerator.compileEquirectangularShader();
        pmremDark = buildStudioEnvironment(THREE, pmremGenerator, softboxes, false);
        pmremLight = buildStudioEnvironment(THREE, pmremGenerator, softboxes, true);

        const currentEnv = () => (isLight ? pmremLight.texture : pmremDark.texture);
        scene.environment = currentEnv();

        // Blender Z-up world (-Y toward camera) mapped cleanly into Three.js Y-up (+Z toward camera).
        const worldGroup = new THREE.Group();
        worldGroup.rotation.x = -Math.PI * 0.5;
        worldGroup.position.set(-0.24, 0.08, 0);
        scene.add(worldGroup);

        const poseGroup = new THREE.Group();
        worldGroup.add(poseGroup);

        const baseEuler = new THREE.Euler(BASE_RX, BASE_RY, BASE_RZ, "ZYX");
        const baseQuat = new THREE.Quaternion().setFromEuler(baseEuler);

        geometry = buildMobiusGeometry(THREE);
        const created = createChromeMaterial(THREE, softboxes, currentEnv(), isLight);
        material = created.material;
        const uniforms = created.uniforms;

        const mesh = new THREE.Mesh(geometry, material);
        poseGroup.add(mesh);

        // Reusable scratch objects (zero per-frame heap allocations).
        const turnQuat = new THREE.Quaternion();
        const tiltQuat = new THREE.Quaternion();
        const orbitQuat = new THREE.Quaternion();
        const localTwistQuat = new THREE.Quaternion();
        const eulerScratch = new THREE.Euler(0, 0, 0, "ZYX");
        const zAxis = new THREE.Vector3(0, 0, 1);
        const invStripMatrix = new THREE.Matrix4();
        const blenderCameraPos = new THREE.Vector3(0.24, -CAMERA_Z, -0.08);

        let elapsed = 0;
        let sprocketPhase = 0;
        let pointerX = 0;
        let pointerY = 0;
        let runningMix = propsRef.current.running ? 1 : 0;
        let activeMix = propsRef.current.active ? 1 : 0;
        let dragMix = propsRef.current.dragging ? 1 : 0;
        let lastNow = 0;
        let hasRendered = false;

        const syncSize = () => {
          const rect = container.getBoundingClientRect();
          const nextW = Math.max(0, Math.round(rect.width));
          const nextH = Math.max(0, Math.round(rect.height));
          if (nextW === width && nextH === height) return false;
          width = nextW;
          height = nextH;
          if (width > 0 && height > 0) {
            renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
            renderer.setSize(width, height, false);
            camera.aspect = width / height;
            camera.updateProjectionMatrix();
            return true;
          }
          return false;
        };

        const renderFrame = (dt, isStaticFrame) => {
          if (disposed || contextLost || width <= 0 || height <= 0) return;

          const { active: isActive, running: isRunning, dragging: isDragging, pointerRef: pRef } = propsRef.current;

          if (isStaticFrame) {
            runningMix = isRunning ? 1 : 0;
            activeMix = isActive ? 1 : 0;
            dragMix = isDragging ? 1 : 0;
            pointerX = 0;
            pointerY = 0;
          } else {
            const damp = (rate) => 1 - Math.exp(-dt * rate);
            runningMix += ((isRunning ? 1 : 0) - runningMix) * damp(4.5);
            activeMix += ((isActive ? 1 : 0) - activeMix) * damp(6.0);
            dragMix += ((isDragging ? 1 : 0) - dragMix) * damp(6.0);

            const rawP = pRef?.current;
            const targetPx = Number.isFinite(rawP?.x) ? Math.max(-1, Math.min(1, rawP.x)) : 0;
            const targetPy = Number.isFinite(rawP?.y) ? Math.max(-1, Math.min(1, rawP.y)) : 0;
            const ptrRate = isActive ? 7.5 : 5.0;
            pointerX += (targetPx - pointerX) * damp(ptrRate);
            pointerY += (targetPy - pointerY) * damp(ptrRate);

            elapsed += dt;
            const feedSpeed = (1.65 + activeMix * 0.35) * (1 + runningMix * 0.82);
            sprocketPhase = (sprocketPhase + dt * feedSpeed) % 64;
          }

          const twistAngle = isStaticFrame ? 0 : elapsed * (0.18 + runningMix * 0.09);
          const yawOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.46) * 0.26;
          const pitchOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.31 + 0.6) * 0.13;
          const rollOsc = isStaticFrame ? 0 : Math.sin(elapsed * 0.23) * 0.07;

          const ptrBoost = 1 + activeMix * 0.22;
          const tiltZ = pointerX * 0.24 * ptrBoost;
          const tiltX = -pointerY * 0.18 * ptrBoost - dragMix * 0.16;

          localTwistQuat.setFromAxisAngle(zAxis, twistAngle);
          eulerScratch.set(pitchOsc, rollOsc, yawOsc, "ZYX");
          orbitQuat.setFromEuler(eulerScratch);
          eulerScratch.set(tiltX, 0, tiltZ, "ZYX");
          tiltQuat.setFromEuler(eulerScratch);

          turnQuat.copy(tiltQuat).multiply(orbitQuat).multiply(baseQuat).multiply(localTwistQuat);
          mesh.quaternion.copy(turnQuat);

          const scale = 1 + activeMix * 0.025 + dragMix * 0.035;
          mesh.scale.setScalar(scale);
          mesh.updateMatrix();

          uniforms.uPhase.value = isStaticFrame ? 0 : sprocketPhase;
          uniforms.uThemeLight.value = isLight ? 1 : 0;
          uniforms.uRunningGlow.value = runningMix;
          uniforms.uStripToBlender.value.copy(mesh.matrix);
          uniforms.uStripNormalToBlender.value.getNormalMatrix(mesh.matrix);
          invStripMatrix.copy(mesh.matrix).invert();
          uniforms.uLocalCameraPos.value.copy(blenderCameraPos).applyMatrix4(invStripMatrix);

          renderer.render(scene, camera);

          if (!hasRendered) {
            hasRendered = true;
            setReady(true);
          }
        };

        const isStaticMode = () => Boolean(propsRef.current.still) || reducedMotion;
        const isPaused = () => Boolean(propsRef.current.hidden) || docHidden || !inView || contextLost || width <= 0 || height <= 0;

        const stopLoop = () => {
          if (rafId) {
            cancelAnimationFrame(rafId);
            rafId = 0;
          }
        };

        const tick = (now) => {
          rafId = 0;
          if (disposed || isPaused() || isStaticMode()) return;
          const rawDt = lastNow ? (now - lastNow) * 0.001 : 1 / 60;
          lastNow = now;
          const dt = Math.max(0, Math.min(rawDt, 0.05));
          renderFrame(dt, false);
          if (!disposed && !isPaused() && !isStaticMode()) {
            rafId = requestAnimationFrame(tick);
          }
        };

        const syncLoop = (forceSingleFrame = false) => {
          if (disposed) return;
          if (isPaused()) {
            stopLoop();
            lastNow = 0;
            return;
          }
          if (isStaticMode()) {
            stopLoop();
            lastNow = 0;
            renderFrame(0, true);
            return;
          }
          if (forceSingleFrame) {
            renderFrame(0, false);
          }
          if (!rafId) {
            lastNow = 0;
            rafId = requestAnimationFrame(tick);
          }
        };

        syncLoopRef.current = () => syncLoop(true);

        const applyTheme = () => {
          const nextLight = readIsLightTheme();
          if (nextLight === isLight) return;
          isLight = nextLight;
          const env = currentEnv();
          scene.environment = env;
          material.envMap = env;
          material.needsUpdate = false;
          if (!isPaused()) renderFrame(0, isStaticMode());
        };

        syncSize();
        if (typeof ResizeObserver === "function") {
          resizeObserver = new ResizeObserver(() => {
            if (syncSize()) syncLoop(true);
          });
          resizeObserver.observe(container);
        }

        if (typeof IntersectionObserver === "function") {
          intersectionObserver = new IntersectionObserver(
            (entries) => {
              const entry = entries[entries.length - 1];
              inView = Boolean(entry?.isIntersecting);
              syncLoop(false);
            },
            { threshold: 0.01 },
          );
          intersectionObserver.observe(container);
        }

        if (typeof MutationObserver === "function" && typeof document !== "undefined" && document.documentElement) {
          themeObserver = new MutationObserver(applyTheme);
          themeObserver.observe(document.documentElement, {
            attributes: true,
            attributeFilter: ["data-theme"],
          });
        }

        onVisibilityChange = () => {
          docHidden = readDocumentHidden();
          syncLoop(false);
        };
        if (typeof document !== "undefined") {
          document.addEventListener("visibilitychange", onVisibilityChange);
        }

        if (typeof window.matchMedia === "function") {
          mediaQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
          onMotionChange = (event) => {
            reducedMotion = Boolean(event.matches);
            syncLoop(true);
          };
          if (typeof mediaQuery.addEventListener === "function") {
            mediaQuery.addEventListener("change", onMotionChange);
          } else if (typeof mediaQuery.addListener === "function") {
            mediaQuery.addListener(onMotionChange);
          }
        }

        onContextLost = (event) => {
          event.preventDefault();
          contextLost = true;
          stopLoop();
          setReady(false);
        };
        onContextRestored = () => {
          contextLost = false;
          hasRendered = false;
          syncLoop(true);
        };
        canvas.addEventListener("webglcontextlost", onContextLost);
        canvas.addEventListener("webglcontextrestored", onContextRestored);

        if (!isPaused()) {
          renderFrame(0, isStaticMode());
        }
        syncLoop(false);
      })
      .catch(() => {
        if (!disposed) setReady(false);
      });

    return cleanup;
  }, []);

  const rootClass = `chrome-loop-3d${ready ? " is-ready" : ""}`;
  return (
    <div
      ref={containerRef}
      className={rootClass}
      data-chrome-state={ready ? (still ? "still" : hidden ? "paused" : "live") : "fallback"}
      aria-hidden="true"
    >
      <img
        className="chrome-loop-3d-fallback"
        src={kinoLoopUrl}
        width={220}
        height={220}
        alt=""
        draggable={false}
      />
      <canvas ref={canvasRef} className="chrome-loop-3d-canvas" />
    </div>
  );
}
