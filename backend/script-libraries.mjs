// The libraries a script layer may import, as plain module text the sandboxed frame turns into
// blob: modules (engine/scriptRuntime.js). Nothing is fetched from a network: the 3D library comes
// from the `three` package (MIT license, kept in LICENSE next to the files), bundled once by
// esbuild into two files under dist/script-libraries/, and the Rive player is the single file of
// the `@rive-app/canvas-advanced-single` package (MIT license, kept in LICENSE-rive), copied as
// it is. `npm run build` makes them, and the packaged app ships only those files and the
// licenses, not the packages. When they are missing (a development checkout before its first
// build) they are made here on first use.
import { readFile, mkdir, copyFile } from "node:fs/promises";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { RIVE_LIBRARY, SCRIPT_LIBRARY_NAMES, scriptLibraryNames } from "../engine/scriptLayer.js";

const root = fileURLToPath(new URL("..", import.meta.url));
export const SCRIPT_LIBRARY_FOLDER = path.join(root, "dist", "script-libraries");
// One file per specifier a script may import.
const LOADER = "three/addons/loaders/GLTFLoader.js";
const FILES = { three: "three.js", [LOADER]: "gltf-loader.js", [RIVE_LIBRARY]: "rive.js" };

/** Bundles the files (and copies the licenses) into `folder`. Needs the three, Rive and esbuild packages. */
export async function buildScriptLibraries(folder = SCRIPT_LIBRARY_FOLDER) {
  const { build } = await import("esbuild");
  const require = createRequire(import.meta.url);
  // The package's main file is build/three.cjs (its exports list has no package.json).
  const packageFolder = path.resolve(path.dirname(require.resolve("three")), "..");
  await mkdir(folder, { recursive: true });
  const common = { bundle: true, format: "esm", minify: true, legalComments: "inline", target: "es2022", logLevel: "silent" };
  // The library itself, every export in one module.
  await build({ ...common, entryPoints: [path.join(packageFolder, "build", "three.module.js")], outfile: path.join(folder, FILES.three) });
  // The model loader with its two helper files; it imports the library as "three", which the
  // frame points at the same module as the script's own import.
  await build({ ...common, entryPoints: [path.join(packageFolder, "examples", "jsm", "loaders", "GLTFLoader.js")],
    external: ["three"], outfile: path.join(folder, FILES[LOADER]) });
  await copyFile(path.join(packageFolder, "LICENSE"), path.join(folder, "LICENSE"));
  // The Rive player is one module already (its WebAssembly is inside it); the package has no
  // license file, so the MIT text from its repository is kept in backend/licenses.
  await copyFile(require.resolve(RIVE_LIBRARY), path.join(folder, FILES[RIVE_LIBRARY]));
  await copyFile(path.join(root, "backend", "licenses", "rive-wasm-LICENSE.txt"), path.join(folder, "LICENSE-rive"));
}

// Each library's text, read on first use and kept (at most the three files, about 4 MB): a 3D
// script never reads the Rive player. A missing file (a checkout before its first build) builds
// them all once.
const texts = new Map();
let building = null;
async function textOf(name) {
  const file = path.join(SCRIPT_LIBRARY_FOLDER, FILES[name]);
  try {
    return await readFile(file, "utf8");
  } catch (error) {
    if (error?.code !== "ENOENT") throw error;
    building ??= buildScriptLibraries().finally(() => { building = null; });
    await building;
    return readFile(file, "utf8");
  }
}
function libraryText(name) {
  if (!texts.has(name)) texts.set(name, textOf(name).catch((error) => { texts.delete(name); throw error; }));
  return texts.get(name);
}

/**
 * The module text of each library `script` imports, as {specifier: text}, or {} when it imports
 * none (the text is only read and sent for layers that use it).
 */
export async function scriptLibrariesFor(script) {
  const wanted = new Set(scriptLibraryNames(script));
  // The model loader imports the 3D library, so the library comes with it.
  if (wanted.has(LOADER)) wanted.add("three");
  const names = SCRIPT_LIBRARY_NAMES.filter((name) => wanted.has(name));
  const contents = await Promise.all(names.map(libraryText));
  return Object.fromEntries(names.map((name, index) => [name, contents[index]]));
}

/** One library's text by specifier (the dashboard's preview asks for it), or null for another name. */
export async function scriptLibraryText(name) {
  if (!SCRIPT_LIBRARY_NAMES.includes(name)) return null;
  return libraryText(name);
}

// `npm run build` runs this file to make the shipped copies.
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await buildScriptLibraries();
}
