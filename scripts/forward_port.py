#!/usr/bin/env python3
"""Usage: forward_port.py PR_NUMBER (run by forward-port.yml; it switches the checkout)

Opens the forward-port PR of a merged PR into the next live branch. A release PR
(title X.Y.Z) only ports its changelog entry. Any other PR is cherry-picked.
"""

import json
import re
import subprocess
import sys

from port_changelog import port_changelog


def run(*cmd):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def succeeds(*cmd):
    return subprocess.run(cmd, check=False).returncode == 0


def next_branch(base):
    """beta-X.Y → main. release-X.Y → beta-X.(Y+1) if it exists, else main. Else None."""
    if re.fullmatch(r"beta-\d+\.\d+", base):
        return "main"
    if m := re.fullmatch(r"release-(\d+)\.(\d+)", base):
        beta = f"beta-{m[1]}.{int(m[2]) + 1}"
        return beta if succeeds("git", "show-ref", "--quiet", "--verify", f"refs/remotes/origin/{beta}") else "main"
    return None


def cherry_pick(commits):
    """Cherry-picks the commits onto HEAD. Returns True if some had conflicts."""
    conflicts = False
    for sha in commits:
        if succeeds("git", "cherry-pick", "-x", sha):
            continue
        run("git", "add", "--all")
        if succeeds("git", "diff", "--cached", "--quiet"):
            # succeeds means no diff: already on the target branch
            run("git", "cherry-pick", "--skip")
        else:
            # commit the diff with conflict markers
            run("git", "cherry-pick", "--continue", "--no-edit")
            conflicts = True
    return conflicts


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    pr_number = sys.argv[1]
    pr = json.loads(run("gh", "pr", "view", pr_number, "--json", "title,baseRefName,mergeCommit,commits"))

    target = next_branch(pr["baseRefName"])
    if not target:
        print(f"No forward-port from {pr['baseRefName']}.")
        return

    run("git", "switch", "--detach", f"origin/{target}")
    conflicts = False
    if re.fullmatch(r"\d+\.\d+\.\d+", pr["title"]):
        # for release PR's we fw-port only the changelog changes
        title = f"[FW] {pr['title']} Changelog"
        port_changelog(pr["title"], pr["mergeCommit"]["oid"])
        if not succeeds("git", "diff", "--quiet"):
            release_author = run("git", "log", "-1", "--format=%an <%ae>", pr["mergeCommit"]["oid"])
            run("git", "commit", "--all", "--author", release_author, "--message", title)
    else:
        # prepend [FW], but don't duplicate it
        title = "[FW] " + re.sub(r"^\[FW\] ?", "", pr["title"])
        run("git", "fetch", "origin", f"pull/{pr_number}/head")
        conflicts = cherry_pick(commit["oid"] for commit in pr["commits"])

    if run("git", "rev-parse", "HEAD") == run("git", "rev-parse", f"origin/{target}"):
        run("gh", "pr", "comment", pr_number, "--body", f"No forward-port: `{target}` already has these changes.")
        return

    branch = f"{target}-fw-{pr_number}"
    run("git", "push", "origin", f"HEAD:refs/heads/{branch}")

    assignees = sorted({author["login"] for commit in pr["commits"] for author in commit["authors"] if author["login"]})
    create = ["gh", "pr", "create", "--base", target, "--head", branch, "--title", title, "--body", f"Forward-port of #{pr_number}."]
    if assignees:
        create += ["--assignee", ",".join(assignees)]
    if conflicts:
        create.append("--draft")
    url = run(*create)
    run("gh", "pr", "comment", pr_number, "--body", f"Forward-port: {url}")

    if conflicts:
        run("gh", "pr", "comment", url, "--body", "Forward-port has conflicts: fix the markers, then mark it ready for review.")


if __name__ == "__main__":
    main()
