// The Move Bank file (assets/move-bank.json, engine/moveBank.js) read for the agent service, and the
// person's own labeled references turned into bank records. The file is parsed once per size and
// modified time (one cache entry: the shipped file), so a call reads only its cue's section.
import { readFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { bankIndex, bankSection } from "../engine/moveBank.js";
import { seenNameList } from "./agent/seen-names.mjs";

export const MOVE_BANK_FILE = fileURLToPath(new URL("../assets/move-bank.json", import.meta.url));
let cached = null; // { key: "size:mtime", data }

/** The shipped bank's data ({refs, moves}), or {refs:{}, moves:[]} when the file cannot be read. */
export function moveBankData(file = MOVE_BANK_FILE) {
  try {
    const stat = statSync(file);
    const key = `${file}:${stat.size}:${stat.mtimeMs}`;
    if (cached?.key !== key) cached = { key, data: JSON.parse(readFileSync(file, "utf8")) };
    return cached.data;
  } catch (error) {
    if (error?.code !== "ENOENT") console.warn(`kino: the move bank could not be read: ${error.message}`);
    return { refs: {}, moves: [] };
  }
}

// A label's on-screen kinds as the footage event a bank record names.
const EVENT_OF_KIND = { type: "text", spoken: "line", composite: "reveal", made: "impact", color: "look", overlay: "light", frame: "reveal" };

/**
 * The person's labeled references as bank records: each `seen` entry ({at, kinds, words}) of
 * savedFingerprints(projectId, {labeled:true}) whose words name a kino technique or move. Its section
 * is the one the reference's measured drop puts it in (before or after heard.change), else none.
 */
export function ownMoves(refs = []) {
  const moves = [];
  for (const ref of refs ?? []) {
    const drop = Number(ref?.heard?.change?.at);
    for (const entry of ref?.seen ?? []) {
      const kino = seenNameList(entry?.words ?? "");
      if (!kino.length || !Number.isFinite(Number(entry?.at))) continue;
      const time = Number(entry.at);
      const section = Number.isFinite(drop) ? (Math.abs(time - drop) < 1 || time > drop ? "drop" : "build") : null;
      const event = (entry.kinds ?? []).map((kind) => EVENT_OF_KIND[kind]).find(Boolean) ?? null;
      moves.push({ id: `own-${ref.id}-${time}`, ref: ref.id, at: time, section: bankSection(section), beat: null, event, sound: null, kino, what: String(entry.words).slice(0, 90), own: true });
    }
  }
  return moves;
}

/** The bank with the person's labeled references added. */
export const moveBank = (refs = []) => bankIndex(moveBankData(), ownMoves(refs));
