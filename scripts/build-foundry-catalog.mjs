// Hand-run, needs network: builds assets/foundry-fonts.json, kino's catalog of open-license
// typefaces from independent foundries (Velvetyne, Collletttivo, The League of Moveable Type and
// other makers), next to the Google Fonts catalog. Runtime fetches only the faces a project uses.
//
//   node scripts/build-foundry-catalog.mjs            writes assets/foundry-fonts.json
//   node scripts/build-foundry-catalog.mjs --survey   prints what each repo holds, writes nothing
//
// A family is added only when its repository holds a license file whose text is the SIL Open Font
// License 1.1 (the check is on the text, not on the repository's license label). The license text
// and credit go into the catalog with the family. Each face is pinned to a commit and a SHA-256
// of its bytes, so the runtime download is checked against what was read here.
// GITHUB_TOKEN (or a logged-in `gh`) raises GitHub's API rate limit; no account detail is sent.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { create as createFont } from "fontkit";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT = path.join(root, "assets", "foundry-fonts.json");
const UA = "kino-font-catalog-build";
const survey = process.argv.includes("--survey");

// The foundries and their sites.
const FOUNDRIES = {
  velvetyne: { name: "Velvetyne Type Foundry", url: "https://velvetyne.fr" },
  collletttivo: { name: "Collletttivo", url: "https://www.collletttivo.it" },
  league: { name: "The League of Moveable Type", url: "https://www.theleagueofmoveabletype.com" },
  independent: { name: "Independent makers", url: "https://github.com" },
};

// Classes: blackletter, brush, condensed, display, editorial-serif, extended, grotesk, humanist,
// mono, pixel, rounded, script, serif, sans, slab, stencil, geometric, heavy, quirky, decorative.
// A repository entry: [foundry, owner/repo, id, classes, family name]. The classes were set by eye
// from a specimen of each face (a name or a class starting with "!" is removed from the measured
// ones: only "mono" is measured, from the font's fixed pitch). The family name comes from the
// font files unless given. Faces with no space glyph or no letters were left out.
const REPOS = [
  ["velvetyne", "velvetyne/Daubenton", "daubenton", ["display", "serif", "caps", "!mono"]],
  ["velvetyne", "velvetyne/Boeticher", "boeticher", ["display", "slab", "caps", "condensed", "decorative", "!mono"], "Boeticher"],
  ["velvetyne", "velvetyne/Format_1452", "format-1452", ["sans", "display", "quirky", "!mono"], "Format 1452"],
  ["velvetyne", "velvetyne/Victorianna", "victorianna", ["serif", "display", "decorative", "!mono"], "Victorianna"],
  ["velvetyne", "velvetyne/Mourier", "mourier", ["decorative", "display", "!mono"]],
  ["velvetyne", "velvetyne/Lment_", "lment", ["display", "extended", "quirky", "techno", "caps", "!mono"], "Lment"],
  ["velvetyne", "velvetyne/runic", "runic", ["decorative", "display", "quirky", "caps", "!mono"], "Runic Sans"],
  ["velvetyne", "velvetyne/courrrier", "courrrier", ["mono", "typewriter", "slab", "quirky"]],
  ["velvetyne", "velvetyne/Trickster", "trickster", ["display", "heavy", "quirky", "serif", "!mono"]],
  ["velvetyne", "velvetyne/Commune-Nuit-Debout", "commune-nuit-debout", ["display", "condensed", "heavy", "grotesk", "!mono"]],
  ["velvetyne", "velvetyne/Typefesse", "typefesse", ["display", "heavy", "quirky", "caps", "!mono"], "Typefesse"],
  ["velvetyne", "velvetyne/Sporting-Grotesque", "sporting-grotesque", ["grotesk", "sans", "extended", "!mono"]],
  ["collletttivo", "Collletttivo/absans", "absans", ["sans", "grotesk", "!mono"]],
  ["collletttivo", "Collletttivo/apfel-grotezk", "apfel-grotezk", ["grotesk", "sans", "quirky", "!mono"]],
  ["collletttivo", "Collletttivo/aujournuit", "aujournuit", ["display", "condensed", "serif", "!mono"]],
  ["collletttivo", "Collletttivo/borges", "borges", ["pixel", "decorative", "display", "!mono"], "Borges Pixel"],
  ["collletttivo", "Collletttivo/coconat", "coconat", ["display", "serif", "!mono"]],
  ["collletttivo", "Collletttivo/halibut", "halibut", ["display", "serif", "!mono"]],
  ["collletttivo", "Collletttivo/mattone", "mattone", ["display", "extended", "heavy", "sans", "!mono"]],
  ["collletttivo", "Collletttivo/mazius-display", "mazius-display", ["editorial-serif", "serif", "display", "!mono"]],
  ["collletttivo", "Collletttivo/messapia", "messapia", ["serif", "display", "extended", "!mono"]],
  ["collletttivo", "Collletttivo/necto-mono", "necto-mono", ["mono", "grotesk"]],
  ["collletttivo", "Collletttivo/ortica", "ortica", ["editorial-serif", "serif", "display", "!mono"], "Ortica"],
  ["collletttivo", "Collletttivo/ribes", "ribes", ["sans", "geometric", "!mono"]],
  ["collletttivo", "Collletttivo/ronzino", "ronzino", ["grotesk", "sans", "!mono"]],
  ["collletttivo", "Collletttivo/sinistre", "sinistre", ["display", "serif", "!mono"]],
  ["collletttivo", "Collletttivo/sneaky-times", "sneaky-times", ["editorial-serif", "serif", "display", "!mono"]],
  ["collletttivo", "Collletttivo/sprat", "sprat", ["serif", "display", "extended", "!mono"]],
  ["independent", "rektdeckard/departure-mono", "departure-mono", ["mono", "pixel"]],
  ["independent", "eigilnikolajsen/commit-mono", "commit-mono", ["mono", "grotesk"], "Commit Mono"],
];

