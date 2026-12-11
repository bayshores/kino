// Agent-readable text formatters for Inspire searches, references, sounds, fingerprints, and ideas.
import { numbersWithMedian } from "../engine/footage/refPace.js";
import { onscreenNote, suggestStyleLines, suggestionText, typeNote } from "./measure/suggest.mjs";
import { MAX_SOUND_SECONDS, SHORT_SECONDS, clock, droppedText, fitNote, round, sharedLine } from "./inspire-vetting.mjs";
import { MEASURE_SECONDS } from "./inspire-ytdlp.mjs";

export const quoted = (text) => `'${String(text ?? "").replace(/\s+/g, " ").slice(0, 70)}'`;
const PHASE_WORDS = {
  fetching: "fetching a 360p copy", "reading cuts": "reading cuts", "finding the beat": "finding the beat",
  "reading motion and text": "reading motion and text", "keeping frame strips": "keeping frame strips", "keeping stills": "keeping stills",
  "looking at shots": "looking at each shot", "reading the sound": "reading the sound", "keeping a preview": "keeping a preview",
};

/** A measured sound as the screen and agents see it: omits the embedding vector. */
export function soundView(sound) {
  const { embedding, ...rest } = sound;
  return embedding ? { ...rest, embedded: true } : rest;
}

/** A sounds search ranked (library inspire name:"sounds <n>"). */
export function rankedSoundsText({ search, ranks, results }) {
  const byId = new Map(results.map((ref) => [ref.id, ref]));
  const ranked = Object.entries(ranks).sort((a, b) => a[1].order - b[1].order);
  const waiting = results.filter((ref) => !ref.sound && ref.state !== "failed").length;
  if (!ranked.length) return `sounds ${search.n} "${search.query}": nothing ranked yet (${waiting} still measuring; embeddings need the CLAP model). Ask again in a minute.`;
  return [`sounds ${search.n} "${search.query}" ranked by match to the words${ranked.some(([, row]) => row.taste != null) ? " and your taste" : ""}${waiting ? ` (${waiting} still measuring)` : ""}:`,
    ...ranked.slice(0, 8).map(([id, row], index) => {
      const ref = byId.get(id);
      return `${index + 1}) ${ref ? soundResultLine(ref) : id} · match ${row.match ?? "?"}${row.taste != null ? ` · taste ${row.taste}` : ""}${row.alike ? ` · ${row.alike.length} alike folded in` : ""}${row.why ? ` (${row.why})` : ""}`;
    }),
    `Use one: project {action:"import", source:"${ranked[0][0]}"}. Sound effects only on visible actions, one at a time.`].join("\n");
}

/** A measured sound effect in a line: "2.1 s, peak 1.1 s, -18 LUFS". */
export function soundLine(sound) {
  return `${sound.length} s, peak ${sound.peakAt} s, ${sound.loudness == null ? "too short for LUFS" : `${sound.loudness} LUFS`}`;
}

/** A sound effect result: yt:<id> "title" 2.1 s, peak 1.1 s, -18 LUFS (or how far its measure is). */
export function soundResultLine(ref) {
  const title = `"${String(ref.title ?? "").replace(/\s+/g, " ").slice(0, 70)}"`;
  return ref.sound ? `${ref.id} ${title} ${soundLine(ref.sound)}` : `${ref.id} ${title} ${clock(ref.duration)} · ${numbersLine(ref)}`;
}

const ideaTime = (idea) => (idea.to != null && clock(idea.to) !== clock(idea.from) ? `${clock(idea.from)} to ${clock(idea.to)}` : clock(idea.from));

/** What an agent reads after it proposed ideas. */
export function ideasProposedText(ideas) {
  return [`${ideas.id}: ${ideas.take.length} idea${ideas.take.length === 1 ? "" : "s"} from ${ideas.ref} wait for the person on the inspire screen (F3), with ${ideas.skip.length} skipped.`,
    ...ideas.take.map((idea) => `${idea.n}) ${idea.title} (${ideaTime(idea)}): ${idea.use}`),
    ...ideas.skip.map((idea) => `${idea.n}) skipped: ${idea.title}: ${idea.why}`),
    "They turn each on or off, then allow or say not yet; the answer comes in your inbox. Keep working meanwhile; proposing again replaces these."].join("\n");
}

