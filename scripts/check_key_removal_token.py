#!/usr/bin/env python3
"""Usage: check_key_removal_token.py [BASE] (default HEAD^1: the base side of the PR merge commit)

Fails if, in server/src:
- a function has a KeyRemovalToken in its signature in HEAD, but not in BASE (to review)
- a struct holds a KeyRemovalToken in HEAD (never allowed)
- SessionInfo::for_cli is used in HEAD outside cli_backend.rs, except for its definition in threads.rs (never allowed)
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
FOR_CLI = re.compile(r"(\bfn\s+)?\bfor_cli\b")
CLI_FILE = "server/src/cli_backend.rs"
THREADS_FILE = "server/src/threads.rs"


def run(*cmd, ok=(0,)):
    result = subprocess.run(cmd, stdout=subprocess.PIPE, text=True, cwd=ROOT)
    if result.returncode not in ok:
        raise subprocess.CalledProcessError(result.returncode, cmd)
    return result.stdout


def show(rev, path):
    return run("git", "show", f"{rev}:{path}")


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


def blank_comments(source):
    # blanked, not removed, to keep the line numbers
    return COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), source)


def line_of(code, index):
    return code.count("\n", 0, index) + 1


def files_naming(word):
    for match in run("git", "grep", "-l", "-w", word, "HEAD", "--", "server/src", ok=(0, 1)).splitlines():
        path = match.removeprefix("HEAD:")
        if path.endswith(".rs"):
            yield path


def token_items(source):
    code = blank_comments(source)
    found = []
    for m in ITEM.finditer(code):
        kind, name = m[1], m[2]
        text = code[m.end():signature_end(code, m.end())] if kind == "fn" else struct_body(code, m.end())
        if TOKEN in text:
            found.append((kind, name, line_of(code, m.start())))
    return found


def changed_files(base):
    out = run("git", "diff", "--name-status", "-M", "--diff-filter=AMR", base, "HEAD", "--", "server/src")
    for line in out.splitlines():
        status, *paths = line.split("\t")
        if paths[-1].endswith(".rs"):
            yield (None if status == "A" else paths[0]), paths[-1]


def new_token_functions(base):
    for old, new in changed_files(base):
        before = Counter(name for kind, name, _ in token_items(show(base, old)) if kind == "fn") if old else Counter()
        after = [(name, line) for kind, name, line in token_items(show("HEAD", new)) if kind == "fn"]
        after_count = Counter(name for name, _ in after)
        for name, line in after:
            if after_count[name] > before[name]:
                yield new, line, (f"`{name}` now takes a {TOKEN}: make sure that no build can reach it "
                                  f"(see {TOKEN} in server/src/threads.rs)")


def token_structs():
    for path in files_naming(TOKEN):
        for kind, name, line in token_items(show("HEAD", path)):
            if kind == "struct":
                yield path, line, f"`{name}` holds a {TOKEN}: a struct must never hold one"


def for_cli_uses():
    for path in files_naming("for_cli"):
        if path == CLI_FILE:
            continue
        code = blank_comments(show("HEAD", path))
        for m in FOR_CLI.finditer(code):
            if not (m[1] and path == THREADS_FILE):
                yield path, line_of(code, m.start()), f"`for_cli` must only be used in {CLI_FILE}"


def main():
    base = run("git", "merge-base", sys.argv[1] if len(sys.argv) > 1 else "HEAD^1", "HEAD").strip()
    errors = [*new_token_functions(base), *token_structs(), *for_cli_uses()]
    for path, line, message in errors:
        print(f"::error file={path},line={line},title={TOKEN}::{message}")
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
