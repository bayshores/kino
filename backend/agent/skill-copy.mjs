// Tells an agent when the kino skill copied into its skill folder (by `kino setup`) is older
// than this kino. An old copy lacks newer reference files, so the agent wrongly concludes that
// kino cannot do what they describe (screen recording, for one).
//
// Cost: one small file read and one folder listing per copy, once per agent connection or
// `kino help`. Nothing is kept and nothing is written.
import { readFileSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
export const SKILL_SOURCE = path.join(root, "skills", "kino");

/** Where `kino setup` copies the skill, per agent. */
export const skillCopies = (home = homedir()) => [
  path.join(home, ".claude", "skills", "kino"),
  path.join(home, ".agents", "skills", "kino"),
];

// The skill's main file and the names of its reference files: enough to see an old copy.
function fingerprint(folder) {
  try {
    const main = readFileSync(path.join(folder, "SKILL.md"), "utf8");
    let references = [];
    try { references = readdirSync(path.join(folder, "references")).sort(); } catch { /* none */ }
    return `${main}\n${references.join("\n")}`;
  } catch {
    return null;
  }
}

/** One line naming each out-of-date skill copy and where the current files are, or "". */
export function staleSkillNote({ home = process.env.KINO_SETUP_HOME || homedir(), source = SKILL_SOURCE } = {}) {
  const current = fingerprint(source);
  if (!current) return "";
  const stale = skillCopies(home).filter((folder) => {
    const copy = fingerprint(folder);
    return copy !== null && copy !== current;
  });
  if (!stale.length) return "";
  return `The kino skill in ${stale.join(" and ")} is older than this kino and lacks newer references. Read the skill from ${source} instead, and tell the person that \`kino setup\` updates the copy.`;
}
