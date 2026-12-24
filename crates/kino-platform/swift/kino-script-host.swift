// kino-script-host.swift
// Phase 0 Spike C: isolated macOS WKWebView host for kino script layers
// (Canvas2D, Three.js 0.187 + GLTFLoader, Rive WASM) with strict offline sandbox,
// watchdog timeouts, and POSIX shared-memory RGBA frame output.

import AppKit
import CoreGraphics
import Darwin
import Foundation
import WebKit

// MARK: - Monotonic Timing

func nowMs() -> Double {
  return Double(DispatchTime.now().uptimeNanoseconds) / 1_000_000.0
}

let processStartMs = nowMs()

// MARK: - POSIX Shared Memory Buffer

// macOS Darwin syscall entry point for POSIX shm_open (non-variadic 3-arg ABI).
@_silgen_name("__shm_open")
func darwin_shm_open(_ name: UnsafePointer<CChar>, _ oflag: Int32, _ mode: Int32) -> Int32

final class SharedFrameBuffer {
  let name: String
  private(set) var fd: Int32 = -1
  private(set) var ptr: UnsafeMutableRawPointer? = nil
  private(set) var capacity: Int = 0

  init(name: String) {
    self.name = name
  }

  func ensureCapacity(_ needed: Int) throws -> UnsafeMutableRawPointer {
    if let existing = ptr, capacity >= needed {
      return existing
    }
    release()
    let allocSize = max(needed, 4096)
    shm_unlink(name)
    let newFd = darwin_shm_open(name, O_CREAT | O_RDWR, Int32(S_IRUSR | S_IWUSR))
    guard newFd >= 0 else {
      throw NSError(domain: "kino.shm", code: Int(errno), userInfo: [
        NSLocalizedDescriptionKey: "shm_open failed: \(String(cString: strerror(errno)))"
      ])
    }
    if ftruncate(newFd, off_t(allocSize)) != 0 {
      let err = errno
      close(newFd)
      shm_unlink(name)
      throw NSError(domain: "kino.shm", code: Int(err), userInfo: [
        NSLocalizedDescriptionKey: "ftruncate failed: \(String(cString: strerror(err)))"
      ])
    }
    let mapped = mmap(nil, allocSize, PROT_READ | PROT_WRITE, MAP_SHARED, newFd, 0)
    if mapped == MAP_FAILED || mapped == nil {
      let err = errno
      close(newFd)
      shm_unlink(name)
      throw NSError(domain: "kino.shm", code: Int(err), userInfo: [
        NSLocalizedDescriptionKey: "mmap failed: \(String(cString: strerror(err)))"
      ])
    }
    self.fd = newFd
    self.ptr = mapped
    self.capacity = allocSize
    return mapped!
  }

  func release() {
    if let p = ptr, capacity > 0 {
      munmap(p, capacity)
    }
    ptr = nil
    capacity = 0
    if fd >= 0 {
      close(fd)
      fd = -1
    }
    shm_unlink(name)
  }

  deinit {
    release()
  }
}

// MARK: - JSON Stdout Helper

func writeJsonLine(_ obj: [String: Any]) {
  guard let data = try? JSONSerialization.data(withJSONObject: obj, options: []),
        var line = String(data: data, encoding: .utf8) else {
    return
  }
  line.append("\n")
  if let bytes = line.data(using: .utf8) {
    FileHandle.standardOutput.write(bytes)
  }
}

func logErr(_ msg: String) {
  let line = "[kino-script-host] \(msg)\n"
  if let data = line.data(using: .utf8) {
    FileHandle.standardError.write(data)
  }
}

// MARK: - Sandbox HTML + Runtime JS

// Strict CSP: zero external network access. Only inline runtime, blob: modules,
// WASM eval (for Rive), and our local custom scheme kino-script:.
let FRAME_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline' 'wasm-unsafe-eval' blob: kino-script:",
  "img-src data: blob:",
  "font-src data:",
  "style-src 'unsafe-inline'",
  "connect-src blob: kino-script:",
  "worker-src 'none'",
  "frame-src 'none'",
  "child-src 'none'",
  "media-src 'none'",
  "object-src 'none'",
  "manifest-src 'none'",
  "base-uri 'none'",
  "form-action 'none'"
].joined(separator: "; ")

