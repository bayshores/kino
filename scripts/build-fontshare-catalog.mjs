// Hand-run, needs network: adds Fontshare families (Indian Type Foundry, ITF Free Font License 2.0)
// to assets/foundry-fonts.json. No font file is read into the repository: for each family the
// official download zip (https://api.fontshare.com/v2/fonts/download/<slug>) is read here only to
// list its faces and its license, and kino fetches the same zip on demand at the moment a project
// uses a face (backend/font-catalog.mjs).
//
//   node scripts/build-fontshare-catalog.mjs            merges into assets/foundry-fonts.json
//   node scripts/build-fontshare-catalog.mjs --survey   prints what each zip holds, writes nothing
//
// The license text comes from the zip's License/FFL.txt, once under `licenses`, and must be the
// same in every zip (the script stops if one differs). Only the static TTF faces Fontshare ships
// for web use (Fonts/WEB/fonts/*.ttf) are listed; kino never converts, subsets or edits them
// (license section 02), and it never serves them to another machine (backend/index.mjs).
// The API call sends a generic User-Agent and nothing about the person or the project.
import { writeFile, readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { unzipSync } from "fflate";
import { create as createFont } from "fontkit";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OUT = path.join(root, "assets", "foundry-fonts.json");
const UA = "kino-font-catalog-build";
const survey = process.argv.includes("--survey");

// [slug, classes]: set by eye from the API's category and tags (Fontshare's own text), a guess for
// the rest. Classes: see backend/font-classes.mjs.
const FAMILIES = [
  ["clash-display", ["display", "sans", "quirky"]],
  ["clash-grotesk", ["grotesk", "sans"]],
  ["cabinet-grotesk", ["grotesk", "sans", "quirky"]],
  ["zodiak", ["editorial-serif", "serif"]],
  ["panchang", ["extended", "sans", "techno"]],
  ["satoshi", ["geometric", "sans"]],
  ["general-sans", ["grotesk", "sans"]],
  ["switzer", ["grotesk", "sans"]],
  ["synonym", ["humanist", "sans"]],
  ["erode", ["editorial-serif", "serif"]],
  ["gambetta", ["editorial-serif", "serif"]],
  ["sentient", ["editorial-serif", "serif"]],
  ["boska", ["editorial-serif", "serif", "display"]],
  ["bespoke-serif", ["editorial-serif", "serif"]],
  ["supreme", ["grotesk", "sans"]],
  ["author", ["humanist", "sans", "quirky"]],
  ["chillax", ["geometric", "sans", "quirky"]],
  ["ranade", ["humanist", "sans"]],
  ["tanker", ["condensed", "heavy", "display", "sans"]],
  ["array", ["extended", "display", "techno"]],
  ["nippo", ["techno", "sans", "display"]],
  ["technor", ["techno", "sans"]],
  ["excon", ["display", "heavy", "quirky"]],
  ["melodrama", ["display", "quirky"]],
  ["stardom", ["display", "editorial-serif"]],
  ["new-title", ["display", "sans", "quirky"]],
  ["hoover", ["slab"]],
];

const WEIGHTS = { thin: 100, extralight: 200, light: 300, regular: 400, medium: 500, semibold: 600, bold: 700, extrabold: 800, black: 900 };

async function get(url, as) {
  const response = await fetch(url, { headers: { "user-agent": UA, accept: "application/json, application/zip" } });
  if (!response.ok) throw new Error(`${url}: ${response.status}`);
  return as === "json" ? response.json() : new Uint8Array(await response.arrayBuffer());
}

// "Satoshi-BoldItalic.ttf" -> {weight: 700, style: "italic"}; null for anything else (variable files).
function styleOf(file) {
  const token = /-([A-Za-z]+)\.ttf$/.exec(file)?.[1]?.toLowerCase();
  if (!token || token.startsWith("variable")) return null;
  const italic = token.endsWith("italic");
  const weight = WEIGHTS[italic ? token.slice(0, -6) || "regular" : token];
  return weight ? { weight, style: italic ? "italic" : "normal" } : null;
}

const list = (await get("https://api.fontshare.com/v2/fonts?limit=200", "json")).fonts;
const families = [];
let licenseText = "";
for (const [slug, classes] of FAMILIES) {
  const meta = list.find((font) => font.slug === slug);
  if (!meta || meta.license_type !== "itf_ffl") { console.error(`skip ${slug}: not an ITF FFL family on Fontshare`); continue; }
  const zip = await get(`https://api.fontshare.com/v2/fonts/download/${slug}`);
  const files = unzipSync(zip, { filter: (file) => /\/Fonts\/WEB\/fonts\/[^/]+\.ttf$/.test(file.name) || /\/License\/FFL\.txt$/.test(file.name) });
  const text = new TextDecoder().decode(Object.entries(files).find(([name]) => name.endsWith("/License/FFL.txt"))?.[1] ?? new Uint8Array());
  if (!/ITF Free Font License \(FFL\)/.test(text) || !/Version 2\.0/.test(text)) throw new Error(`${slug}: the zip's license is not ITF FFL 2.0`);
  if (licenseText && text !== licenseText) throw new Error(`${slug}: license text differs from the other zips; store per family`);
  licenseText = text;
  const faces = [];
  for (const [name, bytes] of Object.entries(files)) {
    const style = name.endsWith(".ttf") ? styleOf(name) : null;
    if (!style) continue;
    const font = createFont(Buffer.from(bytes));
    if (!font.hasGlyphForCodePoint(0x41) || !font.hasGlyphForCodePoint(0x20)) { console.error(`  skip ${name}: no A or space`); continue; }
    faces.push({ ...style, entry: name, bytes: bytes.length });
  }
  faces.sort((a, b) => a.weight - b.weight || a.style.localeCompare(b.style));
  if (!faces.length) { console.error(`skip ${slug}: no static web faces`); continue; }
  const designers = (meta.designers ?? []).map((designer) => designer.name).filter(Boolean).join(", ");
  const version = String(meta.version ?? "1.0").split(".").concat(["0", "0"]).slice(0, 3).join(".");
  console.log(`${slug.padEnd(16)} zip ${(zip.length / 1e6).toFixed(1)} MB, ${faces.length} faces (${faces.map((face) => face.weight + (face.style === "italic" ? "i" : "")).join(" ")}), ${meta.category}, tags ${(meta.font_tags ?? []).map((tag) => tag.name).join("/")}`);
  families.push({
    id: slug, family: meta.name, foundry: "fontshare", slug,
    category: /serif/i.test(meta.category) && !/sans/i.test(meta.category) ? "serif" : /script|handwritten/i.test(meta.category) ? "handwriting" : /display/i.test(meta.category) ? "display" : "sans-serif",
    classes: [...classes].sort(), version, source: `https://www.fontshare.com/fonts/${slug}`,
    license: { type: "ITF-FFL", url: `https://www.fontshare.com/fonts/${slug}`, attribution: `${meta.name}${designers ? ` by ${designers}` : ""}, ${meta.publisher?.name ?? "Indian Type Foundry"} (Fontshare, https://www.fontshare.com/fonts/${slug}). ITF Free Font License 2.0.` },
    faces,
  });
}
if (survey) process.exit(0);

const current = JSON.parse(await readFile(OUT, "utf8"));
current.foundries.fontshare = { name: "Fontshare", url: "https://www.fontshare.com" };
current.licenses = { ...(current.licenses ?? {}), "ITF-FFL": { name: "ITF Free Font License (FFL) 2.0", text: licenseText } };
current.families = [...current.families.filter((family) => family.foundry !== "fontshare"), ...families];
current.note = "Open-license typefaces from independent foundries and Fontshare. Built by scripts/build-foundry-catalog.mjs and scripts/build-fontshare-catalog.mjs. SIL OFL 1.1 faces are pinned to a commit and a SHA-256. ITF FFL faces (Fontshare) hold no file: each is read from Fontshare's official download zip when a project uses it, kept on this machine only.";
await writeFile(OUT, `${JSON.stringify(current, null, 1)}\n`);
console.log(`wrote ${families.length} Fontshare families to ${OUT}`);
