#!/usr/bin/env python3
"""Merges main into a pull request's branch and measures the merge again.

  scripts/merge-main.py [--main COMMIT] [--main-report FILE] [--jobs N] [--explained ROWS]

A merge of main whose only conflict is in tests/corpus/baseline.json needs no re-check by the
reviewer when three conditions hold (CLAUDE.md, Review process, step 3). This script meets
them with one command, run on the branch with a clean working tree, on Linux:

1. It merges main (origin/main, fetched first, or COMMIT) without committing, takes main's
   baseline and lets one run of the corpus runner on the merge update it, which records only
   the scores that moved by more than 0.01. A conflict in any other file ends the merge and
   leaves the branch as it was.
2. It compares the new baseline with main's: no document may lose more than 0.01, but those
   the branch already lowered, by no more than it lowered them.
3. It measures main too and writes the release gate table from the same run, which must mark
   no row worse than main. ROWS (such as 10, or 4,10) names the rows whose mark the pull
   request already explains.

It ends with the merge staged, the table for the description in target/merge-main/gate.md and
the line for the pull request on standard output; commit the merge with `git commit --no-edit`.
When a condition does not hold it says which and exits with 1: the merge stays staged, and
goes to the reviewer, unless the mark can be explained. Run again on that staged merge, such
as with --explained 10, it takes the measurements it made.

Main is measured in a worktree of its own, target/merge-main/main, which is removed again. A
mark on row 10 leaves it there, so that its build and the branch's can lay out the slow
documents in turn: the times of two whole runs differ with what else the machine does. FILE
is the report of an earlier run on the same commit of main with the same options, and spares
its build.
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE = "tests/corpus/baseline.json"
# How far a score may move before the corpus runner takes it as changed: a baseline it updates
# keeps main's value for every score that moved by no more.
TOLERANCE = 0.01
MARK = "**(worse than main)**"
# The row of times and memory, which another run on a busy machine marks by itself.
TIMES = 10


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


def remove_main(folder):
    """Removes main's worktree, if there is one."""
    if (folder / "main").exists():
        git("worktree", "remove", "--force", str(folder / "main"))


def take_merge(options, folder):
    """Merges and measures: what the checks need to know of it."""
    if not options.main:
        git("fetch", "--quiet", "origin", "main")
    main = git("rev-parse", "--verify", f"{options.main or 'origin/main'}^{{commit}}").strip()
    of_main = baseline_of(main)
    if options.main_report:
        check_main_report(options.main_report, of_main)
    conflict = merge(main)

    folder.mkdir(parents=True, exist_ok=True)
    (folder / "merge.json").unlink(missing_ok=True)
    main_report = options.main_report
    if not main_report:
        remove_main(folder)
        tree, main_report = folder / "main", folder / "main.json"
        git("worktree", "add", "--quiet", "--detach", str(tree), main)
        measure(tree, main_report, folder / "main-pdf", options.jobs, update=False)
        check_main_report(main_report, of_main)
    measure(ROOT, folder / "branch.json", folder / "branch-pdf", options.jobs, update=True)
    git("add", "--", BASELINE)
    taken = {
        "head": git("rev-parse", "HEAD").strip(),
        "main": main,
        "tree": git("write-tree").strip(),
        "conflict": conflict,
        "main_report": str(main_report.resolve()),
    }
    (folder / "merge.json").write_text(json.dumps(taken), encoding="utf-8")
    return taken


def merge_taken(folder):
    """What an earlier run of this script measured of the merge that is staged now, or none
    when no merge is under way."""
    under_way = subprocess.run(
        ["git", "rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    ).stdout.strip()
    if not under_way:
        return None
    path = folder / "merge.json"
    taken = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    unmerged = git("ls-files", "--unmerged")
    if unmerged or (taken.get("main"), taken.get("head"), taken.get("tree")) != (
        under_way,
        git("rev-parse", "HEAD").strip(),
        git("write-tree").strip(),
    ):
        raise Refused("a merge is under way that this script has not measured as it is staged")
    if git("diff", "--name-only").strip():
        raise Refused("files have changed since the merge was measured")
    return taken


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
        f"Merged main {main}: {where}. The baseline is main's, updated by one "
        f"`corpus-runner --update-baseline` run on the merge; no document is more than {TOLERANCE} "
        f"below main{', ' + listed if covered else ''}; the release gate table in the description "
        f'is from the same run and has no "worse than main" mark{marks}. No re-check (CLAUDE.md, '
        "Review process, step 3)."
    )


def run(arguments=None):
    parser = argparse.ArgumentParser(usage=__doc__.split("\n\n")[1].strip())
    parser.add_argument("--main", metavar="COMMIT")
    parser.add_argument("--main-report", metavar="FILE", type=Path)
    parser.add_argument("--jobs", type=int)
    parser.add_argument("--explained", default="", metavar="ROWS")
    options = parser.parse_args(arguments)
    explained = {int(row) for row in options.explained.split(",") if row}

    folder = ROOT / "target/merge-main"
    taken = merge_taken(folder) or take_merge(options, folder)
    main = taken["main"]
    base = git("merge-base", "HEAD", main).strip()
    accepted = accepted_before(baseline_of(base), baseline_of("HEAD"))

    table = gate(Path(taken["main_report"]), folder / "branch.json")
    (folder / "gate.md").write_text(table, encoding="utf-8")
    marked = rows_marked(table)
    new = json.loads((ROOT / BASELINE).read_text(encoding="utf-8"))
    refused, covered = compare(baseline_of(main), new, accepted)
    unexplained = [row for row in marked if row not in explained]
    refused += [f"row {row} of the release gate is marked worse than main" for row in unexplained]
    for line in covered:
        print(f"accepted in this pull request: {line}", file=sys.stderr)
    if TIMES not in unexplained:
        remove_main(folder)
    if refused:
        raise Refused("the merge is staged and goes to the reviewer:\n  " + "\n  ".join(refused))
    print(note(main, taken["conflict"], covered, [row for row in marked if row in explained]))


if __name__ == "__main__":
    if not sys.platform.startswith("linux"):
        sys.exit("merge-main.py: scores are measured on Linux only, as in check.sh")
    try:
        run()
    except Refused as refusal:
        sys.exit(f"merge-main.py: {refusal}")
