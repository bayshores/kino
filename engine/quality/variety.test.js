import test from "node:test";
import assert from "node:assert/strict";
import { varietyFacts, varietyLine, varietyNarrow } from "./variety.js";

// A clip layer: edit time `at` for `dur` seconds, playing `src` from file second `from`.
const clip = (name, src, at, dur, from, animations = []) => ({ id: name, name, type: "video", src, mediaStart: at, mediaDuration: dur, mediaOffset: from, animations });
const effect = (name) => ({ kind: "effect", effect: name, start: 0, duration: 0.3 });
const move = (from, to) => ({ kind: "custom", start: 0, duration: 0.4, from, to });
const scene = (layers, extra = {}) => ({ id: "s", duration: 20, height: 1080, layers, ...extra });
const nameOf = (src) => src.replace("/api/media/", "");

test("variety: source breadth counts files, their time share and the longest run from one", () => {
  const facts = varietyFacts(scene([clip("a1", "/api/media/a", 0, 2, 0), clip("a2", "/api/media/a", 2, 2, 50), clip("a3", "/api/media/a", 4, 2, 90), clip("b1", "/api/media/b", 6, 2, 0)]));
  assert.equal(facts.shots, 4);
  assert.equal(facts.files, 2);
  assert.equal(facts.breadth.files[0].share, 0.75);
  assert.equal(facts.breadth.run.shots, 3);
  assert.ok(Math.abs(facts.breadth.effective - 1 / (0.75 ** 2 + 0.25 ** 2)) < 1e-9);
  // Two layers of one file on screen together are one shot, not two.
  assert.equal(varietyFacts(scene([clip("x", "/api/media/a", 0, 2, 0), clip("y", "/api/media/a", 0, 2, 0)])).shots, 1);
});

test("variety: a later shot that plays file time an earlier one played is reshown, a gap in the file is not", () => {
  const facts = varietyFacts(scene([clip("a1", "/api/media/a", 0, 2, 10), clip("a2", "/api/media/a", 3, 2, 11), clip("a3", "/api/media/a", 6, 2, 40), clip("b1", "/api/media/b", 9, 2, 10)]));
  assert.equal(facts.reshown.shots, 1);
  assert.equal(facts.reshown.list[0].layer, "a2");
  assert.ok(Math.abs(facts.reshown.seconds - 1) < 1e-6);
  // A crop of the same file and file time is the same footage: starts within SAME_SHOT count.
  assert.equal(varietyFacts(scene([clip("a1", "/api/media/a", 0, 2, 10), clip("a2", "/api/media/a", 3, 2, 10.3)])).reshown.shots, 1);
  assert.match(varietyLine(facts, { nameOf }), /reshown: 1 shot show 1 s again \(a2 repeats 1 s of a, file 11-12 s, first shown at 0 s\)/);
});

test("variety: a move stack is the kinds on a shot, not their values, and a declared motif is named", () => {
  const push = (turn) => move({ x: 0, rotation: 0 }, { x: -40, rotation: turn });
  const layers = [0, 1, 2, 3, 4, 5, 6].map((index) => clip(`c${index}`, `/api/media/f${index % 4}`, index * 2, 2, index * 9, [{ kind: "show", start: index * 2 }, effect("zoom-blur"), push(index % 2 ? 1.2 : -1.2)]));
  const facts = varietyFacts(scene(layers), { declared: ["motion-blur"] });
  assert.equal(facts.stacks.distinct, 1);
  assert.equal(facts.stacks.top.count, 7);
  assert.deepEqual(facts.stacks.top.kinds, ["effect:zoom-blur", "move:place", "move:turn"]);
  assert.deepEqual(facts.stacks.top.declared, ["effect:zoom-blur"]);
  const line = varietyLine(facts, { nameOf });
  assert.match(line, /1 distinct stack, the commonest on 7 of 7 shots \(effect:zoom-blur, move:place, move:turn; declared motif: effect:zoom-blur; not declared: move:place, move:turn\)/);
  // The same stack on 7 of 7 shots is narrow: the offer names the unused scanned shots first.
  assert.deepEqual(varietyNarrow(facts), ["stack"]);
  assert.match(varietyLine(facts, { nameOf, pool: [{ label: "gs shot 4" }] }), /offer \(advice, never a gate\): unused scanned shots to try first: gs shot 4/);
  assert.match(line, /no other scanned material: notes \{action:"needs"\}/);
});

test("variety: card styles are counted per role, with the share in the commonest style", () => {
  const text = (name, family, role, size = 200) => ({ id: name, name, type: "text", text: name, fontFamily: family, fontSize: size, role, animations: [] });
  const facts = varietyFacts(scene([text("t1", "Inter", "headline"), text("t2", "Inter", "headline"), text("t3", "Lora", "headline"), text("c1", "Inter", "caption", 30), text("solo", "Inter", "cta")]));
  assert.deepEqual(facts.cards.map((card) => [card.role, card.count, card.styles, card.top.count]), [["headline", 3, 2, 2]]);
  assert.match(varietyLine(facts), /^variety: cards: headline 3 texts, 2 styles \(2 of 3 in Inter regular display, cut in\)$/);
  assert.equal(varietyLine(varietyFacts(scene([])), {}), "");
});
