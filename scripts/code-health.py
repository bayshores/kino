#!/usr/bin/env python3
"""Stops old mistakes from coming back: huge files, huge functions, copied code, unused code.

    python3 scripts/code-health.py              check (run it before every commit)
    python3 scripts/code-health.py --update     after you removed a problem: lower the records
    python3 scripts/code-health.py --self-test  prove that each check still catches its mistake

The problems the code already had are recorded in scripts/code-health.json. They may shrink but
never grow, and a new one fails. A record of a problem that is gone fails too, because it would let
the problem come back: --update removes it. --update only lowers or removes records. Raising one is
an edit by hand that also needs a sentence under "why" (docs/testing.md shows how).
"""

import argparse
import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

FILE_LINES = 1000
FUNCTION_LINES = 200
COPY_LINES = 6
RECORD = "scripts/code-health.json"
SECTIONS = ("files", "functions", "copies", "unused", "banned")

RENAME, OWN_FINDER, DEAD_CODE = "fs_rename", "own_project_or_scene_finder", "allow_dead_code"
HEX_COLOR = "own_hex_color_reader"
SHARED_COUNT = "shared_counter_in_tests"
TEST_MARK = re.compile(r"#\[(?:\w+::)?test\b")
BANNED = {
    RENAME: (
        # Called by its path, or imported in a group: use std::fs::{self, rename}.
        re.compile(r"\bfs::rename\b|\bfs::\{[^;]*\brename\b[^;]*;"),
        "has its own fs::rename. Call kino_store instead (crates/kino-store/src/atomic.rs): "
        "write_atomic or write_atomic_fast saves a file and is safe when two saves run at once, "
        "move_into_place gives a finished file its name, replace_folder puts a new folder in place.",
    ),
    OWN_FINDER: (
        re.compile(
            r"^ *(?:pub(?:\([^)]*\))? )?(?:async )?fn "
            r"(?:resolve_project_id|resolve_call_project|resolve_target_project|select_scene)\b",
            re.M,
        ),
        "has its own function that finds the project or the scene of a call. Delete it and use "
        "crates/kino-agent/src/call_target.rs, so that every tool finds the same project and scene.",
    ),
    DEAD_CODE: (
        re.compile(r"\b(?:allow|expect)\([^)]*\bdead_code\b"),
        "hides unused code with allow(dead_code). Delete the unused code and the allow line.",
    ),
    HEX_COLOR: (
        re.compile(
            r"\bu8::from_str_radix\b"
            r"|\b[iu]\d+::from_str_radix\(\s*&?\s*(?:hex|color|digits|rgba?)\b"
        ),
        "reads a hex color by itself. Call kino_schema::color::hex_rgba (or hex_byte for one byte): "
        "it reads #rgb, #rgba, #rrggbb and #rrggbbaa the same way everywhere.",
    ),
    SHARED_COUNT: (
        re.compile(r"\bglobal_perf_counters\(\)"),
        "reads the counter of the whole program in a file with several tests. Tests run at the same "
        "moment, so another one changes the number and this one fails now and then. Read "
        "store.counters() or agent_state.counters(), or give the test a file of its own.",
    ),
}

# Comments, raw strings, strings and characters. Lifetimes ('a) are not characters.
TOKEN = re.compile(
    r"""//[^\n]*|/\*.*?\*/|\b(?:br|cr|r)(\#*)".*?"\1|"(?:[^"\\]|\\.)*"|'(?:[^'\\\n]|\\[^\n][^'\n]*)'""",
    re.S,
)
FUNCTION = re.compile(
    r'^( *)(?:pub(?:\([^)]*\))? )?(?:default )?(?:const )?(?:async )?(?:unsafe )?'
    r'(?:extern " *" )?fn (\w+)',
    re.M,
)
PUBLIC = re.compile(
    r'^ *pub (?:(?:const |async |unsafe |extern " *" )*fn|struct|enum|const|static(?: mut)?) (\w+)',
    re.M,
)
# Not the uses in &'static Name and *const Name.
DEFINITION = re.compile(
    r"(?<!['*])\b(?:fn|struct|enum|const|static mut|static|type|trait|union|mod) (?!fn\b|mut\b)(\w+)"
)
PUBLIC_USE = re.compile(r"^ *pub use [^;]+;", re.M)
IMPL_LINE = re.compile(r"^ *(?:unsafe )?impl\b[^{;]*", re.M)
CFG_TEST = re.compile(r"^( *)#\[cfg\((?:test|all\(test\b[^\n]*\))\)\]", re.M)
TEST_MODULE = re.compile(r'(?:#\[path = "([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))? )?mod (\w+);')
WORD = re.compile(r"[A-Za-z_]\w*")
ITEM_LINE = {}


