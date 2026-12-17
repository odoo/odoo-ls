#!/usr/bin/env python3
"""Usage: benchmark.py BASE HEAD --community PATH [--timed-runs N] [--target-dir DIR] [--report FILE]

Builds the server at two git refs, in worktrees so your checkout is untouched,
parses COMMUNITY once with each in CLI mode (pre-parse off), and compares the
user-space instruction count (perf) and the peak RSS. Exits 1 if HEAD is over a limit.
With --timed-runs N, it then times N more runs per side (pre-parse on, alternating
base and head) and reports wall and CPU time. Times never fail the check.
Binaries are kept per commit and compiler under ~/.cache/odools-bench/bin and reused.
"""

import argparse
import math
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CACHE_DIR = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "odools-bench"
BIN_DIR = CACHE_DIR / "bin"
LIMITS = {"instructions": 1.0, "peak RSS": 1.0}  # percent
NOISE = {"instructions": 0.02, "peak RSS": 0.5}  # percent, from running same binary a few times in CI
# two-sided 95% Student t critical values, by degrees of freedom
T95 = {1: 12.706, 2: 4.303, 3: 3.182, 4: 2.776, 5: 2.571, 6: 2.447, 7: 2.365, 8: 2.306,
       9: 2.262, 10: 2.228, 15: 2.131, 20: 2.086, 30: 2.042, 60: 2.000, 120: 1.980}


@contextmanager
def group(title):
    in_ci = os.environ.get("GITHUB_ACTIONS") == "true"
    print(f"::group::{title}" if in_ci else f"==> {title}")
    try:
        yield
    finally:
        if in_ci:
            print("::endgroup::")


