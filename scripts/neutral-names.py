#!/usr/bin/env python3
"""Keeps outside names out of the repository and commits tidy.

Files: no link or id of a real video (sample ids are lowercase, such as yt:sample00001), and none of
the names in neutral-names.json (other products, shows, video makers). The names are kept as hashes,
so the list does not mention them either. "allowed" there names the files that must recognize such a
word in a person's request or a video's title, with the reason.

Titles: a pull request becomes one commit on main, so its title is at most 72 characters, plain, and
free of those names. No commit message credits an AI.

  python3 scripts/neutral-names.py               check the files
  python3 scripts/neutral-names.py --event       check the titles and commits of a GitHub Actions run
  python3 scripts/neutral-names.py --add "Name"  put a name on the list
"""
import functools
import gzip
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys

LIST = pathlib.Path(__file__).with_name("neutral-names.json")
VIDEO = re.compile(
    r"(?:\byt:|youtu\.be/|youtube\.com/(?:watch\?(?:[^\s\"']*&)?v=|shorts/|embed/|live/))"
    r"([A-Za-z0-9_-]{11})(?![A-Za-z0-9_-])"
)
WORD = re.compile(r"[a-z0-9]+")
LONGEST_NAME = 3  # words
TITLE_LIMIT = 72
PULL_NUMBER = re.compile(r" \(#\d+\)$")
AI = r"(?:claude|anthropic|codex|openai|copilot|gemini)"
AI_CREDIT = re.compile(rf"(?im)^.*(?:co-authored-by:.*\b{AI}\b|generated with .*{AI}).*$")


@functools.lru_cache(maxsize=1_000_000)
def hashed(name):
    return hashlib.sha256(name.encode()).hexdigest()[:16]


def names_in(line, names):
    words = WORD.findall(line.lower())
    runs = (
        " ".join(words[at : at + size])
        for size in range(1, LONGEST_NAME + 1)
        for at in range(len(words) - size + 1)
    )
    return [run for run in runs if hashed(run) in names]


def real_videos_in(line):
    return [found for found in VIDEO.findall(line) if found != found.lower()]


def file_problems(names, allowed):
    listed = subprocess.run(["git", "ls-files", "-z"], capture_output=True, text=True, check=True)
    problems = []
    needed = set()
    for path in filter(None, listed.stdout.split("\0")):
        # Number tables: nothing to read in them.
        if path.endswith("-vectors.json"):
            continue
        try:
            data = pathlib.Path(path).read_bytes()
            text = (gzip.decompress(data) if path.endswith(".gz") else data).decode("utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            for video in real_videos_in(line):
                problems.append(f"{path}:{number}: real video {video}: use yt:sample00001")
            for name in names_in(line, names):
                needed.add(path)
                if path not in allowed:
                    problems.append(f'{path}:{number}: outside name "{name}": use a made-up one')
    for path in sorted(set(allowed) - needed):
        problems.append(f"{path}: needs no exception now: remove it from neutral-names.json")
    return problems


def title_problems(title, names):
    plain = PULL_NUMBER.sub("", title)
    problems = [f'outside name "{name}"' for name in names_in(plain, names)]
    if len(plain) > TITLE_LIMIT:
        problems.append(f"{len(plain)} characters, at most {TITLE_LIMIT}")
    if re.match(r"(?i)merge (branch|remote|pull request|main|origin)\b", plain):
        problems.append("a merge commit: squash the pull request instead")
    return [f'"{title[:90]}": {problem}' for problem in problems]


def github(path, pick):
    asked = ["gh", "api", "--paginate", path, "--jq", pick]
    return subprocess.run(asked, capture_output=True, text=True, check=True).stdout


def ai_credits(message):
    """Lines that name an AI as an author: a squash copies them from the commits onto main."""
    lines = AI_CREDIT.findall(message)
    return [f'"{line.strip()}": remove this line from the commit message' for line in lines]


def event_problems(names):
    """The pull request's title as it is now and its commits, or the commits pushed to main."""
    event = json.loads(pathlib.Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    if pull := event.get("pull_request"):
        where = f"repos/{os.environ['GITHUB_REPOSITORY']}/pulls/{pull['number']}"
        title = github(where, ".title").strip()
        messages = github(f"{where}/commits", ".[].commit.message")
        return title_problems(title, names) + ai_credits(messages)
    messages = [commit["message"] for commit in event.get("commits", [])]
    return [
        problem
        for message in messages
        for problem in title_problems(message.splitlines()[0], names) + ai_credits(message)
    ]


def self_test():
    names = {hashed("blue heron")}
    assert names_in("made in Blue_Heron, twice", names) == ["blue heron"]
    assert not names_in("a blue sky, one heron", names)
    real = "dQw4w9" + "WgXcQ"
    assert real_videos_in(f"https://www.youtube.com/watch?v={real}&t=1 yt:{real}") == [real, real]
    assert not real_videos_in("yt:sample00001 https://youtu.be/sample00002")
    assert not title_problems("Songs split into parts (#12)", names)
    assert title_problems("x" * 73, names) and title_problems("Merge branch 'main'", names)
    assert title_problems("Copy Blue Heron's menu", names)
    assert ai_credits("Fix\n\nCo-authored-by: Claude Opus <a@b.c>")
    assert not ai_credits("Fix the codex login\n\nCo-authored-by: Ada <a@b.c>")


def main():
    data = json.loads(LIST.read_text())
    if sys.argv[1:2] == ["--add"]:
        for name in sys.argv[2:]:
            words = WORD.findall(name.lower())
            assert 0 < len(words) <= LONGEST_NAME, f"{name}: 1 to {LONGEST_NAME} words"
            data["names"] = sorted({*data["names"], hashed(" ".join(words))})
        LIST.write_text(json.dumps(data, indent=2) + "\n")
        return
    self_test()
    names = set(data["names"])
    if sys.argv[1:] == ["--event"]:
        problems = event_problems(names)
    else:
        problems = file_problems(names, data["allowed"])
    if problems:
        print("Outside names or untidy titles (AGENTS.md, Neutral names):")
        print("\n".join(problems[:60]))
        sys.exit(1)
    print("No outside names.")


main()
