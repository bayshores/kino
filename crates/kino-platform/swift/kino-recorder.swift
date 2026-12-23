// kino-recorder: records a display, a window or an area of the screen for kino, with the pointer
// and the clicks kept apart from the picture so kino can redraw them (backend/recorder/recorder.mjs).
//
//   kino-recorder serve                        JSON lines on stdin and stdout (kino uses this)
//   kino-recorder schema                       every method, its fields and what it does
//   kino-recorder call <method> '<json>'       one call from a shell; "record" runs until a stop rule
//   kino-recorder --version
//
// A recording is a folder: screen.mp4 (fragmented every 2 s, so a crash keeps all but the last
// fragment), recording.json, events.jsonl (pointer, clicks, keys, marks, caret) and cursors/.
// Times are video seconds (pauses cut out); points are from the captured region's top-left.
// The picture is captured with ScreenCaptureKit without the pointer; the pointer is sampled
// every display frame and each pointer image is saved once. Clicks and keys come from a
// listen-only event tap, which also tells a program's posted events (an agent) from hardware
// ones (a person). Without that permission clicks are seen by polling (source "unknown").
// With pointer "given" none of that runs: the program that drives the window tells what its own
// pointer did (kino's browser, which never touches the real one).
// While watch is on, a small copy of the picture also goes to shared memory, so kino can show it.
import AppKit
import ApplicationServices
import AVFoundation
import CoreMedia
import Foundation
import os
import ScreenCaptureKit
import VideoToolbox

let VERSION = "kino-recorder 1"

// MARK: - Output

// JSON text with keys sorted and numbers at most 3 decimals (JSONSerialization prints 0.1 as
// 0.10000000000000001, which would triple the size of events.jsonl).
func jsonText(_ value: Any) -> String {
  switch value {
  case let text as String:
    var out = "\""
    for scalar in text.unicodeScalars {
      switch scalar {
      case "\"": out += "\\\""
      case "\\": out += "\\\\"
      case "\n": out += "\\n"
      case "\r": out += "\\r"
      case "\t": out += "\\t"
      default: out += scalar.value < 0x20 ? String(format: "\\u%04x", scalar.value) : String(scalar)
      }
    }
    return out + "\""
  case let number as NSNumber:
    if CFGetTypeID(number) == CFBooleanGetTypeID() { return number.boolValue ? "true" : "false" }
    let double = number.doubleValue
    guard double.isFinite else { return "null" }
    if double == double.rounded(), abs(double) < 1e15 { return String(Int64(double)) }
    var text = String(format: "%.3f", double)
    while text.hasSuffix("0") { text.removeLast() }
    return text
  case let list as [Any]: return "[" + list.map(jsonText).joined(separator: ",") + "]"
  case let object as [String: Any]: return "{" + object.keys.sorted().map { jsonText($0) + ":" + jsonText(object[$0]!) }.joined(separator: ",") + "}"
  default: return "null"
  }
}

let outputLock = NSLock()
func writeLine(_ object: [String: Any]) {
  let data = Data((jsonText(object) + "\n").utf8)
  outputLock.withLock { FileHandle.standardOutput.write(data) }
}

/// Whether the login window covers this Mac. Its windows then send no new pictures, and a recording
/// would hold its last one to the end.
func screenLocked() -> Bool {
  let session = CGSessionCopyCurrentDictionary() as? [String: Any]
  return (session?["CGSSessionScreenIsLocked"] as? NSNumber)?.boolValue ?? false
}

struct RecorderError: Error {
  let code: String
  let message: String
}

func round2(_ value: Double) -> Double { (value * 100).rounded() / 100 }
func round1(_ value: Double) -> Double { (value * 10).rounded() / 10 }
func round3(_ value: Double) -> Double { (value * 1000).rounded() / 1000 }

// MARK: - Permissions

func permissions() -> [String: Any] {
  ["screen": CGPreflightScreenCaptureAccess(), "accessibility": AXIsProcessTrusted(), "inputMonitoring": CGPreflightListenEventAccess()]
}

func requestPermissions(_ params: [String: Any]) -> [String: Any] {
  let wanted = (params["permissions"] as? [String]) ?? ["screen"]
  if wanted.contains("screen") && !CGPreflightScreenCaptureAccess() { _ = CGRequestScreenCaptureAccess() }
  if wanted.contains("inputMonitoring") && !CGPreflightListenEventAccess() { _ = CGRequestListenEventAccess() }
  if wanted.contains("accessibility") && !AXIsProcessTrusted() {
    _ = AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary)
  }
  return permissions()
}

// MARK: - Screens and windows

func shareableContent() async throws -> SCShareableContent {
  guard CGPreflightScreenCaptureAccess() else {
    throw RecorderError(code: "permission", message: "kino needs Screen Recording permission: System Settings > Privacy & Security > Screen Recording, turn kino on, then try again.")
  }
  return try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
}

func pixelsPerPoint(_ displayID: CGDirectDisplayID) -> Double {
  guard let mode = CGDisplayCopyDisplayMode(displayID), mode.width > 0 else { return 1 }
  return Double(mode.pixelWidth) / Double(mode.width)
}

func refreshRate(_ displayID: CGDirectDisplayID) -> Double {
  let rate = CGDisplayCopyDisplayMode(displayID)?.refreshRate ?? 0
  return rate > 1 ? rate : 60
}

func describe(display: SCDisplay) -> [String: Any] {
  ["id": Int(display.displayID), "x": display.frame.origin.x, "y": display.frame.origin.y, "width": display.width, "height": display.height,
   "scale": pixelsPerPoint(display.displayID), "main": CGDisplayIsMain(display.displayID) != 0, "fps": refreshRate(display.displayID)]
}

func listDisplays() async throws -> [String: Any] {
  let content = try await shareableContent()
  return ["displays": content.displays.map(describe(display:))]
}

// The windows a person would pick from, or the one window asked for by id, whatever it is.
func usableWindows(_ content: SCShareableContent, id: Int? = nil) -> [SCWindow] {
  if let id { return content.windows.filter { Int($0.windowID) == id } }
  return content.windows.filter { $0.windowLayer == 0 && $0.frame.width >= 50 && $0.frame.height >= 50 && $0.owningApplication != nil }
}

func describe(window: SCWindow) -> [String: Any] {
  let app = window.owningApplication
  var title = window.title ?? ""
  if title.count > 80 { title = String(title.prefix(79)) + "…" }
  return ["id": Int(window.windowID), "app": app?.applicationName ?? "", "bundleId": app?.bundleIdentifier ?? "", "title": title,
          "x": window.frame.origin.x, "y": window.frame.origin.y, "width": window.frame.width, "height": window.frame.height, "onScreen": window.isOnScreen]
}

func listWindows(_ params: [String: Any]) async throws -> [String: Any] {
  let content = try await shareableContent()
  let id = params["window"] as? Int
  var windows = usableWindows(content, id: id)
  if let app = params["app"] as? String, !app.isEmpty {
    let wanted = app.lowercased()
    windows = windows.filter { ($0.owningApplication?.bundleIdentifier.lowercased() == wanted) || ($0.owningApplication?.applicationName.lowercased() == wanted) }
  }
  if id == nil, params["all"] as? Bool != true { windows = windows.filter { $0.isOnScreen } }
  return ["windows": windows.prefix(60).map(describe(window:))]
}

// MARK: - Cursor images

// The pointer's outline on a 16x16 grid over its visible pixels, and its hotspot as a share of
// that box, so a large (accessibility size) pointer with padding matches the standard one.
let GRID = 16
func outline(_ cursor: NSCursor) -> (cells: [Bool], hot: CGPoint) {
  let size = cursor.image.size
  guard size.width > 0, size.height > 0, let cg = cursor.image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return ([], .zero) }
  let width = cg.width, height = cg.height
  var alpha = [UInt8](repeating: 0, count: width * height)
  let drawn = alpha.withUnsafeMutableBytes { bytes -> Bool in
    guard let context = CGContext(data: bytes.baseAddress, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.alphaOnly.rawValue) else { return false }
    context.draw(cg, in: CGRect(x: 0, y: 0, width: width, height: height))
    return true
  }
  guard drawn else { return ([], .zero) }
  // Rows run top to bottom in the buffer. Shadows are soft, so only strong pixels count.
  var minX = width, minY = height, maxX = -1, maxY = -1
  for y in 0..<height { for x in 0..<width where alpha[y * width + x] > 200 { minX = min(minX, x); maxX = max(maxX, x); minY = min(minY, y); maxY = max(maxY, y) } }
  guard maxX >= minX, maxY >= minY else { return ([], .zero) }
  let boxW = Double(maxX - minX + 1), boxH = Double(maxY - minY + 1)
  var cells = [Bool](repeating: false, count: GRID * GRID)
  for gy in 0..<GRID { for gx in 0..<GRID {
    let x = minX + Int((Double(gx) + 0.5) * boxW / Double(GRID)), y = minY + Int((Double(gy) + 0.5) * boxH / Double(GRID))
    cells[gy * GRID + gx] = alpha[min(height - 1, y) * width + min(width - 1, x)] > 200
  } }
  let perPoint = Double(width) / size.width
  let hot = CGPoint(x: (cursor.hotSpot.x * perPoint - Double(minX)) / boxW, y: (cursor.hotSpot.y * perPoint - Double(minY)) / boxH)
  return (cells, hot)
}

