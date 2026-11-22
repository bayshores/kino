// notes {action:"publish", where}: what the person's upload will likely meet, and the swaps kino
// can make. Asked for when the person says they will upload; nothing here applies a swap.
import { LONG_STRETCH, platformFacts, platformWords, sourceWords } from "../publish.mjs";

/** The swap calls for what the video plays. `layers` maps a source's src to {name, type}; `music` is the library's nearest tracks. */
export function swapCalls({ facts, layerOf, music = [], tempo = null }) {
  const swaps = [];
  for (const song of facts.sources.filter((entry) => entry.kind === "song")) {
    const layer = layerOf(song.src);
    if (!layer || !music.length) continue;
    const track = music[0];
    swaps.push({ label: `song "${song.title}" -> ${track.title}, ${track.bpm ?? "?"} bpm ${track.energy}${tempo ? ` (the song is about ${tempo} bpm)` : ""}, CC BY (its credit goes in the credits file)`,
      calls: [{ tool: "project", input: { action: "import", file: `music:${track.id}` } }, { tool: "edit", input: { ops: [{ op: "update_layer", layer: layer.name, properties: { src: "<src of the imported track>" } }] } }],
      more: music.slice(1, 3).map((entry) => `music:${entry.id} "${entry.title}" ${entry.bpm ?? "?"} bpm ${entry.energy}`) });
  }
  for (const clip of facts.sources.filter((entry) => ["studio", "fan"].includes(entry.kind) && entry.seconds >= LONG_STRETCH)) {
    const layer = layerOf(clip.src);
    if (!layer) continue;
    const shorter = Math.max(6, Math.round(clip.seconds * 0.4));
    swaps.push({ label: `clip "${clip.title}" plays ${clip.seconds} s: trim it to ${shorter} s, or replace it with a shot of another scanned video`,
      calls: [{ tool: "edit", input: { ops: [{ op: "update_layer", layer: layer.name, properties: { mediaDuration: shorter } }] } }, { tool: "library", input: { topic: "footage", scan: "all" } }] });
  }
  return swaps;
}

/** The answer: sources, each platform's facts, the swaps as ready calls. Facts and options only. */
export function notesPublishText({ facts, platforms, swaps = [], fonts = true }) {
  const lines = [];
  lines.push(facts.sources.length ? `Third-party in this video: ${sourceWords(facts)}.` : "Nothing in this video is found media: no claim is likely, no credit is needed.");
  if (fonts && facts.fonts.length) lines.push(`Fonts: ${facts.fonts.join(", ")} (SIL OFL, free for video).`);
  const full = platforms.named && platforms.list.length === 1;
  for (const platform of platforms.list) lines.push(full ? platformFacts(platform) : (platformWords(platform, facts) || `${platform.name}: nothing here that it usually claims.`));
  if (!platforms.named) lines.push('Another place: notes {action:"publish", where:"<youtube|shorts|tiktok|instagram|facebook|x|snapchat|twitch|vimeo>"}.');
  lines.push("The credits file beside each final video is ready to paste into the description.");
  if (swaps.length) {
    lines.push("Swaps kino can make (none is applied until you send it; say so to the person first):");
    for (const swap of swaps) {
      lines.push(`- ${swap.label}`);
      for (const call of swap.calls) lines.push(`  ${call.tool} ${JSON.stringify(call.input)}`);
      if (swap.more?.length) lines.push(`  other fits: ${swap.more.join("; ")}`);
    }
  }
  return lines.join("\n");
}
