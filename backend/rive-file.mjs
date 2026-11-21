// Checks a Rive file (.riv) at import, before kino keeps it: a script layer's rive input hands
// these bytes to the bundled Rive player (engine/rivePlayer.js), which reads files of one major
// format version. Only the header is read here; a picture or font the file would download is
// caught by the player, which has no network.
import { MAX_MODEL_BYTES } from "./glb-model.mjs";

export const RIVE_MIME = "application/x-rive";
/** The format the bundled player reads (the `@rive-app/canvas-advanced-single` package's). */
export const RIVE_MAJOR_VERSION = 7;

// A variable-length unsigned number (7 bits a byte, low bits first), as the header writes them.
function readVarUint(data, offset) {
  let value = 0, shift = 0, at = offset;
  while (at < data.length && shift < 35) {
    const byte = data[at++];
    value += (byte & 0x7f) * 2 ** shift;
    if (byte < 0x80) return { value, next: at };
    shift += 7;
  }
  return null;
}

/** Reads the file's format version, or throws one sentence saying why kino can't use it. Returns {version}. */
export function checkRiveFile(bytes) {
  const data = Buffer.from(bytes ?? []);
  if (data.length > MAX_MODEL_BYTES)
    throw new Error(`This Rive file is ${Math.ceil(data.length / 1024 / 1024)} MB; a .riv may be at most 64 MB. Shrink its pictures in Rive and export it again.`);
  if (data.length < 8 || data.toString("latin1", 0, 4) !== "RIVE")
    throw new Error("This file is not a Rive file (.riv): it does not start with RIVE. Export it from the Rive editor as a .riv file.");
  const major = readVarUint(data, 4);
  const minor = major && readVarUint(data, major.next);
  if (!minor) throw new Error("This .riv is cut short: its header ends early. Export it from Rive again.");
  if (major.value !== RIVE_MAJOR_VERSION)
    throw new Error(`This .riv uses Rive format ${major.value}; kino's player reads format ${RIVE_MAJOR_VERSION}. Export it again from a current Rive editor.`);
  return { version: `${major.value}.${minor.value}` };
}