func overlap(_ a: [Bool], _ b: [Bool]) -> Double {
  guard a.count == b.count, !a.isEmpty else { return 0 }
  let both = zip(a, b).filter { $0 && $1 }.count, either = zip(a, b).filter { $0 || $1 }.count
  return either == 0 ? 0 : Double(both) / Double(either)
}

final class CursorBook {
  var ids: [Int: String] = [:]
  var entries: [String: [String: Any]] = [:]
  let folder: URL
  // Measured on first use, on the main thread like every pointer read.
  lazy var known: [(outline: [Bool], hot: CGPoint, shape: String)] = {
    let named: [(NSCursor, String)] = [
      (.arrow, "arrow"), (.pointingHand, "pointer"), (.iBeam, "text"), (.crosshair, "crosshair"), (.openHand, "grab"),
      (.closedHand, "grabbing"), (.operationNotAllowed, "notAllowed"), (.resizeLeftRight, "resize"), (.resizeUpDown, "resize"),
      (.resizeLeft, "resize"), (.resizeRight, "resize"), (.resizeUp, "resize"), (.resizeDown, "resize"), (.iBeamCursorForVerticalLayout, "text"),
    ]
    return named.map { cursor, shape in let found = outline(cursor); return (found.cells, found.hot, shape) }
  }()

  init(folder: URL) { self.folder = folder }

  func scores(_ cursor: NSCursor) -> [(Double, String)] {
    let (mine, hot) = outline(cursor)
    return known.map { entry in (overlap(mine, entry.outline) - 0.3 * hypot(hot.x - entry.hot.x, hot.y - entry.hot.y), entry.shape) }
      .sorted { $0.0 > $1.0 }
  }

  // The standard shape whose outline and hotspot are nearest, or other.
  func shape(of cursor: NSCursor) -> String {
    guard let best = scores(cursor).first, best.0 >= 0.55 else { return "other" }
    return best.1
  }

  static func fingerprint(_ cursor: NSCursor) -> Int {
    var hasher = Hasher()
    hasher.combine(cursor.image.tiffRepresentation ?? Data())
    hasher.combine(Int(cursor.hotSpot.x * 10))
    hasher.combine(Int(cursor.hotSpot.y * 10))
    return hasher.finalize()
  }

  /// The id of the system's current pointer image, saving the image the first time it is seen.
  func current() -> String? {
    guard let cursor = NSCursor.currentSystem else { return nil }
    let key = CursorBook.fingerprint(cursor)
    if let id = ids[key] { return id }
    let id = "c\(ids.count + 1)"
    ids[key] = id
    let image = cursor.image
    let best = image.representations.max { $0.pixelsWide < $1.pixelsWide }
    var file: String? = nil
    if let best, let cg = best.cgImage(forProposedRect: nil, context: nil, hints: nil) {
      let rep = NSBitmapImageRep(cgImage: cg)
      if let png = rep.representation(using: .png, properties: [:]) {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let url = folder.appendingPathComponent("\(id).png")
        if (try? png.write(to: url)) != nil { file = "cursors/\(id).png" }
      }
    }
    var entry: [String: Any] = ["hotspot": [round1(cursor.hotSpot.x), round1(cursor.hotSpot.y)], "size": [round1(image.size.width), round1(image.size.height)], "shape": shape(of: cursor)]
    if let file { entry["file"] = file }
    entries[id] = entry
    return id
  }
}

// MARK: - Keys

func keyKind(_ event: CGEvent) -> (kind: String, mods: [String], shortcut: Bool) {
  let flags = event.flags
  var mods: [String] = []
  if flags.contains(.maskCommand) { mods.append("cmd") }
  if flags.contains(.maskControl) { mods.append("ctrl") }
  if flags.contains(.maskAlternate) { mods.append("alt") }
  if flags.contains(.maskShift) { mods.append("shift") }
  let shortcut = flags.contains(.maskCommand) || flags.contains(.maskControl)
  let code = event.getIntegerValueField(.keyboardEventKeycode)
  let named: [Int64: String] = [36: "enter", 76: "enter", 48: "tab", 49: "space", 51: "delete", 117: "delete", 53: "escape", 123: "arrow", 124: "arrow", 125: "arrow", 126: "arrow"]
  if let name = named[code] { return (name, mods, shortcut) }
  let text = NSEvent(cgEvent: event)?.charactersIgnoringModifiers ?? ""
  guard let scalar = text.unicodeScalars.first else { return ("other", mods, shortcut) }
  if CharacterSet.letters.contains(scalar) { return ("letter", mods, shortcut) }
  if CharacterSet.decimalDigits.contains(scalar) { return ("digit", mods, shortcut) }
  if CharacterSet.punctuationCharacters.contains(scalar) || CharacterSet.symbols.contains(scalar) { return ("punctuation", mods, shortcut) }
  return ("other", mods, shortcut)
}

// MARK: - Given pointer

enum PointerSource: String { case real, given }

/// One thing the driving program says its pointer or keyboard did, checked: its time on the host
/// clock and the fields events.jsonl keeps.
struct GivenEvent {
  enum Kind: String { case move, down, up, scroll, key }
  // The names keyKind gives. A key's text is taken only for a shortcut, never for typing.
  static let keyKinds: Set<String> = ["letter", "digit", "punctuation", "enter", "tab", "space", "delete", "escape", "arrow", "other"]
  static let most = 10_000

  let kind: Kind
  let at: CMTime
  let fields: [String: Any]

  static func list(_ value: Any?, now: CMTime = hostNow()) throws -> [GivenEvent] {
    guard let raw = value as? [Any], raw.count <= most else {
      throw RecorderError(code: "events", message: "pointer needs events: a list of at most \(most).")
    }
    return try raw.enumerated().map { try GivenEvent($1, number: $0 + 1, now: now) }
  }

  init(_ value: Any, number: Int, now: CMTime) throws {
    func refuse(_ why: String) -> RecorderError { RecorderError(code: "events", message: "Pointer event \(number): \(why). None of these events was kept.") }
    guard let event = value as? [String: Any] else { throw refuse("it must be an object") }
    func amount(_ key: String, _ missing: Double? = nil, _ range: ClosedRange<Double> = -100_000...100_000) throws -> Double {
      if event[key] == nil, let missing { return missing }
      guard let found = event[key] as? NSNumber, CFGetTypeID(found) != CFBooleanGetTypeID(), range.contains(found.doubleValue) else {
        throw refuse("\(key) must be a number from \(Int(range.lowerBound)) to \(Int(range.upperBound))")
      }
      return found.doubleValue
    }
    func button() throws -> String {
      let name = event["button"] ?? "left"
      guard let name = name as? String, ["left", "right", "other"].contains(name) else { throw refuse("button must be left, right or other") }
      return name
    }
    guard let kind = (event["type"] as? String).flatMap(Kind.init(rawValue:)) else { throw refuse("type must be move, down, up, scroll or key") }
    // A time that has not come yet is from another clock.
    let seconds = try amount("t", nil, 0...(now.seconds + 0.1))
    var fields: [String: Any] = kind == .move ? [:] : ["source": "agent"]
    if kind != .key {
      fields["x"] = round1(try amount("x"))
      fields["y"] = round1(try amount("y"))
    }
    switch kind {
    case .move: break
    case .down:
      fields["button"] = try button()
      fields["clicks"] = Int(try amount("clicks", 1, 1...10))
    case .up: fields["button"] = try button()
    case .scroll:
      fields["dx"] = try amount("dx", 0).rounded()
      fields["dy"] = try amount("dy", 0).rounded()
    case .key:
      let given = event["mods"] ?? [String]()
      guard let mods = given as? [String], Set(mods).isSubset(of: ["cmd", "ctrl", "alt", "shift"]) else { throw refuse("mods must be a list of cmd, ctrl, alt and shift") }
      let shortcut = mods.contains("cmd") || mods.contains("ctrl")
      guard let key = event["key"] as? String, GivenEvent.keyKinds.contains(key) || (shortcut && key.count == 1) else {
        throw refuse("key must be a kind (\(GivenEvent.keyKinds.sorted().joined(separator: ", "))), or one character with cmd or ctrl")
      }
      fields["key"] = key.lowercased()
      fields["shortcut"] = shortcut
      if !mods.isEmpty { fields["mods"] = mods }
    }
    self.kind = kind
    at = CMTime(seconds: seconds, preferredTimescale: 1_000_000_000)
    self.fields = fields
  }
}

