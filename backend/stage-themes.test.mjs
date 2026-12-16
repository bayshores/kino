// Stage Theme pack manager tests: manifest validation, discovery, folder/zip/registry installs,
// cross-platform traversal/symlink/hidden-file/size guards, uninstalls, Range asset streaming,
// and HTTP route wiring.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import http from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { zipSync } from "fflate";
import { createApiRoutes } from "./api-routes.mjs";
import { forbidden, json } from "./http-utils.mjs";
import {
  clearStageThemeCache,
  fetchStageThemeRegistry,
  installStageThemeFromFolder,
  installStageThemeFromPack,
  installStageThemeFromZip,
  listStageThemes,
  readStageThemeAsset,
  sendStageThemeAsset,
  STAGE_THEME_LIST_MAX_BYTES,
  STAGE_THEME_MAX_FILES,
  uninstallStageTheme,
  validateStageThemeManifest,
} from "./stage-themes.mjs";

const SAMPLE_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 40"><rect width="120" height="40" fill="#111"/></svg>';
const SAMPLE_MP4 = Buffer.from("00000018667479706d703432000000006d70343269736f6d", "hex");
const SAMPLE_WEBP = Buffer.from("RIFF\x10\x00\x00\x00WEBPVP8 \x04\x00\x00\x00\x00\x00\x00\x00", "latin1");

function sampleManifest(overrides = {}) {
  return {
    version: 1,
    id: "midnight-drift",
    name: "Midnight Drift",
    tagline: "quiet frames after dark.",
    placeholder: "Drop a prompt or clip...",
    cta: "Make it",
    mode: "dark",
    dock: "tahoe-glass",
    alignment: "center",
    accent: "#6B8EAE",
    scrim: 0.22,
    video: "loop.mp4",
    poster: "poster.webp",
    hero: "hero.svg",
    author: "kino",
    easterEgg: false,
    ...overrides,
  };
}

async function tempWork(t) {
  const dir = await mkdtemp(path.join(tmpdir(), "kino-stage-themes-test-"));
  t.after(async () => {
    clearStageThemeCache();
    await rm(dir, { recursive: true, force: true });
  });
  return dir;
}

async function writePackFolder(folder, manifest, { video = SAMPLE_MP4, poster = SAMPLE_WEBP, hero = SAMPLE_SVG, extra = {} } = {}) {
  await mkdir(folder, { recursive: true });
  await writeFile(path.join(folder, "manifest.json"), JSON.stringify(manifest, null, 2));
  if (video !== null) await writeFile(path.join(folder, "loop.mp4"), video);
  if (poster !== null) await writeFile(path.join(folder, "poster.webp"), poster);
  if (hero !== null) await writeFile(path.join(folder, "hero.svg"), hero);
  for (const [rel, content] of Object.entries(extra)) {
    const dest = path.join(folder, rel);
    await mkdir(path.dirname(dest), { recursive: true });
    await writeFile(dest, content);
  }
}

// Builds a minimal uncompressed ZIP archive with exact raw entry names and Unix external attributes.
function buildRawZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  for (const entry of entries) {
    const nameBytes = Buffer.from(entry.name, "utf8");
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data ?? "");
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(0, 8);
    local.writeUInt32LE(0, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBytes.length, 26);
    local.writeUInt16LE(0, 28);
    localParts.push(local, nameBytes, data);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(entry.madeBy ?? (3 << 8) | 20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt32LE(0, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(entry.unpacked ?? data.length, 24);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(((entry.externalAttr ?? (0o100644 << 16)) >>> 0), 38);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, nameBytes);
    offset += local.length + nameBytes.length + data.length;
  }
  const cdBuffer = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdBuffer.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...localParts, cdBuffer, eocd]);
}