func buildFrameHtml(frameToken: String) -> String {
  return """
<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="\(FRAME_CSP)">
<style>
  html, body { margin: 0; padding: 0; background: transparent; overflow: hidden; }
  canvas { display: block; position: fixed; left: 0; top: 0; }
</style>
<script>
(function() {
  "use strict";
  const TOKEN = "\(frameToken)";
  const realPerfNow = performance.now.bind(performance);
  const realFetch = globalThis.fetch.bind(globalThis);
  const RealDate = Date;
  const realSetTimeout = setTimeout;
  const realClearTimeout = clearTimeout;
  const realSetInterval = setInterval;
  const realClearInterval = clearInterval;

  function sendNative(msg) {
    window.webkit.messageHandlers.kino.postMessage(msg);
  }

  // Deterministic clock & mulberry32 PRNG matching engine/scriptRuntime.js
  let clock = 0;
  const SEED = 0x6b696e6f;
  let seed = SEED;
  function restartRandom() { seed = SEED; }

  Math.random = function random() {
    seed = (seed + 0x6d2b79f5) | 0;
    let value = Math.imul(seed ^ (seed >>> 15), seed | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };

  if (typeof crypto === "object" && crypto) {
    const seededValues = function getRandomValues(array) {
      if (!ArrayBuffer.isView(array) || array instanceof Float32Array || array instanceof Float64Array) {
        throw new TypeError("getRandomValues needs an integer typed array.");
      }
      const bytes = new Uint8Array(array.buffer, array.byteOffset, array.byteLength);
      for (let i = 0; i < bytes.length; i += 1) bytes[i] = Math.floor(Math.random() * 256);
      return array;
    };
    try { Object.defineProperty(crypto, "getRandomValues", { value: seededValues, configurable: false, writable: false }); } catch {}
    const seededUuid = function randomUUID() {
      const bytes = seededValues(new Uint8Array(16));
      bytes[6] = (bytes[6] & 0x0f) | 0x40;
      bytes[8] = (bytes[8] & 0x3f) | 0x80;
      const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    };
    try { Object.defineProperty(crypto, "randomUUID", { value: seededUuid, configurable: false, writable: false }); } catch {}
  }

  function FrameDate(...args) {
    if (!new.target) return new RealDate(clock).toString();
    return args.length ? new RealDate(...args) : new RealDate(clock);
  }
  FrameDate.prototype = RealDate.prototype;
  FrameDate.now = () => clock;
  FrameDate.parse = RealDate.parse;
  FrameDate.UTC = RealDate.UTC;
  globalThis.Date = FrameDate;
  try {
    Object.defineProperty(performance, "now", { value: () => clock, configurable: false, writable: false });
  } catch {}

  const timeouts = new Set();
  const intervals = new Set();
  globalThis.setTimeout = (cb, delay, ...rest) => {
    const id = realSetTimeout(cb, delay, ...rest);
    timeouts.add(id);
    return id;
  };
  globalThis.setInterval = (cb, delay, ...rest) => {
    const id = realSetInterval(cb, delay, ...rest);
    intervals.add(id);
    return id;
  };
  globalThis.requestAnimationFrame = () => {
    throw new Error("requestAnimationFrame does not run in a script layer; draw the whole picture in draw(frame) from frame.time");
  };
  function stopTimers() {
    for (const id of timeouts) realClearTimeout(id);
    for (const id of intervals) realClearInterval(id);
    timeouts.clear();
    intervals.clear();
  }

  const STATIC_IMPORT = /(^|[^\\w$.])import(?=[\\s{*])\\s*([\\w$\\s,{}*]+?)\\s*from\\s*(["'])([^"'\\n]*)\\3/g;
  const LIB_URLS = {
    "three": "kino-script://app/lib/three.js",
    "three/addons/loaders/GLTFLoader.js": "kino-script://app/lib/gltf-loader.js",
    "@rive-app/canvas-advanced-single": "kino-script://app/lib/rive.js"
  };

  function rewriteImports(script) {
    return script.replace(STATIC_IMPORT, (match, before, names, quote, specifier) => {
      return LIB_URLS[specifier] ? `${before}import ${names} from ${quote}${LIB_URLS[specifier]}${quote}` : match;
    });
  }

  function base64ToArrayBuffer(b64) {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
    return bytes.buffer;
  }

  let mounted = null;
  let moduleUrl = "";

  function unmount() {
    stopTimers();
    if (mounted) {
      for (const { bitmap } of mounted.pictures.values()) bitmap.close();
      if (mounted.kind === "webgl" || mounted.kind === "webgl2") {
        try { mounted.context?.getExtension?.("WEBGL_lose_context")?.loseContext(); } catch {}
      }
      try { mounted.canvas.width = 0; mounted.canvas.height = 0; } catch {}
      if (mounted.canvas && mounted.canvas.parentNode) {
        mounted.canvas.parentNode.removeChild(mounted.canvas);
      }
      if (mounted.scratchCanvas) {
        mounted.scratchCanvas.width = 0;
        mounted.scratchCanvas.height = 0;
      }
      mounted = null;
    }
    if (moduleUrl) {
      URL.revokeObjectURL(moduleUrl);
      moduleUrl = "";
    }
  }

  function failObj(id, error, phase, time) {
    const text = error && typeof error === "object" && "message" in error ? String(error.message) : String(error);
    const name = error && typeof error === "object" && error.name && error.name !== "Error" ? `${error.name}: ` : "";
    return { id, type: "done", ok: false, message: (name + text).slice(0, 500), phase, time };
  }

  async function handleMount(msg) {
    const t0 = realPerfNow();
    const { id, script, width, height, pixelRatio = 1, name = "", canvasMode = "dom", forcePreserveDrawingBuffer = false } = msg;
    unmount();
    clock = 0;
    restartRandom();

    const pixelWidth = Math.max(1, Math.round(width * pixelRatio));
    const pixelHeight = Math.max(1, Math.round(height * pixelRatio));

    let canvas;
    if (canvasMode === "offscreen" && typeof OffscreenCanvas === "function") {
      canvas = new OffscreenCanvas(pixelWidth, pixelHeight);
    } else {
      canvas = document.createElement("canvas");
      canvas.width = pixelWidth;
      canvas.height = pixelHeight;
      canvas.style.width = pixelWidth + "px";
      canvas.style.height = pixelHeight + "px";
      document.body.innerHTML = "";
      document.body.appendChild(canvas);
    }

    const models = {};
    if (msg.models && typeof msg.models === "object") {
      for (const [k, v] of Object.entries(msg.models)) {
        models[k] = typeof v === "string" ? base64ToArrayBuffer(v) : null;
      }
    }
    const frozenModels = Object.freeze(models);

    const state = {
      canvas,
      canvasMode,
      kind: null,
      context: null,
      draw: null,
      width,
      height,
      pixelRatio,
      pixelWidth,
      pixelHeight,
      models: frozenModels,
      pictures: new Map(),
      readBuf: null,
      scratchCanvas: null,
      scratchCtx: null
    };

    const origGetContext = canvas.getContext.bind(canvas);
    canvas.getContext = function(kind, options) {
      let opts = options;
      if ((kind === "webgl" || kind === "webgl2") && forcePreserveDrawingBuffer) {
        opts = Object.assign({}, options || {}, { preserveDrawingBuffer: true });
      }
      const ctx = origGetContext(kind, opts);
      if (ctx && !state.kind) {
        state.kind = String(kind);
        state.context = ctx;
      }
      return ctx;
    };

    let mod;
    try {
      const linked = rewriteImports(script);
      moduleUrl = URL.createObjectURL(new Blob([linked], { type: "text/javascript" }));
      mod = await import(moduleUrl);
    } catch (err) {
      return sendNative(failObj(id, err, "load", 0));
    }

    if (typeof mod.default !== "function") {
      return sendNative(failObj(id, "The script must have an export default function setup(layer).", "load", 0));
    }

    sendNative({ id, type: "loaded" });

    try {
      const layer = Object.freeze({ canvas, width, height, pixelRatio, name: String(name || ""), models: frozenModels });
      const drawFn = await mod.default(layer);
      if (typeof drawFn !== "function") {
        throw new Error("setup(layer) must return the draw(frame) function.");
      }
      state.draw = drawFn;
    } catch (err) {
      stopTimers();
      return sendNative(failObj(id, err, "setup", 0));
    }

    stopTimers();
    mounted = state;
    const mountMs = realPerfNow() - t0;
    sendNative({ id, type: "done", ok: true, context: state.kind || "none", mountMs });
  }

  function isBufferEmpty(u8) {
    const words = new Uint32Array(u8.buffer, u8.byteOffset, u8.byteLength >> 2);
    for (let i = 0; i < words.length; i += 1) {
      if (words[i] !== 0) return false;
    }
    return true;
  }

  async function uploadFrameBytes(id, u8, width, height, flipY) {
    const resp = await realFetch(
      `kino-script://app/frame-out?id=${encodeURIComponent(id)}&w=${width}&h=${height}&flipY=${flipY ? 1 : 0}&token=${TOKEN}`,
      { method: "POST", body: u8 }
    );
    if (!resp.ok) {
      throw new Error(`frame-out HTTP ${resp.status}`);
    }
    return await resp.json();
  }

  // The pictures of the image and video inputs as ImageBitmaps, read again only when they change.
  async function readPictures(state, pictures) {
    const read = {};
    for (const { key, width, height, stamp } of pictures) {
      let kept = state.pictures.get(key);
      if (!kept || kept.stamp !== stamp || kept.bitmap.width === 0) {
        const answer = await realFetch(`kino-script://app/picture?key=${encodeURIComponent(key)}&token=${TOKEN}`);
        if (!answer.ok) throw new Error(`The picture of input "${key}" could not be read.`);
        const pixels = new Uint8ClampedArray(await answer.arrayBuffer());
        const bitmap = await createImageBitmap(new ImageData(pixels, width, height));
        if (kept) kept.bitmap.close();
        kept = { stamp, bitmap };
        state.pictures.set(key, kept);
      }
      read[key] = kept.bitmap;
    }
    return read;
  }

  async function handleDraw(msg) {
    const tTotal0 = realPerfNow();
    const { id, frame, readback = "auto" } = msg;
    const time = Number(frame && frame.time) || 0;
    const state = mounted;
    if (!state) {
      return sendNative(failObj(id, "No script is mounted.", "draw", time));
    }

    clock = time * 1000;
    restartRandom();

    let pictures;
    try {
      pictures = await readPictures(state, msg.pictures || []);
    } catch (err) {
      return sendNative(failObj(id, err, "draw", time));
    }
    const values = Object.assign({}, frame.values || {}, state.models, pictures);
    const given = Object.freeze(Object.assign({}, frame, {
      values: Object.freeze(values),
      pixelRatio: state.pixelRatio
    }));

    if (state.kind === "2d") {
      const ctx = state.context;
      if (typeof ctx.reset === "function") ctx.reset();
      else {
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.globalAlpha = 1;
        ctx.globalCompositeOperation = "source-over";
        ctx.beginPath();
      }
      ctx.clearRect(0, 0, state.canvas.width, state.canvas.height);
      ctx.setTransform(state.pixelRatio, 0, 0, state.pixelRatio, 0, 0);
    }

    const tDraw0 = realPerfNow();
    try {
      await state.draw(given);
    } catch (err) {
      stopTimers();
      return sendNative(failObj(id, err, "draw", time));
    }
    stopTimers();
    const drawJsMs = realPerfNow() - tDraw0;

    const w = state.pixelWidth;
    const h = state.pixelHeight;
    let mode = readback;
    if (mode === "auto") {
      mode = (state.kind === "webgl" || state.kind === "webgl2") ? "readPixels" : "drawImage2d";
    }

    if (mode === "takeSnapshot") {
      // Tell Swift to capture directly via WKWebView.takeSnapshot
      if (state.kind === "webgl" || state.kind === "webgl2") {
        state.context.flush();
      }
      // Wait one animation frame? No, rAF is overridden; flush + microtask is enough or native waits.
      sendNative({
        id,
        type: "readyForSnapshot",
        context: state.kind || "none",
        width: w,
        height: h,
        drawJsMs
      });
      return;
    }

    const tRead0 = realPerfNow();
    try {
      let rgbaBytes;
      let flipY = false;

      if (mode === "readPixels" && (state.kind === "webgl" || state.kind === "webgl2")) {
        const gl = state.context;
        const needed = w * h * 4;
        if (!state.readBuf || state.readBuf.length !== needed) {
          state.readBuf = new Uint8Array(needed);
        }
        gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, state.readBuf);
        rgbaBytes = state.readBuf;
        flipY = true;
      } else {
        // Canvas2D direct getImageData, OR WebGL2 -> 2D scratch drawImage + getImageData
        let reader;
        if (state.kind === "2d") {
          reader = state.context;
        } else {
          if (!state.scratchCanvas) {
            state.scratchCanvas = (typeof OffscreenCanvas === "function")
              ? new OffscreenCanvas(w, h)
              : document.createElement("canvas");
            state.scratchCanvas.width = w;
            state.scratchCanvas.height = h;
            state.scratchCtx = state.scratchCanvas.getContext("2d", { willReadFrequently: true });
          }
          state.scratchCtx.clearRect(0, 0, w, h);
          state.scratchCtx.drawImage(state.canvas, 0, 0, w, h);
          reader = state.scratchCtx;
        }
        const imgData = reader.getImageData(0, 0, w, h);
        rgbaBytes = new Uint8Array(imgData.data.buffer, imgData.data.byteOffset, imgData.data.byteLength);
        flipY = false;
      }

      const jsReadMs = realPerfNow() - tRead0;
      const empty = isBufferEmpty(rgbaBytes);

      const tUp0 = realPerfNow();
      const upResult = await uploadFrameBytes(id, rgbaBytes, w, h, flipY);
      const uploadMs = realPerfNow() - tUp0;

      sendNative({
        id,
        type: "done",
        ok: true,
        context: state.kind || "none",
        readback: mode,
        width: w,
        height: h,
        bytes: rgbaBytes.byteLength,
        empty,
        drawJsMs,
        jsReadMs,
        uploadMs,
        readbackMs: realPerfNow() - tRead0,
        totalJsMs: realPerfNow() - tTotal0,
        httpBodyUsed: upResult.httpBodyUsed
      });
    } catch (err) {
      sendNative(failObj(id, err, "draw", time));
    }
  }

  globalThis.__kinoReceive = function(msg) {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "mount") void handleMount(msg);
    else if (msg.type === "draw") void handleDraw(msg);
    else if (msg.type === "unmount") { unmount(); sendNative({ id: msg.id, type: "done", ok: true }); }
  };

  sendNative({ type: "ready" });
})();
</script>
</head>
<body></body>
</html>
"""
}

