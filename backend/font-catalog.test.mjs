import assert from "node:assert/strict";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { createHash } from "node:crypto";
import { zipSync } from "fflate";
import { createFontCatalog, withoutMachineOnly } from "./font-catalog.mjs";
import { FontRegistry } from "../engine/fonts.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const fixtureFont = await readFile(path.join(root, "assets", "fonts", "Inter-400.ttf"));
const base = "https://cdn.jsdelivr.net/npm/@fontsource/test-sans@5.2.8";

const family = {
  id: "test-sans",
  family: "Test Sans",
  subsets: ["latin", "cyrillic"],
  weights: [400],
  styles: ["normal"],
  defSubset: "latin",
  license: "OFL-1.1",
  type: "google",
};

const detail = {
  ...family,
  version: "v1",
  npmVersion: "5.3.0",
  unicodeRange: { latin: "U+0000-024F", cyrillic: "U+0400-052F" },
  variants: { 400: { normal: { latin: { url: { ttf: "/untrusted/latin.ttf" } }, cyrillic: { url: { ttf: "/untrusted/cyrillic.ttf" } } } } },
};

async function dataRoot(t) {
  const directory = await mkdtemp(path.join(os.tmpdir(), "kino-font-catalog-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}

function jsonResponse(value, url = "") {
  const response = new Response(JSON.stringify(value), { status: 200, headers: { "content-type": "application/json" } });
  if (!url) return response;
  Object.defineProperty(response, "url", { value: url });
  return response;
}

test("catalog caches Google families, downloads only needed subsets and serves only verified local paths", async (t) => {
  const directory = await dataRoot(t);
  const calls = [];
  const fetchImpl = async (url, options) => {
    calls.push({ url, options });
    if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse([
      family,
      { ...family, id: "other-font", family: "Other Font" },
      { ...family, id: "ignored-font", type: "adobe" },
    ], url);
    if (url === "https://api.fontsource.org/v1/fonts/test-sans") return jsonResponse(detail, url);
    if (url === "https://cdn.jsdelivr.net/fontsource/fonts/test-sans@5.3.0/latin-400-normal.ttf" ||
        url === "https://cdn.jsdelivr.net/fontsource/fonts/test-sans@5.3.0/cyrillic-400-normal.ttf")
      return new Response(fixtureFont, { status: 200, headers: { "content-type": "font/ttf" } });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, now: () => 1_000 });

  const listed = await catalog.list({ search: "test", limit: 10 });
  assert.equal(listed.downloadsEnabled, true);
  assert.equal(listed.offline, false);
  assert.deepEqual(listed.families.map(({ id, family: name }) => ({ id, family: name })), [{ id: "test-sans", family: "Test Sans" }]);
  assert.equal(calls[0].options.redirect, "error");

  const [latin, latinAgain] = await Promise.all([
    catalog.ensureFace({ id: "test-sans", weight: 400, style: "normal", text: "Hello" }),
    catalog.ensureFace({ id: "test-sans", weight: 400, style: "normal", text: "Hello" }),
  ]);
  assert.equal(latin.family, "Test Sans");
  assert.equal(latinAgain.faces[0].url, latin.faces[0].url);
  assert.equal(latin.src, "/api/fonts/fs-test-sans--5.3.0--400-normal.ttf");
  assert.deepEqual(latin.faces.map((face) => face.subset), ["latin"]);
  const mixed = await catalog.ensureFace({ id: "test-sans", weight: 400, style: "normal", text: "AЖ" });
  assert.deepEqual(mixed.faces.map((face) => face.subset), ["latin", "cyrillic"]);
  assert.equal(calls.filter(({ url }) => url.includes("fontsource/fonts/")).length, 2);
  assert.ok(calls.every(({ options }) => options.redirect === "error"));
  assert.ok(calls.every(({ url }) => new URL(url).protocol === "https:"));

  const entries = await catalog.cachedEntries();
  assert.equal(entries.length, 2);
  assert.ok(entries.every((entry) => entry.license === "OFL-1.1" && entry.version === "5.3.0"));
  assert.ok(entries.every((entry) => !("path" in entry)));
  const fontFile = await catalog.file(latin.src);
  assert.equal(fontFile?.mime, "font/ttf");
  assert.equal((await readFile(fontFile.path)).subarray(0, 4).toString(), fixtureFont.subarray(0, 4).toString());
  assert.equal(await catalog.file("https://example.com/font.ttf"), null);
  assert.equal(await catalog.file("/api/fonts/fs-../private--5.3.0--400-normal.ttf"), null);
  assert.ok(await catalog.file(entries[0].url));

  const registry = new FontRegistry();
  await catalog.loadInto(registry);
  assert.equal(registry.entries().filter((entry) => entry.src === latin.src).length, 2);

  const cached = await createFontCatalog({ dataRoot: directory, enabled: false, fetchImpl: async () => { throw new Error("network disabled"); } });
  assert.deepEqual((await cached.list()).families.map(({ id }) => id), ["test-sans"]);
  assert.deepEqual((await cached.ensureFace({ id: "test-sans", weight: 400, text: "Ж" })).faces.map((face) => face.subset), ["latin", "cyrillic"]);
  assert.ok(await cached.file(latin.src.slice("/api/fonts/".length)));
});

test("catalog uses its cached family list when refresh fails and reports offline state", async (t) => {
  const directory = await dataRoot(t);
  const first = await createFontCatalog({ dataRoot: directory, fetchImpl: async () => jsonResponse([family]), now: () => 10 });
  await first.list();
  let attempts = 0;
  const offline = await createFontCatalog({ dataRoot: directory, fetchImpl: async () => { attempts += 1; throw new Error("offline"); }, now: () => 2 * 24 * 60 * 60 * 1000 });
  const result = await offline.list();
  assert.equal(result.offline, true);
  assert.match(result.error, /offline/u);
  assert.ok(result.families.some((item) => item.family === "Test Sans"));
  assert.equal((await offline.list()).offline, true);
  assert.equal(attempts, 1);
});

test("concurrent empty-catalog reads share one refresh", async (t) => {
  const directory = await dataRoot(t);
  let attempts = 0;
  const catalog = await createFontCatalog({
    dataRoot: directory,
    now: () => 1_000,
    fetchImpl: async (url) => {
      attempts += 1;
      await new Promise((resolve) => setTimeout(resolve, 10));
      if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse([family], url);
      throw new Error(`Unexpected fetch: ${url}`);
    },
  });
  const [first, second] = await Promise.all([catalog.list(), catalog.list()]);
  assert.equal(attempts, 1);
  assert.ok(first.families.some((item) => item.id === "test-sans"));
  assert.ok(second.families.some((item) => item.id === "test-sans"));
});

test("pinned versions use package metadata and actual sparse package files, not latest API faces", async (t) => {
  const directory = await dataRoot(t);
  const calls = [];
  const pinnedMetadata = {
    name: "@fontsource/test-sans",
    family: "Test Sans",
    subsets: ["latin", "cyrillic"],
    weights: [400, 700],
    styles: ["normal", "italic"],
    defSubset: "latin",
    license: {
      type: "OFL-1.1",
      url: "https://openfontlicense.org",
      attribution: "Test Sans Authors",
    },
    type: "google",
  };
  const tree = {
    type: "directory",
    name: "",
    files: [{ type: "directory", name: "files", files: [
      { type: "file", name: "test-sans-latin-400-normal.woff2" },
      { type: "file", name: "test-sans-cyrillic-700-italic.woff2" },
    ] }],
  };
  const fetchImpl = async (url) => {
    calls.push(url);
    if (url === `${base}/metadata.json`) return jsonResponse(pinnedMetadata, url);
    if (url === `${base}/unicode.json`) return jsonResponse({ latin: "U+0000-024F", cyrillic: "U+0400-052F" }, url);
    if (url === "https://data.jsdelivr.com/v1/packages/npm/@fontsource/test-sans@5.2.8?structure=tree") return jsonResponse(tree, url);
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl });
  const metadata = await catalog.detail("test-sans", { version: "5.2.8" });
  assert.equal(metadata.version, "5.2.8");
  assert.equal(metadata.license, "OFL-1.1");
  assert.deepEqual(metadata.licenseDetails, {
    type: "OFL-1.1",
    url: "https://openfontlicense.org",
    attribution: "Test Sans Authors",
  });
  assert.deepEqual(metadata.variants, { 400: { normal: ["latin"] }, 700: { italic: ["cyrillic"] } });
  assert.deepEqual(calls, [
    `${base}/metadata.json`,
    `${base}/unicode.json`,
    "https://data.jsdelivr.com/v1/packages/npm/@fontsource/test-sans@5.2.8?structure=tree",
  ]);
  await assert.rejects(catalog.ensureFace({ id: "test-sans", version: "5.2.8", weight: 700, style: "normal" }), /does not have weight/u);
  assert.equal(calls.length, 3);
});

test("latest API numeric faces normalize bracketed ranges and skip logical aggregates without ranges", async (t) => {
  const directory = await dataRoot(t);
  const urls = [];
  const emojiFamily = {
    id: "noto-color-emoji",
    family: "Noto Color Emoji",
    subsets: ["emoji"],
    weights: [400],
    styles: ["normal"],
    defSubset: "emoji",
    license: "OFL-1.1",
    type: "google",
  };
  const emojiDetail = {
    ...emojiFamily,
    npmVersion: "5.3.0",
    version: "v1",
    unicodeRange: { "[0]": "U+0000-007F", "[1]": "U+0400-04FF" },
    variants: { 400: { normal: { 0: {}, 1: {}, emoji: {} } } },
  };
  const catalog = await createFontCatalog({
    dataRoot: directory,
    fetchImpl: async (url) => {
      urls.push(url);
      if (url === "https://api.fontsource.org/v1/fonts/noto-color-emoji") return jsonResponse(emojiDetail, url);
      if (url.endsWith("/0-400-normal.ttf") || url.endsWith("/1-400-normal.ttf")) return new Response(fixtureFont, { status: 200 });
      throw new Error(`Unexpected fetch: ${url}`);
    },
  });
  const normalized = await catalog.detail("noto-color-emoji");
  assert.deepEqual(normalized.subsets, ["0", "1"]);
  assert.equal(normalized.defSubset, "0");
  assert.deepEqual(normalized.variants, { 400: { normal: ["0", "1"] } });
  const result = await catalog.ensureFace({ id: "noto-color-emoji", weight: 400, text: "AЖ" });
  assert.deepEqual(result.faces.map((face) => face.subset), ["0", "1"]);
  assert.ok(urls.includes("https://cdn.jsdelivr.net/fontsource/fonts/noto-color-emoji@5.3.0/0-400-normal.ttf"));
  assert.ok(urls.includes("https://cdn.jsdelivr.net/fontsource/fonts/noto-color-emoji@5.3.0/1-400-normal.ttf"));
});

test("pinned numeric package files map bracketed Unicode ranges to unbracketed subset URLs", async (t) => {
  const directory = await dataRoot(t);
  const urls = [];
  const id = "noto-sans-jp";
  const version = "5.2.8";
  const packageBase = `https://cdn.jsdelivr.net/npm/@fontsource/${id}@${version}`;
  const metadata = {
    name: `@fontsource/${id}`,
    id,
    family: "Noto Sans Japanese",
    subsets: ["japanese", "latin"],
    weights: [400],
    styles: ["normal"],
    defSubset: "latin",
    license: { type: "OFL-1.1", url: "https://openfontlicense.org", attribution: "Noto Authors" },
    type: "google",
  };
  const unicode = { "[0]": "U+3040-309F", "[1]": "U+30A0-30FF", latin: "U+0000-007F" };
  const tree = { type: "npm", name: `@fontsource/${id}`, version, files: [{
    type: "directory", name: "files", files: [
      { type: "file", name: `${id}-0-400-normal.woff2` },
      { type: "file", name: `${id}-1-400-normal.woff2` },
      { type: "file", name: `${id}-latin-400-normal.woff2` },
      { type: "file", name: `${id}-japanese-400-normal.woff2` },
    ],
  }] };
  const catalog = await createFontCatalog({
    dataRoot: directory,
    fetchImpl: async (url) => {
      urls.push(url);
      if (url === `${packageBase}/metadata.json`) return jsonResponse(metadata, url);
      if (url === `${packageBase}/unicode.json`) return jsonResponse(unicode, url);
      if (url === `https://data.jsdelivr.com/v1/packages/npm/@fontsource/${id}@${version}?structure=tree`) return jsonResponse(tree, url);
      if (url === `https://cdn.jsdelivr.net/fontsource/fonts/${id}@${version}/latin-400-normal.ttf` ||
          url === `https://cdn.jsdelivr.net/fontsource/fonts/${id}@${version}/0-400-normal.ttf`)
        return new Response(fixtureFont, { status: 200 });
      throw new Error(`Unexpected fetch: ${url}`);
    },
  });
  const normalized = await catalog.detail(id, { version });
  assert.deepEqual(normalized.subsets, ["0", "1", "latin"]);
  assert.equal(normalized.defSubset, "latin");
  assert.deepEqual(normalized.variants, { 400: { normal: ["0", "1", "latin"] } });
  const result = await catalog.ensureFace({ id, version, weight: 400, text: "Aあ" });
  assert.deepEqual(result.faces.map((face) => face.subset), ["latin", "0"]);
  assert.ok(urls.includes(`https://cdn.jsdelivr.net/fontsource/fonts/${id}@${version}/0-400-normal.ttf`));
  assert.ok(!urls.includes(`https://cdn.jsdelivr.net/fontsource/fonts/${id}@${version}/[0]-400-normal.ttf`));
});

test("corrupt cached font bytes are ignored and never returned by the local file lookup", async (t) => {
  const directory = await dataRoot(t);
  const fetchImpl = async (url) => {
    if (url === "https://api.fontsource.org/v1/fonts/test-sans") return jsonResponse(detail);
    if (url.includes("fontsource/fonts/")) return new Response(fixtureFont, { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl });
  await assert.rejects(catalog.ensureFace({ id: "test-sans", weight: 400, text: { toString: () => "bad" } }), /must be a string/u);
  await assert.rejects(catalog.ensureFace({ id: "test-sans", weight: 400, text: "x".repeat(65_537) }), /65,536/u);
  const result = await catalog.ensureFace({ id: "test-sans", weight: 400 });
  const records = await readdir(path.join(directory, "fonts", "faces"));
  const faceRecordPath = path.join(directory, "fonts", "faces", records.find((name) => name.endsWith(".json")));
  const faceRecord = JSON.parse(await readFile(faceRecordPath, "utf8"));
  await writeFile(path.join(directory, "fonts", "faces", `${faceRecord.hash}.ttf`), Buffer.from("not a font"));
  assert.deepEqual(await catalog.cachedEntries(), []);
  assert.equal(await catalog.file(result.faces[0].url), null);
});

test("corrupt cached Unicode metadata is skipped without breaking registry startup", async (t) => {
  const directory = await dataRoot(t);
  const fetchImpl = async (url) => {
    if (url === "https://api.fontsource.org/v1/fonts/test-sans") return jsonResponse(detail);
    if (url.includes("fontsource/fonts/")) return new Response(fixtureFont, { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl });
  await catalog.ensureFace({ id: "test-sans", weight: 400 });
  const files = await readdir(path.join(directory, "fonts", "faces"));
  const metadataPath = path.join(directory, "fonts", "faces", files.find((name) => name.endsWith(".json")));
  const metadata = JSON.parse(await readFile(metadataPath, "utf8"));
  metadata.unicodeRange = "not a unicode range";
  await writeFile(metadataPath, JSON.stringify(metadata));
  assert.deepEqual(await catalog.cachedEntries(), []);
  const registry = new FontRegistry();
  await assert.doesNotReject(catalog.loadInto(registry));
  assert.deepEqual(registry.entries(), []);
});

// A foundry file with one family whose face is the fixture font, at a commit-pinned GitHub path.
const foundryCommit = "a".repeat(40);
const foundryUrl = `https://raw.githubusercontent.com/example/Fixture-Face/${foundryCommit}/fonts/Fixture-Regular.ttf`;
async function foundryFile(directory, { sha256 = createHash("sha256").update(fixtureFont).digest("hex"), classes = ["blackletter", "display"] } = {}) {
  const file = path.join(directory, "foundry.json");
  await writeFile(file, JSON.stringify({ version: 1, foundries: { example: { name: "Example Foundry" } }, families: [{
    id: "fixture-face", family: "Fixture Face", foundry: "example", category: "display", classes, version: "1.0.0",
    source: "https://github.com/example/Fixture-Face", commit: foundryCommit,
    license: { type: "OFL-1.1", url: "https://github.com/example/Fixture-Face/blob/main/OFL.txt", attribution: "Copyright (c) 2024 Example", text: "This Font Software is licensed under the SIL Open Font License, Version 1.1." },
    faces: [{ weight: 400, style: "normal", file: "fonts/Fixture-Regular.ttf", bytes: fixtureFont.length, sha256 }],
  }] }));
  return file;
}
const googleList = [{ ...family, id: "plain-sans", family: "Plain Sans", category: "sans-serif" }];

test("a foundry family is listed with its class tags and license, and its face is fetched from its pinned file", async (t) => {
  const directory = await dataRoot(t);
  const calls = [];
  const fetchImpl = async (url) => {
    calls.push(url);
    if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse(googleList, url);
    if (url === foundryUrl) return new Response(fixtureFont, { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, foundryFile: await foundryFile(directory) });
  const listed = (await catalog.list({ limit: 10 })).families;
  const face = listed.find((item) => item.id === "fixture-face");
  assert.deepEqual(face.classes, ["blackletter", "display"]);
  assert.equal(face.foundry, "Example Foundry");
  assert.equal(face.license, "OFL-1.1");
  assert.match(face.licenseDetails.text, /SIL Open Font License/);
  assert.equal(face.licenseDetails.attribution, "Copyright (c) 2024 Example");
  assert.deepEqual(listed.find((item) => item.id === "plain-sans").classes, ["sans"]);
  assert.deepEqual(calls, ["https://api.fontsource.org/v1/fonts?type=google"]);

  const result = await catalog.ensureFace({ id: "fixture-face", weight: 400, style: "normal", text: "Hello" });
  assert.equal(result.family, "Fixture Face");
  assert.deepEqual(calls.slice(1), [foundryUrl]);
  const [saved] = await catalog.cachedEntries();
  assert.equal(saved.licenseDetails.attribution, "Copyright (c) 2024 Example");
  assert.deepEqual(saved.classes, ["blackletter", "display"]);
  await catalog.ensureFace({ id: "fixture-face", weight: 400, style: "normal", text: "Hello" });
  assert.equal(calls.length, 2, "the second call reads the saved face");
});

test("a foundry face whose bytes do not match the recorded checksum is refused", async (t) => {
  const directory = await dataRoot(t);
  const fetchImpl = async (url) => {
    if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse(googleList, url);
    if (url === foundryUrl) return new Response(fixtureFont, { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, foundryFile: await foundryFile(directory, { sha256: "0".repeat(64) }) });
  await assert.rejects(catalog.ensureFace({ id: "fixture-face", weight: 400, text: "Hi" }), /checksum/);
  assert.deepEqual(await catalog.cachedEntries(), []);
});

test("downloaded faces past the size limit lose the oldest file first, never the one just written", async (t) => {
  const directory = await dataRoot(t);
  const fetchImpl = async (url) => {
    if (url === "https://api.fontsource.org/v1/fonts/test-sans") return jsonResponse({ ...detail, weights: [400, 700], variants: { 400: detail.variants[400], 700: detail.variants[400] } });
    if (url.includes("fontsource/fonts/")) return new Response(Buffer.concat([fixtureFont, Buffer.from(url)]), { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  // Room for one face and a little more: the second download pushes the first one out.
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, maxFaceBytes: fixtureFont.length + 500 });
  await catalog.ensureFace({ id: "test-sans", weight: 400 });
  await new Promise((resolve) => setTimeout(resolve, 20));
  await catalog.ensureFace({ id: "test-sans", weight: 700 });
  const kept = await catalog.cachedEntries();
  assert.deepEqual(kept.map((entry) => entry.weight), [700]);
  assert.equal((await readdir(path.join(directory, "fonts", "faces"))).filter((name) => name.endsWith(".ttf")).length, 1);
});

test("the shipped foundry catalog holds SIL OFL families (license text, pinned checksum per face) and Fontshare families (shared ITF FFL text, no file)", async () => {
  const shipped = JSON.parse(await readFile(path.join(root, "assets", "foundry-fonts.json"), "utf8"));
  assert.ok(shipped.families.length >= 40);
  assert.match(shipped.licenses["ITF-FFL"].text, /ITF Free Font License \(FFL\)\s+Version 2\.0/);
  let fontshare = 0;
  for (const item of shipped.families) {
    assert.ok(item.license.attribution.length > 5, item.id);
    assert.ok(item.classes.length > 0, item.id);
    if (item.license.type === "ITF-FFL") {
      fontshare += 1;
      assert.equal(item.source, `https://www.fontshare.com/fonts/${item.slug}`);
      for (const face of item.faces) {
        assert.match(face.entry, /\/Fonts\/WEB\/fonts\/[^/]+\.ttf$/, item.id);
        assert.equal(face.sha256, undefined, "no checksum and no file: the zip is read when a project uses the face");
      }
      continue;
    }
    assert.equal(item.license.type, "OFL-1.1", item.id);
    assert.match(item.license.text, /SIL Open Font License,? (?:Version |v)?1\.1/i, item.id);
    assert.match(item.commit, /^[0-9a-f]{40}$/, item.id);
    for (const face of item.faces) assert.match(face.sha256, /^[0-9a-f]{64}$/, item.id);
  }
  assert.ok(fontshare >= 20);
  for (const name of ["Clash Display", "Cabinet Grotesk", "Zodiak", "Panchang", "Satoshi", "General Sans", "Switzer", "Synonym", "Erode", "Gambetta"])
    assert.ok(shipped.families.some((item) => item.family === name), name);
});

// A Fontshare family: a file entry of the official zip, the same license text for every family.
const zipUrl = "https://api.fontshare.com/v2/fonts/download/fixture-grotesk";
async function fontshareFile(directory) {
  const file = path.join(directory, "fontshare.json");
  const entry = (name) => `FixtureGrotesk_Complete/Fonts/WEB/fonts/${name}.ttf`;
  await writeFile(file, JSON.stringify({ version: 1, foundries: { fontshare: { name: "Fontshare" } }, licenses: { "ITF-FFL": { text: "ITF Free Font License (FFL)\nVersion 2.0 - fixture text" } }, families: [{
    id: "fixture-grotesk", family: "Fixture Grotesk", slug: "fixture-grotesk", foundry: "fontshare", category: "sans-serif", classes: ["grotesk", "sans"], version: "1.0.0",
    source: "https://www.fontshare.com/fonts/fixture-grotesk",
    license: { type: "ITF-FFL", url: "https://www.fontshare.com/fonts/fixture-grotesk", attribution: "Fixture Grotesk by Someone, Indian Type Foundry (Fontshare)." },
    faces: [{ weight: 400, style: "normal", entry: entry("FixtureGrotesk-Regular"), bytes: fixtureFont.length }, { weight: 700, style: "normal", entry: entry("FixtureGrotesk-Bold"), bytes: fixtureFont.length }],
  }] }));
  return file;
}
const fixtureZip = zipSync({ "FixtureGrotesk_Complete/Fonts/WEB/fonts/FixtureGrotesk-Regular.ttf": new Uint8Array(fixtureFont), "FixtureGrotesk_Complete/Fonts/WEB/fonts/FixtureGrotesk-Bold.ttf": new Uint8Array(fixtureFont) });

test("a Fontshare face is read from the official zip when used, kept as shipped, listed with its ITF license, and marked machine-only", async (t) => {
  const directory = await dataRoot(t);
  const calls = [];
  const fetchImpl = async (url, init) => {
    calls.push(url);
    assert.equal(init.headers["user-agent"], undefined, "no custom or personal user agent");
    if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse(googleList, url);
    if (url === zipUrl) return new Response(fixtureZip, { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, foundryFile: await fontshareFile(directory) });
  const face = (await catalog.list({ limit: 10 })).families.find((item) => item.id === "fixture-grotesk");
  assert.equal(face.license, "ITF-FFL");
  assert.equal(face.foundry, "Fontshare");
  assert.match(face.licenseDetails.text, /ITF Free Font License \(FFL\)/);
  assert.deepEqual(calls, ["https://api.fontsource.org/v1/fonts?type=google"], "listing fetches no font file");

  await catalog.ensureFace({ id: "fixture-grotesk", weight: 400, text: "Hi" });
  await catalog.ensureFace({ id: "fixture-grotesk", weight: 700, text: "Hi" });
  assert.deepEqual(calls.slice(1), [zipUrl], "two faces of one family read the zip once");
  const saved = await catalog.cachedEntries();
  assert.equal(saved.length, 2);
  assert.equal(saved[0].license, "ITF-FFL");
  assert.match(saved[0].licenseDetails.text, /ITF Free Font License/);
  const bytes = await readFile((await catalog.file(saved[0].url)).path);
  assert.ok(bytes.equals(fixtureFont), "the file is stored exactly as shipped");
  assert.equal(await catalog.machineOnly(saved[0].url), true);
  assert.equal(await catalog.machineOnly("/api/fonts/Inter-400.ttf"), false);
});

test("a share link's font list leaves out machine-only faces and names their family", () => {
  const { fonts, errors } = withoutMachineOnly([{ family: "Inter", license: "OFL-1.1" }, { family: "Satoshi", license: "ITF-FFL" }, { family: "Satoshi", license: "ITF-FFL" }], []);
  assert.deepEqual(fonts, [{ family: "Inter", license: "OFL-1.1" }]);
  assert.equal(errors.length, 1);
  assert.match(errors[0].error, /^Satoshi is licensed for use on the owner's machine only/);
  assert.deepEqual(withoutMachineOnly([{ family: "Inter", license: "OFL-1.1" }], undefined), { fonts: [{ family: "Inter", license: "OFL-1.1" }], errors: [] });
});

test("a Fontshare zip that lacks the face is refused and saves nothing", async (t) => {
  const directory = await dataRoot(t);
  const fetchImpl = async (url) => {
    if (url === "https://api.fontsource.org/v1/fonts?type=google") return jsonResponse(googleList, url);
    if (url === zipUrl) return new Response(zipSync({ "FixtureGrotesk_Complete/Fonts/WEB/fonts/Other.ttf": new Uint8Array(fixtureFont) }), { status: 200 });
    throw new Error(`Unexpected fetch: ${url}`);
  };
  const catalog = await createFontCatalog({ dataRoot: directory, fetchImpl, foundryFile: await fontshareFile(directory) });
  await assert.rejects(catalog.ensureFace({ id: "fixture-grotesk", weight: 400, text: "Hi" }), /no longer holds this face/);
  assert.deepEqual(await catalog.cachedEntries(), []);
});
