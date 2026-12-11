import { randomUUID } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import {
  mkdir,
  open,
  readFile,
  rename,
  chmod,
  lstat,
  stat,
  unlink,
} from "node:fs/promises";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import {
  LOCAL_OWNER,
  changeComment,
  commentNotFound,
  newComment,
  publicComment,
  publicComments,
  removeComment,
} from "./comments.mjs";
import { copyProjectDocument } from "../engine/projectFiles.js";
import { documentMediaIds } from "./media-use.mjs";
import { createProjectHistory } from "./project-history.mjs";
import {
  ConflictError,
  HISTORY_LIMIT,
  MAX_EASINGS,
  MAX_FOLDER_NAME,
  MAX_PROJECT_NAME,
  MAX_TEXT_EFFECTS,
  REQUEST_LIMIT,
  StoreError,
  assertTextEffectSize,
  cloneJson,
  emptyState,
  migrateProjects,
  newEasingRecord,
  newTextEffectRecord,
  validOperationRequest,
  validateDocument,
  validateEasingName,
  validateFolderId,
  validateId,
  validateLoadedState,
  validateName,
  validateTextEffectName,
} from "./store-validation.mjs";

export { ConflictError, StoreError };

const STORE_FILE = "store.json";
const rootQueues = new Map();

/** How often this process parsed and wrote a store file (backend/perf-budget.test.mjs). */
export const storeCounters = { parses: 0, writes: 0, bytesWritten: 0, documentTexts: 0 };

// The store's own copy of its state is frozen all the way down: a read or a save that changed it
// in place would change what the next call reads, so that throws instead.
function freezeDeep(value) {
  if (value === null || typeof value !== "object" || Object.isFrozen(value)) return value;
  Object.freeze(value);
  for (const child of Object.values(value)) freezeDeep(child);
  return value;
}

// A save's own working copy of the state. The documents (over 99% of the bytes) are not copied:
// they are frozen and shared, and a save replaces a project's document, it never changes one. So
// a save copies and checks the project it touches, not every project (AGENTS.md, Efficiency rules).
function draftState(state) {
  const draft = {};
  for (const [key, value] of Object.entries(state)) {
    draft[key] = key === "projects"
      ? value.map((project) => Object.fromEntries(Object.entries(project).map(([field, held]) => [field, field === "document" ? held : cloneJson(held)])))
      : cloneJson(value);
  }
  return draft;
}

// Each frozen document's JSON text, made once: the text of the whole store is put together from
// these, so a save turns only the changed document into text. An entry goes when its document does.
const documentText = new WeakMap();
function textOfDocument(document) {
  if (!Object.isFrozen(document)) return JSON.stringify(document);
  let text = documentText.get(document);
  if (text === undefined) {
    storeCounters.documentTexts += 1;
    text = JSON.stringify(document);
    documentText.set(document, text);
  }
  return text;
}

/** The store file's text: character for character what JSON.stringify(state) gives. */
export function stateText(state) {
  const fields = (value, special) => `{${Object.entries(value).flatMap(([key, held]) => {
    const text = special(key, held);
    return text === undefined ? [] : [`${JSON.stringify(key)}:${text}`];
  }).join(",")}}`;
  const projectText = (project) => fields(project, (key, held) => (key === "document" && held && typeof held === "object" ? textOfDocument(held) : JSON.stringify(held)));
  return fields(state, (key, held) => (key === "projects" && Array.isArray(held) ? `[${held.map(projectText).join(",")}]` : JSON.stringify(held)));
}

async function readState(storePath) {
  let details;
  try {
    details = await lstat(storePath);
  } catch (error) {
    if (error.code === "ENOENT") return emptyState();
    throw new StoreError(
      `Could not inspect the project store: ${error.message}`,
      "ERR_STORE_IO",
    );
  }
  if (!details.isFile())
    throw new StoreError(
      "The project store path must be a regular file.",
      "ERR_INVALID_STORE_PATH",
    );
  try {
    return validateLoadedState(JSON.parse(await readFile(storePath, "utf8")));
  } catch (error) {
    if (error instanceof StoreError) throw error;
    throw new StoreError(
      "The project store could not be read as valid JSON.",
      "ERR_CORRUPT_STORE",
    );
  }
}

// What says a store file is still the same file: a save renames a new file over the old one.
const stampOf = (info) => `${info.ino}:${info.size}:${info.mtimeNs}`;

