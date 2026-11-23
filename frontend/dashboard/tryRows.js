// The try options screen's words and lists (tries.jsx, backend/agent/tries.mjs), as plain data.

export const ANSWER_WORDS = { none: "none of these", skip: "to skip", yours: "your call" };

const OPEN = (round) => round.status === "waiting" || round.status === "rendering";
const ANSWERED = new Set(["picked", "answered", "yours"]);

/**
 * The round the screen shows: the first one rendering or waiting (questions asked together show
 * in the order asked), else the newest.
 */
export const shownRound = (tries) => (tries?.rounds ?? []).find(OPEN) ?? tries?.rounds?.at(-1) ?? null;

/** What a round's answer says: "B, whip pan", their own words in quotes, "none of these", "your call", or null. */
export function answerWords(round) {
  if (!round?.pick) return null;
  if (round.pick === "other") return `"${round.words ?? ""}"`;
  const option = round.options.find((entry) => entry.letter === round.pick);
  return option ? `${option.letter}, ${option.name}` : ANSWER_WORDS[round.pick] ?? round.pick;
}

/** The left list: every round kept, then the topics planned next. [{key, mark, text, current}] */
export function roundList(tries, current) {
  const rounds = (tries?.rounds ?? []).map((round) => ({
    key: round.id, current: round.id === current?.id, text: round.topic,
    mark: ANSWERED.has(round.status) ? "✓" : OPEN(round) ? "●" : round.status === "failed" ? "!" : "–",
  }));
  return [...rounds, ...(tries?.later ?? []).map((topic, index) => ({ key: `later-${index}`, current: false, text: topic, mark: "○" }))];
}

const number = (id) => Number(String(id).slice(1));
// Whether `entry` was asked in the same call as `round` (its steps).
const sameAsk = (round, entry) => {
  const first = number(round.id) - (round.step ?? 1) + 1;
  return number(entry.id) >= first && number(entry.id) < first + (round.of ?? 1);
};

/** The questions asked together with `round` (its step of), in order: [{id, topic, status, current}]. */
export function questionGroup(tries, round) {
  if (round?.kind !== "question") return [];
  return (tries?.rounds ?? []).filter((entry) => entry.kind === "question" && sameAsk(round, entry))
    .map((entry) => ({ id: entry.id, topic: entry.topic, status: entry.status, current: entry.id === round.id }));
}

/** How many questions from other asks wait besides `round`'s own (queued behind it, backend tries.mjs): the count chip. */
export function queuedCount(tries, round) {
  if (round?.kind !== "question") return 0;
  return (tries?.rounds ?? []).filter((entry) => entry.kind === "question" && entry.status === "waiting" && !sameAsk(round, entry)).length;
}
