// kino-browser: one web page in a window behind all other windows, driven by kino. kino clicks,
// types and scrolls in it while kino-recorder films it, and the person keeps working: the window
// never comes to the front, and the real pointer and keyboard are never used.
//
//   kino-browser serve       JSON lines on stdin and stdout, the same way as kino-recorder
//   kino-browser --version
//
// Lines in: {"id":1,"method":"open","params":{...}}. Lines out: {"id":1,"result":{...}} or
// {"id":1,"error":{"message":"..."}}, and at any time {"event":"ready"|"crashed"}.
// Positions are page points: from the top left of the page's window, at zoom 1. A click presses
// only the thing that look or find gave that number and name, wherever it has moved by then.
//
//   open {store, url, allow?, width?, height?}   goto {url}   back   reload   close
//   allow {origins}   removeStore {store}   signIn {on?, front?}
//   look {path, maxWidth?}   find {name, kind?}|{n}   presses {key, mods?}
//   move {x, y, ms?}   click {n, name, words?}   type {text, msPerKey?}   key {key, mods?, presses?}
//   scroll {dy, ms?, x?, y?}   select {n|name, value}   wait {ms}|{text, limit?}|{quiet, limit?}

import AppKit
import CoreMedia
import ImageIO
import UniformTypeIdentifiers
import WebKit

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
  outputLock.withLock { FileHandle.standardOutput.write(line) }
}

func cut(_ text: String?, _ most: Int) -> String { String((text ?? "").prefix(most)) }
func round1(_ value: Double) -> Double { (value * 10).rounded() / 10 }
func pause(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1e9)) }
/// Slow, fast, slow: how a hand moves.
func ease(_ x: Double) -> Double { x < 0.5 ? 4 * x * x * x : 1 - pow(-2 * x + 2, 3) / 2 }

// MARK: - The address rule

/// The part of an address the rule compares: scheme, host and port.
struct Origin: Hashable {
  let scheme: String, host: String, port: Int
  init?(_ url: URL?) {
    guard let url, let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https", let host = url.host?.lowercased(), !host.isEmpty else { return nil }
    self.scheme = scheme
    self.host = host
    port = url.port ?? (scheme == "https" ? 443 : 80)
  }
}

func origins(_ value: Any?) throws -> Set<Origin> {
  guard let texts = value as? [String], !texts.isEmpty else { throw Refusal("Give a list of addresses, such as [\"https://example.com\"].") }
  return Set(try texts.map {
    guard let origin = Origin(URL(string: $0)) else { throw Refusal("\(cut($0, 200)) is not an http or https address.") }
    return origin
  })
}

// MARK: - A window that stays behind

/// An app that does not come to the front, except while the person signs in.
final class QuietApp: NSApplication {
  var quiet = true
  override func activate(ignoringOtherApps flag: Bool) { if !quiet { super.activate(ignoringOtherApps: flag) } }
  override func activate() { if !quiet { super.activate() } }
}

final class PageWindow: NSWindow {
  var quiet = true
  override var canBecomeKey: Bool { !quiet }
  override var canBecomeMain: Bool { !quiet }
  // WebKit stops drawing a page in a covered window. This says the window can be seen.
  override var occlusionState: NSWindow.OcclusionState { quiet ? .visible : super.occlusionState }
  // WebKit shows the text cursor and hover styles only in the key window. This says it is one.
  override var isKeyWindow: Bool { quiet || super.isKeyWindow }
  // Nothing WebKit or AppKit does may lift the window over the person's own windows.
  override func makeKeyAndOrderFront(_ sender: Any?) { if !quiet { super.makeKeyAndOrderFront(sender) } }
  override func orderFront(_ sender: Any?) { if !quiet { super.orderFront(sender) } }
  override func orderFrontRegardless() { if !quiet { super.orderFrontRegardless() } }
  override func makeKey() { if !quiet { super.makeKey() } }
  override func order(_ place: NSWindow.OrderingMode, relativeTo other: Int) {
    if !quiet || place != .above { super.order(place, relativeTo: other) }
  }
  // AppKit would shrink a window that is larger than the screen, and the page with it.
  override func constrainFrameRect(_ frame: NSRect, to screen: NSScreen?) -> NSRect { quiet ? frame : super.constrainFrameRect(frame, to: screen) }
}

// MARK: - Scripts