test("manifest validation normalizes valid v1 manifests and rejects unsafe or out-of-range fields", () => {
  const valid = validateStageThemeManifest(sampleManifest({ scrim: 0.35, alignment: "left", dock: "whisper-rail" }));
  assert.equal(valid.id, "midnight-drift");
  assert.equal(valid.scrim, 0.35);
  assert.equal(valid.alignment, "left");
  assert.equal(valid.dock, "whisper-rail");

  const refused = (raw, pattern) => assert.throws(
    () => validateStageThemeManifest(raw),
    (error) => error.status === 400 && pattern.test(error.message),
  );
  refused(null, /JSON object/);
  refused(sampleManifest({ version: 2 }), /version must be 1/);
  refused(sampleManifest({ id: "../escape" }), /Stage theme id/);
  refused(sampleManifest({ id: "con" }), /Stage theme id/);
  refused(sampleManifest({ name: "" }), /"name"/);
  refused(sampleManifest({ tagline: "line1\nline2" }), /"tagline"/);
  refused(sampleManifest({ dock: "unknown-dock" }), /"dock"/);
  refused(sampleManifest({ accent: "blue" }), /6-digit hex/);
  refused(sampleManifest({ scrim: 0.9 }), /0 to 0\.7/);
  refused(sampleManifest({ video: "other.mp4" }), /"loop\.mp4"/);
  refused(sampleManifest({ easterEgg: "yes" }), /true or false/);
});

test("listStageThemes merges built-in and user packs without creating missing directories", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  await writePackFolder(path.join(builtinDir, "rain-glass"), sampleManifest({ id: "rain-glass", name: "Rain Glass", builtin: true }));

  const first = await listStageThemes(dataDir, { builtinDir });
  assert.equal(first.length, 1);
  assert.equal(first[0].id, "rain-glass");
  assert.equal(first[0].builtin, true);
  assert.equal(first[0].installed, true);
  assert.equal(first[0].videoUrl, "/api/stage-themes/rain-glass/loop.mp4");
  assert.equal(first[0].posterUrl, "/api/stage-themes/rain-glass/poster.webp");
  assert.equal(first[0].heroUrl, "/api/stage-themes/rain-glass/hero.svg");
  assert.equal(existsSync(path.join(dataDir, "stage-themes")), false, "read-only list must never create user folder");

  // Cached hit returns an identical fresh clone.
  const second = await listStageThemes(dataDir, { builtinDir });
  assert.deepEqual(second, first);
});

test("installStageThemeFromFolder validates, swaps atomically, drops .source.json, and enforces security guards", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  await writePackFolder(path.join(builtinDir, "rain-glass"), sampleManifest({ id: "rain-glass", name: "Rain Glass" }));

  const packSrc = path.join(root, "src-pack");
  await writePackFolder(packSrc, sampleManifest({ id: "studio-mist", name: "Studio Mist", tagline: "first version." }));

  const installed = await installStageThemeFromFolder(dataDir, packSrc, { builtinDir });
  assert.equal(installed.id, "studio-mist");
  assert.equal(installed.builtin, false);
  assert.equal(installed.source, null);
  assert.equal(installed.urls.poster, "/api/stage-themes/studio-mist/poster.webp");

  // Reinstall from folder replaces cleanly and drops any prior .source.json.
  await writeFile(path.join(dataDir, "stage-themes", "studio-mist", ".source.json"), JSON.stringify({ repo: "a/b", tag: "v1" }));
  await writePackFolder(packSrc, sampleManifest({ id: "studio-mist", name: "Studio Mist v2", tagline: "second version." }));
  const upgraded = await installStageThemeFromFolder(dataDir, packSrc, { builtinDir });
  assert.equal(upgraded.name, "Studio Mist v2");
  assert.equal(upgraded.source, null);
  assert.equal(existsSync(path.join(dataDir, "stage-themes", "studio-mist", ".source.json")), false);

  // Refuse overwriting built-in id.
  const builtinClone = path.join(root, "builtin-clone");
  await writePackFolder(builtinClone, sampleManifest({ id: "rain-glass" }));
  await assert.rejects(
    installStageThemeFromFolder(dataDir, builtinClone, { builtinDir }),
    (error) => error.status === 409 && /built-in/.test(error.message),
  );

  // Refuse relative paths.
  await assert.rejects(
    installStageThemeFromFolder(dataDir, "relative/folder", { builtinDir }),
    (error) => error.status === 400 && /absolute path/.test(error.message),
  );

  // Refuse hidden files.
  const hiddenPack = path.join(root, "hidden-pack");
  await writePackFolder(hiddenPack, sampleManifest({ id: "hidden-test" }), { extra: { ".source.json": "{}" } });
  await assert.rejects(
    installStageThemeFromFolder(dataDir, hiddenPack, { builtinDir }),
    (error) => error.status === 400 && /hidden file/.test(error.message),
  );

  // Refuse symlinks inside folder and symlinked root folder.
  const symlinkPack = path.join(root, "symlink-pack");
  await writePackFolder(symlinkPack, sampleManifest({ id: "link-test" }));
  await symlink(path.join(symlinkPack, "manifest.json"), path.join(symlinkPack, "link.txt"));
  await assert.rejects(
    installStageThemeFromFolder(dataDir, symlinkPack, { builtinDir }),
    (error) => error.status === 400 && /symbolic link/.test(error.message),
  );
  const linkRoot = path.join(root, "link-root");
  await symlink(packSrc, linkRoot);
  await assert.rejects(
    installStageThemeFromFolder(dataDir, linkRoot, { builtinDir }),
    (error) => error.status === 400 && /symbolic link/.test(error.message),
  );

  // Refuse script tags inside hero.svg.
  const scriptSvgPack = path.join(root, "script-svg-pack");
  await writePackFolder(scriptSvgPack, sampleManifest({ id: "bad-svg" }), {
    hero: '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>',
  });
  await assert.rejects(
    installStageThemeFromFolder(dataDir, scriptSvgPack, { builtinDir }),
    (error) => error.status === 400 && /scripts/.test(error.message),
  );

  // Refuse exceeding max file count (30).
  const manyFilesPack = path.join(root, "many-files");
  const extra = {};
  for (let i = 0; i < STAGE_THEME_MAX_FILES; i += 1) extra[`f${i}.txt`] = "ok";
  await writePackFolder(manyFilesPack, sampleManifest({ id: "too-many" }), { extra });
  await assert.rejects(
    installStageThemeFromFolder(dataDir, manyFilesPack, { builtinDir }),
    (error) => error.status === 400 && /more than 30 files/.test(error.message),
  );
});