// MARK: - Custom URL Scheme Handler

final class KinoSchemeHandler: NSObject, WKURLSchemeHandler {
  let frameHtmlData: Data
  let libsDir: URL
  let frameToken: String
  let shmBuffer: SharedFrameBuffer
  var libCache: [String: Data] = [:]
  var blockedUrls: [String] = []
  var lastFrameWriteMs: Double = 0
  /// The pictures of the frame being drawn: key, size and the shared memory they are in.
  var pictures: [[String: Any]] = []
  var lastReceivedBytes: Int = 0

  init(frameHtml: String, libsDir: URL, frameToken: String, shmBuffer: SharedFrameBuffer) {
    self.frameHtmlData = Data(frameHtml.utf8)
    self.libsDir = libsDir
    self.frameToken = frameToken
    self.shmBuffer = shmBuffer
    super.init()
    preloadLibraries()
  }

  private func preloadLibraries() {
    let mapping: [(String, String, Bool, Bool)] = [
      ("/lib/three.js", "three.js", false, true),
      ("/lib/three.core.js", "three.core.js", false, false),
      ("/lib/gltf-loader.js", "gltf-loader.js", true, true),
      ("/utils/BufferGeometryUtils.js", "BufferGeometryUtils.js", true, false),
      ("/utils/SkeletonUtils.js", "SkeletonUtils.js", true, false),
      ("/lib/rive.js", "rive.js", false, true)
    ]
    for (route, filename, rewriteThree, required) in mapping {
      let fileUrl = libsDir.appendingPathComponent(filename)
      if var data = try? Data(contentsOf: fileUrl) {
        if rewriteThree, let text = String(data: data, encoding: .utf8) {
          // Rewrite bare `from "three"` or `from 'three'` to custom scheme URL
          let pattern = #"from\s*(["'])three\1"#
          if let regex = try? NSRegularExpression(pattern: pattern, options: []) {
            let range = NSRange(text.startIndex..<text.endIndex, in: text)
            let rewritten = regex.stringByReplacingMatches(
              in: text,
              options: [],
              range: range,
              withTemplate: "from\"kino-script://app/lib/three.js\""
            )
            data = Data(rewritten.utf8)
          }
        }
        libCache[route] = data
      } else if required {
        logErr("Warning: missing library \(fileUrl.path)")
      }
    }
  }

