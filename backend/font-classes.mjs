// Class tags of a catalog family: what kind of face it is, so a search can ask for "blackletter" or
// "condensed" and a check can offer faces by kind. Foundry families carry tags set by eye
// (assets/foundry-fonts.json); a Google family gets tags from its Fontsource category and its name,
// once, when the catalog list is read (not per call). GUESS: names of well-known families, not
// measured shapes; library {topic:"fonts", like} measures the letters themselves.

export const CLASS_TAGS = Object.freeze([
  "blackletter", "brush", "caps", "condensed", "decorative", "display", "editorial-serif", "extended", "geometric", "grotesk",
  "heavy", "humanist", "mono", "pixel", "quirky", "rounded", "sans", "script", "serif", "slab", "stencil", "techno", "typewriter",
]);

// Words a person or an agent writes for a class, and the tag each one means.
export const CLASS_ALIASES = Object.freeze({
  grotesque: "grotesk", grotesk: "grotesk", grotezk: "grotesk", editorial: "editorial-serif", monospace: "mono", monospaced: "mono", fraktur: "blackletter",
  narrow: "condensed", compressed: "condensed", wide: "extended", expanded: "extended", handwriting: "script", handwritten: "script", futuristic: "techno", uppercase: "caps", "all-caps": "caps", round: "rounded",
});

const NAME_RULES = [
  ["condensed", /condensed|narrow|compressed|bebas|anton|oswald|league gothic|fjalla|pathway extreme|big shoulders|saira (?:extra|semi)? ?condensed/i],
  ["extended", /expanded|extended|\bwide\b|unbounded|syncopate|krona|michroma|lexend (?:zetta|peta|giga|mega|tera|exa)|zen dots|orbitron|dela gothic/i],
  ["blackletter", /fraktur|gotisch|pirata|blackletter|jacquard|new rocker|metal mania|unifraktur|grenze gotisch|texturina/i],
  ["pixel", /pixel|silkscreen|press start|vt323|tiny5|micro 5|jersey|workbench|sixtyfour|bitcount|jacquard|doto|handjet/i],
  ["stencil", /stencil|black ops|allerta stencil/i],
  ["slab", /\bslab\b|zilla|rokkitt|arvo|roboto slab|bitter|crete|josefin slab|aleo|alfa slab|bree serif|holtwood/i],
  ["brush", /brush|marker|scrawl|scribble|rock salt|reenie|permanent|kalam|caveat|covered by your grace|nanum pen/i],
  ["typewriter", /typewriter|special elite|courier|cutive/i],
  ["rounded", /rounded|\bround\b|nunito|quicksand|fredoka|comfortaa|baloo|varela round|dosis|kosugi maru/i],
  ["geometric", /montserrat|poppins|jost|outfit|urbanist|league spartan|questrial|didact gothic|lexend|sora|figtree|manrope|red hat display|spartan|kumbh|plus jakarta|dm sans|space grotesk/i],
  ["grotesk", /grotesk|grotesque|archivo|schibsted|bricolage|hanken|instrument sans|familjen|host grotesk|anybody|darker grotesque/i],
  ["humanist", /humanist|open sans|noto sans|source sans|fira sans|pt sans|lato|merriweather sans|cabin|alegreya sans|ubuntu/i],
  ["techno", /orbitron|chakra petch|exo|saira|oxanium|tomorrow|rajdhani|audiowide|share tech|aldrich|electrolize|major mono|syne mono|zen dots/i],
  ["editorial-serif", /playfair|cormorant|fraunces|instrument serif|dm serif|newsreader|libre caslon|bodoni|didot|gloock|young serif|bagnard|abril|italiana|rufina|cinzel|prata|gilda/i],
  ["heavy", /\bblack\b|heavy|ultra|bowlby|alfa slab|dela gothic|rubik mono|climate crisis/i],
];

/**
 * The class tags of a Google (Fontsource) family record: {category, family}. Empty when nothing
 * says. A family with tags of its own (a foundry family) is not passed through here.
 */
export function classTagsOf({ family, category }) {
  const tags = new Set();
  const name = String(family ?? "");
  if (category === "serif") tags.add("serif");
  else if (category === "sans-serif") tags.add("sans");
  else if (category === "monospace") tags.add("mono");
  else if (category === "display") tags.add("display");
  else if (category === "handwriting") tags.add("script");
  if (/\bmono\b|\bcode\b/i.test(name)) tags.add("mono");
  for (const [tag, pattern] of NAME_RULES) if (pattern.test(name)) tags.add(tag);
  // A serif name rule ("slab") is a serif; a stencil or pixel face is a display face.
  if (tags.has("slab") || tags.has("editorial-serif")) tags.add("serif");
  if (tags.has("blackletter") || tags.has("stencil") || tags.has("pixel") || tags.has("brush")) tags.add("display");
  return [...tags].sort();
}

/** The tag a search word means ("narrow" is condensed), or "" when the word is no class. */
export function classWord(word) {
  const lower = String(word ?? "").toLowerCase();
  if (CLASS_ALIASES[lower]) return CLASS_ALIASES[lower];
  return CLASS_TAGS.includes(lower) ? lower : "";
}
