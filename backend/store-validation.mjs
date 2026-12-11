import { randomUUID } from "node:crypto";
import { validStoredComments } from "./comments.mjs";
import { migrateDocument } from "../engine/documentMigration.js";
import { checkedEasingValue } from "../engine/easing.js";
import { normalizeSavedTextEffect } from "../engine/savedTextEffects.js";
import { isRecord } from "../engine/numbers.js";

export const STORE_VERSION = 1;
export const MAX_PROJECT_NAME = 120;
export const MAX_FOLDER_NAME = 80;
export const MAX_EASING_NAME = 120;
export const MAX_EASINGS = 500;
export const MAX_TEXT_EFFECTS = 1_000;
export const MAX_TEXT_EFFECT_RECORD_BYTES = 256 * 1024;
export const HISTORY_LIMIT = 50;
export const REQUEST_LIMIT = 100;

const ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/;
const HISTORY_ID_PATTERN = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const REQUEST_ID_PATTERN = /^[A-Za-z0-9_.:-]{1,128}$/;

export class StoreError extends Error {
  constructor(message, code = "ERR_STORE") {
    super(message);
    this.name = "StoreError";
    this.code = code;
  }
}

export class ConflictError extends StoreError {
  constructor(currentEntry) {
    super("The project changed since it was loaded.", "ERR_REVISION_CONFLICT");
    this.name = "ConflictError";
    this.current = cloneJson(currentEntry);
    this.currentEntry = this.current;
  }
}

export function cloneJson(value) {
  try {
    return JSON.parse(JSON.stringify(value));
  } catch {
    throw new StoreError(
      "The value must contain only JSON data.",
      "ERR_INVALID_DATA",
    );
  }
}

export function validateId(id, label = "ID") {
  if (typeof id !== "string" || !ID_PATTERN.test(id)) {
    throw new StoreError(
      `${label} must contain 1 to 128 letters, numbers, underscores, or hyphens.`,
      "ERR_INVALID_ID",
    );
  }
  return id;
}

export function validateName(value, label, maxLength) {
  if (typeof value !== "string") {
    throw new StoreError(`${label} must be a string.`, "ERR_INVALID_NAME");
  }
  const name = value.trim();
  if (
    !name ||
    name.length > maxLength ||
    /[\\/\u0000-\u001F\u007F]/.test(name)
  ) {
    throw new StoreError(
      `${label} must be 1 to ${maxLength} characters and cannot contain slashes or control characters.`,
      "ERR_INVALID_NAME",
    );
  }
  return name;
}

export function validateTrimmedName(value, label, maxLength, code) {
  if (typeof value !== "string")
    throw new StoreError(`${label} must be a string.`, code);
  const name = value.trim();
  if (!name || name.length > maxLength)
    throw new StoreError(`${label} must be 1 to ${maxLength} characters.`, code);
  return name;
}

export const validateEasingName = (value) =>
  validateTrimmedName(value, "Saved easing name", MAX_EASING_NAME, "ERR_INVALID_NAME");

export const validateTextEffectName = (value) =>
  validateTrimmedName(value, "Saved text effect name", 120, "ERR_INVALID_TEXT_EFFECT");

export function validOperationRequest(request) {
  return isRecord(request) && typeof request.id === "string" && REQUEST_ID_PATTERN.test(request.id) &&
    (request.scope === "owner" || HISTORY_ID_PATTERN.test(request.scope)) &&
    typeof request.fingerprint === "string" && /^[a-f0-9]{64}$/.test(request.fingerprint);
}

function validateEasingValue(easing, intensity, hasIntensity) {
  try {
    return cloneJson(checkedEasingValue({
      easing,
      ...(hasIntensity ? { intensity } : {}),
    }));
  } catch (error) {
    throw new StoreError(`Invalid easing value: ${error.message}`, "ERR_INVALID_EASING");
  }
}

function validateObjectKeys(input, allowedKeys, label, code) {
  if (!isRecord(input)) throw new StoreError(`${label} must be an object.`, code);
  const unexpected = Object.keys(input).filter((key) => !allowedKeys.includes(key));
  if (unexpected.length) throw new StoreError(`${label} cannot contain ${unexpected.join(", ")}.`, code);
  return input;
}

