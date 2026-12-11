// Shared paint validation for whole layers, animations and text style ranges.
import { fail, requireArray, requireColor, requireNumber, requireRecord, requireString } from "./validate.js";

function normalizeGradient(value, path) {
  const gradient = requireRecord(value, path);
  if (gradient.type !== "linear" && gradient.type !== "radial")
    fail(`${path}.type`, "must be linear or radial");
  // A radial gradient has no direction, so its angle may be left out.
  const angle = gradient.type === "radial" && gradient.angle === undefined ? 0
    : requireNumber(gradient.angle, `${path}.angle`, -36_000, 36_000);
  const stops = requireArray(gradient.stops, `${path}.stops`, 64);
  if (stops.length < 2)
    fail(`${path}.stops`, "must contain at least two color stops");
  let priorOffset = -1;
  const stopIds = new Set();
  const normalizedStops = stops.map((stop, index) => {
    const stopPath = `${path}.stops[${index}]`;
    requireRecord(stop, stopPath);
    if (stop.id !== undefined) {
      const id = requireString(stop.id, `${stopPath}.id`, 256);
      if (!id || stopIds.has(id)) fail(`${stopPath}.id`, "must be a unique non-empty stop identity");
      stopIds.add(id);
    }
    const offset = requireNumber(stop.offset, `${stopPath}.offset`, 0, 1);
    if (offset < priorOffset)
      fail(`${stopPath}.offset`, "stops must be ordered by offset");
    priorOffset = offset;
    return {
      ...stop,
      offset,
      color: requireColor(stop.color, `${stopPath}.color`),
    };
  });
  return { ...gradient, type: gradient.type, angle, stops: normalizedStops };
}

export function normalizeFill(value, path) {
  if (typeof value === "string") return requireColor(value, path);
  return normalizeGradient(value, path);
}
