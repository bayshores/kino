// Library verb, Move Bank search/cues, and Inspire search/measure/save flows.
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import { EASINGS, PRESETS } from "../../engine/animation.js";
import { LIBRARY_TOPICS } from "./actions.mjs";
import { FOOTAGE_TOPIC_LINE } from "../footage-finder/actions.mjs";
import { PRESET_DEFINITIONS } from "../../engine/presetCatalog.js";
import { describeOperation, guideTopics, linesMentioning } from "../operation-guide.mjs";
import { closest, nearMiss } from "./refs.mjs";
import { deckCardText } from "./library-catalog.mjs";
import { AGENT_OPERATION_TYPES } from "./translate.mjs";
import { opFromWord } from "./common-mistakes.mjs";
import { refName, sec } from "./describe.mjs";
import { fontsLibraryText } from "./font-help.mjs";
import { EFFECT_KEYS, effectDetailText, effectsListText, plainKey } from "./effects-help.mjs";
import { compareNeed, compareStep, hasBrief, lengthTarget, referenceSearches } from "./brief.mjs";
import { madeNamesIn } from "../../engine/deck.js";
import { BANK_BEATS, BANK_EVENTS, BANK_SECTIONS, BANK_SOUNDS, bankCueLine, bankMoveText, bankSection, cueOfWords, cueWords, nearestMoves, usedNames } from "../../engine/moveBank.js";
import { moveBank, projectMoveBank } from "../move-bank.mjs";
import { mainScene } from "../../engine/board.js";
import { qualityRulesText } from "./quality.mjs";
import { TECHNIQUE_TAGS, techniquesText } from "../../engine/techniques.js";
import { styleContext } from "../../engine/styleSpec.js";
import { TYPE_VERSION } from "../../engine/quality/typeSignature.js";
import { shotsLine } from "../shot-detection.mjs";
import { SOUND_LIMITS, soundsText } from "../sound-search.mjs";
import { actionSoundsText, librarySoundsText, musicText } from "../sound-library.mjs";
import { blockRules, blocksLibraryText, isBlockOperation, movesLibraryText } from "./blocks.mjs";
import { VIDEO_FORMAT_NAMES, videoFormatsText } from "../../engine/blocks/videoFormats.js";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { REACH_HELP } from "./reach-operations.mjs";
import { WORKSPACE_HELP } from "./reach-workspace.mjs";
import { cleanTake, CLOSED_PLATFORM, closedPlatform, fitNote, heardLinesText, ideasAnswerText, ideasProposedText, isYouTubeUrl, MAX_SOUND_SECONDS, projectText, quietDoubt, rankedSoundsText, referenceText, refId, SEARCH_KINDS, searchText, takeCutNote, takeSaysWhat, takeStretch, takeWithoutStretch } from "../inspire.mjs";
import { suggestStyleLines } from "../measure/suggest.mjs";
import { call as nextOf, callText } from "./next-call.mjs";
import { AgentError, BORROW_HELP, guideText, IDEAS_HELP, INSPIRE_WAIT_MS, LIBRARY_NAMES, notAnOp, operationHelp, pageOf, plural, propertyPresetHelp, REFERENCE_WAIVER, RENDER_RULES, RULES_OWN, searchGuide, seenFault, SET_FONT_RULES, soundError, withExample } from "./service-help.mjs";

