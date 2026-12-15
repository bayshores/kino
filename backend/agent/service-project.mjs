// Project verb (list, create, open, duplicate, archive, share, record, import, manage) and approvals.
import path from "node:path";
import { createDocument, parseDocument } from "../../engine/model.js";
import { fpsLabel, parseFps, projectFps, readFps } from "../../engine/frameRate.js";
import { dimensionsForFormat } from "../../engine/blocks/formats.js";
import { closest } from "./refs.mjs";
import { refName, sec } from "./describe.mjs";
import { plannedFrameCount } from "../export-batches.mjs";
import { isFreesoundId, isOpenverseId } from "../sound-search.mjs";
import { isLibraryId } from "../sound-library.mjs";
import { importableId } from "../soundtrack.mjs";
import { importedText } from "./client.mjs";
import { selectedScenes } from "./reach-exports.mjs";
import { numbersLine, refId } from "../inspire.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, checkOutFolder, compact, plural, PROJECT_ID, soundError } from "./service-help.mjs";

export function createServiceProject(ctx) {
  const { agentState, beatAnalysis, deps, manageExports, manageWorkspace, store } = ctx;

  // Which manage actions the person approves first: a share link, deleting a file forever,
  // deleting a folder (its projects go to Trash), and a final export over their frame limit.
  // Returns { kinds, projectId?, rev? }; projectId is where the approval shows when no project is
  // named, and rev is the revision a final export draws.
  async function manageApprovals({ resource, action, ...options }, record) {
    if (resource === "shares" && action === "create") return { kinds: [{ kind: "share-link", summary: `a ${options.role ?? "view"} link to ${record.document.id}` }] };
    if (resource === "trash" && action === "delete") return { kinds: [{ kind: "delete-project", summary: `deleting ${options.id} forever` }] };
    if (resource === "folders" && action === "delete") {
      const folder = (await store.listFolders()).find((entry) => entry.id === options.id);
      const projects = await store.listProjects();
      const inside = folder ? projects.filter((entry) => entry.folderId === folder.id) : [];
      if (!inside.length) return { kinds: [] };
      const names = inside.slice(0, 5).map((entry) => `${entry.id} ('${entry.name}')`).join(", ");
      // The answer goes to the inbox of the project the agent has open, if it is still there. The
      // approval keeps the projects' ids: if more are in the folder when you allow it, it asks again.
      const open = await ctx.readCurrent();
      return { projectId: projects.some((entry) => entry.id === open) ? open : inside[0].id, kinds: [{ kind: "delete-project", targets: inside.map((entry) => entry.id),
        summary: `archiving ${plural(inside.length, "project")} by deleting folder '${folder.name}': ${names}${inside.length > 5 ? `, and ${inside.length - 5} more` : ""}` }] };
    }
    if (resource !== "exports" || (action ?? "start") !== "start" || options.quality !== "final") return { kinds: [] };
    const settings = options.options;
    if (!settings || typeof settings !== "object" || Array.isArray(settings)) return { kinds: [] };
    const frameLimit = deps.approvals?.limits?.().finalRenderFrames ?? Infinity;
    // The scenes the exporter will draw (the same choice: every scene named in sceneIds, a main
    // component too, or every scene but the components), with options.duration, fps (60 for
    // Lottie when left out) and playback.
    const scenes = selectedScenes(record.document, options.sceneIds).map((id) => record.document.scenes.find((scene) => scene.id === id));
    const frames = scenes.reduce((sum, scene) => sum + plannedFrameCount(scene, settings), 0);
    return { rev: record.revision, kinds: frames > frameLimit ? [{ kind: "final-render", summary: `a final ${settings.format ?? settings.profile ?? "export"} of ${plural(scenes.length, "scene")} at rev ${record.revision} (${frames} frames, over ${frameLimit})` }] : [] };
  }

  async function projectManage(input) {
    const options = input.options ?? {};
    const needsProject = ["comments", "shares", "csv", "exports"].includes(options.resource) || (options.resource === "pieces" && options.action === "save") || options.action === "move" || options.sourceAnimation || (options.resource === "document" && options.action === "export") || (options.resource === "media" && options.action === "credits");
    const record = needsProject ? await ctx.projectFor({ project: input.id ?? input.project }) : null;
    if (options.resource === "exports" && (options.action ?? "start") === "start") {
      checkOutFolder(options.out);
      if (options.quality === "final") await ctx.refuseFinalWhileStopsOpen(record);
    }
    // The same approvals (D3) as render, project share and archive.
    const approvals = await manageApprovals(options, record);
    const waiting = await ctx.approvalFor(approvals.kinds, approvals.projectId ?? record?.document.id ?? String(options.id ?? ""), "project", input, approvals.rev);
    if (waiting) return waiting;
    const reply = options.resource === "exports" ? await manageExports(options, record) : await manageWorkspace(options, record);
    return record ? ctx.done(record.document.id, reply) : reply;
  }

  // record {options:{step, …}}: screen recordings on this Mac (backend/recorder/recorder.mjs).
  async function projectRecord(input) {
    if (!deps.recorder) throw new AgentError("failed", "Screen recording is not set up in this kino service.");
    const options = input.options ?? {};
    let result;
    try { result = await deps.recorder.step(options, { project: input.project ?? await ctx.readCurrent() }); }
    catch (error) { throw new AgentError(error.code === "permission" ? "permission" : /^(step|mark needs|Nothing is|A recording is already|folder|area|codec|keys|No such window|The area)/.test(error.message) ? "bad_input" : "failed", error.message); }
    const { text, ...data } = result;
    return { text: text ?? compact(data), data };
  }

  async function projectCreate(input) {
    const id = input.id == null ? undefined : String(input.id);
    if (id !== undefined && !PROJECT_ID.test(id)) throw new AgentError("bad_input", "id is lowercase letters, digits and dashes, at most 63 characters (such as orbit-launch).");
    // fps: the project's frame rate (frameRate.js); look, check and renders step at it. Before
    // it was kept, {fps:20} was dropped and every grid was 30 (recreate GAPS item 3).
    // frameRate is the word agents also guess for it (a 24 fps create came back at 30 without it).
    const askedRate = input.fps ?? input.frameRate;
    const needDefaults = input.width == null || input.height == null || askedRate == null;
    const defaults = needDefaults ? await ctx.projectCreateDefaults() : {};
    const defaultDims = (defaults.aspect || defaults.resolution)
      ? dimensionsForFormat(defaults.aspect ?? "16:9", defaults.resolution ?? "1080p")
      : { width: 1920, height: 1080 };
    const width = input.width ?? defaultDims.width, height = input.height ?? defaultDims.height, duration = input.duration ?? 5;
    const defaultFps = askedRate == null && defaults.fps != null ? parseFps(defaults.fps) : null;
    const fps = askedRate != null
      ? readFps(askedRate, (message) => new AgentError("bad_input", message))
      : (defaultFps && defaultFps !== 30 ? defaultFps : null);
    const document = createDocument({ ...(id ? { id } : {}), name: String(input.name ?? id ?? "New video").slice(0, 120), ...(fps ? { fps } : {}) });
    document.scenes[0] = { ...document.scenes[0], name: String(input.scene ?? "Scene 1").slice(0, 120), width, height, duration, background: input.background ?? "#ffffff" };
    // folder: the group this video sits in on the Projects screen, so one job holds several
    // videos. A name or an id; a name no folder has makes the folder.
    const folder = input.folder == null ? null : await folderFor(input.folder);
    let created;
    try { created = await deps.createProject(parseDocument(document), { folderId: folder?.id ?? null }); }
    catch (error) {
      if (error?.code === "ERR_DUPLICATE_PROJECT") throw new AgentError("exists", `Project "${id}" already exists. project open {id} opens it.`);
      throw new AgentError("bad_input", error.message);
    }
    await ctx.setCurrent(created.document.id);
    const codes = await ctx.syncCodes(created.document.id, created.document);
    const scene = created.document.scenes[0];
    // Without a duration the 5 s is kino's, not the video's length: the brief's next step does
    // not count the video as short while the scene keeps it (brief.mjs questionLimit).
    const rate = projectFps(created.document);
    return ctx.done(created.document.id, { text: `created ${created.document.id} rev ${created.revision}${folder ? ` in folder '${folder.name}'` : ""} and opened it · ${refName(scene.id, codes)} ${scene.width}×${scene.height} ${sec(scene.duration)}s ${fpsLabel(rate)} fps bg ${scene.background}`, data: { project: created.document.id, rev: created.revision, scene: refName(scene.id, codes), fps: rate } },
      { shared: true, change(draft) { draft.defaultLength = input.duration == null ? duration : null; } });
  }

  // The folder a new video goes in: by id or by name (case ignored), made when none has the name.
  async function folderFor(value) {
    const words = typeof value === "string" ? value.trim() : "";
    if (!words) throw new AgentError("bad_input", 'folder is the name of the group this video belongs to, such as "Launch videos".');
    const known = (await store.listFolders()).find((entry) => entry.id === words || entry.name.toLowerCase() === words.toLowerCase());
    if (known) return known;
    try { return await store.createFolder(words); }
    catch (error) { throw new AgentError("bad_input", error.message); }
  }

  async function projectOpen(input) {
    const record = await ctx.projectFor({ project: input.id ?? input.project });
    await ctx.setCurrent(record.document.id);
    // Its clips a full check would wait on are read in the background meanwhile (prepareOpened).
    ctx.prepareOpened(record.document.id).catch(() => {});
    return ctx.status({ project: record.document.id });
  }

  async function projectDuplicate(input) {
    const record = await ctx.projectFor({ project: input.id ?? input.project });
    // name (optional) is the copy's name; without it (or blank) the copy is "<old> [copy]".
    const copy = await deps.duplicateProject(record.document.id, typeof input.name === "string" && input.name.trim() ? input.name : undefined);
    return { text: `duplicated ${record.document.id} as ${copy.document.id} ('${copy.document.name}'); project open {id:"${copy.document.id}"} switches to it.`, data: { project: copy.document.id } };
  }

  async function projectArchive(input) {
    const record = await ctx.projectFor({ project: input.id ?? input.project }, { open: false });
    const waiting = await ctx.approvalFor([{ kind: "delete-project", summary: `archiving ${record.document.id} ('${record.document.name}')` }], record.document.id, "project", input);
    if (waiting) return waiting;
    await ctx.cancelProjectRenders(record.document.id);
    await deps.archiveProject(record.document.id);
    await ctx.clearCurrentIf(record.document.id);
    return { text: `${record.document.id} moved to Trash; restore it with project {action:"manage", options:{resource:"trash", action:"restore", id:"${record.document.id}"}}, or the person can on the dashboard's projects screen.`, data: { archived: record.document.id } };
  }

  // A file capability link (view, comment or edit) for the person to send. Needs approval (D3).
  async function projectShare(input) {
    const record = await ctx.projectFor({ project: input.id ?? input.project }, { open: false });
    const role = input.role ?? "view";
    if (!["view", "comment", "edit"].includes(role)) throw new AgentError("bad_input", "role is view, comment or edit.");
    if (!deps.createShare) throw new AgentError("failed", "Share links are not available here.");
    const waiting = await ctx.approvalFor([{ kind: "share-link", summary: `a ${role} link to ${record.document.id}` }], record.document.id, "project", input);
    if (waiting) return waiting;
    const link = await deps.createShare(record.document.id, { role, label: String(input.name ?? "made by an agent").slice(0, 100) });
    return ctx.done(record.document.id, { text: `${role} link to ${record.document.id}: ${link.url} (anyone with it can ${role === "view" ? "watch" : role}; revoke it with project {action:"manage", id:"${record.document.id}", options:{resource:"shares", action:"revoke", id:"${link.id}"}}, or the person can on the dashboard's shares screen)`, data: { url: link.url, role, grant: link.id } });
  }

  async function projectImport(input) {
    // The MCP tool and the kino command ask first ({name, size}) and upload only on {ok:true}:
    // an import over your size limit needs approval (D3), and hold pauses imports.
    if (input.size !== undefined) {
      const size = Number(input.size);
      if (!Number.isSafeInteger(size) || size < 0) throw new AgentError("bad_input", "size is the file's size in bytes.");
      const megabytes = deps.approvals?.limits?.().importMegabytes ?? Infinity;
      const projectId = input.project ?? await ctx.readCurrent();
      if (size > megabytes * 1024 * 1024 && projectId) {
        const record = await ctx.projectFor({ project: projectId }, { open: false });
        const waiting = await ctx.approvalFor([{ kind: "large-import", summary: `importing ${String(input.name ?? "a file").slice(0, 80)} (${Math.round(size / 1024 / 1024)} MB, over ${megabytes} MB)` }], record.document.id, "project",
          { action: "import", name: input.name, size, project: record.document.id });
        if (waiting) return waiting;
      }
      // The upload belongs to the open project (as the app's imports do), so look source lists it.
      // Its video's size goes with the answer: a layer the import suggests (a Rive file's) fills it.
      let owner = null, frame = null;
      if (projectId) try {
        const found = await ctx.projectFor({ project: projectId }, { open: false });
        owner = found.trashedAt ? null : found.document.id;
        const scene = found.document.scenes?.[0];
        if (owner && scene) frame = { width: scene.width, height: scene.height };
      } catch { /* no such project: a library file */ }
      return { text: "import ok", data: { ok: true, ...(owner ? { project: owner } : {}), ...(frame ? { frame } : {}) } };
    }
    // A YouTube sound effect from library {topic:"inspire", search, kind:"sounds"}, measured: its
    // short preview comes in with its credit. source or file names it.
    if (input.file === undefined && typeof input.source === "string") input = { ...input, file: input.source };
    const rawFile = typeof input.file === "string" ? input.file.trim() : "";
    // Found footage: F1 or F1.37 (with options {shots} or from/to), or clip:yt-<id> (footage-finder/take.mjs).
    if (rawFile && /^(?:clip:|F\d{1,3}(?:\.\d+)?$)/i.test(rawFile)) return ctx.footageImport(input);
    if (rawFile && /^yt:/i.test(rawFile) && deps.inspire) {
      const id = refId(rawFile);
      let ref = id ? await deps.inspire.reference(id) : null;
      // Not measured yet: it goes to the front of the queue and the import waits for it (a sound
      // effect measures in a few seconds; a long video queue never holds it back).
      if (ref?.kind === "sound" && !ref.sound) ref = await deps.inspire.reference(id, { wait: 60_000 });
      if (ref?.kind === "sound") {
        if (!ref.sound) throw new AgentError("not_ready", `${id} is not measured yet (${numbersLine(ref)}). library {topic:"inspire", name:"${id}"} waits for it.`);
        let media;
        try { media = await deps.inspire.importSound(id); } catch (error) { throw new AgentError("failed", error.message); }
        if (media) return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
      }
    }
    // A soundtrack candidate: an Openverse or Internet Archive song keeps its license and credit; a YouTube
    // song comes in whole. The credit stays with the file as metadata (the final render lists sources).
    if (rawFile && /^(yt|openverse|archive):/i.test(rawFile)) {
      const record = await ctx.projectFor(input);
      let song;
      try { song = importableId(input.file, (await agentState.read(record.document.id)).soundtrack?.candidates ?? []); } catch (error) { throw soundError(error); }
      if (song && deps.soundtrack) {
        let media;
        try { media = await deps.soundtrack.importCandidate(song); } catch (error) { throw soundError(error); }
        // The song is measured once, now (its beat, in .beats): check knows it is music and never
        // transcribes it; detect_beats and fit_music read the same file.
        if (media?.id && deps.mediaRoot) await beatAnalysis.get(path.join(deps.mediaRoot, media.id)).catch(() => null);
        return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
      }
      if (/^yt:/i.test(rawFile)) {
        throw Object.assign(new AgentError("reference_only", `${rawFile} is not one of this video's songs yet. As the song: library {topic:"soundtrack", song:"${rawFile}"}, then import it; as footage: library {topic:"footage", scan:"${rawFile}"}`), { nextCall: nextOf("library", { topic: "soundtrack", song: rawFile }) });
      }
      if (/^archive:/i.test(rawFile)) throw new AgentError("not_found", `${rawFile} is not one of this video's songs: find it first (library {topic:"soundtrack", search}).`);
    }
    // A built-in library sound or track (sfx:<id>, music:<id>): downloaded once, kept with its credit.
    if (isLibraryId(input.file)) {
      if (!deps.soundLibrary) throw new AgentError("failed", "The sound library is not available here.");
      let media;
      try { media = await deps.soundLibrary.importItem(input.file); } catch (error) { throw soundError(error); }
      // A track is measured once, now (its beat), as a soundtrack import is.
      if (media?.id && deps.mediaRoot && rawFile.startsWith("music:")) await beatAnalysis.get(path.join(deps.mediaRoot, media.id)).catch(() => null);
      return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
    }
    // An Openverse sound (openverse:<id> from library sounds name:"openverse"): kino downloads it with its credit.
    if (isOpenverseId(input.file) || isFreesoundId(input.file)) {
      if (!deps.soundSearch) throw new AgentError("failed", "Sound search is not available here.");
      let media;
      try { media = await deps.soundSearch.importSound(input.file); } catch (error) { throw soundError(error); }
      return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line} (${media.credit.file}).`, data: { media } };
    }
    throw new AgentError("bad_input", "Import reads a local file, so the MCP tool or the kino command does it: project {action:\"import\", file}.");
  }

  const PROJECT_HANDLERS = {
    manage: projectManage,
    list: () => ctx.listProjects(),
    record: projectRecord,
    create: projectCreate,
    open: projectOpen,
    duplicate: projectDuplicate,
    archive: projectArchive,
    share: projectShare,
    import: projectImport,
  };

  // ---- project ----------------------------------------------------------------------------
  async function project(input) {
    const action = input.action ?? "list";
    if (Object.hasOwn(PROJECT_HANDLERS, action)) return PROJECT_HANDLERS[action](input);
    // new, make and add are create.
    const create = ["new", "make", "add", "start", "init"].includes(String(action).toLowerCase())
      ? ' project {action:"create", id:"spring-launch", name:"Spring launch", width:1920, height:1080, duration:6} makes a new one.' : "";
    throw new AgentError("bad_input", `Unknown project action "${action}".${create}`, { didYouMean: closest(action, ["list", "create", "open", "duplicate", "archive", "import", "share", "manage"]) });
  }

  return { project };
}