/** Writes the state as the store file and answers that file's stamp. */
async function writeState(storePath, state, directory) {
  const temporaryPath = path.join(
    directory,
    `.${STORE_FILE}.${process.pid}.${randomUUID()}.tmp`,
  );
  let file;
  let stamp = null;
  try {
    file = await open(
      temporaryPath,
      fsConstants.O_CREAT | fsConstants.O_EXCL | fsConstants.O_WRONLY,
      0o600,
    );
    const text = `${stateText(state)}\n`;
    storeCounters.writes += 1;
    storeCounters.bytesWritten += text.length;
    await file.writeFile(text, "utf8");
    await file.sync();
    // The new file's identity, read before any other process can replace it (stampOf).
    stamp = stampOf(await file.stat({ bigint: true }));
    await file.close();
    file = null;
    await rename(temporaryPath, storePath);
    try {
      const directoryHandle = await open(directory, "r");
      await directoryHandle.sync();
      await directoryHandle.close();
    } catch {
      // Directory fsync is unavailable on some supported filesystems; rename is still atomic.
    }
  } catch (error) {
    if (file) await file.close().catch(() => {});
    await unlink(temporaryPath).catch(() => {});
    throw new StoreError(
      `Could not save the project store: ${error.message}`,
      "ERR_STORE_IO",
    );
  }
  return stamp;
}

function enqueue(root, operation) {
  const previous = rootQueues.get(root) ?? Promise.resolve();
  const result = previous.then(operation);
  const tail = result.then(() => undefined, () => undefined);
  rootQueues.set(root, tail);
  tail.finally(() => {
    if (rootQueues.get(root) === tail) rootQueues.delete(root);
  });
  return result;
}

function requireProject(state, projectId) {
  const project = state.projects.find((entry) => entry.document.id === projectId);
  if (!project) throw new StoreError("Project does not exist.", "ERR_PROJECT_NOT_FOUND");
  return project;
}

function requireActiveProject(state, projectId, trashedMessage = "A trashed project's comments cannot change. Restore the project first.") {
  const project = requireProject(state, projectId);
  if (project.trashedAt !== null) throw new StoreError(trashedMessage, "ERR_PROJECT_TRASHED");
  return project;
}

function requireFolderExists(state, folderId) {
  if (folderId !== null && !state.folders.some((folder) => folder.id === folderId))
    throw new StoreError("Target folder does not exist.", "ERR_FOLDER_NOT_FOUND");
}

function newProjectRecord(document, folderId, now) {
  return {
    document,
    revision: 1,
    historyId: randomUUID(),
    historyRevisions: [],
    operationReceipts: [],
    folderId,
    updatedAt: now,
    createdAt: now,
    comments: [],
    trashedAt: null,
  };
}

function projectEntry(project) {
  const entry = {
    document: cloneJson(project.document),
    revision: project.revision,
    folderId: project.folderId,
    updatedAt: project.updatedAt,
    createdAt: project.createdAt,
    // Comments leave the store without their author key hashes (see comments.mjs).
    comments: publicComments(cloneJson(project.comments)),
  };
  if (project.trashedAt !== null) entry.trashedAt = project.trashedAt;
  return entry;
}

// Read-only view of a project whose document is already frozen: avoids deep-cloning the whole
// document on hot validation paths (for example WebSocket cursor/selection relay).
function projectEntryReadonly(project) {
  const entry = {
    document: project.document,
    revision: project.revision,
    folderId: project.folderId,
    updatedAt: project.updatedAt,
    createdAt: project.createdAt,
  };
  if (project.trashedAt !== null) entry.trashedAt = project.trashedAt;
  return entry;
}

function projectSummary(project) {
  return {
    id: project.document.id,
    name: project.document.name,
    folderId: project.folderId,
    updatedAt: project.updatedAt,
    sceneCount: Array.isArray(project.document.scenes) ? project.document.scenes.length : 0,
    revision: project.revision,
  };
}