export function createServiceLibrary(ctx) {
  const { agentState, byYou, caller, deps, fontCatalog, loadFonts, store } = ctx;
  function withDeckFallback(fallbackName, lookup) {
    try { return { text: lookup() }; }
    catch (error) {
      const card = deckCardText(fallbackName);
      if (card) return { text: card };
      throw new AgentError("not_found", error.message, { didYouMean: error.suggestions ?? [] });
    }
  }

  async function libraryFontsLike(input, search) {
    const { fontsLikeText, fontsLikeLabels } = await import("../font-like.mjs");
    const { classFamilies } = await import("./font-help.mjs");
    const { referenceStripFrame } = await import("../measure/strips.mjs");
    const referenceFrame = async (id, t) => {
      const kept = await deps.inspire?.stripsFor?.(id);
      if (!kept) throw new AgentError("not_ready", `${id} has no frame strips: library {topic:"inspire", name:"${id}"} adds and measures it.`);
      // The kept still (640 px wide) when one sits within 0.1 s of t, else the strip frame (240 px):
      // letters measured on the larger picture keep more of their strokes.
      const still = Number.isFinite(t) && kept.stills?.length ? kept.stills.reduce((best, item) => (Math.abs(item.at - t) < Math.abs(best.at - t) ? item : best)) : null;
      if (still && Math.abs(still.at - t) <= 0.1) {
        try { return { bytes: await readFile(path.join(kept.stillsFolder, still.file)), at: still.at, kind: "still" }; } catch { /* fall back to the strip */ }
      }
      const at = Number.isFinite(t) ? t : kept.strips[0]?.at ?? 0;
      return { bytes: await referenceStripFrame(kept.folder, kept.strips, at), at, kind: Number.isFinite(t) ? "strip frame" : "first strip frame, t left out" };
    };
    // Facts beside a face in the ranking (the face stays listed): turned down by the person (the style's
    // rejected texts that name it) or already the type of another project (house memory, type_seen's data).
    const faceMarks = async () => {
      const record = await ctx.projectFor(input).catch(() => null);
      const projectId = record?.document?.id;
      if (!projectId) return null;
      const rejected = styleContext((await agentState.read(projectId).catch(() => null))?.brief?.style ?? null)?.rejected ?? [];
      const seen = deps.house ? (await deps.house.others(projectId, record.document.name).catch(() => []))
        .filter((entry) => entry.type?.family && entry.type.family !== "unknown" && entry.typeVersion === TYPE_VERSION)
        .sort((a, b) => String(b.savedAt ?? "").localeCompare(String(a.savedAt ?? "")))
        .map((entry) => ({ family: entry.type.family, name: entry.name ?? entry.projectId, rev: entry.rev })) : [];
      return { rejected, seen };
    };
    const likeDeps = { fonts: await loadFonts(), catalog: fontCatalog, lookFamilies: (words) => classFamilies(words, fontCatalog), referenceFrame, faceMarks };
    if (input.like != null) {
      try {
        const { text, fonts: found, measures, region, box } = await fontsLikeText(input, likeDeps);
        return { text, data: { fonts: found, measures, region, ...(box ? { box } : {}) } };
      } catch (error) {
        if (error instanceof AgentError) throw error;
        throw new AgentError("bad_input", `fonts like: ${error.message}`);
      }
    }
    // No like: the type labels the project saved on its references come first (their lettering, measured),
    // then the catalog search. A project with no labels, or none open, answers the search alone.
    // (A one-character search asks which fonts draw that glyph: a different job, no labels.)
    const glyphSearch = [...String(search || input.name || "").trim()].length === 1;
    const labels = glyphSearch ? [] : await deps.inspire.typeLabels((await ctx.projectFor(input).catch(() => null))?.document?.id).catch(() => []);
    const fromLabels = await fontsLikeLabels(labels, likeDeps).catch(() => null);
    const searched = await fontsLibraryText(search || input.name, { fonts: likeDeps.fonts, catalog: fontCatalog });
    return fromLabels ? { text: `${fromLabels.text}\n${searched}`, data: { likeLabels: fromLabels.found } } : { text: searched };
  }

  async function librarySounds(input, search) {
    if (!deps.soundLibrary) throw new AgentError("failed", "The sound library is not available here.");
    // actions:true: the scene's visible actions, a library sound offered for each (engine/soundActions.js).
    const record = input.actions === true ? null : await ctx.projectFor(input).catch(() => null);
    // No words with a project open (the first call an agent sends): the cut's actions, as actions:true.
    if (input.actions === true || (!(search || input.name) && record?.document?.scenes?.length)) {
      const opened = record ?? await ctx.projectFor(input);
      const state = await agentState.read(opened.document.id);
      const scene = ctx.sceneFor(opened.document, state.codes, input.scene, state.focus) ?? opened.document.scenes[0];
      if (!scene) throw new AgentError("not_found", `No scene ${input.scene}.`);
      const { actions, more, all, unmeasured } = await ctx.sceneSoundActions(opened.document, scene);
      const media = (await deps.listMedia?.()) ?? [];
      const offers = ctx.offersForActions(all, opened.document, scene, media);
      const placed = scene.layers.filter((layer) => layer.type === "audio" && /^sfx-/.test(layer.id)).length;
      return { text: actionSoundsText({ scene: refName(scene.id, state.codes), actions, more, offers, unmeasured, placed }), data: { actions: all.map((action) => ({ ...action, sounds: (offers[action.id] ?? []).map((sound) => `sfx:${sound.id}`) })) } };
    }
    try {
      const found = deps.soundLibrary.searchSounds(search || input.name, { maxSeconds: input.full === true ? SOUND_LIMITS.maxSeconds : SOUND_LIMITS.defaultSeconds });
      const scene = record?.document?.scenes?.[0];
      const actions = scene ? (await ctx.sceneSoundActions(record.document, scene).catch(() => null))?.all?.length ?? 0 : 0;
      const nearest = found.results.length ? [] : deps.soundLibrary.nearestKinds?.(found.query) ?? [];
      return { text: librarySoundsText(found, { searchOn: ctx.soundSearchOn(), actions, nearest }), data: { sounds: found.results.slice(0, 10).map(({ id, words, seconds, lufs }) => ({ id: `sfx:${id}`, words, seconds, lufs })) } };
    } catch (error) { throw soundError(error); }
  }

  // ---- library ----------------------------------------------------------------------------
  async function library(input) {
    let topic = input.topic ?? "topics";
    // footage: found video (backend/footage-finder/actions.mjs); project import takes its shots (take.mjs).
    if (topic === "footage") return ctx.footage(input);
    // A topic one letter off ("effect", "ops") is that topic; a rules name ("render") is rules {name}.
    let topicNote = "";
    if (!LIBRARY_TOPICS.includes(topic) && typeof topic === "string") {
      const near = LIBRARY_TOPICS.find((name) => name === `${topic}s` || `${name}s` === topic) ?? nearMiss(topic, LIBRARY_TOPICS);
      if (near) { topicNote = `(topic "${topic}" read as "${near}")\n`; topic = near; input = { ...input, topic }; }
      else if (input.name === undefined && (RULES_OWN.includes(topic) || guideTopics().some((entry) => entry.id === topic))) {
        topicNote = `(topic "${topic}" read as rules {name:"${topic}"})\n`;
        input = { ...input, topic: "rules", name: topic };
        topic = "rules";
      }
    }
    if (topicNote) { const reply = await library(input); return { ...reply, text: `${topicNote}${reply.text}` }; }
    // `query` is another name for `search` (kino library topic=fonts query=Roboto).
    const search = String(input.search ?? input.query ?? "");
    if (topic === "topics")
      return { text: `library topics: op {name} (exact rules for one operation), rules {name, search?} (a guide topic; search keeps only its lines that mention a word; workspace covers projects, media, presets, comments and exports), search {search}, easings, presets, fonts {search: a name, or one character such as \"∞\" for the fonts that have it}, media, sounds {search, full?} (kino's built-in sound effects (CC0, plus a few kino makes), sfx:<id>; name:\"openverse\" searches Openverse instead, 10 s or less, full:true up to 60 s, only when the person turned on sound search), music {search: moods, energy, bpm} (built-in mood-tagged tracks, music:<id>, a fallback), effects {name?} (every effect of the catalog; name gives its fields, ranges and defaults), text-effects (saved text effects), blocks {name?} (recipes, looks, slots, timing, tokens), moves {name?} (designed set pieces: zoom-through, whip-pan, caption-words, …), formats {name?} (whole videos to fill: product-launch, app-demo, social-promo, feature-announcement, testimonial; format {name, slots} builds one), guide {name?} (the kino skill, for agents without it; name: one of its references, such as edits or sound), inspire {search?, kind?, name?} (YouTube edits: kino measures their cuts, beat and fingerprint, and keeps frame strips; kind:\"shorts\" finds short vertical edits (YouTube Shorts); kind:\"sounds\" finds sound effects of 60 s or less instead, importable as project {action:\"import\", file:\"yt:…\"}; name: one ref, or \"save yt:…\" (take: what the edit takes from it), \"unsave yt:…\", \"measure yt:…\", \"forget <search n>\", \"copy <project>\" (its saved refs), \"cancel\"), soundtrack {song?, search?, explore?, like?, measure?, note?} (real songs from YouTube first, found by name with song:\"<title> by <artist>\"; Openverse and the Archive fill in when sound search is on; measured, lined up against the story beats and ranked by fit to the person's taste; like:\"yt:…\" adds YouTube's mix for a song; library {topic:\"guide\", name:\"soundtrack\"}), ${FOOTAGE_TOPIC_LINE}, techniques {name?} (the named editing techniques check finds and the style spec uses).`, data: { topics: LIBRARY_TOPICS.filter((name) => name !== "topics") } };
    // op and rules take several names at once (a list, or "a, b"), answered one after another.
    const names = (Array.isArray(input.name) ? input.name : String(input.name ?? "").split(",")).map((name) => String(name).trim()).filter(Boolean);
    if ((topic === "op" || topic === "rules") && names.length > 1) {
      if (names.length > LIBRARY_NAMES) throw new AgentError("bad_input", `name lists at most ${LIBRARY_NAMES} names per call.`);
      const parts = [];
      for (const name of names) {
        try { parts.push((await library({ ...input, name })).text); }
        catch (error) { parts.push(`${name}: ${error.message}${error.details?.didYouMean?.length ? ` Did you mean ${error.details.didYouMean.join(", ")}?` : ""}`); }
      }
      return { text: parts.join("\n\n") };
    }
    if (Array.isArray(input.name)) input = { ...input, name: names[0] };
    if (topic === "op") {
      if (!input.name) throw new AgentError("bad_input", "op needs name, such as add_layer.");
      if (String(input.name) === "borrow_rhythm") return { text: BORROW_HELP };
      // addLayer, add_text or move (an animation preset): the op it stands for.
      const guess = opFromWord(String(input.name), AGENT_OPERATION_TYPES);
      if (guess) {
        const said = guess.preset ? `${input.name} is an animation preset: send it with add_animation {layer, preset:"${guess.preset}", start, duration}.`
          : `${input.name} is ${guess.type}${guess.layerType ? ` with layerType "${guess.layerType}"` : ""}.`;
        return { text: `${said}\n\n${(await library({ ...input, name: guess.type })).text}` };
      }
      const type = String(input.name);
      const notOp = notAnOp(type);
      if (notOp) throw new AgentError("not_found", notOp);
      if (type === "set_font") return { text: withExample(type, SET_FONT_RULES) };
      // move is also an animation preset: say so, for an agent that wants to move a layer.
      if (type === "move") return { text: `${withExample(type, blockRules(type))}\nTo move one layer instead: move is also an animation preset, sent with add_animation {layer, preset:"move", start, duration}.` };
      if (isBlockOperation(type)) return { text: withExample(type, blockRules(type)) };
      if (REACH_HELP[type]) return { text: withExample(type, REACH_HELP[type]) };
      const text = withExample(type, operationHelp(type, Boolean(input.full)));
      return { text: type === "add_animation" ? `${text}\n${propertyPresetHelp()}` : text };
    }
    // rules render, quality and workspace are written here, not in the guide; search narrows them too.
    const ownRules = { render: () => RENDER_RULES, quality: qualityRulesText, workspace: () => WORKSPACE_HELP };
    if (topic === "rules" && Object.hasOwn(ownRules, input.name)) {
      const text = ownRules[input.name](Boolean(search));
      return { text: search ? linesMentioning({ id: input.name, title: input.name, text }, search) : text };
    }
    // rules {name, search}: only the lines of that topic that mention the word (one recipe, say).
    if (topic === "rules") {
      try { return { text: guideText(describeOperation(input.name ? { topic: String(input.name), search: search || undefined } : {})) }; }
      catch (error) {
        if (!/^Unknown topic/.test(error.message)) throw error;
        // Not a rules topic: a guide of that name, its own library topic, or the topics that mention the word.
        const guide = deps.guideText ? await deps.guideText(String(input.name)).catch(() => null) : null;
        if (guide) return { text: `(rules "${input.name}" is library {topic:"guide", name:"${input.name}"})\n${guide}` };
        if (LIBRARY_TOPICS.includes(input.name)) return { text: `${input.name} is its own topic: library {topic:"${input.name}"}.` };
        return { text: `No rules topic "${input.name}"; what mentions it:\n${guideText(searchGuide(String(input.name)))}` };
      }
    }
    if (topic === "search") return { text: guideText(searchGuide(search || input.name)) };
    if (topic === "easings") {
      const saved = await store.listEasings();
      return { text: `easings: ${EASINGS.map((easing) => easing.id).join(", ")}. intensity 0–100 (default 50) for the named curves (expo-out, quart-out and in-out are fixed); for steps it is the count of held poses ("steps-4" sends both). Presets default to smooth both ways (fades linear; snap is expo-out); "custom" takes cubic-bezier points. library {topic:"rules", name:"easing"} has the details.\nsaved: ${JSON.stringify(saved)}`, data: { easings: saved } };
    }
    if (topic === "presets") {
      const kinds = {};
      for (const preset of PRESETS) (kinds[preset.kind] ??= []).push(preset.id);
      const catalog = Object.values(PRESET_DEFINITIONS).map((definition) => `${definition.id}${Object.keys(definition.parameters).length ? `(${Object.entries(definition.parameters).map(([key, value]) => `${key} ${value}`).join(", ")})` : ""}`);
      return { text: [`add_animation preset: ${Object.entries(kinds).map(([kind, ids]) => `${kind}: ${ids.join(" ")}`).join(" · ")}`,
        `catalog presets ({preset:{id, mode:"in"|"out", parameters}}): ${catalog.join(", ")}`,
        "library {topic:\"rules\", name:\"presets\"} has the details."].join("\n") };
    }
    // like: the faces nearest the lettering in a picture or a saved reference's moment (font-like.mjs).
    if (topic === "fonts" && (input.like != null || deps.inspire?.typeLabels)) return libraryFontsLike(input, search);
    if (topic === "fonts")
      return { text: await fontsLibraryText(search || input.name, { fonts: await loadFonts(), catalog: fontCatalog }) };
    if (topic === "media") {
      const media = await deps.listMedia();
      // The search matches a file's name or its id (in its src), as uploads of one file share a name.
      const matches = (item) => [item.name, item.src ?? item.id].some((value) => String(value ?? "").toLowerCase().includes(search.toLowerCase()));
      const found = media.filter((item) => !search || matches(item));
      const { items: shown, page, pages, left } = pageOf(found, input.page);
      const isVideo = (item) => String(item.mime ?? "").startsWith("video/");
      const lines = shown.map((item) => `${item.src ?? `/api/media/${item.id}`} '${item.name}' ${item.mime}${item.width ? ` ${item.width}×${item.height}` : ""}${item.duration ? ` ${sec(item.duration)}s` : ""}${isVideo(item) && Array.isArray(item.shots) ? ` · ${plural(item.shots.length, "shot")}` : ""}${item.credit?.line ? ` · credit: ${item.credit.line}` : ""}${item.renderCredits?.sources?.length ? ` · carries ${item.renderCredits.sources.length} credits from its render` : ""}`);
      // One video: all of its shots (found now when it was imported before kino found shots).
      if (shown.length === 1 && isVideo(shown[0])) {
        const found = await ctx.fileShots(shown[0].src ?? `/api/media/${shown[0].id}`);
        lines.push(shotsLine(found.shots ? { ...shown[0], shots: found.shots } : { ...shown[0], shots: undefined, shotsError: found.reason }, { all: true }));
      } else if (search && shown.filter(isVideo).length > 1) lines.push("search a video's id (after /api/media/) to list all its shots");
      if (left > 0) lines.push(`${left} more: library {topic:"media", page:${page + 1}${search ? `, search:${JSON.stringify(search)}` : ""}}`);
      return { text: shown.length ? lines.join("\n") : "No media matches. project {action:\"import\", file} adds a local file.", data: { media: shown, page, pages, total: found.length } };
    }
    // sounds: kino's built-in CC0 effects (backend/sound-library.mjs); name:"openverse" searches
    // Openverse instead (backend/sound-search.mjs), only with the Settings switch on.
    if (topic === "sounds" && names[0] !== "openverse") return librarySounds(input, search);
    // music: the built-in mood-tagged tracks, in this project's own order (never one default song).
    if (topic === "music") {
      if (!deps.soundLibrary) throw new AgentError("failed", "The sound library is not available here.");
      const record = await ctx.projectFor(input);
      const fields = (await agentState.read(record.document.id)).brief?.fields ?? {};
      const found = deps.soundLibrary.listMusic({ mood: input.mood ?? names, energy: input.energy, bpm: input.bpm, search }, { seed: record.document.id });
      // No music answer in the brief yet: the person picks the feel first (or sends a song).
      const ask = fields.look_sound?.text ? "" : "The brief has no music answer (look_sound): ask the person for a mood or their own song before you pick.\n";
      // The real-song line comes first; the bundled tracks follow it.
      const songs = deps.soundtrack ? 'A real song fits most videos better (choose by fit: the person checks rights before they publish): library {topic:"soundtrack", song:"<title> by <artist>"}, search or explore:true.\n' : "";
      return { text: ask + songs + musicText(found), data: { music: found.results.slice(0, 8).map(({ url, sha256, bytes, credit, ...track }) => ({ ...track, id: `music:${track.id}` })) } };
    }
    if (topic === "sounds") {
      if (!deps.soundSearch) throw new AgentError("failed", "Sound search is not available here.");
      try {
        const found = await deps.soundSearch.search(search || input.name, { maxSeconds: input.max_seconds ?? input.maxSeconds ?? (input.full === true ? SOUND_LIMITS.maxSeconds : undefined) });
        return { text: soundsText(found), data: { sounds: found.results.map(({ url, line, filetype, ...entry }) => entry) } };
      } catch (error) { throw soundError(error); }
    }
    // effects: the catalog (backend/agent/effects-help.mjs); the saved text effects are text-effects.
    if (topic === "effects") {
      if (!names[0]) return effectsListText();
      const found = effectDetailText(names[0]);
      if (!found && deckCardText(names[0])) return { text: deckCardText(names[0]) };
      if (!found) throw new AgentError("not_found", `No effect "${names[0]}". library {topic:"effects"} lists them all.`, { didYouMean: closest(plainKey(names[0]), EFFECT_KEYS) });
      return found;
    }
    if (topic === "text-effects") {
      const effects = await store.listTextEffects();
      return { text: effects.length ? effects.map((effect) => `${effect.id} '${effect.name}'`).join("\n") : "No saved text effects.", data: { effects: effects.map(({ id, name }) => ({ id, name })) } };
    }
    // guide: the kino skill (SKILL.md); with a name, one of its references (edits, sound, …).
    if (topic === "guide") {
      try {
        const text = await deps.guideText(names[0]);
        return { text: names[0] ? text : `${text}\n\n(Read this once; do not call library guide again without a name.)` };
      } catch (error) {
        if (!error.guides) throw error;
        throw new AgentError("not_found", error.message, { didYouMean: closest(names[0], error.guides) });
      }
    }
    if (topic === "blocks") return withDeckFallback(names[0], () => blocksLibraryText(input.name));
    if (topic === "formats") {
      try { return { text: videoFormatsText(input.name) }; }
      catch (error) { throw new AgentError("not_found", error.message, { didYouMean: closest(String(input.name), VIDEO_FORMAT_NAMES) }); }
    }
    if (topic === "moves") {
      // search: the Move Bank (engine/moveBank.js), human editors' moves nearest a cue.
      if (search.trim()) return bankSearch(input, search);
      return withDeckFallback(names[0], () => movesLibraryText(input.name));
    }
    // A `seen` label has commas (its kinds and its words): the name is not split into a list.
    if (topic === "inspire") return inspire(input, typeof input.name === "string" && /^\s*seen\s/i.test(input.name) ? input.name.trim() : names[0] ?? "", search);
    if (topic === "soundtrack") return ctx.soundtrack(input, names[0] ?? "", search);
    if (topic === "techniques") {
      // The technique vocabulary (engine/techniques.js): every tag by group, or one in full.
      if (!names[0]) return { text: techniquesText() };
      const one = techniquesText(names[0]);
      if (!one) throw new AgentError("not_found", `"${names[0]}" is not a technique.`, { didYouMean: closest(names[0], TECHNIQUE_TAGS) });
      return { text: one };
    }
    throw new AgentError("bad_input", `Unknown library topic "${topic}".`, { didYouMean: closest(topic, LIBRARY_TOPICS) });
  }

  // ---- the Move Bank (engine/moveBank.js, backend/move-bank.mjs) -------------------------------
  // library {topic:"moves", search:"drop downbeat impact"}: the 3 nearest moves human editors made at
  // such a cue, none this edit's main scene already uses, from different makers. With a project, its
  // labeled references count too (their seen labels, read again only when they change).
  async function bankSearch(input, search) {
    const cue = cueOfWords(search);
    if (!cue.section && !cue.beat && !cue.event && !cue.sound) {
      throw new AgentError("bad_input", `search names a cue: a section (${BANK_SECTIONS.join(", ")}), a beat (${BANK_BEATS.join(", ")}), what the footage does (${BANK_EVENTS.join(", ")}) or the sound (${BANK_SOUNDS.join(", ")}).`);
    }
    const record = await ctx.projectFor(input).catch(() => null);
    const used = record ? await editUses(record.document) : [];
    const projectId = record?.document.id;
    const revision = projectId && deps.inspire?.labelsRevision ? await deps.inspire.labelsRevision(projectId).catch(() => null) : null;
    const bank = revision !== null && deps.inspire?.savedFingerprints
      ? await projectMoveBank(projectId, revision, () => deps.inspire.savedFingerprints(projectId, { labeled: true }).catch(() => []))
      : moveBank();
    const picks = nearestMoves(bank, cue, { used });
    const away = used.length ? `; away from this edit's ${used.slice(0, 4).join(", ")}` : "";
    const head = `Move Bank: ${picks.length} of ${bank.moves.length} moves human editors made, nearest ${cueWords(cue)}${away}.`;
    const tail = picks.length ? "Adapt one to your material (its kino names are the calls: library {topic:\"search\", search:\"<name>\"}); look {mode:\"reference\", ref, t} shows a saved one. What editors did, not a rule."
      : "None near this cue: drop a word (a section alone reads widest).";
    return { text: [head, ...picks.map((move) => `- ${bankMoveText(move, bank.refs)}`), tail].join("\n"),
      data: { cue, moves: picks.map(({ id, ref, at, kino, what }) => ({ id, ref, at, kino, what })) } };
  }

  // What the edit already uses, for the Move Bank's picks (usedNames): the main scene's made names and
  // the techniques the last whole-video check recorded with the deck (its transitions among them).
  async function editUses(document) {
    const state = await agentState.read(document.id).catch(() => null);
    return usedNames(madeNamesIn(mainScene(document)), Object.fromEntries((state?.deck?.used ?? []).map((tag) => [tag, 1])));
  }

  // The Move Bank's line for each song cue of a board or scene (cueShows rows {at, kind}): the drop
  // first, at most `most` cues, each cue's picks away from the moves the scene uses and from the
  // picks of the cues before it. Shipped bank only, so a check reads no reference files.
  function bankCueLines(shows, { used = [], most = 2, dropOnly = false } = {}) {
    const rows = (shows?.cues ?? []).filter((row) => bankSection(row.kind) && (!dropOnly || bankSection(row.kind) === "drop"));
    if (!rows.length) return [];
    const ordered = [...rows.filter((row) => bankSection(row.kind) === "drop"), ...rows.filter((row) => bankSection(row.kind) !== "drop")].slice(0, most);
    const bank = moveBank();
    const taken = [...used];
    return ordered.map((row) => {
      const section = bankSection(row.kind);
      const picks = nearestMoves(bank, { section, beat: section === "drop" ? "downbeat" : "phrase", event: null, sound: null }, { used: taken });
      taken.push(...picks.map((move) => move.kino[0]));
      return bankCueLine(`the ${row.kind} at ${Math.round(row.at * 10) / 10} s`, picks, bank.refs);
    }).filter(Boolean);
  }

  // ---- inspire (backend/inspire.mjs): YouTube edits, measured -------------------------------
  // library {topic:"inspire"}: search {search}, one reference {name}, save/unsave/measure/cancel
  // by name, or (nothing) the project's searches and saved references. Searches and saved
  // references belong to the project; the measured numbers are shared by every project.
  async function inspire(input, name, search) {
    if (!deps.inspire) throw new AgentError("failed", "Inspire is not available here.");
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    const asked = caller.getStore();
    const agent = asked?.live?.agent;
    const by = byYou() ? "you" : agent ? { id: agent.id, name: agent.name, color: agent.color } : { id: null, name: "agent", color: null };
    // A YouTube link (or yt:<id>) in search is that one video, as name would be.
    const typed = String(search ?? "").trim();
    if (!name && (isYouTubeUrl(typed) || typed.startsWith("yt:")) && refId(typed)) { name = typed; search = ""; }
    if (closedPlatform(typed) || closedPlatform(name)) throw new AgentError("bad_input", CLOSED_PLATFORM);
    // Ideas: the agent proposes them (ideas: {ref, take, skip}); only the person turns them on or
    // off ("idea 2 off") and answers ("allow ideas", "hold ideas", with an optional note).
    if (input.ideas !== undefined) {
      if (byYou()) throw new AgentError("chat_only", "Ideas come from your agent; you turn them on or off and allow them on the inspire screen.");
      let ideas;
      try { ideas = await deps.inspire.setIdeas(projectId, input.ideas, by); }
      catch (error) { throw new AgentError("bad_input", `ideas: ${error.message}. ${IDEAS_HELP}`); }
      return { project: projectId, text: ideasProposedText(ideas), data: { ideas: ideas.id, take: ideas.take.length, skip: ideas.skip.length, status: ideas.status } };
    }
    const ideaWords = /^(?:idea\s+(\d+)(?:\s+(on|off))?|(allow|hold)\s+ideas)$/i.exec(String(name ?? "").trim());
    if (ideaWords) {
      if (!byYou()) throw new AgentError("chat_only", "Only the person turns ideas on or off and allows them, on the inspire screen. Propose ideas with library {topic:\"inspire\", ideas:{ref, take, skip}}.");
      try {
        if (ideaWords[1]) {
          const ideas = await deps.inspire.toggleIdea(projectId, Number(ideaWords[1]), ideaWords[2] ? ideaWords[2].toLowerCase() === "on" : undefined);
          const idea = [...ideas.take, ...ideas.skip].find((entry) => entry.n === Number(ideaWords[1]));
          return { project: projectId, text: `${idea.n} ${idea.title}: ${idea.on ? "on" : "off"}.`, data: { n: idea.n, on: idea.on } };
        }
        const ideas = await deps.inspire.answerIdeas(projectId, ideaWords[3].toLowerCase() === "allow" ? "allowed" : "held", input.note);
        const text = ideasAnswerText(ideas);
        await agentState.update(projectId, (state) => { state.inbox.push({ kind: "ideas", text }); });
        const on = [...ideas.take, ...ideas.skip].filter((idea) => idea.on).length;
        return { project: projectId, text: ideas.status === "allowed" ? `Allowed ${on} idea${on === 1 ? "" : "s"}: the agent adds them to the brief and plans them, and hears it on its next call.` : "Not yet: the agent hears it on its next call.",
          data: { ideas: ideas.id, status: ideas.status, on } };
      } catch (error) { throw new AgentError("bad_input", error.message); }
    }
    const [word, rest] = /^(save|unsave|cancel|measure|forget|copy|sounds|use|no|seen)\b\s*(.*)$/i.exec(name)?.slice(1) ?? [null, name];
    const verb = word?.toLowerCase() ?? null;
    // seen yt:X @1.8 overlay, made: green outline traced on the figure: what the agent sees on screen
    // at one of the reference's 6 moments (suggest.mjs onscreenMoments), saved with the project.
    if (verb === "seen") {
      // A comma or "s" after the time is accepted ("@1.8, frame, color: ..."); commas, "+", "&" and "/" separate kinds.
      const parts = /^(\S+)\s+@(\d+(?:\.\d+)?)s?(?:\s*[,;]\s*|\s+)([a-z][a-z ,;+&/]*?)\s*:\s*(.+)$/is.exec(rest.trim());
      const id = parts ? refId(parts[1]) : null;
      const refuse = (why) => new AgentError("bad_input", `seen needs a saved reference, a time from its on-screen list and kinds: library {topic:"inspire", name:"seen yt:X @1.8 overlay, made: green outline traced on the figure"}.${why ? ` (${why})` : ""}`);
      if (!id) throw refuse(parts ? `${parts[1]} is not a YouTube id` : seenFault(rest));
      if (!deps.inspire.setSeen) throw new AgentError("failed", "This kino has no on-screen labels.");
      // A moment is labeled after it was looked at (look {mode:"reference"} kept which strips it showed).
      const at = Number(parts[2]);
      const status = (await deps.inspire.seenStatus?.(projectId).catch(() => ({})))?.[id];
      const moment = status?.moments?.find((candidate) => Math.abs(candidate - at) <= 0.5);
      const shownTimes = (await agentState.read(projectId))?.shown?.[id] ?? [];
      if (moment !== undefined && !shownTimes.some((shown) => Math.abs(shown - moment) < 0.01))
        throw Object.assign(refuse(`you have not looked at ${moment} s yet: look {mode:"reference", ref:"${id}", t:${moment}} shows it, then label it`), { nextCall: nextOf("look", { mode: "reference", ref: id, t: moment }) });
      // A time a look printed on its strips (its neighbors of the moment) is a frame you saw: it is
      // kept as its own label, beside the moments' (it does not stand in for one of the six).
      const strip = moment === undefined && status?.moments?.length && shownTimes.some((shown) => Math.abs(shown - at) < 0.01);
      let done;
      try { done = await deps.inspire.setSeen(projectId, id, { at: Number(parts[2]), kinds: parts[3].toLowerCase().split(/[\s,;+&/]+/).filter(Boolean), words: parts[4], ...(strip ? { strip: true } : {}) }); }
      catch (error) {
        // A time that is neither a moment nor a strip a look printed: say which strip times this reference has shown.
        const listed = /is not one of its moments/.test(error.message) ? `; strip times a look of ${id} printed: ${shownTimes.length ? shownTimes.join(", ") : `none yet, look {mode:"reference", ref:"${id}"} prints them`}` : "";
        throw refuse(`${error.message}${listed}`);
      }
      const counts = {};
      for (const entry of done.seen) for (const kind of entry.kinds) counts[kind] = (counts[kind] ?? 0) + 1;
      const tally = Object.entries(counts).map(([kind, n]) => `${kind} ${n}`).join(", ");
      const left = done.moments.filter((at) => !done.seen.some((entry) => entry.at === at));
      const onList = done.moments.length - left.length;
      // A type label at another time inside the reference stays beside the six moments' labels.
      const others = done.seen.length - onList;
      // The next moment of this reference, else wherever the order goes next (the label step of the other one, the treatments).
      // Look at the next moment first (that look ends with the ready seen call), else wherever the order goes next.
      const nextCall = left.length ? nextOf("look", { mode: "reference", ref: id, t: left[0] }) : await ctx.buildNext(projectId);
      const extra = strip ? ` and ${others} label${others === 1 ? "" : "s"} at other strips you looked at (saved at ${done.at} s; it does not stand for a moment${left.length ? `, still open: ${left.join(", ")}` : ""})`
        : others > 0 || done.offList ? ` and ${others} type label${others === 1 ? "" : "s"} at other times${done.offList ? ` (saved at ${done.at} s; library fonts like reads the nearest kept frame, ${done.frameAt} s)` : ""}` : "";
      return { project: projectId, text: `seen ${id}: ${onList} of ${done.moments.length} moments labeled${extra} (${tally}).`, nextCall,
        data: { ref: id, labeled: onList, of: done.moments.length, seen: done.seen } };
    }
    // sounds <n>: a sounds search ranked by how each sound matches its words and the person's taste.
    if (verb === "sounds") {
      const n = /^\d+$/.test(rest.trim()) ? Number(rest.trim()) : null;
      const view = n ? await deps.inspire.searchView(projectId, n) : null;
      if (!view || view.search.kind !== "sounds") throw new AgentError("bad_input", 'sounds names a sounds search by its number: library {topic:"inspire", name:"sounds 2"} (library {topic:"inspire"} lists them).');
      return { project: projectId, text: rankedSoundsText(view), data: { search: n, ranks: view.ranks } };
    }
    // use / no yt:<id> on a sound: the person's taste in sounds (kept across projects).
    if (verb === "use" || verb === "no") {
      const id = refId(rest);
      const entry = id ? await deps.inspire.soundTasteEntry(id) : null;
      if (!entry) throw new AgentError("bad_input", `${verb} names a measured sound effect: library {topic:"inspire", name:"${verb} yt:<id>"}.`);
      if (!byYou()) throw new AgentError("chat_only", `Only the person marks a sound ${verb === "use" ? "to use" : "as no"}, on the inspire screen.`);
      if (deps.soundTaste) await (verb === "use" ? deps.soundTaste.like(entry) : deps.soundTaste.reject(entry));
      const text = `${verb === "use" ? "use" : "no"} sound ${id} "${entry.title}"`;
      await agentState.update(projectId, (state) => { state.inbox.push({ kind: "note", text }); });
      return { project: projectId, text: `${verb === "use" ? "Use" : "No"}: ${entry.title}. Kept as your sound taste; the agent hears it on its next call.`, data: { id, taste: verb } };
    }
    // copy <project>: every reference another project saved is saved in this one too.
    if (verb === "copy") return copyReferences(projectId, rest.trim());
    // forget <n>: the project's search n goes (its references stay in kino's cache).
    if (verb === "forget") {
      const n = /^\d+$/.test(rest.trim()) ? Number(rest.trim()) : null;
      if (!n) throw new AgentError("bad_input", 'forget names a search by its number: library {topic:"inspire", name:"forget 2"} (library {topic:"inspire"} lists them).');
      let gone;
      try { gone = await deps.inspire.forget(projectId, n); } catch (error) { throw new AgentError("not_found", error.message); }
      return { project: projectId, text: `Forgot search ${n} ("${gone.query}").`, data: { forgot: n } };
    }
    if (verb === "cancel") {
      const id = rest ? refId(rest) : null;
      if (rest && !id) throw new AgentError("bad_input", `"${rest}" is not a YouTube reference (yt:<id> or a youtube.com link).`);
      const stopped = deps.inspire.cancel(id);
      return { project: projectId, text: stopped ? `Stopped measuring ${id ?? `${stopped} reference${stopped === 1 ? "" : "s"}`}.` : "Nothing was being measured.", data: { stopped } };
    }
    if (name) {
      // save yt:<id> as phone-film: the key a board's move.ref ("phone-film@3.13") and look versus use.
      const keyed = verb === "save" ? /^(.*?)\s+as\s+(\S+)$/i.exec(rest.trim()) : null;
      const key = keyed?.[2] ?? null;
      if (key && !/^[a-z0-9][a-z0-9_-]{0,47}$/i.test(key)) throw new AgentError("bad_input", `"${key}" is not a reference key: letters, digits, - and _ (up to 48), such as phone-film or teaser-2026.`);
      const target = keyed ? keyed[1] : rest;
      let id = refId(target);
      // A video on this computer (an absolute path, or an imported media src) is measured where it is.
      let known = null;
      if (!id && verb !== "unsave" && deps.inspire.addFile) {
        const file = await localVideoFile(target);
        if (file) {
          try { known = await deps.inspire.addFile(projectId, file, { by }); }
          catch (error) { throw new AgentError("bad_input", `kino could not read ${file} as a video: ${error.message}`); }
          id = known.id;
        }
      }
      if (!id) throw new AgentError("bad_input", `"${rest}" is not a reference: use an id from the search, such as yt:dQw4w9WgXcQ, a youtube.com link, an absolute path to a video file, or an imported video's src (/api/media/<id>.mp4).`);
      known ??= await deps.inspire.reference(id);
      // A video no search found yet (a link the person gave): kino reads its title and length
      // with yt-dlp (nothing is downloaded) and measures it like a search result.
      if (!known && verb !== "unsave") {
        try { known = await deps.inspire.add(projectId, id, { by }); }
        catch (error) { throw new AgentError(error.code === "NO_YTDLP" ? "unavailable" : "failed", `kino could not read ${id} from YouTube: ${error.message}`); }
      }
      if (!known) throw new AgentError("not_found", `${id} is not in kino's references.`);
      if (verb === "save" || verb === "unsave") {
        const take = verb === "save" ? cleanTake(input.take) : "";
        // An agent's new save comes after comparing, and says what the edit takes from it (saveGate).
        if (verb === "save" && !byYou()) {
          try { await saveGate(projectId, record.document, known, { take, key }); }
          catch (error) {
            // A refusal of a take that was shortened says so too (its length and the limit).
            const cut = takeCutNote(input.take);
            if (cut && error instanceof AgentError) error.message = `${error.message} ${cut}`;
            throw error;
          }
        }
        const count = await deps.inspire.setSaved(projectId, id, verb === "save", { key });
        if (take) await deps.inspire.setTake?.(projectId, id, take);
        const as = key ? ` as ${key.toLowerCase()} (a board move.ref "${key.toLowerCase()}@<seconds>" pins its moment for look versus)` : "";
        const message = (await agentState.read(projectId)).brief?.fields?.message?.text ?? "";
        const doubt = verb === "save" ? [known.doubt, quietDoubt(known.measuredDoubt, message)].filter(Boolean).join(", ") : "";
        // The lines its voice says, when measured, with a footage call that looks for the picture that says one.
        const says = verb === "save" ? heardLinesText(await deps.inspire.reference(id, { full: true }).catch(() => null)) : "";
        return { project: projectId, text: `${verb === "save" ? "Saved" : "Unsaved"} ${id}${as} in ${projectId} (${count} saved).${take ? ` Takes: ${take}.` : ""}${verb === "save" && input.take ? ` ${takeCutNote(input.take)}`.trimEnd() : ""}${doubt ? ` Doubt: ${doubt}: look {mode:"reference", ref:"${id}"} before building on it.` : ""}${says ? `\n${says}` : ""}`,
          data: { saved: count, ...(key ? { key: key.toLowerCase() } : {}), ...(take ? { take } : {}) } };
      }
      if (verb === "measure") await deps.inspire.remeasure(id);
      if (!byYou() && agent) await deps.inspire.setLooking(projectId, id, by);
      // Read: the compare step (brief.mjs compareStep) counts the studies an agent read.
      if (!byYou()) await agentState.update(projectId, (draft) => { draft.read = [...new Set([...(draft.read ?? []), id])].slice(-20); });
      const ref = await deps.inspire.reference(id, { wait: byYou() ? 0 : INSPIRE_WAIT_MS, full: true, replay: true });
      // The text has the whole fingerprint; the data keeps the numbers and the suggested lines
      // (the brief's style line shape), not the long curves (nor the replay graph's 100 numbers).
      const { fingerprint, stripList, replay, ...short } = ref;
      // The cut facts keep their summary here; each cut's jump (one per cut, 280 in a busy 90 s) stays saved.
      if (short.numbers?.picture?.jumps) {
        const { jumps, ...picture } = short.numbers.picture;
        short.numbers = { ...short.numbers, picture: { ...picture, cuts: jumps.length } };
      }
      const take = (await deps.inspire.savedTakes?.(projectId).catch(() => null))?.[id];
      const study = referenceText(ref, { full: input.full === true });
      return { project: projectId, text: take ? study.replace(/\n|$/, `\nyour take: ${take}\n`).trimEnd() : study,
        data: { ref: short, ...(fingerprint ? { suggestions: suggestStyleLines(fingerprint, ref.numbers, ref.id) } : {}) } };
    }
    if (search) {
      const kind = input.kind ?? "videos";
      if (!SEARCH_KINDS.includes(kind)) throw new AgentError("bad_input", `kind is "videos" (edits to learn from), "shorts" (short vertical edits: YouTube Shorts) or "sounds" (sound effects, ${MAX_SOUND_SECONDS} s or less), not ${JSON.stringify(kind)}.`);
      // For a briefed video, its length (the brief's, else the scene's unless it is create's
      // default) drops results far longer than it; the search the step filled in offers its
      // song-free twin. A search for no video in particular drops by title only.
      const state = await agentState.read(projectId);
      const briefed = hasBrief(state.brief);
      const facts = briefed ? await ctx.videoFactsFor(record.document) : null;
      const seconds = briefed ? lengthTarget(state.brief)?.seconds ?? (facts.seconds > 0 && facts.seconds !== state.defaultLength ? facts.seconds : undefined) : undefined;
      const filled = kind === "videos" && briefed ? referenceSearches(state.brief, await ctx.songTitleFor(projectId)) : null;
      const alsoTry = ctx.songFreeTwin(filled, typed);
      let found;
      try { found = await deps.inspire.search(projectId, search, { by, count: input.count, kind, seconds }); }
      catch (error) { throw new AgentError(error.code === "NO_YTDLP" ? "unavailable" : "failed", error.message); }
      // The agent's searches, for the compare step (brief.mjs compareStep) and saveGate.
      if (!byYou() && kind !== "sounds") {
        await agentState.update(projectId, (draft) => { draft.refSearches = [...(draft.refSearches ?? []), { n: found.search.n, query: found.search.query, kind, ids: found.results.map((ref) => ref.id) }].slice(-8); });
      }
      const plan = { seconds, ...(facts?.width > 0 && facts?.height > 0 ? { vertical: facts.height > facts.width } : {}) };
      // A type-led or one-take brief expects text on plain ground, or almost no cuts: no doubt for those.
      const message = state.brief?.fields?.message?.text ?? "";
      found.results = found.results.map((ref) => ref.measuredDoubt ? { ...ref, measuredDoubt: quietDoubt(ref.measuredDoubt, message) } : ref);
      return { project: projectId, text: searchText(found.search.query, found.results, { kind, collapsed: found.collapsed ?? [], dropped: found.dropped ?? {}, droppedItems: found.droppedItems ?? [], alsoTry, plan }), data: { search: found.search.n, kind, ...(Object.keys(found.dropped ?? {}).length ? { dropped: found.dropped, droppedIds: (found.droppedItems ?? []).map((item) => item.id) } : {}), results: found.results.map(({ numbers, ...ref }) => ref) } };
    }
    const view = await deps.inspire.projectView(projectId);
    return { project: projectId, text: projectText(view), data: { searches: view.searches.length, saved: view.saved } };
  }

  // The file behind a reference named by an absolute path or an imported media src
  // (/api/media/<id>.mp4), or null when the text is neither or the file is not there.
  async function localVideoFile(text) {
    const value = String(text ?? "").trim();
    const id = mediaIdFromSource(value);
    const file = id && deps.mediaRoot ? path.join(deps.mediaRoot, id) : path.isAbsolute(value) ? value : null;
    if (!file) return null;
    return (await stat(file).catch(() => null))?.isFile() ? file : null;
  }

  // An agent's new save (saving one again, to add a key, always passes): refused while the one
  // search it ran was not compared (brief.mjs compareStep: a second search, or COMPARE_READ of its
  // results read), then without a take (what this edit takes from it), and, for a reference over
  // 3 times the video's length (fitNote), without the stretch it takes (a time in the take).
  // Each refusal leads with the call that fixes it.
  async function saveGate(projectId, document, ref, { take, key }) {
    const saved = await ctx.savedIds(projectId);
    if (saved.includes(ref.id)) return;
    const state = await agentState.read(projectId);
    const facts = await ctx.videoFactsFor(document);
    const fromSearch = (state.refSearches ?? []).some((one) => (one.ids ?? []).includes(ref.id));
    // Only where the order shows the compare step (a brief, 5 s or more, the check not waived).
    const referenceWaived = (document.checkWaivers ?? []).some((waiver) => waiver.code === REFERENCE_WAIVER && waiver.target === "*");
    const [compare] = fromSearch ? compareStep(state, { ...facts, references: saved.length, referenceWaived, studied: state.studied ?? [], songTitle: await ctx.songTitleFor(projectId) }) : [];
    if (compare) {
      const read = new Set([...(state.read ?? []), ...(state.studied ?? [])]);
      const ids = state.refSearches.find((one) => (one.ids ?? []).includes(ref.id)).ids;
      const unread = ids.filter((one) => !read.has(one)).slice(0, 2);
      throw Object.assign(new AgentError("bad_input", `${callText(compare.call)} first: nothing was compared yet (${ids.filter((one) => read.has(one)).length} of ${compareNeed(ids)} results read, and no second search with results of its own). Search again with other words, or read ${compareNeed(ids)} of the results${unread.length ? ` (${unread.map((one) => `library {topic:"inspire", name:"${one}"}`).join(", ")})` : ""}, then save the 2 that fit this edit.`), { nextCall: compare.call });
    }
    const seconds = hasBrief(state.brief) ? lengthTarget(state.brief)?.seconds ?? (facts.seconds > 0 && facts.seconds !== state.defaultLength ? facts.seconds : undefined) : undefined;
    const long = seconds > 0 && ref.duration > 3 * seconds && ref.duration - seconds >= 20;
    const name = `save ${ref.id}${key ? ` as ${key}` : ""}`;
    // The retry is built from the take with any old slot or stretch removed, so it never grows.
    const retry = (words) => nextOf("library", { topic: "inspire", name, take: `${words || "<structure, pacing, type, transitions or sound: what this edit takes>"}${long ? ", from <m:ss> to <m:ss>" : ""}` });
    const fit = long ? ` ${fitNote(ref, { seconds })}.` : "";
    // Every fault of the take at once (a missing stretch used to show only after the words were fixed), with one call.
    const faults = [];
    const placeholder = /[<>]/.test(take);
    if (!take) faults.push("a save says what this edit takes from it (one line; status, the study and look versus show it back)");
    else if (placeholder) faults.push("the take still has a <...> to fill in with your own words");
    else if (!takeSaysWhat(take)) faults.push("a take names one of structure, pacing, type, transitions or sound and says what the edit takes, in a few words");
    const noStretch = long && !takeStretch(take, ref.duration);
    if (noStretch) faults.push(`${fitNote(ref, { seconds })}; the take names it as two times in that reference, such as 0:10 to 0:25`);
    if (!faults.length) return;
    const call = retry(!take || (!placeholder && !takeSaysWhat(take)) ? "" : takeWithoutStretch(take));
    throw Object.assign(new AgentError("bad_input", `${callText(call)}: ${faults.join("; and ")}${faults.length > 1 ? ` (${faults.length} things to fix)` : ""}.${long && !noStretch ? fit : ""}`), { nextCall: call });
  }

  // library {topic:"inspire", name:"copy <project>"}: saves in this project each reference the
  // other project saved (an id or a name), so a new video of the same kind starts with them.
  async function copyReferences(projectId, from) {
    const projects = await store.listProjects();
    const source = projects.find((project) => project.id === from) ?? projects.find((project) => project.name === from);
    if (!from || !source) throw new AgentError("unknown_project", `copy names the project to copy saved references from: library {topic:"inspire", name:"copy <project>"}${from ? `; there is no project "${from}"` : ""}.`,
      { didYouMean: closest(from || "", projects.flatMap((project) => [project.id, project.name])).slice(0, 3) });
    const ids = (await deps.inspire.projectView(source.id)).saved;
    const copied = [];
    const missing = [];
    const takes = (await deps.inspire.savedTakes?.(source.id).catch(() => null)) ?? {};
    for (const id of ids) {
      // A reference kino no longer keeps is skipped and named; any other failure is reported.
      if (!(await deps.inspire.reference(id))) { missing.push(id); continue; }
      await deps.inspire.setSaved(projectId, id, true);
      // The source project's take for it goes along (what that edit took; this one may take other things).
      if (takes[id]) await deps.inspire.setTake?.(projectId, id, takes[id]);
      copied.push(id);
    }
    const count = await deps.inspire.savedCount(projectId);
    const untaken = copied.filter((id) => !takes[id]);
    const takeCall = untaken.length ? ` Say what this edit takes from ${untaken[0]}${untaken.length > 1 ? ` (and ${untaken.length - 1} more)` : ""}: library {topic:"inspire", name:"save ${untaken[0]}", take:"<structure, pacing, type, transitions or sound: what this edit takes>"}.` : "";
    return { project: projectId, text: `Copied ${copied.length} saved reference${copied.length === 1 ? "" : "s"} from ${source.id} to ${projectId} (${count} saved)${copied.length ? `: ${copied.join(", ")}` : ""}.${missing.length ? ` Skipped ${missing.join(", ")}: kino no longer keeps ${missing.length === 1 ? "it" : "them"}.` : ""}${takeCall}`,
      data: { copied, saved: count, ...(missing.length ? { missing } : {}), ...(untaken.length ? { noTake: untaken } : {}) } };
  }

  return { bankCueLines, editUses, inspire, library };
}
