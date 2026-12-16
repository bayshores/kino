// What is wrong with a video file's picture. The import's full decode (backend/shot-detection.mjs,
// the one that finds the shots) measures it once, and the media record keeps it as `damage`:
//   { errors, first, spans: [{start, end}], endsAt?, stated? }
// `errors` decoder error lines and the `first` of them; `spans` the file seconds around them;
// `endsAt` of `stated` when the picture stops before the length the file states. A healthy file
// has no `damage`.
const seconds = (value) => `${Math.round(value * 100) / 100}`;

/**
 * The file seconds whose picture is not to be trusted, in order: around each decoder error, and
 * from where the picture stops to the end.
 */
export function damagedSpans(damage) {
  if (!damage) return [];
  const spans = (damage.spans ?? []).map((span) => ({ start: span.start, end: span.end }));
  if (Number.isFinite(damage.endsAt)) spans.push({ start: damage.endsAt, end: Infinity });
  return spans;
}

/** What is wrong, in one sentence part: the import answer and the damaged_clip check say it. */
export function damageText(damage) {
  if (!damage) return "";
  const where = (damage.spans ?? []).slice(0, 4).map((span) => `${seconds(span.start)}-${seconds(span.end)} s`).join(", ");
  const errors = `${damage.errors} decode error${damage.errors === 1 ? "" : "s"}${where ? ` around ${where} of the file` : ""}${damage.first ? ` (first: ${damage.first})` : ""}`;
  return Number.isFinite(damage.endsAt) ? `${errors}; the picture stops at ${seconds(damage.endsAt)} s of the ${seconds(damage.stated)} s the file states` : errors;
}