/// Every pixel is black. It stops at the first one that is not, so a normal picture costs nothing.
func isBlack(_ picture: CVPixelBuffer) -> Bool {
  CVPixelBufferLockBaseAddress(picture, .readOnly)
  defer { CVPixelBufferUnlockBaseAddress(picture, .readOnly) }
  guard let light = CVPixelBufferGetBaseAddressOfPlane(picture, 0) else { return false }
  let row = CVPixelBufferGetBytesPerRowOfPlane(picture, 0), width = CVPixelBufferGetWidthOfPlane(picture, 0)
  let black = [UInt8](repeating: 16, count: width)
  return (0..<CVPixelBufferGetHeightOfPlane(picture, 0)).allSatisfy { memcmp(light + $0 * row, black, width) == 0 }
}

// MARK: - Live picture

// The C function shm_open takes a changing number of arguments, which Swift cannot call. This is
// the same system call with a fixed number of them.
@_silgen_name("__shm_open")
func darwinShmOpen(_ name: UnsafePointer<CChar>, _ flags: Int32, _ mode: Int32) -> Int32
// Everything written before this line is visible to the other program before anything written after it.
@_silgen_name("OSMemoryBarrier")
func memoryBarrier()

// Where things are in the shared memory. The reader has the same numbers: crates/kino-platform/src/live_picture.rs.
//   byte 0           the number of the newest complete picture (1, 2, 3...; 0 means none yet)
//   byte 64 and 128  one header per slot: state (8 bytes), width (4), height (4)
//   byte 4096        the pixels of slot 0, then those of slot 1
// Picture n goes in slot n % 2. Its state is 2n - 1 while it is being written and 2n when complete.
enum LiveLayout {
  static let maxSide = 960
  static let fps = 30
  static let pixelStart = 4096
  // One byte of brightness per pixel, and half as much again for color.
  static let slotBytes = maxSide * maxSide * 3 / 2
  static let bytes = pixelStart + 2 * slotBytes
}

/// A small copy of what is being filmed, in memory that kino reads. One lasts from watch on until
/// watch off or the end of the recording. The scaling runs on its own queue and at most one
/// picture waits for it, so a slow moment skips live pictures and never recorded ones. The queue is
/// not low priority: on a busy Mac that left the live picture still for up to 0.4 seconds, and the
/// recording got no smoother for it.
final class LivePicture: @unchecked Sendable {
  private struct State {
    var waiting: CVPixelBuffer? = nil
    var busy = false
    var closed = false
    var due = DispatchTime(uptimeNanoseconds: 0)
  }

  // Random, so another program cannot guess it (macOS allows 31 characters).
  let name = "/kino-" + (0..<3).map { _ in String(format: "%08x", UInt32.random(in: .min ... .max)) }.joined()
  private let memory: UnsafeMutableRawPointer
  private let queue = DispatchQueue(label: "kino.recorder.live", qos: .userInitiated)
  private let state = OSAllocatedUnfairLock(uncheckedState: State())
  // Used only on queue.
  private var number: UInt64 = 0
  private var scaler: VTPixelTransferSession?
  private var small: CVPixelBuffer?

  init() throws {
    func failure(_ step: String) -> RecorderError {
      RecorderError(code: "watch", message: "The live picture did not start (\(step): \(String(cString: strerror(errno)))).")
    }
    // O_EXCL refuses a name that exists; 0600 lets only this user open it.
    let file = darwinShmOpen(name, O_CREAT | O_EXCL | O_RDWR, 0o600)
    guard file >= 0 else { throw failure("shm_open") }
    defer { close(file) }
    guard ftruncate(file, off_t(LiveLayout.bytes)) == 0,
          let mapped = mmap(nil, LiveLayout.bytes, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0), mapped != MAP_FAILED else {
      let error = failure("memory")
      shm_unlink(name)
      throw error
    }
    memory = mapped
  }

  deinit {
    end()
    munmap(memory, LiveLayout.bytes)
    if let scaler { VTPixelTransferSessionInvalidate(scaler) }
  }

  /// Takes the name away and stops publishing. The memory itself goes when nobody uses it.
  func end() {
    let first = state.withLock { state in
      defer { state.closed = true; state.waiting = nil }
      return !state.closed
    }
    if first { shm_unlink(name) }
  }

  /// Called for every captured picture: only remembers it, so the capture queue is not held up.
  func offer(_ picture: CVPixelBuffer) {
    let due: DispatchTime? = state.withLockUnchecked { state in
      if state.closed { return nil }
      state.waiting = picture
      if state.busy { return nil }
      state.busy = true
      return state.due
    }
    if let due { schedule(due) }
  }

  private func schedule(_ due: DispatchTime) {
    queue.asyncAfter(deadline: max(due, .now())) { [self] in
      let picture: CVPixelBuffer? = state.withLockUnchecked { state in
        // At most fps pictures a second, also when one came late.
        let frame = UInt64(1_000_000_000 / LiveLayout.fps), now = DispatchTime.now().uptimeNanoseconds
        state.due = DispatchTime(uptimeNanoseconds: max(state.due.uptimeNanoseconds, now - frame) + frame)
        defer { state.waiting = nil }
        return state.waiting
      }
      if let picture { publish(picture) }
      let next: DispatchTime? = state.withLockUnchecked { state in
        state.busy = state.waiting != nil
        return state.busy ? state.due : nil
      }
      if let next { schedule(next) }
    }
  }

  private func publish(_ picture: CVPixelBuffer) {
    let fullWidth = Double(CVPixelBufferGetWidth(picture)), fullHeight = Double(CVPixelBufferGetHeight(picture))
    let fit = min(1, Double(LiveLayout.maxSide) / max(fullWidth, fullHeight))
    let even = { (value: Double) in max(2, 2 * Int(value / 2)) }
    guard let small = target(width: even(fullWidth * fit), height: even(fullHeight * fit)), let scaler,
          VTPixelTransferSessionTransferImage(scaler, from: picture, to: small) == noErr else { return }
    write(small)
  }

  // The picture to scale into, in the exact form gpui draws: full-range 420f, with the BT.601
  // color matrix its shader uses (the recording itself is video-range BT.709).
  private func target(width: Int, height: Int) -> CVPixelBuffer? {
    if scaler == nil {
      VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &scaler)
      if let scaler { VTSessionSetProperty(scaler, key: kVTPixelTransferPropertyKey_DestinationYCbCrMatrix, value: kCVImageBufferYCbCrMatrix_ITU_R_601_4) }
    }
    if let small, CVPixelBufferGetWidth(small) == width, CVPixelBufferGetHeight(small) == height { return small }
    small = nil
    let surface = [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary
    CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, surface, &small)
    return small
  }

  private func write(_ small: CVPixelBuffer) {
    CVPixelBufferLockBaseAddress(small, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(small, .readOnly) }
    let width = CVPixelBufferGetWidth(small), height = CVPixelBufferGetHeight(small)
    number += 1
    let slot = Int(number % 2), header = 64 * (slot + 1)
    memory.storeBytes(of: 2 * number - 1, toByteOffset: header, as: UInt64.self)
    memoryBarrier()
    memory.storeBytes(of: UInt32(width), toByteOffset: header + 8, as: UInt32.self)
    memory.storeBytes(of: UInt32(height), toByteOffset: header + 12, as: UInt32.self)
    // Rows are packed: a color row is as many bytes as a brightness row, and there are half as many.
    var out = memory + LiveLayout.pixelStart + slot * LiveLayout.slotBytes
    for (plane, rows) in [(0, height), (1, height / 2)] {
      guard let from = CVPixelBufferGetBaseAddressOfPlane(small, plane) else { return }
      let stride = CVPixelBufferGetBytesPerRowOfPlane(small, plane)
      for row in 0..<rows { memcpy(out, from + row * stride, width); out += width }
    }
    memoryBarrier()
    memory.storeBytes(of: 2 * number, toByteOffset: header, as: UInt64.self)
    memoryBarrier()
    memory.storeBytes(of: number, as: UInt64.self)
  }
}

// MARK: - Recording

struct Options {
  var folder: URL
  var kind = "display"
  var displayID: CGDirectDisplayID? = nil
  var windowID: CGWindowID? = nil
  var app: String? = nil
  var top = 0.0
  var area: CGRect? = nil
  var fps = 60.0
  var maxSide = 1920.0
  var codec = "h264"
  var systemAudio = false
  var mic = false
  var keys = "off"
  var caret = true
  var maxSeconds = 600.0
  var idleSeconds = 0.0
  var excludeApps: [String] = []
  var pointer = PointerSource.real

