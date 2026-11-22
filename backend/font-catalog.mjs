import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { unzipSync } from "fflate";
import { create as createFont } from "fontkit";
import { classTagsOf } from "./font-classes.mjs";
import { catalogFontSource, fontSubsetsForText, parseCatalogFontSource, parseUnicodeRange } from "../engine/fontCatalogSource.js";
import { FontRegistry } from "../engine/fonts.js";

const DAY = 24 * 60 * 60 * 1000;
const MAX_CATALOG = 12 * 1024 * 1024;
const MAX_METADATA = 8 * 1024 * 1024;
const MAX_FONT = 30 * 1024 * 1024;
const ID = /^[a-z0-9][a-z0-9-]{0,99}$/;
const VERSION = /^\d+\.\d+\.\d+(?:-[a-z0-9.-]+)?$/;
const SUBSET = /^(?:[a-z0-9]+(?:-[a-z0-9]+)*|\[\d+\])$/;
const CACHE_FONT = /^fs-cache-([a-f0-9]{64})\.ttf$/;
const LICENSES = /^[A-Za-z0-9.+-]{1,80}$/;
const inFlight = new Map();
// Open-license foundry families (assets/foundry-fonts.json, built by scripts/build-foundry-catalog.mjs):
// each face is one file at a pinned commit with its SHA-256, fetched on first use like a Google face.
const FOUNDRY_FILE = fileURLToPath(new URL("../assets/foundry-fonts.json", import.meta.url));
const MAX_FOUNDRY = 2 * 1024 * 1024;
const FOUNDRY_URL = /^https:\/\/raw\.githubusercontent\.com\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/[0-9a-f]{40}\/[^?#\s]+$/;
const CLASS = /^[a-z][a-z-]{1,24}$/;
// Fontshare (ITF Free Font License 2.0): no file is kept in the repository. A face is one file of
// the family's official download zip, read when a project uses it. The license says the fonts may
// not be served to anyone else (section 02), so these faces stay on this machine: backend/index.mjs
// does not send them to a share link's viewer.
const FONTSHARE_URL = /^https:\/\/api\.fontshare\.com\/v2\/fonts\/download\/[a-z0-9-]{1,60}$/;
const FONTSHARE_ENTRY = /^[A-Za-z0-9_ -]+\/Fonts\/WEB\/fonts\/[A-Za-z0-9_ -]+\.ttf$/;
const MAX_ZIP = 16 * 1024 * 1024;
const MAX_LICENSE = 16_000;
const MACHINE_ONLY_LICENSES = Object.freeze(["ITF-FFL"]);

/**
 * A share link's viewer gets no face whose license keeps it on this machine (Fontshare's ITF Free
 * Font License, section 02): the face is left out of the font list, its text is drawn in a
 * fallback face, and `errors` names the family. Returns {fonts, errors}.
 */
export function withoutMachineOnly(fonts, errors) {
  const kept = fonts.filter((face) => !MACHINE_ONLY_LICENSES.includes(face.license));
  const dropped = [...new Set(fonts.filter((face) => MACHINE_ONLY_LICENSES.includes(face.license)).map((face) => face.family))];
  return { fonts: kept, errors: [...(errors ?? []), ...dropped.map((family) => ({ id: `machine-only:${family}`, name: family, error: `${family} is licensed for use on the owner's machine only (ITF Free Font License, section 02), so a shared view draws it in a fallback face.` }))] };
}
// The font files kept on disk (faces folder), oldest deleted first past this many bytes.
const MAX_FACE_CACHE = 400 * 1024 * 1024;

const plain = (value) => value && typeof value === "object" && !Array.isArray(value);
const safeText = (value, max = 200) => typeof value === "string" ? value.trim().slice(0, max) : "";
const canonicalSubset = (value) => /^\[(\d+)\]$/.exec(value)?.[1] ?? value;
const licenseId = (value) => typeof value === "string" ? safeText(value, 80) : plain(value) ? safeText(value.type, 80) : "";
function licenseDetails(value, fallback = null) {
  const source = plain(value) ? value : plain(fallback) ? fallback : null;
  if (!source) return null;
  const details = {};
  for (const key of ["type", "url", "attribution", "text", "source"]) {
    const text = safeText(source[key], key === "attribution" || key === "text" ? MAX_LICENSE : 1_000);
    if (text) details[key] = text;
  }
  return Object.keys(details).length ? details : null;
}
const hashBytes = (bytes) => createHash("sha256").update(bytes).digest("hex");
const stableKey = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
const sortedUnique = (values) => [...new Set(values)].sort((a, b) => a.localeCompare(b));

function validId(id) {
  if (typeof id !== "string" || !ID.test(id)) throw new Error("The font catalog family ID is invalid.");
  return id;
}

function validVersion(version) {
  if (typeof version !== "string" || !VERSION.test(version) || version.includes(".."))
    throw new Error("The font catalog version is invalid.");
  return version;
}

function familyRecord(raw) {
  if (!plain(raw) || !ID.test(raw.id) || typeof raw.family !== "string") return null;
  const subsets = Array.isArray(raw.subsets) ? sortedUnique(raw.subsets.filter((item) => typeof item === "string" && SUBSET.test(item))) : [];
  const weights = Array.isArray(raw.weights)
    ? [...new Set(raw.weights.map(Number).filter((weight) => Number.isInteger(weight) && weight >= 1 && weight <= 1000))].sort((a, b) => a - b)
    : [];
  const styles = Array.isArray(raw.styles) ? sortedUnique(raw.styles.filter((style) => style === "normal" || style === "italic")) : [];
  const license = licenseId(raw.license) || safeText(raw.licenseId, 80);
  const details = licenseDetails(raw.licenseDetails ?? raw.license);
  if (!safeText(raw.family) || !subsets.length || !weights.length || !styles.length) return null;
  return {
    id: raw.id,
    family: safeText(raw.family),
    subsets,
    weights,
    styles,
    defSubset: SUBSET.test(raw.defSubset ?? "") && subsets.includes(raw.defSubset) ? raw.defSubset : subsets[0],
    ...(license && LICENSES.test(license) ? { license, ...(details ? { licenseDetails: details } : {}) } : {}),
    ...(safeText(raw.category, 50) ? { category: safeText(raw.category, 50) } : {}),
    // Class tags: a foundry family's own, else read from the category and name (font-classes.mjs).
    classes: Array.isArray(raw.classes) ? sortedUnique(raw.classes.filter((tag) => typeof tag === "string" && CLASS.test(tag))) : classTagsOf({ family: safeText(raw.family), category: safeText(raw.category, 50) }),
    ...(safeText(raw.foundry, 80) ? { foundry: safeText(raw.foundry, 80) } : {}),
    variable: raw.variable === true,
  };
}

// The foundry file read into records: id -> { listed (a catalog list row), detail (what detail()
// answers), faces ("400-normal" -> {url, sha256, bytes}) }. Refused rows are left out.
function readFoundryFile(raw) {
  const families = new Map();
  if (!plain(raw) || !Array.isArray(raw.families)) return families;
  for (const row of raw.families) {
    try {
      if (!plain(row) || !ID.test(row.id) || !VERSION.test(row.version) || !plain(row.license) || !Array.isArray(row.faces)) continue;
      // Fontshare rows share one license text, kept once under `licenses` and attached to each family here.
      const fontshare = row.license.type === "ITF-FFL";
      const text = safeText(fontshare ? raw.licenses?.["ITF-FFL"]?.text : row.license.text, MAX_LICENSE);
      if ((row.license.type !== "OFL-1.1" && !fontshare) || !text) continue;
      const repo = /^https:\/\/github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)$/.exec(String(row.source ?? ""))?.[1];
      const zipUrl = `https://api.fontshare.com/v2/fonts/download/${row.slug}`;
      if (fontshare ? !FONTSHARE_URL.test(zipUrl) || row.source !== `https://www.fontshare.com/fonts/${row.slug}` : !repo || !/^[0-9a-f]{40}$/.test(row.commit ?? "")) continue;
      const faces = new Map();
      const variants = {};
      for (const face of row.faces) {
        const weight = Number(face?.weight);
        if (!Number.isInteger(weight) || weight < 1 || weight > 1000 || !["normal", "italic"].includes(face?.style) || !(face.bytes > 0 && face.bytes <= MAX_FONT)) continue;
        if (fontshare) {
          if (!FONTSHARE_ENTRY.test(String(face.entry ?? ""))) continue;
          faces.set(`${weight}-${face.style}`, { url: zipUrl, zipEntry: face.entry, bytes: face.bytes, licenseType: "ITF-FFL" });
        } else {
          const url = `https://raw.githubusercontent.com/${repo}/${row.commit}/${String(face?.file ?? "").split("/").map(encodeURIComponent).join("/")}`;
          if (!/^[0-9a-f]{64}$/.test(face?.sha256 ?? "") || !FOUNDRY_URL.test(url)) continue;
          faces.set(`${weight}-${face.style}`, { url, sha256: face.sha256, bytes: face.bytes });
        }
        addVariant(variants, weight, face.style, "latin");
      }
      const licenseData = { type: fontshare ? "ITF-FFL" : "OFL-1.1", url: safeText(row.license.url, 1000), attribution: safeText(row.license.attribution, 12_000), text, source: row.source };
      const listed = familyRecord({
        id: row.id, family: row.family, subsets: ["latin"], defSubset: "latin", category: row.category, classes: row.classes, foundry: raw.foundries?.[row.foundry]?.name ?? row.foundry,
        weights: [...faces.keys()].map((key) => Number(key.split("-")[0])), styles: [...faces.keys()].map((key) => key.split("-")[1]),
        license: licenseData.type, licenseDetails: licenseData,
      });
      if (!listed || !faces.size) continue;
      families.set(row.id, { listed, faces, detail: { ...listed, unicodeRange: { latin: "U+0-10FFFF" }, variants, version: row.version, sourceVersion: row.version } });
    } catch { /* a bad row is left out */ }
  }
  return families;
}

