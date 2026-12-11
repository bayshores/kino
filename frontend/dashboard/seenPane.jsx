// [3] What the agent saw: film strip of looked-at frames and full-size viewer.
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ResolveImage } from "./resolve.jsx";
import { seenUrl } from "./api.js";
import { ago, baseName, clock, imageKind, imageTokens, tokens } from "./format.js";
import { seenImages } from "./state.js";
import { Icon, Pane } from "./panes.jsx";

/**
 * Where a look's picture is: its scene and time, read from the call's summary ("frame S1 @0.5s
 * 480px", "zoom L3 @1.2s crop ..."). A sheet, strip or compare has none.
 */
export function lookMoment(call, doc, codes = {}) {
  const match = /^(frame|zoom) (\S+) @(\d+(?:\.\d+)?)s\b/.exec(call?.summary ?? "");
  if (!match) return null;
  const [, mode, ref, at] = match;
  const id = Object.keys(codes).find((key) => codes[key] === ref) ?? ref;
  const scenes = doc?.scenes ?? [];
  const scene = mode === "frame" ? scenes.find((entry) => entry.id === id) : scenes.find((entry) => (entry.layers ?? []).some((layer) => layer.id === id));
  return { mode, time: Number(at), sceneId: scene?.id ?? null };
}

/** The kind of look a picture came from (frame, zoom, sheet, strip ...), for its caption. */
export function lookMode(call) {
  let input = call?.input;
  if (typeof input === "string") { try { input = JSON.parse(input); } catch { input = null; } }
  if (typeof input?.mode === "string" && input.mode) return input.mode;
  return ((call?.summary ?? "").split(" ")[0] || call?.verb || "").replace(/:$/, "");
}

const CARD_PITCH = 92;
const STRIP_PAD = 6;
const STRIP_FADE = 16;

function keepCardInView(strip, item) {
  const left = item.offsetLeft - STRIP_PAD;
  const most = Math.max(0, strip.scrollWidth - strip.clientWidth);
  if (left < strip.scrollLeft) strip.scrollLeft = Math.max(0, left);
  else if (item.offsetLeft + item.offsetWidth + STRIP_FADE > strip.scrollLeft + strip.clientWidth) {
    strip.scrollLeft = Math.min(most, Math.ceil((item.offsetLeft + item.offsetWidth + STRIP_FADE - strip.clientWidth) / CARD_PITCH) * CARD_PITCH);
  }
}

/**
 * Pictures the agent looked at, as a film strip (oldest left, newest right).
 * Picking one selects it and seeks the stage when it depicts a single moment.
 */
