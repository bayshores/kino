// kino-apps: one Mac app, driven by kino through Accessibility while kino-recorder films its window.
// The person keeps working: an app that kino opens stands almost wholly past the corner of the
// screen and never comes to the front, and the real pointer and keyboard are never used.
//
//   kino-apps serve       JSON lines on stdin and stdout, the same way as kino-browser
//   kino-apps --version
//
// Lines in: {"id":1,"method":"open","params":{...}}. Lines out: {"id":1,"result":{...}} or
// {"id":1,"error":{"message":"..."}}, and {"event":"ready"} once at the start.
// Positions are points from the top left of the app's window. A click presses only the thing that
// look or find gave that number and name, wherever it has moved by then.
//
//   inspect {app}   open {path, id, running, keep, width?, height?}   close   restore {keep}
//   look {path, maxWidth?}   find {name, kind?}|{n}   presses {key, mods?}
//   move {x, y, ms?}   click {n, name, words?}   type {text, msPerKey?}   key {key, mods?, presses?}
//   scroll {dy, ms?, x?, y?}   select {n|name, value}   wait {ms}|{text, limit?}|{quiet, limit?}

import AppKit
@preconcurrency import ApplicationServices
import CoreMedia
import ImageIO
import os
import ScreenCaptureKit
import UniformTypeIdentifiers

let VERSION = "1"

struct Refusal: LocalizedError {
  let message: String
  init(_ message: String) { self.message = message }
  var errorDescription: String? { message }
}

let outputLock = NSLock()
func writeLine(_ object: [String: Any]) {
  guard var line = try? JSONSerialization.data(withJSONObject: object, options: [.withoutEscapingSlashes]) else { return }
  line.append(0x0A)
  // When kino is gone nobody reads this, and that is no reason to stop before the clean-up.
  outputLock.withLock { try? FileHandle.standardOutput.write(contentsOf: line) }
}

/// True once kino is gone or wants this program to end. Set from another thread, so that long work
/// on the main one stops too.
let leaving = OSAllocatedUnfairLock(initialState: false)
func isLeaving() -> Bool { leaving.withLock { $0 } }

func clean(_ text: String?) -> String { String((text ?? "").split(whereSeparator: \.isWhitespace).joined(separator: " ").prefix(80)) }
func round1(_ value: Double) -> Double { (value * 10).rounded() / 10 }
func pause(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1e9)) }
/// Slow, fast, slow: how a hand moves.
func ease(_ x: Double) -> Double { x < 0.5 ? 4 * x * x * x : 1 - pow(-2 * x + 2, 3) / 2 }

// MARK: - Accessibility

func get(_ element: AXUIElement, _ key: String) -> CFTypeRef? {
  var value: CFTypeRef?
  return AXUIElementCopyAttributeValue(element, key as CFString, &value) == .success ? value : nil
}
/// Many values in one question to the app. What it does not have is left out.
func get(_ element: AXUIElement, _ keys: [String]) -> [String: CFTypeRef] {
  var values: CFArray?
  guard AXUIElementCopyMultipleAttributeValues(element, keys as CFArray, [], &values) == .success, let values = values as [AnyObject]? else { return [:] }
  return Dictionary(uniqueKeysWithValues: zip(keys, values).filter { !isMissing($1) })
}
func isMissing(_ value: CFTypeRef) -> Bool {
  value is NSNull || (CFGetTypeID(value) == AXValueGetTypeID() && AXValueGetType(value as! AXValue) == .axError)
}
@discardableResult
func set(_ element: AXUIElement, _ key: String, _ value: CFTypeRef) -> Bool { AXUIElementSetAttributeValue(element, key as CFString, value) == .success }
func canSet(_ element: AXUIElement, _ key: String) -> Bool {
  var yes = DarwinBoolean(false)
  return AXUIElementIsAttributeSettable(element, key as CFString, &yes) == .success && yes.boolValue
}

func asElement(_ value: CFTypeRef?) -> AXUIElement? {
  guard let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
  return (value as! AXUIElement)
}
func asFrame(_ position: CFTypeRef?, _ size: CFTypeRef?) -> CGRect? {
  var frame = CGRect.zero
  guard let position, let size, CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID(),
        AXValueGetValue(position as! AXValue, .cgPoint, &frame.origin), AXValueGetValue(size as! AXValue, .cgSize, &frame.size) else { return nil }
  return frame
}
func text(_ element: AXUIElement, _ key: String) -> String { get(element, key) as? String ?? "" }
func number(_ element: AXUIElement, _ key: String) -> Double? { (get(element, key) as? NSNumber)?.doubleValue }
func child(_ element: AXUIElement, _ key: String) -> AXUIElement? { asElement(get(element, key)) }
func list(_ element: AXUIElement, _ key: String) -> [AXUIElement] { get(element, key) as? [AXUIElement] ?? [] }
func frame(_ element: AXUIElement) -> CGRect? {
  let values = get(element, ["AXPosition", "AXSize"])
  return asFrame(values["AXPosition"], values["AXSize"])
}
func put(_ window: AXUIElement, at place: CGPoint) {
  var place = place
  if let value = AXValueCreate(.cgPoint, &place) { set(window, "AXPosition", value) }
}
func put(_ window: AXUIElement, size: CGSize) {
  var size = size
  if let value = AXValueCreate(.cgSize, &size) { set(window, "AXSize", value) }
}
func actions(_ element: AXUIElement) -> [String] {
  var names: CFArray?
  return AXUIElementCopyActionNames(element, &names) == .success ? names as? [String] ?? [] : []
}
/// Off the main thread: a press on something that opens a menu or a question is answered only when
/// that is closed again. The time limit of all questions ends the wait, and the press still counts.
func perform(_ element: AXUIElement, _ action: String) async -> AXError {
  await withCheckedContinuation { done in
    DispatchQueue.global(qos: .userInitiated).async { done.resume(returning: AXUIElementPerformAction(element, action as CFString)) }
  }
}

// MARK: - Keys

/// The keys of a US keyboard: the number each has, and what it types with and without shift.
let KEY_CODES: [Character: (code: UInt16, shift: Bool)] = {
  let codes: [UInt16] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6, 18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24, 33, 30, 42, 41, 39, 43, 47, 44, 50]
  var keys: [Character: (code: UInt16, shift: Bool)] = [" ": (49, false)]
  for (text, shift) in [("abcdefghijklmnopqrstuvwxyz1234567890-=[]\\;',./`", false), ("ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()_+{}|:\"<>?~", true)] {
    for (character, code) in zip(text, codes) { keys[character] = (code, shift) }
  }
  return keys
}()

/// Keys with a name: the number, and the kind a recording keeps.
let NAMED_KEYS: [String: (code: UInt16, kind: String)] = [
  "enter": (36, "enter"), "tab": (48, "tab"), "space": (49, "space"), "escape": (53, "escape"), "backspace": (51, "delete"), "delete": (117, "delete"),
  "left": (123, "arrow"), "right": (124, "arrow"), "down": (125, "arrow"), "up": (126, "arrow"),
  "home": (115, "other"), "end": (119, "other"), "pageup": (116, "other"), "pagedown": (121, "other"),
]
let MODIFIERS: [String: CGEventFlags] = ["cmd": .maskCommand, "ctrl": .maskControl, "alt": .maskAlternate, "shift": .maskShift]

/// Only what sort of character it is: a recording never holds typed text.
func kind(of character: Character) -> String {
  guard let scalar = character.unicodeScalars.first else { return "other" }
  if character == " " { return "space" }
  if CharacterSet.letters.contains(scalar) { return "letter" }
  if CharacterSet.decimalDigits.contains(scalar) { return "digit" }
  return character.isASCII ? "punctuation" : "other"
}

// MARK: - Parameters

struct Params {
  let values: [String: Any]
  func number(_ key: String, _ range: ClosedRange<Double>) throws -> Double? {
    guard let value = values[key], !(value is NSNull) else { return nil }
    guard let number = (value as? NSNumber)?.doubleValue, range.contains(number) else { throw Refusal("\(key) must be a number from \(Int(range.lowerBound)) to \(Int(range.upperBound)).") }
    return number
  }
  func text(_ key: String) -> String? { values[key] as? String }
  func needed<T>(_ value: T?, _ key: String) throws -> T {
    guard let value else { throw Refusal("\(key) is missing.") }
    return value
  }
}

// MARK: - Finding an app

/// One copy of an app on this Mac, read from its files. Nothing here starts an app.
struct AppCopy {
  let url: URL, id: String, name: String, version: String, names: Set<String>
  /// What it calls itself, when that is not the name of its file.
  let label: String
  /// It opens any web page. An app that takes only its own links declares https and no more.
  let browser: Bool

  init?(_ url: URL) {
    guard url.pathExtension.lowercased() == "app", let info = NSDictionary(contentsOf: url.appendingPathComponent("Contents/Info.plist")), let id = info["CFBundleIdentifier"] as? String, !id.isEmpty else { return nil }
    let file = url.deletingPathExtension().lastPathComponent
    let named = ["CFBundleDisplayName", "CFBundleName"].compactMap { info[$0] as? String }.filter { !$0.isEmpty }
    self.url = url
    self.id = id
    name = file
    version = info["CFBundleShortVersionString"] as? String ?? info["CFBundleVersion"] as? String ?? ""
    names = Set((named + [file]).map { $0.lowercased() })
    label = named.contains { $0.lowercased() == file.lowercased() } ? "" : named.first ?? ""
    let schemes = (info["CFBundleURLTypes"] as? [[String: Any]] ?? []).flatMap { $0["CFBundleURLSchemes"] as? [String] ?? [] }.map { $0.lowercased() }
    let pages = (info["CFBundleDocumentTypes"] as? [[String: Any]] ?? []).contains { ($0["LSItemContentTypes"] as? [String] ?? []).contains("public.html") }
    let browses = (info["NSUserActivityTypes"] as? [String] ?? []).contains("NSUserActivityTypeBrowsingWeb")
    browser = schemes.contains("https") && (schemes.contains("file") || (pages && browses))
  }