def blank(text):
    """The same number of characters and lines, with nothing on them."""
    return " " * len(text) if "\n" not in text else re.sub(r"[^\n]", " ", text)


def item_end(code, start, indent):
    """Where the item starting at `start` ends, and where its body begins (None without a body).

    rustfmt puts the last line of an item at the same indentation as its first line.
    """
    line = ITEM_LINE.get(indent)
    if line is None:
        line = ITEM_LINE[indent] = re.compile(r"^ {%d}(?! )[^\n]*?([;,{}]) *$" % indent, re.M)
    found = line.search(code, start)
    if not found:
        return len(code), None
    if found.group(1) != "{":
        return found.end(), None
    close = code.find("\n" + " " * indent + "}", found.end())
    if close < 0:
        return len(code), found.end()
    line_end = code.find("\n", close + 1)
    return (len(code) if line_end < 0 else line_end), found.end()


class Source:
    """One Rust file: `code` without comments and strings, `words` without comments."""

    def __init__(self, path, text):
        self.path = path
        self.test_modules = []
        code, words, at = [], [], 0
        for token in TOKEN.finditer(text):
            plain, piece = text[at : token.start()], token.group()
            at = token.end()
            code += (plain, '"' + blank(piece[1:-1]) + '"' if piece[-1] == '"' else blank(piece))
            words += (plain, blank(piece) if piece[0] == "/" else piece)
        self.code = "".join(code) + text[at:]
        self.words = "".join(words) + text[at:]
        parts = path.split("/")
        self.is_test = "tests" in parts or "benches" in parts or parts[1] == "kino-parity"
        self.live_words, self.test_spans = self.words, []
        for found in CFG_TEST.finditer(self.code):
            if self.test_spans and found.start() < self.test_spans[-1][1]:
                continue
            after = found.end()
            module = TEST_MODULE.match(self.words[after:].lstrip())
            if module:
                self.test_modules += module_files(path, *module.groups())
            # Step over further attributes, down to the item itself.
            while (rest := re.compile(r"\s*#\[[^\n]*\]").match(self.code, after)) is not None:
                after = rest.end()
            line = self.code.find("\n", after)
            same_line = self.code[after:line].strip()
            begin = found.start() if same_line else line + 1
            end, _ = item_end(self.code, begin, len(found.group(1)))
            self.test_spans.append((found.start(), end))
        for start, end in self.test_spans:
            self.live_words = self.live_words[:start] + blank(self.words[start:end]) + self.live_words[end:]

    def in_test(self, position):
        return self.is_test or any(start <= position < end for start, end in self.test_spans)

    def live_lines(self):
        lines = self.code.count("\n")
        return lines - sum(self.code.count("\n", start, end) + 1 for start, end in self.test_spans)

    def functions(self):
        """(name, position, lines, body) of every function that has a body."""
        for found in FUNCTION.finditer(self.code):
            end, body = item_end(self.code, found.start(), len(found.group(1)))
            if body is None:
                continue
            last = self.code.rfind("\n", body, end)
            lines = (" ".join(line.split()) for line in self.words[body:last].split("\n"))
            lines = [line for line in lines if line]
            yield found.group(2), found.start(), self.code.count("\n", found.start(), end) + 1, lines


def module_files(path, named, module):
    """The files `mod module;` in `path` can mean."""
    folder, name = os.path.split(path)
    if named:
        return [os.path.normpath(os.path.join(folder, named))]
    if name not in ("lib.rs", "main.rs", "mod.rs"):
        folder = os.path.join(folder, name[:-3])
    return [f"{folder}/{module}.rs", f"{folder}/{module}/mod.rs"]


