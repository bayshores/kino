// Needs notes, versus reference comparisons, and build/order/board/reference gates.
import { addNeeds, answerNeed, emptyNeeds, finishNeed, NEEDS_WAIVER, needsCall, needState, openNeeds, parseNeedItems, splitImported } from "./needs.mjs";
import { isSubjectEdit } from "./subject-edit.mjs";
import { VIEWER_UNDER } from "./viewer.mjs";
import { isStillFormat } from "../../engine/stillFrame.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { refName, sec } from "./describe.mjs";
import { hasBrief, lockNeeded, orderSteps, REFERENCE_SKIP_UNDER, REFERENCES_WANTED, videoFacts } from "./brief.mjs";
import { openStops } from "./stops.mjs";
import { boardFacts } from "./board.mjs";
import { pickedSketch } from "./sketches.mjs";
import { boardRefKeys, judgeLine, judgeLost, pairCount, pinnedPairs, refForKey, tally, VERSUS_ROWS } from "./judge.mjs";
import { tileSize, VERSUS_EDGE } from "./look.mjs";
import { boardShotKind, craftRow, editLoudest, editPixelKind, gapWords, imageSoftAccent, imageStats, KIND_WORDS, pairRows, pickRows, referenceMoments, ROWS_PER_STILL, shapeLoudest, SOFT_EDGE, softAccentLines } from "./versus.mjs";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { editShots, referenceSkeleton, skeletonGap } from "../skeleton.mjs";
import { call as nextOf, callText } from "./next-call.mjs";
import { AgentError, FIRST_LINES, INSPIRE_WAIT_MS, plural, REFERENCE_WAIVER, versusSeen } from "./service-help.mjs";

