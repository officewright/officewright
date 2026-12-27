#!/usr/bin/env python3
"""Merges main into a pull request's branch and measures the merge again.

  scripts/merge-main.py [--main COMMIT] [--main-report FILE] [--jobs N] [--explained ROWS]

A merge of main whose only conflict is in tests/corpus/baseline.json needs no re-check by the
reviewer when three conditions hold (CLAUDE.md, Review process, step 3). This script meets
them with one command, run on the branch with a clean working tree, on Linux:

1. It merges main (origin/main, fetched first, or COMMIT) without committing, takes main's
   baseline and lets one run of the corpus runner on the merge rewrite it. A conflict in any
   other file ends the merge and leaves the branch as it was.
2. It compares the new baseline with main's: no document may lose more than 0.01, but those
   the branch already lowered, by no more than it lowered them.
3. It measures main too and writes the release gate table from the same run, which must mark
   no row worse than main. ROWS (such as 10, or 4,10) names the rows whose mark the pull
   request already explains.

It ends with the merge staged, the table for the description in target/merge-main/gate.md and
the line for the pull request on standard output; commit the merge with `git commit --no-edit`.
When a condition does not hold it says which and exits with 1: the merge stays staged, and
goes to the reviewer.

Main is measured in a worktree of its own under target/, which is removed again. That costs a
build; FILE is the report of an earlier run on the same commit of main with the same options.
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE = "tests/corpus/baseline.json"
# How far a score may move before check.sh, too, takes it as changed.
TOLERANCE = 0.01
MARK = "**(worse than main)**"


class Refused(Exception):
    """Why the merge is not done, or goes to the reviewer."""


def git(*args):
    """What a git command prints; its failure is ours."""
    done = subprocess.run(
        ["git", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8"
    )
    if done.returncode != 0:
        raise Refused(f"git {' '.join(args)}: {(done.stderr or done.stdout).strip()}")
    return done.stdout


def baseline_of(commit):
    return json.loads(git("show", f"{commit}:{BASELINE}"))


def corpus_options(check_sh):
    """The options check.sh gives the corpus runner for its fonts, in its order."""
    options = re.search(r"^corpus_options=\((.*?)\)$", check_sh, re.MULTILINE | re.DOTALL)
    fonts = re.findall(r"--font-dir\s+(\S+)", options[1]) if options else []
    if not fonts:
        raise Refused("scripts/check.sh sets no corpus_options with a --font-dir")
    return [word for font in fonts for word in ("--font-dir", font)]


def measure(tree, report, renders, jobs, update):
    """Builds the corpus runner of `tree` and runs it over the corpus there, as check.sh does,
    writing its report and, with `update`, the baseline."""
    command = ["cargo", "run", "--quiet", "-p", "corpus-runner", "--", "run"]
    command += ["--expected", "tools/corpus-runner/expected-errors.tsv"]
    command += ["--references", "tests/corpus/reference"]
    command += ["--render", str(renders), "--report", str(report)]
    command += corpus_options((tree / "scripts/check.sh").read_text(encoding="utf-8"))
    if update:
        command += ["--baseline", BASELINE, "--update-baseline"]
    if jobs:
        command += ["--jobs", str(jobs)]
    if subprocess.run([*command, "tests/corpus"], cwd=tree, stdout=sys.stderr).returncode != 0:
        raise Refused(f"the corpus run in {tree} failed")


def gate(main_report, report):
    """The release gate table of `report` against `main_report`."""
    command = ["cargo", "run", "--quiet", "-p", "corpus-runner", "--", "gate"]
    # It exits with 1 while a criterion is not met, so its output is what counts.
    done = subprocess.run(
        [*command, "--main", str(main_report), str(report)],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    return done.stdout


def merge(main):
    """Merges `main` without committing, with main's baseline; whether that file was in
    conflict."""
    if git("status", "--porcelain", "--untracked-files=no").strip():
        raise Refused("the working tree has changes that are not committed")
    if git("rev-list", "--count", f"HEAD..{main}").strip() == "0":
        raise Refused(f"the branch already holds {main}")
    done = subprocess.run(
        ["git", "merge", "--no-ff", "--no-commit", main],
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    conflicts = git("diff", "--name-only", "--diff-filter=U").split("\n")[:-1]
    if done.returncode != 0 and not conflicts:
        raise Refused(f"git merge: {(done.stderr or done.stdout).strip()}")
    others = [path for path in conflicts if path != BASELINE]
    if others:
        git("merge", "--abort")
        raise Refused(
            f"conflicts in {', '.join(others)}: merge main by hand; the merge goes to the reviewer"
        )
    git("checkout", main, "--", BASELINE)
    return bool(conflicts)


def losses(old, new):
    """What each score of `old` loses in `new`, by document and score."""
    return {
        (path, score): round(value - new["scores"][path][score], 4)
        for path, scores in old["scores"].items()
        for score, value in scores.items()
        if new["scores"].get(path, {}).get(score) is not None
    }


def compare(main, new, accepted):
    """What is worse in `new` than in `main`: the lines that go to the reviewer, and those
    `accepted` (the losses, statuses and missing scores the branch had before) covers."""
    refused, covered = [], []
    lost, had = losses(main, new), accepted["losses"]
    for path, status in main["files"].items():
        now = new["files"].get(path, "missing")
        if now not in (status, "opened"):
            line = f"{path}: {status} on main, {now} here"
            (covered if accepted["files"].get(path, "missing") == now else refused).append(line)
    for path, scores in main["scores"].items():
        for score, value in scores.items():
            loss = lost.get((path, score))
            if loss is None:
                line = f"{path}: {score} {value} on main, none here"
                (covered if (path, score) in accepted["unscored"] else refused).append(line)
            elif loss > TOLERANCE:
                line = f"{path}: {score} {value} on main, {new['scores'][path][score]} here"
                (covered if loss <= had.get((path, score), 0) else refused).append(line)
    return refused, covered


def accepted_before(base, branch):
    """What `branch` made worse than `base`, the main it last held."""
    lost = losses(base, branch)
    return {
        "losses": lost,
        "files": branch["files"],
        "unscored": {
            (path, score)
            for path, scores in base["scores"].items()
            for score in scores
            if (path, score) not in lost
        },
    }


def check_main_report(path, main):
    """Refuses a report that is not of a run on main: other files or other scores than its
    baseline's."""
    report = json.loads(Path(path).read_text(encoding="utf-8"))
    files = {file["path"]: file for file in report["files"]}
    if files.keys() != main["files"].keys():
        raise Refused(f"{path} is not of this main: it has other files than its baseline")
    for name, scores in main["scores"].items():
        found = files[name].get("scores") or {}
        for score, value in scores.items():
            if found.get(score) is None or abs(found[score] - value) > TOLERANCE + 1e-9:
                raise Refused(
                    f"{path} is not of this main: {name} has {score} {found.get(score)}, "
                    f"its baseline {value}"
                )


