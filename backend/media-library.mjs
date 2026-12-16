// Media library management: upload validation, measurement, remuxing, shot detection,
// piece imports, atomic media record updates, access checks, and GIF frame serving.
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { copyFile, open, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { LUT_MIME, parseCubeLut } from "../engine/effects/colorMath.js";
import { FontRegistry } from "../engine/fonts.js";
import { GIF_DECODER_VERSION, composeGifFrames, parseGif } from "../engine/gifDecode.js";
import { imageFacts } from "../engine/imageFacts.js";
import { MEDIA_ID_PATTERN, mediaIdFromSource } from "../engine/replaceMedia.js";
import { MAX_UPLOAD_BYTES } from "../engine/schema.js";
import { PROXY_WIDTH, startProxy } from "./check-proxy.mjs";
import { carryKnowledge } from "./derived-media.mjs";
import { loadProjectFonts } from "./fonts.mjs";
import { burnedTextCurrent, readBurnedText } from "./footage/burned-text.mjs";
import { MODEL_MIME, checkGlbModel } from "./glb-model.mjs";
import { MEDIA_TYPES, forbidden, json, sendOpenFile } from "./http-utils.mjs";
import { queueImportWork } from "./import-queue.mjs";
import { probeMedia, runMediaTool, videoFrameFacts } from "./media-probe.mjs";
import { createMediaRecordReader, writeMediaRecord } from "./media-records.mjs";
import { alphaToWebm, probePicture, remuxToMp4 } from "./media-remux.mjs";
import { documentMediaIds, mediaAllowedIn, recordProjectUse } from "./media-use.mjs";
import { mediaSignatureMatches, mediaStreamsMatch } from "./media-validation.mjs";
import { backgroundStep } from "./render-activity.mjs";
import { RIVE_MIME, checkRiveFile } from "./rive-file.mjs";
import { findShots, firstErrorLine } from "./shot-detection.mjs";
import { prepareSvgAsset } from "./svg-asset.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

export const MEDIA_FILE_PATTERN = /^[a-f0-9-]+\.[a-z0-9]+$/;
const FACTS_RETRY_MS = 10 * 60_000;
const FACTS_FAILED_KEPT = 512;

export function createMediaLibrary({
  mediaRoot, store, fontCatalog, audioPeaks, gifFrames, acquireFileMutation, prepareImported,
}) {
  const readMediaRecords = createMediaRecordReader(mediaRoot);
  const mediaRecordWrites = new Map();
  const pendingMeasurements = new Map();
  let videoFactsQueue = Promise.resolve();
  const factsFailed = new Map();

  async function allowedMedia(access) {
    if (!access || access.manageShares) return null;
    const record = await store.getProject(access.projectId);
    const ids = documentMediaIds(record.document);
    for (const entry of await readMediaRecords()) if (mediaAllowedIn(entry, access.projectId)) ids.add(entry.id);
    return ids;
  }

  async function assertMediaAccess(document, access) {
    const allowed = await allowedMedia(access);
    if (allowed && [...documentMediaIds(document)].some((id) => !allowed.has(id)))
      forbidden("This link cannot use media from another file.");
  }

  async function assertMediaIdAccess(access, id, message = "This link cannot read media from another file.") {
    const allowed = await allowedMedia(access);
    if (allowed && !allowed.has(id)) forbidden(message);
  }

  /** Serializes atomic read-modify-rename updates to `<mediaRoot>/<id>.json`. */
  function updateMediaRecord(id, transform, warnPrefix) {
    const write = (mediaRecordWrites.get(id) ?? Promise.resolve()).then(async () => {
      const record = path.join(mediaRoot, `${id}.json`);
      const temporary = `${record}.${randomUUID()}.tmp`;
      try {
        const current = JSON.parse(await readFile(record, "utf8"));
        const next = await transform(current);
        if (!next) return current;
        await writeFile(temporary, JSON.stringify(next), { mode: 0o600, flag: "wx" });
        await rename(temporary, record);
        return next;
      } catch (error) {
        await rm(temporary, { force: true }).catch(() => {});
        console.warn(`[kino] ${warnPrefix}: ${error.message}`);
        return null;
      }
    }).finally(() => {
      if (mediaRecordWrites.get(id) === write) mediaRecordWrites.delete(id);
    });
    mediaRecordWrites.set(id, write);
    return write;
  }

  function saveMediaRecord(id, fields) {
    return updateMediaRecord(id, (current) => ({ ...current, ...fields }), `Could not save the record of ${id}`);
  }

  async function noteMediaUse(projectId, ids) {
    await Promise.all([...ids].map((id) => updateMediaRecord(
      id,
      (entry) => recordProjectUse(entry, projectId),
      `Could not record that ${projectId} uses ${id}`,
    )));
  }

  async function rememberMediaUse(projectId, documents, access) {
    const fonts = fontCatalog
      ? await loadProjectFonts({ catalog: fontCatalog, mediaRoot, allowedIds: await allowedMedia(access) })
      : undefined;
    await noteMediaUse(projectId, new Set(documents.flatMap((document) => [...documentMediaIds(document, { fonts })])));
  }

  async function mediaPrefix(filename, length = 16) {
    const file = await open(filename, "r");
    const bytes = Buffer.alloc(length);
    try {
      const { bytesRead } = await file.read(bytes, 0, bytes.length, 0);
      return bytes.subarray(0, bytesRead);
    } finally {
      await file.close();
    }
  }

  async function decodeOneMediaUnit(filename, mime) {
    const audio = mime.startsWith("audio/");
    const args = audio
      ? ["-v", "error", "-xerror", "-i", filename, "-map", "0:a:0", "-frames:a", "1", "-f", "framemd5", "pipe:1"]
      : ["-v", "error", "-xerror", "-i", filename, "-map", "0:v:0", "-frames:v", "1", "-f", "framemd5", "pipe:1"];
    const output = await runMediaTool("ffmpeg", args, { timeoutMs: 60_000 });
    if (!output.split(/\r?\n/).some((line) => /^\s*\d+\s*,/.test(line)))
      throw new Error("the file did not produce a decodable frame or audio sample");
  }

  function pictureFacts(image) {
    try {
      const width = 96;
      const height = Math.max(1, Math.min(400, Math.round((width * image.height) / image.width)));
      const canvas = createCanvas(width, height);
      const context = canvas.getContext("2d");
      context.drawImage(image, 0, 0, width, height);
      const { data } = context.getImageData(0, 0, width, height);
      const gray = new Uint8Array(width * height);
      for (let index = 0; index < gray.length; index += 1)
        gray[index] = Math.round(0.299 * data[index * 4] + 0.587 * data[index * 4 + 1] + 0.114 * data[index * 4 + 2]);
      return imageFacts(gray, width, height);
    } catch {
      return { busy: null };
    }
  }

  async function measureStillImage(filename, mime) {
    if (mime === "image/gif") {
      const gif = parseGif(await readFile(filename));
      await composeGifFrames(gif, { wanted: (index) => index === 0, onFrame: () => {} });
      return {
        duration: Math.round(gif.durations.reduce((sum, value) => sum + value, 0) * 1000) / 1000,
        width: gif.width, height: gif.height, hasVideo: true, hasAudio: false,
        frameCount: gif.frames.length, animated: gif.frames.length > 1,
      };
    }
    const image = await loadImage(filename);
    return { duration: 0, width: image.width, height: image.height, hasVideo: true, hasAudio: false, ...pictureFacts(image) };
  }

  async function measureMedia(filename, mime, { afterImport = false } = {}) {
    if (!/^(?:image|video|audio)\//.test(mime)) return {};
    if (mime === "image/svg+xml") return { measurementVersion: 1, measurementSucceeded: true };
    let probe;
    try {
      const signatureMatches = mediaSignatureMatches(mime, await mediaPrefix(filename));
      if (!signatureMatches) return { duration: 0, measurementVersion: 1, measurementSucceeded: false };
      if (mime.startsWith("image/")) {
        const image = await measureStillImage(filename, mime);
        return { ...image, measurementVersion: 1, measurementSucceeded: mediaStreamsMatch(mime, image) };
      }
      probe = await probeMedia(filename);
      if (!mediaStreamsMatch(mime, probe)) {
        console.warn(`[kino] Could not measure ${path.basename(filename)}: content does not match ${mime}.`);
        return { ...probe, measurementVersion: 1, measurementSucceeded: false };
      }
      await decodeOneMediaUnit(filename, mime);
      const frame = mime.startsWith("video/") && probe.hasVideo ? await videoFrameFacts(filename, probe.duration) : {};
      if (afterImport && prepareImported && process.env.KINO_PREPARE_IMPORTS !== "0" && ((mime.startsWith("video/") && probe.hasVideo) || mime.startsWith("audio/")))
        queueImportWork(`prepare\n${filename}`, () => prepareImported(filename,
          { mime, width: probe.width, height: probe.height, duration: probe.duration, hasAudio: probe.hasAudio }, { step: backgroundStep }));
      if (afterImport && mime.startsWith("video/") && probe.hasVideo && probe.width > PROXY_WIDTH) startProxy(filename);
      return {
        ...(frame ?? {}),
        duration: probe.duration, width: probe.width, height: probe.height, hasAudio: probe.hasAudio, hasVideo: probe.hasVideo,
        measurementVersion: 1, measurementSucceeded: true,
        ...(mime === "image/gif" && probe.frameCount !== undefined ? { frameCount: probe.frameCount, animated: probe.animated } : {}),
        ...(probe.log ? { log: probe.log, logWhy: probe.logWhy } : {}),
      };
    } catch (error) {
      console.warn(`[kino] Could not measure ${path.basename(filename)}: ${error.message}`);
      return { ...(probe ?? {}), duration: probe?.duration ?? 0, measurementVersion: 1, measurementSucceeded: false };
    }
  }

  /** Validates SVG, font, LUT, GLB, and Rive bytes shared by HTTP uploads and piece imports. */
  function validateUploadBytes(bytes, mime, { fontFiles = [], fontErrorMessage = "This upload does not contain a supported font face." } = {}) {
    const svgAsset = mime === "image/svg+xml" ? prepareSvgAsset(bytes, { fontFiles }) : null;
    if (svgAsset) bytes = svgAsset.buffer;
    if (mime.startsWith("font/")) {
      try { new FontRegistry().register(bytes); }
      catch { throw new Error(fontErrorMessage); }
    }
    const lut = mime === LUT_MIME ? parseCubeLut(bytes.toString("utf8")) : null;
    const model = mime === MODEL_MIME ? checkGlbModel(bytes) : null;
    if (mime === RIVE_MIME) checkRiveFile(bytes);
    return { bytes, svgAsset, lut, model };
  }

  async function uploadShots(filename, duration) {
    try {
      // The picture's own stated length (clipDamage: where a cut-short file stops against it). A
      // file with sound states only the longer of the two, so only a silent one's length is used.
      const probe = await probeMedia(filename).catch(() => null);
      const stated = probe?.videoDuration ?? (probe && !probe.hasAudio ? probe.duration : 0);
      const { shots, holds, found, damage } = await findShots(filename, { duration, stated });
      return { shots, holds, shotsFound: found, ...(damage ? { damage } : {}) };
    } catch (error) {
      console.warn(`[kino] Could not find the shots in ${path.basename(filename)}: ${error.message}`);
      return { shotsError: firstErrorLine(error) };
    }
  }

  async function remuxUpload(bytes, uuid) {
    const folder = await makeTempFolder("kino-remux-");
    let target = path.join(mediaRoot, `${uuid}.mp4`);
    try {
      const source = path.join(folder, "upload.mov");
      await writeFile(source, bytes, { mode: 0o600 });
      const picture = await probePicture(source).catch(() => null);
      if (picture?.alpha) {
        target = path.join(mediaRoot, `${uuid}.webm`);
        const { line } = await alphaToWebm(source, target, picture);
        return { id: `${uuid}.webm`, mime: "video/webm", converted: line };
      }
      await remuxToMp4(source, target);
      return { id: `${uuid}.mp4`, mime: "video/mp4", converted: null };
    } catch (error) {
      await rm(target, { force: true });
      if (error.status) throw error;
      const into = target.endsWith(".webm") ? "convert this video to a transparent webm" : "copy this video into an MP4";
      const failed = new Error(`kino could not ${into}: ${firstErrorLine(error)}`);
      failed.status = 422;
      throw failed;
    } finally {
      await removeTempFolder(folder);
    }
  }

  async function addGeneratedMedia(file, { name, mime, extra = {}, from = null }) {
    const extension = MEDIA_TYPES[mime];
    if (!extension || !(/^(?:audio|video)\//.test(mime) || mime === "image/png")) throw new Error(`kino does not keep made ${mime} files.`);
    const id = `${randomUUID()}.${extension}`;
    const target = path.join(mediaRoot, id);
    try { await rename(file, target); }
    catch (error) {
      if (error.code !== "EXDEV") throw error;
      await copyFile(file, target);
    }
    try {
      const measurements = await measureMedia(target, mime);
      if (measurements.measurementSucceeded !== true) throw new Error(`The made file ${name} could not be read back as ${mime}.`);
      const { size } = await stat(target);
      const shots = mime.startsWith("video/") && measurements.hasVideo !== false ? await uploadShots(target, measurements.duration) : {};
      const carried = from?.id ? await carryKnowledge(mediaRoot, from.id, id, from.holds) : null;
      const metadata = {
        id, src: `/api/media/${id}`, name: String(name).slice(0, 200), mime, size, ...(carried?.record ?? {}), ...measurements, ...shots, ...extra,
        ...(carried ? { madeFrom: { id: from.id, carried: [...carried.sidecars, ...carried.fields] } } : {}),
      };
      await writeMediaRecord(mediaRoot, id, metadata);
      return metadata;
    } catch (error) {
      await rm(target, { force: true });
      throw error;
    }
  }

  async function importPieceMedia(files) {
    const prepared = [];
    for (const file of files) {
      const { id, mime, name } = file;
      const extension = MEDIA_TYPES[mime];
      if (!extension || id.split(".").pop() !== extension)
        throw new Error(`The piece file's media/${id} is not a kind kino accepts (${String(mime).slice(0, 40)}). Pieces hold images, video, audio, fonts, .cube LUTs, .glb models and .riv files.`);
      if (file.bytes.length > MAX_UPLOAD_BYTES) throw new Error(`The piece file's media/${id} is larger than ${MAX_UPLOAD_BYTES} bytes.`);
      const plain = mime.startsWith("font/") || mime === "image/svg+xml" || mime === LUT_MIME || mime === MODEL_MIME || mime === RIVE_MIME;
      if (!plain && !mediaSignatureMatches(mime, file.bytes.subarray(0, 64)))
        throw new Error(`The piece file's media/${id} is not really ${mime}: its first bytes do not match.`);
      const { bytes, svgAsset, lut, model } = validateUploadBytes(file.bytes, mime, {
        fontFiles: [], fontErrorMessage: `The piece file's media/${id} does not contain a supported font face.`,
      });
      let existing = null;
      try { existing = await readFile(path.join(mediaRoot, id)); } catch (error) { if (error.code !== "ENOENT") throw error; }
      if (existing && !existing.equals(bytes))
        throw new Error(`The piece file's media/${id} clashes with a different file of the same name already in the library, so it was not imported.`);
      prepared.push({ id, mime, name, bytes, svgAsset, lut, model, exists: existing !== null });
    }
    const written = [];
    try {
      for (const file of prepared) {
        if (file.exists) continue;
        const target = path.join(mediaRoot, file.id);
        await writeFile(target, file.bytes, { mode: 0o600, flag: "wx" });
        written.push(file.id);
        const measurements = file.svgAsset ? { ...file.svgAsset.measurements, measurementVersion: 1, measurementSucceeded: true } : await measureMedia(target, file.mime);
        if (/^(?:image|video|audio)\//.test(file.mime) && !file.svgAsset && measurements.measurementSucceeded !== true)
          throw new Error(`The piece file's media/${file.id} could not be read as ${file.mime}.`);
        const shots = file.mime.startsWith("video/") ? await uploadShots(target, measurements.duration) : {};
        const metadata = {
          id: file.id, src: `/api/media/${file.id}`, name: file.name, mime: file.mime, size: file.bytes.length, ...measurements, ...shots,
          ...(file.lut ? { lut: { type: file.lut.type, size: file.lut.size, ...(file.lut.title ? { title: file.lut.title.slice(0, 200) } : {}) } } : {}),
          ...(file.model ? { model: file.model } : {}),
        };
        const release = await acquireFileMutation();
        try { await writeMediaRecord(mediaRoot, file.id, metadata); } finally { release(); }
      }
    } catch (error) {
      for (const id of written) { await rm(path.join(mediaRoot, id), { force: true }); await rm(path.join(mediaRoot, `${id}.json`), { force: true }); }
      throw error;
    }
  }

  function withMeasurements(entry) {
    const needsSize = (item) => !Number.isSafeInteger(item.size) || item.size < 0;
    const needsProbe = (item) => /^(?:image|video|audio)\//.test(item.mime) &&
      (item.measurementVersion !== 1 || !Object.hasOwn(item, "measurementSucceeded")
        || (/^image\/(?:png|jpeg|webp)$/.test(item.mime) && item.measurementSucceeded === true && !Object.hasOwn(item, "busy")));
    if ((!needsSize(entry) && !needsProbe(entry)) || !MEDIA_FILE_PATTERN.test(entry.id)) return entry;
    let promise = pendingMeasurements.get(entry.id);
    if (!promise) {
      promise = updateMediaRecord(
        entry.id,
        async (current) => {
          const filename = path.join(mediaRoot, entry.id);
          return {
            ...current,
            ...(needsSize(current) ? { size: (await stat(filename)).size } : {}),
            ...(needsProbe(current) ? await measureMedia(filename, current.mime) : {}),
          };
        },
        `Could not save measurements for ${entry.id}`,
      ).then((measured) => measured ?? entry).finally(() => pendingMeasurements.delete(entry.id));
      pendingMeasurements.set(entry.id, promise);
    }
    return promise;
  }

  function videoFactsOf(id) {
    if (!MEDIA_FILE_PATTERN.test(id)) return Promise.resolve({});
    if (Date.now() - (factsFailed.get(id) ?? -Infinity) < FACTS_RETRY_MS) return Promise.resolve({});
    const job = videoFactsQueue.then(async () => {
      const record = JSON.parse(await readFile(path.join(mediaRoot, `${id}.json`), "utf8"));
      const facts = Object.hasOwn(record, "busy") ? { busy: record.busy, edges: record.edges, flat: record.flat } : await videoFrameFacts(path.join(mediaRoot, id), record.duration);
      if (!facts) {
        factsFailed.delete(id);
        factsFailed.set(id, Date.now());
        while (factsFailed.size > FACTS_FAILED_KEPT) factsFailed.delete(factsFailed.keys().next().value);
        return {};
      }
      const current = burnedTextCurrent(record);
      const burnedText = current ? record.burnedText : await readBurnedText(path.join(mediaRoot, id), record).catch(() => null);
      const fresh = { ...(Object.hasOwn(record, "busy") ? {} : facts), ...(burnedText && !current ? { burnedText } : {}) };
      if (Object.keys(fresh).length) await saveMediaRecord(id, fresh);
      return { ...facts, ...(burnedText ? { burnedText } : {}) };
    });
    videoFactsQueue = job.catch(() => {});
    return job;
  }

  async function replacementMediaRecords(document, operations, access) {
    const replacements = operations.filter((operation) => operation?.type === "replace_media");
    const required = new Set(replacements.map((operation) => operation.mediaId));
    const ids = new Set(required);
    for (const operation of replacements) {
      const layer = document.scenes.find((scene) => scene.id === operation.sceneId)?.layers.find((item) => item.id === operation.layerId);
      const oldId = mediaIdFromSource(layer?.src);
      if (oldId) ids.add(oldId);
    }
    const allowed = await allowedMedia(access), records = new Map();
    for (const id of ids) {
      if (!MEDIA_ID_PATTERN.test(id)) throw new Error("Replace Media needs an uploaded media ID, including its extension.");
      if (allowed && !allowed.has(id)) forbidden("This link cannot use media from another file.");
      try {
        const entry = JSON.parse(await readFile(path.join(mediaRoot, `${id}.json`), "utf8"));
        if (entry.id !== id || (required.has(id) && !existsSync(path.join(mediaRoot, id)))) throw new Error("Missing media file.");
        const measured = await withMeasurements(entry);
        if (required.has(id) && measured.measurementSucceeded !== true)
          throw new Error(`Uploaded media ${measured.name || id} could not be decoded or does not match its declared type.`);
        records.set(id, measured);
      } catch (error) {
        if (error.code !== "ENOENT") throw error;
        if (!required.has(id)) continue;
        throw new Error(`Uploaded media ${id} was not found.`);
      }
    }
    return records;
  }

  function gifFramesError(error) {
    const [status, message] =
      error.code === "GIF_TOO_LARGE" ? [413, "This GIF is too large to decode frame by frame."]
      : error.code === "GIF_UNREADABLE" ? [422, "This GIF's frames could not be decoded."]
      : error.code === "GIF_DECODE_TIMEOUT" ? [503, "This GIF took too long to decode. Try again later."]
      : [500, "The server could not prepare this GIF's frames. Try again later."];
    const failure = new Error(message);
    failure.status = status;
    return failure;
  }

  async function fromGifFrameCache(file, step) {
    try { return await step(); }
    catch (error) {
      console.warn(`[kino] GIF frames for ${file} could not be decoded: ${error.message}`);
      throw gifFramesError(error);
    }
  }

  async function sendGifFrames(req, res, parts, access) {
    const file = parts[2];
    await assertMediaIdAccess(access, file);
    const filename = path.join(mediaRoot, file);
    if (!existsSync(filename)) return json(res, 404, { error: "This media file is missing." });
    if (path.extname(file) !== ".gif") return json(res, 400, { error: "Only GIF images have decoded frames." });
    if (parts.length === 4) {
      const { count, durations, width, height } = await fromGifFrameCache(file, () => gifFrames.timeline(file, filename));
      return json(res, 200, { count, durations, width, height, decoder: GIF_DECODER_VERSION });
    }
    const match = /^(0|[1-9]\d{0,5})\.png$/.exec(parts[4]);
    const index = match ? Number(match[1]) : -1;
    const frame = await fromGifFrameCache(file, () => gifFrames.openFrame(file, filename, index));
    if (!frame) return json(res, 404, { error: "This GIF frame does not exist." });
    return await sendOpenFile(req, res, frame, "image/png", access.manageShares);
  }

  async function mediaPeaks(id) {
    if (!MEDIA_FILE_PATTERN.test(id)) throw new Error("Invalid media ID.");
    const filename = path.join(mediaRoot, id);
    const metadata = JSON.parse(await readFile(`${filename}.json`, "utf8"));
    return audioPeaks.get(filename, metadata);
  }

  return {
    readMediaRecords, mediaRecordWrites, allowedMedia, assertMediaAccess, assertMediaIdAccess,
    rememberMediaUse, noteMediaUse, measureMedia, validateUploadBytes, uploadShots, remuxUpload,
    addGeneratedMedia, importPieceMedia, withMeasurements, videoFactsOf, saveMediaRecord,
    replacementMediaRecords, sendGifFrames, mediaPeaks,
  };
}