/** The inbox line the agent gets when the person answers its ideas. */
export function ideasAnswerText(ideas) {
  const note = ideas.note ? ` Their note: "${ideas.note}".` : "";
  if (ideas.status !== "allowed") return `${ideas.id} not yet: the person held your ideas from ${ideas.ref}.${note} Change them and propose again (library {topic:"inspire", ideas}), or ask.`;
  const used = [...ideas.take, ...ideas.skip].filter((idea) => idea.on);
  const off = ideas.take.filter((idea) => !idea.on);
  const lines = used.map((idea) => (idea.why && idea.use ? `${idea.n} "${idea.title}" (${ideaTime(idea)}): ${idea.use}` : `${idea.n} "${idea.title}" (you skipped it; the person wants it anyway)`));
  return `${ideas.id} allowed by the person: use ${lines.join("; ")}.${off.length ? ` Not using: ${off.map((idea) => `${idea.n} "${idea.title}"`).join(", ")}.` : ""}${note} Next: add each to the brief's style (notes {action:"brief", fields:{style}}, a line with ref "${ideas.ref}" and at), then plan and make them.`;
}

function shotWords(numbers) {
  const { median } = numbersWithMedian(numbers);
  return [median != null ? `median shot ${round(median, 1)} s` : "", numbers.longest ? `longest ${numbers.longest.seconds} s` : ""].filter(Boolean).join(" · ");
}

/** One reference's numbers in a line: "1.2 cuts/s · 16 shots in 39 s · on the beat 11 of 15". */
export function numbersLine(ref) {
  if (ref?.state === "measuring") return `measuring (${ref.kind === "sound" && ref.phase === "fetching" ? "fetching the sound" : PHASE_WORDS[ref.phase] ?? "starting"})`;
  if (ref?.state === "queued") return `waiting to be measured (${ref.place} in line)`;
  if (ref?.state === "failed") return `not measured: ${ref.error}`;
  if (ref?.kind === "sound") return ref.sound ? soundLine(ref.sound) : "not measured";
  const numbers = ref?.numbers;
  if (!numbers) return "not measured";
  const beat = numbers.onBeat ? `on the beat ${numbers.onBeatCount} of ${numbers.cuts.length}` : "no steady beat";
  return [`${numbers.cutsPerSecond} cuts/s`, `${numbers.shots} shots in ${Math.round(numbers.seconds)} s`, shotWords(numbers), beat].filter(Boolean).join(" · ");
}

export const medianBeatWords = (numbers, bpm) => (numbers.medianBeats ? ` (${numbers.medianBeats.exact} beats, about ${numbers.medianBeats.near}${bpm ? ` at ${Math.round(bpm)} bpm` : ""})` : "");
export const shapeWords = (ref) => (ref?.vertical ? " · Short 9:16" : "");

/** A view count in a few letters: 618, 12k, 1.2M, 3.4B. */
export function viewsShort(views) {
  const [size, letter] = [[1e9, "B"], [1e6, "M"], [1e3, "k"]].find(([step]) => views >= step) ?? [1, ""];
  const value = views / size;
  return `${value < 10 && letter ? Math.floor(value * 10) / 10 : Math.floor(value)}${letter}`;
}

const doubtWords = (ref) => [ref?.doubt, ref?.measuredDoubt].filter(Boolean).join(", ");
export const sourceWords = (ref) => `${ref?.views != null ? ` · ${viewsShort(ref.views)} views` : ""}${ref?.followers != null ? ` · ${viewsShort(ref.followers)} subs` : ""}${ref?.verified ? " · verified" : ""}${doubtWords(ref) ? ` · doubt: ${doubtWords(ref)}` : ""}${ref?.same ? " · same frames (ai or a still? look first)" : ""}${ref?.copies?.length ? ` · ${ref.copies.length} cop${ref.copies.length === 1 ? "y" : "ies"} hidden` : ""}`;

