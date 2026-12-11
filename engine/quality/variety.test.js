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

test("variety: shot files cut from one video are one source, and overlapping video time is reshown", () => {
  // Three files cut from video "v" (offsets 100, 200, 100.5 in it) and one other file.
  const layers = ["p", "q", "r", "s", "t", "u"].map((name, index) => clip(name, `/api/media/${name}`, index * 2, 2, 0));
  layers.push(clip("o", "/api/media/o", 12, 2, 0));
  const offsets = { p: 100, q: 200, r: 100.5, s: 300, t: 400, u: 500 };
  const originOf = (src) => { const name = src.slice(-1); return offsets[name] === undefined ? null : { id: "clip:v", title: "Found Video", offset: offsets[name] }; };
  const facts = varietyFacts(scene(layers), { originOf });
  assert.equal(facts.files, 1 + 1);
  assert.equal(facts.fileCount, 7);
  assert.equal(facts.breadth.files[0].title, "Found Video");
  assert.equal(facts.breadth.files[0].shots, 6);
  assert.equal(facts.breadth.run.shots, 6);
  // r (video 100.5-102.5) overlaps p (video 100-102) though they are different files.
  assert.deepEqual(facts.reshown.list.map((entry) => [entry.layer, entry.title]), [["r", "Found Video"]]);
  const line = varietyLine(facts, { nameOf });
  assert.match(line, /7 shots from 2 sources \(7 files, some cut from the same video; .*longest run 6 from Found Video; most time: Found Video 6 shots, 86%, o 1 shot, 14%\)/);
  assert.match(line, /r repeats 1\.5 s of Found Video, video 100\.5-102 s/);
  // Without origins the same layers are 7 files and nothing is reshown.
  assert.equal(varietyFacts(scene(layers)).files, 7);
  assert.equal(varietyFacts(scene(layers)).reshown.shots, 0);
  // Every shot from one video: one source, narrow, and the offer says so.
  const one = varietyFacts(scene(layers.slice(0, 6)), { originOf });
  assert.equal(one.files, 1);
  assert.deepEqual(varietyNarrow(one), ["file"]);
  assert.match(varietyLine(one, { nameOf }), /6 shots from 1 source \(6 files all cut from one video; .*offer \(advice, never a gate\): every shot comes from one video \(Found Video\): notes \{action:"needs"\} asks for other footage, and library \{topic:"footage", search\} finds other sources/);
  // A file whose place in the video is unknown joins the source but is never matched by time to other files.
  const unknown = varietyFacts(scene(layers.slice(0, 2)), { originOf: (src) => ({ id: "clip:v", title: "V", offset: src.endsWith("p") ? 100 : null }) });
  assert.equal(unknown.files, 1);
  assert.equal(unknown.reshown.shots, 0);
});

test("variety: a color grade on every shot is not a stack, a move or a visible effect still is", () => {
  const graded = [0, 1, 2, 3, 4, 5, 6].map((index) => clip(`g${index}`, `/api/media/g${index}`, index * 2, 2, 0, [effect("curves"), effect("hue-saturation"), effect("color_look"), effect("LUT")]));
  const facts = varietyFacts(scene(graded));
  assert.deepEqual(facts.stacks.top.kinds, []);
  assert.deepEqual(facts.stacks.common, []);
  assert.deepEqual(varietyNarrow(facts), []);
  assert.match(varietyLine(facts, { nameOf }), /1 distinct stack, the commonest on 7 of 7 shots \(no animation; no declared motif\)/);
  const kinds = varietyFacts(scene([clip("m", "/api/media/m", 0, 2, 0, [effect("curves"), effect("rgb-shift"), move({ x: 0 }, { x: 9 })])])).stacks.top.kinds;
  assert.deepEqual(kinds, ["effect:rgb-shift", "move:place"]);
});

test("variety: card styles are counted per role, with the share in the commonest style", () => {
  const text = (name, family, role, size = 200) => ({ id: name, name, type: "text", text: name, fontFamily: family, fontSize: size, role, animations: [] });
  const facts = varietyFacts(scene([text("t1", "Inter", "headline"), text("t2", "Inter", "headline"), text("t3", "Lora", "headline"), text("c1", "Inter", "caption", 30), text("solo", "Inter", "cta")]));
  assert.deepEqual(facts.cards.map((card) => [card.role, card.count, card.styles, card.top.count]), [["headline", 3, 2, 2]]);
  assert.match(varietyLine(facts), /^variety: cards: headline 3 texts, 2 styles \(2 of 3 in Inter regular display, cut in\)$/);
  assert.equal(varietyLine(varietyFacts(scene([])), {}), "");
});
