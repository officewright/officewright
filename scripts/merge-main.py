#!/usr/bin/env python3
"""Merges main into a pull request's branch and measures the merge again.

  scripts/merge-main.py [--main COMMIT] [--main-report FILE] [--jobs N] [--explained ROWS]

A merge of main whose only conflict is in tests/corpus/baseline.json needs no re-check by the
reviewer when the conditions of CLAUDE.md (Review process, step 3) hold. This script meets
them with one command, run on the branch with a clean working tree, on Linux:

1. It merges main (origin/main, fetched first, or COMMIT, one of its commits) without
   committing, takes main's baseline and lets one run of the corpus runner on the merge update
   it, which records only the scores that moved by more than 0.01. A conflict in any other
   file ends the merge and leaves the branch as it was.
2. It compares the merge with main, both what the baselines record and what the two runs
   measured: no score may be more than 0.01 lower, but those the branch had already lowered,
   by no more than it lowered them. It compares the merge with the branch too: no score the
   branch added or raised may be more than 0.01 below what the branch recorded. The same
   holds for statuses.
3. It writes the release gate table from the same runs, which must mark no row worse than
   main. ROWS (such as 10, or 4,10) names the rows whose mark the pull request explains; the
   line for the pull request gives the values of each but row 10, to compare with what the
   explanation says. A branch that changes no crate, dependency or font needs no table.

It ends with the merge staged, the table for the description in target/merge-main/gate.md and
the line for the pull request on standard output; commit the merge with `git commit --no-edit`.
When a condition does not hold it says which and exits with 1: the merge stays staged, and
goes to the reviewer, unless the mark can be explained. Run again on that staged merge, such
as with --explained 10, it takes the measurements it made.

Main is measured in a worktree of its own, target/merge-main/main, which is removed again. A
mark on row 10 leaves it there, so that its build and the branch's can lay out the slow
documents in turn: the times of two whole runs differ with what else the machine does. FILE
is the report of an earlier run on the same commit of main with the same options, and spares
its build; its name is the commit's, <40 digits>.json, as this script names the one it writes
to target/merge-main.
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
# What a branch changes that can change how a document is read, laid out or written.
MEASURED = ("crates/", "Cargo.toml", "Cargo.lock", "tests/fonts", "scripts/check.sh")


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


def corpus_runner(tree, *arguments, **options):
    """Builds the corpus runner of `tree` and runs it there."""
    command = ["cargo", "run", "--quiet", "-p", "corpus-runner", "--", *arguments]
    return subprocess.run(command, cwd=tree, **options)


def measure(tree, report, renders, jobs, update):
    """Runs the corpus runner of `tree` over the corpus there, as check.sh does, writing its
    report and, with `update`, the baseline."""
    arguments = ["run", "--expected", "tools/corpus-runner/expected-errors.tsv"]
    arguments += ["--references", "tests/corpus/reference"]
    arguments += ["--render", str(renders), "--report", str(report)]
    arguments += corpus_options((tree / "scripts/check.sh").read_text(encoding="utf-8"))
    if update:
        arguments += ["--baseline", BASELINE, "--update-baseline"]
    if jobs:
        arguments += ["--jobs", str(jobs)]
    if corpus_runner(tree, *arguments, "tests/corpus", stdout=sys.stderr).returncode != 0:
        raise Refused(f"the corpus run in {tree} failed")


def gate(main_report, report):
    """The release gate table of `report` against `main_report`."""
    # It exits with 1 while a criterion is not met, so its output is what counts.
    return corpus_runner(
        ROOT,
        *("gate", "--main", str(main_report), str(report)),
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    ).stdout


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


def recorded(baseline):
    """The scores of a baseline, by document and score."""
    return {
        (path, score): value
        for path, scores in baseline["scores"].items()
        for score, value in scores.items()
    }


def measured(report, baseline):
    """The scores a run measured, for those its baseline records."""
    scores = {file["path"]: file.get("scores") or {} for file in report["files"]}
    return {(path, score): scores.get(path, {}).get(score) for path, score in recorded(baseline)}


def fall(old, new):
    """How far a score falls, in the four decimals scores have."""
    return round(old - new, 4)


class Comparison:
    """What is worse on the merge than on main or on the branch: `refused`, the lines that go
    to the reviewer, and `covered`, those the branch had made worse before by as much. `base`
    is the baseline of the main the branch last held, `reports` those of the runs on main and
    on the merge."""

    def __init__(self, base, branch, main, merged, reports):
        self.refused, self.covered = [], []
        self.statuses(base["files"], branch["files"], main["files"], merged["files"])
        runs = [measured(report, of) for report, of in zip(reports, (main, merged))]
        self.scores(*map(recorded, (base, branch, main, merged)), *runs)

    def statuses(self, base, branch, main, merged):
        for path, status in main.items():
            now = merged.get(path, "missing")
            if now not in (status, "opened"):
                before = base.get(path, "missing"), branch.get(path, "missing")
                accepted = now == before[1] != before[0]
                (self.covered if accepted else self.refused).append(
                    f"{path}: {status} on main, {now} here"
                )
        for path, status in branch.items():
            now = merged.get(path, "missing")
            if status != base.get(path, "missing") and now not in (status, "opened"):
                self.refused.append(f"{path}: {status} on the branch before, {now} here")

    def scores(self, base, branch, main, merged, main_run, merged_run):
        for key, value in main.items():
            name = " ".join((f"{key[0]}:", key[1]))
            if key not in merged:
                accepted = key in base and key not in branch
                (self.covered if accepted else self.refused).append(
                    f"{name} {value} on main, none here"
                )
                continue
            lost, lost_in_runs = fall(value, merged[key]), fall(main_run[key], merged_run[key])
            if max(lost, lost_in_runs) <= TOLERANCE:
                continue
            line = f"{name} {value} on main, {merged[key]} here"
            if lost_in_runs > TOLERANCE:
                line += f" (measured {main_run[key]} and {merged_run[key]})"
            accepted = fall(base[key], branch[key]) if key in base and key in branch else 0
            # A run differs from what is recorded by up to the tolerance.
            if accepted >= max(lost, fall(lost_in_runs, TOLERANCE)):
                self.covered.append(f"{line}, accepted from {base[key]} to {branch[key]}")
            else:
                self.refused.append(line)
        for key, value in branch.items():
            if key in base and fall(value, base[key]) <= TOLERANCE:
                continue
            now = merged_run.get(key)
            if now is None or fall(value, now) > TOLERANCE:
                name, now = " ".join((f"{key[0]}:", key[1])), "none" if now is None else now
                self.refused.append(f"{name} {value} on the branch before, {now} here")


def main_run(path, commit, baseline):
    """The report of a run on main: named after its commit, with its baseline's documents,
    statuses and scores."""
    if path.stem != commit:
        raise Refused(f"{path} is not of this main: its name is not {commit}.json")
    report = json.loads(path.read_text(encoding="utf-8"))
    if {file["path"]: file["status"] for file in report["files"]} != baseline["files"]:
        raise Refused(f"{path} is not of this main: its baseline has other files or statuses")
    found = measured(report, baseline)
    for (name, score), value in recorded(baseline).items():
        now = found[name, score]
        if now is None or abs(fall(value, now)) > TOLERANCE:
            raise Refused(
                f"{path} is not of this main: {name} has {score} {now}, its baseline {value}"
            )
    return report


def remove_main(folder):
    """Removes main's worktree, if there is one."""
    if (folder / "main").exists():
        git("worktree", "remove", "--force", str(folder / "main"))