// Runs in kino's own script world: the page shares its elements with it, but cannot see or change
// anything defined here.
let PAGE_SCRIPT = #"""
(() => {
  // A menu or a calendar opens as a window of its own, in front of the person's work. So in every
  // frame the presses that would open one are stopped, except while the person signs in.
  let guarded = true;
  const picks = e => e?.closest?.('select,input[type=color],input[type=date],input[type=datetime-local],input[type=month],input[type=week]');
  const stop = event => {
    const e = guarded && picks(event.composedPath()[0]);
    if (!e || (e.tagName === 'SELECT' && (e.multiple || e.size > 1))) return;
    if (event.type !== 'keydown' || [' ', 'Enter', 'ArrowUp', 'ArrowDown'].includes(event.key)) event.preventDefault();
  };
  for (const type of ['mousedown', 'click', 'keydown']) window.addEventListener(type, stop, true);
  const kino = globalThis.kino = { guard: on => { guarded = on } };
  webkit.messageHandlers.kino.postMessage('guard').then(kino.guard, () => {});
  if (window !== top) return;

  const CONTROL = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=menuitemradio],[role=menuitemcheckbox],[role=checkbox],[role=radio],[role=switch],[role=option],[role=combobox],[contenteditable=""],[contenteditable=true],[onclick]';
  const MOST = 80;
  const sleep = ms => new Promise(done => setTimeout(done, ms));
  const clean = text => [...String(text || '').replace(/\s+/g, ' ').trim()].slice(0, 80).join('');
  const up = n => n.assignedSlot || n.parentNode || n.host;
  const inside = (e, n) => { while (n && n !== e) n = up(n); return !!n; };

  const kindOf = e => {
    const tag = e.tagName, role = e.getAttribute('role');
    if (tag === 'SELECT') return 'select';
    if (tag === 'INPUT') return { checkbox: 'checkbox', radio: 'radio', password: 'password', range: 'slider', file: 'file', submit: 'button', button: 'button', reset: 'button', image: 'button' }[e.type] || (picks(e) ? 'picker' : 'field');
    if (tag === 'TEXTAREA' || e.isContentEditable) return 'field';
    if (role && e.matches(CONTROL) && /^[a-z]{2,20}$/.test(role)) return role;
    return { A: 'link', BUTTON: 'button', SUMMARY: 'button' }[tag] || 'clickable';
  };
  // A label's own words, without the choices of a menu inside it.
  const labelText = label => {
    const walk = label.ownerDocument.createTreeWalker(label, NodeFilter.SHOW_TEXT);
    let text = '';
    while (walk.nextNode()) if (!walk.currentNode.parentElement.closest('select,textarea,button,script,style')) text += ' ' + walk.currentNode.data;
    return text;
  };
  // What a person would call it. Never what was typed into it.
  const nameOf = e => {
    const input = e.tagName === 'INPUT', kind = kindOf(e), typed = ['field', 'password', 'select', 'picker', 'file', 'slider'].includes(kind);
    const by = (e.getAttribute('aria-labelledby') || '').split(' ').map(id => id && e.getRootNode().getElementById?.(id)?.innerText || '').join(' ');
    for (const text of [e.getAttribute('aria-label'), by, [...(e.labels || [])].map(labelText).join(' '), input && kind === 'button' && e.value,
      !typed && e.innerText, e.placeholder, e.getAttribute('aria-placeholder'), e.title, e.alt, e.querySelector('img[alt]')?.alt, e.querySelector('svg title')?.textContent, e.getAttribute('name'), e.id]) {
      if (clean(text)) return clean(text);
    }
    return '';
  };
  // The words that can be seen on it, when they are not its name.
  const wordsOf = e => {
    const kind = kindOf(e), text = clean(e.tagName === 'INPUT' ? kind === 'button' && e.value : !['field', 'select'].includes(kind) && e.innerText);
    return text === nameOf(e) ? '' : text;
  };

  const deepest = (doc, x, y) => {
    let hit = doc.elementFromPoint(x, y);
    while (hit?.shadowRoot) { const inner = hit.shadowRoot.elementFromPoint(x, y); if (!inner || inner === hit) break; hit = inner; }
    return hit;
  };
  // Does a press at (x, y) in e's own frame land on `seen` (e or its label), and where is that on the page?
  const reach = (e, seen, x, y, frames) => {
    let doc = seen.ownerDocument, dx = 0, dy = 0;
    const out = () => x < 0 || y < 0 || x > doc.defaultView.innerWidth || y > doc.defaultView.innerHeight;
    if (out()) return { why: 'offscreen' };
    const hit = deepest(doc, x, y);
    if (!inside(seen, hit)) return { why: 'covered' };
    for (let n = hit; n && n !== seen; n = up(n)) if (n !== e && n.matches?.(CONTROL)) return { why: 'covered' };
    for (const frame of [...frames].reverse()) {
      const r = frame.getBoundingClientRect(), fx = r.x + frame.clientLeft, fy = r.y + frame.clientTop;
      x += fx; y += fy; dx += fx; dy += fy; doc = frame.ownerDocument;
      if (out()) return { why: 'offscreen' };
      if (deepest(doc, x, y) !== frame) return { why: 'covered' };
    }
    return { dx, dy };
  };
  const visible = e => e.checkVisibility({ opacityProperty: true, visibilityProperty: true, checkOpacity: true, checkVisibilityCSS: true });
  // Where a press reaches e: the middle of `box`. Without one, `why` says what is in the way.
  const spot = (e, frames) => {
    if (e.matches(':disabled,[aria-disabled=true]') || !frames.every(visible)) return { why: 'hidden' };
    let why = 'hidden';
    for (const seen of [e, ...(e.labels || [])]) {
      if (!visible(seen)) continue;
      for (const r of [seen.getBoundingClientRect(), ...[...seen.getClientRects()].slice(0, 3)]) {
        if (r.width < 2 || r.height < 2) continue;
        for (const [from, share] of [[0, 1], [0, 0.4], [0.6, 0.4]]) {
          const x = r.x + r.width * from, width = r.width * share, at = reach(e, seen, x + width / 2, r.y + r.height / 2, frames);
          if (!at.why) return { box: [x + at.dx, r.y + at.dy, width, r.height].map(v => Math.round(v * 10) / 10) };
          if (why === 'hidden') why = at.why;
        }
      }
    }
    return { why };
  };

  // Everything that looks like it can be clicked, in the page, its open shadow roots and its frames.
  const pointer = e => getComputedStyle(e).cursor === 'pointer';
  const loose = e => (e.tabIndex >= 0 && e.hasAttribute('tabindex') || pointer(e) && !(e.parentElement && pointer(e.parentElement)))
    && !/^(HTML|BODY|IFRAME|LABEL)$/.test(e.tagName) && !e.closest(CONTROL) && !e.querySelector(CONTROL) && nameOf(e) !== '';
  const hasWords = e => [...e.childNodes].some(n => n.nodeType === 3 && n.data.trim()) && !/^(SCRIPT|STYLE|OPTION|NOSCRIPT)$/.test(e.tagName);
  const survey = wanted => {
    const found = [], closed = [];
    const visit = (root, frames) => {
      for (const e of root.querySelectorAll('*')) {
        if (e.shadowRoot) visit(e.shadowRoot, frames);
        if (e.tagName === 'IFRAME' || e.tagName === 'FRAME') {
          let doc = null;
          try { doc = e.contentDocument } catch {}
          if (doc) visit(doc, [...frames, e]); else if (visible(e) && e.offsetWidth > 2 && e.offsetHeight > 2) closed.push(clean(e.src));
        } else if (wanted ? wanted(e) : e.matches(CONTROL) ? !/^(HTML|BODY)$/.test(e.tagName) : loose(e)) found.push({ e, frames });
      }
    };
    visit(document, []);
    return { found, closed: closed.slice(0, 10) };
  };

  // Numbers stay the same until the next look, also when find adds to them.
  let numbered = [];
  const item = ({ e, kind }, box) => {
    let n = numbered.indexOf(e) + 1 || numbered.push(e);
    return { n, kind: kind || kindOf(e), name: nameOf(e), ...(wordsOf(e) && { words: wordsOf(e) }), box };
  };
  const show = list => {
    const items = [], hidden = { hidden: 0, offscreen: 0, covered: 0 };
    let more = 0;
    for (const one of list) {
      const { box, why } = spot(one.e, one.frames);
      if (why) hidden[why]++; else if (items.length < MOST) items.push(item(one, box)); else more++;
    }
    return { items, hidden, ...(more && { more }) };
  };
  kino.look = () => {
    numbered = [];
    const { found, closed } = survey(), page = document.scrollingElement || document.documentElement;
    return { ...show(found), closedFrames: closed, scroll: { y: Math.round(scrollY), height: page.scrollHeight, view: innerHeight } };
  };

  // The same name first, then names that start with it, then names that contain it. Kind "text"
  // finds plain words, such as a heading to scroll to or a menu that opens on hover.
  const matches = (name, kind) => {
    const want = clean(name).toLowerCase(), found = kind === 'text' ? survey(hasWords).found.map(one => ({ ...one, kind })) : survey().found.filter(({ e }) => !kind || kindOf(e) === kind);
    const list = found.map(one => ({ ...one, names: [nameOf(one.e), wordsOf(one.e)].map(text => text.toLowerCase()) }));
    if (!want) throw new Error('Give the name of what to find.');
    return [n => n === want, n => n.startsWith(want), n => n.includes(want)].map(test => list.filter(one => one.names.some(test))).find(l => l.length) || [];
  };
  const framesOf = e => {
    const frames = [];
    for (let frame = e.ownerDocument.defaultView?.frameElement; frame; frame = frame.ownerDocument.defaultView?.frameElement) frames.unshift(frame);
    return frames;
  };
  const byNumber = n => {
    const e = numbered[n - 1];
    if (!e?.isConnected) throw new Error(`Nothing on the page has number ${n} now. Look again.`);
    return e;
  };
  kino.find = async (name, kind, n) => {
    const wanted = () => n ? [byNumber(n)].map(e => ({ e, frames: framesOf(e) })) : matches(name, kind);
    let list = wanted(), got = show(list);
    if (list.length && !got.items.length) {
      const first = list.find(({ e, frames }) => spot(e, frames).why !== 'hidden')?.e || list[0].e;
      const target = visible(first) ? first : [...(first.labels || [])].find(visible) || first;
      target.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'nearest' });
      // Wait until it rests.
      const place = () => { const r = target.getBoundingClientRect(); return r.x + ',' + r.y };
      for (let last = '', calm = 0, tries = 0; calm < 3 && tries < 50; tries++) { await sleep(50); calm = place() === last ? calm + 1 : 0; last = place(); }
      got = show(wanted());
    }
    return got;
  };
  // Where a press reaches the thing that was chosen: the one with that number, still called the
  // same, or when the page made it anew, one with exactly that name and those words.
  kino.exact = async (n, name, words) => {
    const same = e => nameOf(e) === name && wordsOf(e) === words, e = numbered[n - 1];
    if (e?.isConnected && !same(e)) throw new Error(`"${name}" has another name now ("${nameOf(e)}"), so it was not pressed. Look again.`);
    const anew = e?.isConnected || !name ? null : survey().found.find(one => same(one.e) && !spot(one.e, one.frames).why);
    const got = await kino.find(null, null, anew ? item(anew).n : n);
    if (!got.items.length) throw new Error(`"${name}" cannot be pressed now: something covers it or it is hidden.`);
    return got.items[0].box;
  };

  kino.choose = (n, name, value) => {
    const e = n ? byNumber(n) : matches(name).map(one => one.e).find(e => /^(SELECT|INPUT)$/.test(e.tagName));
    if (!e) throw new Error('No menu on the page has that name.');
    if (e.matches(':disabled')) throw new Error('That menu is switched off.');
    if (e.tagName === 'SELECT') {
      const want = clean(value).toLowerCase(), open = [...e.options].filter(o => !o.disabled);
      const option = open.find(o => clean(o.label).toLowerCase() === want) || open.find(o => o.value.toLowerCase() === want);
      if (!option) throw new Error('That menu has no such choice. Its choices, in the page\'s own words: ' + open.slice(0, 20).map(o => `"${clean(o.label)}"`).join(', '));
      e.value = option.value;
      option.selected = true;
    } else if (picks(e) || e.type === 'range') {
      e.value = value;
      if (!e.value) throw new Error('That field does not take this value.');
    } else throw new Error('select is for menus, dates, colors and sliders. Click this one instead.');
    e.focus({ preventScroll: true });
    for (const type of ['input', 'change']) e.dispatchEvent(new Event(type, { bubbles: true, composed: true }));
  };

  // What a press at this point would open as a window of its own, if anything.
  kino.opens = (x, y) => {
    let hit = deepest(document, x, y);
    while (hit?.contentDocument) { const r = hit.getBoundingClientRect(); x -= r.x + hit.clientLeft; y -= r.y + hit.clientTop; hit = deepest(hit.contentDocument, x, y); }
    const e = picks(hit) || picks(hit?.closest?.('label')?.control);
    // A press on a menu's label only marks the menu.
    return !!e && !(e.tagName === 'SELECT' && (!inside(e, hit) || e.multiple || e.size > 1));
  };

  // What has the keyboard now. A frame of another site keeps that to itself.
  const focused = () => {
    let e = document.activeElement;
    for (let next = e; next;) { e = next; next = e.shadowRoot?.activeElement || e.contentDocument?.activeElement; }
    if (e && /^I?FRAME$/.test(e.tagName) && !e.contentDocument) throw new Error('The keyboard is in a part of the page that comes from another address, and kino cannot see what a key does there. Click something else first.');
    return e;
  };
  const isField = e => e.isContentEditable || e.tagName === 'TEXTAREA' || e.tagName === 'INPUT' && ['field', 'password'].includes(kindOf(e));
  const manyLines = e => e.isContentEditable || e.tagName === 'TEXTAREA';
  // 'line' or 'lines' when a text field has the keyboard.
  kino.typing = () => { const e = focused(); return e && isField(e) ? manyLines(e) ? 'lines' : 'line' : ''; };

  const BUTTON = 'button,[role=button],input[type=submit],input[type=image],input[type=button]';
  const sends = e => e.matches('input[type=submit],input[type=image]') || e.tagName === 'BUTTON' && e.type === 'submit';
  // What Enter or Space would press now: the thing in focus, the choice marked in an open list, or
  // the button that sends the form. In a field without one the page decides, so the buttons near
  // it count.
  const pressed = (key, mods) => {
    const e = focused(), enter = key === 'enter';
    if (!e || !enter && key !== 'space' || /^(HTML|BODY|SELECT)$/.test(e.tagName)) return [];
    const mark = enter && e.getRootNode().getElementById?.(e.getAttribute('aria-activedescendant') || '');
    if (mark) return [{ e: mark }];
    const ticks = e.tagName === 'INPUT' && ['checkbox', 'radio'].includes(e.type);
    if (!isField(e) && !(enter && ticks) && !(e.tagName === 'INPUT' && picks(e))) return [{ e }];
    if (!enter || manyLines(e) && mods.includes('shift')) return [];
    const form = e.form || e.closest('form');
    const main = form && [...form.getRootNode().querySelectorAll(BUTTON)].find(one => one.form === form && sends(one));
    if (main) return [{ e: main }];
    for (let place = form || up(e), left = 6; place && left; place = up(place), left--) {
      const near = [...(place.querySelectorAll?.(BUTTON) || [])].filter(visible);
      if (near.length) return near.slice(0, 20).map(e => ({ e, near: true }));
    }
    return [];
  };
  kino.presses = (key, mods) => pressed(key, mods).map(({ e, near }) => ({ name: nameOf(e), words: wordsOf(e) || null, near: !!near }));
  kino.stillPresses = (key, mods, before) => {
    const list = all => JSON.stringify(all.map(one => [one.name, one.words || '', !!one.near]));
    return list(kino.presses(key, mods)) === list(before);
  };

  const words = root => (root.body ? [root.body] : [...root.children]).map(e => e.innerText || '').join(' ') + [...root.querySelectorAll('*')].map(e => {
    let doc = null;
    try { doc = e.contentDocument } catch {}
    return e.shadowRoot || doc ? ' ' + words(e.shadowRoot || doc) : '';
  }).join('');
  const plain = text => text.replace(/\s+/g, ' ').trim().toLowerCase();
  kino.shows = text => plain(words(document)).includes(plain(text));
  let changed = 0, watching = false;
  kino.quietFor = () => {
    if (!watching) {
      watching = true; changed = performance.now();
      new MutationObserver(() => { changed = performance.now() }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
    }
    return document.readyState === 'complete' ? performance.now() - changed : 0;
  };
})();
"""#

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

/// Keys with a name: the number, the character AppKit gives them, and the kind a recording keeps.
let NAMED_KEYS: [String: (code: UInt16, character: Int, kind: String)] = [
  "enter": (36, 0x0D, "enter"), "tab": (48, 0x09, "tab"), "space": (49, 0x20, "space"), "escape": (53, 0x1B, "escape"),
  "backspace": (51, 0x7F, "delete"), "delete": (117, NSDeleteFunctionKey, "delete"),
  "left": (123, NSLeftArrowFunctionKey, "arrow"), "right": (124, NSRightArrowFunctionKey, "arrow"),
  "down": (125, NSDownArrowFunctionKey, "arrow"), "up": (126, NSUpArrowFunctionKey, "arrow"),
  "home": (115, NSHomeFunctionKey, "other"), "end": (119, NSEndFunctionKey, "other"),
  "pageup": (116, NSPageUpFunctionKey, "other"), "pagedown": (121, NSPageDownFunctionKey, "other"),
]
let MODIFIERS: [String: NSEvent.ModifierFlags] = ["cmd": .command, "ctrl": .control, "alt": .option, "shift": .shift]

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
  func store() throws -> UUID {
    guard let id = text("store").flatMap(UUID.init(uuidString:)) else { throw Refusal("store must be a UUID.") }
    return id
  }
}

// MARK: - The page

@MainActor
final class Browser: NSObject {
  let app: QuietApp
  var window: PageWindow?
  var web: WKWebView?
  var home = NSRect.zero
  var allowed: Set<Origin> = []
  var signingIn = false
  var before: NSRunningApplication?
  var crashed = false
  var hung = false
  var status: Int?
  var failure: String?
  var blocked: String?
  var dialogs: [[String: String]] = []
  var frames: [WKFrameInfo] = []
  var hand = CGPoint.zero
  var log: [[String: Any]] = []
  var activity: NSObjectProtocol?
  var lapse: DispatchWorkItem?
  let world = WKContentWorld.world(name: "kino")

  nonisolated init(app: QuietApp) { self.app = app }

  // MARK: Requests

  func handle(_ method: String, _ params: Params) async throws -> [String: Any] {
    stayAwake()
    defer { stayAwake() }
    log = []
    switch method {
    case "open": return try await open(params)
    case "close": close(); return [:]
    case "allow": allowed = try origins(params.values["origins"]); return [:]
    case "removeStore": try await removeStore(params.store()); return [:]
    case "signIn":
      _ = try page()
      if let on = params.values["on"] as? Bool {
        signIn(on)
        // WebKit writes the cookies of a sign-in a moment later. A page closed before loses them.
        if !on { await pause(2) }
      } else if params.values["front"] as? Bool == true, signingIn {
        toFront()
      }
      return ["on": signingIn]
    default: break
    }

    let web = try page()
    if signingIn { throw Refusal("The person is signing in. Wait until signIn is off.") }
    switch method {
    case "goto":
      guard let url = URL(string: try params.needed(params.text("url"), "url"), relativeTo: web.url)?.absoluteURL, Origin(url) != nil else { throw Refusal("url must be an http or https address.") }
      try leaveHungPage()
      try await load { $0.load(URLRequest(url: url)) }
      return answer()
    case "reload":
      let again = hung ? web.url.map { URLRequest(url: $0) } : nil
      try leaveHungPage()
      try await load { again == nil ? $0.reload() : $0.load(again!) }
      return answer()
    case "back":
      guard web.canGoBack else { throw Refusal("There is no page to go back to.") }
      try await load { $0.goBack() }
      return answer()
    default: break
    }

    if crashed { throw Refusal("The page crashed. Use reload or goto.") }
    guard let origin = Origin(web.url), allowed.contains(origin) else { throw Refusal("The page now open is outside the allowed addresses. Use goto.") }
    switch method {
    case "look": return try await look(params)
    case "find": return try await find(params)
    case "presses": return ["items": try await script("return kino.presses(key, mods)", ["key": keyName(params), "mods": mods(params)]) ?? []]
    case "move": try await move(to: point(params), over: params.number("ms", 0...10_000))
    case "click": try await click(params)
    case "type": try await type(params)
    case "key": try await key(params)
    case "scroll": try await scroll(params)
    case "select":
      let n = try params.number("n", 1...10_000)
      _ = try await script("kino.choose(n, name, value)", ["n": n ?? NSNull(), "name": n == nil ? try params.needed(params.text("name"), "n or name") : NSNull(), "value": try params.needed(params.text("value"), "value")])
    case "wait": return answer(try await wait(params))
    default: throw Refusal("Unknown method \(method).")
    }
    return answer()
  }

  func page() throws -> WKWebView {
    guard let web else { throw Refusal("No page is open. Call open first.") }
    return web
  }

  /// Where the page is now, what was done to it, and what happened on its own since the last answer.
  func answer(_ more: [String: Any] = [:]) -> [String: Any] {
    var result = more
    if let origin = Origin(web?.url), allowed.contains(origin) {
      result["url"] = cut(web?.url?.absoluteString, 500)
      result["title"] = cut(web?.title, 120)
    } else {
      blocked = blocked ?? web?.url.map { cut($0.absoluteString, 500) }
    }
    if let status { result["status"] = status }
    result["pointer"] = log
    if let blocked { result["blocked"] = blocked }
    if !dialogs.isEmpty { result["dialogs"] = dialogs }
    blocked = nil
    dialogs = []
    return result
  }

  /// macOS slows the timers of an app nobody sees, and the film with them. This holds that off
  /// while kino uses the page, and for 20 seconds after.
  func stayAwake() {
    if activity == nil { activity = ProcessInfo.processInfo.beginActivity(options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical], reason: "kino films a page") }
    lapse?.cancel()
    let next = DispatchWorkItem { [weak self] in
      if let held = self?.activity { ProcessInfo.processInfo.endActivity(held) }
      self?.activity = nil
    }
    lapse = next
    DispatchQueue.main.asyncAfter(deadline: .now() + 20, execute: next)
  }

  // MARK: Opening and closing

  func open(_ params: Params) async throws -> [String: Any] {
    guard let url = URL(string: try params.needed(params.text("url"), "url")), let origin = Origin(url) else { throw Refusal("url must be an http or https address.") }
    let width = try params.number("width", 320...3840) ?? 1280, height = try params.number("height", 240...2400) ?? 800
    let store = try params.store()
    close()
    allowed = params.values["allow"] == nil ? [origin] : try origins(params.values["allow"])

    let web = page(in: store, width, height)
    let screen = NSScreen.screens.first?.visibleFrame ?? .zero
    home = NSRect(x: (screen.midX - width / 2).rounded(), y: screen.maxY - height, width: width, height: height)
    let window = PageWindow(contentRect: home, styleMask: [.borderless], backing: .buffered, defer: false)
    window.title = "kino"
    window.isReleasedWhenClosed = false
    window.hasShadow = false
    window.delegate = self
    window.ignoresMouseEvents = true  // the person's own pointer passes through
    window.collectionBehavior = [.ignoresCycle]
    window.contentView = web
    window.makeFirstResponder(web)
    window.setFrame(home, display: true)
    window.order(.below, relativeTo: 0)
    self.window = window
    self.web = web
    hand = CGPoint(x: (width / 2).rounded(), y: (height * 0.6).rounded())
    do { try await load { $0.load(URLRequest(url: url)) } } catch { close(); throw error }
    return answer(["window": window.windowNumber, "width": width, "height": height])
  }

  func page(in store: UUID, _ width: Double, _ height: Double) -> WKWebView {
    let setup = WKWebViewConfiguration()
    setup.websiteDataStore = WKWebsiteDataStore(forIdentifier: store)
    setup.preferences.inactiveSchedulingPolicy = .none
    setup.preferences.javaScriptCanOpenWindowsAutomatically = false
    setup.mediaTypesRequiringUserActionForPlayback = .all
    // The address rule tells http and https apart, so WebKit must not swap them.
    setup.upgradeKnownHostsToHTTPS = false
    setup.userContentController.addUserScript(WKUserScript(source: PAGE_SCRIPT, injectionTime: .atDocumentStart, forMainFrameOnly: false, in: world))
    setup.userContentController.addScriptMessageHandler(self, contentWorld: world, name: "kino")
    let web = WKWebView(frame: NSRect(x: 0, y: 0, width: width, height: height), configuration: setup)
    web.navigationDelegate = self
    web.uiDelegate = self
    return web
  }

  /// A page that hangs also keeps every next page from opening, so it gets a new web view in the
  /// same window.
  func leaveHungPage() throws {
    guard hung, let window, let old = web, let store = old.configuration.websiteDataStore.identifier else { return }
    let web = page(in: store, old.bounds.width, old.bounds.height)
    old.configuration.userContentController.removeAllScriptMessageHandlers()
    window.contentView = web
    window.makeFirstResponder(web)
    (self.web, frames, hung) = (web, [], false)
  }

  func close() {
    if signingIn { signIn(false) }
    web?.stopLoading()
    web?.configuration.userContentController.removeAllScriptMessageHandlers()
    window?.contentView = nil
    window?.close()
    (window, web, status, failure, blocked, crashed, hung) = (nil, nil, nil, nil, nil, false, false)
    dialogs = []
    frames = []
  }

  func removeStore(_ store: UUID) async throws {
    if web?.configuration.websiteDataStore.identifier == store { throw Refusal("That store is in use. Close the page first.") }
    // WebKit lets go of a closed page's store a moment later.
    for left in stride(from: 20, through: 0, by: -1) {
      do { return try await WKWebsiteDataStore.remove(forIdentifier: store) } catch where left > 0 { await pause(0.25) }
    }
  }

  /// Starts a page load and waits until the page is there. A slow page counts as there once its
  /// first part came.
  func load(_ start: (WKWebView) -> WKNavigation?) async throws {
    let web = try page()
    (status, failure, crashed) = (nil, nil, false)
    _ = start(web)
    var calm = 0
    for _ in 0..<600 where calm < 3 && !crashed {
      await pause(0.05)
      calm = web.isLoading ? 0 : calm + 1
    }
    if crashed { throw Refusal("The page crashed while it opened.") }
    if let failure, blocked == nil { throw Refusal("The page did not open: \(failure)") }
    if web.isLoading && status == nil { throw Refusal("The page did not answer in 30 seconds.") }
  }

  // MARK: Signing in

  /// On: an ordinary window in front, for the person alone. Off: back behind everything.
  func signIn(_ on: Bool) {
    guard let window, on != signingIn else { return }
    signingIn = on
    for frame in frames { web?.callAsyncJavaScript("kino.guard(on)", arguments: ["on": !on], in: frame, in: world) }
    if on {
      before = NSWorkspace.shared.frontmostApplication
      app.quiet = false
      window.quiet = false
      window.styleMask = [.titled, .closable]
      window.setContentSize(home.size)
      window.center()
      window.ignoresMouseEvents = false
      window.makeFirstResponder(web)
      showAddress()
      toFront()
    } else {
      window.quiet = true
      window.ignoresMouseEvents = true
      window.styleMask = [.borderless]
      window.title = "kino"
      window.setFrame(home, display: true)
      window.makeFirstResponder(web)
      window.order(.below, relativeTo: 0)
      // The person gets back the app they came from, if they did not go elsewhere themselves.
      if app.isActive, let before {
        app.yieldActivation(to: before)
        before.activate()
      }
      app.quiet = true
      before = nil
      // What the page wanted meanwhile is the person's, not the agent's.
      dialogs = []
      blocked = nil
    }
  }

  func toFront() {
    app.activate(ignoringOtherApps: true)
    window?.makeKeyAndOrderFront(nil)
  }

  /// The person sees whose page asks for their password.
  func showAddress() { if signingIn { window?.title = "Sign in: \(web?.url?.host ?? "")" } }

  // MARK: Looking

  func script(_ code: String, _ arguments: [String: Any] = [:]) async throws -> Any? {
    let web = try page()
    return try await limited(8) { finish in
      web.callAsyncJavaScript(code, arguments: arguments, in: nil, in: self.world) { result in
        finish(result.mapError { error in
          let thrown = (error as NSError).userInfo["WKJavaScriptExceptionMessage"] as? String
          return Refusal(thrown?.replacingOccurrences(of: "Error: ", with: "") ?? "The page changed while kino read it. Try again.")
        })
      }
    }
  }

  /// A page that hangs never answers. This waits only so long.
  func limited<T>(_ seconds: Double, _ start: (@escaping (Result<T, Error>) -> Void) -> Void) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
      var open = true
      let finish = { (result: Result<T, Error>) in
        guard open else { return }
        open = false
        continuation.resume(with: result)
      }
      start(finish)
      DispatchQueue.main.asyncAfter(deadline: .now() + seconds) {
        if open { self.hung = true }
        finish(.failure(Refusal("The page does not answer. Use reload or goto.")))
      }
    }
  }

  func find(_ params: Params) async throws -> [String: Any] {
    let n = try params.number("n", 1...10_000)
    let name = n == nil ? try params.needed(params.text("name"), "n or name") : nil
    return try await script("return await kino.find(name, kind, n)", ["name": name ?? NSNull(), "kind": params.text("kind") ?? NSNull(), "n": n ?? NSNull()]) as? [String: Any] ?? [:]
  }

  func look(_ params: Params) async throws -> [String: Any] {
    let path = URL(fileURLWithPath: try params.needed(params.text("path"), "path"))
    let most = try params.number("maxWidth", 64...7680), web = try page(), scale = window?.backingScaleFactor ?? 2
    var seen = try await script("return kino.look()") as? [String: Any] ?? [:]
    let setup = WKSnapshotConfiguration()
    if let most { setup.snapshotWidth = NSNumber(value: min(web.bounds.width, most / scale)) }
    let image: NSImage = try await limited(10) { finish in
      web.takeSnapshot(with: setup) { image, _ in finish(image.map(Result.success) ?? .failure(Refusal("The page gave no picture."))) }
    }
    let type = ["jpg", "jpeg"].contains(path.pathExtension.lowercased()) ? UTType.jpeg : UTType.png
    guard let pixels = image.cgImage(forProposedRect: nil, context: nil, hints: nil), let file = CGImageDestinationCreateWithURL(path as CFURL, type.identifier as CFString, 1, nil) else { throw Refusal("The picture could not be saved.") }
    CGImageDestinationAddImage(file, pixels, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
    guard CGImageDestinationFinalize(file) else { throw Refusal("The picture could not be saved.") }
    seen["url"] = cut(web.url?.absoluteString, 500)
    seen["title"] = cut(web.title, 120)
    return seen
  }

  func wait(_ params: Params) async throws -> [String: Any] {
    if let ms = try params.number("ms", 0...60_000) { await pause(ms / 1000); return [:] }
    let end = Date().addingTimeInterval((try params.number("limit", 0...60_000) ?? 10_000) / 1000)
    let text = params.text("text")
    guard text != nil || params.values["quiet"] as? Bool == true else { throw Refusal("wait needs ms, text or quiet: true.") }
    while true {
      // A page that is being replaced cannot answer; the next round asks the new one.
      let found: Any?? = text != nil ? try? await script("return kino.shows(text)", ["text": text!]) : try? await script("return kino.quietFor() > 500")
      if crashed { throw Refusal("The page crashed. Use reload or goto.") }
      if found as? Bool == true, text != nil || web?.isLoading == false { return text == nil ? ["quiet": true] : [:] }
      if Date() > end {
        if let text { throw Refusal("The page did not show \"\(cut(text, 80))\" in time.") }
        return ["quiet": false]
      }
      await pause(0.1)
    }
  }

  // MARK: Pointer and keyboard

  func note(_ type: String, _ fields: [String: Any]) {
    let t = CMClockGetTime(CMClockGetHostTimeClock()).seconds
    log.append(["type": type, "t": t, "x": round1(hand.x), "y": round1(hand.y)].merging(fields) { $1 })
  }

  func point(_ params: Params) throws -> CGPoint {
    let size = try page().bounds.size
    return CGPoint(x: try params.needed(params.number("x", 0...size.width), "x"), y: try params.needed(params.number("y", 0...size.height), "y"))
  }

  /// The hand's place in the window's own points, which count from the bottom left.
  func inWindow(_ web: WKWebView) -> NSPoint { web.convert(NSPoint(x: hand.x, y: hand.y), to: nil) }

  func mouse(_ type: NSEvent.EventType, _ web: WKWebView, clicks: Int = 0) -> NSEvent? {
    NSEvent.mouseEvent(with: type, location: inWindow(web), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: clicks, pressure: type == .leftMouseDown ? 1 : 0)
  }

  /// Does `step` 60 times a second for this long, with how far along it is (0 to 1).
  func animate(_ seconds: Double, _ step: (Double) -> Void) async {
    let start = ProcessInfo.processInfo.systemUptime, steps = max(1, Int((seconds * 60).rounded()))
    for i in 1...steps {
      await pause(start + seconds * Double(i) / Double(steps) - ProcessInfo.processInfo.systemUptime)
      step(Double(i) / Double(steps))
    }
  }

  func move(to end: CGPoint, over ms: Double? = nil) async throws {
    let web = try page(), start = hand
    let seconds = (ms ?? min(900, 200 + hypot(end.x - start.x, end.y - start.y) * 0.6)) / 1000
    await animate(seconds) { part in
      hand = CGPoint(x: start.x + (end.x - start.x) * ease(part), y: start.y + (end.y - start.y) * ease(part))
      note("move", [:])
      guard let event = mouse(.mouseMoved, web) else { return }
      // WebKit hears pointer moves through the owner of its tracking area, not through the view.
      let moved = #selector(NSResponder.mouseMoved(with:))
      for area in web.trackingAreas where area.options.contains(.mouseMoved) {
        if let owner = area.owner as? NSObject, owner !== web, owner.responds(to: moved) { owner.perform(moved, with: event) }
      }
    }
  }

  func click(_ params: Params) async throws {
    let web = try page()
    try await aim(at: params)
    if try await script("return kino.opens(x, y)", ["x": hand.x, "y": hand.y]) as? Bool == true { throw Refusal("A press there opens a menu or a calendar. Use select with its name and a value.") }
    await pause(0.03)
    // A press sent through the window would lift it over every other window. Straight to the page,
    // it does not.
    if let down = mouse(.leftMouseDown, web, clicks: 1) { note("down", ["button": "left", "clicks": 1]); web.mouseDown(with: down) }
    await pause(0.06)
    if let up = mouse(.leftMouseUp, web, clicks: 1) { note("up", ["button": "left"]); web.mouseUp(with: up) }
    await pause(0.12)
  }

  /// Moves the hand onto the thing that was chosen. A menu that opens on the way can push things
  /// aside, so it looks again before the press.
  func aim(at params: Params) async throws {
    let name = try params.needed(params.text("name"), "name")
    let thing: [String: Any] = ["n": try params.needed(params.number("n", 1...10_000), "n"), "name": name, "words": params.text("words") ?? ""]
    for _ in 0..<4 {
      guard let box = try await script("return await kino.exact(n, name, words)", thing) as? [Double], box.count == 4 else { throw Refusal("\"\(cut(name, 80))\" is not on the page now.") }
      let target = CGPoint(x: box[0] + box[2] / 2, y: box[1] + box[3] / 2)
      if hypot(target.x - hand.x, target.y - hand.y) < 2 { return }
      try await move(to: target)
      await pause(0.03)
    }
    throw Refusal("\"\(cut(name, 80))\" keeps moving, so it was not clicked.")
  }

  func press(_ web: WKWebView, _ characters: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags, hold: Double) async {
    for type in [NSEvent.EventType.keyDown, .keyUp] {
      guard let event = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window?.windowNumber ?? 0, context: nil, characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code) else { continue }
      if type == .keyDown { web.keyDown(with: event); await pause(hold) } else { web.keyUp(with: event) }
    }
  }

  func type(_ params: Params) async throws {
    let web = try page(), text = try params.needed(params.text("text"), "text"), gap = (try params.number("msPerKey", 0...2000) ?? 60) / 1000
    guard text.count <= 5000 else { throw Refusal("text is longer than 5000 characters.") }
    guard !text.contains("\t") else { throw Refusal("Typing never leaves the field. Send the key tab instead.") }
    for character in text {
      // Looked at before every character, because the page can move the keyboard elsewhere.
      let field = try await script("return kino.typing()") as? String ?? ""
      if field.isEmpty { throw Refusal("Nothing on the page is ready for typing. Click a field first.") }
      if field == "line", text.contains(where: \.isNewline) { throw Refusal("That field takes one line. Type it without a line break, and send the key enter to finish it.") }
      if character.isNewline {
        // A new line, not the Enter that sends in many chats.
        note("key", ["key": "enter", "mods": ["shift"]])
        await press(web, "\r", 36, .shift, hold: 0.03)
      } else if let key = KEY_CODES[character] {
        note("key", ["key": kind(of: character)])
        await press(web, String(character), key.code, key.shift ? .shift : [], hold: min(gap / 2, 0.04))
      } else {
        // No key types this one (an accent, an emoji), so it arrives the way an input method sends it.
        note("key", ["key": kind(of: character)])
        (web as? NSTextInputClient)?.insertText(String(character), replacementRange: NSRange(location: NSNotFound, length: 0))
      }
      await pause(gap - min(gap / 2, 0.04))
    }
    await pause(0.05)
  }

  /// `enter` however it was written, and " " as `space`.
  func keyName(_ params: Params) throws -> String {
    let name = try params.needed(params.text("key"), "key")
    return name == " " ? "space" : NAMED_KEYS[name.lowercased()] == nil ? name : name.lowercased()
  }
  func mods(_ params: Params) -> [String] { params.values["mods"] as? [String] ?? [] }

  func key(_ params: Params) async throws {
    let web = try page(), name = try keyName(params), mods = mods(params)
    let same = try await script("return kino.stillPresses(key, mods, before)", ["key": name, "mods": mods, "before": params.values["presses"] as? [[String: Any]] ?? []]) as? Bool
    guard same == true else { throw Refusal("The page changed, and \(name) would press something else now, so it was not pressed. Look again.") }
    var flags: NSEvent.ModifierFlags = []
    for mod in mods {
      guard let flag = MODIFIERS[mod] else { throw Refusal("mods can hold cmd, ctrl, alt and shift.") }
      flags.insert(flag)
    }
    let shortcut = !flags.isDisjoint(with: [.command, .control])
    var fields: [String: Any] = mods.isEmpty ? [:] : ["mods": mods]
    if let key = NAMED_KEYS[name], let scalar = UnicodeScalar(key.character) {
      fields["key"] = key.kind
      note("key", fields)
      if key.character >= 0xF700 { flags.formUnion([.function, .numericPad]) }
      await press(web, String(Character(scalar)), key.code, flags, hold: 0.03)
    } else if name.count == 1, let character = name.first, let key = KEY_CODES[character] {
      if flags.contains(.command), ["c", "v", "x"].contains(name.lowercased()) { throw Refusal("Copy and paste would use the person's own clipboard. Type the text instead.") }
      // A shortcut is no typed text, so the film may show which one it was.
      fields["key"] = shortcut ? name.lowercased() : kind(of: character)
      note("key", fields)
      if key.shift { flags.insert(.shift) }
      await press(web, name, key.code, flags, hold: 0.03)
      // Select all comes from an app's Edit menu, which a window in the back does not get.
      if flags == .command, name == "a" { web.selectAll(nil) }
    } else {
      throw Refusal("key must be one character of a US keyboard or one of: \(NAMED_KEYS.keys.sorted().joined(separator: ", ")).")
    }
    await pause(0.05)
  }

  /// dy above 0 goes down the page. The answer's scroll entries have the sign real scrolling has
  /// in a recording: below 0 going down.
  func scroll(_ params: Params) async throws {
    let web = try page(), size = web.bounds.size
    let dy = try params.needed(params.number("dy", -100_000...100_000), "dy")
    let ms = try params.number("ms", 0...20_000) ?? min(1800, 400 + abs(dy) * 0.8)
    if let x = try params.number("x", 0...size.width), let y = try params.number("y", 0...size.height), hand != CGPoint(x: x, y: y) { try await move(to: CGPoint(x: x, y: y)) }
    var sent = 0
    send(web, 0, phase: 1)
    await animate(ms / 1000) { part in
      let next = Int((-dy * ease(part)).rounded())
      if next != sent { send(web, next - sent, phase: 2); note("scroll", ["dx": 0, "dy": next - sent]) }
      sent = next
    }
    send(web, 0, phase: 4)
    await pause(0.1)
  }

  /// One step of a two-finger scroll. Only an event counted in pixels, with a phase, scrolls smoothly.
  func send(_ web: WKWebView, _ pixels: Int, phase: Int64) {
    guard let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(pixels), wheel2: 0, wheel3: 0) else { return }
    event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
    event.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
    // An event without a window gives its place on the screen as its place in the window, so aim
    // it there. It is handed to the page, never posted.
    let place = inWindow(web)
    event.location = CGPoint(x: place.x, y: CGDisplayBounds(CGMainDisplayID()).height - place.y)
    if let event = NSEvent(cgEvent: event) { web.scrollWheel(with: event) }
  }
}

// MARK: - What the page asks for

extension Browser: WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandlerWithReply, NSWindowDelegate {
  /// The one address rule. Links, redirects, scripts and new windows all come through here.
  func allows(_ url: URL?) -> Bool {
    guard let origin = Origin(url) else { return false }
    return allowed.contains(origin) || (signingIn && origin.scheme == "https")
  }
  func passes(_ url: URL?) -> Bool {
    if allows(url) { return true }
    blocked = blocked ?? cut(url?.absoluteString, 500)
    return false
  }

  func webView(_ web: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler decide: @escaping (WKNavigationActionPolicy) -> Void) {
    let url = action.request.url
    if action.shouldPerformDownload {
      refuse("download", url?.lastPathComponent)
      return decide(.cancel)
    }
    // A frame inside the page may show other sites, but no other kinds of address.
    if let frame = action.targetFrame, !frame.isMainFrame { return decide(["http", "https", "about", "blob", "data"].contains(url?.scheme?.lowercased()) ? .allow : .cancel) }
    decide(passes(url) ? .allow : .cancel)
  }
  func webView(_ web: WKWebView, decidePolicyFor response: WKNavigationResponse, decisionHandler decide: @escaping (WKNavigationResponsePolicy) -> Void) {
    if !response.canShowMIMEType {
      refuse("download", response.response.suggestedFilename)
      return decide(.cancel)
    }
    guard response.isForMainFrame else { return decide(.allow) }
    guard passes(response.response.url) else { return decide(.cancel) }
    status = (response.response as? HTTPURLResponse)?.statusCode
    decide(.allow)
  }
  func webView(_ web: WKWebView, didCommit navigation: WKNavigation!) { showAddress() }
  func webView(_ web: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { failed(error) }
  func webView(_ web: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { failed(error) }
  func failed(_ error: Error) {
    let error = error as NSError
    // These two only say that another load took over, or that a rule above said no.
    if (error.domain == NSURLErrorDomain && error.code == NSURLErrorCancelled) || (error.domain == "WebKitErrorDomain" && error.code == 102) { return }
    failure = error.localizedDescription
  }
  func webViewWebContentProcessDidTerminate(_ web: WKWebView) {
    crashed = true
    writeLine(["event": "crashed"])
  }

  /// Something the page wanted that kino does not do, for the next answer.
  func refuse(_ kind: String, _ text: String?) {
    if dialogs.count < 10 { dialogs.append(["kind": kind, "text": cut(text, 200)]) }
  }
  /// A link or script that wants a new window: an allowed address opens in this one.
  func webView(_ web: WKWebView, createWebViewWith setup: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
    if passes(action.request.url) { web.load(action.request) }
    return nil
  }
  func webView(_ web: WKWebView, runJavaScriptAlertPanelWithMessage text: String, initiatedByFrame frame: WKFrameInfo, completionHandler done: @escaping () -> Void) {
    refuse("alert", text)
    done()
  }
  func webView(_ web: WKWebView, runJavaScriptConfirmPanelWithMessage text: String, initiatedByFrame frame: WKFrameInfo, completionHandler done: @escaping (Bool) -> Void) {
    refuse("confirm", text)
    done(false)
  }
  func webView(_ web: WKWebView, runJavaScriptTextInputPanelWithPrompt text: String, defaultText: String?, initiatedByFrame frame: WKFrameInfo, completionHandler done: @escaping (String?) -> Void) {
    refuse("prompt", text)
    done(nil)
  }
  func webView(_ web: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters, initiatedByFrame frame: WKFrameInfo, completionHandler done: @escaping ([URL]?) -> Void) {
    refuse("file", nil)
    done(nil)
  }
  func webView(_ web: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin, initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType, decisionHandler decide: @escaping (WKPermissionDecision) -> Void) {
    refuse("camera or microphone", nil)
    decide(.deny)
  }

  /// A frame asks whether its menus must stay shut. Remembered, so that signIn can tell it later.
  func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage, replyHandler reply: @escaping (Any?, String?) -> Void) {
    if message.frameInfo.isMainFrame { frames = [] }
    if frames.count < 200 { frames.append(message.frameInfo) }
    reply(!signingIn, nil)
  }

  /// The person closed the sign-in window: the page goes back behind everything, still open.
  func windowShouldClose(_ window: NSWindow) -> Bool {
    signIn(false)
    return false
  }
}

// MARK: - Program

/// The person can copy, paste and select all while they sign in.
func editMenu() -> NSMenu {
  let bar = NSMenu(), edit = NSMenu(title: "Edit"), holder = NSMenuItem()
  for (title, action, key) in [("Cut", "cut:", "x"), ("Copy", "copy:", "c"), ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")] {
    edit.addItem(withTitle: title, action: Selector(action), keyEquivalent: key)
  }
  holder.submenu = edit
  bar.addItem(holder)
  return bar
}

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
  FileHandle.standardError.write(Data("usage: kino-browser serve | --version\n".utf8))
  exit(2)
}

// macOS would turn typed quotes, dashes and words into others. The page gets what kino typed.
UserDefaults.standard.register(defaults: Dictionary(uniqueKeysWithValues: ["QuoteSubstitution", "DashSubstitution", "TextReplacement", "SpellingCorrection"].flatMap {
  [("NSAutomatic\($0)Enabled", false), ("WebAutomatic\($0)Enabled", false)]
}))
let app = QuietApp.shared as! QuietApp
app.setActivationPolicy(.accessory)
app.mainMenu = editMenu()
let browser = Browser(app: app)
let (requests, queue) = AsyncStream.makeStream(of: Request.self)
Task { @MainActor in
  // One at a time, in the order they came.
  for await request in requests {
    do { writeLine(["id": request.id, "result": try await browser.handle(request.method, request.params)]) }
    catch { writeLine(["id": request.id, "error": ["message": error.localizedDescription]]) }
  }
}
readRequests({ queue.yield($0) }, closed: {
  // kino is gone. Asking for the cookies and a short moment let WebKit save them first.
  DispatchQueue.main.async {
    browser.web?.configuration.websiteDataStore.httpCookieStore.getAllCookies { _ in }
    browser.close()
  }
  DispatchQueue.main.asyncAfter(deadline: .now() + 1) { exit(0) }
})
writeLine(["event": "ready", "version": VERSION])
app.run()
