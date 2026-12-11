// Makes assets/hero-prompt-vectors.json: the SigLIP text vectors of backend/footage/heroes.mjs's
// highlight and plain prompts, so ranking heroes never loads the 112 MB text model. Hand-run after
// the prompts change, with the model already on disk (it never downloads here):
//   node scripts/hero-prompts.mjs <data dir with models/>
import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { HIGHLIGHT_PROMPTS, PLAIN_PROMPTS } from "../backend/footage/heroes.mjs";
import { createLookEmbed, LOOK_MODEL } from "../backend/look-embed.mjs";
import { encodeVector } from "../backend/music-embed.mjs";

const data = process.argv[2];
if (!data) throw new Error("usage: node scripts/hero-prompts.mjs <data dir with models/>");
const embed = createLookEmbed({ modelDir: path.join(path.resolve(data), "models"), download: false });
const prompts = [...HIGHLIGHT_PROMPTS, ...PLAIN_PROMPTS];
const vectors = await embed.text(prompts);
if (!vectors) throw new Error(`the SigLIP text model could not load: ${embed.failed()}`);
const out = fileURLToPath(new URL("../assets/hero-prompt-vectors.json", import.meta.url));
const saved = { model: LOOK_MODEL, about: "SigLIP text vectors of backend/footage/heroes.mjs HIGHLIGHT_PROMPTS and PLAIN_PROMPTS (base64 float16), made by scripts/hero-prompts.mjs",
  prompts: Object.fromEntries(prompts.map((prompt, index) => [prompt, encodeVector(vectors[index])])) };
await writeFile(out, `${JSON.stringify(saved)}\n`);
console.log(`saved ${prompts.length} prompt vectors to ${out}`);
