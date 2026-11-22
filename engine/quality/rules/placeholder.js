// placeholder_text: visible text that is plainly a stand-in ("lyric line 1", "lorem ipsum", "your
// title", "TBD", the same stand-in repeated with the number changing). A first pass shipped six
// "lyric line N" layers with a note to the person to type the words in the app: people approve,
// hold and leave notes, they do not type the video's words. An error, so it blocks a final render.
// The fix is a ready call: over a song or speech, add_captions {song, replace:"placeholders"}
// puts the words that are sung or said on those layers; otherwise the words come from the sources.
import { placeholdersIn } from "../../placeholderText.js";
import { mediaPlaybackRange } from "../../playback.js";
import { readingTexts, sec } from "../analysis.js";

const SEEN = 0.05; // opacity that counts as on screen

// The audio layer the words could come from: a song kino heard a beat in (ctx.speech music entry), else the longest sound.
function soundOf(scene, ctx) {
  const sounds = (scene?.layers ?? []).filter((layer) => layer.type === "audio" && layer.src && layer.enabled !== false);
  const music = sounds.find((layer) => (ctx.speech ?? []).some((entry) => entry.layer?.id === layer.id && entry.music));
  const length = (layer) => { const range = mediaPlaybackRange(layer, scene.duration); return range ? range.end - range.start : 0; };
  return music ?? [...sounds].sort((a, b) => length(b) - length(a))[0] ?? null;
}

export function placeholderText(model, ctx) {
  const shown = readingTexts(model).map((item) => {
    const first = item.samples.opacity.findIndex((value) => value > SEEN);
    return { item, first };
  }).filter((entry) => entry.first >= 0);
  const stands = [];
  for (const { item, first } of shown) {
    const texts = Array.isArray(item.texts) && item.texts.length ? item.texts : [item.text];
    for (const text of texts) if (typeof text === "string" && text.trim()) stands.push({ id: item.id, text, at: sec(model.times[first]) });
  }
  const found = placeholdersIn(stands);
  if (!found.length) return [];
  const at = (entry) => stands.find((stand) => stand.id === entry.id && stand.text === entry.text)?.at ?? 0;
  const byTime = [...found].sort((a, b) => at(a) - at(b));
  const first = model.items.find((item) => item.id === byTime[0].id);
  const names = byTime.slice(0, 6).map((entry) => `${ctx.name(model.items.find((item) => item.id === entry.id))} "${ctx.quote(entry.text)}"`).join(", ");
  const scene = ctx.scene ?? ctx.speechScene;
  const sound = soundOf(scene, ctx);
  const sceneRef = scene?.name ?? scene?.id ?? "<scene>";
  const call = sound
    ? `edit ${JSON.stringify({ ops: [{ op: "add_captions", scene: sceneRef, song: sound.name ?? sound.id, replace: "placeholders" }] })}: the words sung or said by "${sound.name ?? sound.id}" go on those layers, in their style and time (kino transcribes it once and keeps the words beside the file); song lyrics on screen are the person's own choice. Without a song or voice, write the real words from the brief and the sources with update_layer.`
    : "write the real words from the brief and the sources with update_layer (the person never types them in the app), or delete the layer.";
  return [{
    rule: "placeholder_text", severity: "error", itemId: first.id, at: byTime.length ? at(byTime[0]) : 0, until: sec(model.duration),
    message: `${byTime.length} text${byTime.length === 1 ? " is" : "s are"} a stand-in, not real words: ${names}${byTime.length > 6 ? ` +${byTime.length - 6} more` : ""}.`,
    measured: byTime.slice(0, 6).map((entry) => `"${ctx.quote(entry.text)}" is ${entry.why}`).join("; "),
    required: "every text on screen holds the video's own words (from the brief, the sources, or what is sung or said), never a stand-in for someone to fill in",
    fix: { kind: "hint", text: call },
  }];
}