  init(_ params: [String: Any]) throws {
    guard let folder = params["folder"] as? String, folder.hasPrefix("/") else {
      throw RecorderError(code: "options", message: "folder must be an absolute path for the new recording folder.")
    }
    self.folder = URL(fileURLWithPath: folder)
    let target = params["target"] as? [String: Any] ?? [:]
    if let id = target["window"] as? Int { kind = "window"; windowID = CGWindowID(id) }
    else if let app = target["app"] as? String { kind = "window"; self.app = app }
    else if let area = target["area"] as? [String: Any] {
      kind = "area"
      let number = { (key: String) in (area[key] as? NSNumber)?.doubleValue ?? 0 }
      self.area = CGRect(x: number("x"), y: number("y"), width: number("width"), height: number("height"))
      guard self.area!.width >= 16, self.area!.height >= 16 else { throw RecorderError(code: "options", message: "area needs width and height of at least 16 points.") }
    }
    if let value = target["top"] {
      guard kind == "window", let top = (value as? NSNumber)?.doubleValue, (0...1000).contains(top) else { throw RecorderError(code: "options", message: "top must be a number of points from 0 to 1000, and goes with window or app.") }
      self.top = top
    }
    if let id = target["display"] as? Int { displayID = CGDirectDisplayID(id) }
    if let fps = (params["fps"] as? NSNumber)?.doubleValue { self.fps = min(120, max(1, fps)) }
    if let size = params["size"] as? String, size == "full" { maxSide = 100_000 }
    else if let size = (params["size"] as? NSNumber)?.doubleValue { maxSide = min(8192, max(320, size)) }
    if let codec = params["codec"] as? String {
      guard ["h264", "hevc"].contains(codec) else { throw RecorderError(code: "options", message: "codec must be h264 or hevc.") }
      self.codec = codec
    }
    systemAudio = params["audio"] as? Bool ?? false
    mic = params["mic"] as? Bool ?? false
    if let keys = params["keys"] as? String {
      guard ["off", "kinds", "characters"].contains(keys) else { throw RecorderError(code: "options", message: "keys must be off, kinds or characters.") }
      self.keys = keys
    }
    caret = params["caret"] as? Bool ?? true
    if let seconds = (params["maxSeconds"] as? NSNumber)?.doubleValue { maxSeconds = min(4 * 3600, max(1, seconds)) }
    if let seconds = (params["idleSeconds"] as? NSNumber)?.doubleValue { idleSeconds = max(0, seconds) }
    excludeApps = params["excludeApps"] as? [String] ?? []
    if let value = params["pointer"] {
      guard let pointer = (value as? String).flatMap(PointerSource.init(rawValue:)) else { throw RecorderError(code: "options", message: "pointer must be real or given.") }
      self.pointer = pointer
      if pointer == .given { keys = "kinds"; caret = false }
    }
  }
}

func hostNow() -> CMTime { CMClockGetTime(CMClockGetHostTimeClock()) }

func retimed(_ sample: CMSampleBuffer, minus offset: CMTime, at forced: CMTime? = nil) -> CMSampleBuffer? {
  var count: CMItemCount = 0
  CMSampleBufferGetSampleTimingInfoArray(sample, entryCount: 0, arrayToFill: nil, entriesNeededOut: &count)
  guard count > 0 else { return nil }
  var timing = [CMSampleTimingInfo](repeating: CMSampleTimingInfo(), count: count)
  CMSampleBufferGetSampleTimingInfoArray(sample, entryCount: count, arrayToFill: &timing, entriesNeededOut: &count)
  for index in timing.indices {
    timing[index].presentationTimeStamp = forced ?? CMTimeSubtract(timing[index].presentationTimeStamp, offset)
    timing[index].decodeTimeStamp = .invalid
    if forced != nil { timing[index].duration = .invalid }
  }
  var copy: CMSampleBuffer?
  CMSampleBufferCreateCopyWithNewTiming(allocator: nil, sampleBuffer: sample, sampleTimingEntryCount: count, sampleTimingArray: &timing, sampleBufferOut: &copy)
  return copy
}

