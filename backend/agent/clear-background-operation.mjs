// cut_out {sceneId, layerId, engine:"color", color?, keepInside?} for the agent service: clears the
// flat background of an image layer (a piece of an app screenshot) so it does not show as a
// rectangle on another backdrop. The cleared picture (backend/cutout/clear-background.mjs) joins
// the media library and the layer itself plays it with replace_media, so its place, size, timing
// and animations stay; the original file stays in the library (history undo brings it back).
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { parseDocument } from "../../engine/model.js";
import { applyOperations } from "../../engine/operations.js";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";

// A note suggests keepInside when more than this share of the picture is left partly see-through
// (a card's fill near the background color goes faint by color-to-alpha). A guess.
const PARTIAL_NOTE = 0.25;

const share = (value) => Math.round(value * 1000) / 1000;

/** Runs one cut_out with engine "color" on `document` and returns the new document. */
export async function runClearBackground(document, operation, { mediaRoot, cutoutMedia, operationContext, reports }) {
  const { sceneId, layerId } = operation;
  const scene = document.scenes.find((item) => item.id === sceneId);
  const layer = scene?.layers.find((item) => item.id === layerId);
  if (!layer) throw new Error(`No layer "${layerId}" in this scene.`);
  if (layer.type !== "image")
    throw new Error(`engine "color" clears the flat background of an image layer, and "${layer.name}" is a ${layer.type} layer${layer.type === "video" ? ' (cut_out without engine finds a video\'s subject)' : ""}.`);
  if (!cutoutMedia?.clearBackground) throw new Error("cut-out is not set up in this kino service.");
  const id = mediaIdFromSource(layer.src);
  const file = id && mediaRoot ? path.join(mediaRoot, id) : null;
  if (!file || !existsSync(file))
    throw new Error(`"${layer.name}" is not in kino's media library; import the file with project {action:"import", file} and use its src.`);
  let record = {};
  try { record = JSON.parse(await readFile(`${file}.json`, "utf8")); } catch { /* the name falls back to the layer's */ }
  if (record.mime === "image/svg+xml")
    throw new Error(`"${layer.name}" is an SVG drawing: its shapes already have their own transparency.`);
  const color = operation.color && operation.color !== "auto" ? operation.color : undefined;
  const made = await cutoutMedia.clearBackground({ file, name: typeof record.name === "string" ? record.name : layer.name, color, keepInside: operation.keepInside === true });
  const steps = [{ type: "replace_media", sceneId, layerId, mediaId: made.record.id }];
  const next = parseDocument(applyOperations(document, steps, await operationContext(document, steps)));
  const notes = [];
  if (made.clear < 0.01) notes.push(`under 1% of the picture went fully clear: is ${made.color} its background? Give color:"#rrggbb"`);
  if (!operation.keepInside && made.partial > PARTIAL_NOTE)
    notes.push(`${Math.round(made.partial * 100)}% of the picture is now partly see-through (colors close to ${made.color}, such as a card's fill); keepInside:true keeps everything inside the cleared outside opaque`);
  reports?.set(operation, { engine: "color", cleared: made.color, from: made.from, clear: share(made.clear), partial: share(made.partial),
    ...(operation.keepInside ? { keepInside: true } : {}), src: made.record.src, cached: made.cached, ...(notes.length ? { note: notes.join("; ") } : {}) });
  return next;
}