def source_files(root, ending):
    for folder, folders, names in os.walk(root / "crates"):
        folders[:] = sorted(name for name in folders if name != "target")
        for name in sorted(names):
            if name.endswith(ending):
                yield Path(folder, name).relative_to(root).as_posix()


def measure(root):
    """Every problem in the code today: {section: {key: size}}."""
    now = {section: {} for section in SECTIONS}
    sources = [Source(path, (root / path).read_text("utf-8")) for path in source_files(root, ".rs")]
    test_files = {path for source in sources for path in source.test_modules}
    bodies, uses, public = {}, Counter(), []
    for path in source_files(root, ".wgsl"):
        uses.update(WORD.findall((root / path).read_text("utf-8")))

    for source in sources:
        path = source.path
        source.is_test = source.is_test or path in test_files
        for name, position, lines, body in source.functions():
            if len(body) >= COPY_LINES:
                bodies.setdefault("\n".join(body), set()).add(f"{path}::{name}")
            if lines > FUNCTION_LINES and not source.in_test(position):
                key = f"{path}::{name}"
                now["functions"][key] = max(lines, now["functions"].get(key, 0))
        for rule, (pattern, _) in BANNED.items():
            if rule == RENAME and path == "crates/kino-store/src/atomic.rs":
                continue
            # A test may move a file on purpose, or read the color it checks by itself.
            places = [source.in_test(hit.start()) for hit in pattern.finditer(source.code)]
            if rule == SHARED_COUNT:
                hits = places.count(True) if len(TEST_MARK.findall(source.code)) > 1 else 0
            else:
                hits = len(places) - (places.count(True) if rule in (RENAME, HEX_COLOR) else 0)
            if hits:
                now["banned"][f"{rule} {path}"] = hits
        if source.is_test:
            continue
        if source.live_lines() > FILE_LINES:
            now["files"][path] = source.live_lines()
        public += (
            (path, found.group(1))
            for found in PUBLIC.finditer(source.code)
            if not source.in_test(found.start())
        )
        live = PUBLIC_USE.sub(lambda use: " ".join(re.findall(r"\w+(?= as )", use.group())), source.live_words)
        live = IMPL_LINE.sub("", live)
        uses.update(WORD.findall(live))
        uses.subtract(DEFINITION.findall(live))

    now["unused"] = {f"{path}::{name}": 1 for path, name in public if uses[name] <= 0}
    for places in bodies.values():
        if len({place.split("::")[0] for place in places}) > 1:
            now["copies"][" + ".join(sorted(places))] = len(places)
    return now


def names_in(section, key):
    """What a record is about, without its file, so that moved code keeps its record."""
    if section == "copies":
        return sorted(place.split("::")[1] for place in key.split(" + "))
    return key.split("::")[-1] if "::" in key else None


def allowed(section, key, record, now):
    """The limit `record` gives to `key`: its own, or that of the same code before it moved."""
    kept = record[section]
    if key in kept:
        return kept[key]
    if section == "copies":
        places = set(key.split(" + "))
        if any(places <= set(old.split(" + ")) for old in kept):
            return len(places)
    name = names_in(section, key)
    moved = [kept[old] for old in kept if old not in now[section] and names_in(section, old) == name]
    return max(moved, default=0) if name else 0