def git(*args, cwd=REPO):
    return subprocess.run(["git", "-C", str(cwd), *args], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def check_perf():
    if not shutil.which("perf"):
        sys.exit("perf is not installed")
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "perf.csv"
        done = subprocess.run(
            ["perf", "stat", "-x", ",", "-e", "instructions:u", "-o", str(out), "--", "true"],
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        )
        if done.returncode == 0 and out.exists() and read_instructions(out.read_text()) is not None:
            return
    paranoid = Path("/proc/sys/kernel/perf_event_paranoid").read_text().strip()
    sys.exit(
        f"perf cannot count instructions (perf_event_paranoid={paranoid}).\n{done.stderr}\n"
        "If paranoid is above 2, run: sudo sysctl kernel.perf_event_paranoid=2"
    )


def read_instructions(perf_csv_text):
    for line in perf_csv_text.splitlines():
        fields = line.split(",")
        if len(fields) > 2 and fields[2].startswith("instructions"):
            return int(fields[0]) if fields[0].isdigit() else None
    return None


def check_out(sha, worktree):
    if (worktree / ".git").exists():
        git("checkout", "--quiet", "--force", "--detach", sha, cwd=worktree)
    else:
        # --force: a deleted worktree folder stays registered, and plain `add` refuses its path
        git("worktree", "add", "--quiet", "--force", "--detach", str(worktree), sha)
    git("submodule", "update", "--init", "--depth", "1", cwd=worktree)


def rustc_id(worktree):
    out = subprocess.run(["rustc", "-vV"], cwd=worktree / "server", check=True, stdout=subprocess.PIPE, text=True).stdout
    info = dict(line.split(": ", 1) for line in out.splitlines() if ": " in line)
    return f"{info['release']}-{info['commit-hash'][:9]}-{info['host']}"


def server_binary(sha, worktree, target_dir):
    path = BIN_DIR / f"{sha}-{rustc_id(worktree)}" / "odoo_ls_server"
    if path.exists():
        print(f"reusing {path}")
        return path
    subprocess.run(
        ["cargo", "build", "--release", "--bin", "odoo_ls_server", "--target-dir", str(target_dir)],
        cwd=worktree / "server", check=True,
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    partial = path.with_suffix(".partial")
    shutil.copy2(target_dir / "release" / "odoo_ls_server", partial)
    partial.replace(path)
    print(f"saved {path}")
    return path


def run_server(server, worktree, community, count_instructions):
    """Instruction counts need pre-parse off to be stable; timed runs keep it on, as users run it."""
    with tempfile.TemporaryDirectory(prefix="odools-bench-") as tmp:
        tmp = Path(tmp)
        (tmp / "logs").mkdir()
        cmd = [
            str(server), "--parse",
            "-c", str(community),
            "-a", str(community / "addons"),
            "--tracked-folders", str(community),
            "--logs-directory", str(tmp / "logs"),
            "-o", os.devnull,
        ]
        env = dict(os.environ)
        if count_instructions:
            cmd = ["perf", "stat", "-x", ",", "-e", "instructions:u", "-o", str(tmp / "perf.csv"), "--", *cmd]
            env["ODOOLS_PRE_PARSE_WORKERS"] = "0"
        else:
            env.pop("ODOOLS_PRE_PARSE_WORKERS", None)
        start = time.perf_counter()
        with open(tmp / "stdout.log", "wb") as log:
            proc = subprocess.Popen(cmd, cwd=worktree / "server", env=env, stdout=log, stderr=subprocess.STDOUT)
            # wait4: the peak of this run's process tree; RUSAGE_CHILDREN would also include the cargo builds
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
        wall = time.perf_counter() - start
        if proc.returncode != 0:
            print((tmp / "stdout.log").read_text(errors="replace")[-5000:])
            sys.exit(f"the server exited with code {proc.returncode}")
        perf_text = (tmp / "perf.csv").read_text() if count_instructions else None
    return usage, wall, perf_text


def count(server, worktree, community):
    usage, _, perf_text = run_server(server, worktree, community, count_instructions=True)
    instructions = read_instructions(perf_text)
    if instructions is None:
        sys.exit("perf could not count instructions:\n" + perf_text)
    print(f"instructions {instructions:,}, peak RSS {usage.ru_maxrss / 1024:,.1f} MB")
    return {"instructions": instructions, "peak RSS": usage.ru_maxrss}


def timed_run(server, worktree, community):
    usage, wall, _ = run_server(server, worktree, community, count_instructions=False)
    return {"wall time": wall, "CPU time": usage.ru_utime + usage.ru_stime}


def fmt(metric, value, sign=False):
    s = "+" if sign else ""
    return f"{value / 1024:{s},.1f} MB" if metric == "peak RSS" else f"{value:{s},}"


def time_row(metric, a, b):
    mean_a, mean_b = statistics.fmean(a), statistics.fmean(b)
    sd_a, sd_b = statistics.stdev(a), statistics.stdev(b)
    t_crit = T95[max(df for df in T95 if df <= len(a) + len(b) - 2)]
    real = abs(mean_b - mean_a) > t_crit * math.sqrt(sd_a**2 / len(a) + sd_b**2 / len(b))
    diff = mean_b - mean_a
    return [
        metric,
        f"{mean_a:.2f} ± {sd_a:.2f} s",
        f"{mean_b:.2f} ± {sd_b:.2f} s",
        f"{diff:+.2f} s ({diff / mean_a * 100:+.1f}%, {'real' if real else 'noise'})",
    ]


def report(base, head, labels, base_times, head_times):
    rows = [["", *labels, "change"]]
    over = []
    for metric, limit in LIMITS.items():
        a, b = base[metric], head[metric]
        pct = (b - a) / a * 100
        verdict = "noise" if abs(pct) <= NOISE[metric] else "real"
        rows.append([metric, fmt(metric, a), fmt(metric, b), f"{fmt(metric, b - a, sign=True)} ({pct:+.3f}%, {verdict})"])
        if pct > limit:
            over.append(f"❌ {metric}: {pct:+.2f}% is over the +{limit:g}% limit.")
    for metric in ("wall time", "CPU time") if base_times else ():
        rows.append(time_row(metric, [t[metric] for t in base_times], [t[metric] for t in head_times]))
    widths = [max(len(row[i]) for row in rows) for i in range(len(rows[0]))]

    def row_line(row):
        cells = [cell.ljust(w) if i == 0 else cell.rjust(w) for i, (cell, w) in enumerate(zip(row, widths))]
        return "| " + " | ".join(cells) + " |"

    rule = "|" + "|".join("-" * (w + 2) if i == 0 else "-" * (w + 1) + ":" for i, w in enumerate(widths)) + "|"
    lines = [row_line(rows[0]), rule, *map(row_line, rows[1:])]
    noise = ", ".join(f"{metric} ±{pct:g}%" for metric, pct in NOISE.items())
    limits = ", ".join(f"{metric} +{limit:g}%" for metric, limit in LIMITS.items())
    # GitHub renders markdown inside <details> only with blank lines around it
    lines += ["", "<details>", "<summary>Info</summary>", ""]
    lines += [f"Instructions and peak RSS: pre-parse off, 1 run per side. Noise: {noise}. Limits: {limits}."]
    if base_times:
        lines += ["", (
            f"Times: pre-parse on, mean ± std dev of {len(base_times)} runs per side, alternating."
            " real/noise = t-test at 95%. Times never fail the check."
        )]
    lines += ["", "</details>", ""]
    lines += over or ["✅ Within the limits."]
    return "\n".join(lines) + "\n", bool(over)


def main():
    sys.stdout.reconfigure(line_buffering=True)
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--community", type=Path, required=True)
    parser.add_argument("--timed-runs", type=int, default=0, metavar="N")
    parser.add_argument("--target-dir", type=Path, default=CACHE_DIR / "target")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    if args.timed_runs == 1 or args.timed_runs < 0:
        parser.error("--timed-runs must be 0 (off) or 2 and more, to get a std dev")
    community = args.community.expanduser().resolve()
    target_dir = args.target_dir.expanduser().resolve()
    if not (community / "odoo").is_dir():
        sys.exit(f"{community} is not an Odoo community checkout")
    check_perf()

    sides = ("base", "head")
    shas = [git("rev-parse", "--verify", f"{ref}^{{commit}}") for ref in (args.base, args.head)]
    labels = [f"{side} {sha[:9]}" for side, sha in zip(sides, shas)]
    worktrees = [CACHE_DIR / f"worktree-{side}" for side in sides]
    servers = []
    for sha, label, worktree in zip(shas, labels, worktrees):
        with group(f"{label}: check out"):
            check_out(sha, worktree)
        with group(f"{label}: build"):
            servers.append(server_binary(sha, worktree, target_dir))
    counts = []
    for label, server, worktree in zip(labels, servers, worktrees):
        with group(f"{label}: count instructions"):
            counts.append(count(server, worktree, community))
    times = [[], []]
    if args.timed_runs:
        with group(f"timed runs, pre-parse on, {args.timed_runs} per side"):
            for run in range(1, args.timed_runs + 1):
                for i in (0, 1):
                    times[i].append(timed_run(servers[i], worktrees[i], community))
                    print(f"{labels[i]} run {run}: wall {times[i][-1]['wall time']:.2f} s, CPU {times[i][-1]['CPU time']:.2f} s")

    text, over_limit = report(*counts, labels, *times)
    print(text)
    if args.report:
        args.report.write_text(text)
    if over_limit:
        sys.exit(1)


if __name__ == "__main__":
    main()