def measure_main(main, folder, jobs):
    """The report of a run on `main`, in a worktree of its own."""
    tree, report = folder / "main", folder / "main.json"
    git("worktree", "add", "--quiet", "--detach", str(tree), main)
    try:
        measure(tree, report, folder / "main-pdf", jobs, update=False)
    finally:
        git("worktree", "remove", "--force", str(tree))
    return report


def rows_marked(table):
    """The numbers of the table's rows that are marked worse than main."""
    rows = re.findall(r"^\| (\d+) \|(.*)$", table, re.MULTILINE)
    if not rows:
        raise Refused("corpus-runner gate printed no table")
    return [int(number) for number, text in rows if MARK in text]


def note(main, conflict, covered, explained):
    """The line for the pull request."""
    where = f"the only conflict was in `{BASELINE}`" if conflict else "no file was in conflict"
    listed = "but those this pull request already lists, none lower than accepted there"
    marks = f" but those explained here (rows {', '.join(map(str, explained))})" if explained else ""
    return (
        f"Merged main {main}: {where}. The baseline is main's, rewritten by one "
        f"`corpus-runner --update-baseline` run on the merge; no document is more than {TOLERANCE} "
        f"below main{', ' + listed if covered else ''}; the release gate table in the description "
        f'is from the same run and has no "worse than main" mark{marks}. No re-check (CLAUDE.md, '
        "Review process, step 3)."
    )


def main(arguments=None):
    parser = argparse.ArgumentParser(usage=__doc__.split("\n\n")[1].strip())
    parser.add_argument("--main", metavar="COMMIT")
    parser.add_argument("--main-report", metavar="FILE", type=Path)
    parser.add_argument("--jobs", type=int)
    parser.add_argument("--explained", default="", metavar="ROWS")
    options = parser.parse_args(arguments)
    explained = {int(row) for row in options.explained.split(",") if row}

    if not options.main:
        git("fetch", "--quiet", "origin", "main")
    commit = git("rev-parse", "--verify", f"{options.main or 'origin/main'}^{{commit}}").strip()
    base = git("merge-base", "HEAD", commit).strip()
    of_main = baseline_of(commit)
    accepted = accepted_before(baseline_of(base), baseline_of("HEAD"))
    if options.main_report:
        check_main_report(options.main_report, of_main)
    conflict = merge(commit)

    folder = ROOT / "target/merge-main"
    folder.mkdir(parents=True, exist_ok=True)
    main_report = options.main_report
    if not main_report:
        main_report = measure_main(commit, folder, options.jobs)
        check_main_report(main_report, of_main)
    report = folder / "branch.json"
    measure(ROOT, report, folder / "branch-pdf", options.jobs, update=True)
    git("add", "--", BASELINE)

    table = gate(main_report.resolve(), report)
    (folder / "gate.md").write_text(table, encoding="utf-8")
    marked = rows_marked(table)
    new = json.loads((ROOT / BASELINE).read_text(encoding="utf-8"))
    refused, covered = compare(of_main, new, accepted)
    refused += [
        f"row {row} of the release gate is marked worse than main"
        for row in marked
        if row not in explained
    ]
    for line in covered:
        print(f"accepted in this pull request: {line}", file=sys.stderr)
    if refused:
        raise Refused("the merge is staged and goes to the reviewer:\n  " + "\n  ".join(refused))
    print(note(commit, conflict, covered, [row for row in marked if row in explained]))


if __name__ == "__main__":
    if not sys.platform.startswith("linux"):
        sys.exit("merge-main.py: scores are measured on Linux only, as in check.sh")
    try:
        main()
    except Refused as refusal:
        sys.exit(f"merge-main.py: {refusal}")
