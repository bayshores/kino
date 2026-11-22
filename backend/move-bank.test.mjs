// The Move Bank (assets/move-bank.json, engine/moveBank.js, backend/move-bank.mjs): every record
// traces to a studied edit and builds with real kino names; a cue gets the nearest moves by its
// context; picks differ from each other and from the moves the edit already uses; the person's own
// labeled references join the bank with their source.
import assert from "node:assert/strict";
import test from "node:test";
import { BANK_BEATS, BANK_EVENTS, BANK_SECTIONS, BANK_SOUNDS, bankIndex, cueOfWords, nearestMoves, usedNames } from "../engine/moveBank.js";
import { moveBankData, ownMoves, OWN_MOMENTS, projectMoveBank } from "./move-bank.mjs";
import { TECHNIQUES } from "../engine/techniques.js";
import { MOVE_NAMES } from "../engine/blocks/moves/index.js";
import { EFFECTS } from "../engine/effects/catalog.js";
import { MADE_CARDS } from "../engine/deck.js";

const data = moveBankData();
const bank = bankIndex(data);

test("every bank record has a source, a song context, a footage event and kino names that exist", () => {
  const names = new Set([...TECHNIQUES.map((entry) => entry.tag), ...MOVE_NAMES, ...EFFECTS.map((entry) => entry.key), ...MADE_CARDS.map((card) => card.name)]);
  assert.ok(data.moves.length >= 60 && data.moves.length <= 150, `${data.moves.length} moves`);
  assert.equal(new Set(data.moves.map((move) => move.id)).size, data.moves.length, "ids are unique");
  for (const move of data.moves) {
    assert.ok(data.refs[move.ref]?.url && data.refs[move.ref]?.maker, `${move.id}: its reference is listed with a maker and link`);
    assert.ok(Number.isFinite(move.at) && move.at >= 0, `${move.id}: a time in its source`);
    assert.ok(BANK_SECTIONS.includes(move.section) && BANK_BEATS.includes(move.beat), `${move.id}: section and beat`);
    assert.ok(BANK_EVENTS.includes(move.event) && BANK_SOUNDS.includes(move.sound), `${move.id}: event and sound`);
    assert.ok(move.kino.length && move.kino.every((name) => names.has(name)), `${move.id}: kino names ${move.kino}`);
    assert.ok(move.what.length > 10 && !move.what.includes("—"), `${move.id}: what the editor did`);
  }
  // Retrieval needs a spread: 3+ makers.
  assert.ok(new Set(Object.values(data.refs).map((ref) => ref.maker)).size >= 10);
});

test("a cue gets the nearest moves by its section, beat and footage event", () => {
  const drop = nearestMoves(bank, cueOfWords("drop downbeat impact"));
  assert.equal(drop.length, 3);
  assert.deepEqual([drop[0].section, drop[0].beat, drop[0].event], ["drop", "downbeat", "impact"]);
  const quiet = nearestMoves(bank, cueOfWords("break stop still"));
  assert.deepEqual([quiet[0].section, quiet[0].beat, quiet[0].event], ["break", "stop", "still"]);
  assert.ok(quiet.every((move) => ["break", "outro", "build"].includes(move.section)), quiet.map((move) => move.id).join(" "));
  // Plain words read as the vocabulary: "glow" is a light event, "lyric" a word beat.
  assert.deepEqual(cueOfWords("the intro, a glow on the lyric"), { section: "intro", beat: "word", event: "light", sound: null });
});

test("picks differ from each other and from the moves the edit already uses", () => {
  const cue = cueOfWords("drop downbeat impact");
  const first = nearestMoves(bank, cue);
  assert.equal(new Set(first.map((move) => move.kino[0])).size, 3, "three different main names");
  assert.equal(new Set(first.map((move) => data.refs[move.ref].maker)).size, 3, "three different makers");
  const used = [first[0].kino[0]];
  const again = nearestMoves(bank, cue, { used });
  assert.equal(again.length, 3);
  assert.ok(again.every((move) => !used.includes(move.kino[0])), again.map((move) => move.kino[0]).join(" "));
  // The scene's transitions check found count as used (a cut never does): no fade-black or dissolve pick.
  const gap = nearestMoves(bank, cueOfWords("build stop still gap"), { used: usedNames(["glow"], { "fade-black": 2, dissolve: 1, cut: 9 }) });
  assert.ok(gap.length && gap.every((move) => !["fade-black", "dissolve", "glow"].includes(move.kino[0])), gap.map((move) => move.kino[0]).join(" "));
});

test("the person's labeled references join the bank with their source, capped and read again only when they change", async () => {
  const refs = [{ id: "yt:abc", heard: { change: { at: 10 } }, seen: [{ at: 12.5, kinds: ["overlay"], words: "a light leak over the hit" }, { at: 3, kinds: ["plain"], words: "nothing named" }] }];
  const own = ownMoves(refs);
  assert.equal(own.length, 1);
  assert.deepEqual([own[0].ref, own[0].at, own[0].section, own[0].event, own[0].own], ["yt:abc", 12.5, "drop", "light", true]);
  assert.ok(own[0].kino.includes("light-leaks"), own[0].kino.join(" "));
  let reads = 0;
  const read = async () => { reads += 1; return refs; };
  const picks = nearestMoves(await projectMoveBank("p1", 4, read), cueOfWords("drop light"));
  assert.equal(picks[0].ref, "yt:abc");
  await projectMoveBank("p1", 4, read);
  assert.equal(reads, 1, "the same labels revision reads the references once");
  // At most OWN_MOMENTS labeled moments a project, the last ones kept.
  const many = [{ id: "yt:many", seen: Array.from({ length: OWN_MOMENTS + 50 }, (_, index) => ({ at: index, kinds: ["overlay"], words: "glow" })) }];
  const capped = ownMoves(many);
  assert.deepEqual([capped.length, capped[0].at], [OWN_MOMENTS, 50]);
});
