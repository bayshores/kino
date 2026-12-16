// HTTP API routes under /api/ (except /api/fonts, which stays in backend/index.mjs).
import { randomUUID } from "node:crypto";
import { createReadStream, existsSync } from "node:fs";
import { readFile, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { pipeline } from "node:stream/promises";
import { exportBasename } from "../engine/exportNames.js";
import { expandComponents } from "../engine/linkedComponents.js";
import { createDocument, parseDocument } from "../engine/model.js";
import { MAX_UPLOAD_BYTES } from "../engine/schema.js";
import { viewerFontEntries } from "../engine/viewerFonts.js";
import { cleanKind, validSession } from "./agent/live.mjs";
import { readAppHeader } from "./agent/resume.mjs";
import { agentToolList } from "./agent/tool-sync.mjs";
import { COMMENT_KEY_HEADER, commentKeyHash } from "./comments.mjs";
import { exportScene } from "./export.mjs";
import { exportFileName, withVideoDefaults } from "./export-batches.mjs";
import { parseExportDocument } from "./export-document.mjs";
import { withoutMachineOnly } from "./font-catalog.mjs";
import { ensureDocumentFonts } from "./font-selection.mjs";
import { loadProjectFonts } from "./fonts.mjs";
import {
  MEDIA_TYPES, MIME_TYPES, UPLOAD_EXTENSION_MIMES, attachmentName, body, forbidden,
  headerJson, httpError, json, requestAbort, requireOnlyFields, sendFile,
} from "./http-utils.mjs";
import { MEDIA_FILE_PATTERN } from "./media-library.mjs";
import { writeMediaRecord } from "./media-records.mjs";
import { REMUX_MIMES } from "./media-remux.mjs";
import { getMp4Encoders } from "./mp4-encoders.mjs";
import { shotFilters } from "./shot-detection.mjs";
import {
  fetchStageThemeRegistry,
  installStageThemeFromFolder,
  installStageThemeFromPack,
  listStageThemes,
  sendStageThemeAsset,
  uninstallStageTheme,
} from "./stage-themes.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

const COMMENT_BODY_LIMIT = 64 * 1024;
const OWNER_SESSIONS_KEPT = 64;

export function createApiRoutes({
  root, dataRoot, host, publicOrigin, getPort, store, shares, fontCatalog, bundledFontRegistry, mediaRoot,
  media, projectWrites, collaboration, dashboard, dashboardRoutes, agentService,
  exportBatches, exportProgress, activeExports, audioPeaks, mediaPosters, ownerSessions,
  machineSettings, videoDefaults, noteRender,
  authorize, requireOwner, requireProject, requireEdit, safeId,
}) {
  async function exportInput(input, access) {
    if (!access.canExport) forbidden("This link does not permit exporting.");
    let document = parseExportDocument(input);
    if (access.projectId) {
      requireProject(access, document.id);
      if (!access.canEdit) document = (await store.getProject(access.projectId)).document;
      await media.assertMediaAccess(document, access);
      if (["embedMedia", "videoFrames", "imageFrames", "frameInputs"].some((key) => input.options && Object.hasOwn(input.options, key)))
        forbidden("Shared exports use media attached to this file.");
    }
    const fonts = await loadProjectFonts({ catalog: fontCatalog, mediaRoot, allowedIds: await media.allowedMedia(access) });
    await ensureDocumentFonts(document, fontCatalog, { allowMissing: true, fonts });
    return { document, fonts };
  }

  function requireBatch(access, batch) {
    requireProject(access, batch.document.id);
    if (!access.canExport || (!access.manageShares && batch.grantId !== access.grantId))
      forbidden("This link cannot access another export queue.");
  }

  async function finalStopsOpen(options, projectId) {
    if (options?.renderQuality === "draft") return null;
    return agentService.finalRefused(projectId);
  }

  async function withActiveExport(res, work) {
    const abort = requestAbort(res);
    activeExports.add(abort.controller);
    try { return await work(abort.signal); }
    finally {
      activeExports.delete(abort.controller);
      abort.dispose();
    }
  }

  async function handleSavedCollection(req, res, parts, method, { listKey, itemKey, createFields, createLimit, label, list, save, rename, remove }) {
    if (parts.length === 2 && method === "GET") return json(res, 200, { [listKey]: await list() });
    if (parts.length === 2 && method === "POST") {
      const input = requireOnlyFields(await body(req, createLimit), createFields, label);
      return json(res, 201, { [itemKey]: await save(input) });
    }
    if (parts.length === 3 && method === "PATCH") {
      const input = requireOnlyFields(await body(req, 16 * 1024), ["name"], `${label} rename`);
      return json(res, 200, { [itemKey]: await rename(parts[2], input.name) });
    }
    if (parts.length === 3 && method === "DELETE") return json(res, 200, await remove(parts[2]));
    return json(res, 404, { error: "This endpoint could not be found." });
  }

  async function handleExportRoutes(req, res, url, parts, method, access) {
    if (url.pathname === "/api/export-batches" && method === "POST") {
      const input = await body(req);
      const prepared = await exportInput(input, access);
      const stopsOpen = await finalStopsOpen(input.options, prepared.document.id);
      if (stopsOpen) return json(res, 409, { error: stopsOpen, code: "stops_open" });
      const batch = await exportBatches.create({ ...prepared, sceneIds: input.sceneIds, options: input.options, requestId: input.requestId, grantId: access.grantId ?? null });
      return json(res, 202, { batch: exportBatches.snapshot(batch) });
    }
    if (parts[1] === "export-batches" && parts[2]) {
      const batch = exportBatches.get(parts[2]);
      requireBatch(access, batch);
      if (parts.length === 3 && method === "GET") return json(res, 200, { batch: exportBatches.snapshot(batch) });
      if (parts.length === 3 && method === "DELETE") {
        await exportBatches.remove(batch.id);
        return json(res, 200, { closed: true });
      }
      if (parts.length === 4 && parts[3] === "actions" && method === "POST")
        return json(res, 200, { batch: await exportBatches.action(batch, await body(req)) });
      if (parts.length === 6 && parts[3] === "jobs" && ["file", "thumbnail"].includes(parts[5]) && ["GET", "HEAD"].includes(method)) {
        const file = exportBatches.file(batch, parts[4], parts[5] === "thumbnail");
        if (parts[5] === "file") res.setHeader("Content-Disposition", attachmentName(file.name));
        return await sendFile(req, res, file.path, file.mime);
      }
      if (parts.length === 4 && parts[3] === "archive" && method === "GET") {
        await withActiveExport(res, async (signal) => {
          const directory = await makeTempFolder("kino-batch-download-");
          try {
            const output = await exportBatches.archive(batch, path.join(directory, "export.zip"), { signal });
            res.writeHead(200, {
              "Content-Type": "application/zip", "Content-Length": output.size,
              "Content-Disposition": attachmentName(exportFileName(batch.document.name, "zip")),
              "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff",
            });
            await pipeline(createReadStream(output.path), res, { signal });
          } finally { await removeTempFolder(directory); }
        });
        return true;
      }
    }
    if (url.pathname === "/api/export-capabilities" && method === "GET") {
      const configuration = Object.fromEntries(["width", "height", "fps"]
        .filter((key) => url.searchParams.has(key))
        .map((key) => [key, key === "fps" ? url.searchParams.get(key) : Number(url.searchParams.get(key))]));
      await withActiveExport(res, async (signal) => {
        json(res, 200, { mp4Encoders: await getMp4Encoders(configuration, { signal, videoEncoder: videoDefaults().videoEncoder }) });
      });
      return true;
    }
    if (parts[1] === "export-progress" && parts.length === 3 && method === "GET") {
      const scope = exportProgress.getScope(parts[2]);
      if (!scope) return json(res, 404, { error: "This export progress record is unavailable." });
      requireBatch(access, { document: { id: scope.projectId }, grantId: scope.grantId });
      return json(res, 200, exportProgress.get(parts[2]));
    }
    if (url.pathname === "/api/export" && method === "POST") {
      const input = await body(req);
      const { document: exportDocument, fonts } = await exportInput(input, access);
      const stopsOpen = await finalStopsOpen(input.options, exportDocument.id);
      if (stopsOpen) return json(res, 409, { error: stopsOpen, code: "stops_open" });
      const exportId = req.headers["x-kino-export-id"];
      const progress = exportId === undefined ? null : exportProgress.create(exportId, {
        projectId: exportDocument.id, grantId: access.grantId ?? null,
      });
      let downloadDirectory;
      let aborted = false;
      try {
        const scene = expandComponents(exportDocument, input.sceneId || exportDocument.scenes[0]?.id, { fonts });
        await withActiveExport(res, async (signal) => {
          downloadDirectory = await makeTempFolder("kino-download-");
          try {
            const output = await exportScene(scene, withVideoDefaults(input.options || {}, videoDefaults()), {
              signal, mediaRoot, fonts, render: machineSettings(),
              outputPath: path.join(downloadDirectory, "result"),
              ...(progress ? { onProgress: (event) => progress.progress(event) } : {}),
            });
            noteRender(output);
            res.writeHead(200, {
              "Content-Type": output.mime,
              "Content-Disposition": attachmentName(`${exportBasename(scene.name)}.${output.extension}`),
              "Content-Length": (await stat(output.path)).size,
              "Cache-Control": "no-store",
              "X-Content-Type-Options": "nosniff",
              ...(output.mp4Encoder ? { "X-Kino-MP4-Encoder": output.mp4Encoder } : {}),
              ...(output.videoEncoder ? { "X-Kino-Video-Encoder": JSON.stringify(output.videoEncoder) } : {}),
              ...(output.graphics ? { "X-Kino-Graphics": headerJson(output.graphics) } : {}),
              ...(output.warnings ? { "X-Kino-Export-Warnings": headerJson(output.warnings) } : {}),
              ...(output.gzipSize ? { "X-Kino-Gzip-Size": String(output.gzipSize) } : {}),
            });
            res.once("finish", () => progress?.complete());
            await pipeline(createReadStream(output.path), res, { signal });
          } catch (error) {
            aborted = signal.aborted;
            throw error;
          }
        });
      } catch (error) {
        if (aborted || error?.name === "AbortError") progress?.cancel();
        else progress?.fail();
        throw error;
      } finally {
        await removeTempFolder(downloadDirectory);
      }
      return true;
    }
    return false;
  }

  async function handleProjectRoutes(req, res, parts, method, access) {
    if (parts[1] !== "projects" || !parts[2] || !safeId.test(parts[2])) return false;
    const id = parts[2];
    requireProject(access, id);
    if (["duplicate", "restore", "permanent"].includes(parts[3])) requireOwner(access);
    const record = await store.getProject(id);
    if (!record) return json(res, 404, { error: "This project could not be found." });
    if (parts.length === 3 && method === "GET") return json(res, 200, { ...record, access });
    if (parts.length === 4 && parts[3] === "duplicate" && method === "POST")
      return json(res, 201, await projectWrites.duplicateProject(id, { access }));
    if (parts.length === 4 && parts[3] === "permanent" && method === "DELETE") {
      const input = await body(req);
      return json(res, 200, await projectWrites.deleteProjectForever(id, input?.confirm, { record }));
    }
    if (parts[3] === "shares") {
      requireOwner(access);
      if (parts.length === 4 && method === "GET") return json(res, 200, { shares: await shares.list(id) });
      if (parts.length === 4 && method === "POST") return json(res, 201, await shares.create(id, await body(req)));
      if (parts.length === 5 && method === "DELETE") return json(res, 200, await projectWrites.revokeShare(id, parts[4]));
    }
    if (parts.length === 3 && method === "PUT") {
      requireEdit(access);
      const input = await body(req);
      return json(res, 200, await projectWrites.saveProjectDocument(id, {
        record, document: input.document, revision: input.revision, actor: input.actor, access,
      }));
    }
    if (parts[3] === "operations" && method === "POST") {
      requireEdit(access);
      return json(res, 200, await projectWrites.applyProjectOperations(id, { record, input: await body(req), access }));
    }
    if (parts.length === 3 && method === "DELETE") {
      requireOwner(access);
      return json(res, 200, await projectWrites.archiveProject(id));
    }
    if (parts.length === 4 && parts[3] === "restore" && method === "POST") {
      requireOwner(access);
      return json(res, 200, await projectWrites.restoreProject(id));
    }
    if (parts.length === 3 && method === "PATCH") {
      requireOwner(access);
      const input = await body(req);
      if (!input || typeof input !== "object" || Array.isArray(input) || Object.keys(input).length !== 1 ||
          !["name", "folderId"].some((key) => Object.hasOwn(input, key)))
        throw new Error("Supply either name to rename a file, or folderId to move it.");
      if (Object.hasOwn(input, "name")) return json(res, 200, await projectWrites.renameProject(id, input.name));
      return json(res, 200, await projectWrites.moveProject(id, input.folderId));
    }
    if (parts[3] === "comments" && method === "GET") return json(res, 200, { comments: record.comments });
    if (parts[3] === "comments" && ["POST", "PATCH", "DELETE"].includes(method)) {
      if (!access.canComment)
        forbidden(method === "POST"
          ? "This link permits viewing. A comment or edit link is needed to post comments."
          : "This link permits viewing. A comment or edit link is needed to change comments.");
      const actor = { role: access.role, keyHash: commentKeyHash(req.headers[COMMENT_KEY_HEADER]) };
      let status = 200, result;
      if (parts.length === 4 && method === "POST") {
        result = await store.addComment(id, await body(req, COMMENT_BODY_LIMIT), actor);
        status = 201;
        await collaboration.commentToAgent(id, result).catch(() => {});
      } else if (parts.length === 5 && method === "PATCH")
        result = await store.updateComment(id, parts[4], await body(req, COMMENT_BODY_LIMIT), actor);
      else if (parts.length === 5 && method === "DELETE")
        result = await store.deleteComment(id, parts[4], actor);
      else return json(res, 404, { error: "This endpoint could not be found." });
      await collaboration.broadcastComments(id);
      return json(res, status, result);
    }
    return false;
  }

  async function handleMediaUpload(req, res, url, access) {
    requireEdit(access);
    if (req.headers["x-kino-agent"] && dashboard.hold().on) throw httpError(423, "Agent writes are on hold in the dashboard.");
    const projectId = access.projectId || url.searchParams.get("project");
    if (projectId) {
      const project = await store.getProject(projectId);
      if (!project) throw httpError(404, "Upload project was not found.");
      if (project.trashedAt) throw httpError(410, "Restore this file from Trash before uploading media.");
    }
    let mime = req.headers["content-type"]?.split(";")[0]?.trim().toLowerCase() ?? "";
    if (!mime || mime === "application/octet-stream") {
      let rawName = String(req.headers["x-file-name"] || "");
      try { rawName = decodeURIComponent(rawName); } catch { /* keep literal */ }
      const ext = path.extname(rawName).toLowerCase();
      if (UPLOAD_EXTENSION_MIMES[ext]) mime = UPLOAD_EXTENSION_MIMES[ext];
    }
    const remux = REMUX_MIMES.has(mime);
    const extension = remux ? "mp4" : MEDIA_TYPES[mime];
    if (!extension)
      throw new Error("This media type is not supported. Use an image, video, audio file, font, .cube LUT, .glb model or .riv file.");
    let bytes = await body(req, MAX_UPLOAD_BYTES);
    if (mime.startsWith("video/")) {
      const filters = await shotFilters();
      if (!filters.ok) throw httpError(422, filters.message);
    }
    const validated = media.validateUploadBytes(bytes, mime, {
      fontFiles: bundledFontRegistry.entries().map((face) => path.join(root, "assets/fonts", path.basename(decodeURIComponent(face.src)))),
    });
    bytes = validated.bytes;
    const { svgAsset, lut, model } = validated;
    let id = `${randomUUID()}.${extension}`;
    let converted = null;
    let fileSize;
    if (remux) {
      ({ id, mime, converted } = await media.remuxUpload(bytes, id.slice(0, -".mp4".length)));
      bytes = null;
      fileSize = (await stat(path.join(mediaRoot, id))).size;
    } else {
      await writeFile(path.join(mediaRoot, id), bytes, { mode: 0o600, flag: "wx" });
      fileSize = bytes.length;
    }
    const measurements = svgAsset
      ? { ...svgAsset.measurements, measurementVersion: 1, measurementSucceeded: true }
      : await media.measureMedia(path.join(mediaRoot, id), mime, { afterImport: true });
    const shots = mime.startsWith("video/") && measurements.measurementSucceeded === true
      ? await media.uploadShots(path.join(mediaRoot, id), measurements.duration) : {};
    let name = String(req.headers["x-file-name"] || id);
    try { name = decodeURIComponent(name); } catch { /* Keep a malformed filename as literal text. */ }
    const metadata = {
      id, src: `/api/media/${id}`, name: name.slice(0, 200), mime, size: fileSize,
      ...(converted ? { converted } : {}), ...measurements, ...shots,
      ...(lut ? { lut: { type: lut.type, size: lut.size, ...(lut.title ? { title: lut.title.slice(0, 200) } : {}) } } : {}),
      ...(model ? { model } : {}),
      ...(projectId ? { projectId } : {}),
    };
    try {
      await projectWrites.runLocked(async () => {
        requireEdit(await authorize(req, url));
        const project = projectId ? await store.getProject(projectId) : null;
        if (projectId && (!project || project.trashedAt)) throw httpError(410, "The upload's project was moved to Trash or deleted meanwhile.");
        await writeMediaRecord(mediaRoot, id, metadata);
      });
    } catch (error) {
      await rm(path.join(mediaRoot, id), { force: true });
      throw error;
    }
    return json(res, 201, metadata);
  }

  async function handleMediaRoutes(req, res, url, parts, method, access) {
    if (parts[1] !== "media") return false;
    if (parts.length === 2 && method === "POST") return handleMediaUpload(req, res, url, access);
    if (parts.length === 2 && method === "GET") {
      const records = await media.readMediaRecords();
      const allowed = await media.allowedMedia(access);
      const listed = [];
      for (const entry of allowed ? records.filter((item) => allowed.has(item.id)) : records)
        listed.push(await media.withMeasurements(entry));
      return json(res, 200, { media: listed });
    }
    if (parts.length === 5 && parts[3] === "poster" && MEDIA_FILE_PATTERN.test(parts[2]) && ["GET", "HEAD"].includes(method)) {
      const match = /^(0|[1-9]\d{0,7})\.png$/.exec(parts[4]);
      const milliseconds = match ? Number(match[1]) : -1;
      if (milliseconds < 0 || milliseconds > 86_400_000) return json(res, 400, { error: "Invalid media preview time." });
      await media.assertMediaIdAccess(access, parts[2]);
      const filename = path.join(mediaRoot, parts[2]);
      if (!existsSync(filename) || !existsSync(`${filename}.json`)) return json(res, 404, { error: "This media file is missing." });
      const abort = requestAbort(res);
      let frame;
      try {
        const metadata = await media.withMeasurements(JSON.parse(await readFile(`${filename}.json`, "utf8")));
        frame = await mediaPosters.get(filename, metadata, milliseconds, { signal: abort.signal });
      } catch {
        if (abort.signal.aborted) return true;
        return json(res, 422, { error: "This media preview could not be prepared." });
      } finally { abort.dispose(); }
      await media.assertMediaIdAccess(await authorize(req, url), parts[2]);
      res.writeHead(200, { "Content-Type": "image/png", "Content-Length": frame.length, "Cache-Control": "no-store" });
      res.end(method === "HEAD" ? undefined : frame);
      return true;
    }
    if (parts.length === 4 && parts[3] === "peaks" && MEDIA_FILE_PATTERN.test(parts[2]) && method === "GET") {
      await media.assertMediaIdAccess(access, parts[2]);
      const filename = path.join(mediaRoot, parts[2]);
      if (!existsSync(filename) || !existsSync(`${filename}.json`)) return json(res, 404, { error: "This media file is missing." });
      const metadata = JSON.parse(await readFile(`${filename}.json`, "utf8"));
      return json(res, 200, await audioPeaks.get(filename, metadata));
    }
    if (parts.length === 4 && ["metadata", "download"].includes(parts[3]) && MEDIA_FILE_PATTERN.test(parts[2]) && ["GET", "HEAD"].includes(method)) {
      await media.assertMediaIdAccess(access, parts[2]);
      const filename = path.join(mediaRoot, parts[2]);
      if (!existsSync(filename) || !existsSync(`${filename}.json`)) return json(res, 404, { error: "This original media file is missing." });
      const entry = await media.withMeasurements(JSON.parse(await readFile(`${filename}.json`, "utf8")));
      if (parts[3] === "metadata") return json(res, 200, entry);
      res.setHeader("Content-Disposition", attachmentName(entry.name || entry.id));
      await sendFile(req, res, filename, entry.mime || "application/octet-stream", false);
      return true;
    }
    if ((parts.length === 4 || parts.length === 5) && parts[3] === "frames" && MEDIA_FILE_PATTERN.test(parts[2]) && ["GET", "HEAD"].includes(method)) {
      await media.sendGifFrames(req, res, parts, access);
      return true;
    }
    if (parts.length === 3 && MEDIA_FILE_PATTERN.test(parts[2]) && ["GET", "HEAD"].includes(method)) {
      await media.assertMediaIdAccess(access, parts[2]);
      const filename = path.join(mediaRoot, parts[2]);
      if (!existsSync(filename)) return json(res, 404, { error: "This media file is missing." });
      await sendFile(req, res, filename, MIME_TYPES[path.extname(filename)] || "application/octet-stream", access.manageShares);
      return true;
    }
    return false;
  }

  async function loadSharedProject(access) {
    if (!access.projectId) forbidden("Open a file capability link to use this endpoint.");
    const record = await store.getProject(access.projectId);
    if (!record || record.trashedAt) forbidden("This shared file is unavailable.");
    return record;
  }

  async function handle(req, res, url, parts, access) {
    const method = req.method;
    const exported = await handleExportRoutes(req, res, url, parts, method, access);
    if (exported !== false) return true;
    if (url.pathname === "/api/session" && method === "POST") {
      requireOwner(access);
      const id = randomUUID();
      ownerSessions.delete(id);
      ownerSessions.add(id);
      while (ownerSessions.size > OWNER_SESSIONS_KEPT) ownerSessions.delete(ownerSessions.values().next().value);
      res.setHeader("Set-Cookie", `kino_owner=${id}; HttpOnly; SameSite=Strict; Path=/${publicOrigin?.startsWith("https:") ? "; Secure" : ""}`);
      return json(res, 200, { access });
    }
    if (url.pathname === "/api/mcp-config") {
      requireOwner(access);
      return json(res, 200, {
        mcpServers: {
          kino: {
            command: process.env.KINO_MCP_COMMAND || process.execPath,
            args: process.env.KINO_MCP_ARGS ? JSON.parse(process.env.KINO_MCP_ARGS) : [path.join(root, "backend/mcp.mjs")],
            env: process.env.KINO_MCP_ENV ? JSON.parse(process.env.KINO_MCP_ENV) : { MOTION_API_URL: `http://${host}:${getPort()}` },
          },
        },
      });
    }
    if (url.pathname === "/api/shared-project" && method === "GET") {
      const record = await loadSharedProject(access);
      return json(res, 200, { ...record, access });
    }
    if (url.pathname === "/api/shared-fonts" && method === "GET") {
      const { document } = await loadSharedProject(access);
      const fonts = await loadProjectFonts({ catalog: fontCatalog, mediaRoot, allowedIds: await media.allowedMedia(access) });
      const errors = await ensureDocumentFonts(document, fontCatalog, { allowMissing: true, fonts });
      requireProject(await authorize(req, url), document.id);
      return json(res, 200, withoutMachineOnly(viewerFontEntries(document, fonts), errors));
    }
    if (parts[1] === "easings") {
      requireOwner(access);
      return handleSavedCollection(req, res, parts, method, {
        listKey: "easings", itemKey: "easing", createFields: ["name", "easing", "intensity"], createLimit: 16 * 1024, label: "Saved easing",
        list: () => store.listEasings(), save: (input) => store.saveEasing(input),
        rename: (id, name) => store.renameEasing(id, name), remove: (id) => store.deleteEasing(id),
      });
    }
    if (parts[1] === "dashboard") {
      requireOwner(access);
      return await dashboardRoutes.handle(req, res, url, parts);
    }
    if (parts[1] === "stage-themes") {
      requireOwner(access);
      const stageDataDir = dataRoot ?? path.dirname(mediaRoot);
      if (parts.length === 2 && method === "GET") {
        return json(res, 200, { themes: await listStageThemes(stageDataDir) });
      }
      if (parts.length === 3 && parts[2] === "registry" && method === "GET") {
        return json(res, 200, await fetchStageThemeRegistry());
      }
      if (parts.length === 3 && parts[2] === "install-folder" && method === "POST") {
        const input = requireOnlyFields(await body(req, 16 * 1024), ["path"], "Stage theme folder install");
        return json(res, 201, { theme: await installStageThemeFromFolder(stageDataDir, input.path) });
      }
      if (parts.length === 3 && parts[2] === "install-pack" && method === "POST") {
        const input = requireOnlyFields(await body(req, 16 * 1024), ["id", "repo", "tag", "path"], "Stage theme pack install");
        return json(res, 201, { theme: await installStageThemeFromPack(stageDataDir, input) });
      }
      if (parts.length === 3 && method === "DELETE") {
        let id;
        try { id = decodeURIComponent(parts[2]); } catch { throw httpError(400, "Invalid stage theme id."); }
        return json(res, 200, await uninstallStageTheme(stageDataDir, id));
      }
      if (parts.length === 4 && ["GET", "HEAD"].includes(method)) {
        let id;
        let file;
        try {
          id = decodeURIComponent(parts[2]);
          file = decodeURIComponent(parts[3]);
        } catch {
          throw httpError(400, "Invalid stage theme URL.");
        }
        return await sendStageThemeAsset(req, res, stageDataDir, id, file);
      }
      return json(res, 404, { error: "This stage theme endpoint could not be found." });
    }
    if (parts[1] === "agent" && parts.length === 3 && parts[2] === "tools" && method === "GET") {
      requireOwner(access);
      return json(res, 200, await agentToolList());
    }
    if (parts[1] === "agent" && parts.length === 3 && method === "POST") {
      requireOwner(access);
      const { by, client, ...input } = (await body(req, 4 * 1024 * 1024)) ?? {};
      res.setHeader("x-kino-tools", (await agentToolList()).hash);
      return json(res, 200, await agentService.call(parts[2], input, {
        by: by === "you" ? "you" : undefined, client: typeof client === "string" ? cleanKind(client) : null,
        session: validSession(req.headers["x-kino-session"]),
        app: readAppHeader(req.headers["x-kino-app"]),
      }));
    }
    if (parts[1] === "text-effects") {
      requireOwner(access);
      return handleSavedCollection(req, res, parts, method, {
        listKey: "textEffects", itemKey: "textEffect", createFields: ["name", "animation", "rest"], createLimit: 512 * 1024, label: "Saved text effect",
        list: () => store.listTextEffects(), save: (input) => store.saveTextEffect(input),
        rename: (id, name) => store.renameTextEffect(id, name), remove: (id) => store.deleteTextEffect(id),
      });
    }
    if (url.pathname === "/api/trash" && method === "GET") {
      requireOwner(access);
      return json(res, 200, { projects: await store.listTrashedProjects() });
    }
    if (url.pathname === "/api/projects" && method === "GET") {
      requireOwner(access);
      return json(res, 200, { projects: await store.listProjects(), folders: await store.listFolders(), access });
    }
    if (url.pathname === "/api/projects" && method === "POST") {
      requireOwner(access);
      const input = await body(req);
      const document = parseDocument(input.document || createDocument());
      return json(res, 201, await projectWrites.createProject(document, { folderId: input.folderId ?? null, access }));
    }
    const projectHandled = await handleProjectRoutes(req, res, parts, method, access);
    if (projectHandled !== false) return true;
    if (parts[1] === "folders") {
      requireOwner(access);
      if (parts.length === 2 && method === "POST") return json(res, 201, await store.createFolder((await body(req)).name));
      if (parts.length === 3 && method === "PATCH") return json(res, 200, await store.renameFolder(parts[2], (await body(req)).name));
      if (parts.length === 3 && method === "DELETE") return json(res, 200, await projectWrites.deleteFolder(parts[2]));
    }
    const mediaHandled = await handleMediaRoutes(req, res, url, parts, method, access);
    if (mediaHandled !== false) return true;
    return false;
  }

  return { handle };
}