test("installStageThemeFromZip extracts safe zips and rejects traversal, symlinks, drive letters, backslashes, and hidden files", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  await mkdir(builtinDir, { recursive: true });

  // Flat zip from buffer.
  const flatZip = zipSync({
    "manifest.json": Buffer.from(JSON.stringify(sampleManifest({ id: "zip-flat", name: "Zip Flat" }))),
    "loop.mp4": SAMPLE_MP4,
    "poster.webp": SAMPLE_WEBP,
    "hero.svg": Buffer.from(SAMPLE_SVG),
  });
  const flatInstalled = await installStageThemeFromZip(dataDir, flatZip, { builtinDir });
  assert.equal(flatInstalled.id, "zip-flat");
  assert.equal(flatInstalled.files.video, "loop.mp4");

  // Single-root-folder zip from file path.
  const wrappedZip = zipSync({
    "zip-wrap/manifest.json": Buffer.from(JSON.stringify(sampleManifest({ id: "zip-wrap", name: "Zip Wrap" }))),
    "zip-wrap/poster.webp": SAMPLE_WEBP,
    "zip-wrap/hero.svg": Buffer.from(SAMPLE_SVG),
    "zip-wrap/loop.mp4": SAMPLE_MP4,
  });
  const zipFile = path.join(root, "pack.zip");
  await writeFile(zipFile, wrappedZip);
  const wrappedInstalled = await installStageThemeFromZip(dataDir, zipFile, { builtinDir });
  assert.equal(wrappedInstalled.id, "zip-wrap");

  const validEntry = { name: "manifest.json", data: JSON.stringify(sampleManifest({ id: "bad-zip" })) };
  const badZips = [
    ["traversal", buildRawZip([validEntry, { name: "../escape.txt", data: "x" }]), /not allowed/],
    ["absolute root", buildRawZip([validEntry, { name: "/etc/passwd", data: "x" }]), /absolute or contain drive/],
    ["drive letter", buildRawZip([validEntry, { name: "C:/evil.txt", data: "x" }]), /absolute or contain drive/],
    ["backslash", buildRawZip([validEntry, { name: "sub\\evil.txt", data: "x" }]), /backslashes/],
    ["hidden file", buildRawZip([validEntry, { name: ".source.json", data: "{}" }]), /hidden file/],
    ["windows reserved", buildRawZip([validEntry, { name: "NUL.txt", data: "x" }]), /reserved on Windows/],
    ["unix symlink", buildRawZip([validEntry, { name: "link.txt", data: "/etc/passwd", externalAttr: ((0o120777 << 16) >>> 0) }]), /symbolic links/],
    ["declared over 25 MB", buildRawZip([validEntry, { name: "huge.bin", data: "x", unpacked: 26 * 1024 * 1024 }]), /25 MB size limit/],
  ];
  for (const [label, archive, pattern] of badZips) {
    await assert.rejects(
      installStageThemeFromZip(dataDir, archive, { builtinDir }),
      (error) => error.status === 400 && pattern.test(error.message),
      `zip guard failed for ${label}`,
    );
  }
});