  /// What kino put in shared memory for the frame being drawn, copied out.
  private func readPicture(_ picture: [String: Any]) -> Data? {
    guard let name = picture["shm"] as? String,
          let width = picture["width"] as? Int, let height = picture["height"] as? Int,
          width > 0, height > 0, width <= 16384, height <= 16384 else { return nil }
    let count = width * height * 4
    let fd = darwin_shm_open(name, O_RDONLY, 0)
    guard fd >= 0 else { return nil }
    defer { close(fd) }
    var facts = stat()
    guard fstat(fd, &facts) == 0, facts.st_size >= off_t(count),
          let mapped = mmap(nil, count, PROT_READ, MAP_SHARED, fd, 0), mapped != MAP_FAILED else { return nil }
    defer { munmap(mapped, count) }
    return Data(bytes: mapped, count: count)
  }

  private func extractBody(from request: URLRequest) -> Data? {
    if let body = request.httpBody, !body.isEmpty {
      return body
    }
    if let stream = request.httpBodyStream {
      stream.open()
      defer { stream.close() }
      var result = Data()
      let chunkSize = 65536
      let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: chunkSize)
      defer { buffer.deallocate() }
      while stream.hasBytesAvailable {
        let count = stream.read(buffer, maxLength: chunkSize)
        if count > 0 {
          result.append(buffer, count: count)
        } else {
          break
        }
      }
      if !result.isEmpty {
        return result
      }
    }
    return nil
  }

  func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
    guard let url = urlSchemeTask.request.url else {
      urlSchemeTask.didFailWithError(NSError(domain: "kino.scheme", code: 400))
      return
    }

    let path = url.path
    let method = urlSchemeTask.request.httpMethod ?? "GET"

    if path == "/frame.html" && method == "GET" {
      respond(task: urlSchemeTask, url: url, status: 200, mime: "text/html; charset=utf-8", body: frameHtmlData, csp: FRAME_CSP)
      return
    }

    if method == "GET", let libData = libCache[path] {
      respond(task: urlSchemeTask, url: url, status: 200, mime: "text/javascript; charset=utf-8", body: libData, csp: nil)
      return
    }

    if path == "/picture" && method == "GET" {
      let asked = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
      let named = { (name: String) in asked.first(where: { $0.name == name })?.value }
      let picture = named("token") == frameToken ? pictures.first { $0["key"] as? String == named("key") } : nil
      guard let picture, let pixels = readPicture(picture) else {
        respond(task: urlSchemeTask, url: url, status: 404, mime: "text/plain", body: Data(), csp: nil)
        return
      }
      respond(task: urlSchemeTask, url: url, status: 200, mime: "application/octet-stream", body: pixels, csp: nil)
      return
    }

    if path == "/frame-out" && method == "POST" {
      let comps = URLComponents(url: url, resolvingAgainstBaseURL: false)
      let token = comps?.queryItems?.first(where: { $0.name == "token" })?.value
      guard token == frameToken else {
        respond(task: urlSchemeTask, url: url, status: 403, mime: "application/json", body: Data("{\"ok\":false}".utf8), csp: nil)
        return
      }
      let w = Int(comps?.queryItems?.first(where: { $0.name == "w" })?.value ?? "0") ?? 0
      let h = Int(comps?.queryItems?.first(where: { $0.name == "h" })?.value ?? "0") ?? 0
      let flipY = (comps?.queryItems?.first(where: { $0.name == "flipY" })?.value ?? "0") == "1"
      let expectedBytes = w * h * 4

      let t0 = nowMs()
      guard let body = extractBody(from: urlSchemeTask.request) else {
        let errJson = Data("{\"ok\":false,\"error\":\"empty httpBody\",\"httpBodyUsed\":false}".utf8)
        respond(task: urlSchemeTask, url: url, status: 400, mime: "application/json", body: errJson, csp: nil)
        return
      }

      guard body.count == expectedBytes, expectedBytes > 0 else {
        let errJson = Data("{\"ok\":false,\"error\":\"size mismatch: got \(body.count) expected \(expectedBytes)\",\"httpBodyUsed\":true}".utf8)
        respond(task: urlSchemeTask, url: url, status: 400, mime: "application/json", body: errJson, csp: nil)
        return
      }

      do {
        let dst = try shmBuffer.ensureCapacity(expectedBytes)
        let rowBytes = w * 4
        body.withUnsafeBytes { rawBuf in
          guard let srcBase = rawBuf.baseAddress else { return }
          if flipY {
            for y in 0..<h {
              let srcRow = srcBase.advanced(by: (h - 1 - y) * rowBytes)
              let dstRow = dst.advanced(by: y * rowBytes)
              memcpy(dstRow, srcRow, rowBytes)
            }
          } else {
            memcpy(dst, srcBase, expectedBytes)
          }
        }
        lastReceivedBytes = expectedBytes
        lastFrameWriteMs = nowMs() - t0
        let okJson = Data("{\"ok\":true,\"httpBodyUsed\":true,\"shmWriteMs\":\(lastFrameWriteMs)}".utf8)
        respond(task: urlSchemeTask, url: url, status: 200, mime: "application/json", body: okJson, csp: nil)
      } catch {
        let errJson = Data("{\"ok\":false,\"error\":\"shm error\"}".utf8)
        respond(task: urlSchemeTask, url: url, status: 500, mime: "application/json", body: errJson, csp: nil)
      }
      return
    }

    blockedUrls.append(url.absoluteString)
    respond(task: urlSchemeTask, url: url, status: 404, mime: "text/plain", body: Data("Not found".utf8), csp: nil)
  }

  func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {
    // Nothing async to cancel
  }

  private func respond(task: WKURLSchemeTask, url: URL, status: Int, mime: String, body: Data, csp: String?) {
    var headers: [String: String] = [
      "Content-Type": mime,
      "Content-Length": String(body.count),
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff"
    ]
    if let csp = csp {
      headers["Content-Security-Policy"] = csp
    }
    let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
    task.didReceive(response)
    task.didReceive(body)
    task.didFinish()
  }
}