const OFL_TEXT = /SIL Open Font License,?\s*(?:Version\s*|v\s*)1\.1/i;
const LICENSE_FILE = /^(?:.*\/)?(?:OFL|LICEN[SC]E|COPYING)[^/]*$/i;
const SKIP_DIR = /(?:^|\/)(?:source|sources|backup|proof|proofs|webfonts?|web|woff2?|variable|vf|docs?|documentation|document fonts|specimen|test|tests|node_modules|\.github)(?:\/|$)/i;
const MAX_FACES = 8;
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

let token = process.env.GITHUB_TOKEN;
if (!token) { try { token = execFileSync("gh", ["auth", "token"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim(); } catch { token = ""; } }
const headers = { "user-agent": UA, ...(token ? { authorization: `Bearer ${token}` } : {}) };

async function json(url) {
  const response = await fetch(url, { headers });
  if (!response.ok) throw new Error(`${url} answered ${response.status}`);
  return response.json();
}
async function bytesOf(url) {
  const response = await fetch(url, { headers: { "user-agent": UA } });
  if (!response.ok) throw new Error(`${url} answered ${response.status}`);
  return new Uint8Array(await response.arrayBuffer());
}
const rawUrl = (repo, sha, file) => `https://raw.githubusercontent.com/${repo}/${sha}/${file.split("/").map(encodeURIComponent).join("/")}`;

async function googleIds() {
  const list = await (await fetch("https://api.fontsource.org/v1/fonts?type=google", { headers: { "user-agent": UA } })).json();
  return new Set(list.map((entry) => entry.id));
}

// What the font file says about its shape: monospaced, narrow or wide, weight, italic.
function measure(bytes) {
  const font = createFont(Buffer.from(bytes));
  const upm = font.unitsPerEm;
  const widths = [...font.glyphsForString("abcdefghijklmnopqrstuvwxyz")].map((glyph) => glyph.advanceWidth / upm);
  const average = widths.reduce((sum, width) => sum + width, 0) / widths.length;
  const os2 = font["OS/2"] ?? {};
  const style = /italic|oblique/i.test(String(font.subfamilyName ?? "")) || (font.italicAngle ?? 0) < -2 ? "italic" : "normal";
  return {
    family: String(font.familyName ?? "").trim(), weight: Number(os2.usWeightClass) || 400, style,
    fixed: Boolean(font.post?.isFixedPitch) || Math.max(...widths) - Math.min(...widths) < 0.001,
    width: Number(average.toFixed(3)), variable: Object.keys(font.variationAxes ?? {}).length > 0,
  };
}

async function buildFamily([foundry, repo, id, classes, nameOverride], taken) {
  const info = await json(`https://api.github.com/repos/${repo}`);
  const branch = info.default_branch;
  const commit = (await json(`https://api.github.com/repos/${repo}/commits/${branch}`)).sha;
  const tree = (await json(`https://api.github.com/repos/${repo}/git/trees/${commit}?recursive=1`)).tree.filter((node) => node.type === "blob");
  // The license: a file whose text is the OFL 1.1.
  let license = null;
  for (const node of tree.filter((item) => LICENSE_FILE.test(item.path) && item.size < 40_000 && !SKIP_DIR.test(item.path)).slice(0, 4)) {
    const text = new TextDecoder().decode(await bytesOf(rawUrl(repo, commit, node.path)));
    if (OFL_TEXT.test(text)) { license = { path: node.path, text: text.replace(/\r\n/g, "\n").trim() }; break; }
  }
  if (!license) return { skipped: `${repo}: no OFL 1.1 license file` };
  // Faces: static .ttf, else .otf, one file per name, outside source and web folders.
  const files = tree.filter((node) => /\.(ttf|otf)$/i.test(node.path) && !SKIP_DIR.test(node.path) && node.size < 6_000_000);
  const byName = new Map();
  for (const node of files) {
    const name = node.path.split("/").pop().replace(/\.(ttf|otf)$/i, "");
    const better = !byName.has(name) || (/\.ttf$/i.test(node.path) && !/\.ttf$/i.test(byName.get(name).path));
    if (better) byName.set(name, node);
  }
  const measured = [];
  for (const node of byName.values()) {
    const bytes = await bytesOf(rawUrl(repo, commit, node.path));
    try { measured.push({ node, bytes, ...measure(bytes) }); } catch { /* not a font kino can read */ }
  }
  if (!measured.length) return { skipped: `${repo}: no usable font files` };
  // One family: the name most files share.
  const counts = new Map();
  for (const face of measured) counts.set(face.family, (counts.get(face.family) ?? 0) + 1);
  const fileFamily = [...counts].sort((a, b) => b[1] - a[1] || a[0].length - b[0].length)[0][0];
  const family = nameOverride ?? fileFamily;
  const picked = new Map();
  for (const face of measured.filter((item) => item.family === fileFamily && !item.variable)) {
    const key = `${face.weight}-${face.style}`;
    if (!picked.has(key)) picked.set(key, face);
  }
  const faces = [...picked.values()].sort((a, b) => a.weight - b.weight || a.style.localeCompare(b.style)).slice(0, MAX_FACES);
  if (!faces.length) return { skipped: `${repo}: only variable fonts` };
  const kinds = new Set(classes.filter((kind) => !kind.startsWith("!")));
  if (faces.some((face) => face.fixed) && !classes.includes("!mono")) kinds.add("mono");
  // A family with one upright weight is listed at 400 (the weight a set_font call asks for first),
  // whatever its file's weight class says; its italic, if any, is 400 italic.
  const uprightWeights = new Set(faces.filter((face) => face.style === "normal").map((face) => face.weight));
  if (uprightWeights.size <= 1) for (const face of faces) face.weight = 400;
  const slug = id;
  if (taken.has(slug)) return { skipped: `${repo}: ${slug} is already a Google Fonts id` };
  // The credit is the copyright line of the license file ("Copyright (c) 2023 ..."), not the
  // license's own "copyright statement(s)" wording; a file with no such line is credited to its repository.
  const credit = license.text.split("\n").find((line) => /^copyright\s*(?:\(c\)|©|\d)/i.test(line.trim())) ?? `${FOUNDRIES[foundry]?.name ?? foundry}, https://github.com/${repo}`;
  return {
    family: {
      id: slug, family, foundry, category: kinds.has("mono") ? "monospace" : kinds.has("script") || kinds.has("brush") ? "handwriting" : kinds.has("serif") || kinds.has("editorial-serif") || kinds.has("slab") ? "serif" : kinds.has("display") && !kinds.has("sans") && !kinds.has("grotesk") ? "display" : "sans-serif",
      classes: [...kinds].sort(), version: "1.0.0", source: `https://github.com/${repo}`, commit,
      license: { type: "OFL-1.1", url: `https://github.com/${repo}/blob/${commit}/${license.path.split("/").map(encodeURIComponent).join("/")}`, attribution: credit.trim().slice(0, 400), text: license.text.slice(0, 12_000) },
      faces: faces.map((face) => ({ weight: face.weight, style: face.style, file: face.node.path, bytes: face.bytes.length, sha256: sha256(face.bytes) })),
    },
  };
}

const taken = await googleIds();
const families = [], skipped = [];
for (const entry of REPOS) {
  try {
    const result = await buildFamily(entry, taken);
    if (result.skipped) { skipped.push(result.skipped); continue; }
    families.push(result.family);
    const f = result.family;
    console.log(`${f.foundry}/${f.id}: ${f.family} [${f.classes.join(", ")}] ${f.faces.map((face) => `${face.weight}${face.style === "italic" ? "i" : ""}`).join(" ")}`);
  } catch (error) { skipped.push(`${entry[1]}: ${error.message}`); }
}
for (const line of skipped) console.log(`skipped ${line}`);
if (!survey) {
  families.sort((a, b) => a.family.localeCompare(b.family));
  const used = new Set(families.map((family) => family.foundry));
  const foundries = Object.fromEntries(Object.entries(FOUNDRIES).filter(([key]) => used.has(key)));
  await writeFile(OUT, `${JSON.stringify({ version: 1, note: "Open-license (SIL OFL 1.1) typefaces from independent foundries. Built by scripts/build-foundry-catalog.mjs; every face is pinned to a commit and a SHA-256.", foundries, families }, null, 1)}\n`);
  console.log(`wrote ${path.relative(root, OUT)}: ${families.length} families, ${families.reduce((sum, family) => sum + family.faces.length, 0)} faces`);
}