function unicodeRanges(raw, subsets, { required = true } = {}) {
  const source = plain(raw?.unicodeRange) ? raw.unicodeRange : raw;
  const result = {};
  for (const subset of subsets) {
    const numeric = /^\d+$/.test(subset);
    const bracketed = /^\[(\d+)\]$/.exec(subset);
    const range = safeText(source?.[subset] ?? (numeric ? source?.[`[${subset}]`] : bracketed ? source?.[bracketed[1]] : undefined), 100_000);
    if (range) result[subset] = range;
  }
  if (required && subsets.some((subset) => !result[subset])) throw new Error("Font catalog metadata is missing Unicode ranges.");
  return result;
}

function addVariant(variants, weight, style, subset) {
  const weightKey = String(weight);
  variants[weightKey] ??= {};
  variants[weightKey][style] ??= [];
  if (!variants[weightKey][style].includes(subset)) variants[weightKey][style].push(subset);
}

function normalizeApiDetail(raw, catalogFamily = null) {
  if (!plain(raw) || !ID.test(raw.id) || raw.type && raw.type !== "google")
    throw new Error("Fontsource returned invalid family metadata.");
  const resolvedLicense = licenseId(raw.license) || catalogFamily?.license;
  const base = familyRecord({
    ...raw,
    license: resolvedLicense,
    licenseDetails: licenseDetails(raw.license, catalogFamily?.licenseDetails),
  });
  if (!base) throw new Error("Fontsource returned incomplete family metadata.");
  if (!plain(raw.variants)) throw new Error("Fontsource returned no face metadata.");
  const variants = {};
  const variantSubsets = new Set();
  for (const [weightText, styles] of Object.entries(raw.variants)) {
    const weight = Number(weightText);
    if (!Number.isInteger(weight) || weight < 1 || weight > 1000 || !plain(styles)) continue;
    for (const style of ["normal", "italic"]) {
      const subsets = styles[style];
      if (!plain(subsets)) continue;
      for (const rawSubset of Object.keys(subsets)) {
        const subset = canonicalSubset(rawSubset);
        if (!SUBSET.test(subset)) continue;
        variantSubsets.add(subset);
        addVariant(variants, weight, style, subset);
      }
    }
  }
  const ranges = unicodeRanges(raw, [...variantSubsets], { required: false });
  for (const [weight, styles] of Object.entries(variants)) {
    for (const [style, subsets] of Object.entries(styles)) styles[style] = subsets.filter((subset) => ranges[subset]);
    for (const style of Object.keys(styles)) if (!styles[style].length) delete styles[style];
    if (!Object.keys(styles).length) delete variants[weight];
  }
  for (const faces of Object.values(variants)) for (const subsets of Object.values(faces)) subsets.sort((a, b) => a.localeCompare(b));
  if (!Object.keys(variants).length) throw new Error("Fontsource returned no usable font faces.");
  const version = safeText(raw.npmVersion, 80);
  if (!VERSION.test(version)) throw new Error("Fontsource returned an invalid package version.");
  const license = resolvedLicense;
  if (!license || !LICENSES.test(license)) throw new Error("Fontsource did not provide a usable font license.");
  const availableSubsets = [...new Set(Object.values(variants).flatMap((styles) => Object.values(styles).flat()))];
  const availableRanges = Object.fromEntries(availableSubsets.map((subset) => [subset, ranges[subset]]));
  const defSubset = ranges[base.defSubset] ? base.defSubset : availableSubsets[0];
  return {
    ...base,
    subsets: availableSubsets,
    defSubset,
    unicodeRange: availableRanges,
    variants,
    version,
    sourceVersion: safeText(raw.version, 80) || version,
    license,
    ...(safeText(raw.lastModified, 40) ? { lastModified: safeText(raw.lastModified, 40) } : {}),
  };
}

