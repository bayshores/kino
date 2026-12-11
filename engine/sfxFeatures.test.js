import { test } from "node:test";
import assert from "node:assert/strict";
import { centroidAt, centroidTrack, classifyEffect, EDIT_KINDS, isLaserSweep, isVoiceHeard, LASER_FALL, heardText, nameAndUse, pickForHit, soundFamily, soundFeatures, TONAL, voiceWords } from "./sfxFeatures.js";

const RATE = 22050;
let seed = 7;
const noise = () => { seed = (seed * 16807) % 2147483647; return (seed / 2147483647) * 2 - 1; };
const make = (seconds, at) => Float32Array.from({ length: Math.round(seconds * RATE) }, (_, i) => at(i / RATE));

test("a laser reads as a pitched tone, a whoosh, a boom and a shutter tick as the edit kinds they are", () => {
  const laser = make(0.3, (t) => Math.sin(2 * Math.PI * (2000 * t - 2500 * t * t)) * Math.exp(-t * 8) * 0.8);
  let air = 0, body = 0;
  const whoosh = make(0.6, (t) => { air = 0.85 * air + 0.15 * noise(); return air * Math.sin((Math.PI * t) / 0.6) ** 2 * 2; });
  // A boom's 55 Hz thump is under 200 Hz, so it does not count as pitched.
  const boom = make(0.8, (t) => { body = 0.7 * body + 0.3 * noise(); return (body * 0.6 + Math.sin(2 * Math.PI * 55 * t) * 0.7) * Math.exp(-t * 6); });
  const tick = make(0.08, (t) => noise() * Math.exp(-t * 120));
  const measured = Object.fromEntries(Object.entries({ laser, whoosh, boom, tick }).map(([name, samples]) => [name, soundFeatures(samples, RATE)]));
  assert.deepEqual(Object.fromEntries(Object.entries(measured).map(([name, fx]) => [name, classifyEffect(fx)])), { laser: "tone", whoosh: "whoosh", boom: "impact", tick: "click" });
  assert.ok(measured.laser.tonality >= TONAL && measured.whoosh.tonality < 0.1, JSON.stringify(measured));
  assert.ok(measured.whoosh.attack > 0.1 && measured.boom.attack <= 0.03 && measured.tick.centroid > 3000);
  // No move kind ever takes a tone.
  assert.equal(Object.values(EDIT_KINDS).flat().includes("tone"), false);
});

test("a fast pitch fall of 12 semitones or more marks a laser; a steady tone and a whoosh do not fall", () => {
  // 5000 Hz down to 400 Hz in 0.12 s (30 semitones), the zap the rejected trailer used.
  const zap = make(0.12, (t) => Math.sin(2 * Math.PI * (5000 * t - 19167 * t * t)) * Math.exp(-t * 6) * 0.8);
  const beep = make(0.25, (t) => Math.sin(2 * Math.PI * 1000 * t) * Math.exp(-t * 6) * 0.8);
  let air = 0;
  const whoosh = make(0.6, (t) => { air = 0.85 * air + 0.15 * noise(); return air * Math.sin((Math.PI * t) / 0.6) ** 2 * 2; });
  const [zapFx, beepFx, whooshFx] = [zap, beep, whoosh].map((samples) => soundFeatures(samples, RATE));
  assert.ok(zapFx.fall >= LASER_FALL && isLaserSweep(zapFx), JSON.stringify(zapFx));
  assert.ok(beepFx.fall < 3 && !isLaserSweep(beepFx) && !isLaserSweep(whooshFx), JSON.stringify([beepFx, whooshFx]));
});

test("a sound's family comes from its words, CLAP's labels and its pitch fall, and reads as one line", () => {
  const laser = { words: "Laser blast", clap: [["laser zap", 0.66], ["sci-fi computer blip", 0.43], ["whoosh", 0.2]], facts: { tonality: 0.98, fall: 28 } };
  // The model called a whoosh "a buzzer", a glitch "a gavel": CLAP's top label wins over one wrong word.
  const swish = { words: "A buzzer, used in game shows", clap: [["whoosh", 0.53], ["swish", 0.4], ["riser", 0.2]], facts: { tonality: 0.1, fall: 0, kind: "whoosh" } };
  const glitch = { words: "A gavel hitting a block", clap: [["glitch noise", 0.4], ["digital stutter", 0.3], ["snap", 0.2]], facts: { tonality: 0.05, fall: 0 } };
  assert.deepEqual([laser, swish, glitch].map(soundFamily), ["sci-fi", "whoosh", "glitch"]);
  assert.equal(soundFamily({}), "other");
  // The pitch fall alone points at a laser when the words and labels are vague.
  assert.equal(soundFamily({ words: "a sharp sound", facts: { tonality: 0.9, fall: 22 } }), "sci-fi");
  // A voice is a voice whatever its shape measured: the AMV pack's giggle measured as a whoosh.
  assert.equal(soundFamily({ words: "Giggling", clap: [["8-bit power up", 0.17]], facts: { kind: "whoosh" } }), "voice");
  assert.deepEqual([isVoiceHeard({ words: "Giggling", family: "whoosh" }), isVoiceHeard({ words: "Whoosh transition", family: "whoosh" }), isVoiceHeard(null)], [true, false, false]);
  assert.deepEqual([voiceWords({ words: "Giggling" }), voiceWords({ words: "Evil laugh" })], ["voice giggling laugh", "voice evil laugh"]);
  assert.equal(heardText({ words: "airy swish", family: "whoosh", facts: { tonality: 0.9, fall: 3 } }), "whoosh: airy swish, falls 3 st");
  assert.equal(heardText({ words: "airy swish", family: "whoosh", facts: { tonality: 0.1, fall: 9 } }), "whoosh: airy swish");
  assert.equal(heardText(null), null);
  assert.deepEqual(nameAndUse("Laser blast, commonly used in sci-fi movies or video games."), { words: "Laser blast", use: "commonly used in sci-fi movies or video games" });
  assert.deepEqual(nameAndUse("**Sound:** Laser blast.  \n**Use:** Sci-fi weapon effects."), { words: "Laser blast", use: "Sci-fi weapon effects" });
  assert.deepEqual(nameAndUse("**Whoosh.** Used for transitions."), { words: "Whoosh", use: "Used for transitions" });
});

test("each hit takes the sound nearest the song's brightness there, never the same file twice in a row", () => {
  const sounds = [{ id: "dark", fx: { centroid: 500 } }, { id: "mid", fx: { centroid: 2000 } }, { id: "bright", fx: { centroid: 6000 } }];
  assert.equal(pickForHit(sounds, { near: 1200 }).id, "mid");
  assert.equal(pickForHit(sounds, { near: 1200, previous: "mid" }).id, "dark");
  assert.equal(pickForHit(sounds, { near: 1200, uses: new Map([["mid", 2]]) }).id, "dark");
  assert.equal(pickForHit([sounds[0]], { previous: "dark" }), null);
  // The song's brightness every 0.1 s: a bright half after a dark half.
  const song = make(2, (t) => (t < 1 ? Math.sin(2 * Math.PI * 200 * t) : noise()) * 0.3);
  const track = centroidTrack(song, RATE);
  assert.ok(centroidAt(track, 0.5) < 400 && centroidAt(track, 1.5) > 3000, JSON.stringify([centroidAt(track, 0.5), centroidAt(track, 1.5)]));
});