  var path: String { url.path }
  /// When the program itself was last changed: a new build keeps its folder's old date.
  var modified: String {
    let program = Bundle(url: url)?.executableURL ?? url
    let date = (try? FileManager.default.attributesOfItem(atPath: program.path))?[.modificationDate] as? Date
    let format = ISO8601DateFormatter()
    format.timeZone = .current
    return date.map(format.string) ?? ""
  }
  func isSame(as other: URL?) -> Bool { other?.resolvingSymlinksInPath().path == url.resolvingSymlinksInPath().path }
  var running: NSRunningApplication? { NSRunningApplication.runningApplications(withBundleIdentifier: id).first { !$0.isTerminated && isSame(as: $0.bundleURL) } }
  /// Another copy of the same app that is open now.
  var otherRunning: NSRunningApplication? { NSRunningApplication.runningApplications(withBundleIdentifier: id).first { !$0.isTerminated && !isSame(as: $0.bundleURL) } }
}

/// The apps in the folders for apps and one folder deeper, and those that are open now.
func appsHere() -> [URL] {
  let files = FileManager.default
  func inside(_ folder: URL) -> [URL] { (try? files.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil, options: .skipsHiddenFiles)) ?? [] }
  var found = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }.compactMap(\.bundleURL)
  for folder in [files.homeDirectoryForCurrentUser.path + "/Applications", "/Applications", "/System/Applications", "/System/Cryptexes/App/System/Applications"] {
    for one in inside(URL(fileURLWithPath: folder)) { found += one.pathExtension == "app" ? [one] : inside(one).filter { $0.pathExtension == "app" } }
  }
  return found
}

/// How many letters to change to get from one word to the other.
func distance(_ a: String, _ b: String) -> Int {
  let b = Array(b)
  var row = Array(0...b.count)
  for (i, letter) in a.enumerated() {
    var corner = row[0]
    row[0] = i + 1
    for j in b.indices { (corner, row[j + 1]) = (row[j + 1], min(row[j] + 1, row[j + 1] + 1, corner + (letter == b[j] ? 0 : 1))) }
  }
  return row[b.count]
}

/// The app with this path, bundle id or name, and its other copies. An open one comes first.
func findApp(_ wanted: String) throws -> (chosen: AppCopy, others: [AppCopy]) {
  let wanted = wanted.trimmingCharacters(in: .whitespaces)
  guard !wanted.isEmpty else { throw Refusal("app is missing.") }
  func copies(_ id: String) -> [AppCopy] { NSWorkspace.shared.urlsForApplications(withBundleIdentifier: id).filter { !$0.path.contains("/.Trash/") }.compactMap(AppCopy.init) }
  var found: [AppCopy]
  if wanted.contains("/") {
    guard let one = AppCopy(URL(fileURLWithPath: (wanted as NSString).expandingTildeInPath)) else { throw Refusal("There is no Mac app at \(wanted.prefix(300)).") }
    found = [one]
  } else {
    let want = (wanted.lowercased().hasSuffix(".app") ? String(wanted.dropLast(4)) : wanted).lowercased()
    let all = appsHere().compactMap(AppCopy.init)
    found = copies(wanted) + all.filter { $0.id.lowercased() == wanted.lowercased() || $0.names.contains(want) }
    if found.isEmpty {
      let near = all.map { app in (app.name, app.names.map { distance($0, want) }.min() ?? 99, app.names.contains { min($0.count, want.count) > 2 && ($0.contains(want) || want.contains($0)) }) }
      let close = near.filter { $0.1 <= max(1, want.count / 3) || $0.2 }.sorted { $0.1 < $1.1 }.map(\.0).reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }
      throw Refusal("No app called \"\(clean(wanted))\" is on this Mac. " + (close.isEmpty ? "Give its path, or its name as the Applications folder shows it." : "Close matches: \(close.prefix(5).joined(separator: ", "))."))
    }
  }
  let chosen = found.first { $0.running != nil } ?? found[0]
  let others = (found + copies(chosen.id)).reduce(into: [AppCopy]()) { kept, one in
    if !one.isSame(as: chosen.url), !kept.contains(where: { $0.isSame(as: one.url) }) { kept.append(one) }
  }
  return (chosen, Array(others.prefix(10)))
}

func inspect(_ params: Params) throws -> [String: Any] {
  let (app, others) = try findApp(params.needed(params.text("app"), "app"))
  return ["name": app.name, "label": app.label, "browser": app.browser, "id": app.id, "version": app.version, "modified": app.modified, "path": app.path, "running": app.running != nil,
          "others": others.map { ["path": $0.path, "version": $0.version] }, "trusted": AXIsProcessTrusted()]
}

// MARK: - What is in the window

/// A part of the window that scrolls.
struct Scroller {
  let area: AXUIElement, box: CGRect
  /// Its scroll bar, how far along that is (0 to 1), and how many points there are to scroll.
  func bar() -> (element: AXUIElement, value: Double, room: Double)? {
    guard let bar = child(area, "AXVerticalScrollBar"), let value = number(bar, "AXValue") else { return nil }
    var height = list(area, "AXContents").first.flatMap(frame)?.height ?? 0
    if height <= box.height, let track = frame(bar)?.height, let knob = list(bar, "AXChildren").first(where: { text($0, "AXRole") == "AXValueIndicator" }).flatMap(frame)?.height, knob > 0 { height = box.height * track / knob }
    return (bar, value, max(0, height - box.height))
  }
}

struct Thing {
  enum Unseen: String, CaseIterable { case hidden, offscreen, covered }
  let element: AXUIElement
  let kind: String, name: String, words: String
  /// All of it, and the part that can be seen.
  let full: CGRect, box: CGRect
  let unseen: Unseen?
  let scroller: Scroller?, table: AXUIElement?
}

/// One reading of the window: what a person could press or read, in points from its top left.
struct Survey {
  static let keys = ["AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXPlaceholderValue", "AXHelp", "AXIdentifier", "AXEnabled", "AXPosition", "AXSize", "AXChildren"]
  static let windowButtons: Set<String> = ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"]
  /// Their value or what is in them is what someone typed or chose, so nothing in them is read.
  static let closedKinds: Set<String> = ["field", "password", "slider", "select", "menu"]

  struct Place {
    var clip: CGRect
    var scroller: Scroller?, table: AXUIElement?
    var covered = false, tabs = false
  }

  var things: [Thing] = []
  var scrollers: [Scroller] = []
  /// Too much in the window to read it all in time.
  var partial = false
  let window: CGRect
  private var read = 0
  private let end = Date().addingTimeInterval(3)

  init(_ element: AXUIElement, _ window: CGRect) {
    self.window = window
    _ = walk(element, Place(clip: CGRect(origin: .zero, size: window.size)), 0)
  }

  static func kind(_ role: String, _ subrole: String, _ place: Place) -> String? {
    if subrole == "AXSecureTextField" { return "password" }
    if subrole == "AXSwitch" { return "switch" }
    if subrole == "AXTabButton" || (role == "AXRadioButton" && place.tabs) { return "tab" }
    if role == "AXRow" { return place.table == nil ? nil : "row" }
    return ["AXButton": "button", "AXDisclosureTriangle": "button", "AXLink": "link", "AXCheckBox": "checkbox", "AXRadioButton": "radio", "AXMenuButton": "menu", "AXPopUpButton": "select",
            "AXTextField": "field", "AXTextArea": "field", "AXComboBox": "field", "AXSearchField": "field", "AXSlider": "slider", "AXIncrementor": "slider"][role]
  }

  /// Reads one element and all in it, and answers the words in it.
  private mutating func walk(_ element: AXUIElement, _ place: Place, _ depth: Int) -> String {
    read += 1
    guard read < 5000, depth < 60, Date() < end, !isLeaving() else { partial = true; return "" }
    let values = get(element, Survey.keys)
    let role = values["AXRole"] as? String ?? "", subrole = values["AXSubrole"] as? String ?? ""
    if Survey.windowButtons.contains(subrole) || ["AXScrollBar", "AXMenu"].contains(role) { return "" }
    let full = (asFrame(values["AXPosition"], values["AXSize"]) ?? .zero).offsetBy(dx: -window.minX, dy: -window.minY)
    let kind = Survey.kind(role, subrole, place), at = things.count
    let title = clean(values["AXTitle"] as? String), about = clean(values["AXDescription"] as? String)

    if role == "AXStaticText" {
      let words = [clean(get(element, "AXValue") as? String), title, about].first { !$0.isEmpty } ?? ""
      if !words.isEmpty { add(element, "text", words, "", full, place, values, at) }
      return words
    }

    var inner = place
    inner.tabs = role == "AXTabGroup"
    if role == "AXScrollArea" {
      let scroller = Scroller(area: element, box: full)
      scrollers.append(scroller)
      inner.scroller = scroller
      inner.clip = place.clip.intersection(full)
    }
    var children = kind.map(Survey.closedKinds.contains) == true ? [] : values["AXChildren"] as? [AXUIElement] ?? []
    if role == "AXTable" || role == "AXOutline" {
      inner.table = element
      // A long list names all its rows. Those that show are enough then.
      if children.count > 300 { children = list(element, "AXVisibleRows") }
    }
    let sheet = role == "AXWindow" || role == "AXSheet" ? children.first { text($0, "AXRole") == "AXSheet" } : nil
    let words = children.map { one -> String in
      inner.covered = place.covered || (sheet != nil && !CFEqual(one, sheet))
      return walk(one, inner, depth + 1)
    }.filter { !$0.isEmpty }.joined(separator: " ")

    guard let kind else {
      let seen = [words, title, about].first { !$0.isEmpty } ?? ""
      if depth > 0, !seen.isEmpty, ["AXGroup", "AXImage", "AXCell"].contains(role), !things[at...].contains(where: { $0.kind != "text" }), actions(element).contains("AXPress") {
        add(element, "clickable", clean(about.isEmpty ? seen : about), clean(seen), full, place, values, at)
      } else if depth > 0, words.isEmpty, !seen.isEmpty, role != "AXSheet" {
        add(element, "text", seen, "", full, place, values, at)
      }
      return seen
    }
    let seen = clean(kind == "select" ? get(element, "AXValue") as? String : Survey.closedKinds.contains(kind) && kind != "menu" ? "" : title.isEmpty ? words : title)
    let label = about.isEmpty && title.isEmpty ? child(element, "AXTitleUIElement").map { clean([text($0, "AXValue"), text($0, "AXTitle")].first { !$0.isEmpty }) } ?? "" : ""
    let identifier = values["AXIdentifier"] as? String ?? ""
    let name = [about, title, label, seen, clean(values["AXPlaceholderValue"] as? String), clean(values["AXHelp"] as? String), identifier.hasPrefix("_NS") ? "" : clean(identifier)].first { !$0.isEmpty } ?? ""
    if kind != "row" || !name.isEmpty { add(element, kind, name, seen, full, place, values, at) }
    return seen
  }

