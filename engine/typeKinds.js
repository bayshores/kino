// Type by the kind of edit. When no reference, brand, style bible or project text names a face, the
// display and caption faces kino offers come from what kind of edit the brief describes (a hard music
// edit, a lyric video, spoken-word captions, a product or car spot), not from one plain default face.
// Each kind has two pairs; the project's seed picks one, so two projects of one kind differ. Every
// family is in kino's font catalog (Fontshare and Google families). A face the agent, a reference or
// the bible names always wins, and every family stays available by name: nothing here bans a face.
// GUESS: pairs picked by eye per kind (2026-11-22, after the owner called first passes in Inter,
// Montserrat and Anton "google slides"); library {topic:"fonts", like} measures a reference's letters.

// The same whole number for a project id every time (FNV-1a, as engine/deck.js projectSeed; kept here
// so the footage treatments can name these families without importing the deck).
function seedOf(projectId) {
  let hash = 0x811c9dc5;
  for (const character of String(projectId ?? "")) hash = Math.imul(hash ^ character.codePointAt(0), 0x01000193) >>> 0;
  return hash;
}

export const KIND_FACES = Object.freeze({
  music: {
    about: "a hard music edit (cut on the beat, AMV, hype)",
    pairs: [
      { display: { family: "Tanker", weight: 400 }, caption: { family: "Cabinet Grotesk", weight: 800 }, why: "condensed heavy caps that land like a hit, a grotesk with an edge for lines" },
      { display: { family: "Big Shoulders", weight: 900 }, caption: { family: "Satoshi", weight: 900 }, why: "tall compressed black caps for one word a beat, a black geometric sans for lines" },
    ],
  },
  lyric: {
    about: "a lyric or kinetic type video",
    pairs: [
      { display: { family: "Boska", weight: 900 }, caption: { family: "Satoshi", weight: 700 }, why: "a high-contrast display serif reads like a record sleeve, not a slide" },
      { display: { family: "Clash Display", weight: 600 }, caption: { family: "General Sans", weight: 600 }, why: "a tight display grotesk with sharp joins for words that move" },
    ],
  },
  captions: {
    about: "spoken-word captions (podcast, talk, interview)",
    pairs: [
      { display: { family: "Clash Display", weight: 700 }, caption: { family: "Cabinet Grotesk", weight: 800 }, why: "a heavy grotesk with character carries word-by-word captions without the stock caption look" },
      { display: { family: "Zodiak", weight: 800 }, caption: { family: "Satoshi", weight: 900 }, why: "a black geometric sans for the words, an editorial serif for the hook" },
    ],
  },
  product: {
    about: "a product, car or app spot, or a trailer",
    pairs: [
      { display: { family: "Panchang", weight: 700 }, caption: { family: "Switzer", weight: 500 }, why: "wide extended caps read engineered and premium, a quiet grotesk for small lines" },
      { display: { family: "Clash Grotesk", weight: 600 }, caption: { family: "General Sans", weight: 500 }, why: "a confident grotesk headline over clean small type" },
    ],
  },
});

/** Every family the kind pairs name (check counts them as kino's own picks, not a reference's). */
export const KIND_FAMILIES = Object.freeze([...new Set(Object.values(KIND_FACES).flatMap((kind) => kind.pairs.flatMap((pair) => [pair.display.family, pair.caption.family])))]);

// The words that name each kind, tried in this order (a lyric video cut to a beat is a lyric video).
const KIND_WORDS = [
  ["lyric", /\blyric|kinetic type|\bchorus\b|\bverse\b|sing-?along/i],
  ["captions", /caption|subtitle|podcast|interview|talking head|\bspeech\b/i],
  ["product", /\bproduct|trailer|\bspots?\b|commercial|\bads?\b|launch|promo|\bcars?\b|\bdriv|\bapp\b/i],
  ["music", /hard edit|\bamv\b|\bbeats?\b|phonk|\bhype\b|\bdrop\b|anime|\bfight|montage|music edit/i],
];

/** The kind of edit words describe (a brief's fields): music, lyric, captions or product, else null. */
export function editKind(text) {
  const said = String(text ?? "");
  return KIND_WORDS.find(([, pattern]) => pattern.test(said))?.[0] ?? null;
}

/** The brief's own words, joined (ask, message, look_sound, made_from, about, plays_on, idea). */
export function briefWords(brief) {
  const fields = brief?.fields ?? {};
  return ["ask", "message", "look_sound", "made_from", "about", "plays_on", "idea"].map((name) => fields[name]?.text ?? "").join("\n");
}

/**
 * The display and caption faces for a kind of edit and a project: {kind, about, display, caption,
 * why}, the pair the project's seed picks; null for no kind.
 */
export function kindFaces(kind, projectId = "") {
  const entry = KIND_FACES[kind];
  if (!entry) return null;
  const pair = entry.pairs[seedOf(projectId) % entry.pairs.length];
  return { kind, about: entry.about, display: { ...pair.display }, caption: { ...pair.caption }, why: pair.why };
}