export function SeenPane({ data, cursor, enlarged, onEnlarge, onSelect, still, bare = false, ...pane }) {
  const images = seenImages(data);
  const [sizes, setSizes] = useState({});
  const stripRef = useRef(null);
  const leftRef = useRef(null);
  const rightRef = useRef(null);
  const handing = useRef(false);
  const rest = useRef(0);
  const [ends, setEnds] = useState({ start: true, end: true });
  const doc = data.record?.document;
  const codes = data.agent?.codes ?? {};
  const selected = images[cursor] ?? null;
  const tabStop = selected ? cursor : 0;

  const describe = (file) => {
    const size = sizes[file];
    return `${imageKind(baseName(file))}${size ? ` ${size.width}×${size.height} ~${tokens(imageTokens(size.width, size.height))} tok` : ""}`;
  };
  const measureEnds = useCallback(() => {
    const strip = stripRef.current;
    if (!strip) return;
    rest.current = strip.scrollLeft;
    const start = strip.scrollLeft <= 1;
    const end = strip.scrollLeft + strip.clientWidth >= strip.scrollWidth - 1;
    setEnds((old) => (old.start === start && old.end === end ? old : { start, end }));
  }, []);
  useEffect(() => {
    const strip = stripRef.current;
    if (!strip) return undefined;
    const observer = new ResizeObserver(measureEnds);
    observer.observe(strip);
    return () => observer.disconnect();
  }, [measureEnds, images.length > 0]);
  useLayoutEffect(() => {
    const strip = stripRef.current;
    const item = strip?.querySelector('[aria-current="true"]')?.closest("li");
    measureEnds();
    if (strip && item) keepCardInView(strip, item);
    const box = strip?.closest(".view-panel");
    if (box && item) {
      const card = item.getBoundingClientRect();
      const view = box.getBoundingClientRect();
      if (card.top < view.top + 40) box.scrollTop -= view.top + 40 - card.top;
      else if (card.bottom > view.bottom) box.scrollTop += card.bottom - view.bottom + 6;
    }
    measureEnds();
  }, [cursor, images.length, measureEnds, enlarged]);
  useEffect(() => {
    const strip = stripRef.current;
    const active = window.document.activeElement;
    if (!strip || !active?.matches?.(".thumb") || !strip.contains(active)) return;
    const current = strip.querySelector('.thumb[aria-current="true"]');
    if (current && current !== active) current.focus();
  }, [cursor]);

  const onCardFocus = (event) => {
    const strip = stripRef.current;
    const item = event.currentTarget.closest("li");
    if (handing.current) { handing.current = false; return; }
    if (!strip || !item) return;
    strip.scrollLeft = rest.current;
    keepCardInView(strip, item);
    rest.current = strip.scrollLeft;
  };
  const scroll = (direction) => {
    const strip = stripRef.current;
    if (!strip) return;
    const most = Math.max(0, strip.scrollWidth - strip.clientWidth);
    const cards = Math.max(1, Math.floor((strip.clientWidth - STRIP_PAD - STRIP_FADE + (CARD_PITCH - 72)) / CARD_PITCH) - 1);
    const to = Math.max(0, Math.min(most, Math.round(strip.scrollLeft / CARD_PITCH + direction * cards) * CARD_PITCH));
    const reachesEnd = direction > 0 ? to >= most - 1 : to <= 1;
    const button = direction > 0 ? rightRef.current : leftRef.current;
    if (reachesEnd && window.document.activeElement === button) {
      const thumbs = strip.querySelectorAll(".thumb");
      const next = thumbs[direction > 0 ? thumbs.length - 1 : 0] ?? (direction > 0 ? leftRef.current : rightRef.current);
      if (next?.matches(".thumb")) handing.current = true;
      next?.focus({ preventScroll: true });
    }
    strip.scrollTo({ left: to, behavior: still ? "auto" : "smooth" });
  };
  useEffect(() => {
    const active = window.document.activeElement;
    if (active === rightRef.current && ends.end) (leftRef.current?.disabled ? null : leftRef.current)?.focus();
    if (active === leftRef.current && ends.start) (rightRef.current?.disabled ? null : rightRef.current)?.focus();
  }, [ends]);

  const facts = selected ? (
    <>
      <span className="facts-text">{imageKind(baseName(selected.file))}{sizes[selected.file] ? ` ${sizes[selected.file].width}×${sizes[selected.file].height}` : ""}, {ago(selected.call.at)} ago</span>
      <button type="button" className="tb tb-box" aria-pressed={enlarged === selected.file} onClick={() => onEnlarge(enlarged === selected.file ? null : selected.file)}
        title="Show the selected picture at full size (Enter)">Full size</button>
    </>
  ) : null;
  const big = enlarged ? images.find((image) => image.file === enlarged) : null;
  const wrap = (children) => (bare
    ? <div role="tabpanel" id="panel-seen" aria-labelledby="tab-seen" className="p-seen view-panel" aria-label="What the agent saw"><div className="seen-facts">{facts}</div>{children}</div>
    : <Pane {...pane} number={3} name="what the agent saw" className="p-seen" labelId="pane-3-title" facts={facts}>{children}</Pane>);
  return wrap(
    <>
      {images.length === 0 ? <p className="faint seen-none">Nothing yet. Pictures the agent looks at show here.</p> : (
        <>
          {big ? (
            <figure className="seen-full">
              <img src={seenUrl(data.projectId, big.file)} alt={`${describe(big.file)}, from ${big.call.verb} ${ago(big.call.at)} ago`} />
              <figcaption>{describe(big.file)} <span className="faint">{big.call.verb}</span></figcaption>
            </figure>
          ) : null}
          <div className={`filmstrip${ends.end ? "" : " more-right"}`}>
            <button type="button" ref={leftRef} className="tb strip-scroll" onClick={() => scroll(-1)} disabled={ends.start} aria-label="Scroll the pictures left" title="Scroll left"><Icon name="left" /></button>
            <ul className="seen-strip" ref={stripRef} onScroll={measureEnds} aria-label="Pictures the agent saw, oldest first; ← and → pick an older or newer one">
              {images.map((image, index) => ({ ...image, index })).reverse().map(({ file, call, key, index }) => {
                const moment = lookMoment(call, doc, codes);
                const when = moment ? clock(moment.time) : lookMode(call);
                return (
                  <li key={key}>
                    <button type="button" className="thumb" aria-current={cursor === index} tabIndex={index === tabStop ? 0 : -1} onClick={() => onSelect(index, moment)} aria-keyshortcuts="ArrowLeft ArrowRight"
                      onFocus={onCardFocus} title={`${call.turn ?? call.verb} ${when}`}
                      aria-label={`${call.turn ?? call.verb} ${when}: ${describe(file)}, from ${call.verb} ${ago(call.at)} ago.${moment?.sceneId ? " Show this moment on the stage." : ""}`}>
                      <ResolveImage src={seenUrl(data.projectId, file)} alt=""
                        onLoad={(event) => { const { naturalWidth: width, naturalHeight: height } = event.currentTarget; setSizes((value) => (value[file] ? value : { ...value, [file]: { width, height } })); }} />
                      <span className="thumb-caption"><span className="thumb-turn">{call.turn ?? "·"}</span><span className="dim">{when}</span></span>
                    </button>
                  </li>
                );
              })}
            </ul>
            <button type="button" ref={rightRef} className="tb strip-scroll" onClick={() => scroll(1)} disabled={ends.end} aria-label="Scroll the pictures right" title="Scroll right"><Icon name="right" /></button>
          </div>
        </>
      )}
    </>
  );
}