  private mutating func add(_ element: AXUIElement, _ kind: String, _ name: String, _ words: String, _ full: CGRect, _ place: Place, _ values: [String: CFTypeRef], _ at: Int) {
    let box = full.intersection(place.clip)
    var unseen: Thing.Unseen?
    if full.width < 2 || full.height < 2 || (kind != "text" && values["AXEnabled"] as? Bool == false) { unseen = .hidden }
    else if place.covered { unseen = .covered }
    else if box.isNull || box.width < 4 || box.height < 4 { unseen = .offscreen }
    things.insert(Thing(element: element, kind: kind, name: name, words: words == name ? "" : words, full: full, box: box, unseen: unseen, scroller: place.scroller, table: place.table), at: at)
  }

  var controls: [Thing] { things.filter { $0.kind != "text" } }

  /// The same name first, then names that start with it, then names that contain it. Kind "text"
  /// finds plain words.
  func matching(_ name: String, _ kind: String?) throws -> [Thing] {
    let want = clean(name).lowercased()
    guard !want.isEmpty else { throw Refusal("Give the name of what to find.") }
    let list = kind == "text" ? things.filter { $0.kind == "text" } : controls.filter { kind == nil || $0.kind == kind }
    let tests: [(String) -> Bool] = [{ $0 == want }, { $0.hasPrefix(want) }, { $0.contains(want) }]
    for test in tests {
      let found = list.filter { test($0.name.lowercased()) || test($0.words.lowercased()) }
      if !found.isEmpty { return found }
    }
    return []
  }

  func thing(_ element: AXUIElement) -> Thing? { things.first { CFEqual($0.element, element) } }

  func shows(_ text: String) -> Bool {
    let want = clean(text).lowercased()
    return things.contains { $0.unseen != .hidden && ($0.name.lowercased().contains(want) || $0.words.lowercased().contains(want)) }
  }

  /// Changes when anything in the window does.
  var mark: Int { things.map { "\($0.kind) \($0.name) \($0.words) \($0.full)" }.hashValue }
}

// MARK: - The app

/// The app that is open now.
@MainActor
final class Filmed {
  let app: NSRunningApplication, name: String, id: String
  let tree: AXUIElement
  /// kino opened it, so kino also moves its windows out of the way and quits it. A person's own app
  /// is only used where it stands.
  let ours: Bool
  var window: AXUIElement
  var number = 0
  /// Where the windows of an app that kino opened stood before kino moved them.
  var places: [(window: AXUIElement, frame: CGRect)] = []
  /// The file that says so for the next kino-apps, should this one end without moving them back.
  let keep: URL?
  var watcher: AXObserver?
  var woken = false
  private var size = CGSize.zero, top = 0.0

  init(_ app: NSRunningApplication, name: String, id: String, ours: Bool, keep: URL? = nil) {
    self.app = app
    self.ours = ours
    self.keep = keep
    (self.name, self.id) = (name, id)
    tree = AXUIElementCreateApplication(app.processIdentifier)
    window = tree
    if ours { writeDown() }
  }

  /// The size of the window and its title bar. Reading the bar takes many questions, so that is
  /// done again only when the window has another size, or when kino looks.
  func shape(anew: Bool = false) -> [String: Any] {
    guard let now = frame(window)?.size else { return [:] }
    if anew || now != size { (size, top) = (now, titleBar()) }
    return ["width": size.width, "height": size.height, "top": top]
  }

  /// The largest window that is not in the Dock. The window of a hidden app does not call itself a
  /// standard one, but it has a close button, and a start picture has none.
  func largest(standard: Bool) -> AXUIElement? {
    list(tree, "AXWindows").filter { get($0, "AXMinimized") as? Bool != true && (!standard || text($0, "AXSubrole") == "AXStandardWindow" || (app.isHidden && child($0, "AXCloseButton") != nil)) }
      .compactMap { one in frame(one).map { (one, $0.width * $0.height) } }.max { $0.1 < $1.1 }?.0
  }

  /// The number macOS gives the window, found by its place: the front one when two are alike.
  func findNumber() -> Int? {
    guard let place = frame(window), let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else { return nil }
    let mine = all.first { one in
      guard one[kCGWindowOwnerPID as String] as? Int32 == app.processIdentifier, one[kCGWindowLayer as String] as? Int == 0,
            let bounds = one[kCGWindowBounds as String] as? NSDictionary, let box = CGRect(dictionaryRepresentation: bounds) else { return false }
      return abs(box.minX - place.minX) < 2 && abs(box.minY - place.minY) < 2 && abs(box.width - place.width) < 2 && abs(box.height - place.height) < 2
    }
    return mine?[kCGWindowNumber as String] as? Int
  }

  /// The height of the title bar. 0 when the app draws there itself, such as a toolbar.
  func titleBar() -> Double {
    guard let place = frame(window), let button = child(window, "AXCloseButton").flatMap(frame) else { return 0 }
    let bar = (2 * (button.midY - place.minY)).rounded(), title = child(window, "AXTitleUIElement")
    // A group can reach behind the bar and still have nothing there, so its parts are asked.
    func draws(_ one: AXUIElement, _ depth: Int) -> Bool {
      let role = text(one, "AXRole")
      if Survey.windowButtons.contains(text(one, "AXSubrole")) || ["AXStaticText", "AXImage"].contains(role) || title.map({ CFEqual($0, one) }) == true { return false }
      guard let own = frame(one), own.height > 0, own.minY < place.minY + bar - 4 else { return false }
      return role != "AXGroup" || (depth < 8 && list(one, "AXChildren").contains { draws($0, depth + 1) })
    }
    let drawn = list(window, "AXChildren").contains { draws($0, 0) }
    return drawn || bar < 0 || bar > 100 ? 0 : bar
  }

  func remember(_ window: AXUIElement) {
    guard !knows(window), let place = frame(window) else { return }
    places.append((window, place))
    writeDown()
  }
  func knows(_ window: AXUIElement) -> Bool { places.contains { CFEqual($0.window, window) } }

  func writeDown() {
    guard let keep else { return }
    let windows: [[String: Any]] = places.map { ["title": text($0.window, "AXTitle"), "x": $0.frame.minX, "y": $0.frame.minY, "width": $0.frame.width, "height": $0.frame.height] }
    let note: [String: Any] = ["pid": Int(app.processIdentifier), "id": id, "name": name, "places": windows]
    try? JSONSerialization.data(withJSONObject: note).write(to: keep, options: .atomic)
  }
  func forget() { if let keep { try? FileManager.default.removeItem(at: keep) } }

  /// Puts every window back where the app itself had it, and says whether all are on the screen.
  func putBack() -> Bool {
    var back = true
    for (window, place) in places {
      let home = onScreen(place)
      guard let now = frame(window) else {
        // Closed by now, or the app hangs and answers nothing at all.
        if text(tree, "AXRole").isEmpty { back = false }
        continue
      }
      if abs(now.minX - home.minX) > 1 || abs(now.minY - home.minY) > 1 { put(window, at: home.origin) }
      if now.size != home.size { put(window, size: home.size) }
      if let now = frame(window), onScreen(now) != now { back = false }
    }
    return back
  }

  /// Does the app ask the person something, such as whether to save?
  func asks() -> Bool {
    list(tree, "AXWindows").contains { one in get(one, "AXModal") as? Bool == true || list(one, "AXChildren").contains { text($0, "AXRole") == "AXSheet" } }
  }
}

func displays() -> [CGRect] {
  var ids = [CGDirectDisplayID](repeating: 0, count: 16), count: UInt32 = 0
  CGGetActiveDisplayList(16, &ids, &count)
  return ids.prefix(Int(count)).map(CGDisplayBounds)
}

/// This place when a person could take the window by its title bar there. Else, because that
/// display is gone or the app keeps the corner as its place, the middle of the main display.
func onScreen(_ place: CGRect) -> CGRect {
  let bar = CGRect(x: place.minX, y: place.minY, width: place.width, height: 28)
  if displays().contains(where: { one in let seen = one.intersection(bar); return seen.width >= 80 && seen.height >= 20 }) { return place }
  let main = CGDisplayBounds(CGMainDisplayID()).insetBy(dx: 40, dy: 60)
  let size = CGSize(width: min(place.width, main.width), height: min(place.height, main.height))
  return CGRect(origin: CGPoint(x: (main.midX - size.width / 2).rounded(), y: (main.midY - size.height / 2).rounded()), size: size)
}

/// Just inside the corner of the last display: a window put there reaches over no other display.
func corner() -> CGPoint {
  let last = displays().max { ($0.maxX, $0.maxY) < ($1.maxX, $1.maxY) } ?? .zero
  return CGPoint(x: last.maxX - 1, y: last.maxY - 1)
}

/// A key press, or the button or menu item that a key stands for.
struct Press {
  let name: String
  var words = "", near = false
  /// Pressed itself, in place of the key.
  var element: AXUIElement?
  var enabled = true
  /// kino cannot tell what the key does there, so the person is asked each time.
  var asks = false
  var item: [String: Any] { ["name": name, "words": words.isEmpty ? NSNull() : words, "near": near, "asks": asks] }
}