final class Recording: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
  let options: Options
  let lock = NSLock()
  let mediaQueue = DispatchQueue(label: "kino.recorder.media")
  let eventQueue = DispatchQueue(label: "kino.recorder.events")
  var onStopped: (([String: Any]) -> Void)?

  var stream: SCStream?
  let config = SCStreamConfiguration()
  var writer: AVAssetWriter?
  var videoInput: AVAssetWriterInput?
  var systemInput: AVAssetWriterInput?
  var micInput: AVAssetWriterInput?
  var events: FileHandle?
  var cursors: CursorBook

  var state = "starting"
  var target: [String: Any] = [:]
  var region = CGRect.zero
  var pixelSize = CGSize.zero
  var startedAt = Date()
  var firstFrame: CMTime? = nil
  var pausedTotal = CMTime.zero
  var pausedSince: CMTime? = nil
  var pauses: [[String: Any]] = []
  // The finished pauses on the host clock, and the last given move before the first frame.
  var gaps: [(start: CMTime, end: CMTime)] = []
  var firstMove: [String: Any]? = nil
  var lastSample: CMSampleBuffer? = nil
  var lastSampleTime = CMTime.zero
  var blackSince: CMTime? = nil
  var holder: DispatchSourceTimer? = nil
  // The newest captured picture (also while paused) and who wants a small copy; only on mediaQueue.
  var newest: CVPixelBuffer? = nil
  var live: LivePicture? = nil
  var lastActivity = hostNow()
  var stoppedReason: String? = nil
  var errorText: String? = nil
  var counts: [String: Int] = ["move": 0, "down": 0, "key": 0, "mark": 0, "scroll": 0, "caret": 0]

  var sampler: Timer?
  var watcher: Timer?
  var tap: CFMachPort?
  var tapSource: CFRunLoopSource?
  var buttons = 0
  var lastMove: (x: Double, y: Double, cursor: String?) = (.nan, .nan, nil)
  var lastCaret: CGRect? = nil
  var lastKeyAt = CMTime.zero
  var sampleTick = 0
  var currentCursor: String? = nil

  init(options: Options) {
    self.options = options
    self.cursors = CursorBook(folder: options.folder.appendingPathComponent("cursors"))
  }

  // Video seconds now, or nil before the first frame or while paused.
  func videoTime(_ now: CMTime = hostNow()) -> Double? {
    lock.lock(); defer { lock.unlock() }
    guard let first = firstFrame, pausedSince == nil, state == "recording" else { return nil }
    return CMTimeSubtract(CMTimeSubtract(now, first), pausedTotal).seconds
  }

  // Under lock, for an event that is told later than it happened: the video second of a host clock
  // time. Time that was not filmed (before the first frame, in a pause) gives the nearest second.
  func place(_ host: CMTime, after first: CMTime) -> (t: Double, filmed: Bool) {
    if host < first { return (0, false) }
    var cut = CMTime.zero
    for gap in gaps + (pausedSince.map { [($0, CMTime.positiveInfinity)] } ?? []) where host >= gap.start {
      if host < gap.end { return (CMTimeSubtract(CMTimeSubtract(gap.start, first), cut).seconds, false) }
      cut = CMTimeAdd(cut, CMTimeSubtract(gap.end, gap.start))
    }
    return (CMTimeSubtract(CMTimeSubtract(host, first), cut).seconds, true)
  }

  /// Keeps what the driving program says its pointer did. A move in time that was not filmed still
  /// says where the pointer is; anything else then is not in the video and is left out.
  func given(_ events: [GivenEvent]) throws -> [String: Any] {
    guard options.pointer == .given else { throw RecorderError(code: "state", message: "This recording follows the real pointer; start it with pointer: given.") }
    lock.lock(); defer { lock.unlock() }
    guard ["recording", "paused"].contains(state) else { throw RecorderError(code: "state", message: "Nothing is recording.") }
    var dropped = 0
    for event in events {
      lastActivity = max(lastActivity, event.at)
      let spot = firstFrame.map { place(event.at, after: $0) }
      guard event.kind == .move || spot?.filmed == true else { dropped += 1; continue }
      var fields = event.fields
      fields["type"] = event.kind.rawValue
      if options.top > 0, let y = fields["y"] as? Double { fields["y"] = round1(y - options.top) }
      guard let spot else { firstMove = fields; continue }
      fields["t"] = round3(spot.t)
      counts[event.kind.rawValue, default: 0] += 1
      log(fields)
    }
    return ["recorded": events.count - dropped, "dropped": dropped]
  }

  func log(_ event: [String: Any]) {
    eventQueue.async { [self] in events?.write(Data((jsonText(event) + "\n").utf8)) }
  }

  func record(_ type: String, _ fields: [String: Any], at now: CMTime = hostNow()) {
    guard let t = videoTime(now) else { return }
    var event = fields
    event["t"] = round3(max(0, t))
    event["type"] = type
    lock.lock(); counts[type, default: 0] += 1; if type != "move" { lastActivity = now }; lock.unlock()
    log(event)
  }

  func local(_ point: CGPoint) -> (Double, Double) {
    lock.lock(); let origin = region.origin; lock.unlock()
    return (round1(point.x - origin.x), round1(point.y - origin.y))
  }

  // What is recorded of a window: all of it below the points left out at its top.
  func belowTop(_ window: CGRect) -> CGRect {
    CGRect(x: window.minX, y: window.minY + options.top, width: window.width, height: max(1, window.height - options.top))
  }

  // MARK: start

  func start() async throws -> [String: Any] {
    let fm = FileManager.default
    if screenLocked() { throw RecorderError(code: "locked", message: "The Mac is locked, and a locked Mac gives no picture of its windows. Unlock it, then start again.") }
    if fm.fileExists(atPath: options.folder.path) { throw RecorderError(code: "options", message: "\(options.folder.path) already exists; give a new folder.") }
    let content = try await shareableContent()
    let filter: SCContentFilter
    var displayID = options.displayID ?? CGMainDisplayID()
    var regionPoints: CGRect

    if options.kind == "window" {
      let windows = usableWindows(content, id: options.windowID.map(Int.init))
      var window: SCWindow?
      if options.windowID != nil { window = windows.first }
      else if let app = options.app?.lowercased() {
        window = windows.filter { $0.isOnScreen && (($0.owningApplication?.bundleIdentifier.lowercased() == app) || ($0.owningApplication?.applicationName.lowercased() == app)) }
          .max { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }
      }
      guard let window else { throw RecorderError(code: "target", message: "No such window; windows lists the ones kino can record.") }
      filter = SCContentFilter(desktopIndependentWindow: window)
      regionPoints = belowTop(window.frame)
      if options.top > 0 {
        guard regionPoints.height >= 16 else { throw RecorderError(code: "target", message: "top leaves less than 16 points of the window (\(Int(window.frame.height)) points high).") }
        config.sourceRect = belowTop(CGRect(origin: .zero, size: window.frame.size))
        if #available(macOS 14.2, *) { config.includeChildWindows = false }
      }
      if let display = content.displays.first(where: { $0.frame.intersects(window.frame) }) { displayID = display.displayID }
      let app = window.owningApplication
      target = ["kind": "window", "windowId": Int(window.windowID), "app": app?.applicationName ?? "", "bundleId": app?.bundleIdentifier ?? "", "displayId": Int(displayID)]
    } else {
      guard let display = content.displays.first(where: { $0.displayID == displayID }) ?? content.displays.first else {
        throw RecorderError(code: "target", message: "No display to record.")
      }
      displayID = display.displayID
      let excluded = content.applications.filter { options.excludeApps.contains($0.bundleIdentifier) }
      filter = SCContentFilter(display: display, excludingApplications: excluded, exceptingWindows: [])
      regionPoints = display.frame
      target = ["kind": options.kind, "displayId": Int(displayID)]
      if options.kind == "area", let area = options.area {
        let bounds = CGRect(origin: .zero, size: display.frame.size)
        let clipped = area.intersection(bounds)
        guard clipped.width >= 16, clipped.height >= 16 else { throw RecorderError(code: "target", message: "The area is outside the display (\(Int(bounds.width))x\(Int(bounds.height)) points).") }
        config.sourceRect = clipped
        regionPoints = clipped.offsetBy(dx: display.frame.origin.x, dy: display.frame.origin.y)
      }
    }

    // The picture: the display's pixels, at most maxSide on the long side, even sizes.
    let native = pixelsPerPoint(displayID)
    let fit = min(native, options.maxSide / max(regionPoints.width, regionPoints.height))
    let even = { (value: Double) in max(16, 2 * Int((value / 2).rounded())) }
    let width = even(regionPoints.width * fit), height = even(regionPoints.height * fit)
    let codec: AVVideoCodecType = (options.codec == "hevc" || max(width, height) > 4096) ? .hevc : .h264
    config.width = width
    config.height = height
    config.showsCursor = false
    config.queueDepth = 8
    config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    config.colorSpaceName = CGColorSpace.sRGB
    config.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
    let fps = min(options.fps, refreshRate(displayID))
    config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(fps.rounded()))
    if options.systemAudio {
      config.capturesAudio = true
      config.excludesCurrentProcessAudio = true
      config.sampleRate = 48_000
      config.channelCount = 2
    }
    if options.mic {
      guard #available(macOS 15.0, *) else { throw RecorderError(code: "options", message: "Recording the microphone needs macOS 15 or later.") }
      config.captureMicrophone = true
    }

    try fm.createDirectory(at: options.folder, withIntermediateDirectories: true)
    let writer = try AVAssetWriter(outputURL: options.folder.appendingPathComponent("screen.mp4"), fileType: .mp4)
    writer.movieFragmentInterval = CMTime(seconds: 2, preferredTimescale: 600)
    writer.shouldOptimizeForNetworkUse = false
    let pixels = Double(width * height)
    let video = AVAssetWriterInput(mediaType: .video, outputSettings: [
      AVVideoCodecKey: codec, AVVideoWidthKey: width, AVVideoHeightKey: height,
      AVVideoCompressionPropertiesKey: [
        AVVideoAverageBitRateKey: Int(min(80_000_000, max(2_000_000, pixels * min(fps, 60) * (codec == .hevc ? 0.06 : 0.1)))),
        AVVideoExpectedSourceFrameRateKey: Int(fps.rounded()), AVVideoMaxKeyFrameIntervalKey: Int(fps.rounded()) * 2,
        AVVideoAllowFrameReorderingKey: false,
      ],
      AVVideoColorPropertiesKey: [AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2, AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2, AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2],
    ])
    video.expectsMediaDataInRealTime = true
    guard writer.canAdd(video) else { throw RecorderError(code: "encoder", message: "The video encoder refused \(width)x\(height).") }
    writer.add(video)
    let audioSettings: [String: Any] = [AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 48_000, AVNumberOfChannelsKey: 2, AVEncoderBitRateKey: 160_000]
    if options.systemAudio {
      let input = AVAssetWriterInput(mediaType: .audio, outputSettings: audioSettings)
      input.expectsMediaDataInRealTime = true
      if writer.canAdd(input) { writer.add(input); systemInput = input }
    }
    if options.mic {
      let input = AVAssetWriterInput(mediaType: .audio, outputSettings: [AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 48_000, AVNumberOfChannelsKey: 1, AVEncoderBitRateKey: 96_000])
      input.expectsMediaDataInRealTime = true
      if writer.canAdd(input) { writer.add(input); micInput = input }
    }
    guard writer.startWriting() else { throw RecorderError(code: "encoder", message: writer.error?.localizedDescription ?? "The video writer did not start.") }
    writer.startSession(atSourceTime: .zero)
    self.writer = writer
    self.videoInput = video

    FileManager.default.createFile(atPath: options.folder.appendingPathComponent("events.jsonl").path, contents: nil)
    events = try FileHandle(forWritingTo: options.folder.appendingPathComponent("events.jsonl"))
    lock.withLock {
      region = regionPoints
      pixelSize = CGSize(width: width, height: height)
      startedAt = Date()
    }
    target["codec"] = codec == .hevc ? "hevc" : "h264"
    target["fps"] = fps

    let stream = SCStream(filter: filter, configuration: config, delegate: self)
    try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: mediaQueue)
    if options.systemAudio { try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: mediaQueue) }
    if options.mic, #available(macOS 15.0, *) { try stream.addStreamOutput(self, type: .microphone, sampleHandlerQueue: mediaQueue) }
    self.stream = stream
    lock.withLock { state = "recording" }
    try writeMeta()
    do { try await stream.startCapture() } catch {
      lock.withLock { state = "stopped" }
      writer.cancelWriting()
      try? fm.removeItem(at: options.folder)
      throw RecorderError(code: "capture", message: "Screen capture did not start: \(error.localizedDescription)")
    }
    await MainActor.run { startInput() }
    // A still screen sends no frames: the last picture is repeated so the file keeps a steady
    // frame rate (an editor reads a file's average rate).
    let frame = CMTime(seconds: 1 / fps, preferredTimescale: 60_000)
    let hold = DispatchSource.makeTimerSource(queue: mediaQueue)
    hold.schedule(deadline: .now() + 0.2, repeating: 1.0 / Double(fps), leeway: .milliseconds(2))
    hold.setEventHandler { [weak self] in self?.holdFrame(frame) }
    hold.resume()
    holder = hold
    return status()
  }

  // MARK: media

  // On mediaQueue: repeats the last picture one frame on when the screen sent nothing for a frame and a half.
  func holdFrame(_ frame: CMTime) {
    guard let last = lastSample, let input = videoInput, input.isReadyForMoreMediaData, writer?.status == .writing else { return }
    let (recording, offset) = lock.withLock { (state == "recording" && pausedSince == nil, firstFrame.map { CMTimeAdd($0, pausedTotal) }) }
    guard recording, let offset else { return }
    let next = CMTimeAdd(lastSampleTime, frame)
    guard CMTimeCompare(CMTimeSubtract(hostNow(), offset), CMTimeAdd(next, CMTimeMultiplyByRatio(frame, multiplier: 1, divisor: 2))) > 0 else { return }
    if let copy = retimed(last, minus: .zero, at: next), input.append(copy) { lastSampleTime = next }
  }

  /// A menu that opens from a dialog can still turn the picture black (`followDialogs`): the picture
  /// before it stays. After two seconds of black it is what the app shows.
  func isMenuGap(_ sample: CMSampleBuffer) -> Bool {
    guard let picture = CMSampleBufferGetImageBuffer(sample), isBlack(picture) else { blackSince = nil; return false }
    let now = CMSampleBufferGetPresentationTimeStamp(sample), since = blackSince ?? now
    blackSince = since
    return CMTimeSubtract(now, since).seconds < 2
  }

  /// Starts or stops the live picture. A still screen sends nothing new, so the newest picture goes first.
  func watch(_ live: LivePicture?) {
    mediaQueue.async { [self] in
      self.live = live
      if let newest { live?.offer(newest) }
    }
  }

  func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
    guard sample.isValid, let writer, writer.status == .writing else { return }
    if type == .screen {
      guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
            let raw = attachments.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete else { return }
      if options.top > 0, isMenuGap(sample) { return }
      // Before the pause check: a paused recording still shows its picture.
      if let picture = CMSampleBufferGetImageBuffer(sample) { newest = picture; live?.offer(picture) }
    }
    let pts = CMSampleBufferGetPresentationTimeStamp(sample)
    lock.lock()
    let recording = state == "recording" && pausedSince == nil
    let first = firstFrame
    let offset = first.map { CMTimeAdd($0, pausedTotal) }
    lock.unlock()
    guard recording else { return }
    if type == .screen {
      if first == nil {
        lock.lock()
        firstFrame = pts
        if options.pointer == .given { lastActivity = hostNow() }
        if var move = firstMove { move["t"] = 0; counts["move", default: 0] += 1; log(move) }
        lock.unlock()
        if options.pointer == .real { DispatchQueue.main.async { [self] in sampleInput() } }
      }
      let shift = offset ?? pts
      guard let input = videoInput, input.isReadyForMoreMediaData, let copy = retimed(sample, minus: shift) else { return }
      let time = CMSampleBufferGetPresentationTimeStamp(copy)
      if time <= lastSampleTime && lastSample != nil { return }
      if input.append(copy) { lastSample = sample; lastSampleTime = time; if options.pointer == .real { lock.lock(); lastActivity = hostNow(); lock.unlock() } }
    } else {
      guard let offset else { return }
      let input = type == .audio ? systemInput : micInput
      guard let input, input.isReadyForMoreMediaData, let copy = retimed(sample, minus: offset) else { return }
      if CMSampleBufferGetPresentationTimeStamp(copy) < .zero { return }
      input.append(copy)
    }
  }

  func stream(_ stream: SCStream, didStopWithError error: Error) {
    let closed = options.kind == "window"
    Task { _ = await self.stop(reason: closed ? "windowClosed" : "error", error: closed ? nil : error.localizedDescription) }
  }

  // MARK: pointer, clicks, keys

  func startInput() {
    if options.kind == "window" {
      watcher = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in self?.followWindow() }
    }
    Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { [weak self] timer in
      guard let self else { timer.invalidate(); return }
      self.lock.lock(); let state = self.state; let quiet = CMTimeSubtract(hostNow(), self.lastActivity).seconds; self.lock.unlock()
      if state == "stopping" || state == "stopped" { timer.invalidate(); return }
      if let t = self.videoTime(), t >= self.options.maxSeconds { timer.invalidate(); Task { _ = await self.stop(reason: "maxSeconds") } }
      else if self.options.idleSeconds > 0, state == "recording", quiet >= self.options.idleSeconds { timer.invalidate(); Task { _ = await self.stop(reason: "idle") } }
      else if state == "recording", screenLocked() { timer.invalidate(); Task { _ = await self.stop(reason: "locked") } }
    }
    guard options.pointer == .real, CGPreflightListenEventAccess() || AXIsProcessTrusted() else { return }
    var mask: CGEventMask = 0
    for type: CGEventType in [.leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp, .scrollWheel] { mask |= 1 << type.rawValue }
    if options.keys != "off" { mask |= 1 << CGEventType.keyDown.rawValue }
    let me = Unmanaged.passUnretained(self).toOpaque()
    tap = CGEvent.tapCreate(tap: .cgSessionEventTap, place: .headInsertEventTap, options: .listenOnly, eventsOfInterest: mask, callback: { _, type, event, info in
      guard let info else { return Unmanaged.passUnretained(event) }
      Unmanaged<Recording>.fromOpaque(info).takeUnretainedValue().handle(type, event)
      return Unmanaged.passUnretained(event)
    }, userInfo: me)
    if let tap {
      tapSource = CFMachPortCreateRunLoopSource(nil, tap, 0)
      CFRunLoopAddSource(CFRunLoopGetMain(), tapSource, .commonModes)
      CGEvent.tapEnable(tap: tap, enable: true)
    }
  }

  func handle(_ type: CGEventType, _ event: CGEvent) {
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput { if let tap { CGEvent.tapEnable(tap: tap, enable: true) }; return }
    // Hardware events come from the HID system state; a program's posted ones do not.
    let source = event.getIntegerValueField(.eventSourceStateID) == Int64(CGEventSourceStateID.hidSystemState.rawValue) ? "person" : "agent"
    let (x, y) = local(event.location)
    switch type {
    case .leftMouseDown, .rightMouseDown, .otherMouseDown:
      let button = type == .leftMouseDown ? "left" : type == .rightMouseDown ? "right" : "other"
      record("down", ["x": x, "y": y, "button": button, "clicks": Int(event.getIntegerValueField(.mouseEventClickState)), "source": source])
    case .leftMouseUp, .rightMouseUp, .otherMouseUp:
      let button = type == .leftMouseUp ? "left" : type == .rightMouseUp ? "right" : "other"
      record("up", ["x": x, "y": y, "button": button, "source": source])
    case .scrollWheel:
      record("scroll", ["x": x, "y": y, "dx": event.getIntegerValueField(.scrollWheelEventPointDeltaAxis2), "dy": event.getIntegerValueField(.scrollWheelEventPointDeltaAxis1), "source": source])
    case .keyDown:
      if event.getIntegerValueField(.keyboardEventAutorepeat) != 0 { return }
      let (kind, mods, shortcut) = keyKind(event)
      var fields: [String: Any] = ["key": kind, "shortcut": shortcut, "source": source]
      if shortcut || options.keys == "characters" {
        let text = NSEvent(cgEvent: event)?.charactersIgnoringModifiers?.lowercased() ?? ""
        if !text.isEmpty && !["enter", "tab", "space", "delete", "escape", "arrow"].contains(kind) { fields["key"] = options.keys == "characters" && !shortcut ? (NSEvent(cgEvent: event)?.characters ?? text) : text }
      }
      if !mods.isEmpty { fields["mods"] = mods }
      record("key", fields)
      lock.lock(); lastKeyAt = hostNow(); lock.unlock()
    default: break
    }
  }

  // Every display frame: the pointer's place and image; clicks by polling when there is no tap.
  func sampleInput() {
    sampler?.invalidate()
    let interval = 1.0 / min(120, max(30, refreshRate(CGDirectDisplayID((target["displayId"] as? Int) ?? Int(CGMainDisplayID())))))
    sampler = Timer(timeInterval: interval, repeats: true) { [weak self] _ in self?.sampleTickNow() }
    RunLoop.main.add(sampler!, forMode: .common)
  }

  func sampleTickNow() {
    guard videoTime() != nil, let location = CGEvent(source: nil)?.location else { return }
    sampleTick += 1
    if sampleTick % 2 == 1 || currentCursor == nil { currentCursor = cursors.current() ?? currentCursor }
    let (x, y) = local(location)
    if x != lastMove.x || y != lastMove.y || currentCursor != lastMove.cursor {
      var fields: [String: Any] = ["x": x, "y": y]
      if let currentCursor { fields["cursor"] = currentCursor }
      record("move", fields)
      lastMove = (x, y, currentCursor)
    }
    if tap == nil {
      let pressed = NSEvent.pressedMouseButtons
      for (bit, name) in [(0, "left"), (1, "right"), (2, "other")] {
        let now = pressed & (1 << bit) != 0, before = buttons & (1 << bit) != 0
        if now && !before { record("down", ["x": x, "y": y, "button": name, "clicks": 1, "source": "unknown"]) }
        if !now && before { record("up", ["x": x, "y": y, "button": name, "source": "unknown"]) }
      }
      buttons = pressed
    }
    if options.caret, sampleTick % 6 == 0, AXIsProcessTrusted() {
      lock.lock(); let typing = CMTimeSubtract(hostNow(), lastKeyAt).seconds < 3; lock.unlock()
      if typing { sampleCaret() }
    }
  }

  // The focused text field's caret (Accessibility), while keys are being typed.
  func sampleCaret() {
    let system = AXUIElementCreateSystemWide()
    var focused: CFTypeRef?
    guard AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focused) == .success, let element = focused else { return }
    var range: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element as! AXUIElement, kAXSelectedTextRangeAttribute as CFString, &range) == .success, let range else { return }
    var bounds: CFTypeRef?
    guard AXUIElementCopyParameterizedAttributeValue(element as! AXUIElement, kAXBoundsForRangeParameterizedAttribute as CFString, range, &bounds) == .success, let bounds else { return }
    var rect = CGRect.zero
    guard AXValueGetValue(bounds as! AXValue, .cgRect, &rect), rect.height > 0 else { return }
    if let last = lastCaret, abs(last.minX - rect.minX) < 0.5, abs(last.minY - rect.minY) < 0.5 { return }
    lastCaret = rect
    let (x, y) = local(rect.origin)
    record("caret", ["x": x, "y": y, "width": round1(rect.width), "height": round1(rect.height)])
  }

  // A window recording follows the window: points stay relative to its top-left.
  func followWindow() {
    guard let id = target["windowId"] as? Int,
          let info = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(id)) as? [[String: Any]],
          let bounds = info.first?[kCGWindowBounds as String] as? NSDictionary,
          let window = CGRect(dictionaryRepresentation: bounds) else { return }
    let rect = belowTop(window)
    lock.lock()
    let resized = abs(rect.width - region.width) > 0.5 || abs(rect.height - region.height) > 0.5
    region = rect
    lock.unlock()
    if options.top > 0 { followDialogs(of: window, id: id, owner: info.first?[kCGWindowOwnerPID as String] as? Int) }
    guard resized else { return }
    record("window", ["width": round1(rect.width), "height": round1(rect.height)])
    guard options.top > 0 else { return }
    config.sourceRect = belowTop(CGRect(origin: .zero, size: window.size))
    stream?.updateConfiguration(config) { [weak self] error in
      guard let self, let error else { return }
      Task { _ = await self.stop(reason: "error", error: "The window changed its size, and its top could not be left out any more: \(error.localizedDescription)") }
    }
  }

  /// With the title bar left out, a menu that opens beside the window would move or blacken the
  /// picture: macOS captures the area of both. So only what lies inside the window, a dialog, is in it.
  func followDialogs(of window: CGRect, id: Int, owner: Int?) {
    guard #available(macOS 14.2, *), let owner, let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else { return }
    let dialog = all.contains { one in
      guard one[kCGWindowOwnerPID as String] as? Int == owner, one[kCGWindowNumber as String] as? Int != id,
            let bounds = one[kCGWindowBounds as String] as? NSDictionary, let frame = CGRect(dictionaryRepresentation: bounds) else { return false }
      return frame.width >= 100 && frame.height >= 60 && window.insetBy(dx: -1, dy: -1).contains(frame)
    }
    guard dialog != config.includeChildWindows else { return }
    config.includeChildWindows = dialog
    // Not taken: it is asked again at the next look.
    stream?.updateConfiguration(config) { [weak self] error in
      if error != nil { DispatchQueue.main.async { self?.config.includeChildWindows = !dialog } }
    }
  }

  // MARK: control

  func mark(_ label: String) throws -> [String: Any] {
    guard let t = videoTime() else { throw RecorderError(code: "state", message: "Marks are kept while recording (not paused, and after the first frame).") }
    let clean = String(label.prefix(120))
    record("mark", ["label": clean])
    return ["t": round3(t), "label": clean]
  }

  func pause() throws -> [String: Any] {
    lock.lock(); defer { lock.unlock() }
    guard state == "recording", pausedSince == nil, let first = firstFrame else { throw RecorderError(code: "state", message: "Only a recording that has started can pause.") }
    let now = hostNow()
    pausedSince = now
    pauses.append(["at": round3(CMTimeSubtract(CMTimeSubtract(now, first), pausedTotal).seconds)])
    state = "paused"
    return ["state": state]
  }

  func resume() throws -> [String: Any] {
    lock.lock(); defer { lock.unlock() }
    guard state == "paused", let since = pausedSince else { throw RecorderError(code: "state", message: "The recording is not paused.") }
    let now = hostNow(), gap = CMTimeSubtract(now, since)
    gaps.append((since, now))
    pausedTotal = CMTimeAdd(pausedTotal, gap)
    if var last = pauses.popLast() { last["seconds"] = round3(gap.seconds); pauses.append(last) }
    pausedSince = nil
    state = "recording"
    lastActivity = hostNow()
    return ["state": state]
  }

  func duration(_ now: CMTime = hostNow()) -> Double {
    lock.lock(); defer { lock.unlock() }
    guard let first = firstFrame else { return 0 }
    let end = pausedSince ?? now
    return max(0, CMTimeSubtract(CMTimeSubtract(end, first), pausedTotal).seconds)
  }

  func status() -> [String: Any] {
    lock.lock(); let state = self.state; let counts = self.counts; let reason = stoppedReason; lock.unlock()
    var result: [String: Any] = ["state": state, "folder": options.folder.path, "seconds": round2(duration()), "target": target,
                                 "clicks": counts["down"] ?? 0, "keys": counts["key"] ?? 0, "marks": counts["mark"] ?? 0,
                                 "events": options.pointer == .given ? "given" : tap != nil ? "tap" : "polling"]
    if let reason { result["stopped"] = reason }
    if let errorText { result["error"] = errorText }
    return result
  }

  func writeMeta(finished: Bool = false) throws {
    lock.lock()
    let frame = region, size = pixelSize
    var meta: [String: Any] = [
      "version": 1, "state": finished ? "finished" : "recording", "startedAt": Int(startedAt.timeIntervalSince1970 * 1000),
      "target": target, "frame": ["width": round1(frame.width), "height": round1(frame.height)],
      "scale": round3(Double(size.width) / max(1, Double(frame.width))),
      "video": ["file": "screen.mp4", "width": Int(size.width), "height": Int(size.height), "fps": target["fps"] ?? 60, "codec": target["codec"] ?? "h264"],
      "audio": ["system": options.systemAudio, "mic": options.mic], "keys": options.keys, "pauses": pauses,
    ]
    lock.unlock()
    meta["duration"] = round3(duration())
    meta["cursors"] = cursors.entries
    if let stoppedReason { meta["stopped"] = stoppedReason }
    if let errorText { meta["error"] = errorText }
    try Data((jsonText(meta) + "\n").utf8).write(to: options.folder.appendingPathComponent("recording.json"), options: .atomic)
  }

  func stop(reason: String, error: String? = nil) async -> [String: Any] {
    let begun: (end: CMTime, first: CMTime?)? = lock.withLock {
      if state == "stopping" || state == "stopped" { return nil }
      if let since = pausedSince { pausedTotal = CMTimeAdd(pausedTotal, CMTimeSubtract(hostNow(), since)); pausedSince = nil }
      state = "stopping"
      stoppedReason = reason
      errorText = error
      return (hostNow(), firstFrame)
    }
    guard let (end, first) = begun else { return status() }
    await MainActor.run {
      sampler?.invalidate(); watcher?.invalidate()
      if let tapSource { CFRunLoopRemoveSource(CFRunLoopGetMain(), tapSource, .commonModes) }
      if let tap { CGEvent.tapEnable(tap: tap, enable: false) }
    }
    try? await stream?.stopCapture()
    let total = first.map { CMTimeSubtract(CMTimeSubtract(end, $0), pausedTotal) } ?? .zero
    await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
      mediaQueue.async { [self] in
        holder?.cancel(); holder = nil
        // A still screen sends no frames: the last picture is held to the end.
        if let last = lastSample, let input = videoInput, total > CMTimeAdd(lastSampleTime, CMTime(value: 1, timescale: 60)),
           let copy = retimed(last, minus: .zero, at: total), input.isReadyForMoreMediaData { input.append(copy) }
        lastSample = nil
        newest = nil
        live = nil
        guard let writer, writer.status == .writing else { done.resume(); return }
        if first == nil { writer.cancelWriting(); done.resume(); return }
        videoInput?.markAsFinished(); systemInput?.markAsFinished(); micInput?.markAsFinished()
        writer.endSession(atSourceTime: total)
        writer.finishWriting { done.resume() }
      }
    }
    if first == nil && errorText == nil { errorText = "No frame was captured." }
    if let writer, writer.status == .failed { errorText = writer.error?.localizedDescription ?? "The video writer failed." }
    eventQueue.sync { try? events?.close() }
    lock.withLock { state = "stopped" }
    try? writeMeta(finished: true)
    let summary = status()
    onStopped?(summary)
    return summary
  }
}