export function createServiceVersusGates(ctx) {
  const { agentState, caller, deps, judge, look, now, songShapes, store } = ctx;
  // ---- needs: what the material cannot give the video (needs.mjs) ---------------------------
  // notes {action:"needs", items:[{what, why, ask, options}]} asks the person about what is
  // missing (items:[] says the material is enough); {id, answer, by:"you", quote} records their
  // answer; {id, status:"made"|"sent", layers|media} marks it done. Only the person answers: on
  // the dashboard, or in the chat recorded with their words. A final render waits while one is
  // unfinished (refuseWithoutNeeds).
  // Drafted from the picked treatment in the agent state (needs.mjs needsCall); placeholders without
  // one. With web search on it offers finding the footage too (footageSearchOn).
  const needsAskCall = (state) => nextOf("notes", needsCall(state?.brief?.treatments, { search: ctx.footageSearchOn(), subject: isSubjectEdit(state) }).input);

  const needNextCall = (need) => (need.status === "planned"
    ? nextOf("notes", { action: "needs", id: need.id, status: "made", layers: ["<the layer that does it>"] })
    : need.status === "waiting" ? nextOf("notes", { action: "needs", id: need.id, status: "sent", media: "<its imported src, /api/media/...>" })
    : nextOf("notes", { action: "needs", id: need.id, answer: "<have|option 1|drop|your call|other>", by: "you", quote: "<their words>" }));

  const optionLines = (need) => need.options.map((option, index) => `  option ${index + 1}${option.recommended ? " (recommended)" : ""}: ${option.do} · cost: ${option.cost}`);

  async function notesNeeds(record, input, meta, resolver, codes) {
    const projectId = record.document.id;
    const you = meta.by === "you";
    const at = new Date(now()).toISOString();
    if (input.id === undefined && input.items === undefined) {
      const state = await agentState.read(projectId);
      const needs = state.needs;
      const open = openNeeds(needs);
      const head = !needs?.checked ? "needs: never checked" : open.length ? `${plural(open.length, "need")} not finished` : `needs: the material is enough (rev ${needs.checked.rev})`;
      const lines = open.flatMap((need) => [`${need.id} ${needState(need)}: ${need.ask} (${need.why})`, ...(need.status === "open" ? optionLines(need) : [])]);
      return ctx.done(projectId, { text: [head, ...lines].join("\n"), nextCall: !needs?.checked ? needsAskCall(state) : open.length ? needNextCall(open[0]) : null, data: { needs: needs ?? emptyNeeds() } });
    }
    if (input.id === undefined) {
      let items;
      try { items = parseNeedItems(input.items); } catch (error) { throw Object.assign(new AgentError("bad_input", error.message), { nextCall: needsAskCall() }); }
      // A clip already in the media library is not asked for: file on an item names it (name, src or source address).
      const library = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => mediaAllowedIn(item, projectId));
      const { ask: toAsk, have } = splitImported(items, library);
      const imported = have.map((item) => `${item.what}: already imported as ${item.name} (${item.src}), matched by ${item.how}, so not asked`);
      let added;
      try { added = await agentState.update(projectId, (draft) => (!toAsk.length && have.length && openNeeds(draft.needs).length ? [] : addNeeds(draft.needs ??= emptyNeeds(), toAsk, { rev: record.revision, at }))); }
      catch (error) { throw new AgentError("bad_input", error.message); }
      const text = [added.length
        ? [`needs saved: ${added.map((need) => need.id).join(", ")}. Ask the person each question with its options now (they may not have it); save their answer with by:"you" and quote. A final render waits until each is answered and done.`,
          ...added.flatMap((need) => [`${need.id}: ${need.ask}`, ...optionLines(need)])].join("\n")
        : have.length ? "nothing left to ask the person."
          : `material checked at rev ${record.revision}: enough. Ask later if the story shows a gap.`, ...imported].join("\n");
      return ctx.done(projectId, { text, nextCall: added.length ? needNextCall(added[0]) : null, data: { added, imported: have } });
    }
    let need;
    try {
      if (input.answer !== undefined) {
        need = await agentState.update(projectId, (draft) => {
          const answered = structuredClone(answerNeed(draft.needs ??= emptyNeeds(), { id: input.id, answer: input.answer, you, by: input.by, quote: input.quote, plan: input.plan, at }));
          if (you) draft.inbox.push({ kind: "need", text: `you answered ${answered.id}: ${answered.status === "waiting" ? "you have it and will send it" : answered.status === "dropped" ? "do without it" : answered.answer.plan ?? `option ${answered.answer.option}, ${answered.options[answered.answer.option - 1].do}`}` });
          return answered;
        });
      } else {
        const refs = [input.layers ?? [], input.layer ?? []].flat().map(String);
        const layers = [];
        for (const ref of refs) { try { layers.push(resolver.resolve(ref, "layer")); } catch { /* reported below when none resolve */ } }
        if (refs.length && !layers.length) throw new AgentError("bad_input", `None of ${refs.join(", ")} is a layer of this project: layers names the layers that use it (names or codes).`);
        let media = null;
        if (input.media != null) {
          try { ctx.mediaFileOf({ src: String(input.media) }); media = String(input.media); }
          catch { throw new AgentError("bad_input", `media is the src project {action:"import"} returned (/api/media/...); ${input.media} is not in kino's media library.`); }
        }
        need = await agentState.update(projectId, (draft) => structuredClone(finishNeed(draft.needs ??= emptyNeeds(), { id: input.id, status: input.status, layers, media, at })));
      }
    } catch (error) {
      if (error instanceof AgentError) throw error;
      if (error.code === "not_found") throw new AgentError("not_found", error.message);
      throw new AgentError("bad_input", error.message);
    }
    const left = openNeeds((await agentState.read(projectId)).needs);
    const how = need.layers ? ` (${need.layers.map((id) => refName(id, codes)).join(", ")})` : need.media ? ` (${need.media})` : need.status === "open" ? "" : ` · ${needState(need)}`;
    const nextNeed = need.status === "planned" || need.status === "waiting" ? need : left[0];
    return ctx.done(projectId, { text: `${need.id} ${need.status}${how}${left.length ? ` · ${plural(left.length, "need")} not finished` : " · all needs done"}`,
      nextCall: nextNeed ? needNextCall(nextNeed) : null, data: { need } });
  }

  // The needs gate: a final render waits while a need is unanswered, a "have" is not sent or a
  // picked option is not made (needs_open), and a whole video of 15 s or more with footage or
  // speech waits until its material was checked (needs_unchecked). The same calls go ahead as at
  // the viewer gate: the person's, stills, cut-short renders and a waive_check {code:"needs"}.
  async function refuseWithoutNeeds(record, scenes, { format, options }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you" || isStillFormat(format)) return;
    const whole = scenes.filter((scene) => !(Number.isFinite(options?.duration) && options.duration < scene.duration - 0.01));
    if (!whole.length) return;
    if ((record.document.checkWaivers ?? []).some((waiver) => waiver.code === NEEDS_WAIVER && (waiver.target === "*" || whole.some((scene) => scene.id === waiver.target)))) return;
    const state = await agentState.read(record.document.id);
    const open = openNeeds(state.needs);
    const skip = "A draft render is allowed now.";
    if (open.length)
      throw Object.assign(new AgentError("needs_open", `Not finished: ${open.map((need) => `${need.id} ${needState(need)} (${need.what})`).join("; ")}.`, {
        next: `Unanswered: ask the person its question and options, then save their answer (answer, by:"you", quote). Waiting: status "sent" with media once they give it. Planned: make the option, then status "made" with layers. ${skip}`,
      }), { nextCall: needNextCall(open[0]) });
    // A video with no brief has no story to check the material against (wholeIntents).
    if (state.needs?.checked || !hasBrief(state.brief)) return;
    for (const scene of whole) {
      if (scene.duration < VIEWER_UNDER || !(await ctx.hasFootageOrSpeech(scene, record.document))) continue;
      throw Object.assign(new AgentError("needs_unchecked", "The material was never checked against the story: look for what it cannot give the video, search it for substitutes, then ask the person (notes needs), or items:[] when it is enough.", { next: `notes {action:"needs", items:[{what, why, ask, options}]}. ${skip}` }), { nextCall: needsAskCall(state) });
    }
  }

  // ---- look versus and the reference gate (judge.mjs) ---------------------------------------
  // Agents overrate their own edits. look {mode:"versus"} puts the edit's frames beside the saved
  // references' stills at the same place (versus.mjs: opening, loudest change, ending, the rest by
  // position; a pin on its own shot; the same kind first), with the craft gaps that transfer (hero fill, contrast, and the
  // reference_drift rows on type, motion, holds and cuts) and the person's blind judge result for
  // this revision. A final render needs one for the revision it renders (refuseWithoutReference).
  // Reference stills' stats are kept here so a second versus reads no picture twice.
  const versusStatsCache = new Map();

  function saveReference(search) {
    return `library {topic:"inspire", search:${JSON.stringify(search)}}, then library {topic:"inspire", name:"save yt:<id>", take:"<what this edit takes from it>"}`;
  }

  // The newest other projects that saved references (looks at 8 projects at most, so the cost does
  // not grow with the number of projects), for the call that copies theirs into this one.
  async function siblingsWithReferences(projectId) {
    const found = [];
    try {
      const others = (await store.listProjects()).filter((project) => project.id !== projectId)
        .sort((a, b) => String(b.updatedAt ?? "").localeCompare(String(a.updatedAt ?? "")));
      for (const project of others.slice(0, 8)) {
        if (found.length >= 3) break;
        if ((await deps.inspire.savedCount(project.id).catch(() => 0)) > 0) found.push(project.id);
      }
    } catch { /* the answer names the call with a placeholder */ }
    return found;
  }

  async function versusLook(input, { record, codes, fonts, state }) {
    if (!deps.inspire) throw new AgentError("failed", "Inspire is not available here.");
    const document = record.document;
    const projectId = document.id;
    if (!(await judge.hasSaved(projectId))) {
      const siblings = await siblingsWithReferences(projectId);
      const copy = `library {topic:"inspire", name:"copy ${siblings[0] ?? "<project>"}"}`;
      throw Object.assign(new AgentError("bad_input", `versus needs a saved reference: ${saveReference(await ctx.findSearchFor(projectId))}; or copy the ones another project saved: ${copy}${siblings.length ? ` (projects with saved references: ${siblings.join(", ")})` : ""}.`), { nextCall: siblings.length ? nextOf("library", { topic: "inspire", name: `copy ${siblings[0]}` }) : undefined });
    }
    // A reference saved before kino kept stills is measured again first (one at a time).
    const refs = await deps.inspire.savedStills(projectId, { wait: INSPIRE_WAIT_MS });
    // The board's pinned keys are matched against every saved reference (key, id or title); only
    // the ones a shot pins, past the first five, are measured and waited for.
    let known = refs;
    const pinKeys = boardRefKeys(document.board);
    if (pinKeys.length) {
      const all = await deps.inspire.savedStills(projectId, { most: Infinity, bare: true });
      const want = [...new Set(pinKeys.map((key) => refForKey(all, key)?.id).filter((id) => id && !refs.some((ref) => ref.id === id)))];
      const more = want.length ? await deps.inspire.savedStills(projectId, { wait: INSPIRE_WAIT_MS, ids: want }) : [];
      known = all.map((ref) => [...refs, ...more].find((entry) => entry.id === ref.id) ?? ref);
    }
    const scenes = document.scenes.filter((item) => !item.isComponent);
    const total = scenes.reduce((sum, item) => sum + item.duration, 0);
    if (!(total > 0)) throw new AgentError("bad_input", "versus needs a video longer than 0 s.");
    // Fair pairs (versus.mjs): rows at the same place in the video (the opening, the loudest change,
    // the ending, the rest by position), each beside the reference moment at that place, the same
    // kind first; a shot's pinned moment (move.ref "phone-film@3.13") on its own row only.
    const rows = Math.min(VERSUS_ROWS, pairCount(total));
    const board = document.board?.shots?.length ? document.board : null;
    const pinned = board ? pinnedPairs(board, scenes[0].id, known, Infinity) : { pairs: [], missing: [], waiting: [] };
    if (!refs.length && !pinned.pairs.length) throw Object.assign(new AgentError("not_ready", 'The saved references have no stills yet: kino is measuring them again, one at a time. look {mode:"versus"} again in a minute.'), { nextCall: nextOf("look", { mode: "versus" }) });
    const prepared = new Map();
    const preparedOf = async (sceneId) => { if (!prepared.has(sceneId)) prepared.set(sceneId, await ctx.prepare(document, sceneId, fonts)); return prepared.get(sceneId); };
    // Each frame of the edit is drawn and read once at the tile size (the kind and the gaps use it).
    const editStatsKept = new Map();
    const editStats = async (sceneId, t) => {
      const key = `${sceneId}@${t}`;
      if (!editStatsKept.has(key)) {
        const scene = await preparedOf(sceneId);
        editStatsKept.set(key, await imageStats((await look.frame(scene, t, tileSize(scene.scene, VERSUS_EDGE).width)).png));
      }
      return editStatsKept.get(key);
    };
    const pool = known.filter((ref) => ref.stills?.length);
    for (const ref of pool) ref.moments = await referenceMoments(ref, versusStatsCache);
    // The edit's moments to pair (versus.mjs pickRows): the opening, the moment of the loudest change
    // (the heaviest song cue), the ending, one shot for each pinned moment, then the rest spread
    // over the video. Board shots are read from what they hold; without a board, even points of
    // the story are read from their pixels.
    // fit_music's cues first, else the music's saved song shape (as reference_range), so a hand-cut edit has one too.
    const peak = editLoudest(document.cues) ?? (await shapeLoudest(scenes, async (layer) => (await songShapes.saved?.(ctx.mediaFileOf(layer))) ?? null));
    const slots = [];
    const notShown = [];
    if (board) {
      const names = await ctx.shotFileNames(board);
      const pinOf = new Map(pinned.pairs.map((pair) => [pair.shot, pair]));
      const shots = board.shots.map((shot, index) => ({ shot, index })).filter(({ shot }) => Number.isFinite(shot?.cue) && shot.dur > 0).map(({ shot, index }) => {
        const prev = board.shots[index - 1] ?? null, next = board.shots[index + 1] ?? null;
        return { start: shot.cue, end: shot.cue + shot.dur, at: sec(shot.cue + shot.dur / 2), shot: index + 1,
          kind: boardShotKind(shot, { name: names[shot.media] ?? null, prev, next, prevName: names[prev?.media] ?? null, nextName: names[next?.media] ?? null, last: index === board.shots.length - 1 }) };
      });
      // One row for each pinned moment (the first shot that pins it), however many shots pin it.
      const firstPins = new Map();
      for (const shot of shots) { const pin = pinOf.get(shot.shot); if (pin && !firstPins.has(`${pin.ref}@${pin.refAt}`)) firstPins.set(`${pin.ref}@${pin.refAt}`, shot); }
      const picked = pickRows(shots, rows, { peak, keep: [...firstPins.values()] });
      for (const row of picked) {
        // The loudest change's row shows the frame just after it.
        const t = row.role === "peak" ? sec(Math.min(Math.max(peak + 0.1, row.start), row.end - 0.05)) : row.at;
        slots.push({ ...row, sceneId: scenes[0].id, t, at: t, pin: row.extra ? null : pinOf.get(row.shot) ?? null });
      }
      // A pinned moment whose shot got no row (the rows are full) is said, not dropped silently.
      for (const shot of firstPins.values()) if (!picked.some((row) => row.shot === shot.shot)) notShown.push(`shot ${shot.shot} ${pinOf.get(shot.shot).pinned}`);
    } else {
      const points = Array.from({ length: rows }, (_, index) => ({ start: (index / rows) * total, end: ((index + 1) / rows) * total, at: ((index + 0.5) / rows) * total }));
      for (const row of pickRows(points, rows, { peak })) {
        const at = row.role === "peak" ? Math.min(peak + 0.1, total - 0.05) : row.at;
        let local = at, scene = scenes[0];
        for (scene of scenes) { if (local < scene.duration) break; local -= scene.duration; }
        const t = sec(Math.min(local, scene.duration));
        slots.push({ ...row, sceneId: scene.id, t, at: sec(at), pin: null, kind: editPixelKind(await editStats(scene.id, t), at / total) });
      }
    }
    const pairs = pairRows(slots, pool, total);
    // The craft gaps of each pair of the same kind (hero fill, contrast); none across kinds.
    for (const pair of pairs) if (pair.still && (pair.same || pair.match === "pinned")) pair.gaps = gapWords(await editStats(pair.sceneId, pair.t), pair.theirs ?? (await imageStats(pair.still, versusStatsCache)));
    const name = (id) => { const ref = known.find((entry) => entry.id === id); return String(ref?.keys?.[0] || ref?.channel || ref?.id || id).slice(0, 16); };
    const placeWords = (pair) => (pair.role === "opening" ? "opening beside theirs" : pair.role === "ending" ? "ending beside theirs"
      : pair.role === "peak" ? (pair.byPlace ? 'loudest change beside the same point (theirs not measured: check {} measures it in the background; look {mode:"versus"} again after)' : "loudest change beside theirs") : "same point of the story");
    const otherWords = { none: (kind) => `no saved reference has ${KIND_WORDS[kind]}`, full: (kind) => `their ${KIND_WORDS[kind]} stills are on ${ROWS_PER_STILL} rows already`, far: (kind) => `no ${KIND_WORDS[kind]} near there` };
    const why = (pair) => (pair.match === "pinned" ? `pinned ${pair.pinned}` : pair.match === "none" ? "no saved reference still"
      : `${placeWords(pair)}, ${pair.same ? `same kind (${KIND_WORDS[pair.kind]})` : `other kind (${(otherWords[pair.otherWhy] ?? otherWords.far)(pair.kind)}; no gap numbers)`}`);
    const shortRole = { opening: "opening ", peak: "loudest ", ending: "ending ", place: "" };
    for (const pair of pairs) await preparedOf(pair.sceneId);
    const image = await look.versusImage(pairs.map((pair) => ({ prepared: prepared.get(pair.sceneId), time: pair.t, still: pair.still,
      editLabel: `${pair.n} ${shortRole[pair.role] ?? ""}${pair.shot ? `shot ${pair.shot} ` : ""}@${pair.at}s`,
      refLabel: (pair.still ? `${pair.n} ${pair.pinned ? `pin ${pair.pinned.split("@")[0]}` : name(pair.ref)} @${pair.refAt}s${pair.seen ? ` ${pair.seen.split(" \"")[0].split(",")[0]}` : ""}` : `${pair.n} no reference still`).slice(0, 34) })));
    const file = await look.save(projectId, "versus", image.png);
    ctx.noteLive({ sceneId: null }, pairs.map((pair) => ({ sceneId: pair.sceneId, time: pair.t })));
    // The reference_drift rows that are off, from each scene's latest full check (check measures
    // it): only the craft that transfers (type size, motion, holds, cuts).
    const drift = [];
    for (const item of scenes) {
      const { findings, unchecked } = await ctx.findingsFor(document, { fonts, codes, sceneId: item.id, rules: ["reference_drift"] });
      const where = scenes.length > 1 ? `${refName(item.id, codes)} ` : "";
      for (const finding of findings) for (const row of String(finding.measured ?? "").split("; ").filter(craftRow)) drift.push(`${where}reference_drift off: ${row}`);
      if (unchecked === "all" || unchecked.length) drift.push(`${where}reference_drift not measured on this revision: check measures it.`);
    }
    // reference_range: the whole video against the range of the saved references (brightness, dark share, text, voice).
    const measuredRefs = ((await deps.inspire?.savedFingerprints?.(projectId).catch(() => [])) ?? []).filter((ref) => Number.isFinite(ref.fingerprint?.look?.brightness)).length;
    const range = [];
    for (const item of measuredRefs >= 2 ? scenes : []) {
      // Measured here (2 frames a second, small; no listening), not read from a check: a check is not kept while a drift measure runs.
      const { findings } = await ctx.findingsFor(document, { fonts, codes, sceneId: item.id, pixels: true, listen: false, rules: ["reference_range"] });
      const where = scenes.length > 1 ? `${refName(item.id, codes)} ` : "";
      for (const finding of findings) range.push(`${where}outside your ${measuredRefs} references: ${finding.measured} (theirs: ${String(finding.required).replace(/^inside your \d+ saved references: /, "")}). check lists each fix.`);
    }
    if (measuredRefs >= 2 && !range.length) range.push(`inside your ${measuredRefs} references in brightness, contrast, dark share, text per 10 s, voice.`);
    // The skeleton gap (backend/skeleton.mjs): shot lengths, lettering and holds beside each saved reference's skeleton, as facts.
    const ourShots = editShots(document);
    for (const ref of known.slice(0, 4)) {
      const full = (await deps.inspire.reference(ref.id, { full: true }).catch(() => null)) ?? ref;
      const gapLine = skeletonGap(referenceSkeleton(full), ourShots);
      if (gapLine) range.push(gapLine);
    }
    // Softness and accent: the frames of these rows against every saved reference's stills (read when
    // versus runs, so references saved before these measures need no new save). A measure, not a check.
    // Each row's frame is drawn once more at SOFT_EDGE (640 px, like the stills): the 320 px tiles are
    // too small to see a 1080p blur of a few pixels.
    const softStats = [];
    for (const pair of pairs) {
      const scene = await preparedOf(pair.sceneId);
      softStats.push(await imageSoftAccent((await look.frame(scene, pair.t, tileSize(scene.scene, SOFT_EDGE).width)).png));
    }
    const softLines = softAccentLines(softStats, pool.map((ref) => ref.moments.map((moment) => moment.stats)));
    const same = pairs.filter((pair) => pair.still && pair.same).length, other = pairs.filter((pair) => pair.still && !pair.same).length;
    // Where the edit is outside its references comes before the per-row detail (an agent that
    // reads the first 8 lines sees it: trace-run6 section 3, `look versus | head -8`).
    const decides = [
      ...(drift.length ? drift : ["reference_drift: near the references in the craft measured."]),
      ...range,
      ...softLines,
      judgeLine(state, record.revision),
      ...(pinned.missing.length ? [`not pinned, no saved reference by that key: ${pinned.missing.join(", ")} (library inspire name:"save yt:<id> as <key>", take:"<what this edit takes>").`] : []),
      ...(pinned.waiting.length ? [`not pinned yet, that reference is saved but not measured yet: ${pinned.waiting.join(", ")} (look {mode:"versus"} again in a minute).`] : []),
    ];
    const lines = [
      `versus rev ${record.revision}: ${pairs.length} rows, yours (left) beside a saved reference (right) at the same place (${peak === null ? "opening, ending" : "opening, loudest change, ending"}, the rest by position): ${same} of the same kind of shot${other ? `, ${other} of another kind` : ""}${pairs.length - same - other ? `, ${pairs.length - same - other} with no reference still` : ""}. Compare craft (hero size, type, overlays, graphics, motion, holds, contrast), not content or footage colors.`,
      ...decides,
      // What each save said this edit takes from it: the rows are read against that.
      ...Object.entries((await deps.inspire.savedTakes?.(projectId).catch(() => null)) ?? {}).map(([id, take]) => `you take from ${id} (${name(id)}): ${take}. Is it on screen?`),
      ...pairs.flatMap((pair) => [`row ${pair.n} ${pair.shot ? `shot ${pair.shot} ` : ""}@${pair.at}s: ${why(pair)}${pair.still ? ` (${name(pair.ref)} @${pair.refAt}s)` : ""}${pair.gaps?.length ? `; ${pair.gaps.join("; ")}` : ""}${pair.far ? `; ${pair.far}` : ""}${pair.full ? `; ${pair.full}` : ""}.`,
        ...(pair.seen ? [`  theirs on screen @${pair.refAt}s: ${pair.seen}`] : [])]),
      ...(notShown.length ? [`not shown (rows full, pin fewer shots to compare each): ${notShown.join(", ")}.`] : []),
      `image ${file}`,
    ];
    // Run by the final render (refuseWithoutReference): it records the comparison and the render's
    // own answer carries these lines and the inbox (done here would hand the inbox to no one).
    if (input.within) {
      await agentState.update(projectId, (draft) => { draft.versus = { rev: record.revision }; });
      return { text: lines.join("\n") };
    }
    return ctx.done(projectId, { text: lines.join("\n"), ...(lines.length >= FIRST_LINES ? { early: { at: 1 + decides.length, next: true } } : {}), images: [{ path: file, mime: "image/png", data: input.inline === false ? undefined : image.png.toString("base64") }],
      data: { rev: record.revision, mode: "versus", path: file, rows: pairs.map((pair) => ({ n: pair.n, at: pair.at, ref: pair.ref, refAt: pair.refAt, match: pair.match, role: pair.role,
        ...(pair.kind ? { kind: pair.kind } : {}), ...(pair.seen ? { seen: pair.seen } : {}), ...(pair.shot ? { shot: pair.shot } : {}), ...(pair.pinned ? { pinned: pair.pinned } : {}), ...(pair.gaps?.length ? { gaps: pair.gaps } : {}), ...(pair.far ? { far: pair.far } : {}) })) } },
    { change(draft) { draft.versus = { rev: record.revision }; } });
  }

  // The reference gate: a final render of the whole video (not a still, not a cut-short stretch)
  // of 5 s or longer is refused while the project has no saved reference. With saved references it
  // needs a look versus of the revision it renders, and is refused while the person's blind judge
  // round of that revision has the references winning more pairs than yours and same together.
  // Short scenes, waive_check {code:"reference"} and calls the person made or allowed in the app
  // go ahead.
  // A final render also needs the direction locked (brief.mjs lockNeeded): a story spine and a
  // style bible the person approved, or one the agent waived with a reason. A video with no brief
  // (a change to an old one) and a rough pass of 30 layers or fewer go ahead.
  async function refuseWithoutLock(record, { format }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you" || isStillFormat(format)) return;
    const lock = lockNeeded(await agentState.read(record.document.id), videoFacts(record.document));
    if (!lock) return;
    throw Object.assign(new AgentError("direction_needed", `No locked direction: a final render of ${videoFacts(record.document).layers} layers needs a story spine and a style bible (notes brief style; with a picked treatment, the idea and a signature too) the person approved, or waived with a reason.`, {
      // All that is left, counted, and how many calls: the idea and signature come first when there is no idea (the spine and fonts are drafted around it).
      next: `${lock.step}. Still needed (${lock.left.length}): ${lock.left.join(", ")}. ${lock.step.startsWith("lock direction: idea + signature") ? `The call below saves the idea and signature; the next notes brief call drafts the spine and fonts around them and can carry style {waived:"<why>"} in the same call when no one is watching.` : "One notes brief call saves them."} A draft render is allowed now.`,
    }), { nextCall: lock.call });
  }

  // An edit builds when it adds a designed layer or an animation: "first" when the video had
  // none before, "more" after, else null. Footage and sound placed as they are (video and audio
  // layers) are material, not building; so is a sound's volume (fades and dips, such as the
  // fades fit_music gives the song a board op adds: run dm2-a's board was refused for them).
  function builtIds(document) {
    const found = new Set();
    const walk = (list) => { for (const animation of list ?? []) { found.add(animation.id); walk(animation.animations); } };
    for (const scene of document.scenes ?? []) for (const layer of scene.layers ?? []) {
      if (layer.type === "audio") continue;
      if (layer.type !== "video") found.add(layer.id);
      walk(layer.animations);
    }
    return found;
  }

  function buildsSomething(before, after) {
    const old = builtIds(before);
    if (![...builtIds(after)].some((id) => !old.has(id))) return null;
    return old.size ? "more" : "first";
  }

  // The order gate (the first build) and the board gate (the first cut), on the edit as built. Every
  // edit asks them once it is worked out; a compose {footage} or a format variant asks them also
  // before its finishing check, so a refused one does not render the edit first. The decision reads
  // the built edit (its scene length, the waivers it adds), never a guess before it.
  async function refuseUnbuilt(projectId, before, after) {
    if (buildsSomething(before, after) === "first") await refuseOutOfOrder(projectId, after);
    await refuseBeforeBoard(projectId, before, after);
  }

  // Building before the order step is done (brief.mjs orderStep) is refused with its call.
  // Calls the person made or allowed in the app go ahead, as at the other gates.
  async function refuseOutOfOrder(projectId, document) {
    const meta = caller.getStore() ?? {};
    if (meta.approved || meta.by === "you") return;
    const state = await agentState.read(projectId);
    if (!hasBrief(state.brief)) return;
    const [order, ...later] = orderSteps(state, await ctx.directionFacts(document));
    if (!order) return;
    const skip = order.call.tool === "notes" ? 'edit waive_check {code:"treatments", target:"*", reason}' : 'edit waive_check {code:"reference", target:"*", reason}';
    // Every gate still open in one answer, so a build does not find them one refusal at a time.
    const then = later.length ? ` Then: ${later.map((entry) => entry.step).join("; ")}.` : "";
    // The find step also offers the same search without the song; the study step names each saved
    // reference still to study, with its exact call.
    const also = order.alt ? ` Or without the song: ${callText(order.alt)}.` : "";
    const study = order.refs ? ` ${REFERENCES_WANTED} saved references must each be studied; still to study: ${order.refs.map((ref) => callText({ tool: "look", input: { mode: "reference", ref } })).join(", ")}.` : "";
    // The label step names every moment still open (one look shows a moment and its neighbors), with one ready seen call.
    const first = order.left?.[0];
    const label = first ? ` Moments still to label: ${order.left.map((entry) => `${entry.ref} at ${entry.at.join(", ")}`).join("; ")}. Each: look {mode:"reference", ref, t} shows it, then library {topic:"inspire", name:"seen ${first.ref} @${first.at[0]} <kinds>: <what you see>"}.` : "";
    throw Object.assign(new AgentError("order_needed", `Nothing was built: this briefed video finds its idea before the template. Next: ${order.step}.${then}`, {
      next: `Send the call below, then build.${also}${study}${label} Importing media, set_brand, notes, library, look and inspect work now. A deliberate skip the person sees: ${skip}.`,
    }), { nextCall: order.call });
  }

  // The storyboard comes before the cut. On a briefed video whose board stop is open and whose
  // board was never approved or allowed (a lapsed approval is the final gate's business), the
  // agent's cut and its draft renders wait for the board, so the person can still change it.
  // Answers { step, call } while the gate holds, else null. The person's own calls pass.
  // `document` is the video the stops are judged on; `saved` the one whose board counts as saved.
  async function boardGate(projectId, document, saved = document) {
    const meta = caller.getStore() ?? {};
    if (meta.approved || meta.by === "you") return null;
    const state = await agentState.read(projectId);
    if (!hasBrief(state.brief)) return null;
    if (!openStops(state, await ctx.videoFactsFor(document), ctx.stopRulesNow()).some((stop) => stop.kind === "board")) return null;
    const passedOnce = (state.stops ?? []).some((round) => round.kind === "board" && (round.status === "allowed" || (round.status === "answered" && String(round.answer?.read_as).startsWith("approve"))));
    if (passedOnce) return null;
    return boardFacts(saved).board
      ? { step: "ask board", call: nextOf("notes", { action: "checkpoint", id: "board" }) }
      : { step: "save the storyboard", call: nextOf("edit", { ops: [{ op: "board", music: pickedSketch(state)?.song ?? "<song layer or file>", shots: [{ '<library {topic:"op", name:"board"}>': "" }] }] }) };
  }

  // Video layers that play one after another (a cut): two enabled ones in a scene whose time
  // ranges differ. A clip placed later on top of a longer one cuts to it as much as one placed
  // after it ends, and so does a short one ending over a longer one; two on the same range
  // play together (a split screen, a picture in picture).
  function cutsVideo(document) {
    return document.scenes.some((scene) => {
      if (scene.isComponent) return false;
      const ranges = scene.layers.filter((layer) => layer.type === "video" && layer.enabled !== false).map((layer) => mediaPlaybackRange(layer, scene.duration)).filter(Boolean);
      return ranges.some((one) => ranges.some((other) => Math.abs(one.start - other.start) > 0.01 || Math.abs(one.end - other.end) > 0.01));
    });
  }

  async function refuseBeforeBoard(projectId, before, after) {
    if (!(buildsSomething(before, after) === "first" || (!cutsVideo(before) && cutsVideo(after)))) return;
    // The saved board is read from the document the edit started from: an edit that would save
    // the board and cut in one call is refused whole, so nothing it holds is saved.
    const gate = await boardGate(projectId, after, before);
    if (!gate) return;
    // Clips placed to see and hear them: the source look does that with no layer.
    const placed = new Set(before.scenes.flatMap((scene) => scene.layers.map((layer) => layer.id)));
    const clips = after.scenes.some((scene) => scene.layers.some((layer) => layer.type === "video" && !placed.has(layer.id)));
    const hear = clips ? ' To see a clip with its sound before the board, no layer needed: look {mode:"source", layer:"<clip code>"}.' : "";
    throw Object.assign(new AgentError("board_needed", `Nothing was built: the storyboard comes before the cut, so the person can still change it. Next: ${gate.step}.`, {
      next: `Importing media, the board op, library, look, notes and inspect work now.${hear}`,
    }), { nextCall: gate.call });
  }

  async function refuseDraftBeforeBoard(record) {
    const gate = await boardGate(record.document.id, record.document);
    if (!gate) return;
    throw Object.assign(new AgentError("board_needed", `A draft waits for the storyboard (never asked): ask board first; look shows frames now. Next: ${gate.step}.`, {
      next: "Importing media, the board op, library, look, notes and inspect work now.",
    }), { nextCall: gate.call });
  }

  async function refuseWithoutReference(record, scenes, { format, options }) {
    const meta = caller.getStore() ?? {};
    if (meta.reviewed || meta.approved || meta.by === "you" || isStillFormat(format)) return;
    if (Number.isFinite(options?.duration) && scenes.every((item) => options.duration < item.duration - 0.01)) return;
    const waivers = (record.document.checkWaivers ?? []).filter((waiver) => waiver.code === REFERENCE_WAIVER);
    if (scenes.every((item) => waivers.some((waiver) => waiver.target === "*" || waiver.target === item.id))) return;
    const skip = `A deliberate skip: edit waive_check {code:"reference", target:"*", reason}. A draft render is allowed now.`;
    if (!(await judge.hasSaved(record.document.id))) {
      if (!deps.inspire || scenes.every((item) => item.duration < REFERENCE_SKIP_UNDER)) return;
      const search = await ctx.findSearchFor(record.document.id);
      throw Object.assign(new AgentError("reference_needed", `No saved reference edits: a final render needs ${REFERENCES_WANTED}+ reference edits like this one, saved and studied, so the video is held to something finished.`, {
        next: `${saveReference(search)}; save ${REFERENCES_WANTED}, study their strips, then render final again. ${skip}`,
      }), { nextCall: nextOf("library", { topic: "inspire", search }) });
    }
    const state = await agentState.read(record.document.id);
    // A briefed video: only references saved before its first build, or studied before it, held
    // the edit to something finished. Ones saved afterwards to pass this gate do not count.
    if (state.firstBuild) {
      const early = new Set([...state.firstBuild.saved, ...state.firstBuild.studied]);
      const saved = await ctx.savedIds(record.document.id);
      if (!saved.some((id) => early.has(id)))
        throw Object.assign(new AgentError("reference_needed", `References saved after building do not count: none of the ${saved.length} saved was saved or studied before the first build (rev ${state.firstBuild.rev}), so none shaped this edit.`, {
          next: `Tell the person the edit was built without references. ${skip}`,
        }), { nextCall: nextOf("edit", { ops: [{ op: "waive_check", code: REFERENCE_WAIVER, target: "*", reason: "<built before the references; the person knows>" }] }) });
    }
    const rev = record.revision;
    const lost = judgeLost(state, rev);
    if (lost) {
      const counts = tally(lost);
      throw Object.assign(new AgentError("reference_needed", `The person judged rev ${rev} blind: references ${counts.references} · same ${counts.same} · yours ${counts.yours}. The references looked more finished at ${counts.lost.map((pair) => `@${pair.at}s`).join(", ")}: work there, then render again.`, {
        next: `look {mode:"versus"} shows those moments beside the references; change yours, then render final again. ${skip}`,
      }), { nextCall: nextOf("look", { mode: "versus" }) });
    }
    // Not seen beside the references yet: kino runs look versus itself, inside this call, and the
    // render's answer carries its lines (the comparison still happens on every final revision;
    // the agent no longer spends a call asking for it: ceiling study, a/b/c result.md FRICTION).
    if (!versusSeen(state, rev)) {
      try {
        const shown = await versusLook({ inline: false, within: true }, { record, codes: await ctx.syncCodes(record.document.id, record.document), fonts: await ctx.fontsFor(record.document), state });
        return shown.text;
      } catch (error) {
        throw Object.assign(new AgentError("reference_needed", `rev ${rev} was not seen beside the saved references, and kino could not run look versus for it (${error.message}).`, {
          next: `look {mode:"versus"}, then render final again. ${skip}`,
        }), { nextCall: nextOf("look", { mode: "versus" }) });
      }
    }
    return "";
  }

  return { buildsSomething, needNextCall, needsAskCall, notesNeeds, refuseDraftBeforeBoard, refuseUnbuilt, refuseWithoutLock, refuseWithoutNeeds, refuseWithoutReference, saveReference, versusLook };
}