def limit_for(section, size):
    """Sizes get the next full hundred, so that a small edit does not fail."""
    return (size // 100 + 1) * 100 if section in ("files", "functions") else size


def explain(section, key, size, limit):
    if section == "files":
        was = f"its limit is {limit}" if limit else f"a new file may have {FILE_LINES}"
        return (
            f"{key} has {size} lines without its tests, and {was}. "
            "Move one topic of it into its own file, or delete code that nothing uses."
        )
    if section == "functions":
        path, name = key.split("::")
        was = f"its limit is {limit}" if limit else f"a new function may have {FUNCTION_LINES}"
        return (
            f"The function {name} in {path} has {size} lines, and {was}. "
            "Move its steps into smaller functions with plain names."
        )
    if section == "copies":
        places = "\n      ".join(key.split(" + "))
        return (
            "The same function body is in more than one file:\n      "
            f"{places}\n    Keep one, make it pub(crate) or pub, delete the others and call the one you kept."
        )
    if section == "unused":
        path, name = key.split("::")
        return (
            f"{name} in {path} is public, but nothing outside tests uses it. "
            "Delete it together with the tests that only cover it, or use it."
        )
    rule, path = key.split(" ", 1)
    return f"{path} {BANNED[rule][1]} (found {size}, allowed {limit})"


def new_problems(now, record):
    problems = []
    for section in SECTIONS:
        for key, size in sorted(now[section].items()):
            limit = allowed(section, key, record, now)
            if size > limit:
                problems.append((section, key, size, explain(section, key, size, limit)))
    return problems


def lowered(now, record):
    """The record after an update: never a higher limit and never a new problem."""
    new = {section: {} for section in SECTIONS}
    for section in SECTIONS:
        for key, size in now[section].items():
            limit = min(limit_for(section, size), allowed(section, key, record, now))
            if limit:
                new[section][key] = limit
    kept = {f"{section} {key}" for section in SECTIONS for key in new[section]}
    new["why"] = {about: text for about, text in record["why"].items() if about in kept}
    return new


def outdated(now, record):
    """Records of problems that are gone. Kept, they would let the same problem come back.

    A file or function that only got shorter is not one of them, so that small edits pass.
    """
    gone = []
    for section in SECTIONS:
        for key, limit in sorted(record[section].items()):
            size = now[section].get(key, 0)
            if not size:
                gone.append(f"{section}: {key}")
            elif section == "banned" and size < limit:
                gone.append(f"{section}: {key} (now {size}, recorded {limit})")
    return gone


def raised_without_why(record, base):
    """Records higher than in `base` that no new sentence under "why" explains."""
    errors = []
    for section in SECTIONS:
        for key, limit in sorted(record[section].items()):
            before = allowed(section, key, base, record)
            about = f"{section} {key}"
            why = str(record["why"].get(about, "")).strip()
            if limit > before and (len(why) < 10 or why == base["why"].get(about)):
                errors.append(
                    f'{RECORD} raises "{key}" ({section}) from {before} to {limit} without a reason. '
                    "Put the old value back and fix the code, or add this line under "
                    f'"why": "{about}": "<one sentence: why this cannot be fixed now>".'
                )
    return errors


def read_record(text):
    """The JSON file as {section: {key: limit}} plus "why"."""
    data = json.loads(text)
    record = {section: dict(data.get(section, {})) for section in ("files", "functions")}
    record["copies"] = {" + ".join(sorted(places)): len(places) for places in data.get("copies", [])}
    record["unused"] = {
        f"{path}::{name}": 1 for path, names in data.get("unused", {}).items() for name in names
    }
    record["banned"] = {
        f"{rule} {path}": count
        for rule, paths in data.get("banned", {}).items()
        for path, count in paths.items()
    }
    record["why"] = data.get("why", {})
    return record


def record_text(record):
    """The JSON file, sorted, so that the same code always gives the same text."""
    unused, banned = {}, {rule: {} for rule in BANNED}
    for key in sorted(record["unused"]):
        path, name = key.split("::")
        unused.setdefault(path, []).append(name)
    for key, count in record["banned"].items():
        rule, path = key.split(" ", 1)
        banned[rule][path] = count
    data = {
        "about": "Known problems, checked by scripts/code-health.py. Lower with --update. "
        "Raise by hand only, with a sentence under why.",
        "files": record["files"],
        "functions": record["functions"],
        "copies": sorted(key.split(" + ") for key in record["copies"]),
        "unused": unused,
        "banned": banned,
        "why": record["why"],
    }
    return json.dumps(data, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def base_record(root, ref):
    """The record where this work left `ref` (main), or None when git cannot tell."""

    def git(*words):
        done = subprocess.run(["git", *words], cwd=root, capture_output=True, text=True, check=False)
        return done.stdout if done.returncode == 0 else None

    try:
        start = (git("merge-base", "HEAD", ref) or ref).strip()
        text = git("show", f"{start}:{RECORD}")
        return read_record(text) if text else None
    except (OSError, ValueError):
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("--update", action="store_true", help="lower or remove records, never raise one")
    parser.add_argument("--self-test", action="store_true", help="prove that each check catches its mistake")
    parser.add_argument("--base", default="origin/main", help="git commit whose records may not be raised")
    options = parser.parse_args()
    if options.self_test:
        return self_test()
    return check(Path(__file__).resolve().parent.parent, options.update, options.base)


def check(root, update, ref):
    """Compare the code in `root` with its record, print what to do, and return the exit code."""
    file = root / RECORD
    now = measure(root)
    if file.exists():
        try:
            record = read_record(file.read_text("utf-8"))
        except (ValueError, AttributeError, TypeError) as error:
            print(f"{RECORD} cannot be read ({error}). Repair it, or get it back with: git checkout {RECORD}")
            return 1
    elif update:
        record = {section: {key: limit_for(section, size) for key, size in now[section].items()} for section in SECTIONS}
        record["why"] = {}
    else:
        print(f"{RECORD} is missing. Get it back with: git checkout {RECORD}")
        return 1

    problems = new_problems(now, record)
    smaller = lowered(now, record)
    if update:
        file.write_text(record_text(smaller), "utf-8")
        record = smaller
    base = base_record(root, ref)
    raised = raised_without_why(record, base) if base else []

    counts = ", ".join(f"{len(now[section])} {section}" for section in SECTIONS)
    if problems or raised:
        print(f"Code health: {len(problems) + len(raised)} new problem(s). Fix each one:\n")
        for text in [problem[3] for problem in problems] + raised:
            print(f"  - {text}\n")
        if problems:
            section, key, size, _ = problems[0]
            print(
                "Fix the code, do not raise a limit to get past this check. Only when a fix is truly not\n"
                f"possible now: write the new limit into {RECORD} by hand and say why there, under \"why\".\n"
                f'For the first problem: "{section}" gets {json.dumps(key)} (now {size}), and "why" gets\n'
                f'  {json.dumps(f"{section} {key}")}: "<one sentence>"'
            )
        return 1
    gone = outdated(now, record)
    if gone:
        print(f"Code health: {len(gone)} recorded problem(s) are fixed or moved, but {RECORD} still allows them:\n")
        for text in gone:
            print(f"  - {text}")
        print(
            "\nThe code is fine. Only the record is out of date, and the same problem could come back unseen.\n"
            f"Run this, then commit {RECORD} with your change:\n"
            "  python3 scripts/code-health.py --update"
        )
        return 1
    print(f"Code health: no new problems. Still recorded: {counts}.")
    if base is None:
        print(f"(Raised records were not compared: {ref} has no {RECORD} here.)")
    if smaller != record:
        print("Some limits are now higher than needed. You can lower them: python3 scripts/code-health.py --update")
    return 0


# Self test: one tiny made-up project per mistake.

BODY = "".join(f"    let step_{n} = input + {n};\n" for n in range(7))


def self_test():
    failures = []

    def expect(what, truth):
        print(f"  {'ok  ' if truth else 'FAIL'} {what}")
        if not truth:
            failures.append(what)

    def problems_of(files, record=None):
        with tempfile.TemporaryDirectory(prefix="kino-code-health-") as folder:
            for name, text in files.items():
                path = Path(folder, "crates/demo/src", name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
            now = measure(Path(folder))
        return now, new_problems(now, record or read_record("{}"))

    tested = set()

    def caught(files, kind, record=None):
        """Whether `files` have one problem, of this kind: a section, or the rule of a banned use."""
        tested.add(kind)
        found = problems_of(files, record)[1]
        return [key.split(" ")[0] if section == "banned" else section for section, key, *_ in found] == [kind]

    long_file = "// line\n" * 1001
    long_function = "fn long() {\n" + "    step();\n" * 200 + "}\n"
    test_module = "#[cfg(test)]\nmod tests {\n%s}\n"
    print("Code health self test:")
    expect("a file over 1000 lines is caught", caught({"a.rs": long_file}, "files"))
    expect("test lines do not count for a file", not problems_of({"a.rs": test_module % long_file})[1])
    grown = read_record('{"files": {"crates/demo/src/a.rs": 1000}}')
    expect("a recorded file that grows is caught", caught({"a.rs": long_file}, "files", grown))
    expect("a function over 200 lines is caught", caught({"a.rs": long_function}, "functions"))
    brace_text = 'fn long() {\n    let text = "\n}\n";\n' + "    step();\n" * 200 + "}\n"
    expect("a brace inside text does not end a function", caught({"a.rs": brace_text}, "functions"))
    inside = "    " + long_function.replace("\n", "\n    ").rstrip() + "\n"
    expect("a long test function is not counted", not problems_of({"a.rs": test_module % inside})[1])

    one = f"fn one(input: u32) {{\n{BODY}}}\n"
    other = f"fn other(input: u32) {{\n    // Its own comment.\n{BODY.replace(' + ', '  + ')}}}\n"
    expect("a copied function is caught", caught({"a.rs": one, "b.rs": other}, "copies"))
    pair = read_record('{"copies": [["crates/demo/src/a.rs::one", "crates/demo/src/b.rs::other"]]}')
    expect("a recorded copy passes", not problems_of({"a.rs": one, "b.rs": other}, pair)[1])
    expect("one more copy is caught", caught({"a.rs": one, "b.rs": other, "c.rs": one}, "copies", pair))

    unused = "pub fn lonely() {}\n"
    test_use = test_module % "    fn t() {\n        super::lonely();\n    }\n"
    only_tests = {"a.rs": unused + test_use, "lib.rs": "pub use a::lonely;\n// lonely\n"}
    expect("public code that only tests use is caught", caught(only_tests, "unused"))
    for item in ("struct lonely;", "enum lonely {}", "const lonely: u8 = 1;", "static lonely: u8 = 1;"):
        expect(f"an unused pub {item.split()[0]} is caught", caught({"a.rs": f"pub {item}\n"}, "unused"))
    expect("public code in use passes", not problems_of({"a.rs": unused, "b.rs": "fn b() { lonely() }\n"})[1])
    kept = {"a.rs": "pub struct Kept;\n", "b.rs": "fn b(kept: &'static Kept) {}\n"}
    expect("a use behind 'static counts as used", not problems_of(kept)[1])
    expect("a name in text counts as used", not problems_of({"a.rs": unused, "b.rs": 'fn b() { x("lonely") }\n'})[1])

    rename = "fn save() {\n    std::fs::rename(a, b);\n}\n"
    expect("a hand-written file save is caught", caught({"a.rs": rename}, RENAME))
    expect("a rename in a test passes", not problems_of({"a.rs": test_module % rename})[1])
    home = {"../../kino-store/src/atomic.rs": rename}
    expect("the shared save itself passes", not problems_of(home)[1])
    grouped = "use std::{\n    fs::{self, File, rename},\n    io,\n};\nfn save() {\n    rename(a, b);\n}\n"
    expect("a rename from a grouped import is caught", caught({"a.rs": grouped}, RENAME))
    alone = "use std::fs::{self, File};\nfn save() {\n    names.rename(a);\n}\n"
    expect("another function called rename passes", not problems_of({"a.rs": alone})[1])
    for name in ("resolve_project_id", "resolve_call_project", "resolve_target_project", "select_scene"):
        finder = f"fn {name}() {{}}\n"
        expect(f"a private {name} is caught", caught({"a.rs": finder}, OWN_FINDER))
    expect("a pub(crate) select_scene is caught", caught({"a.rs": "pub(crate) " + finder}, OWN_FINDER))
    shared = "pub(crate) fn call_project() {}\npub(crate) fn call_scene() {}\n"
    expect("the shared finders pass", not problems_of({"a.rs": shared})[1])
    for hidden in ("allow(dead_code)", "expect(unused, dead_code)", "cfg_attr(test, allow(dead_code))"):
        expect(f"{hidden} is caught", caught({"a.rs": f"#[{hidden}]\nfn a() {{}}\n"}, DEAD_CODE))

    red = "fn red(text: &str) {\n    u8::from_str_radix(&text[1..3], 16);\n}\n"
    expect("a private hex color reader is caught", caught({"a.rs": red}, HEX_COLOR))
    whole = "fn rgb(hex: &str) {\n    u32::from_str_radix(hex, 16);\n}\n"
    expect("a hex color read as one number is caught", caught({"a.rs": whole}, HEX_COLOR))
    shared = "fn red(text: &str) {\n    hex_rgba(text);\n    u64::from_str_radix(&key[..16], 16);\n}\n"
    expect("the shared color reader and other hex numbers pass", not problems_of({"a.rs": shared})[1])
    counting = "#[test]\nfn a() {\n    global_perf_counters().snapshot();\n}\n"
    two = test_module % (counting + "#[tokio::test]\nasync fn b() {}\n")
    expect("a shared counter beside other tests is caught", caught({"a.rs": two}, SHARED_COUNT))
    expect("a shared counter in a test alone passes", not problems_of({"a.rs": test_module % counting})[1])
    untested = sorted((set(SECTIONS) - {"banned"} | set(BANNED)) - tested)
    expect(f"every kind of problem has a case above {untested or ''}".strip(), not untested)

    path = "crates/demo/src/a.rs"
    now, _ = problems_of({"a.rs": long_file})
    high, low = read_record(f'{{"files": {{"{path}": 1500}}}}'), read_record(f'{{"files": {{"{path}": 1100}}}}')
    expect("an update lowers a record", lowered(now, high)["files"] == {path: 1100})
    expect("an update does not record a new problem", not lowered(now, read_record("{}"))["files"])
    expect("a record raised without a reason is caught", len(raised_without_why(high, low)) == 1)
    high["why"][f"files {path}"] = "The table is generated by another tool."
    expect("a record raised with a reason passes", not raised_without_why(high, low))
    same = dict(low, why=dict(high["why"]))
    expect("an old reason does not cover a new raise", len(raised_without_why(high, same)) == 1)
    before = read_record('{"functions": {"crates/demo/src/old.rs::long": 300}}')
    expect("moved code keeps its record", not problems_of({"new.rs": long_function}, before)[1])
    expect("the record file reads back the same", read_record(record_text(high)) == high)

    with tempfile.TemporaryDirectory(prefix="kino-code-health-") as folder:
        root = Path(folder)
        source = root / "crates/demo/src"
        source.mkdir(parents=True)
        (root / RECORD).parent.mkdir()

        def passes(files, update=False):
            for name in ("a.rs", "b.rs"):
                (source / name).write_text(files.get(name, ""), "utf-8")
            with contextlib.redirect_stdout(io.StringIO()):
                return check(root, update, "origin/main") == 0

        renames = {"a.rs": rename + rename.replace("save", "store")}
        for what, bad, better in (
            ("file", {"a.rs": long_file}, {}),
            ("function", {"a.rs": long_function}, {}),
            ("copy", {"a.rs": one, "b.rs": other}, {"a.rs": one}),
            ("unused name", {"a.rs": unused}, {}),
            ("banned use", renames, {"a.rs": rename}),
        ):
            (root / RECORD).unlink(missing_ok=True)
            recorded = passes(bad, update=True) and passes(bad)
            expect(f"a fixed {what} that is still recorded is caught", recorded and not passes(better))
            locked = passes(better, update=True) and passes(better)
            expect(f"a fixed {what} cannot come back after --update", locked and not passes(bad))
        (root / RECORD).unlink()
        passes({"a.rs": "// line\n" * 1201}, update=True)
        expect("a file that only got shorter passes", passes({"a.rs": long_file}))
        (root / RECORD).write_text("{", "utf-8")
        expect("a record that cannot be read is caught", not passes({}) and not passes({}, update=True))
        (root / RECORD).unlink()
        expect("a missing record is caught", not passes({}))

    if failures:
        print(f"{len(failures)} self test(s) failed: scripts/code-health.py no longer catches them. Repair the script.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
