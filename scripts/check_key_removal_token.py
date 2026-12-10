#!/usr/bin/env python3
"""Usage: check_key_removal_token.py [BASE] (default HEAD^1: the base side of the PR merge commit)

Fails if a function signature or struct of server/src has a KeyRemovalToken in HEAD, but not in BASE.
"""

import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKEN = "KeyRemovalToken"
COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.DOTALL)
ITEM = re.compile(r"\b(fn|struct)\s+(\w+)")
STRUCT_BODY = re.compile(r"[{(;]")
VERB = {"fn": "takes", "struct": "holds"}


def run(*cmd):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, text=True, cwd=ROOT).stdout


def signature_end(code, start):
    depth = 0
    for i in range(start, len(code)):
        if code[i] in "([":
            depth += 1
        elif code[i] in ")]":
            depth -= 1
        elif code[i] in "{;" and depth == 0:
            return i
    return len(code)


def struct_body(code, start):
    body = STRUCT_BODY.search(code, start)
    if not body or body[0] == ";":
        return ""
    opener, closer = body[0], "}" if body[0] == "{" else ")"
    depth = 0
    for i in range(body.start(), len(code)):
        if code[i] == opener:
            depth += 1
        elif code[i] == closer:
            depth -= 1
            if depth == 0:
                return code[body.start():i]
    return code[body.start():]


def token_items(source):
    # comments are blanked, not removed, to keep the line numbers
    code = COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), source)
    found = []
    for m in ITEM.finditer(code):
        kind, name = m[1], m[2]
        text = code[m.end():signature_end(code, m.end())] if kind == "fn" else struct_body(code, m.end())
        if TOKEN in text:
            found.append((kind, name, code.count("\n", 0, m.start()) + 1))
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
        before = Counter((kind, name) for kind, name, _ in token_items(run("git", "show", f"{base}:{old}"))) if old else Counter()
        after = token_items(run("git", "show", f"HEAD:{new}"))
        after_count = Counter((kind, name) for kind, name, _ in after)
        for kind, name, line in after:
            if after_count[kind, name] > before[kind, name]:
                print(f"::error file={new},line={line},title={TOKEN}::`{name}` now {VERB[kind]} a {TOKEN}: "
                      f"make sure that no build can reach it (see {TOKEN} in server/src/threads.rs)")
                found += 1
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