@MainActor
final class Apps {
  var filmed: Filmed?
  /// The app that the person brought to the front while kino used it.
  var taken: String?
  var opening = false
  /// While an app opens: its windows are shown by now, and the person went to it themselves.
  var shown = false, wanted = false
  var busy = false
  var closing: Task<String?, Never>?
  /// Brings back the windows of an app that the person took.
  var homecoming: Task<Void, Never>?
  /// Until when kino looks for windows the app opened, after macOS told of one.
  var lookingUntil = Date.distantPast
  var numbered: [AXUIElement] = []
  var newWindows: [String] = []
  var hand = CGPoint.zero
  var log: [[String: Any]] = []
  var activity: NSObjectProtocol?
  var lapse: DispatchWorkItem?
  let keyboard = CGEventSource(stateID: .privateState)

  nonisolated init() {}

  // MARK: Requests

  func handle(_ method: String, _ params: Params) async throws -> [String: Any] {
    busy = true
    stayAwake()
    defer {
      moveNewWindows()
      stayAwake()
      busy = false
    }
    log = []
    switch method {
    case "inspect": return try inspect(params)
    case "open": return try await open(params)
    case "close": return await close().map { ["stays": $0] } ?? [:]
    case "restore": return try await restore(params)
    case "goto": throw Refusal("An app has no addresses. Click through the app to get there.")
    case "reload": throw Refusal("An app has no reload. Use step wrap and then shoot to start it again.")
    case "back": throw Refusal("An app has no page to go back to. Click its own back button, or press its shortcut.")
    case "signIn": throw Refusal("Ask the person to sign in to the app themselves, then go on.")
    default: break
    }

    let filmed = try current()
    switch method {
    case "look": return try await look(params)
    case "find": return try await find(params)
    case "presses": return ["items": try pressed(keyName(params), mods(params)).map(\.item)]
    case "move": try await move(to: point(params), over: params.number("ms", 0...10_000))
    case "click": try await click(params)
    case "type": try await type(params, filmed)
    case "key": try await key(params, filmed)
    case "scroll": try await scroll(params)
    case "select": try await select(params)
    case "wait": return answer(filmed, try await wait(params))
    default: throw Refusal("Unknown method \(method).")
    }
    return answer(filmed)
  }

  func current() throws -> Filmed {
    if isLeaving() { throw Refusal("kino is closing the app.") }
    if let taken { throw Refusal("The person took the app: \(taken) is theirs now, and kino let go of it. Ask them before you film it again.") }
    guard let filmed else { throw Refusal("No app is open.") }
    if filmed.app.isTerminated { throw Refusal("\(filmed.name) quit. Send step shoot again to open it.") }
    if filmed.app.isHidden { throw Refusal("\(filmed.name) is hidden, and a hidden app gives no picture. Ask the person to show it again.") }
    return filmed
  }

  func place(_ filmed: Filmed) throws -> CGRect {
    guard let place = frame(filmed.window) else { throw Refusal("The window of \(filmed.name) is closed, or the app does not answer. Send step shoot again.") }
    return place
  }

  func survey() throws -> Survey {
    let filmed = try current()
    return Survey(filmed.window, try place(filmed))
  }

  /// Which window it is, what was done to it, and which windows opened on their own since the last answer.
  func answer(_ filmed: Filmed, _ more: [String: Any] = [:]) -> [String: Any] {
    moveNewWindows()
    var result = more.merging(filmed.shape()) { $1 }
    result["ours"] = filmed.ours
    result["url"] = "app:" + filmed.id
    result["title"] = title(filmed)
    result["pointer"] = log
    if !newWindows.isEmpty { result["windows"] = newWindows }
    newWindows = []
    return result
  }
  func title(_ filmed: Filmed) -> String {
    let title = String(text(filmed.window, "AXTitle").prefix(120))
    return title.isEmpty ? filmed.name : title
  }