def commit_of_main(name):
    """The commit of origin/main that is merged: its head, or the one named."""
    commit = name and git("rev-parse", "--verify", f"{name}^{{commit}}").strip()
    if not commit or not on_main(commit):
        git("fetch", "--quiet", "origin", "main")
        commit = commit or git("rev-parse", "origin/main").strip()
        if not on_main(commit):
            raise Refused(f"{name} is not a commit of origin/main")
    return commit


def on_main(commit):
    command = ["git", "merge-base", "--is-ancestor", commit, "origin/main"]
    return subprocess.run(command, cwd=ROOT, capture_output=True).returncode == 0


def take_merge(options, folder):
    """Merges and measures: what the checks need to know of it."""
    main = commit_of_main(options.main)
    of_main = baseline_of(main)
    if options.main_report:
        main_run(options.main_report, main, of_main)
    conflict = merge(main)

    folder.mkdir(parents=True, exist_ok=True)
    (folder / "merge.json").unlink(missing_ok=True)
    main_report = options.main_report
    if not main_report:
        remove_main(folder)
        tree, main_report = folder / "main", folder / f"{main}.json"
        # --force: a folder that `cargo clean` took is still registered.
        git("worktree", "add", "--quiet", "--force", "--detach", str(tree), main)
        measure(tree, main_report, folder / "main-pdf", options.jobs, update=False)
        main_run(main_report, main, of_main)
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
    """The rows of the table that are marked worse than main: main's value and the branch's,
    by number."""
    rows = re.findall(r"^\| (\d+) \|(.*)$", table, re.MULTILINE)
    if not rows:
        raise Refused("corpus-runner gate printed no table")
    marked = {}
    for number, text in rows:
        if MARK in text:
            *_, main, here, _, _ = (cell.replace(MARK, "").strip() for cell in text.split("|"))
            marked[int(number)] = main, here
    return marked


