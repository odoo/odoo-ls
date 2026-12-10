#!/usr/bin/env python3
"""Usage: check_key_removal_token.py [BASE] (default HEAD^1: the base side of the PR merge commit)

Fails if a function of server/src has a KeyRemovalToken in its signature in HEAD, but not in BASE.
"""

import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKEN = "KeyRemovalToken"
COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.DOTALL)
FN = re.compile(r"\bfn\s+(\w+)")


def run(*cmd):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, text=True, cwd=ROOT).stdout


def token_functions(source):
    # comments are blanked, not removed, to keep the line numbers
    code = COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), source)
    found = []
    for m in FN.finditer(code):
        depth = 0
        for end in range(m.end(), len(code)):
            c = code[end]
            if c in "([":
                depth += 1
            elif c in ")]":
                depth -= 1
            elif c in "{;" and depth == 0:
                break
        if TOKEN in code[m.start():end]:
            found.append((m[1], code.count("\n", 0, m.start()) + 1))
    return found


def changed_files(base):
    out = run("git", "diff", "--name-status", "-M", "--diff-filter=AMR", base, "HEAD", "--", "server/src")
    for line in out.splitlines():
        status, *paths = line.split("\t")
        if paths[-1].endswith(".rs"):
            yield (None if status == "A" else paths[0]), paths[-1]


def main():
    base = run("git", "merge-base", sys.argv[1] if len(sys.argv) > 1 else "HEAD^1", "HEAD").strip()
    found = 0
    for old, new in changed_files(base):
        before = Counter(name for name, _ in token_functions(run("git", "show", f"{base}:{old}"))) if old else Counter()
        after = token_functions(run("git", "show", f"HEAD:{new}"))
        after_count = Counter(name for name, _ in after)
        for name, line in after:
            if after_count[name] > before[name]:
                print(f"::error file={new},line={line},title={TOKEN}::`{name}` now takes a {TOKEN}: "
                      f"make sure that no build can reach it (see {TOKEN} in server/src/threads.rs)")
                found += 1
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