// MARK: - Methods

let METHODS: [[String: Any]] = [
  ["name": "version", "about": "The helper's version.", "params": [:]],
  ["name": "permissions", "about": "Whether kino may record the screen (screen), see clicks and keys (inputMonitoring) and read the text caret (accessibility).", "params": [:]],
  ["name": "requestPermissions", "about": "Asks macOS for the permissions named (default screen); macOS shows its own prompt once.", "params": ["permissions": "[screen | inputMonitoring | accessibility]"]],
  ["name": "displays", "about": "Displays: id, place and size in points, pixels per point, refresh rate.", "params": [:]],
  ["name": "windows", "about": "Windows kino can record: id, app, bundleId, title, place and size in points.", "params": ["app": "app name or bundle id (optional)", "window": "the window with this id, whatever it is and also when it is not on screen (optional)", "all": "true to include windows not on screen"]],
  ["name": "start", "about": "Starts a recording into a new folder. One at a time.", "params": [
    "folder": "absolute path of the new folder (must not exist)",
    "target": "{display:id} (default the main display) | {window:id} | {app:\"name or bundle id\"} (its largest window) | {area:{x,y,width,height}, display?:id} in display points. With window or app, top: that many points at the top of the window (its title bar) are left out of the video, the live picture and frame",
    "fps": "frames a second, at most the display's (default 60)", "size": "longest side in pixels (default 1920) or \"full\"",
    "codec": "h264 (default) | hevc", "audio": "true records the computer's sound", "mic": "true records the microphone (macOS 15+)",
    "keys": "off (default) | kinds (key kinds and shortcuts, no text) | characters", "caret": "follow the text caret while typing (default true)",
    "maxSeconds": "stop after this long (default 600)", "idleSeconds": "stop after this long with no input and no screen change (default off)",
    "excludeApps": "bundle ids left out of a display recording",
    "pointer": "real (default) | given: the real pointer, clicks, keys and caret are not looked at; the pointer method tells them, idleSeconds counts only what it tells, and keys and caret do nothing",
  ]],
  ["name": "pointer", "about": "Only with start's pointer: given. Keeps what the driving program's own pointer did; answers how many events were recorded and dropped. A move from before the first frame or from a pause is put at the nearest filmed moment; other events from then are dropped. One wrong event refuses the whole list.", "params": [
    "events": "[{type: move | down | up | scroll | key, t: host clock seconds (CMClockGetHostTimeClock), x, y: points from the top left of what is recorded, or of the whole window when start's target has top (not for key), button?: left | right | other, clicks?, dx?, dy?, key?: a kind such as letter or enter, never the text typed, mods?: [cmd | ctrl | alt | shift]}], at most 10000",
  ]],
  ["name": "status", "about": "The recording's state, seconds, clicks, keys and marks.", "params": [:]],
  ["name": "mark", "about": "Labels this moment (\"open Export\"); kino turns marks into cues and zoom targets.", "params": ["label": "a few words"]],
  ["name": "pause", "about": "Pauses: nothing is recorded until resume, and the pause is cut out of the video.", "params": [:]],
  ["name": "resume", "about": "Resumes a paused recording.", "params": [:]],
  ["name": "watch", "about": "serve only: shows the picture live: a small copy (longest side 960 pixels, at most 30 a second) goes to shared memory while a recording runs or is paused. Works before start too. Each on answers a new shm name; ends with off or with the recording.", "params": ["on": "true | false"]],
  ["name": "stop", "about": "Stops and finishes the files; answers the summary.", "params": [:]],
  ["name": "record", "about": "call only: start, then wait for a stop rule, Ctrl-C or a closed stdin, and print the summary.", "params": ["(same as start)": ""]],
]