test("registry list & pack install enforce host, no-redirect, size cap, subpath extraction, and .source.json", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  await mkdir(builtinDir, { recursive: true });
  clearStageThemeCache();

  // Registry fetch parses valid entries (including multi-segment paths like "packs/<id>"), drops malformed ones, keeps first duplicate id.
  const registryPayload = {
    version: 1,
    packs: [
      { id: "ocean-fog", name: "Ocean Fog", tagline: "salt air.", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "ocean-fog", accent: "#5A7D9A" },
      { id: "ocean-fog", name: "Duplicate", tagline: "ignored.", repo: "other/repo", tag: "v2.0.0" },
      { id: "tokyo-overpass", name: "Tokyo Overpass", tagline: "midnight sodium drift.", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "packs/tokyo-overpass", accent: "#6B8EAE" },
      { id: "bad-path", name: "Bad", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "../escape" },
      { id: "bad-hidden", name: "Bad Hidden", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "packs/.hidden" },
      { id: "bad-reserved", name: "Bad Reserved", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "packs/con" },
      { id: "too-deep", name: "Too Deep", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "a/b/c/d/e" },
    ],
  };
  const listed = await fetchStageThemeRegistry({
    fetchImpl: async (url, init) => {
      assert.equal(init.redirect, "manual");
      assert.ok(url.startsWith("https://raw.githubusercontent.com/"));
      return new Response(JSON.stringify(registryPayload), { status: 200 });
    },
  });
  assert.equal(listed.stale, false);
  assert.deepEqual(listed.packs.map((pack) => [pack.id, pack.path]), [
    ["ocean-fog", "ocean-fog"],
    ["tokyo-overpass", "packs/tokyo-overpass"],
  ]);

  // Network failure or redirect falls back to last valid list.
  const redirectFallback = await fetchStageThemeRegistry({
    fetchImpl: async () => new Response(null, { status: 302, headers: { location: "https://example.com" } }),
  });
  assert.equal(redirectFallback.stale, true);
  assert.equal(redirectFallback.packs.length, 2);
  assert.equal(redirectFallback.packs[0].id, "ocean-fog");

  // Oversized list (> 256 KB) is refused cleanly and falls back.
  const oversized = await fetchStageThemeRegistry({
    fetchImpl: async () => new Response("x".repeat(STAGE_THEME_LIST_MAX_BYTES + 10), { status: 200 }),
  });
  assert.equal(oversized.stale, true);
  assert.match(oversized.error, /byte limit/);

  // Pack install from codeload monorepo zip (ignores outer .gitignore, extracts only subpath, writes .source.json).
  const repoZip = zipSync({
    "kino-stage-themes-1.0.0/.gitignore": Buffer.from("node_modules\n"),
    "kino-stage-themes-1.0.0/README.md": Buffer.from("# themes\n"),
    "kino-stage-themes-1.0.0/ocean-fog/manifest.json": Buffer.from(JSON.stringify(sampleManifest({ id: "ocean-fog", name: "Ocean Fog" }))),
    "kino-stage-themes-1.0.0/ocean-fog/loop.mp4": SAMPLE_MP4,
    "kino-stage-themes-1.0.0/ocean-fog/poster.webp": SAMPLE_WEBP,
    "kino-stage-themes-1.0.0/ocean-fog/hero.svg": Buffer.from(SAMPLE_SVG),
  });
  const installed = await installStageThemeFromPack(dataDir, { id: "ocean-fog" }, {
    builtinDir,
    fetchImpl: async (url, init) => {
      assert.equal(url, "https://codeload.github.com/bayshores/kino-stage-themes/zip/refs/tags/v1.0.0");
      assert.equal(init.redirect, "manual");
      return new Response(repoZip, { status: 200 });
    },
  });
  assert.equal(installed.id, "ocean-fog");
  assert.deepEqual(installed.source, { repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "ocean-fog" });
  const savedSource = JSON.parse(await readFile(path.join(dataDir, "stage-themes", "ocean-fog", ".source.json"), "utf8"));
  assert.deepEqual(savedSource, { repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "ocean-fog" });

  // Multi-segment subpath ("packs/tokyo-overpass") installs cleanly and round-trips through .source.json and listStageThemes.
  const nestedRepoZip = zipSync({
    "kino-stage-themes-1.0.0/.gitignore": Buffer.from("node_modules\n"),
    "kino-stage-themes-1.0.0/packs/tokyo-overpass/manifest.json": Buffer.from(JSON.stringify(sampleManifest({ id: "tokyo-overpass", name: "Tokyo Overpass" }))),
    "kino-stage-themes-1.0.0/packs/tokyo-overpass/loop.mp4": SAMPLE_MP4,
    "kino-stage-themes-1.0.0/packs/tokyo-overpass/poster.webp": SAMPLE_WEBP,
    "kino-stage-themes-1.0.0/packs/tokyo-overpass/hero.svg": Buffer.from(SAMPLE_SVG),
  });
  const nestedInstalled = await installStageThemeFromPack(dataDir, { id: "tokyo-overpass", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "packs/tokyo-overpass" }, {
    builtinDir,
    fetchImpl: async () => new Response(nestedRepoZip, { status: 200 }),
  });
  assert.equal(nestedInstalled.id, "tokyo-overpass");
  assert.deepEqual(nestedInstalled.source, { repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "packs/tokyo-overpass" });
  const listedAfterNested = await listStageThemes(dataDir, { builtinDir });
  assert.deepEqual(listedAfterNested.find((entry) => entry.id === "tokyo-overpass")?.source, {
    repo: "bayshores/kino-stage-themes",
    tag: "v1.0.0",
    path: "packs/tokyo-overpass",
  });

  // Unsafe multi-segment subpaths are rejected.
  for (const badPath of ["../escape", "packs/../escape", "/packs/tokyo", "packs/tokyo/", "packs\\tokyo", "packs/.hidden", "packs/con", "a/b/c/d/e"]) {
    await assert.rejects(
      installStageThemeFromPack(dataDir, { id: "tokyo-overpass", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: badPath }, {
        builtinDir,
        fetchImpl: async () => new Response(nestedRepoZip, { status: 200 }),
      }),
      (error) => error.status === 400,
      `bad subpath should be rejected: ${badPath}`,
    );
  }

  // Mismatched manifest id in tag is refused and installs nothing.
  await assert.rejects(
    installStageThemeFromPack(dataDir, { id: "wrong-id", repo: "bayshores/kino-stage-themes", tag: "v1.0.0", path: "ocean-fog" }, {
      builtinDir,
      fetchImpl: async () => new Response(repoZip, { status: 200 }),
    }),
    (error) => error.status === 400 && /does not match expected pack/.test(error.message),
  );
  assert.equal(existsSync(path.join(dataDir, "stage-themes", "wrong-id")), false);
});