  /// macOS slows the timers of a program nobody sees, and the film with them. This holds that off
  /// while kino uses the app, and for 20 seconds after.
  func stayAwake() {
    if activity == nil { activity = ProcessInfo.processInfo.beginActivity(options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical], reason: "kino films an app") }
    lapse?.cancel()
    let next = DispatchWorkItem { [weak self] in
      if let held = self?.activity { ProcessInfo.processInfo.endActivity(held) }
      self?.activity = nil
    }
    lapse = next
    DispatchQueue.main.asyncAfter(deadline: .now() + 20, execute: next)
  }

  // MARK: Opening

  func open(_ params: Params) async throws -> [String: Any] {
    let path = try params.needed(params.text("path"), "path"), id = try params.needed(params.text("id"), "id")
    let running = try params.needed(params.values["running"] as? Bool, "running"), keep = URL(fileURLWithPath: try params.needed(params.text("keep"), "keep"))
    let size = CGSize(width: try params.number("width", 320...3840) ?? 1280, height: try params.number("height", 240...2400) ?? 800)
    guard path.hasPrefix("/"), let copy = AppCopy(URL(fileURLWithPath: path)) else { throw Refusal("There is no Mac app at \(path.prefix(300)).") }
    guard AXIsProcessTrusted() else { throw Refusal("kino may not use other apps yet. Ask the person to turn on kino in System Settings, Privacy & Security, Accessibility. Then send this shoot again.") }
    _ = await close()
    if let other = copy.otherRunning { throw Refusal("Another copy of \(copy.name) is open, from \(other.bundleURL?.path ?? "another place"). Film that one, or ask the person to quit it.") }
    // The person said yes to this app, open or not open as it was then.
    guard copy.id == id, (copy.running != nil) == running else { throw changed(copy) }
    (opening, shown, wanted) = (true, false, false)
    defer { opening = false }
    do {
      let filmed: Filmed
      if let app = copy.running { filmed = try standing(app, copy) } else { filmed = try await start(copy, size, keep) }
      if get(filmed.tree, "AXManualAccessibility") as? Bool != true, set(filmed.tree, "AXManualAccessibility", kCFBooleanTrue) {
        // An app built on a web browser reads out its window only when asked, and needs a moment.
        filmed.woken = true
        for _ in 0..<20 where !isLeaving() { await pause(0.05) }
      }
      if wanted { release(filmed) }
      let place = try place(current())
      hand = CGPoint(x: (place.width / 2).rounded(), y: (place.height * 0.6).rounded())
      return answer(filmed, ["window": filmed.number])
    } catch {
      _ = await close()
      throw error
    }
  }

  func changed(_ copy: AppCopy) -> Refusal {
    Refusal("\(copy.name) was opened, closed or replaced since the person was asked, so kino did not touch it. Send this shoot again: kino then asks about it as it is now.")
  }

  /// The person's own app, as it stands.
  func standing(_ app: NSRunningApplication, _ copy: AppCopy) throws -> Filmed {
    let filmed = Filmed(app, name: copy.name, id: copy.id, ours: false)
    if app.isHidden { throw Refusal("\(copy.name) is open but hidden, and a hidden app gives no picture. Ask the person to show it.") }
    guard let window = filmed.largest(standard: true) else { throw Refusal("\(copy.name) is open but has no window on this desktop. Ask the person to open the window to film.") }
    filmed.window = window
    guard let number = filmed.findNumber() else { throw Refusal("The window of \(copy.name) is not on the screen, so it cannot be filmed. Ask the person to show it.") }
    filmed.number = number
    self.filmed = filmed
    return filmed
  }

  /// Opens the app hidden, and moves its windows away in the moment they are shown.
  func start(_ copy: AppCopy, _ size: CGSize, _ keep: URL) async throws -> Filmed {
    let setup = NSWorkspace.OpenConfiguration(), before = NSWorkspace.shared.frontmostApplication
    let open = Set(NSWorkspace.shared.runningApplications.map(\.processIdentifier))
    setup.activates = false
    setup.hides = true
    setup.addsToRecentItems = false
    setup.promptsUserIfNeeded = false
    let app: NSRunningApplication
    do { app = try await NSWorkspace.shared.openApplication(at: copy.url, configuration: setup) } catch { throw Refusal("\(copy.name) did not open: \(error.localizedDescription)") }
    // The person opened it in the same moment.
    if open.contains(app.processIdentifier) { throw changed(copy) }

    let filmed = Filmed(app, name: copy.name, id: copy.id, ours: true, keep: keep), begun = Date()
    self.filmed = filmed
    var window: AXUIElement?
    while window == nil {
      if app.isTerminated { throw Refusal("\(copy.name) quit right after it opened. Ask the person to open it themselves; kino then films it where it stands.") }
      if isLeaving() || Date().timeIntervalSince(begun) > 15 { throw Refusal("\(copy.name) showed no window in 15 seconds. Ask the person to open the window to film; kino then films it where it stands.") }
      await pause(0.01)
      window = filmed.largest(standard: Date().timeIntervalSince(begun) < 5)
    }
    guard let window else { return filmed }
    filmed.window = window
    // Other windows that the app opens again come in this moment, still hidden.
    if app.isHidden { await pause(0.3) }
    await watch(filmed)
    for one in list(filmed.tree, "AXWindows") { filmed.remember(one) }
    put(window, size: size)
    app.unhide()
    shown = true
    // Showing an app puts its windows back where they were, so this moves them until they stay.
    await keepAway(filmed)
    put(window, size: size)
    if app.isActive, !wanted { before?.activate() }
    guard let place = frame(window), isAway(place) else { throw Refusal("\(copy.name) does not let its window be moved away, so filming it would cover the person's work. Ask them to open it themselves; kino then films it where it stands.") }
    // The list of windows on the screen shows the new size a moment later than the app does.
    var number = filmed.findNumber()
    let asked = Date()
    while number == nil, Date().timeIntervalSince(asked) < 1, !isLeaving() {
      await pause(0.02)
      number = filmed.findNumber()
    }
    guard let number else { throw Refusal("The window of \(copy.name) cannot be filmed: macOS does not list it.") }
    filmed.number = number
    return filmed
  }

  func isAway(_ place: CGRect) -> Bool { abs(place.minX - corner().x) <= 60 }

  /// Holds the windows of an app that kino opened at the corner for a second.
  func keepAway(_ filmed: Filmed) async {
    let begun = Date()
    while Date().timeIntervalSince(begun) < 1, !isLeaving(), self.filmed === filmed {
      for (one, _) in filmed.places { if let place = frame(one), !isAway(place) { put(one, at: corner()) } }
      await pause(0.002)
    }
  }

  /// A display came or went, so macOS moved windows and the corner is another one.
  func displaysChanged() {
    guard let filmed, filmed.ours, !opening else { return }
    Task { await keepAway(filmed) }
  }

  /// Hears of a window that the app opens later, before it covers the person's work.
  func watch(_ filmed: Filmed) async {
    let heard: AXObserverCallback = { _, _, _, me in
      guard let me else { return }
      MainActor.assumeIsolated { Unmanaged<Apps>.fromOpaque(me).takeUnretainedValue().appeared() }
    }
    var watcher: AXObserver?
    guard AXObserverCreate(filmed.app.processIdentifier, heard, &watcher) == .success, let watcher else { return }
    // An app that still starts can say no at first. Without this, each request looks for new ones.
    for _ in 0..<20 {
      if AXObserverAddNotification(watcher, filmed.tree, kAXWindowCreatedNotification as CFString, Unmanaged.passUnretained(self).toOpaque()) == .success { break }
      await pause(0.05)
    }
    CFRunLoopAddSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(watcher), .commonModes)
    filmed.watcher = watcher
  }

  /// The app is asked for a second, because a busy one does not name its new window at once.
  func appeared() {
    let looks = lookingUntil > Date()
    lookingUntil = Date().addingTimeInterval(1)
    moveNewWindows()
    if looks { return }
    Task {
      while Date() < lookingUntil, !isLeaving() {
        await pause(0.05)
        moveNewWindows()
      }
    }
  }

  func moveNewWindows() {
    guard let filmed, filmed.ours, !filmed.places.isEmpty else { return }
    for window in list(filmed.tree, "AXWindows") {
      if !filmed.knows(window), text(window, "AXRole") == "AXWindow" {
        filmed.remember(window)
        let title = clean(text(window, "AXTitle"))
        if filmed.knows(window), !opening, newWindows.count < 10 { newWindows.append(title.isEmpty ? "a window without a title" : title) }
      }
      // An app can put its window in the middle once more, after kino moved it.
      if filmed.knows(window), let place = frame(window), !isAway(place) { put(window, at: corner()) }
    }
  }

  // MARK: Letting go

  func unwatch(_ filmed: Filmed) {
    if let watcher = filmed.watcher { CFRunLoopRemoveSource(CFRunLoopGetMain(), AXObserverGetRunLoopSource(watcher), .commonModes) }
    filmed.watcher = nil
    if filmed.woken { set(filmed.tree, "AXManualAccessibility", kCFBooleanFalse) }
  }

  /// The person brought an app that kino opened to the front.
  func activated(_ app: NSRunningApplication?) {
    guard let filmed, filmed.ours, app?.processIdentifier == filmed.app.processIdentifier else { return }
    if !opening { return release(filmed) }
    // An app also comes to the front by itself when it opens. The person clicks it or uses cmd+tab.
    let since = { CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: $0) }
    if shown, min(since(.leftMouseDown), since(.flagsChanged)) < 0.7 { wanted = true }
  }

  /// It is theirs from here on.
  func release(_ filmed: Filmed) {
    self.filmed = nil
    taken = filmed.name
    unwatch(filmed)
    homecoming = Task { if await bringBack(filmed) { filmed.forget() } }
  }

  /// Puts the windows back until they stay: showing an app moves them once more. False when they
  /// are still not on the screen after three seconds.
  func bringBack(_ filmed: Filmed) async -> Bool {
    let begun = Date()
    var steady = 0
    while !filmed.app.isTerminated, Date().timeIntervalSince(begun) < (isLeaving() ? 2 : 3) {
      steady = filmed.putBack() && !filmed.app.isHidden ? steady + 1 : 0
      if steady >= 10 { return true }
      await pause(0.03)
    }
    return filmed.app.isTerminated || steady > 0
  }

  /// The kino-apps before this one ended without its clean-up. The app stays open, because the
  /// person can have used it since then.
  func restore(_ params: Params) async throws -> [String: Any] {
    let keep = URL(fileURLWithPath: try params.needed(params.text("keep"), "keep"))
    let note = (try? Data(contentsOf: keep)).flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any] ?? [:]
    let id = note["id"] as? String ?? "", name = note["name"] as? String ?? id
    guard let app = (note["pid"] as? Int32).flatMap(NSRunningApplication.init(processIdentifier:)), !app.isTerminated, app.bundleIdentifier == id else {
      try? FileManager.default.removeItem(at: keep)
      return [:]
    }
    guard AXIsProcessTrusted() else { throw Refusal("kino may not use other apps now, so it could not bring \(name) back.") }
    var left = (note["places"] as? [[String: Any]] ?? []).compactMap { one -> (title: String, frame: CGRect)? in
      let sides = ["x", "y", "width", "height"].compactMap { (one[$0] as? NSNumber)?.doubleValue }
      return sides.count == 4 ? (one["title"] as? String ?? "", CGRect(x: sides[0], y: sides[1], width: sides[2], height: sides[3])) : nil
    }
    let filmed = Filmed(app, name: name, id: id, ours: false)
    // kino opens an app hidden, and can have ended before it was shown. A hidden app says where
    // its windows were put, not where they come up.
    app.unhide()
    await pause(0.3)
    guard !text(filmed.tree, "AXRole").isEmpty else { throw Refusal("\(name) does not answer.") }
    for window in list(filmed.tree, "AXWindows") {
      guard let now = frame(window), onScreen(now) != now else { continue }
      let title = text(window, "AXTitle"), at = left.firstIndex { $0.title == title } ?? left.indices.first
      filmed.places.append((window, at.map { left.remove(at: $0).frame } ?? now))
    }
    guard await bringBack(filmed) else { throw Refusal("The window of \(name) did not come back.") }
    try? FileManager.default.removeItem(at: keep)
    return ["back": "\(name) is still open, and its window is back on the screen. Tell the person."]
  }

  /// Ends the app if kino opened it. One that stays open, because it asks about unsaved work, is
  /// shown to the person where it first stood, and the answer says so. Asked twice, both wait for
  /// the same end.
  func close() async -> String? {
    if let closing { return await closing.value }
    let work = Task { await letGo() }
    closing = work
    defer { closing = nil }
    return await work.value
  }

  private func letGo() async -> String? {
    await homecoming?.value
    homecoming = nil
    taken = nil
    numbered = []
    newWindows = []
    guard let filmed else { return nil }
    self.filmed = nil
    unwatch(filmed)
    let app = filmed.app, begun = Date()
    guard filmed.ours else { return nil }
    if !app.isTerminated {
      app.hide()
      _ = filmed.putBack()
      app.terminate()
    }
    var asks = false
    while !app.isTerminated, !asks, Date().timeIntervalSince(begun) < (isLeaving() ? 3 : 5) {
      await pause(0.05)
      asks = filmed.asks()
    }
    var back = true
    if !app.isTerminated {
      app.unhide()
      back = await bringBack(filmed)
    }
    if back { filmed.forget() }
    if app.isTerminated { return nil }
    let told = back ? "its window is back on the screen" : "kino could not bring its window back from past the corner of the screen. They can quit the app and open it again"
    return "\(filmed.name) is still open, and \(told): it did not quit, perhaps because it asks about unsaved work. Tell the person."
  }

  /// kino is gone: the same clean-up. A kino that still runs ends this program after 15 seconds
  /// (serve_session.rs), so an app that hangs gets short questions here. An app that still opens
  /// is waited for, or nobody would close it: nine seconds, and at most five for the clean-up.
  func leave() async {
    AXUIElementSetMessagingTimeout(AXUIElementCreateSystemWide(), 0.3)
    let begun = Date()
    while busy, Date().timeIntervalSince(begun) < 9 { await pause(0.02) }
    _ = await close()
    exit(0)
  }

  // MARK: Looking

  func item(_ thing: Thing) -> [String: Any] {
    let n: Int
    if let known = numbered.firstIndex(where: { CFEqual($0, thing.element) }) { n = known + 1 } else {
      numbered.append(thing.element)
      n = numbered.count
    }
    var item: [String: Any] = ["n": n, "kind": thing.kind, "name": thing.name, "box": [thing.box.minX, thing.box.minY, thing.box.width, thing.box.height].map { round1($0) }]
    if !thing.words.isEmpty { item["words"] = thing.words }
    return item
  }

  func show(_ things: [Thing], _ survey: Survey) -> [String: Any] {
    let seen = things.filter { $0.unseen == nil }
    var shown: [String: Any] = ["items": seen.prefix(80).map(item)]
    shown["hidden"] = Dictionary(uniqueKeysWithValues: Thing.Unseen.allCases.map { why in (why.rawValue, things.filter { $0.unseen == why }.count) })
    if seen.count > 80 { shown["more"] = seen.count - 80 }
    if survey.partial { shown["partial"] = true }
    return shown
  }

  func look(_ params: Params) async throws -> [String: Any] {
    let path = URL(fileURLWithPath: try params.needed(params.text("path"), "path")), filmed = try current()
    let image = try await picture(filmed, try params.number("maxWidth", 64...7680))
    let type = ["jpg", "jpeg"].contains(path.pathExtension.lowercased()) ? UTType.jpeg : UTType.png
    guard let file = CGImageDestinationCreateWithURL(path as CFURL, type.identifier as CFString, 1, nil) else { throw Refusal("The picture could not be saved.") }
    CGImageDestinationAddImage(file, image, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
    guard CGImageDestinationFinalize(file) else { throw Refusal("The picture could not be saved.") }

    let survey = try survey()
    numbered = []
    var seen = show(survey.controls, survey)
    let view = survey.window.height, main = survey.scrollers.compactMap { one in one.bar().map { (one, $0) } }.max { $0.0.box.width * $0.0.box.height < $1.0.box.width * $1.0.box.height }
    seen["scroll"] = main.map { one, bar in ["y": (bar.value * bar.room).rounded(), "height": (one.box.height + bar.room).rounded(), "view": one.box.height.rounded()] } ?? ["y": 0, "height": view, "view": view]
    seen["closedFrames"] = [String]()
    seen["url"] = "app:" + filmed.id
    seen["title"] = title(filmed)
    return seen.merging(filmed.shape(anew: true)) { $1 }
  }

  /// The whole window, also what is past the edge of the screen.
  func picture(_ filmed: Filmed, _ most: Double?) async throws -> CGImage {
    guard CGPreflightScreenCaptureAccess() else { throw Refusal("kino may not see the screen yet. Ask the person to turn on kino in System Settings, Privacy & Security, Screen & System Audio Recording. Then try again.") }
    return try await limited(10, "\(filmed.name) gave no picture.") {
      let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
      guard let window = content.windows.first(where: { Int($0.windowID) == filmed.number }) else { throw Refusal("The window of \(filmed.name) is closed. Send step shoot again.") }
      let filter = SCContentFilter(desktopIndependentWindow: window), setup = SCStreamConfiguration()
      let scale = min(Double(filter.pointPixelScale), (most ?? .infinity) / window.frame.width)
      setup.width = Int((window.frame.width * scale).rounded())
      setup.height = Int((window.frame.height * scale).rounded())
      setup.showsCursor = false
      setup.ignoreShadowsSingleWindow = true
      return try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: setup)
    }
  }

  func limited<T>(_ seconds: Double, _ late: String, _ work: @escaping @MainActor () async throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
      var open = true
      func finish(_ result: Result<T, Error>) {
        guard open else { return }
        open = false
        continuation.resume(with: result)
      }
      Task { @MainActor in do { finish(.success(try await work())) } catch { finish(.failure(error)) } }
      Task { @MainActor in
        await pause(seconds)
        finish(.failure(Refusal(late)))
      }
    }
  }

  func byNumber(_ n: Double, _ survey: Survey) throws -> Thing {
    let at = Int(n) - 1
    guard numbered.indices.contains(at), let thing = survey.thing(numbered[at]) else { throw Refusal("Nothing in the app has number \(Int(n)) now. Look again.") }
    return thing
  }

  func find(_ params: Params) async throws -> [String: Any] {
    let n = try params.number("n", 1...10_000), name = n == nil ? try params.needed(params.text("name"), "n or name") : ""
    let wanted = { (survey: Survey) in try n.map { [try self.byNumber($0, survey)] } ?? survey.matching(name, params.text("kind")) }
    var survey = try survey(), list = try wanted(survey)
    if !list.contains(where: { $0.unseen == nil }), let first = list.first(where: { $0.unseen == .offscreen }) {
      await reveal(first)
      survey = try self.survey()
      list = try wanted(survey)
    }
    return show(list, survey)
  }

  /// Scrolls a thing to the middle of the part it is in.
  func reveal(_ thing: Thing) async {
    if let scroller = thing.scroller, let bar = scroller.bar(), bar.room > 0, await glide(bar, thing.full.midY - scroller.box.midY, over: 0.5) {}
    else if actions(thing.element).contains("AXScrollToVisible") { _ = await perform(thing.element, "AXScrollToVisible") }
    await pause(0.3)
  }

  func wait(_ params: Params) async throws -> [String: Any] {
    let ms = try params.number("ms", 0...60_000)
    let end = Date().addingTimeInterval((try ms ?? params.number("limit", 0...60_000) ?? 10_000) / 1000)
    let wanted = params.text("text")
    guard ms != nil || wanted != nil || params.values["quiet"] as? Bool == true else { throw Refusal("wait needs ms, text or quiet: true.") }
    var mark: Int?, since = Date()
    while true {
      _ = try current()
      if ms == nil {
        let survey = try survey()
        if let wanted { if survey.shows(wanted) { return [:] } }
        else if survey.mark != mark { (mark, since) = (survey.mark, Date()) }
        else if Date().timeIntervalSince(since) > 0.5 { return ["quiet": true] }
      }
      let left = end.timeIntervalSinceNow
      if left <= 0 {
        if ms != nil { return [:] }
        if let wanted { throw Refusal("The app did not show \"\(clean(wanted))\" in time.") }
        return ["quiet": false]
      }
      await pause(min(left, 0.1))
    }
  }

  // MARK: Pointer

  func note(_ type: String, _ fields: [String: Any]) {
    let t = CMClockGetTime(CMClockGetHostTimeClock()).seconds
    log.append(["type": type, "t": t, "x": round1(hand.x), "y": round1(hand.y)].merging(fields) { $1 })
  }

  func point(_ params: Params) throws -> CGPoint {
    let size = try place(current()).size
    return CGPoint(x: try params.needed(params.number("x", 0...size.width), "x"), y: try params.needed(params.number("y", 0...size.height), "y"))
  }

  /// Does `step` 60 times a second for this long, with how far along it is (0 to 1).
  func animate(_ seconds: Double, _ step: (Double) -> Void) async {
    let start = ProcessInfo.processInfo.systemUptime, steps = max(1, Int((seconds * 60).rounded()))
    for i in 1...steps where !isLeaving() {
      let left = start + seconds * Double(i) / Double(steps) - ProcessInfo.processInfo.systemUptime
      // An app that takes a step slowly gets fewer of them, not a longer glide.
      if left < -1 / 60, i < steps { continue }
      await pause(left)
      step(Double(i) / Double(steps))
    }
  }

  func move(to end: CGPoint, over ms: Double? = nil) async throws {
    let start = hand, seconds = (ms ?? min(900, 200 + hypot(end.x - start.x, end.y - start.y) * 0.6)) / 1000
    await animate(seconds) { part in
      hand = CGPoint(x: start.x + (end.x - start.x) * ease(part), y: start.y + (end.y - start.y) * ease(part))
      note("move", [:])
    }
  }

  /// The thing that was chosen: the one with that number, still called the same, or when the app
  /// made it anew, one with exactly that name and those words.
  func exact(_ n: Double, _ name: String, _ words: String) async throws -> Thing {
    let find = { (survey: Survey) throws -> Thing in
      if let known = try? self.byNumber(n, survey) {
        guard known.name == name, known.words == words else { throw Refusal("\"\(name)\" has another name now (\"\(known.name)\"), so it was not pressed. Look again.") }
        return known
      }
      guard !name.isEmpty, let anew = survey.controls.first(where: { $0.name == name && $0.words == words && $0.unseen == nil }) else { throw Refusal("\"\(name)\" is not in the app now. Look again.") }
      return anew
    }
    var thing = try find(survey())
    if thing.unseen == .offscreen {
      await reveal(thing)
      thing = try find(survey())
    }
    guard thing.unseen == nil else { throw Refusal("\"\(name)\" cannot be pressed now: something covers it, or it is hidden or switched off.") }
    return thing
  }

  /// Moves the hand onto the thing that was chosen, and looks again before the press.
  func aim(at params: Params) async throws -> Thing {
    let name = try params.needed(params.text("name"), "name"), n = try params.needed(params.number("n", 1...10_000), "n")
    for _ in 0..<4 {
      let thing = try await exact(n, name, params.text("words") ?? "")
      let target = CGPoint(x: thing.box.midX, y: thing.box.midY)
      if hypot(target.x - hand.x, target.y - hand.y) < 2 { return thing }
      try await move(to: target)
      await pause(0.03)
    }
    throw Refusal("\"\(clean(name))\" keeps moving, so it was not clicked.")
  }

  func click(_ params: Params) async throws {
    let thing = try await aim(at: params), element = thing.element
    if ["select", "menu"].contains(thing.kind) { throw Refusal("A press there opens a menu in front of the person's work. Use select with its name and a value.") }
    let press: () async -> Bool
    if ["field", "password"].contains(thing.kind), canSet(element, "AXFocused") { press = { set(element, "AXFocused", kCFBooleanTrue) } }
    else if thing.kind == "row", let table = thing.table, canSet(table, "AXSelectedRows") { press = { set(table, "AXSelectedRows", [element] as CFArray) } }
    else if thing.kind == "row", canSet(element, "AXSelected") { press = { set(element, "AXSelected", kCFBooleanTrue) } }
    else if let action = ["AXPress", "AXPick", "AXConfirm"].first(where: actions(element).contains) { press = { [.success, .cannotComplete].contains(await perform(element, action)) } }
    else { throw Refusal("\"\(thing.name)\" cannot be pressed from behind: the app offers no way to press it without the person's own pointer. Press something else, or use a shortcut from its menus.") }
    await pause(0.03)
    note("down", ["button": "left", "clicks": 1])
    await pause(0.06)
    let done = await press()
    note("up", ["button": "left"])
    guard done else { throw Refusal("\(try current().name) did not take the press on \"\(thing.name)\". Look again.") }
    await pause(0.12)
  }

  /// dy above 0 goes down. The answer's scroll entries have the sign real scrolling has in a
  /// recording: below 0 going down.
  func scroll(_ params: Params) async throws {
    let survey = try survey(), size = survey.window.size
    let dy = try params.needed(params.number("dy", -100_000...100_000), "dy")
    let ms = try params.number("ms", 0...20_000) ?? min(1800, 400 + abs(dy) * 0.8)
    if let x = try params.number("x", 0...size.width), let y = try params.number("y", 0...size.height), hand != CGPoint(x: x, y: y) { try await move(to: CGPoint(x: x, y: y)) }
    let area = { (one: Scroller) in one.box.width * one.box.height }
    let bars = survey.scrollers.compactMap { one in one.bar().map { (one, $0) } }.filter { canSet($0.1.element, "AXValue") }
    // The smallest part under the hand, as a real wheel would take. Else the largest there is.
    guard let part = bars.filter({ $0.0.box.contains(hand) && $0.1.room > 0 }).min(by: { area($0.0) < area($1.0) }) ?? bars.max(by: { area($0.0) < area($1.0) }) else {
      throw Refusal("Nothing in this window scrolls from behind. Hover what to show by its name, which brings it into view.")
    }
    guard await glide(part.1, dy, over: ms / 1000) else { throw Refusal("This list does not scroll from behind. Hover what to show by its name, which brings it into view.") }
    await pause(0.1)
  }

  /// False when the list has room that way and did not move.
  func glide(_ bar: (element: AXUIElement, value: Double, room: Double), _ dy: Double, over seconds: Double) async -> Bool {
    let start = bar.value * bar.room, end = min(bar.room, max(0, start + dy))
    guard bar.room > 0, abs(end - start) >= 1 else { return true }
    var sent = 0
    await animate(seconds) { part in
      let next = Int(((start - end) * ease(part)).rounded())
      guard next != sent, set(bar.element, "AXValue", (start - Double(next)) / bar.room as CFNumber) else { return }
      note("scroll", ["dx": 0, "dy": next - sent])
      sent = next
    }
    return number(bar.element, "AXValue") != bar.value
  }

  // MARK: Menus and sliders

  func select(_ params: Params) async throws {
    let n = try params.number("n", 1...10_000), survey = try survey()
    let value = try params.needed(params.text("value") ?? (params.values["value"] as? NSNumber)?.stringValue, "value")
    let choices: Set<String> = ["select", "menu", "slider"]
    let found = try n.map { try byNumber($0, survey) } ?? survey.matching(params.needed(params.text("name"), "n or name"), nil).first { choices.contains($0.kind) }
    guard let thing = found else { throw Refusal("No menu in the app has that name.") }
    guard choices.contains(thing.kind) else { throw Refusal("select is for menus and sliders. Click this one instead.") }
    if thing.unseen == .hidden { throw Refusal("That menu is switched off.") }
    if thing.kind == "slider" { try await slide(thing, value) } else { try await choose(thing, value) }
    await pause(0.1)
  }

  func slide(_ thing: Thing, _ value: String) async throws {
    guard let start = number(thing.element, "AXValue"), canSet(thing.element, "AXValue") else { throw Refusal("\"\(thing.name)\" cannot be set from behind.") }
    let least = number(thing.element, "AXMinValue") ?? -.infinity, most = number(thing.element, "AXMaxValue") ?? .infinity
    guard let end = Double(value), end.isFinite, end >= least, end <= most else {
      throw Refusal(least.isFinite && most.isFinite ? "That slider takes a number from \(least) to \(most)." : "That slider takes a number.")
    }
    await animate(0.4) { part in set(thing.element, "AXValue", start + (end - start) * ease(part) as CFNumber) }
  }

  /// Picks from a menu. Many apps make the choices only when it opens, so then it is open for a
  /// moment, over whatever is on the screen there. An open menu has the keyboard, also of an app
  /// behind the others: what the person types then goes to the filmed app. So it opens when they rest.
  func choose(_ thing: Thing, _ value: String) async throws {
    let app = try current().tree
    let menu = { [thing.element, app].lazy.flatMap { list($0, "AXChildren") }.first { text($0, "AXRole") == "AXMenu" && !list($0, "AXChildren").isEmpty } }
    var open = menu(), pressed = false, opened = Date()
    if open == nil {
      guard let action = ["AXPress", "AXShowMenu"].first(where: actions(thing.element).contains) else { throw Refusal("\"\(thing.name)\" cannot be opened from behind.") }
      let asked = Date()
      while restSinceKey() < 1 {
        guard Date().timeIntervalSince(asked) < 8 else { throw Refusal("The person is typing, and an open menu would catch their keys. Nothing was picked. Try again in a moment.") }
        await pause(0.05)
      }
      pressed = true
      opened = Date()
      Task { _ = await perform(thing.element, action) }
      for _ in 0..<75 where open == nil {
        await pause(0.02)
        open = menu()
      }
    }
    guard let open else { throw Refusal("The menu \"\(thing.name)\" did not open.") }
    let want = clean(value).lowercased()
    let items = list(open, "AXChildren").filter { get($0, "AXEnabled") as? Bool != false && !text($0, "AXTitle").isEmpty }
    guard let item = items.first(where: { clean(text($0, "AXTitle")).lowercased() == want }) else {
      if pressed { _ = await perform(open, "AXCancel") }
      throw Refusal("That menu has no such choice. Its choices, in the app's own words: " + items.prefix(20).map { "\"\(clean(text($0, "AXTitle")))\"" }.joined(separator: ", "))
    }
    let result = await perform(item, "AXPress")
    guard [.success, .cannotComplete].contains(result) else {
      if pressed { _ = await perform(open, "AXCancel") }
      throw Refusal("\(try current().name) did not take that choice. Look again.")
    }
    if pressed, restSinceKey() < Date().timeIntervalSince(opened) {
      throw Refusal("The person typed while the menu was open, so their letters may be in \(try current().name). Look, put it right, then do this again.")
    }
  }

  /// Seconds since the person last pressed a key. Keys that kino sends do not count.
  func restSinceKey() -> Double { CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: .keyDown) }

  // MARK: Keyboard

  /// Straight to the app, never to the app the person types in.
  func send(_ app: NSRunningApplication, _ characters: String?, _ code: UInt16, _ flags: CGEventFlags, hold: Double) async {
    for down in [true, false] {
      guard let event = CGEvent(keyboardEventSource: keyboard, virtualKey: code, keyDown: down) else { continue }
      event.flags = flags
      if let characters {
        let units = Array(characters.utf16)
        event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
      }
      event.postToPid(app.processIdentifier)
      if down { await pause(hold) }
    }
  }

  enum Field { case line, lines, secret }
  func field(_ element: AXUIElement) -> Field? {
    if text(element, "AXSubrole") == "AXSecureTextField" { return .secret }
    return ["AXTextField": .line, "AXSearchField": .line, "AXComboBox": .line, "AXTextArea": .lines][text(element, "AXRole")]
  }

  let noPasswords = Refusal("That is a password field, and kino never types passwords. Ask the person to type it themselves, then go on.")

  /// What has the keyboard in the window that is filmed. In another window of the app, keys would
  /// land in something else of the person's.
  func focus(_ filmed: Filmed) throws -> AXUIElement? {
    guard let focus = child(filmed.tree, "AXFocusedUIElement") else { return nil }
    // An editor can hold a terminal. What is typed there runs on this Mac.
    var part: AXUIElement? = focus
    for _ in 0..<6 {
      guard let here = part else { break }
      let values = get(here, ["AXRole", "AXTitle", "AXDescription", "AXParent"])
      if ["AXWindow", "AXApplication"].contains(values["AXRole"] as? String ?? "") { break }
      let words = ["AXTitle", "AXDescription"].compactMap { values[$0] as? String }.joined(separator: " ").lowercased().split { !$0.isLetter }
      if words.contains("terminal") || words.contains("console") { throw Refusal("The keyboard is in a terminal inside \(filmed.name), and kino types nothing that runs as a command. Click another part of the window first.") }
      part = asElement(values["AXParent"])
    }
    if let window = child(focus, "AXWindow"), text(window, "AXRole") == "AXWindow", !CFEqual(window, filmed.window) { throw Refusal("The keyboard is in another window of \(filmed.name). Click a field in the window that kino films first.") }
    return focus
  }

  func type(_ params: Params, _ filmed: Filmed) async throws {
    let text = try params.needed(params.text("text"), "text"), gap = (try params.number("msPerKey", 0...2000) ?? 60) / 1000
    guard text.count <= 5000 else { throw Refusal("text is longer than 5000 characters.") }
    guard !text.contains("\t") else { throw Refusal("Typing never leaves the field. Send the key tab instead.") }
    let start = try focus(filmed)
    for (typed, character) in text.enumerated() {
      // Looked at before every character, because the app can move the keyboard elsewhere.
      let now = try focus(current())
      if let start, now.map({ CFEqual($0, start) }) != true { throw Refusal("The keyboard moved to another field in \(filmed.name), so kino stopped after \(typed) of \(text.count) characters. Look again.") }
      switch now.flatMap(field) {
      case nil: throw Refusal("Nothing in the app is ready for typing. Click a field first.")
      case .secret: throw noPasswords
      case .line where text.contains(where: \.isNewline): throw Refusal("That field takes one line. Type it without a line break, and send the key enter to finish it.")
      default: break
      }
      let hold = min(gap / 2, 0.04)
      if character.isNewline {
        // A new line, not the Enter that sends in many chats.
        note("key", ["key": "enter", "mods": ["shift"]])
        await send(filmed.app, nil, 36, .maskShift, hold: 0.03)
      } else {
        note("key", ["key": kind(of: character)])
        let key = KEY_CODES[character]
        await send(filmed.app, String(character), key?.code ?? 0, key?.shift == true ? .maskShift : [], hold: hold)
      }
      await pause(gap - hold)
    }
    await pause(0.05)
  }

  /// `enter` however it was written, and " " as `space`.
  func keyName(_ params: Params) throws -> String {
    let name = try params.needed(params.text("key"), "key")
    return name == " " ? "space" : NAMED_KEYS[name.lowercased()] == nil ? name : name.lowercased()
  }
  func mods(_ params: Params) throws -> Set<String> {
    let mods = Set(params.values["mods"] as? [String] ?? [])
    guard mods.isSubset(of: MODIFIERS.keys) else { throw Refusal("mods can hold cmd, ctrl, alt and shift.") }
    return mods
  }

  /// The item in the app's menus that has this shortcut. The first menu is Apple's own: sleep, log
  /// out. Menus that cannot be read to their end could hold it, so that is a refusal.
  func menuItem(_ name: String, _ mods: Set<String>, _ filmed: Filmed) throws -> Press? {
    let unread = Refusal("The menus of \(filmed.name) could not be read to the end, so kino cannot tell what this shortcut would press. Try again, or click it in the window.")
    guard let bar = child(filmed.tree, "AXMenuBar") else {
      if text(filmed.tree, "AXRole").isEmpty { throw unread }
      return nil
    }
    let letter = name.count == 1 && name.first?.isLetter == true, sign = !letter && name.count == 1 && name.first.flatMap { KEY_CODES[$0] }?.shift == true
    let shift = mods.contains("shift") || (letter && name != name.lowercased())
    let want = (shift ? 1 : 0) | (mods.contains("alt") ? 2 : 0) | (mods.contains("ctrl") ? 4 : 0) | (mods.contains("cmd") ? 0 : 8)
    var left = 3000
    func search(_ items: [AXUIElement]) throws -> Press? {
      for item in items {
        left -= 1
        let values = get(item, ["AXRole", "AXTitle", "AXEnabled", "AXMenuItemCmdChar", "AXMenuItemCmdVirtualKey", "AXMenuItemCmdModifiers", "AXChildren"])
        guard left > 0, values["AXRole"] != nil, !isLeaving() else { throw unread }
        let character = values["AXMenuItemCmdChar"] as? String ?? "", code = values["AXMenuItemCmdVirtualKey"] as? Int, held = values["AXMenuItemCmdModifiers"] as? Int ?? 0
        // A sign that needs shift, such as ?, is listed with or without it.
        let same = NAMED_KEYS[name].map { Int($0.code) == code && held == want } ?? (character.lowercased() == name.lowercased() && (held | (sign ? 1 : 0)) == (want | (sign ? 1 : 0)))
        if same { return Press(name: clean(values["AXTitle"] as? String), element: item, enabled: values["AXEnabled"] as? Bool ?? true) }
        if let found = try search(values["AXChildren"] as? [AXUIElement] ?? []) { return found }
      }
      return nil
    }
    return try search(Array(list(bar, "AXChildren").dropFirst()))
  }

  /// What a key would press now: the menu item with that shortcut, the button that Enter stands
  /// for, or the thing in focus. In a field without such a button Enter can send what is written,
  /// and only the app knows, so kino asks. The buttons near the field help to say what it does.
  func pressed(_ name: String, _ mods: Set<String>) throws -> [Press] {
    let filmed = try current(), enter = name == "enter", shortcut = !mods.isDisjoint(with: ["cmd", "ctrl"])
    if shortcut, let item = try menuItem(name, mods, filmed) { return [item] }
    let focus = try focus(filmed), typing = focus.flatMap(field)
    if typing == nil {
      // No field takes the key, so it can be a command too, as Backspace is in a list of mails.
      if !shortcut, let item = try menuItem(name, mods, filmed), item.enabled { return [item] }
      if ["backspace", "delete"].contains(name) { return [Press(name: "\(name), which can delete", asks: true)] }
    }
    guard enter || name == "space" else { return [] }
    let survey = try survey()
    if enter, typing == .lines, mods.contains("shift") { return [] }
    if enter, mods.isEmpty, typing != .lines {
      var front = filmed.window
      while let sheet = list(front, "AXChildren").first(where: { text($0, "AXRole") == "AXSheet" }) { front = sheet }
      if let button = child(front, "AXDefaultButton") {
        let known = survey.thing(button), called = known?.name ?? clean(text(button, "AXTitle"))
        return [Press(name: called.isEmpty ? "a button without a name" : called, words: known?.words ?? "", element: button, enabled: get(button, "AXEnabled") as? Bool ?? true, asks: called.isEmpty)]
      }
    }
    let known = focus.flatMap(survey.thing)
    let called = [known?.name ?? "", focus.map { clean(text($0, "AXTitle")) } ?? "", focus.map { clean(text($0, "AXDescription")) } ?? ""].first { !$0.isEmpty }
    guard let focus, typing != nil else {
      return [called.map { Press(name: $0, words: known?.words ?? "") } ?? Press(name: "\(name) in a part without a name", asks: true)]
    }
    guard enter else { return [] }
    if text(focus, "AXRole") == "AXSearchField" || text(focus, "AXSubrole") == "AXSearchField" { return [] }
    let sends = Press(name: "enter in \(called ?? "a field without a name")", asks: true)
    var around = child(focus, "AXParent")
    for _ in 0..<6 {
      guard let here = around, text(here, "AXRole") != "AXWindow", let box = frame(here)?.offsetBy(dx: -survey.window.minX, dy: -survey.window.minY) else { break }
      let near = survey.things.filter { $0.kind == "button" && $0.unseen == nil && box.contains(CGPoint(x: $0.box.midX, y: $0.box.midY)) }
      if !near.isEmpty { return near.prefix(20).map { Press(name: $0.name, words: $0.words, near: true) } + [sends] }
      around = child(here, "AXParent")
    }
    return [sends]
  }

  /// Shortcuts that would end the film, reach past the app, or use the person's clipboard.
  func refuseShortcut(_ key: String, _ mods: Set<String>, _ filmed: Filmed) throws {
    guard mods.contains("cmd") else { return }
    switch key {
    case "c", "v", "x": throw Refusal("Copy and paste would use the person's own clipboard. Type the text instead.")
    case "q": throw Refusal("cmd+q would quit the app while kino films it. Use step wrap when you are done.")
    case "h": throw Refusal("cmd+h hides apps, and a hidden app gives no picture.")
    case "m" where mods.isSubset(of: ["cmd", "alt"]): throw Refusal("cmd+m would put the window in the Dock, where it gives no picture.")
    case "f" where mods.contains("ctrl"): throw Refusal("ctrl+cmd+f would fill the person's whole screen with the app.")
    case "w" where list(filmed.tree, "AXWindows").count < 2 || mods.contains("alt") || child(filmed.tree, "AXMainWindow").map { CFEqual($0, filmed.window) } == true:
      throw Refusal("cmd+w would close the window that kino films. Use step wrap when you are done.")
    default: break
    }
  }

  func key(_ params: Params, _ filmed: Filmed) async throws {
    let name = try keyName(params), mods = try mods(params), shortcut = !mods.isDisjoint(with: ["cmd", "ctrl"])
    let named = NAMED_KEYS[name], plain = name.count == 1 ? name.first.flatMap { KEY_CODES[$0] } : nil
    guard let code = named?.code ?? plain?.code else { throw Refusal("key must be one character of a US keyboard or one of: \(NAMED_KEYS.keys.sorted().joined(separator: ", ")).") }
    try refuseShortcut(name.lowercased(), mods, filmed)
    if shortcut, !filmed.ours, let main = child(filmed.tree, "AXMainWindow"), !CFEqual(main, filmed.window) { throw Refusal("Another window of \(filmed.name) is in use, and a shortcut would go there. Ask the person to click the window that kino films.") }
    if !shortcut, try focus(filmed).flatMap(field) == .secret, plain != nil || name == "space" { throw noPasswords }
    let now = try pressed(name, mods), before = params.values["presses"] as? [[String: Any]] ?? []
    let same = { (one: [String: Any]) in [one["name"] as? String ?? "", one["words"] as? String ?? "", "\(one["near"] as? Bool ?? false)", "\(one["asks"] as? Bool ?? false)"] }
    guard now.map({ same($0.item) }) == before.map(same) else {
      throw Refusal("The app changed, and \(name) would press something else now, so it was not pressed. Look again.")
    }
    let stands = now.first { $0.element != nil }
    if let stands, !stands.enabled { throw Refusal("\"\(stands.name)\" is switched off in the app now, so the key does nothing.") }
    // A shortcut is no typed text, so the film may show which one it was.
    var fields: [String: Any] = ["key": named?.kind ?? (shortcut ? name.lowercased() : name.first.map(kind(of:)) ?? "other")]
    if !mods.isEmpty { fields["mods"] = ["cmd", "ctrl", "alt", "shift"].filter(mods.contains) }
    note("key", fields)
    if let stands, let element = stands.element {
      guard [.success, .cannotComplete].contains(await perform(element, "AXPress")) else { throw Refusal("\(filmed.name) did not take \"\(stands.name)\". Look again.") }
    } else {
      var flags = mods.reduce(into: CGEventFlags()) { $0.formUnion(MODIFIERS[$1] ?? []) }
      if plain?.shift == true { flags.insert(.maskShift) }
      if named.map({ ["arrow", "other"].contains($0.kind) }) == true { flags.formUnion([.maskSecondaryFn, .maskNumericPad]) }
      await send(filmed.app, named == nil && !shortcut ? name : nil, code, flags, hold: 0.03)
    }
    await pause(0.05)
  }
}

