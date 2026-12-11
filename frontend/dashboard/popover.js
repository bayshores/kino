// Shared portaled popover positioning, dismissal, and roving menu keyboard navigation.
// Used by Menu (panes.jsx), ProjectSwitcher (Topbar.jsx), and PromptBox popovers (promptBox.jsx)
// so every dropdown clamps to the viewport, flips cleanly above or below, and closes on outside
// clicks, trigger scroll, Escape, resize, or window blur.
import { useEffect, useLayoutEffect, useState } from "react";

const MENU_ITEM_SELECTOR = '[role="menuitem"], [role="menuitemradio"]';

/** Returns the portal host inside the dashboard so popovers inherit theme tokens and escape clipping. */
export function portalRootFor(element) {
  if (typeof document === "undefined") return null;
  return element?.closest?.(".dash") ?? document.querySelector(".dash") ?? document.body;
}

/**
 * Anchors a portaled popover to its trigger button with two-phase layout measurement
 * (hidden on first frame, snapped into exact viewport bounds before paint so there is no flash).
 */
export function useAnchoredPopover({
  open,
  triggerRef,
  menuRef,
  onClose,
  prefer = "below",
  gap = 4,
  edge = 8,
  edgeX = edge,
  minWidth = 0,
  autoFocusItem = false,
}) {
  const [place, setPlace] = useState(null);

  useLayoutEffect(() => {
    if (!open) {
      setPlace(null);
      return;
    }
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const widthFloor = Math.max(rect.width, minWidth);
    const left = Math.max(edgeX, Math.min(rect.left, window.innerWidth - Math.max(widthFloor, 80) - edgeX));
    const preferAbove = prefer === "above";
    setPlace({
      left,
      ...(minWidth ? { minWidth: widthFloor } : {}),
      ...(preferAbove
        ? { bottom: Math.max(edge, window.innerHeight - rect.top + gap) }
        : { top: rect.bottom + gap }),
      opacity: 0,
      sized: false,
      above: preferAbove,
    });
  }, [open, triggerRef, prefer, gap, edge, edgeX, minWidth]);

  useLayoutEffect(() => {
    if (!open || !place || place.sized || !menuRef.current || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const menuWidth = Math.ceil(menuRef.current.offsetWidth);
    const menuHeight = Math.ceil(menuRef.current.scrollHeight + 2);
    const roomBelow = window.innerHeight - rect.bottom - gap - edge;
    const roomAbove = rect.top - gap - edge;
    const above = prefer === "above"
      ? (menuHeight <= roomAbove || roomAbove >= roomBelow)
      : !(menuHeight <= roomBelow || roomBelow >= roomAbove);
    const left = Math.max(edgeX, Math.min(Math.round(rect.left), window.innerWidth - menuWidth - edgeX));
    const maxHeight = Math.max(40, Math.floor(above ? roomAbove : roomBelow));
    const widthFloor = Math.max(rect.width, minWidth);
    setPlace({
      sized: true,
      above,
      left,
      maxHeight,
      ...(minWidth ? { minWidth: widthFloor } : {}),
      ...(above
        ? { bottom: Math.max(edge, Math.round(window.innerHeight - rect.top + gap)) }
        : { top: Math.max(edge, Math.round(rect.bottom + gap)) }),
    });
  }, [open, place, menuRef, triggerRef, prefer, gap, edge, edgeX, minWidth]);

  const placed = Boolean(open && place?.sized);

  useEffect(() => {
    if (!open) return undefined;
    if (autoFocusItem && placed) {
      const items = [...(menuRef.current?.querySelectorAll(MENU_ITEM_SELECTOR) ?? [])];
      (items.find((item) => item.getAttribute("aria-checked") === "true") ?? items[0])?.focus();
    }
    const initial = triggerRef.current?.getBoundingClientRect();
    const onPointerDown = (event) => {
      if (!menuRef.current?.contains(event.target) && !triggerRef.current?.contains(event.target)) {
        onClose(false);
      }
    };
    const onEscape = (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose(true);
      }
    };
    const onScroll = (event) => {
      if (menuRef.current?.contains(event.target)) return;
      const nowRect = triggerRef.current?.getBoundingClientRect();
      if (!initial || !nowRect || Math.abs(nowRect.left - initial.left) > 1 || Math.abs(nowRect.top - initial.top) > 1) {
        onClose(false);
      }
    };
    const shut = () => onClose(false);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onEscape, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", shut);
    window.addEventListener("blur", shut);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onEscape, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", shut);
      window.removeEventListener("blur", shut);
    };
  }, [open, placed, autoFocusItem, menuRef, triggerRef, onClose]);

  if (!open || !place) return null;
  const style = {
    left: place.left,
    ...(place.top !== undefined ? { top: place.top } : {}),
    ...(place.bottom !== undefined ? { bottom: place.bottom } : {}),
    ...(place.minWidth !== undefined ? { minWidth: place.minWidth } : {}),
    ...(place.maxHeight !== undefined ? { maxHeight: place.maxHeight } : {}),
    ...(place.opacity !== undefined ? { opacity: place.opacity } : {}),
  };
  return { style, above: place.above, below: !place.above, placed };
}

/**
 * Roving keyboard navigation for portaled menus: ArrowDown, ArrowUp, Home, End, Escape, Tab.
 * Resolves the menu container from `event.currentTarget` so callers never read ref.current during render.
 * When `stopAll` is true, every key press stops propagation so dashboard shortcuts stay quiet.
 */
export function handleMenuKeyDown(onClose, { stopAll = false, tabRefocus = stopAll } = {}) {
  return (event) => {
    if (stopAll) event.stopPropagation();
    const menuEl = event.currentTarget;
    const items = [...(menuEl?.querySelectorAll?.(MENU_ITEM_SELECTOR) ?? [])];
    const at = items.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[event.key];
    if (to !== undefined && items.length) {
      event.preventDefault();
      event.stopPropagation();
      items[(to + items.length) % items.length]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose(true);
    } else if (event.key === "Tab") {
      onClose(tabRefocus);
    }
  };
}