// MARK: - Main Script Host Controller

final class ScriptHostController: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
  let libsDir: URL
  let policyName: String
  let shmBuffer: SharedFrameBuffer
  let frameToken: String

  var window: NSWindow!
  var webView: WKWebView!
  var schemeHandler: KinoSchemeHandler!

  var isReady = false
  var announcedReady = false
  var pendingQueue: [[String: Any]] = []
  var activeRequest: [String: Any]? = nil
  var activePhase: String = "load"
  var activeTime: Double = 0
  var activeStartMs: Double = 0
  var watchdogTimer: DispatchSourceTimer? = nil

  init(libsDir: URL, policyName: String) {
    self.libsDir = libsDir
    self.policyName = policyName
    self.shmBuffer = SharedFrameBuffer(name: "/kino_sh_\(getpid())")
    self.frameToken = UUID().uuidString.replacingOccurrences(of: "-", with: "")
    super.init()

    setupWindow()
    createWebView()
  }

  private func setupWindow() {
    // Offscreen hidden borderless window: never shown, never receives focus, never in Mission Control.
    window = NSWindow(
      contentRect: NSRect(x: -10000, y: -10000, width: 1280, height: 720),
      styleMask: [.borderless],
      backing: .buffered,
      defer: false
    )
    window.isReleasedWhenClosed = false
    window.isOpaque = false
    window.backgroundColor = .clear
    window.alphaValue = 0.0
    window.ignoresMouseEvents = true
    window.collectionBehavior = [.transient, .ignoresCycle, .stationary]
    window.orderOut(nil)
  }

  private func createWebView() {
    isReady = false
    let config = WKWebViewConfiguration()
    config.websiteDataStore = WKWebsiteDataStore.nonPersistent()
    config.preferences.javaScriptCanOpenWindowsAutomatically = false

    let controller = WKUserContentController()
    controller.add(self, name: "kino")
    config.userContentController = controller

    let html = buildFrameHtml(frameToken: frameToken)
    schemeHandler = KinoSchemeHandler(
      frameHtml: html,
      libsDir: libsDir,
      frameToken: frameToken,
      shmBuffer: shmBuffer
    )
    config.setURLSchemeHandler(schemeHandler, forURLScheme: "kino-script")

    let wv = WKWebView(frame: NSRect(x: 0, y: 0, width: 1280, height: 720), configuration: config)
    wv.navigationDelegate = self
    wv.uiDelegate = self
    wv.setValue(false, forKey: "drawsBackground")

    window.contentView = wv
    self.webView = wv

    let url = URL(string: "kino-script://app/frame.html")!
    wv.load(URLRequest(url: url))
  }

  private func webContentPid() -> Int32 {
    guard let wv = webView else { return -1 }
    let pidSel = NSSelectorFromString("_webProcessIdentifier")
    if wv.responds(to: pidSel), let val = wv.value(forKey: "_webProcessIdentifier") as? Int32 {
      return val
    }
    return -1
  }

  private func destroyWebViewAndKillProcess() -> (killedPid: Int32, method: String) {
    guard let wv = webView else { return (-1, "none") }
    let oldPid = webContentPid()
    wv.stopLoading()
    wv.navigationDelegate = nil
    wv.uiDelegate = nil
    wv.configuration.userContentController.removeScriptMessageHandler(forName: "kino")
    wv.removeFromSuperview()
    window.contentView = nil

    // Terminate the stuck WebContent XPC process immediately so it cannot burn CPU.
    var method = "dealloc-only"
    let closeSel = NSSelectorFromString("_close")
    if wv.responds(to: closeSel) {
      wv.perform(closeSel)
    }
    if oldPid > 0 && kill(oldPid, SIGKILL) == 0 {
      method = "sigkill-pid"
    } else {
      let killSel = NSSelectorFromString("_killWebContentProcess")
      let termSel = NSSelectorFromString("_terminateWebContentProcess")
      if wv.responds(to: killSel) {
        wv.perform(killSel)
        method = "_killWebContentProcess"
      } else if wv.responds(to: termSel) {
        wv.perform(termSel)
        method = "_terminateWebContentProcess"
      }
    }

    self.webView = nil
    self.schemeHandler = nil
    self.isReady = false
    return (oldPid, method)
  }

  func enqueueRequest(_ req: [String: Any]) {
    if let type = req["type"] as? String, type == "shutdown" {
      cancelWatchdog()
      _ = destroyWebViewAndKillProcess()
      shmBuffer.release()
      let id = req["id"] ?? 0
      writeJsonLine(["id": id, "ok": true])
      DispatchQueue.main.async {
        NSApplication.shared.terminate(nil)
      }
      return
    }

    pendingQueue.append(req)
    drainQueue()
  }

  private func drainQueue() {
    guard activeRequest == nil, isReady, !pendingQueue.isEmpty else { return }
    let req = pendingQueue.removeFirst()
    startRequest(req)
  }

  private func startRequest(_ req: [String: Any]) {
    activeRequest = req
    activeStartMs = nowMs()
    let id = req["id"] as? Int ?? 0
    let type = req["type"] as? String ?? ""

    if type == "mount" {
      activePhase = "load"
      activeTime = 0
      let width = req["width"] as? Double ?? 1280
      let height = req["height"] as? Double ?? 720
      let pixelRatio = req["pixelRatio"] as? Double ?? 1
      let pw = max(1, Int(round(width * pixelRatio)))
      let ph = max(1, Int(round(height * pixelRatio)))
      window.setFrame(NSRect(x: -10000, y: -10000, width: pw, height: ph), display: false)
      webView.frame = NSRect(x: 0, y: 0, width: pw, height: ph)

      let timeoutMs = req["setupMs"] as? Int ?? 5000
      armWatchdog(id: id, timeoutMs: timeoutMs)
    } else if type == "draw" {
      activePhase = "draw"
      if let frame = req["frame"] as? [String: Any], let t = frame["time"] as? Double {
        activeTime = t
      } else {
        activeTime = 0
      }
      let timeoutMs = req["drawMs"] as? Int ?? 2000
      armWatchdog(id: id, timeoutMs: timeoutMs)
    } else {
      finishActive(["id": id, "ok": false, "message": "Unknown request type: \(type)"])
      return
    }

    // The page asks for its pictures by key: where they are is not its business.
    var told = req
    let pictures = req["pictures"] as? [[String: Any]] ?? []
    schemeHandler?.pictures = pictures
    told["pictures"] = pictures.map { $0.filter { $0.key != "shm" } }

    guard let jsonData = try? JSONSerialization.data(withJSONObject: told, options: []),
          let jsonStr = String(data: jsonData, encoding: .utf8) else {
      finishActive(["id": id, "ok": false, "message": "Failed to serialize request"])
      return
    }

    webView.evaluateJavaScript("window.__kinoReceive(\(jsonStr));") { [weak self] _, error in
      if let error = error {
        // Ignore if watchdog already fired or request already completed
        guard let self = self, (self.activeRequest?["id"] as? Int) == id else { return }
        logErr("evaluateJavaScript error: \(error.localizedDescription)")
      }
    }
  }

  private func armWatchdog(id: Int, timeoutMs: Int) {
    cancelWatchdog()
    let timer = DispatchSource.makeTimerSource(queue: .main)
    timer.schedule(deadline: .now() + .milliseconds(timeoutMs))
    timer.setEventHandler { [weak self] in
      guard let self = self, (self.activeRequest?["id"] as? Int) == id else { return }
      let elapsed = nowMs() - self.activeStartMs
      let phase = self.activePhase
      let time = self.activeTime
      let msg = String(format: "script took too long at %.2f s", time)

      self.cancelWatchdog()
      self.activeRequest = nil

      // Tear down the hung WebView and spawn a fresh one so subsequent requests succeed
      let (killedPid, killMethod) = self.destroyWebViewAndKillProcess()
      writeJsonLine([
        "id": id,
        "ok": false,
        "message": msg,
        "phase": phase,
        "time": time,
        "tooLong": true,
        "reset": true,
        "elapsedMs": elapsed,
        "killedPid": killedPid,
        "killMethod": killMethod
      ])
      self.createWebView()
    }
    timer.resume()
    watchdogTimer = timer
  }

  private func cancelWatchdog() {
    watchdogTimer?.cancel()
    watchdogTimer = nil
  }

  private func finishActive(_ reply: [String: Any]) {
    cancelWatchdog()
    activeRequest = nil
    writeJsonLine(reply)
    drainQueue()
  }

  // MARK: - WKScriptMessageHandler

  func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
    guard let body = message.body as? [String: Any],
          let type = body["type"] as? String else {
      return
    }

    if type == "ready" {
      isReady = true
      if !announcedReady {
        announcedReady = true
        let coldMs = nowMs() - processStartMs
        writeJsonLine([
          "type": "ready",
          "coldStartMs": coldMs,
          "policy": policyName,
          "shm": shmBuffer.name,
          "pid": getpid(),
          "webContentPid": webContentPid()
        ])
      }
      drainQueue()
      return
    }

    guard let active = activeRequest,
          let activeId = active["id"] as? Int,
          let msgId = body["id"] as? Int,
          msgId == activeId else {
      return
    }

    if type == "loaded" {
      if activePhase == "load" { activePhase = "setup" }
      return
    }

    if type == "readyForSnapshot" {
      let width = body["width"] as? Int ?? 1280
      let height = body["height"] as? Int ?? 720
      let contextKind = body["context"] as? String ?? "none"
      let drawJsMs = body["drawJsMs"] as? Double ?? 0
      captureSnapshot(id: activeId, width: width, height: height, contextKind: contextKind, drawJsMs: drawJsMs)
      return
    }

    if type == "done" {
      let totalMs = nowMs() - activeStartMs
      var out = body
      out.removeValue(forKey: "type")
      out["totalMs"] = totalMs
      if (out["ok"] as? Bool) == true && (active["type"] as? String) == "draw" {
        out["shm"] = shmBuffer.name
        out["shmWriteMs"] = schemeHandler?.lastFrameWriteMs ?? 0
      }
      finishActive(out)
    }
  }

  private func captureSnapshot(id: Int, width: Int, height: Int, contextKind: String, drawJsMs: Double) {
    let tSnap0 = nowMs()
    let snapConfig = WKSnapshotConfiguration()
    snapConfig.rect = CGRect(x: 0, y: 0, width: width, height: height)
    snapConfig.snapshotWidth = NSNumber(value: width)
    snapConfig.afterScreenUpdates = true

    webView.takeSnapshot(with: snapConfig) { [weak self] image, error in
      guard let self = self, (self.activeRequest?["id"] as? Int) == id else { return }
      if let error = error {
        self.finishActive([
          "id": id,
          "ok": false,
          "message": "takeSnapshot failed: \(error.localizedDescription)",
          "phase": "draw",
          "time": self.activeTime
        ])
        return
      }
      guard let nsImage = image,
            let cgImage = nsImage.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
        self.finishActive([
          "id": id,
          "ok": false,
          "message": "takeSnapshot returned nil CGImage",
          "phase": "draw",
          "time": self.activeTime
        ])
        return
      }

      let expectedBytes = width * height * 4
      do {
        let dst = try self.shmBuffer.ensureCapacity(expectedBytes)
        memset(dst, 0, expectedBytes)
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
        let bitmapInfo = CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
        guard let ctx = CGContext(
          data: dst,
          width: width,
          height: height,
          bitsPerComponent: 8,
          bytesPerRow: width * 4,
          space: colorSpace,
          bitmapInfo: bitmapInfo
        ) else {
          self.finishActive(["id": id, "ok": false, "message": "CGContext creation failed", "phase": "draw", "time": self.activeTime])
          return
        }
        ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))

        // Check if empty (all zero 32-bit words)
        let words = dst.assumingMemoryBound(to: UInt32.self)
        let count = width * height
        var empty = true
        for i in 0..<count {
          if words[i] != 0 {
            empty = false
            break
          }
        }

        let readbackMs = nowMs() - tSnap0
        let totalMs = nowMs() - self.activeStartMs
        self.finishActive([
          "id": id,
          "ok": true,
          "context": contextKind,
          "readback": "takeSnapshot",
          "shm": self.shmBuffer.name,
          "width": width,
          "height": height,
          "bytes": expectedBytes,
          "empty": empty,
          "drawJsMs": drawJsMs,
          "readbackMs": readbackMs,
          "totalMs": totalMs
        ])
      } catch {
        self.finishActive(["id": id, "ok": false, "message": "shm failed: \(error.localizedDescription)", "phase": "draw", "time": self.activeTime])
      }
    }
  }

  // MARK: - WKNavigationDelegate (Strict Isolation)

  func webView(
    _ webView: WKWebView,
    decidePolicyFor navigationAction: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    if let url = navigationAction.request.url,
       url.absoluteString == "kino-script://app/frame.html",
       !isReady {
      decisionHandler(.allow)
      return
    }
    decisionHandler(.cancel)
  }

  func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
    if let active = activeRequest, let id = active["id"] as? Int {
      let phase = activePhase
      let time = activeTime
      cancelWatchdog()
      activeRequest = nil
      _ = destroyWebViewAndKillProcess()
      writeJsonLine([
        "id": id,
        "ok": false,
        "message": "WebContent process terminated",
        "phase": phase,
        "time": time,
        "reset": true
      ])
      createWebView()
    }
  }

  // MARK: - WKUIDelegate (Deny Popups)

  func webView(
    _ webView: WKWebView,
    createWebViewWith configuration: WKWebViewConfiguration,
    for navigationAction: WKNavigationAction,
    windowFeatures: WKWindowFeatures
  ) -> WKWebView? {
    return nil
  }
}