// MARK: - Program

typealias Request = (id: Any, method: String, params: Params)

func readRequests(_ found: @escaping (Request) -> Void, closed: @escaping () -> Void) {
  Thread {
    while let line = readLine() {
      guard !line.isEmpty else { continue }
      guard let request = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any], let method = request["method"] as? String else {
        writeLine(["error": ["message": "Each line must be {\"id\", \"method\", \"params\"}."]])
        continue
      }
      found((request["id"] ?? NSNull(), method, Params(values: request["params"] as? [String: Any] ?? [:])))
    }
    closed()
  }.start()
}

switch CommandLine.arguments.dropFirst().first {
case "--version":
  print(VERSION)
  exit(0)
case "serve": break
default:
  FileHandle.standardError.write(Data("usage: kino-apps serve | --version\n".utf8))
  exit(2)
}

// Writing to a kino that is gone must not end this program before its clean-up.
signal(SIGPIPE, SIG_IGN)
let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
// An app that hangs answers nothing. No single question waits longer than this.
AXUIElementSetMessagingTimeout(AXUIElementCreateSystemWide(), 1)
let apps = Apps()
let (requests, queue) = AsyncStream.makeStream(of: Request.self)
Task { @MainActor in
  // One at a time, in the order they came.
  for await request in requests {
    do { writeLine(["id": request.id, "result": try await apps.handle(request.method, request.params)]) }
    catch { writeLine(["id": request.id, "error": ["message": error.localizedDescription]]) }
  }
}
/// Every way out goes through here once: kino closed the line, or something asks this program to end.
func leave() {
  guard !leaving.withLock({ was in defer { was = true }; return was }) else { return }
  Task { @MainActor in await apps.leave() }
}
let signals = [SIGINT, SIGTERM, SIGHUP].map { number in
  signal(number, SIG_IGN)
  let source = DispatchSource.makeSignalSource(signal: number, queue: .global())
  source.setEventHandler(handler: leave)
  source.resume()
  return source
}
let activations = NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main) { note in
  let app = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
  MainActor.assumeIsolated { apps.activated(app) }
}
let screens = NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in
  MainActor.assumeIsolated { apps.displaysChanged() }
}
readRequests({ queue.yield($0) }, closed: leave)
writeLine(["event": "ready", "version": VERSION])
app.run()
