#!/usr/bin/env python3
"""Usage: port_changelog.py VERSION [REV]

Adds the changelog entry of VERSION, read from changelog.md at REV (default: the
tag VERSION), to the checked-out branch. All entries are sorted by date, newest
first (same day: higher version first). The newest goes to changelog.md, the
others to changelog_archive.md.
"""

import re
import subprocess
import sys
from pathlib import Path

HEADER = re.compile(r"## \[(\d+)\.(\d+)\.(\d+)\] - (\d{4})/(\d{2})/(\d{2})(?: |$)", re.MULTILINE)
FILES = ("changelog.md", "changelog_archive.md")


def git(*args):
    proc = subprocess.run(["git", *args], capture_output=True, text=True, check=False)
    if proc.returncode:
        sys.exit(proc.stderr.strip())
    return proc.stdout


def split(text, origin):
    preamble, *chunks = re.split(r"(?m)^(?=## \[)", text)
    entries = {}
    for chunk in chunks:
        m = HEADER.match(chunk)
        if not m:
            sys.exit(f"{origin}: bad header: {chunk.splitlines()[0]}")
        n = tuple(map(int, m.groups()))
        entries[".".join(m.groups()[:3])] = ((n[3:], n[:3]), chunk)
    return preamble, entries


def render(chunks):
    out = [c if c.endswith("\n\n") else c.rstrip("\n") + "\n\n" for c in chunks[:-1]]
    out += [c.rstrip("\n") + "\n" for c in chunks[-1:]]
    return "".join(out)


def port_changelog(version, rev):
    _, released = split(git("show", f"{rev}:changelog.md"), f"{rev}:changelog.md")
    if version not in released:
        sys.exit(f"{rev}:changelog.md has no entry for {version}")

    root = Path(git("rev-parse", "--show-toplevel").strip())
    preambles, entries = [], {}
    for name in FILES:
        preamble, found = split((root / name).read_text(), name)
        preambles.append(preamble)
        entries.update(found)
    entries.setdefault(version, released[version])

    chunks = [chunk for _, chunk in sorted(entries.values(), key=lambda e: e[0], reverse=True)]
    for name, preamble, part in zip(FILES, preambles, (chunks[:1], chunks[1:])):
        (root / name).write_text(preamble + render(part))


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    version = sys.argv[1]
    port_changelog(version, sys.argv[2] if len(sys.argv) == 3 else version)


if __name__ == "__main__":
    main()