/** A search's answer: one line per result, then what to do next. */
export function searchText(query, results, { kind = "videos", collapsed = [], dropped = {}, droppedItems = [], alsoTry = "", plan = {} } = {}) {
  const dropLine = droppedText(dropped, droppedItems);
  if (!results.length) return `inspire "${query}": nothing found on YouTube${kind === "sounds" ? ` (sound effects of ${MAX_SOUND_SECONDS} s or less)` : kind === "shorts" ? " Shorts" : ""}. Try other words${kind === "shorts" ? ', or the same words without kind:"shorts"' : ""}.${dropLine ? ` ${dropLine}` : ""}${alsoTry ? ` Without the song: library {topic:"inspire", search:"${alsoTry}"}.` : ""}`;
  if (kind === "sounds") {
    return [`inspire sounds "${query}": ${results.length} sound effect${results.length === 1 ? "" : "s"} on YouTube (${MAX_SOUND_SECONDS} s or less). kino measures each, one at a time: length (silence trimmed), loudest moment, loudness, and keeps a short preview.`,
      ...results.map((ref, index) => `${index + 1}) ${soundResultLine(ref)} · ${ref.channel || "?"}`),
      `Ranked by how each sounds against the words, once measured: library {topic:"inspire", name:"sounds <search n>"}. One sound (waits for its measure): library {topic:"inspire", name:"${results[0].id}"}. Use one: project {action:"import", source:"${results[0].id}"} (credit kept).`].join("\n");
  }
  const fit = (ref) => { const note = fitNote(ref, plan); return note ? ` · fit: ${note}` : ""; };
  const lines = results.map((ref, index) => `${index + 1}) ${ref.id} ${quoted(ref.title)} · ${ref.channel || "?"} · ${clock(ref.duration)}${shapeWords(ref)}${sourceWords(ref)}${fit(ref)} · ${numbersLine(ref)}`);
  return [
    `inspire ${kind === "shorts" ? "shorts " : ""}"${query}": ${results.length} found on YouTube${kind === "shorts" ? ` (Shorts, and videos of ${SHORT_SECONDS} s or less; "Short 9:16" marks a vertical one)` : ""}, best first (views, verified channel, how the frames match the words and the saved references; doubt: likely slop, vet it before saving)${collapsed.length ? `; ${collapsed.length} near-identical cop${collapsed.length === 1 ? "y" : "ies"} hidden (${collapsed.map((copy) => `${copy.id} = ${copy.into}`).join(", ")})` : ""}. kino measures the first ${MEASURE_SECONDS} s of each, one at a time (from a 360p copy it deletes after).`,
    ...lines,
    ...[dropLine, sharedLine(results, query, droppedItems), alsoTry ? `Without the song: library {topic:"inspire", search:"${alsoTry}"}.` : ""].filter(Boolean),
    `Compare before saving: read ${results.length > 2 ? 3 : results.length} (name:"<id>"), then save the 2 that fit, each with what this edit takes from it: library {topic:"inspire", name:"save <id>", take:"<structure, pacing, type, transitions or sound: what, and the stretch>"}.`,
    `One ref's cuts (waits for its numbers): library {topic:"inspire", name:"${results[0].id}"}. Borrow its rhythm as cue marks: edit {ops:[{op:"borrow_rhythm", ref:"${results[0].id}", fit:true}]}.`,
  ].join("\n");
}

const pct = (value) => (Number.isFinite(value) ? `${Math.round(value * 100)}%` : "?");
const at = (times = []) => (times.length ? ` (${times.slice(0, 3).map((time) => Number(time).toFixed(1)).join(" ")})` : "");
const REVEAL_NAMES = { whole: "whole lines", words: "a few words at a time", letters: "letter by letter", slides: "sliding in", grows: "growing in" };