export function assertTextEffectSize(record) {
  if (Buffer.byteLength(JSON.stringify(record), "utf8") > MAX_TEXT_EFFECT_RECORD_BYTES)
    throw new StoreError(`A saved text effect cannot exceed ${MAX_TEXT_EFFECT_RECORD_BYTES} bytes.`, "ERR_TEXT_EFFECT_TOO_LARGE");
}

export function newEasingRecord(input) {
  validateObjectKeys(input, ["name", "easing", "intensity"], "Saved easing", "ERR_INVALID_EASING");
  if (!Object.hasOwn(input, "name") || !Object.hasOwn(input, "easing"))
    throw new StoreError("Saved easing needs a name and an easing value.", "ERR_INVALID_EASING");
  const name = validateEasingName(input.name);
  const value = validateEasingValue(input.easing, input.intensity, Object.hasOwn(input, "intensity"));
  return { id: randomUUID(), name, ...value };
}

export function newTextEffectRecord(input) {
  validateObjectKeys(input, ["name", "animation", "rest"], "Saved text effect", "ERR_INVALID_TEXT_EFFECT");
  let portable;
  try {
    portable = normalizeSavedTextEffect(input);
  } catch (error) {
    throw new StoreError(error.message, "ERR_INVALID_TEXT_EFFECT");
  }
  const record = { id: randomUUID(), ...portable };
  assertTextEffectSize(record);
  return record;
}

export function validateDocument(document) {
  // A document of an older version is stored as the current version (documentMigration.js).
  const copy = migrateDocument(cloneJson(document));
  if (!copy || typeof copy !== "object" || Array.isArray(copy)) {
    throw new StoreError(
      "Project document must be a JSON object.",
      "ERR_INVALID_DOCUMENT",
    );
  }
  validateId(copy.id, "Project ID");
  copy.name = validateName(copy.name, "Project name", MAX_PROJECT_NAME);
  return copy;
}

export function validateFolderId(folderId) {
  return folderId === null ? null : validateId(folderId, "Folder ID");
}

export function emptyState() {
  return { version: STORE_VERSION, folders: [], projects: [], easings: [], textEffects: [] };
}

function validateSavedList(state, key, { max, requiredKeys, allowedKeys, idLabel, listMessage, itemMessage, normalize }) {
  if (!Object.hasOwn(state, key)) state[key] = [];
  if (!Array.isArray(state[key]) || state[key].length > max)
    throw new StoreError(listMessage, "ERR_CORRUPT_STORE");
  const ids = new Set();
  for (const record of state[key]) {
    try {
      if (!isRecord(record) || requiredKeys.some((field) => !Object.hasOwn(record, field)))
        throw new Error("Invalid saved record.");
      if (Object.keys(record).some((field) => !allowedKeys.includes(field)))
        throw new Error("Unexpected saved field.");
      validateId(record.id, idLabel);
      if (ids.has(record.id)) throw new Error("Duplicate saved record ID.");
      normalize(record);
      ids.add(record.id);
    } catch {
      throw new StoreError(itemMessage, "ERR_CORRUPT_STORE");
    }
  }
}

