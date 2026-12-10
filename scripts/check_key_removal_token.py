#!/usr/bin/env python3
"""Usage: check_key_removal_token.py [BASE] (default HEAD^1: the base side of the PR merge commit)

In server/src:
- warns, to review, in the diff from BASE to HEAD:
  - a function gets a KeyRemovalToken in its signature
  - a new place makes a KeyRemovalToken (`KeyRemovalToken(..)`, `Self(..)` in its impls, `create_session!`)
- fails, never allowed, anywhere in HEAD:
  - a struct holds a KeyRemovalToken
  - KeyRemovalToken has a derive
  - SessionInfo::for_cli is used outside cli_backend.rs, except for its definition in threads.rs
"""

import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKEN = "KeyRemovalToken"
SEE_DOC = f"(see {TOKEN} in server/src/threads.rs)"
COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.DOTALL)
ITEM = re.compile(r"\b(fn|struct)\s+(\w+)")
STRUCT_BODY = re.compile(r"[{(;]")
CONSTRUCTION = re.compile(rf"(?<!struct )\b{TOKEN}\s*\(|\bcreate_session!")
TOKEN_IMPL = re.compile(rf"^\s*impl\b[^{{;]*\b{TOKEN}\b[^{{;]*\{{", re.MULTILINE)
SELF_CONSTRUCTION = re.compile(r"\bSelf\s*\(")
ENCLOSING = re.compile(r"\b(?:fn\s+|macro_rules!\s*)(\w+)")
ATTRIBUTES_OF_TOKEN = re.compile(rf"((?:#\[[^\]]*\]\s*)+)(?:pub(?:\([^)]*\))?\s+)?struct\s+{TOKEN}\b")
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


def blank_comments(source):
    # blanked, not removed, to keep the line numbers
    return COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), source)


def line_of(code, index):
    return code.count("\n", 0, index) + 1


def block_end(code, open_index):
    opener = code[open_index]
    closer = "}" if opener == "{" else ")"
    depth = 0
    for i in range(open_index, len(code)):
        if code[i] == opener:
            depth += 1
        elif code[i] == closer:
            depth -= 1
            if depth == 0:
                return i
    return len(code)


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
    return code[body.start():block_end(code, body.start())]


def token_items(source):
    code = blank_comments(source)
    found = []
    for m in ITEM.finditer(code):
        kind, name = m[1], m[2]
        text = code[m.end():signature_end(code, m.end())] if kind == "fn" else struct_body(code, m.end())
        if TOKEN in text:
            found.append((kind, name, line_of(code, m.start())))
    return found


def token_functions(source):
    return [(name, line) for kind, name, line in token_items(source) if kind == "fn"]


def constructions(source):
    code = blank_comments(source)
    starts = [m.start() for m in CONSTRUCTION.finditer(code)]
    for impl in TOKEN_IMPL.finditer(code):
        starts += [m.start() for m in SELF_CONSTRUCTION.finditer(code, impl.end(), block_end(code, impl.end() - 1))]
    found = []
    for start in starts:
        names = ENCLOSING.findall(code, 0, start)
        found.append((names[-1] if names else "", line_of(code, start)))
    return found


def files_naming(word):
    for match in run("git", "grep", "-l", "-w", word, "HEAD", "--", "server/src", ok=(0, 1)).splitlines():
        path = match.removeprefix("HEAD:")
        if path.endswith(".rs"):
            yield path


def changed_files(base):
    out = run("git", "diff", "--name-status", "-M", "--diff-filter=AMR", base, "HEAD", "--", "server/src")
    for line in out.splitlines():
        status, *paths = line.split("\t")
        if paths[-1].endswith(".rs"):
            yield (None if status == "A" else paths[0]), paths[-1]


def new_in_diff(base, find, message):
    for old, new in changed_files(base):
        before = Counter(key for key, _ in find(show(base, old))) if old else Counter()
        after = find(show("HEAD", new))
        after_count = Counter(key for key, _ in after)
        for key, line in after:
            if after_count[key] > before[key]:
                yield new, line, message(key)


def new_token_functions(base):
    return new_in_diff(base, token_functions,
                       lambda name: f"`{name}` now has a {TOKEN} in its signature: make sure that no build can reach it {SEE_DOC}")


def new_constructions(base):
    return new_in_diff(base, constructions,
                       lambda _: f"new place that makes a {TOKEN}: make sure that no build can reach it {SEE_DOC}")


def token_structs():
    for path in files_naming(TOKEN):
        for kind, name, line in token_items(show("HEAD", path)):
            if kind == "struct":
                yield path, line, f"`{name}` holds a {TOKEN}: a struct must never hold one"


def token_derives():
    for path in files_naming(TOKEN):
        code = blank_comments(show("HEAD", path))
        for m in ATTRIBUTES_OF_TOKEN.finditer(code):
            if re.search(r"\bderive\b", m[1]):
                yield path, line_of(code, m.start()), f"{TOKEN} must not derive anything: Clone or Default would make tokens anywhere"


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
    warnings = [*new_token_functions(base), *new_constructions(base)]
    errors = [*token_structs(), *token_derives(), *for_cli_uses()]
    for level, found in (("warning", warnings), ("error", errors)):
        for path, line, message in found:
            print(f"::{level} file={path},line={line},title={TOKEN}::{message}")
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
