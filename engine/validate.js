import { MAX_UPLOAD_BYTES } from "./schema.js";

export const ID_PATTERN = /^[a-zA-Z0-9._:-]{1,128}$/;
export const COLOR_PATTERN = /^#(?:[\da-fA-F]{3}|[\da-fA-F]{4}|[\da-fA-F]{6}|[\da-fA-F]{8})$/;
export const FONT_SOURCE_PATTERN =
  /^\/api\/(?:(?:media\/[a-f0-9-]{36})|(?:fonts\/[a-z0-9_-][a-z0-9._-]*))\.(?:ttf|otf|woff|woff2)$/i;

export const MAX_COORDINATE = 1_000_000;
export const MAX_DIMENSION = 65_536;
export const MAX_DOCUMENT_BYTES = MAX_UPLOAD_BYTES;
export const MAX_SCENES = 100;
export const MAX_LAYERS_PER_SCENE = 5_000;
export const MAX_LAYERS_TOTAL = 10_000;
export const MAX_ANIMATIONS_PER_LAYER = 256;
export const MAX_ANIMATIONS_TOTAL = 50_000;
export const MAX_TREE_NODES = 250_000;
export const MAX_TREE_DEPTH = 64;
export const MAX_STRING_LENGTH = 2_000_000;

export function fail(path, message) {
  throw new Error(`${path}: ${message}`);
}

export function isRecord(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

export function uid() {
  if (typeof globalThis.crypto?.randomUUID === "function")
    return globalThis.crypto.randomUUID();
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}-${Math.random().toString(36).slice(2)}`;
}

export function safeClone(value) {
  const ancestors = new WeakSet();
  let nodes = 0;
  let stringUnits = 0;

  function copy(current, path, depth) {
    nodes += 1;
    if (nodes > MAX_TREE_NODES) fail(path, "document contains too many values");
    if (depth > MAX_TREE_DEPTH) fail(path, "document is nested too deeply");

    if (current === null || typeof current === "boolean") return current;
    if (typeof current === "string") {
      stringUnits += current.length;
      if (current.length > MAX_STRING_LENGTH || stringUnits > MAX_DOCUMENT_BYTES)
        fail(path, "text exceeds the document size limit");
      return current;
    }
    if (typeof current === "number") {
      if (!Number.isFinite(current) || Math.abs(current) > 1e12)
        fail(path, "numbers must be finite and within the supported range");
      return current;
    }
    if (typeof current !== "object")
      fail(path, "only JSON-compatible values are allowed");
    if (ancestors.has(current)) fail(path, "cyclic values are not allowed");
    ancestors.add(current);

    let result;
    if (Array.isArray(current)) {
      if (current.length > MAX_TREE_NODES)
        fail(path, "array contains too many values");
      const ownKeys = Reflect.ownKeys(current);
      if (
        ownKeys.some(
          (key) =>
            key !== "length" &&
            (typeof key !== "string" || !/^(0|[1-9]\d*)$/.test(key) || Number(key) >= current.length),
        )
      ) {
        fail(path, "arrays cannot have custom properties");
      }
      result = new Array(current.length);
      for (let index = 0; index < current.length; index += 1) {
        const descriptor = Object.getOwnPropertyDescriptor(current, String(index));
        if (!descriptor || !("value" in descriptor))
          fail(`${path}[${index}]`, "sparse arrays and accessors are not allowed");
        result[index] = copy(descriptor.value, `${path}[${index}]`, depth + 1);
      }
    } else {
      if (!isRecord(current)) fail(path, "objects must be plain JSON objects");
      const keys = Reflect.ownKeys(current);
      if (keys.length > 10_000) fail(path, "object contains too many fields");
      result = {};
      for (const key of keys) {
        if (typeof key !== "string")
          fail(path, "symbol fields are not allowed");
        if (key === "__proto__" || key === "prototype" || key === "constructor")
          fail(`${path}.${key}`, "unsafe field name");
        stringUnits += key.length;
        if (stringUnits > MAX_DOCUMENT_BYTES)
          fail(path, "text exceeds the document size limit");
        const descriptor = Object.getOwnPropertyDescriptor(current, key);
        if (!descriptor || !("value" in descriptor))
          fail(`${path}.${key}`, "accessors are not allowed");
        Object.defineProperty(result, key, {
          value: copy(descriptor.value, `${path}.${key}`, depth + 1),
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }
    }

    ancestors.delete(current);
    return result;
  }

  return copy(value, "document", 0);
}

export function requireRecord(value, path) {
  if (!isRecord(value)) fail(path, "must be an object");
  return value;
}

export function requireArray(value, path, maxLength) {
  if (!Array.isArray(value)) fail(path, "must be an array");
  if (value.length > maxLength)
    fail(path, `cannot contain more than ${maxLength} items`);
  return value;
}

export function requireId(value, path) {
  if (typeof value !== "string" || !ID_PATTERN.test(value))
    fail(path, "must be a non-empty ID containing only letters, numbers, dot, underscore, colon, or hyphen");
  return value;
}

export function requireString(value, path, maxLength = 1_000_000) {
  if (typeof value !== "string") fail(path, "must be text");
  if (value.length > maxLength)
    fail(path, `cannot exceed ${maxLength} characters`);
  return value;
}

export function requireNumber(value, path, min, max) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < min || value > max)
    fail(path, `must be a finite number from ${min} to ${max}`);
  return value;
}

export function requireInteger(value, path, min, max) {
  requireNumber(value, path, min, max);
  if (!Number.isInteger(value))
    fail(path, `must be an integer from ${min} to ${max}`);
  return value;
}

export function requireBoolean(value, path) {
  if (typeof value !== "boolean") fail(path, "must be true or false");
  return value;
}

export function requireColor(value, path) {
  if (typeof value !== "string" || !COLOR_PATTERN.test(value))
    fail(path, "must be a hex color such as #336699 or #336699cc");
  return value;
}

export function requireOneOf(value, allowed, path, message) {
  if (!allowed.includes(value)) fail(path, message);
  return value;
}

export function requireFontSource(value, path) {
  const source = requireString(value, path, 512);
  if (source && (!FONT_SOURCE_PATTERN.test(source) || source.includes("..")))
    fail(path, "must be empty or a safe local font URL under /api/media or /api/fonts");
  return source;
}
