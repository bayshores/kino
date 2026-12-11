// Deep Project Writes module: owns the serialized write sequence (file mutation lock, store update,
// media-use retention, edit-focus calculation, WebSocket broadcast, presence reconciliation, and
// dashboard publishing) for every project, folder, and share write across HTTP routes and agents.
import path from "node:path";
import { mkdir } from "node:fs/promises";
import { documentChanges } from "../engine/documentChanges.js";
import { mergeDocuments } from "../engine/documentMerge.js";
import { parseDocument } from "../engine/model.js";
import { applyOperations } from "../engine/operations.js";
import { editFocus } from "./agent/dashboard.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { loadProjectFonts } from "./fonts.mjs";
import { createMediaLibrary } from "./media-library.mjs";
import { documentMediaIds } from "./media-use.mjs";
import { createOperationRequest } from "./operation-request.mjs";
import { createFileMutationLock, releaseProjectMedia } from "./project-media-retention.mjs";
import { accessFor, openShareStore } from "./shares.mjs";
import { ConflictError, openStore } from "./store.mjs";

const OWNER_ACCESS = accessFor();

const NOOP_COLLABORATION = {
  broadcast() {},
  documentAuthor: (_projectId, actor) => (actor === "mcp" ? "An agent" : "Someone"),
  projectUnavailable() {},
  revokeGrantSockets() {},
};

/**
 * Constructs a deep Project Writes module over an explicit dependency set so both backend/index.mjs
 * and fast temp-folder tests execute the exact same write sequence.
 */