export function validateLoadedState(state) {
  if (
    !state ||
    state.version !== STORE_VERSION ||
    !Array.isArray(state.folders) ||
    !Array.isArray(state.projects)
  ) {
    throw new StoreError(
      "The project store has an unsupported or invalid format.",
      "ERR_CORRUPT_STORE",
    );
  }

  // Older version-1 stores contain only projects and folders. Keep those stores readable
  // without changing their file until the next successful mutation.
  validateSavedList(state, "easings", {
    max: MAX_EASINGS,
    requiredKeys: ["id", "name", "easing"],
    allowedKeys: ["id", "name", "easing", "intensity"],
    idLabel: "Easing ID",
    listMessage: "The project store contains an invalid saved easing list.",
    itemMessage: "The project store contains an invalid saved easing.",
    normalize(record) {
      record.name = validateEasingName(record.name);
      const value = validateEasingValue(record.easing, record.intensity, Object.hasOwn(record, "intensity"));
      record.easing = value.easing;
      if (Object.hasOwn(value, "intensity")) record.intensity = value.intensity;
      else delete record.intensity;
    },
  });

  validateSavedList(state, "textEffects", {
    max: MAX_TEXT_EFFECTS,
    requiredKeys: ["id", "name", "animation", "rest"],
    allowedKeys: ["id", "name", "animation", "rest"],
    idLabel: "Text effect ID",
    listMessage: "The project store contains an invalid saved text effect list.",
    itemMessage: "The project store contains an invalid saved text effect.",
    normalize(record) {
      const portable = normalizeSavedTextEffect(record);
      record.name = portable.name;
      record.animation = portable.animation;
      record.rest = portable.rest;
      assertTextEffectSize(record);
    },
  });

  const folderIds = new Set();
  for (const folder of state.folders) {
    if (!folder || typeof folder !== "object")
      throw new StoreError("The project store contains an invalid folder.", "ERR_CORRUPT_STORE");
    validateId(folder.id, "Folder ID");
    validateName(folder.name, "Folder name", MAX_FOLDER_NAME);
    if (folderIds.has(folder.id))
      throw new StoreError("The project store contains duplicate folders.", "ERR_CORRUPT_STORE");
    if (typeof folder.createdAt !== "string")
      throw new StoreError("The project store contains an invalid folder timestamp.", "ERR_CORRUPT_STORE");
    folderIds.add(folder.id);
  }

  const projectIds = new Set();
  for (const project of state.projects) {
    if (!project || typeof project !== "object")
      throw new StoreError("The project store contains an invalid project.", "ERR_CORRUPT_STORE");
    const document = validateDocument(project.document);
    if (projectIds.has(document.id))
      throw new StoreError("The project store contains duplicate project IDs.", "ERR_CORRUPT_STORE");
    if (
      !Number.isSafeInteger(project.revision) ||
      project.revision < 1 ||
      typeof project.createdAt !== "string" ||
      typeof project.updatedAt !== "string" ||
      !Array.isArray(project.comments)
    ) {
      throw new StoreError("The project store contains invalid project metadata.", "ERR_CORRUPT_STORE");
    }
    if ((project.historyId !== undefined && !HISTORY_ID_PATTERN.test(project.historyId)) ||
        (project.historyRevisions !== undefined && (!Array.isArray(project.historyRevisions) ||
          !project.historyId || project.historyRevisions.length >= HISTORY_LIMIT ||
          new Set(project.historyRevisions).size !== project.historyRevisions.length ||
          project.historyRevisions.some((revision) => !Number.isSafeInteger(revision) || revision < 1 || revision >= project.revision))) ||
        (project.operationReceipts !== undefined && (!Array.isArray(project.operationReceipts) ||
          project.operationReceipts.length > REQUEST_LIMIT || project.operationReceipts.some((receipt) =>
            !validOperationRequest(receipt) || !Number.isSafeInteger(receipt.revision) || receipt.revision < 1 ||
            receipt.revision > project.revision || !isRecord(receipt.result) || receipt.result.revision !== receipt.revision)))) {
      throw new StoreError("The project store contains invalid revision history.", "ERR_CORRUPT_STORE");
    }
    if (project.folderId !== null && !folderIds.has(project.folderId))
      throw new StoreError("The project store refers to a missing folder.", "ERR_CORRUPT_STORE");
    if (project.trashedAt !== null && typeof project.trashedAt !== "string")
      throw new StoreError("The project store contains an invalid trash timestamp.", "ERR_CORRUPT_STORE");
    // Comment fields and reply links are checked in comments.mjs.
    if (!validStoredComments(project.comments))
      throw new StoreError("The project store contains an invalid comment.", "ERR_CORRUPT_STORE");
    projectIds.add(document.id);
  }
  return state;
}

// Brings every project's document up to the current document version (documentMigration.js), so
// a project saved by an older kino opens and draws the same. Returns whether any changed.
export function migrateProjects(state) {
  let changed = false;
  for (const project of state.projects) {
    const document = migrateDocument(project.document);
    if (document === project.document) continue;
    project.document = document;
    changed = true;
  }
  return changed;
}
