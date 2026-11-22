// Which kinds of face fit the words a brief uses, and a few named faces of each kind to try
// (unchosen_font advice, engine/quality/rules/look.js). Plain data and string work: no catalog is
// read here. Every name is a family the font catalog lists (Google Fonts, or the open-license
// foundry faces of assets/foundry-fonts.json); a test checks the foundry ones against that file.
// GUESS: the word-to-kind map is a starting point from reading briefs, not a measured fit.

// Brief word -> the kinds of face that usually carry it, best first. No handwriting kind: a
// "personal" tone gets a quirky grotesk, not a script face.
const TONES = [
  [/\b(luxur\w*|elegan\w*|fashion\w*|editorial|magazine|refined|premium|upscale|couture|boutique|poetic|literary|wedding|gallery|museum|art(?:ist|isan)?)\b/i, ["editorial-serif", "grotesk", "caps"]],
  [/\b(tech\w*|cyber\w*|futur\w*|sci-?fi|game|gaming|arcade|terminal|code|coding|developer|dev|hacker|software|api|data|ai)\b/i, ["mono", "techno", "pixel"]],
  [/\b(retro|8-?bit|pixel\w*|vhs|synth\w*|vaporwave)\b/i, ["pixel", "mono", "techno"]],
  [/\b(play\w*|fun|kids?|child\w*|friendly|bubbly|cute|cheerful|candy)\b/i, ["rounded", "quirky", "geometric"]],
  [/\b(bold|loud|hype|sports?|athlet\w*|energ\w*|aggressive|streetwear|fast|racing|trailer|impact|punchy|intense)\b/i, ["condensed", "heavy", "extended"]],
  [/\b(vintage|classic|heritage|book\w*|novel|history|historic\w*|traditional|newspaper|journal\w*)\b/i, ["editorial-serif", "serif", "slab"]],
  [/\b(dark|metal|goth\w*|medieval|horror|gritty|dread|occult|ritual)\b/i, ["blackletter", "display", "heavy"]],
  [/\b(punk|raw|brutal\w*|underground|zine|diy|rebel\w*|chaotic|weird|strange|experimental|avant-?garde)\b/i, ["quirky", "grotesk", "heavy"]],
  [/\b(minimal\w*|clean|calm|quiet|modern|simple|swiss|corporate|trust\w*|serious)\b/i, ["grotesk", "geometric", "editorial-serif"]],
  [/\b(warm|organic|natural|handmade|craft\w*|cozy|personal|human|food|coffee)\b/i, ["quirky", "editorial-serif", "rounded"]],
];

// With no tone word at all: three different voices, so the offer is a real choice.
const NEUTRAL = ["grotesk", "editorial-serif", "mono"];

// Faces of each kind, the foundry ones first (the common fonts are what the advice moves away from).
// OFFERS names exist in the catalog; library {topic:"fonts", search:"<kind>"} lists the rest.
export const CLASS_OFFERS = Object.freeze({
  "editorial-serif": ["Mazius Display", "Ortica", "Instrument Serif", "Fraunces", "Newsreader"],
  serif: ["Sneaky Times", "Newsreader", "Libre Caslon Text"],
  grotesk: ["Apfel Grotezk", "Ronzino", "Schibsted Grotesk", "Space Grotesk"],
  geometric: ["Ribes", "Jost", "Urbanist"],
  condensed: ["Commune Nuit Debout", "Aujournuit Condensed", "Bebas Neue", "Big Shoulders Display"],
  heavy: ["Typefesse", "Trickster", "Archivo Black"],
  extended: ["Mattone", "Sporting Grotesque", "Syncopate", "Unbounded"],
  mono: ["Departure Mono", "Commit Mono", "Necto Mono", "JetBrains Mono"],
  pixel: ["Borges Pixel", "Departure Mono", "Silkscreen"],
  techno: ["Lment", "Oxanium", "Chakra Petch"],
  blackletter: ["Pirata One", "UnifrakturCook"],
  rounded: ["Nunito", "Fredoka", "Quicksand"],
  quirky: ["Format 1452", "Runic Sans", "Apfel Grotezk"],
  display: ["Daubenton", "Halibut", "Coconat"],
  slab: ["Boeticher", "Zilla Slab", "Roboto Slab"],
  caps: ["Daubenton", "Boeticher"],
});

/** The kinds of face a brief's words point to, best first, always 3 (padded with the neutral trio). */
export function toneClasses(texts) {
  const text = (Array.isArray(texts) ? texts : [texts]).map((value) => String(value ?? "")).join("\n");
  const scores = new Map();
  for (const [pattern, classes] of TONES) {
    const hits = text.match(new RegExp(pattern.source, "gi"))?.length ?? 0;
    if (!hits) continue;
    classes.forEach((kind, position) => scores.set(kind, (scores.get(kind) ?? 0) + hits * (3 - position)));
  }
  const ranked = [...scores].sort((a, b) => b[1] - a[1]).map(([kind]) => kind);
  return [...new Set([...ranked, ...NEUTRAL])].slice(0, 3);
}

/** One named face per kind, never one the text already uses: [{family, kind}], in the kinds' order. */
export function typeOffers(kinds, avoid = []) {
  const skip = new Set(avoid.map((name) => String(name).toLowerCase()));
  const offers = [];
  for (const kind of kinds) {
    const family = (CLASS_OFFERS[kind] ?? []).find((name) => !skip.has(name.toLowerCase()));
    if (!family) continue;
    skip.add(family.toLowerCase());
    offers.push({ family, kind });
  }
  return offers;
}