final class Service: @unchecked Sendable {
  var recording: Recording?
  var live: LivePicture?
  let lock = NSLock()

  func current() throws -> Recording {
    lock.lock(); defer { lock.unlock() }
    guard let recording else { throw RecorderError(code: "state", message: "Nothing is recording.") }
    return recording
  }

  func watch(_ on: Bool) throws -> [String: Any] {
    let next = on ? try LivePicture() : nil
    let old = lock.withLock {
      let old = live
      live = next
      if let recording, recording.state != "stopped" { recording.watch(next) }
      return old
    }
    old?.end()
    guard let next else { return ["on": false] }
    return ["on": true, "shm": next.name, "bytes": LiveLayout.bytes, "maxSide": LiveLayout.maxSide, "fps": LiveLayout.fps, "format": "420f"]
  }

  func handle(_ method: String, _ params: [String: Any]) async throws -> [String: Any] {
    switch method {
    case "version": return ["version": VERSION]
    case "permissions": return permissions()
    case "requestPermissions": return await MainActor.run { requestPermissions(params) }
    case "displays": return try await listDisplays()
    case "windows": return try await listWindows(params)
    case "start":
      let options = try Options(params)
      let next: Recording? = lock.withLock {
        if let recording, recording.state != "stopped" { return nil }
        let next = Recording(options: options)
        next.onStopped = { [weak self] summary in
          _ = try? self?.watch(false)
          writeLine(["event": "stopped", "summary": summary])
        }
        recording = next
        if let live { next.watch(live) }
        return next
      }
      guard let next else { throw RecorderError(code: "state", message: "A recording is already running; stop it first.") }
      return try await next.start()
    case "status": return try current().status()
    case "mark": return try current().mark((params["label"] as? String) ?? "")
    case "pointer": return try current().given(GivenEvent.list(params["events"]))
    case "pause": return try current().pause()
    case "resume": return try current().resume()
    case "watch":
      guard let on = params["on"] as? Bool else { throw RecorderError(code: "options", message: "watch needs on: true or false.") }
      return try watch(on)
    case "stop": return try await current().stop(reason: (params["reason"] as? String).map { ["agent", "person"].contains($0) ? $0 : "agent" } ?? "agent")
    default: throw RecorderError(code: "method", message: "Unknown method \(method); schema lists them.")
    }
  }