function flattenTree(node, prefix = "", output = []) {
  if (Array.isArray(node)) {
    for (const entry of node) flattenTree(entry, prefix, output);
    return output;
  }
  if (!plain(node)) return output;
  const name = typeof node.name === "string" ? node.name.replace(/^\/+/, "") : "";
  const joined = name ? (prefix ? `${prefix}/${name}` : name) : prefix;
  if (node.type === "file" || (!Array.isArray(node.files) && !node.type && name.includes("."))) output.push(joined);
  if (Array.isArray(node.files)) flattenTree(node.files, joined, output);
  return output;
}

function packageFileVariants(tree, id) {
  const variants = {};
  const marker = `files/${id}-`;
  for (const file of flattenTree(tree)) {
    const normalized = file.replace(/^\/+/, "");
    const markerIndex = normalized.lastIndexOf(marker);
    if (markerIndex < 0 || !normalized.endsWith(".woff2")) continue;
    const leaf = normalized.slice(markerIndex + marker.length);
    const match = /^(.+)-(\d{1,4})-(normal|italic)\.woff2$/.exec(leaf);
    if (!match) continue;
    const [, rawSubset, weightText, style] = match;
    const subset = canonicalSubset(rawSubset);
    const weight = Number(weightText);
    if (SUBSET.test(subset) && weight >= 1 && weight <= 1000)
      addVariant(variants, weight, style, subset);
  }
  for (const faces of Object.values(variants)) for (const subsets of Object.values(faces)) subsets.sort((a, b) => a.localeCompare(b));
  return variants;
}

function normalizePinnedMetadata(id, version, metadata, unicode, tree, catalogFamily = null) {
  if (!plain(metadata)) throw new Error("The pinned Fontsource package metadata is invalid.");
  const packageName = safeText(metadata.name, 200);
  if (packageName && packageName !== `@fontsource/${id}`) throw new Error("The pinned Fontsource package did not match the requested family.");
  if (metadata.id && metadata.id !== id) throw new Error("The pinned Fontsource metadata did not match the requested family.");
  const resolvedLicense = licenseId(metadata.license) || catalogFamily?.license;
  const base = familyRecord({
    ...metadata,
    id,
    license: resolvedLicense,
    licenseDetails: licenseDetails(metadata.license, catalogFamily?.licenseDetails),
  });
  if (!base) throw new Error("The pinned Fontsource package metadata is incomplete.");
  const variants = packageFileVariants(tree, id);
  if (!Object.keys(variants).length) throw new Error("The pinned Fontsource package contains no supported font faces.");
  const variantSubsets = [...new Set(Object.values(variants).flatMap((styles) => Object.values(styles).flat()))];
  const ranges = unicodeRanges({ unicodeRange: unicode?.unicodeRange ?? unicode?.subsets ?? unicode }, variantSubsets, { required: false });
  for (const styles of Object.values(variants)) for (const [style, subsetsForStyle] of Object.entries(styles))
    styles[style] = subsetsForStyle.filter((subset) => ranges[subset]);
  for (const [weight, styles] of Object.entries(variants)) {
    for (const style of Object.keys(styles)) if (!styles[style].length) delete styles[style];
    if (!Object.keys(styles).length) delete variants[weight];
  }
  if (!Object.keys(variants).length) throw new Error("The pinned Fontsource package contains no faces with Unicode ranges.");
  const subsets = [...new Set(Object.values(variants).flatMap((styles) => Object.values(styles).flat()))];
  const license = resolvedLicense;
  if (!license || !LICENSES.test(license)) throw new Error("The pinned Fontsource package has no usable license metadata.");
  return {
    ...base,
    subsets,
    defSubset: subsets.includes(base.defSubset) ? base.defSubset : subsets[0],
    unicodeRange: Object.fromEntries(subsets.map((subset) => [subset, ranges[subset]])),
    variants,
    version,
    sourceVersion: safeText(metadata.version, 80) || version,
    license,
    ...(safeText(metadata.lastModified, 40) ? { lastModified: safeText(metadata.lastModified, 40) } : {}),
  };
}

function faceKey({ id, version, weight, style, subset }) {
  return stableKey({ id, version, weight, style, subset });
}

function normalizedSource(face) {
  return catalogFontSource({ id: face.catalogId ?? face.id, version: face.version, weight: face.weight, style: face.style });
}

function errorMessage(error) {
  return String(error?.message ?? error ?? "Font catalog request failed.").replace(/\s+/gu, " ").slice(0, 240);
}