// MARK: - Entry Point

var libsDirPath = ".local/script-libraries"
var policyName = "prohibited"

let args = CommandLine.arguments
var i = 1
while i < args.count {
  if args[i] == "--libs-dir", i + 1 < args.count {
    libsDirPath = args[i + 1]
    i += 2
  } else if args[i] == "--policy", i + 1 < args.count {
    policyName = args[i + 1]
    i += 2
  } else {
    i += 1
  }
}

let app = NSApplication.shared
if policyName == "accessory" {
  app.setActivationPolicy(.accessory)
} else {
  app.setActivationPolicy(.prohibited)
}

let hostController = ScriptHostController(
  libsDir: URL(fileURLWithPath: libsDirPath),
  policyName: policyName
)

// Clean up shm on SIGTERM / SIGINT
signal(SIGTERM) { _ in
  hostController.shmBuffer.release()
  _exit(0)
}
signal(SIGINT) { _ in
  hostController.shmBuffer.release()
  _exit(0)
}

// Background stdin JSON-line reader
DispatchQueue.global(qos: .userInitiated).async {
  let stdinHandle = FileHandle.standardInput
  var buffer = Data()
  while true {
    let chunk = stdinHandle.availableData
    if chunk.isEmpty {
      // EOF
      DispatchQueue.main.async {
        hostController.shmBuffer.release()
        NSApplication.shared.terminate(nil)
      }
      break
    }
    buffer.append(chunk)
    // A line holds a script's recordings, tens of megabytes in small chunks: looking through all of
    // it again for every chunk took over 30 s.
    if chunk.firstIndex(of: 0x0A) == nil { continue }
    while let nlIndex = buffer.firstIndex(of: 0x0A) {
      let lineData = buffer.subdata(in: 0..<nlIndex)
      buffer.removeSubrange(0...nlIndex)
      if lineData.isEmpty { continue }
      if let obj = try? JSONSerialization.jsonObject(with: lineData, options: []) as? [String: Any] {
        DispatchQueue.main.async {
          hostController.enqueueRequest(obj)
        }
      } else {
        logErr("Invalid JSON line on stdin")
      }
    }
  }
}

app.run()