def note(taken, covered, marked):
    """The line for the pull request; `marked` is None when it needs no table."""
    where = f"the only conflict was in `{BASELINE}`" if taken["conflict"] else "nothing conflicted"
    listed = f", but those this pull request had accepted ({'; '.join(covered)})" if covered else ""
    if marked is None:
        table = "it changes no crate, dependency or font, so it needs no release gate table"
    else:
        table = "the release gate table in the description is from the same run and has "
        table += 'no "worse than main" mark'
        explained = [
            f"row {row}" + ("" if row == TIMES else f": {values[0]} on main, {values[1]} here")
            for row, values in marked.items()
        ]
        table += f" but those explained here ({'; '.join(explained)})" if explained else ""
    return (
        f"Merged main {taken['main']}: {where}. The baseline is main's, updated by "
        "one `corpus-runner --update-baseline` run on the merge; no document is more than "
        f"{TOLERANCE} below main{listed}, nor below what this pull request added or raised; "
        f"{table}. No re-check (CLAUDE.md, Review process, step 3)."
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
    reports = [Path(taken["main_report"]), folder / "branch.json"]
    comparison = Comparison(
        *map(baseline_of, (base, "HEAD", main)),
        json.loads((ROOT / BASELINE).read_text(encoding="utf-8")),
        [json.loads(report.read_text(encoding="utf-8")) for report in reports],
    )
    refused = comparison.refused

    (folder / "gate.md").unlink(missing_ok=True)
    marked = None
    changed = git("diff", "--name-only", base, "HEAD").splitlines()
    if any(path.startswith(MEASURED) for path in changed):
        table = gate(*reports)
        (folder / "gate.md").write_text(table, encoding="utf-8")
        marked = rows_marked(table)
    unexplained = [row for row in marked or () if row not in explained]
    refused += [f"row {row} of the release gate is marked worse than main" for row in unexplained]
    if TIMES not in unexplained:
        remove_main(folder)
    if refused:
        accepted = [f"(accepted in this pull request) {line}" for line in comparison.covered]
        raise Refused(
            "the merge is staged and goes to the reviewer:\n  " + "\n  ".join(refused + accepted)
        )
    print(note(taken, comparison.covered, marked))


if __name__ == "__main__":
    if not sys.platform.startswith("linux"):
        sys.exit("merge-main.py: scores are measured on Linux only, as in check.sh")
    try:
        run()
    except Refused as refusal:
        sys.exit(f"merge-main.py: {refusal}")