export async function openStore(root) {
  if (typeof root !== "string" || !path.isAbsolute(root)) {
    throw new StoreError(
      "Store root must be an absolute directory path.",
      "ERR_INVALID_STORE_ROOT",
    );
  }
  const directory = path.resolve(root);
  await mkdir(directory, { recursive: true, mode: 0o700 });
  await chmod(directory, 0o700);
  const storePath = path.join(directory, STORE_FILE);
  const history = createProjectHistory(path.join(directory, "project-history"));

  async function archivedDocument(project, revision) {
    if (revision === project.revision) return cloneJson(project.document);
    if (!project.historyId) return null;
    let document;
    try { document = await history.read(project.historyId, revision); }
    catch { throw new StoreError("The saved revision could not be read.", "ERR_STORE_IO"); }
    if (document === null) return null;
    if (document.id !== project.document.id)
      throw new StoreError("The saved revision belongs to a different file.", "ERR_CORRUPT_STORE");
    return validateDocument(document);
  }

  async function operationResult(project, request) {
    const receipt = project.operationReceipts?.find((item) => item.id === request.id && item.scope === request.scope);
    if (!receipt) return null;
    if (receipt.fingerprint !== request.fingerprint)
      throw new StoreError("This request ID was already used for different operations.", "ERR_REQUEST_ID_REUSE");
    const document = await archivedDocument(project, receipt.revision);
    // A missing receipt document must never cause the operation to run twice.
    if (!document) throw new StoreError("The first result for this request could not be read.", "ERR_STORE_IO");
    return { ...cloneJson(receipt.result), document };
  }

  // The parsed and checked store, kept while store.json is the same file (AGENTS.md, Efficiency
  // rules): one agent call reads the store several times, and each read used to parse and check
  // every project again. A save replaces the file (writeState renames a new one over it), so its
  // inode, size and modified time say whether this copy is still the file, also when another
  // process saved. Nothing changes this copy (it is frozen): reads answer with copies, and a save
  // works on its own draft (draftState), which becomes this copy once it is on disk.
  let loaded = null;
  async function storeStamp() {
    try { return stampOf(await stat(storePath, { bigint: true })); }
    catch { return null; }
  }
  async function currentState() {
    const stamp = await storeStamp();
    if (loaded && stamp !== null && loaded.stamp === stamp) return { state: loaded.state, migrated: false };
    storeCounters.parses += 1;
    const state = await readState(storePath);
    // Projects of an older document version are brought to the current one as they are loaded.
    const migrated = migrateProjects(state);
    freezeDeep(state);
    loaded = stamp === null ? null : { stamp, state };
    return { state, migrated };
  }

  async function read(operation) {
    return enqueue(directory, async () => {
      const { state, migrated } = await currentState();
      // Migrated projects are saved back, once. If that save fails (a read-only disk), reading
      // still works and the next save tries again.
      if (migrated) {
        const stamp = await writeState(storePath, state, directory).catch(() => null);
        if (stamp) loaded = { stamp, state };
      }
      return operation(state);
    });
  }

  async function mutate(operation) {
    return enqueue(directory, async () => {
      const { state } = await currentState();
      const next = draftState(state);
      const result = await operation(next);
      const previous = new Map(state.projects.map((project) => [project.document.id, project]));
      const changed = [];
      for (const project of next.projects) {
        const before = previous.get(project.document.id);
        if (!before || before.revision === project.revision) continue;
        project.historyId = before.historyId || randomUUID();
        project.historyRevisions = [...(before.historyRevisions || []), before.revision].slice(-(HISTORY_LIMIT - 1));
        // The old revision is durable before the index can refer to it. A failed
        // store rename may leave an unreferenced file, which the next prune removes.
        try {
          const existing = await history.read(project.historyId, before.revision);
          if (existing === null) await history.write(project.historyId, before.revision, before.document);
          else if (!isDeepStrictEqual(validateDocument(existing), before.document)) throw new Error("Revision archive differs.");
        }
        catch { throw new StoreError("The previous revision could not be saved.", "ERR_STORE_IO"); }
        changed.push(project);
      }
      // The saved draft is the store's copy from here on: the next call does not read, parse and
      // check the file this call wrote.
      freezeDeep(next);
      const stamp = await writeState(storePath, next, directory);
      loaded = stamp === null ? null : { stamp, state: next };
      for (const project of changed) {
        const keep = new Set([...project.historyRevisions, ...(project.operationReceipts || []).map((receipt) => receipt.revision)]);
        keep.delete(project.revision);
        // Cleanup failure cannot turn a committed edit into a reported failure.
        await history.prune(project.historyId, [...keep]).catch(() => {});
      }
      const remaining = new Set(next.projects.map((project) => project.document.id));
      for (const project of state.projects) {
        if (project.historyId && !remaining.has(project.document.id))
          await history.remove(project.historyId).catch(() => {});
      }
      return cloneJson(result);
    });
  }

  function savedCollection({ key, idLabel, max, limitMessage, limitCode, notFoundMessage, notFoundCode, makeRecord, validateItemName, checkRenamed }) {
    return {
      async list() { return read((state) => state[key].map((record) => cloneJson(record))); },
      async save(input) {
        const record = makeRecord(input);
        return mutate((state) => {
          if (state[key].length >= max) throw new StoreError(limitMessage, limitCode);
          state[key].push(record);
          return record;
        });
      },
      async rename(id, name) {
        validateId(id, idLabel);
        const validatedName = validateItemName(name);
        return mutate((state) => {
          const record = state[key].find((entry) => entry.id === id);
          if (!record) throw new StoreError(notFoundMessage, notFoundCode);
          checkRenamed?.({ ...record, name: validatedName });
          record.name = validatedName;
          return record;
        });
      },
      async remove(id) {
        validateId(id, idLabel);
        return mutate((state) => {
          const index = state[key].findIndex((entry) => entry.id === id);
          if (index < 0) throw new StoreError(notFoundMessage, notFoundCode);
          state[key].splice(index, 1);
          return { deleted: id };
        });
      },
    };
  }

  const easings = savedCollection({
    key: "easings",
    idLabel: "Easing ID",
    max: MAX_EASINGS,
    limitMessage: `The workspace can store at most ${MAX_EASINGS} easings.`,
    limitCode: "ERR_EASING_LIMIT",
    notFoundMessage: "Saved easing does not exist.",
    notFoundCode: "ERR_EASING_NOT_FOUND",
    makeRecord: newEasingRecord,
    validateItemName: validateEasingName,
  });

  const textEffects = savedCollection({
    key: "textEffects",
    idLabel: "Text effect ID",
    max: MAX_TEXT_EFFECTS,
    limitMessage: `The workspace can store at most ${MAX_TEXT_EFFECTS} text effects.`,
    limitCode: "ERR_TEXT_EFFECT_LIMIT",
    notFoundMessage: "Saved text effect does not exist.",
    notFoundCode: "ERR_TEXT_EFFECT_NOT_FOUND",
    makeRecord: newTextEffectRecord,
    validateItemName: validateTextEffectName,
    checkRenamed: assertTextEffectSize,
  });

  async function updateComment(projectId, commentId, patch, actor = LOCAL_OWNER) {
    validateId(projectId, "Project ID");
    validateId(commentId, "Comment ID");
    return mutate((state) => {
      const project = requireActiveProject(state, projectId);
      const comment = project.comments.find((entry) => entry.id === commentId);
      if (!comment) throw commentNotFound();
      changeComment(comment, patch, { document: project.document, actor });
      project.updatedAt = new Date().toISOString();
      return publicComment(comment);
    });
  }

  return {
    async listProjects() {
      return read((state) => state.projects.filter((project) => project.trashedAt === null).map(projectSummary));
    },

    async listTrashedProjects() {
      return read((state) => state.projects
        .filter((project) => project.trashedAt !== null)
        .map((project) => ({ ...projectSummary(project), trashedAt: project.trashedAt }))
        .sort((a, b) => b.trashedAt.localeCompare(a.trashedAt)));
    },

    // Trashed files and historical media permissions still retain their sources.
    async projectMediaReferences(fonts) {
      return read((state) => state.projects.map((project) => ({
        id: project.document.id, mediaIds: [...documentMediaIds(project.document, { fonts })],
      })));
    },

    async getProject(id) {
      validateId(id, "Project ID");
      return read((state) => {
        const project = state.projects.find((entry) => entry.document.id === id);
        return project ? projectEntry(project) : null;
      });
    },

    async getProjectReadonly(id) {
      validateId(id, "Project ID");
      return read((state) => {
        const project = state.projects.find((entry) => entry.document.id === id);
        return project ? projectEntryReadonly(project) : null;
      });
    },

    async getProjectRevision(id, revision) {
      validateId(id, "Project ID");
      if (!Number.isSafeInteger(revision) || revision < 1)
        throw new StoreError("Revision must be a positive integer.", "ERR_INVALID_REVISION");
      return read(async (state) => {
        const project = state.projects.find((entry) => entry.document.id === id);
        if (!project || (revision !== project.revision && !project.historyRevisions?.includes(revision))) return null;
        return archivedDocument(project, revision);
      });
    },

    async getOperationResult(id, request) {
      validateId(id, "Project ID");
      if (!validOperationRequest(request)) throw new StoreError("Invalid operation request.", "ERR_INVALID_REQUEST");
      return read(async (state) => operationResult(requireActiveProject(state, id), request));
    },

    listEasings: easings.list,
    saveEasing: easings.save,
    renameEasing: easings.rename,
    deleteEasing: easings.remove,

    listTextEffects: textEffects.list,
    saveTextEffect: textEffects.save,
    renameTextEffect: textEffects.rename,
    deleteTextEffect: textEffects.remove,

    async createProject(document, folderId = null) {
      const validatedDocument = validateDocument(document);
      const validatedFolderId = validateFolderId(folderId);
      return mutate((state) => {
        if (state.projects.some((project) => project.document.id === validatedDocument.id))
          throw new StoreError(`Project "${validatedDocument.id}" already exists.`, "ERR_DUPLICATE_PROJECT");
        requireFolderExists(state, validatedFolderId);
        const project = newProjectRecord(validatedDocument, validatedFolderId, new Date().toISOString());
        state.projects.push(project);
        return projectEntry(project);
      });
    },

    async updateProject(id, document, expectedRevision, { merge, request, resultMetadata = {} } = {}) {
      validateId(id, "Project ID");
      const validatedDocument = validateDocument(document);
      if (validatedDocument.id !== id)
        throw new StoreError("Document ID must match the project ID.", "ERR_INVALID_DOCUMENT");
      if (!Number.isSafeInteger(expectedRevision) || expectedRevision < 1)
        throw new StoreError("Expected revision must be a positive integer.", "ERR_INVALID_REVISION");
      if (request !== undefined && !validOperationRequest(request))
        throw new StoreError("Invalid operation request.", "ERR_INVALID_REQUEST");
      return mutate(async (state) => {
        const project = requireActiveProject(state, id, "A trashed project must be restored before it can be updated.");
        if (request) {
          const firstResult = await operationResult(project, request);
          if (firstResult) return firstResult;
        }
        let merged = null;
        if (project.revision !== expectedRevision) {
          if (!merge || !project.historyRevisions?.includes(expectedRevision))
            throw new ConflictError(projectEntry(project));
          try {
            const base = await archivedDocument(project, expectedRevision);
            if (!base) throw new Error("Missing base revision.");
            const result = merge(base, validatedDocument, cloneJson(project.document));
            const mergedDocument = validateDocument(result.document);
            if (mergedDocument.id !== id || !Array.isArray(result.conflicts)) throw new Error("Invalid merge result.");
            merged = { merged: true, conflicts: result.conflicts,
              previousDocument: cloneJson(project.document), previousRevision: project.revision };
            project.document = mergedDocument;
          } catch {
            throw new ConflictError(projectEntry(project));
          }
        } else project.document = validatedDocument;
        project.revision += 1;
        project.updatedAt = new Date().toISOString();
        const result = { ...resultMetadata, ...projectEntry(project), ...(merged || {}) };
        if (request) {
          const { document: _document, ...metadata } = result;
          project.operationReceipts = [...(project.operationReceipts || []),
            { ...request, revision: project.revision, result: metadata }].slice(-REQUEST_LIMIT);
        }
        return result;
      });
    },

    // name (optional) is the copy's name; without it the copy is "<old> [copy]".
    async duplicateProject(id, name) {
      validateId(id, "Project ID");
      const copyName = name == null ? undefined : validateName(name, "Project name", MAX_PROJECT_NAME);
      return mutate((state) => {
        const source = requireActiveProject(state, id);
        const project = newProjectRecord(copyProjectDocument(source.document, randomUUID(), copyName), source.folderId, new Date().toISOString());
        state.projects.unshift(project);
        return projectEntry(project);
      });
    },

    async renameProject(id, name) {
      validateId(id, "Project ID");
      const validatedName = validateName(name, "Project name", MAX_PROJECT_NAME);
      return mutate((state) => {
        const project = requireActiveProject(state, id);
        project.document = { ...project.document, name: validatedName };
        project.revision += 1;
        project.updatedAt = new Date().toISOString();
        return projectEntry(project);
      });
    },

    async trashProject(id) {
      validateId(id, "Project ID");
      return mutate((state) => {
        const project = requireActiveProject(state, id, "Project is already in the trash.");
        project.trashedAt = new Date().toISOString();
        project.updatedAt = project.trashedAt;
        project.revision += 1;
        return projectEntry(project);
      });
    },

    async restoreProject(id) {
      validateId(id, "Project ID");
      return mutate((state) => {
        const project = requireProject(state, id);
        if (project.trashedAt === null)
          throw new StoreError("Project is not in the trash.", "ERR_PROJECT_NOT_TRASHED");
        project.trashedAt = null;
        if (!state.folders.some((folder) => folder.id === project.folderId)) project.folderId = null;
        project.revision += 1;
        project.updatedAt = new Date().toISOString();
        return projectEntry(project);
      });
    },

    async deleteProjectForever(id) {
      validateId(id, "Project ID");
      return mutate((state) => {
        const index = state.projects.findIndex((project) => project.document.id === id);
        if (index < 0) throw new StoreError("Project does not exist.", "ERR_PROJECT_NOT_FOUND");
        const project = state.projects[index];
        if (project.trashedAt === null) throw new StoreError("Move this project to Trash before deleting it forever.", "ERR_PROJECT_NOT_TRASHED");
        state.projects.splice(index, 1);
        return { id };
      });
    },

    async listFolders() {
      return read((state) => state.folders.map(({ id, name }) => ({ id, name })));
    },

    async createFolder(name) {
      const validatedName = validateName(name, "Folder name", MAX_FOLDER_NAME);
      return mutate((state) => {
        const folder = { id: randomUUID(), name: validatedName, createdAt: new Date().toISOString() };
        state.folders.push(folder);
        return { id: folder.id, name: folder.name };
      });
    },

    async renameFolder(id, name) {
      validateId(id, "Folder ID");
      const validatedName = validateName(name, "Folder name", MAX_FOLDER_NAME);
      return mutate((state) => {
        const folder = state.folders.find((entry) => entry.id === id);
        if (!folder) throw new StoreError("Folder does not exist.", "ERR_FOLDER_NOT_FOUND");
        folder.name = validatedName;
        return { id: folder.id, name: folder.name };
      });
    },

    async deleteFolder(id) {
      validateId(id, "Folder ID");
      return mutate((state) => {
        const index = state.folders.findIndex((entry) => entry.id === id);
        if (index < 0) throw new StoreError("Folder does not exist.", "ERR_FOLDER_NOT_FOUND");
        state.folders.splice(index, 1);
        const now = new Date().toISOString();
        const trashedProjectIds = [];
        for (const project of state.projects) {
          if (project.folderId === id) {
            project.folderId = null;
            if (project.trashedAt === null) {
              project.trashedAt = now;
              project.updatedAt = now;
              project.revision += 1;
              trashedProjectIds.push(project.document.id);
            }
          }
        }
        return { id, trashedProjectIds };
      });
    },

    async moveProject(id, folderId) {
      validateId(id, "Project ID");
      const validatedFolderId = validateFolderId(folderId);
      return mutate((state) => {
        const project = requireActiveProject(state, id, "A trashed project cannot be moved.");
        requireFolderExists(state, validatedFolderId);
        if (project.folderId !== validatedFolderId) {
          project.folderId = validatedFolderId;
          project.updatedAt = new Date().toISOString();
        }
        return projectEntry(project);
      });
    },

    // Comment writes. `actor` is {role, keyHash}: the request's access role and the SHA-256 hash of
    // its comment key (or null). It defaults to the local owner; requests through a share link pass
    // that link's role. comments.mjs holds the rules. Each write returns comments without their
    // author key hashes and moves the project's updatedAt.
    async addComment(projectId, input, actor = LOCAL_OWNER) {
      validateId(projectId, "Project ID");
      return mutate((state) => {
        const project = requireActiveProject(state, projectId);
        const comment = newComment(input, {
          projectId,
          document: project.document,
          comments: project.comments,
          actor,
        });
        project.comments.push(comment);
        project.updatedAt = comment.createdAt;
        return publicComment(comment);
      });
    },

    // `patch` may hold text, mentions, x, y, sceneId, time, and resolved.
    updateComment,

    // Deleting a thread's first comment deletes its replies too. Returns {deleted: [comment IDs]}.
    async deleteComment(projectId, commentId, actor = LOCAL_OWNER) {
      validateId(projectId, "Project ID");
      validateId(commentId, "Comment ID");
      return mutate((state) => {
        const project = requireActiveProject(state, projectId);
        const { remaining, deleted } = removeComment(project.comments, commentId, { actor });
        project.comments = remaining;
        project.updatedAt = new Date().toISOString();
        return { deleted };
      });
    },

    async resolveComment(projectId, commentId, resolved = true, actor = LOCAL_OWNER) {
      return updateComment(projectId, commentId, { resolved }, actor);
    },
  };
}