async function responseBytes(response, maxBytes, label) {
  if (!response || !response.ok) throw new Error(`${label} request failed${response?.status ? ` (${response.status})` : ""}.`);
  if (response.redirected) throw new Error(`${label} request redirected unexpectedly.`);
  const length = Number(response.headers?.get?.("content-length"));
  if (Number.isFinite(length) && length > maxBytes) throw new Error(`${label} response exceeded the size limit.`);
  if (!response.body?.getReader) {
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.byteLength > maxBytes) throw new Error(`${label} response exceeded the size limit.`);
    return bytes;
  }
  const reader = response.body.getReader();
  const chunks = [];
  let size = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > maxBytes) {
        await reader.cancel();
        throw new Error(`${label} response exceeded the size limit.`);
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock?.();
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
  return bytes;
}

function responseUrlIsAllowed(response, url) {
  if (!response?.url) return true;
  try {
    const actual = new URL(response.url);
    const expected = new URL(url);
    return actual.protocol === "https:" && actual.origin === expected.origin && actual.pathname === expected.pathname && actual.search === expected.search;
  } catch { return false; }
}

function parseJson(bytes, label) {
  try { return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)); }
  catch { throw new Error(`${label} response was not valid JSON.`); }
}

function fontInternalMetadata(bytes) {
  const font = createFont(bytes);
  if (!font || !Number.isFinite(font.unitsPerEm) || font.unitsPerEm <= 0 || typeof font.layout !== "function")
    throw new Error("Downloaded data is not a supported font face.");
  return font;
}

function verifyFont(bytes, expected) {
  const registry = new FontRegistry();
  registry.register(bytes, { id: "catalog-validation", family: expected.family, weight: expected.weight, style: expected.style });
  const font = registry.faces[0].font;
  // The weight class written inside the file is not checked: the catalog serves this file as the
  // family's face at expected.weight, and some families label their only face 300 or 500 inside
  // (a handwriting face listed at 400 refused a whole 25-op edit). The catalog's weight is used.
  const actualStyle = /italic|oblique/i.test(String(font.subfamilyName ?? "")) ? "italic" : "normal";
  if (actualStyle !== expected.style) throw new Error("Downloaded font style did not match the requested face.");
}

/**
 * Local, disk-backed Fontsource catalog. It only constructs requests for the
 * public Fontsource APIs and pinned jsDelivr package/font paths.
 */
