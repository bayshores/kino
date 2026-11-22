// Text that is plainly a stand-in for words nobody wrote yet ("lyric line 1", "lorem ipsum",
// "your title"). The placeholder_text check (quality/rules/placeholder.js) and add_captions
// {replace:"placeholders"} (lyrics.js) both read it. It matches a whole text, never a word inside
// one: "Timeline", "Hotline 24/7" and "Text me" are real words.

// Words a numbered stand-in is built from: "lyric line 1", "caption 3", "title 2".
const STAND_IN_WORDS = "lyrics?|caption|title|text|headline|heading|subtitle|subhead|line|label";
// Words that stand in only when the same one repeats with a changing number ("item 1, item 2").
const REPEATED_WORDS = "item|sample|example|demo|test|dummy|foo|slide|point|bullet|feature|name|word|quote";

const NUMBERED = new RegExp(`^(?:(?:${STAND_IN_WORDS})\\s+){1,2}#?\\d{1,3}$`);
const NUMBERED_STEM = new RegExp(`^((?:(?:${STAND_IN_WORDS}|${REPEATED_WORDS})\\s+){1,2})#?\\d{1,3}$`);
const BARE = /^(?:headline|heading|subheadline|subhead|subtitle|placeholder|tbd|tba|todo|xxx+)(?:\s+text)?$/;
const SAYS_HERE = new RegExp(`^(?:(?:${STAND_IN_WORDS}|copy|tagline|message|name)\\s+here|(?:your|insert|add|enter|type)\\s+(?:your\\s+)?(?:${STAND_IN_WORDS}|copy|tagline|message|name)(?:\\s+here)?)$`);
const BRACKETED = new RegExp(`^\\[(?:${STAND_IN_WORDS}|name|placeholder|your [a-z ]{2,20})(?:\\s+\\d{1,3})?\\]$`);
const ANGLED = /^<[^<>]{1,40}>$/;
const LOREM = /\blorem ipsum\b|\bdolor sit amet\b/;

const plain = (text) => String(text ?? "").toLowerCase().replace(/\s+/g, " ").trim();

/** Why one text is a stand-in ("a numbered stand-in", "lorem ipsum", ...), or null. */
export function placeholderText(text) {
  const value = plain(text);
  if (!value) return null;
  if (LOREM.test(value)) return "lorem ipsum";
  if (NUMBERED.test(value)) return "a numbered stand-in";
  if (BARE.test(value) || SAYS_HERE.test(value)) return "a stand-in phrase";
  if (BRACKETED.test(value) || ANGLED.test(value)) return "a bracketed stand-in";
  return null;
}

/**
 * The stem of a numbered text ("item 1" gives "item"), or null. Two texts with one stem and
 * different numbers are one stand-in repeated.
 */
export function numberedStem(text) {
  const found = NUMBERED_STEM.exec(plain(text));
  return found ? found[1].trim() : null;
}

/**
 * The stand-ins among `texts` ({id, text}): each one placeholderText finds, and the texts that
 * share a numbered stem (two or more, the numbers different). Returns [{id, text, why}].
 */
export function placeholdersIn(texts) {
  const found = new Map();
  for (const entry of texts) {
    const why = placeholderText(entry.text);
    if (why) found.set(entry.id, { ...entry, why });
  }
  const stems = new Map();
  for (const entry of texts) {
    const stem = numberedStem(entry.text);
    if (stem) stems.set(stem, [...(stems.get(stem) ?? []), entry]);
  }
  for (const [stem, entries] of stems)
    if (new Set(entries.map((entry) => plain(entry.text))).size >= 2)
      for (const entry of entries) if (!found.has(entry.id)) found.set(entry.id, { ...entry, why: `"${stem} N" repeated with only the number changing` });
  return [...found.values()];
}