test("uninstallStageTheme removes user packs and refuses built-in packs", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  await writePackFolder(path.join(builtinDir, "rain-glass"), sampleManifest({ id: "rain-glass" }));
  const customSrc = path.join(root, "custom-src");
  await writePackFolder(customSrc, sampleManifest({ id: "custom-pack" }));
  await installStageThemeFromFolder(dataDir, customSrc, { builtinDir });

  await assert.rejects(
    uninstallStageTheme(dataDir, "rain-glass", { builtinDir }),
    (error) => error.status === 400 && /Built-in/.test(error.message),
  );
  const removed = await uninstallStageTheme(dataDir, "custom-pack", { builtinDir });
  assert.deepEqual(removed, { removed: true, id: "custom-pack" });
  assert.equal(existsSync(path.join(dataDir, "stage-themes", "custom-pack")), false);
  await assert.rejects(
    uninstallStageTheme(dataDir, "custom-pack", { builtinDir }),
    (error) => error.status === 404,
  );
});

test("readStageThemeAsset and HTTP routes serve MP4 Range requests, CSP SVG, and enforce owner access", async (t) => {
  const root = await tempWork(t);
  const builtinDir = path.join(root, "builtin");
  const dataDir = path.join(root, "data");
  const packSrc = path.join(root, "pack-src");
  await writePackFolder(packSrc, sampleManifest({ id: "range-test", name: "Range Test" }));
  await mkdir(builtinDir, { recursive: true });
  await installStageThemeFromFolder(dataDir, packSrc, { builtinDir });

  // Strict allowlist blocks manifest.json and .source.json.
  await assert.rejects(readStageThemeAsset(dataDir, "range-test", "manifest.json", { builtinDir }), (error) => error.status === 404);
  await assert.rejects(readStageThemeAsset(dataDir, "range-test", ".source.json", { builtinDir }), (error) => error.status === 404);

  // Spin up a lightweight HTTP server testing sendStageThemeAsset + createApiRoutes wiring.
  const apiRoutes = createApiRoutes({
    root,
    dataRoot: dataDir,
    mediaRoot: path.join(dataDir, "media"),
    requireOwner: (access) => { if (!access.manageShares) forbidden(); },
  });

  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url, "http://127.0.0.1");
      const parts = url.pathname.split("/").filter(Boolean);
      const access = req.headers["x-test-share"] ? { manageShares: false } : { manageShares: true };
      if (parts[0] === "direct") {
        await sendStageThemeAsset(req, res, dataDir, parts[1], parts[2], { builtinDir });
        return;
      }
      const handled = await apiRoutes.handle(req, res, url, parts, access);
      if (handled === false) json(res, 404, { error: "Not found." });
    } catch (error) {
      json(res, error.status || 500, { error: error.message });
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  const base = `http://127.0.0.1:${server.address().port}`;

  // Full MP4 fetch + ETag 304 + partial 206 Range + 416 out of bounds.
  const fullRes = await fetch(`${base}/direct/range-test/loop.mp4`);
  assert.equal(fullRes.status, 200);
  assert.equal(fullRes.headers.get("content-type"), "video/mp4");
  assert.equal(fullRes.headers.get("accept-ranges"), "bytes");
  const etag = fullRes.headers.get("etag");
  assert.ok(etag);
  assert.deepEqual(Buffer.from(await fullRes.arrayBuffer()), SAMPLE_MP4);

  const cachedRes = await fetch(`${base}/direct/range-test/loop.mp4`, { headers: { "If-None-Match": etag } });
  assert.equal(cachedRes.status, 304);

  const rangeRes = await fetch(`${base}/direct/range-test/loop.mp4`, { headers: { Range: "bytes=0-7" } });
  assert.equal(rangeRes.status, 206);
  assert.equal(rangeRes.headers.get("content-range"), `bytes 0-7/${SAMPLE_MP4.length}`);
  assert.deepEqual(Buffer.from(await rangeRes.arrayBuffer()), SAMPLE_MP4.subarray(0, 8));

  const badRangeRes = await fetch(`${base}/direct/range-test/loop.mp4`, { headers: { Range: "bytes=999-1000" } });
  assert.equal(badRangeRes.status, 416);

  // SVG has sandbox CSP.
  const svgRes = await fetch(`${base}/direct/range-test/hero.svg`);
  assert.equal(svgRes.status, 200);
  assert.equal(svgRes.headers.get("content-type"), "image/svg+xml");
  assert.match(svgRes.headers.get("content-security-policy"), /sandbox/);

  // API route tests: share link refused (403), owner install/list/asset/delete succeed.
  const denied = await fetch(`${base}/api/stage-themes`, { headers: { "x-test-share": "1" } });
  assert.equal(denied.status, 403);

  const pack2Src = path.join(root, "pack2-src");
  await writePackFolder(pack2Src, sampleManifest({ id: "route-pack", name: "Route Pack" }));
  const installRes = await fetch(`${base}/api/stage-themes/install-folder`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ path: pack2Src }),
  });
  assert.equal(installRes.status, 201);
  const installedBody = await installRes.json();
  assert.equal(installedBody.theme.id, "route-pack");

  const listRes = await fetch(`${base}/api/stage-themes`);
  assert.equal(listRes.status, 200);
  const listedBody = await listRes.json();
  assert.ok(listedBody.themes.some((theme) => theme.id === "route-pack"));

  const routeRange = await fetch(`${base}/api/stage-themes/route-pack/loop.mp4`, { headers: { Range: "bytes=4-11" } });
  assert.equal(routeRange.status, 206);
  assert.deepEqual(Buffer.from(await routeRange.arrayBuffer()), SAMPLE_MP4.subarray(4, 12));

  const deleteRes = await fetch(`${base}/api/stage-themes/route-pack`, { method: "DELETE" });
  assert.equal(deleteRes.status, 200);
  assert.deepEqual(await deleteRes.json(), { removed: true, id: "route-pack" });
});