  func stopForExit() async {
    let recording = lock.withLock { self.recording }
    if let recording, recording.state != "stopped" { _ = await recording.stop(reason: "agent") }
    _ = try? watch(false)
  }
}

let service = Service()

func errorObject(_ error: Error) -> [String: Any] {
  if let error = error as? RecorderError { return ["code": error.code, "message": error.message] }
  return ["code": "failed", "message": error.localizedDescription]
}

func exitAfterStopping(_ code: Int32) {
  Task { await service.stopForExit(); exit(code) }
}

var signalSources: [DispatchSourceSignal] = []
func onSignals(_ action: @escaping () -> Void) {
  for number in [SIGINT, SIGTERM, SIGHUP] {
    signal(number, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
    source.setEventHandler(handler: action)
    source.resume()
    signalSources.append(source)
  }
}

// Reads JSON lines from stdin: {"id":1,"method":"start","params":{...}}. A closed stdin (kino
// quit) finishes the recording cleanly first.
func serve() {
  onSignals { exitAfterStopping(0) }
  writeLine(["event": "ready", "version": VERSION])
  Thread {
    var pending = Data()
    while true {
      let chunk = FileHandle.standardInput.availableData
      if chunk.isEmpty { break }
      pending.append(chunk)
      while let newline = pending.firstIndex(of: 0x0A) {
        let line = pending.subdata(in: pending.startIndex..<newline)
        pending.removeSubrange(pending.startIndex...newline)
        guard !line.isEmpty else { continue }
        guard let request = try? JSONSerialization.jsonObject(with: line) as? [String: Any], let method = request["method"] as? String else {
          writeLine(["error": ["code": "request", "message": "Each line must be {\"id\", \"method\", \"params\"}."]]); continue
        }
        let id = request["id"] ?? NSNull()
        let params = request["params"] as? [String: Any] ?? [:]
        Task {
          do { writeLine(["id": id, "result": try await service.handle(method, params)]) }
          catch { writeLine(["id": id, "error": errorObject(error)]) }
        }
      }
    }
    exitAfterStopping(0)
  }.start()
}

func call(_ method: String, _ json: String) {
  let params = ((try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any]) ?? [:]
  Task {
    do {
      // This program ends after one answer, and its live picture with it.
      if method == "watch" { throw RecorderError(code: "method", message: "watch works only in serve.") }
      if method == "record" {
        onSignals { Task { _ = try? await service.handle("stop", ["reason": "person"]) } }
        _ = try await service.handle("start", params)
        let recording = try service.current()
        recording.onStopped = { summary in writeLine(summary); exit(summary["error"] == nil ? 0 : 1) }
        FileHandle.standardError.write(Data("Recording to \(recording.options.folder.path); Ctrl-C stops.\n".utf8))
      } else {
        writeLine(try await service.handle(method, params))
        exit(0)
      }
    } catch {
      writeLine(["error": errorObject(error)])
      exit(1)
    }
  }
}

let arguments = CommandLine.arguments.dropFirst()
switch arguments.first {
case "--version":
  print(VERSION)
  exit(0)
case "schema":
  writeLine(["version": VERSION, "methods": METHODS])
  exit(0)
case "serve":
  serve()
case "call" where arguments.count >= 2:
  call(arguments[arguments.startIndex + 1], arguments.count >= 3 ? arguments[arguments.startIndex + 2] : "{}")
default:
  FileHandle.standardError.write(Data("usage: kino-recorder serve | schema | call <method> '<json>' | --version\n".utf8))
  exit(2)
}

let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
app.run()
