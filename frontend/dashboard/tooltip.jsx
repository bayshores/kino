// Unified styled tooltip primitive for kino's dashboard: Bricolage Grotesque label + optional
// DM Mono keyboard shortcut cap, rendered via portal with 4-edge viewport clamping on frame 1.
import React, { cloneElement, isValidElement, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

const HOVER_DELAY_MS = 240;

/**
 * Clamps a floating tooltip or hover card inside all four viewport edges.
 * `anchor`: { left, top, width, height } in viewport px.
 * `tip`: { width, height } in px.
 * `viewport`: { width, height } in px.
 * `align`: "center" (default, for button tooltips) or "start" (for pointer hover cards).
 * Returns { left, top, side: "top" | "bottom" }.
 */
export function clampTooltipRect({
  anchor,
  tip,
  viewport,
  bounds = null,
  margin = 8,
  gap = 6,
  preferred = "bottom",
  align = "center",
}) {
  const vw = Math.max(0, Number(viewport?.width) || 0);
  const vh = Math.max(0, Number(viewport?.height) || 0);
  const boundLeft = bounds && Number.isFinite(bounds.left) ? bounds.left : 0;
  const boundRight = bounds && Number.isFinite(bounds.right) ? bounds.right : vw;
  const minX = Math.max(margin, boundLeft + margin);
  const maxRight = Math.min(vw - margin, boundRight - margin);
  const tw = Math.max(0, Number(tip?.width) || 0);
  const th = Math.max(0, Number(tip?.height) || 0);
  const al = Number(anchor?.left) || 0;
  const at = Number(anchor?.top) || 0;
  const aw = Math.max(0, Number(anchor?.width) || 0);
  const ah = Math.max(0, Number(anchor?.height) || 0);

  const rawLeft = align === "start" ? al : al + aw / 2 - tw / 2;
  const maxLeft = Math.max(margin, maxRight - tw);
  const clampedMinX = Math.min(minX, maxLeft);
  const left = Math.round(Math.max(clampedMinX, Math.min(rawLeft, maxLeft)));

  const aboveTop = at - gap - th;
  const belowTop = at + ah + gap;
  const roomAbove = at - gap - margin;
  const roomBelow = vh - (at + ah + gap) - margin;

  let side = preferred === "top" ? "top" : "bottom";
  if (side === "bottom") {
    if (th > roomBelow && roomAbove > roomBelow) side = "top";
  } else if (th > roomAbove && roomBelow > roomAbove) {
    side = "bottom";
  }

  const rawTop = side === "top" ? aboveTop : belowTop;
  const maxTop = Math.max(margin, vh - margin - th);
  const top = Math.round(Math.max(margin, Math.min(rawTop, maxTop)));
  return { left, top, side };
}

function setRef(ref, value) {
  if (!ref) return;
  if (typeof ref === "function") ref(value);
  else ref.current = value;
}

/**
 * Wraps one interactive child element and displays a portal tooltip on hover (~240 ms delay)
 * or immediately on keyboard focus (:focus-visible). Preserves existing handlers and refs.
 */
export function Tooltip({ label, shortcut = "", side = "bottom", disabled = false, children }) {
  const id = useId();
  const anchorRef = useRef(null);
  const tipRef = useRef(null);
  const timerRef = useRef(null);
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState(null);

  const clearTimer = () => {
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => () => clearTimer(), []);
  useEffect(() => {
    if (disabled || !label) {
      clearTimer();
      setOpen(false);
    }
  }, [disabled, label]);

  useLayoutEffect(() => {
    if (!open || !anchorRef.current || !tipRef.current) {
      setPos(null);
      return;
    }
    const anchor = anchorRef.current.getBoundingClientRect();
    const tip = tipRef.current.getBoundingClientRect();
    const stagePane = anchorRef.current.closest?.(".p-stage");
    const stageContainer = stagePane
      ? (anchorRef.current.closest?.(".stage-toolbar, .transport-view")
        ? (stagePane.querySelector(".stage") ?? stagePane.querySelector(".stage-well") ?? stagePane)
        : (stagePane.querySelector(".stage-well") ?? stagePane))
      : null;
    const stageRect = stageContainer?.getBoundingClientRect?.();
    const bounds = stageRect && stageRect.width > 0
      ? { left: Math.max(0, stageRect.left), right: Math.min(window.innerWidth, stageRect.right) }
      : null;
    setPos(clampTooltipRect({
      anchor: { left: anchor.left, top: anchor.top, width: anchor.width, height: anchor.height },
      tip: { width: tip.width, height: tip.height },
      viewport: { width: window.innerWidth, height: window.innerHeight },
      bounds,
      preferred: side,
    }));
  }, [open, label, shortcut, side]);

  useEffect(() => {
    if (!open) return undefined;
    const hide = () => { clearTimer(); setOpen(false); };
    const onKey = (event) => { if (event.key === "Escape") hide(); };
    window.addEventListener("scroll", hide, true);
    window.addEventListener("resize", hide);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("resize", hide);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  if (!isValidElement(children)) return children;
  const active = Boolean(label) && !disabled;

  const showSoon = () => {
    if (!active) return;
    clearTimer();
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      setOpen(true);
    }, HOVER_DELAY_MS);
  };
  const showNow = () => {
    if (!active) return;
    clearTimer();
    setOpen(true);
  };
  const hideNow = () => {
    clearTimer();
    setOpen(false);
  };

  const childProps = children.props ?? {};
  const existingDescribedBy = childProps["aria-describedby"];
  const describedBy = active && open ? [existingDescribedBy, id].filter(Boolean).join(" ") : existingDescribedBy;
  const childRef = children.ref;

  const trigger = cloneElement(children, {
    ref: (node) => {
      anchorRef.current = node;
      setRef(childRef, node);
    },
    "aria-describedby": describedBy || undefined,
    onPointerEnter: (event) => {
      childProps.onPointerEnter?.(event);
      if (active && event.pointerType !== "touch") showSoon();
    },
    onPointerLeave: (event) => {
      childProps.onPointerLeave?.(event);
      hideNow();
    },
    onPointerDown: (event) => {
      childProps.onPointerDown?.(event);
      hideNow();
    },
    onFocus: (event) => {
      childProps.onFocus?.(event);
      if (active && event.currentTarget?.matches?.(":focus-visible")) showNow();
    },
    onBlur: (event) => {
      childProps.onBlur?.(event);
      hideNow();
    },
  });

  const root = anchorRef.current?.closest?.(".dash") ?? (typeof document === "undefined" ? null : document.body);
  const style = pos
    ? { left: pos.left, top: pos.top }
    : { left: -9999, top: -9999, visibility: "hidden" };

  return (
    <>
      {trigger}
      {active && open && root ? createPortal(
        <div ref={tipRef} id={id} role="tooltip" data-side={pos?.side ?? side} className={`kino-tip${pos ? " is-shown" : ""}`} style={style}>
          <span className="kino-tip-label">{label}</span>
          {shortcut ? <kbd className="kino-tip-key">{shortcut}</kbd> : null}
        </div>,
        root,
      ) : null}
    </>
  );
}