export function createProjectWrites({
  store,
  shares = null,
  media,
  collaboration = NOOP_COLLABORATION,
  dashboard = { publish() {} },
  agentState = null,
  liveAgents = null,
  pieces = null,
  fontCatalog = null,
  mediaRoot,
  acquireFileMutation = createFileMutationLock(),
  cancelProjectRenders = async () => {},
  operationContext = async () => ({}),
}) {
  async function withLock(locked, work) {
    if (locked) return work();
    const release = await acquireFileMutation();
    try { return await work(); } finally { release(); }
  }

  function createProject(document, { folderId = null, access = OWNER_ACCESS, publishProjects = false, locked = false } = {}) {
    return withLock(locked, async () => {
      const created = await store.createProject(document, folderId);
      await media.rememberMediaUse(document.id, [document], access);
      if (publishProjects) dashboard.publish({ type: "projects" });
      return created;
    });
  }

  function duplicateProject(id, { name, access = OWNER_ACCESS, publishProjects = false, locked = false } = {}) {
    return withLock(locked, async () => {
      const duplicate = await store.duplicateProject(id, name);
      await media.rememberMediaUse(duplicate.document.id, [duplicate.document], access);
      if (publishProjects) dashboard.publish({ type: "projects" });
      return duplicate;
    });
  }

  /** Saves an agent document edit, records media use, computes edit focus, and broadcasts. */
  function saveAgentDocument(projectId, before, document, expectedRevision, { request, actor = "mcp", resultMetadata, locked = false } = {}) {
    return withLock(locked, async () => {
      const updated = await store.updateProject(projectId, document, expectedRevision, { request, resultMetadata });
      if (updated.document) {
        await media.rememberMediaUse(projectId, [before, updated.document], OWNER_ACCESS);
        collaboration.broadcast(
          projectId,
          { type: "document", document: updated.document, revision: updated.revision, actor, author: actor === "you" ? "You" : "An agent" },
          { focus: editFocus(before, updated.document) },
        );
      }
      return updated;
    });
  }

  /** Saves a full-document HTTP PUT with 3-way merge, media access check, media use, and broadcast. */
  function saveProjectDocument(id, { record, document, revision, actor, access = OWNER_ACCESS, locked = false }) {
    return withLock(locked, async () => {
      const parsed = parseDocument(document);
      if (parsed.id !== id) throw new Error("Project ID cannot change.");
      await media.assertMediaAccess(parsed, access);
      const allowed = await media.allowedMedia(access);
      const updated = await store.updateProject(id, parsed, revision, {
        merge(base, ours, theirs) {
          const merged = mergeDocuments(base, ours, theirs);
          merged.document = parseDocument(merged.document);
          if (allowed && [...documentMediaIds(merged.document)].some((mediaId) => !allowed.has(mediaId)))
            throw new Error("Merged media is outside this file.");
          return merged;
        },
      });
      await media.rememberMediaUse(id, [record.document, updated.document], access);
      collaboration.broadcast(id, {
        type: "document",
        document: updated.document,
        revision: updated.revision,
        actor: actor || null,
        conflicts: updated.conflicts || [],
        author: collaboration.documentAuthor(id, actor, access),
      });
      return updated;
    });
  }

  /** Applies an HTTP operations request with idempotency, rebase, media checks, and broadcast. */
  function applyProjectOperations(id, { record, input, access = OWNER_ACCESS, locked = false }) {
    return withLock(locked, async () => {
      if (!Number.isSafeInteger(input.revision) || input.revision < 1)
        throw new Error("Expected revision must be a positive integer.");
      const request = createOperationRequest(input, access.grantId || "owner");
      const firstResult = request && await store.getOperationResult(id, request);
      if (firstResult) return firstResult;
      if (input.revision > record.revision) throw new ConflictError(record);
      const rebased = input.revision !== record.revision;
      let document;
      try {
        document = parseDocument(applyOperations(record.document, input.operations, await operationContext(record.document, input.operations, access)));
        await media.assertMediaAccess(document, access);
      } catch (error) {
        if (rebased) throw new ConflictError(record);
        throw error;
      }
      const updated = await store.updateProject(
        id,
        document,
        record.revision,
        { request, resultMetadata: { ...(rebased ? { rebased: true } : {}), changes: documentChanges(record.document, document) } },
      );
      await media.rememberMediaUse(id, [record.document, updated.document], access);
      collaboration.broadcast(id, {
        type: "document",
        document: updated.document,
        revision: updated.revision,
        actor: input.actor || "mcp",
        author: collaboration.documentAuthor(id, input.actor || "mcp", access),
      });
      return updated;
    });
  }

  function renameProject(id, name, { locked = false } = {}) {
    return withLock(locked, async () => {
      const updated = await store.renameProject(id, name);
      collaboration.broadcast(id, { type: "document", document: updated.document, revision: updated.revision, actor: "workspace" });
      return updated;
    });
  }

  function moveProject(id, folderId, { locked = false } = {}) {
    return withLock(locked, () => store.moveProject(id, folderId));
  }

  function archiveProject(id, { locked = false } = {}) {
    return withLock(locked, async () => {
      await cancelProjectRenders(id).catch(() => {});
      const result = await store.trashProject(id);
      collaboration.projectUnavailable(id, "trashed");
      return result;
    });
  }

  function restoreProject(id, { locked = false } = {}) {
    return withLock(locked, () => store.restoreProject(id));
  }

  function deleteFolder(id, { locked = false } = {}) {
    return withLock(locked, async () => {
      const result = await store.deleteFolder(id);
      for (const projectId of result.trashedProjectIds) {
        await cancelProjectRenders(projectId).catch(() => {});
        collaboration.projectUnavailable(projectId, "trashed");
      }
      return result;
    });
  }

  function revokeShare(projectId, grantId, { locked = false } = {}) {
    return withLock(locked, async () => {
      const result = await shares.revoke(projectId, grantId);
      collaboration.revokeGrantSockets(projectId, grantId);
      return result;
    });
  }

  function deleteProjectForever(id, confirm, { record: existingRecord = null, locked = false } = {}) {
    return withLock(locked, async () => {
      if (confirm !== true) throw new Error("Deleting a file forever requires confirm: true.");
      const record = existingRecord ?? await store.getProject(id);
      if (!record?.trashedAt) throw new Error("Move this project to Trash before deleting it forever.");
      const fonts = fontCatalog ? await loadProjectFonts({ catalog: fontCatalog, mediaRoot }) : undefined;
      const pieceReferences = pieces ? await pieces.mediaReferences() : [];
      const references = [...await store.projectMediaReferences(fonts), ...pieceReferences];
      if (shares) {
        for (const grant of await shares.list(id)) if (!grant.revokedAt) await shares.revoke(id, grant.id);
      }
      await cancelProjectRenders(id).catch(() => {});
      const result = await store.deleteProjectForever(id);
      await agentState?.remove(id);
      liveAgents?.remove(id);
      collaboration.projectUnavailable(id, "deleted");
      const released = await releaseProjectMedia({
        projectId: id,
        removedIds: documentMediaIds(record.document, { fonts }),
        projects: references.filter((project) => project.id !== id),
        mediaRoot,
        recordWrites: media.mediaRecordWrites,
      });
      return { ...result, ...released };
    });
  }

  return {
    createProject,
    duplicateProject,
    saveAgentDocument,
    saveProjectDocument,
    applyProjectOperations,
    renameProject,
    moveProject,
    archiveProject,
    restoreProject,
    deleteFolder,
    revokeShare,
    deleteProjectForever,
  };
}

/**
 * Opens a standalone Project Writes module backed by a real data folder (store, shares, media,
 * agent state) so tests can exercise the real write pipeline without booting the HTTP server.
 */
export async function openProjectWrites({ dataRoot, dashboard, collaboration, fontCatalog = null, ...rest }) {
  const mediaRoot = path.join(dataRoot, "media");
  await mkdir(mediaRoot, { recursive: true, mode: 0o700 });
  const store = await openStore(dataRoot);
  const shares = await openShareStore(dataRoot);
  const agentState = createAgentStateStore(dataRoot);
  const acquireFileMutation = createFileMutationLock();
  const media = createMediaLibrary({ mediaRoot, store, fontCatalog, acquireFileMutation });
  const writes = createProjectWrites({
    store, shares, media, collaboration, dashboard, agentState, fontCatalog, mediaRoot, acquireFileMutation, ...rest,
  });
  return { ...writes, store, shares, media, agentState, mediaRoot, acquireFileMutation };
}