/** A reference's fingerprint in a few lines (ref from reference(id, {full: true})). */
export function fingerprintLines(ref) {
  const fp = ref.fingerprint;
  if (!fp) {
    if (ref.fingerprintError) return [`fingerprint: not measured (${ref.fingerprintError})`];
    if (ref.state === "measuring") return [];
    return [`fingerprint: not measured yet (measured by an older kino); name:"measure ${ref.id}" measures it again`];
  }
  const lines = ["fingerprint (numbers only, from a 360p copy; motion and closeness are advice, text is read reliably):"];
  const missing = Object.entries(fp.vision ?? {}).filter(([, value]) => value !== true);
  if (missing.length) lines.push(`not measured: ${missing.map(([job, why]) => `${job} (${why})`).join("; ")}`);
  if (fp.motion) {
    lines.push(`motion: median ${fp.motion.median} frame/s · still ${pct(fp.motion.stillShare)} (longest ${fp.motion.longestStill.seconds} s at ${fp.motion.longestStill.at ?? "?"} s) · peaks${at(fp.motion.peaks)}`);
  }
  if (fp.camera) {
    const c = fp.camera;
    lines.push(`camera: moves ${pct(c.moving)} · push-in ${pct(c.zoomIn)}${at(c.examples?.["zoom-in"])} · pull-back ${pct(c.zoomOut)} · pan ${pct(c.pan)} · rotate ${pct(c.rotate)} · shaky ${pct(c.shaky)} of moves`);
  }
  if (fp.transitions || fp.handoff) {
    const t = fp.transitions;
    lines.push(`hand-offs: ${fp.handoff ? `cuts in motion ${fp.handoff.inMotion} of ${fp.handoff.cuts}` : "cuts in motion ?"}${t ? ` · blur dips ${t.blurDips.length}${at(t.blurDips)} · dissolves ${t.dissolves.length}${at(t.dissolves)} · fades ${t.fades.length}${at(t.fades)}` : ""}`);
  }
  if (fp.text) {
    const counts = fp.text.counts ? Object.entries(fp.text.counts).filter(([, n]) => n).map(([style, n]) => `${REVEAL_NAMES[style]} ${n}${at(fp.text.examples[style])}`).join(", ") : "";
    lines.push(`text: on screen ${pct(fp.text.share)} · big type ${pct(fp.text.bigShare)} · on a plain background ${pct(fp.text.onPlain)} of text · lowercase ${pct(fp.text.lowercase)}${counts ? ` · appears: ${counts}` : ""}`);
  }
  if (fp.persistent?.length) lines.push(`stays in place across cuts: ${fp.persistent.map((item) => `${item.kind === "text" ? `"${item.text}"` : "a patch"} at ${item.box.slice(0, 2).join(",")} (${pct(item.share)})`).join("; ")}`);
  lines.push(`look: brightness ${fp.look.brightness}${Number.isFinite(fp.look.darkShare) ? ` · dark ${pct(fp.look.darkShare)}` : ""} · palette ${fp.look.palette.map((entry) => `${entry.hex} ${pct(entry.share)}`).join(" ")}${fp.shots?.subjectArea != null ? ` · subject ${pct(fp.shots.subjectArea)} of the frame` : ""}`);
  if (ref.heard) lines.push(`heard: loudest change ${ref.heard.change ? `${ref.heard.change.at} s (${ref.heard.change.kind})` : "none found"} · voice ${ref.heard.voice ? (ref.heard.voice.length ? ref.heard.voice.map(([from, to]) => `${from}-${to} s`).join(", ") : "none") : ref.heard.voiceLater ? "not listened to yet (it is, when you read or save it)" : "not heard"}`);
  if (ref.stripList?.length) lines.push(`frame strips kept: ${ref.stripList.length} (cuts, motion peaks, text entrances): look {mode:"reference", ref:"${ref.id}", t:${ref.stripList[0].at}}; without t, page 1 of ${Math.ceil(ref.stripList.length / 6)}`);
  const suggested = suggestionText(suggestStyleLines(fp, ref.numbers, ref.id), ref.id);
  if (suggested) lines.push(suggested);
  const type = typeNote(fp, ref.id);
  if (type) lines.push(type);
  const onscreen = onscreenNote(ref);
  if (onscreen) lines.push(onscreen);
  return lines;
}

/** The project's searches and saved references. */
export function projectText(view) {
  if (!view.searches.length && !view.saved.length) return 'inspire: no searches in this project yet. library {topic:"inspire", search:"walking tour edit"} searches YouTube.';
  const who = (search) => (search.by === "you" ? " · by you" : search.by?.name ? ` · by ${search.by.name}` : "");
  const searches = view.searches.slice(-8).map((search) => `${search.n}) ${search.kind === "sounds" || search.kind === "shorts" ? `${search.kind} ` : ""}"${search.query}" ${search.state === "done" ? `${search.count} found` : search.state}${who(search)}`);
  const saved = view.saved.map((id) => view.refs[id]).filter(Boolean).map((ref) => `${ref.id} ${quoted(ref.title)} · ${numbersLine(ref)}`);
  return [`inspire searches (name:"forget <n>" removes one): ${searches.join(" · ")}`,
    saved.length ? `saved ${saved.length}:\n${saved.join("\n")}` : "saved: none",
    view.queue.running ? `measuring ${view.queue.running}${view.queue.waiting ? `, ${view.queue.waiting} waiting` : ""}` : null].filter(Boolean).join("\n");
}