export async function createFontCatalog({
  dataRoot,
  fetchImpl = globalThis.fetch,
  now = Date.now,
  enabled = process.env.MOTION_FONT_DOWNLOADS !== "off",
  foundryFile = FOUNDRY_FILE,
  maxFaceBytes = MAX_FACE_CACHE,
} = {}) {
  if (!dataRoot) throw new TypeError("dataRoot is required to create a font catalog.");
  if (typeof fetchImpl !== "function") throw new TypeError("fetchImpl must be a function.");
  const root = path.resolve(dataRoot, "fonts");
  const catalogFile = path.join(root, "catalog.json");
  const detailsRoot = path.join(root, "details");
  const facesRoot = path.join(root, "faces");
  const downloadsEnabled = enabled === true;
  const activeRequests = new Map();
  let catalogRefreshPromise = null;
  let catalogLastAttemptAt = Number.NEGATIVE_INFINITY;

  const cachePathForDetails = (id, version) => path.join(detailsRoot, `${id}--${version || "latest"}.json`);
  const cachePathForFaceMeta = (key) => path.join(facesRoot, `${key}.json`);
  const cachePathForFont = (hash) => path.join(facesRoot, `${hash}.ttf`);

  async function ensureDirectories() {
    await Promise.all([mkdir(root, { recursive: true, mode: 0o700 }), mkdir(detailsRoot, { recursive: true, mode: 0o700 }), mkdir(facesRoot, { recursive: true, mode: 0o700 })]);
  }

  async function atomicJson(filePath, value) {
    await ensureDirectories();
    const temporary = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify(value), { mode: 0o600, flag: "wx" });
      await rename(temporary, filePath);
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => {});
      throw error;
    }
  }

  async function atomicBytes(filePath, bytes) {
    await ensureDirectories();
    const temporary = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, bytes, { mode: 0o600, flag: "wx" });
      await rename(temporary, filePath);
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => {});
      throw error;
    }
  }

  async function readJson(filePath) {
    try {
      const info = await stat(filePath);
      if (!info.isFile() || info.size > MAX_METADATA) return null;
      return JSON.parse(await readFile(filePath, "utf8"));
    } catch { return null; }
  }

  async function request(url, maxBytes, label) {
    const parsed = new URL(url);
    // raw.githubusercontent.com only for a foundry face: a commit-pinned file path.
    const allowed = ["api.fontsource.org", "cdn.jsdelivr.net", "data.jsdelivr.com"].includes(parsed.hostname) || (parsed.hostname === "raw.githubusercontent.com" && FOUNDRY_URL.test(url)) || (parsed.hostname === "api.fontshare.com" && FONTSHARE_URL.test(url));
    if (parsed.protocol !== "https:" || !allowed)
      throw new Error("The font catalog request target is not allowed.");
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 15_000);
    timer.unref?.();
    try {
      const response = await fetchImpl(url, { method: "GET", redirect: "error", signal: controller.signal, headers: { accept: "application/json, font/ttf, application/octet-stream" } });
      if (!responseUrlIsAllowed(response, url)) throw new Error(`${label} request reached an unexpected URL.`);
      const bytes = await responseBytes(response, maxBytes, label);
      return bytes;
    } catch (error) {
      if (error?.name === "AbortError") throw new Error(`${label} request timed out.`);
      throw error;
    } finally { clearTimeout(timer); }
  }

  // The parsed catalog list is kept while the file's size and modified time stay the same: every
  // agent call lists families, and the file is large.
  let catalogStamp = "", catalogParsed = null;
  async function readCatalogCache() {
    let stamp = "";
    try { const info = await stat(catalogFile); stamp = `${info.size}:${info.mtimeMs}`; } catch { return null; }
    if (stamp === catalogStamp) return catalogParsed;
    const value = await readJson(catalogFile);
    let parsed = null;
    if (plain(value) && Number.isFinite(value.fetchedAt) && Array.isArray(value.families)) {
      const families = value.families.map(familyRecord).filter(Boolean);
      if (families.length === value.families.length) parsed = {
        fetchedAt: value.fetchedAt,
        ...(Number.isFinite(value.lastAttemptAt) ? { lastAttemptAt: value.lastAttemptAt } : {}),
        ...(safeText(value.lastError, 240) ? { lastError: safeText(value.lastError, 240) } : {}),
        families,
      };
    }
    catalogStamp = stamp;
    catalogParsed = parsed;
    return parsed;
  }

  // The foundry families, read once and again only when the file's size or modified time changes.
  let foundryStamp = "", foundryRows = new Map();
  async function foundry() {
    try {
      const info = await stat(foundryFile);
      const stamp = `${info.size}:${info.mtimeMs}`;
      if (stamp === foundryStamp) return foundryRows;
      foundryRows = info.isFile() && info.size <= MAX_FOUNDRY ? readFoundryFile(JSON.parse(await readFile(foundryFile, "utf8"))) : new Map();
      foundryStamp = stamp;
    } catch { foundryRows = new Map(); }
    return foundryRows;
  }
  // The Google list with the foundry families added (a Google family of the same id wins),
  // built again only when either list is a different object.
  let mergedFrom = null, mergedWith = null, merged = [];
  async function withFoundry(families) {
    const rows = await foundry();
    if (families === mergedFrom && rows === mergedWith) return merged;
    const ids = new Set(families.map((family) => family.id));
    merged = [...families, ...[...rows.values()].map((row) => row.listed).filter((listed) => !ids.has(listed.id))].sort((a, b) => a.family.localeCompare(b.family));
    mergedFrom = families;
    mergedWith = rows;
    return merged;
  }

  async function readCatalogFamily(id) {
    const cached = await readCatalogCache();
    return cached?.families.find((family) => family.id === id) ?? null;
  }

  async function readDetailsCache(id, version) {
    const value = await readJson(cachePathForDetails(id, version));
    if (!plain(value) || value.id !== id || !VERSION.test(value.version) || !plain(value.variants) || !plain(value.unicodeRange)) return null;
    if (version && value.version !== version) return null;
    return value;
  }

  async function fetchCatalog(lastAttemptAt = Number(now())) {
    const url = "https://api.fontsource.org/v1/fonts?type=google";
    const bytes = await request(url, MAX_CATALOG, "Font catalog");
    const raw = parseJson(bytes, "Font catalog");
    if (!Array.isArray(raw)) throw new Error("Fontsource returned an invalid catalog.");
    const families = raw.filter((record) => record?.type === "google").map(familyRecord).filter(Boolean);
    if (!families.length) throw new Error("Fontsource returned an empty Google Fonts catalog.");
    const unique = [...new Map(families.map((family) => [family.id, family])).values()];
    unique.sort((a, b) => a.family.localeCompare(b.family));
    const value = { fetchedAt: Number(now()), lastAttemptAt, families: unique };
    await atomicJson(catalogFile, value);
    return value;
  }

  async function refreshCatalog(cached) {
    if (catalogRefreshPromise) return catalogRefreshPromise;
    const lastAttemptAt = Number(now());
    catalogLastAttemptAt = lastAttemptAt;
    const promise = (async () => {
      try { return await fetchCatalog(lastAttemptAt); }
      catch (error) {
        const fallback = {
          fetchedAt: cached?.fetchedAt ?? 0,
          lastAttemptAt,
          lastError: errorMessage(error),
          families: cached?.families ?? [],
        };
        await atomicJson(catalogFile, fallback).catch(() => {});
        throw error;
      }
    })().finally(() => { catalogRefreshPromise = null; });
    catalogRefreshPromise = promise;
    return promise;
  }

  async function familiesFromCache() {
    const entries = await cachedEntries();
    const byFamily = new Map();
    for (const entry of entries) {
      if (!byFamily.has(entry.catalogId)) byFamily.set(entry.catalogId, {
        id: entry.catalogId,
        family: entry.family,
        weights: [],
        styles: [],
        subsets: [],
        defSubset: entry.defaultSubset,
        license: entry.license,
        ...(entry.licenseDetails ? { licenseDetails: entry.licenseDetails } : {}),
        // The family's catalog category ("serif", "display"…), kept with each face downloaded
        // since it was added, so font help can offer a font of the same kind offline too.
        ...(safeText(entry.category, 50) ? { category: safeText(entry.category, 50) } : {}),
        classes: Array.isArray(entry.classes) ? entry.classes : classTagsOf({ family: entry.family, category: entry.category }),
        variable: false,
      });
      const family = byFamily.get(entry.catalogId);
      if (!family.weights.includes(entry.weight)) family.weights.push(entry.weight);
      if (!family.styles.includes(entry.style)) family.styles.push(entry.style);
      if (!family.subsets.includes(entry.subset)) family.subsets.push(entry.subset);
    }
    return [...byFamily.values()].map((family) => ({
      ...family,
      weights: family.weights.sort((a, b) => a - b),
      styles: family.styles.sort((a, b) => a.localeCompare(b)),
      subsets: family.subsets.sort((a, b) => a.localeCompare(b)),
    }));
  }

  async function list({ search = "", limit = 2500 } = {}) {
    const count = Number.isFinite(Number(limit)) ? Math.max(0, Math.min(2500, Math.trunc(Number(limit)))) : 2500;
    const term = safeText(String(search ?? ""), 200).toLocaleLowerCase();
    let cached = downloadsEnabled ? await readCatalogCache() : null;
    let offline = false;
    let error;
    const currentTime = Number(now());
    const stale = !cached || currentTime - cached.fetchedAt >= DAY;
    const latestAttempt = Math.max(cached?.lastAttemptAt ?? Number.NEGATIVE_INFINITY, catalogLastAttemptAt);
    const coolingDown = Number.isFinite(latestAttempt) && currentTime - latestAttempt < DAY;
    if (downloadsEnabled && stale && (!coolingDown || catalogRefreshPromise)) {
      try { cached = await refreshCatalog(cached); }
      catch (reason) { offline = true; error = errorMessage(reason); }
    } else if (downloadsEnabled && stale && coolingDown && cached?.lastError) {
      offline = true;
      error = cached.lastError;
    }
    let families = downloadsEnabled ? cached?.families ?? [] : [];
    if (!families.length) families = await familiesFromCache();
    // The foundry families are listed when downloads are on (faces not downloaded yet need them).
    if (downloadsEnabled) families = await withFoundry(families);
    const matches = families.filter((family) => !term || family.family.toLocaleLowerCase().includes(term) || family.id.toLocaleLowerCase().includes(term));
    return { families: matches.slice(0, count), total: matches.length, downloadsEnabled, offline, ...(error ? { error } : {}) };
  }

  async function fetchApiDetail(id, family) {
    const bytes = await request(`https://api.fontsource.org/v1/fonts/${id}`, MAX_METADATA, "Font family metadata");
    const raw = parseJson(bytes, "Font family metadata");
    if (raw?.id !== id) throw new Error("Fontsource returned a different family than requested.");
    const value = { ...normalizeApiDetail(raw, family), cachedAt: Number(now()) };
    await atomicJson(cachePathForDetails(id, "latest"), value);
    await atomicJson(cachePathForDetails(id, value.version), value);
    return value;
  }

  async function fetchPinnedDetail(id, version, family) {
    const base = `https://cdn.jsdelivr.net/npm/@fontsource/${id}@${version}`;
    const treeUrl = `https://data.jsdelivr.com/v1/packages/npm/@fontsource/${id}@${version}?structure=tree`;
    const [metadataBytes, unicodeBytes, treeBytes] = await Promise.all([
      request(`${base}/metadata.json`, MAX_METADATA, "Pinned font metadata"),
      request(`${base}/unicode.json`, MAX_METADATA, "Pinned Unicode metadata"),
      request(treeUrl, MAX_METADATA, "Pinned package tree"),
    ]);
    const metadata = parseJson(metadataBytes, "Pinned font metadata");
    const unicode = parseJson(unicodeBytes, "Pinned Unicode metadata");
    const tree = parseJson(treeBytes, "Pinned package tree");
    const value = normalizePinnedMetadata(id, version, metadata, unicode, tree, family);
    await atomicJson(cachePathForDetails(id, version), value);
    return value;
  }

  async function detail(id, { version } = {}) {
    validId(id);
    const pinnedVersion = version == null || version === "" ? null : validVersion(version);
    const family = await readCatalogFamily(id);
    // A foundry family (no Google family has its id): its detail is in the shipped file, no request.
    const foundryRow = family ? null : (await foundry()).get(id);
    if (foundryRow) {
      if (pinnedVersion && pinnedVersion !== foundryRow.detail.version) throw new Error(`Font ${id} has no version ${pinnedVersion}.`);
      return { ...foundryRow.detail, foundryFaces: foundryRow.faces };
    }
    const cachedLatest = await readDetailsCache(id, null);
    if (!pinnedVersion && cachedLatest && Number(now()) - Number(cachedLatest.cachedAt ?? 0) < DAY) return cachedLatest;
    if (pinnedVersion) {
      const cached = await readDetailsCache(id, pinnedVersion);
      if (cached) return cached;
      if (cachedLatest?.version === pinnedVersion) return cachedLatest;
    }
    if (!downloadsEnabled) {
      if (pinnedVersion) throw new Error(`Font ${id} version ${pinnedVersion} is not cached and downloads are disabled.`);
      if (cachedLatest) return cachedLatest;
      throw new Error(`Font ${id} is not cached and downloads are disabled.`);
    }
    const requestKey = `detail:${id}:${pinnedVersion ?? "latest"}`;
    if (activeRequests.has(requestKey)) return activeRequests.get(requestKey);
    const promise = (async () => {
      try {
        if (!pinnedVersion) return await fetchApiDetail(id, family);
        if (cachedLatest?.version === pinnedVersion) {
          await atomicJson(cachePathForDetails(id, pinnedVersion), cachedLatest);
          return cachedLatest;
        }
        return await fetchPinnedDetail(id, pinnedVersion, family);
      } catch (error) {
        if (!pinnedVersion && cachedLatest) return cachedLatest;
        throw error;
      } finally { activeRequests.delete(requestKey); }
    })();
    activeRequests.set(requestKey, promise);
    return promise;
  }

  const verifiedFaces = new Map();
  async function verifyCachedRecord(record, { bytes = true } = {}) {
    if (!plain(record) || !ID.test(record.catalogId) || !VERSION.test(record.version) || !Number.isInteger(record.weight) ||
        !["normal", "italic"].includes(record.style) || !SUBSET.test(record.subset) || !SUBSET.test(record.defaultSubset) ||
        typeof record.family !== "string" || !safeText(record.family) || !Number.isFinite(record.weight) || record.weight < 1 || record.weight > 1000 ||
        typeof record.license !== "string" || !LICENSES.test(record.license) || typeof record.unicodeRange !== "string" ||
        typeof record.hash !== "string" || !/^[a-f0-9]{64}$/.test(record.hash) ||
        record.id !== `${record.catalogId}/${record.version}/${record.weight}/${record.style}/${record.subset}`) return null;
    try { parseUnicodeRange(record.unicodeRange); }
    catch { return null; }
    const filePath = cachePathForFont(record.hash);
    try {
      const info = await stat(filePath);
      if (!info.isFile() || info.size <= 0 || info.size > MAX_FONT) return null;
      const result = { record: { ...record, url: `/api/fonts/fs-cache-${record.hash}.ttf`, src: normalizedSource(record) }, filePath };
      // A file checked before and unchanged since (same size and modified time) is not read,
      // hashed and parsed again: every agent call lists these faces.
      const stamp = `${record.id}:${info.size}:${info.mtimeMs}`;
      if (!bytes && verifiedFaces.get(filePath) === stamp) return result;
      const data = await readFile(filePath);
      if (hashBytes(data) !== record.hash) return null;
      verifyFont(data, record);
      verifiedFaces.set(filePath, stamp);
      return { ...result, bytes: data };
    } catch { return null; }
  }

  async function cachedEntries() {
    let names;
    try { names = await readdir(facesRoot); }
    catch { return []; }
    const entries = [];
    for (const name of names.filter((file) => /^[a-f0-9]{64}\.json$/.test(file)).sort()) {
      const metadata = await readJson(path.join(facesRoot, name));
      const verified = await verifyCachedRecord(metadata, { bytes: false });
      if (verified) entries.push(verified.record);
    }
    return entries.sort((a, b) => a.family.localeCompare(b.family) || a.weight - b.weight || a.style.localeCompare(b.style) || a.subset.localeCompare(b.subset));
  }

  async function writeFace(bytes, expected, subset) {
    const hash = hashBytes(bytes);
    const record = {
      id: `${expected.catalogId}/${expected.version}/${expected.weight}/${expected.style}/${subset}`,
      catalogId: expected.catalogId,
      family: expected.family,
      weight: expected.weight,
      style: expected.style,
      src: expected.src,
      url: `/api/fonts/fs-cache-${hash}.ttf`,
      subset,
      defaultSubset: expected.defaultSubset,
      unicodeRange: expected.unicodeRange[subset],
      license: expected.license,
      ...(expected.licenseDetails ? { licenseDetails: expected.licenseDetails } : {}),
      ...(expected.category ? { category: expected.category } : {}),
      ...(expected.classes?.length ? { classes: expected.classes } : {}),
      version: expected.version,
      hash,
    };
    const filePath = cachePathForFont(hash);
    try {
      const existing = await readFile(filePath);
      if (hashBytes(existing) !== hash) await atomicBytes(filePath, bytes);
    } catch { await atomicBytes(filePath, bytes); }
    await atomicJson(cachePathForFaceMeta(faceKey({ id: expected.catalogId, version: expected.version, weight: expected.weight, style: expected.style, subset })), record);
    await pruneFaces(hash).catch(() => {});
    return record;
  }

  // The faces folder stays under maxFaceBytes: past it, the oldest font files (by modified time)
  // go, each with the face record that names it. The face just written stays. Runs after a download only.
  async function pruneFaces(keepHash) {
    const names = await readdir(facesRoot);
    const files = [];
    let total = 0;
    for (const name of names) {
      const match = /^([a-f0-9]{64})\.ttf$/.exec(name);
      if (!match) continue;
      const info = await stat(path.join(facesRoot, name)).catch(() => null);
      if (!info?.isFile()) continue;
      total += info.size;
      files.push({ hash: match[1], size: info.size, time: info.mtimeMs });
    }
    if (total <= maxFaceBytes) return;
    const doomed = new Set();
    for (const file of files.sort((a, b) => a.time - b.time)) {
      if (total <= maxFaceBytes) break;
      if (file.hash === keepHash) continue;
      doomed.add(file.hash);
      total -= file.size;
    }
    for (const name of names.filter((file) => /^[a-f0-9]{64}\.json$/.test(file))) {
      const record = await readJson(path.join(facesRoot, name));
      if (doomed.has(record?.hash)) await rm(path.join(facesRoot, name), { force: true });
    }
    for (const hash of doomed) await rm(cachePathForFont(hash), { force: true });
  }

  // A Fontshare face: its one file out of the family's official zip, kept exactly as shipped (the
  // license forbids editing, subsetting or converting it). The last zip is held for a minute, one
  // entry, so a family's faces fetched one after another read it once.
  let lastZip = null;
  async function fontshareFace(face) {
    if (!lastZip || lastZip.url !== face.url || Date.now() - lastZip.at > 60_000)
      lastZip = { url: face.url, at: Date.now(), bytes: await request(face.url, MAX_ZIP, "Fontshare download") };
    let files;
    try { files = unzipSync(lastZip.bytes, { filter: (file) => file.name === face.zipEntry && file.originalSize <= MAX_FONT }); }
    catch { lastZip = null; throw new Error("The Fontshare download is not a valid zip."); }
    const bytes = files[face.zipEntry];
    if (!bytes?.length) { lastZip = null; throw new Error("The Fontshare download no longer holds this face."); }
    // A TrueType file, as Fontshare ships it for web use.
    if (!(bytes[0] === 0 && bytes[1] === 1 && bytes[2] === 0 && bytes[3] === 0) && String.fromCharCode(...bytes.slice(0, 4)) !== "true") throw new Error("The Fontshare face is not a TrueType file.");
    return bytes;
  }

  async function fetchSubset(expected, subset) {
    const key = `${root}:${expected.catalogId}:${expected.version}:${expected.weight}:${expected.style}:${subset}`;
    if (inFlight.has(key)) return inFlight.get(key);
    const promise = (async () => {
      const pathSubset = encodeURIComponent(subset);
      // A foundry face comes from its commit-pinned file and must hash to what the catalog recorded.
      const url = expected.foundryFace?.url ?? `https://cdn.jsdelivr.net/fontsource/fonts/${expected.catalogId}@${expected.version}/${pathSubset}-${expected.weight}-${expected.style}.ttf`;
      const bytes = expected.foundryFace?.zipEntry ? await fontshareFace(expected.foundryFace) : await request(url, MAX_FONT, "Font download");
      if (expected.foundryFace?.sha256 && hashBytes(bytes) !== expected.foundryFace.sha256) throw new Error("Font download did not match the catalog's checksum.");
      verifyFont(bytes, expected);
      const record = await writeFace(bytes, expected, subset);
      return record;
    })().finally(() => inFlight.delete(key));
    inFlight.set(key, promise);
    return promise;
  }

  async function ensureFace({ id, version, weight = 400, style = "normal", text = "" } = {}) {
    validId(id);
    const pinnedVersion = version == null || version === "" ? null : validVersion(version);
    if (typeof text !== "string" || text.length > 65_536) throw new Error("Font text must be a string of at most 65,536 characters.");
    if (!Number.isInteger(weight) || weight < 1 || weight > 1000 || !["normal", "italic"].includes(style))
      throw new Error("The requested font face is invalid.");
    let familyMetadata;
    if (downloadsEnabled) familyMetadata = await detail(id, { ...(pinnedVersion ? { version: pinnedVersion } : {}) });
    else {
      try { familyMetadata = await detail(id, { ...(pinnedVersion ? { version: pinnedVersion } : {}) }); }
      catch {
        const entries = await cachedEntries();
        const faceEntries = entries.filter((entry) => entry.catalogId === id && entry.weight === weight && entry.style === style && (!pinnedVersion || entry.version === pinnedVersion));
        if (!faceEntries.length) throw new Error(`Font ${id} is not cached and downloads are disabled.`);
        familyMetadata = null;
      }
    }
    const entries = await cachedEntries();
    const faceEntries = entries.filter((entry) => entry.catalogId === id && entry.weight === weight && entry.style === style && (!pinnedVersion || entry.version === pinnedVersion));
    if (!familyMetadata) {
      const base = faceEntries[0];
      if (!base) throw new Error(`Font ${id} is not cached and downloads are disabled.`);
      const subsetNames = sortedUnique(faceEntries.map((entry) => entry.subset));
      const metadata = { subsets: subsetNames, defSubset: base.defaultSubset, unicodeRange: Object.fromEntries(faceEntries.map((entry) => [entry.subset, entry.unicodeRange])) };
      const needed = fontSubsetsForText(metadata, text);
      if (needed.some((subset) => !subsetNames.includes(subset))) throw new Error(`Font ${id} needs a missing subset and downloads are disabled.`);
      return { family: base.family, weight, style, src: base.src, faces: faceEntries.filter((entry) => needed.includes(entry.subset)) };
    }
    const availableSubsets = familyMetadata.variants?.[String(weight)]?.[style];
    if (!Array.isArray(availableSubsets) || !availableSubsets.length)
      throw new Error(`Font ${familyMetadata.family} does not have weight ${weight} ${style}.`);
    const src = normalizedSource({ id, version: familyMetadata.version, weight, style });
    const defaultSubset = availableSubsets.includes(familyMetadata.defSubset) ? familyMetadata.defSubset : availableSubsets[0];
    const unicodeRange = Object.fromEntries(availableSubsets.map((subset) => [subset, familyMetadata.unicodeRange[subset]]));
    const requiredSubsets = fontSubsetsForText({ subsets: availableSubsets, defSubset: defaultSubset, unicodeRange }, text);
    const expected = {
      catalogId: id,
      family: familyMetadata.family,
      version: familyMetadata.version,
      weight,
      style,
      src,
      defaultSubset,
      unicodeRange,
      license: familyMetadata.license,
      licenseDetails: familyMetadata.licenseDetails,
      category: familyMetadata.category,
      classes: familyMetadata.classes,
      foundryFace: familyMetadata.foundryFaces?.get(`${weight}-${style}`),
    };
    const already = new Map(faceEntries.filter((entry) => entry.src === src).map((entry) => [entry.subset, entry]));
    for (const subset of requiredSubsets) {
      if (already.has(subset)) continue;
      if (!downloadsEnabled) throw new Error(`Font ${familyMetadata.family} needs an uncached subset and downloads are disabled.`);
      already.set(subset, await fetchSubset(expected, subset));
    }
    return { family: familyMetadata.family, weight, style, src, faces: requiredSubsets.map((subset) => already.get(subset)) };
  }

  async function loadInto(registry) {
    if (!registry || typeof registry.register !== "function") throw new TypeError("A FontRegistry is required.");
    for (const entry of await cachedEntries()) {
      // A face this registry already holds stays as it is: registering it again would start the
      // registry's text layouts over (they are kept per registry version).
      if (registry.faces?.some((face) => face.id === entry.id && face.url === entry.url)) continue;
      const verified = await verifyCachedRecord(entry);
      if (!verified) continue;
      registry.register(verified.bytes, {
        id: entry.id,
        family: entry.family,
        weight: entry.weight,
        style: entry.style,
        src: entry.src,
        url: entry.url,
        subset: entry.subset,
        defaultSubset: entry.defaultSubset,
        unicodeRange: entry.unicodeRange,
        license: entry.license,
        version: entry.version,
      });
    }
    return registry;
  }

  async function file(name) {
    const value = String(name ?? "");
    const cachedMatch = CACHE_FONT.exec(path.basename(value));
    if (cachedMatch && (value === path.basename(value) || value === `/api/fonts/${path.basename(value)}`)) {
      const hash = cachedMatch[1];
      try {
        const filePath = cachePathForFont(hash);
        const bytes = await readFile(filePath);
        if (bytes.length > MAX_FONT || hashBytes(bytes) !== hash) return null;
        fontInternalMetadata(bytes);
        return { path: filePath, mime: "font/ttf" };
      } catch { return null; }
    }
    const logicalSource = value.startsWith("/") ? value : `/api/fonts/${value}`;
    const parsed = parseCatalogFontSource(logicalSource);
    if (!parsed) return null;
    const entries = await cachedEntries();
    const entry = entries.find((item) => item.catalogId === parsed.id && item.version === parsed.version && item.weight === parsed.weight && item.style === parsed.style && item.subset === item.defaultSubset);
    if (!entry) return null;
    const verified = await verifyCachedRecord(entry, { bytes: false });
    return verified ? { path: verified.filePath, mime: "font/ttf" } : null;
  }

  // True for a face whose license keeps it on this machine (Fontshare's): `name` is the font's file
  // name or /api/fonts/ path, as a registry entry's src or url says it. backend/index.mjs refuses
  // to send such a face to a share link.
  async function machineOnly(name) {
    const base = path.basename(String(name ?? ""));
    return (await cachedEntries()).some((entry) => MACHINE_ONLY_LICENSES.includes(entry.license) && [entry.url, entry.src].some((value) => value && path.basename(value) === base));
  }

  // measuresFile: library {topic:"fonts", like} keeps each face's measured glyphs there (font-like.mjs).
  return { list, detail, ensureFace, cachedEntries, loadInto, file, machineOnly, downloadsEnabled, measuresFile: path.join(root, "like-measures.json") };
}
