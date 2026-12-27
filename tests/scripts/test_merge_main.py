"""Tests of scripts/merge-main.py in throwaway git repositories, with a fake corpus runner."""

import contextlib
import importlib.util
import io
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPOSITORY = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("merge_main", REPOSITORY / "scripts/merge-main.py")
MERGE_MAIN = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MERGE_MAIN)

ROW = "| {} | A criterion | a target | every file | {} | {}{} | yes |\n"
FONTS = """corpus_options=(--render target/pdf
	--font-dir tests/fonts/a --font-dir tests/fonts/b)
"""


def baseline(scores, **statuses):
    """A baseline of documents with one score each; a status is "opened" unless given."""
    files = {name: "opened" for name in scores} | statuses
    scored = {name: {"ssim_mean": value} for name, value in scores.items() if value is not None}
    return {"format": 1, "files": files, "scores": scored}


def report(of, **measured):
    """The report of a run that gives the baseline `of`, or in which some scores are others."""
    scores = {name: dict(values) for name, values in of["scores"].items()}
    for name, value in measured.items():
        scores[name]["ssim_mean"] = value
    return {
        "files": [
            {"path": name, "status": status, "scores": scores.get(name)}
            for name, status in of["files"].items()
        ]
    }


def table(*rows, **marked):
    """A gate table; `row_7=("1", "2")` marks row 7 and gives main's value and the branch's."""
    lines = [ROW.format(row, "1", "2", "") for row in rows]
    lines += [
        ROW.format(name[4:], *values, " " + MERGE_MAIN.MARK) for name, values in marked.items()
    ]
    return "| # | Criterion |\n|---|---|\n" + "".join(lines)


class MergeMain(unittest.TestCase):
    """The branch lowered b from 0.95 to 0.90 and raised a; main, meanwhile, changed c."""

    base = baseline({"a": 0.5, "b": 0.95, "c": 0.8})
    branch = baseline({"a": 0.6, "b": 0.90, "c": 0.8})
    main = baseline({"a": 0.5, "b": 0.96, "c": 0.7})
    merged = baseline({"a": 0.61, "b": 0.91, "c": 0.7})

    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="merge-main-", ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.tree = Path(folder.name).resolve()
        for name, fake in (("ROOT", self.tree), ("corpus_runner", self.corpus_runner)):
            self.addCleanup(setattr, MERGE_MAIN, name, getattr(MERGE_MAIN, name))
            setattr(MERGE_MAIN, name, fake)
        self.table = table(*range(1, 13))
        # Scores a run measures that differ from what its baseline records, and its exit status.
        self.main_measures, self.merge_measures = {}, {}
        self.status = 0
        # A file of the branch, which main does not have.
        self.mine = "crates/mine.rs"
        self.ran = []
        self.git("init", "--quiet", "--initial-branch=main")
        for key, value in {
            "user.name": "Test",
            "user.email": "test@example.invalid",
            "commit.gpgsign": "false",
            "core.autocrlf": "false",
            "core.hooksPath": "no-hooks",
        }.items():
            self.git("config", key, value)
        self.git("remote", "add", "origin", str(self.tree))
        files = {".gitignore": "/target/\n", "code.txt": "one\n", "scripts/check.sh": FONTS}
        self.commit(self.base, files)
        self.git("checkout", "--quiet", "-b", "topic")
        self.commit(self.branch, {"crates/mine.rs": "mine\n"})
        self.git("checkout", "--quiet", "main")
        self.of_main = self.commit(self.main, {"theirs.txt": "theirs\n"})
        self.git("checkout", "--quiet", "topic")

    def git(self, *args):
        done = subprocess.run(
            ["git", *args], cwd=self.tree, capture_output=True, text=True, encoding="utf-8"
        )
        self.assertEqual(done.returncode, 0, f"git {args}: {done.stderr}")
        return done.stdout.strip()

    def write(self, name, text):
        path = self.tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def commit(self, of, files):
        for name, text in files.items():
            self.write(name, text)
        self.write(MERGE_MAIN.BASELINE, json.dumps(of, indent=2) + "\n")
        self.git("add", "--all")
        self.git("commit", "--quiet", "-m", "test")
        return self.git("rev-parse", "HEAD")

    def corpus_runner(self, tree, *arguments, **options):
        """Stands for the corpus runner of `tree`: takes the options check.sh gives it, writes
        what a run of main or of the merge gives, and prints the gate's table."""
        folder = self.tree / "target/merge-main"
        if arguments[0] == "gate":
            self.assertEqual((tree, arguments[1], len(arguments)), (self.tree, "--main", 4))
            reports = [json.loads(Path(path).read_text(encoding="utf-8")) for path in arguments[2:]]
            self.assertEqual(reports[0], report(self.main, **self.main_measures))
            self.assertEqual(reports[1], report(self.merged, **self.merge_measures))
            self.ran.append("gate")
            # As while a criterion is not met.
            return subprocess.CompletedProcess(arguments, 1, self.table)
        merge = tree == self.tree
        name = "branch" if merge else self.of_main
        expected = ["run", "--expected", "tools/corpus-runner/expected-errors.tsv"]
        expected += ["--references", "tests/corpus/reference"]
        expected += ["--render", str(folder / ("branch-pdf" if merge else "main-pdf"))]
        expected += ["--report", str(folder / f"{name}.json")]
        expected += ["--font-dir", "tests/fonts/a", "--font-dir", "tests/fonts/b"]
        expected += ["--baseline", MERGE_MAIN.BASELINE, "--update-baseline"] if merge else []
        expected += ["--jobs", "4"] if "--jobs" in arguments else []
        self.assertEqual(list(arguments), [*expected, "tests/corpus"])
        # Main in its own worktree, and the merge with main's baseline.
        self.assertTrue((tree / "theirs.txt").is_file())
        self.assertEqual((tree / self.mine).exists(), merge)
        path = tree / MERGE_MAIN.BASELINE
        self.assertEqual(json.loads(path.read_text(encoding="utf-8")), self.main)
        self.ran.append("merge" if merge else "main")
        if merge:
            path.write_text(json.dumps(self.merged), encoding="utf-8")
            wrote = report(self.merged, **self.merge_measures)
        else:
            wrote = report(self.main, **self.main_measures)
        (folder / f"{name}.json").write_text(json.dumps(wrote), encoding="utf-8")
        return subprocess.CompletedProcess(arguments, self.status)

    def run_script(self, *arguments):
        """What the script prints, and what it refuses."""
        out, refusal = io.StringIO(), ""
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            try:
                MERGE_MAIN.run(["--main", "main", *arguments])
            except MERGE_MAIN.Refused as refused:
                refusal = str(refused)
        return out.getvalue(), refusal

    def merging(self):
        return (self.tree / ".git/MERGE_HEAD").is_file()

    def results(self, *cases):
        """Checks what the script says of each merged baseline, given with the scores that
        measure otherwise: a refusal with the text given, or none for an empty text."""
        for merged, measures, expected in cases:
            with self.subTest(expected or merged):
                self.merged, self.merge_measures = merged, measures
                printed, refusal = self.run_script()
                if expected:
                    self.assertIn(f"\n  {expected}", refusal)
                    self.assertEqual(printed, "")
                else:
                    self.assertEqual(refusal, "")
                    self.assertIn("No re-check", printed)
                self.assertTrue(self.merging())
                self.git("merge", "--abort")

    def test_merges_measures_and_prints_the_line(self):
        printed, refusal = self.run_script("--jobs", "4")
        self.assertEqual(refusal, "")
        self.assertEqual(self.ran, ["main", "merge", "gate"])
        self.assertIn(f"Merged main {self.of_main}: the only conflict was in", printed)
        # It names what the reviewer accepted before, to compare with the pull request.
        self.assertIn("(b: ssim_mean 0.96 on main, 0.91 here", printed)
        self.assertIn("accepted from 0.95 to 0.9)", printed)
        self.assertIn('no "worse than main" mark. No re-check', printed)
        # The merge is staged with the measured baseline, ready to be committed.
        self.assertTrue(self.merging())
        self.assertEqual(json.loads(self.git("show", f":{MERGE_MAIN.BASELINE}")), self.merged)
        self.assertEqual(self.git("diff", "--name-only"), "")
        self.git("commit", "--quiet", "--no-edit")
        self.assertEqual(self.git("rev-parse", "HEAD^2"), self.of_main)
        written = (self.tree / "target/merge-main/gate.md").read_text(encoding="utf-8")
        self.assertEqual(written, self.table)
        # Main's worktree is gone.
        self.assertEqual(len(self.git("worktree", "list").splitlines()), 1)

    def test_merges_the_head_of_main_or_a_commit_of_it(self):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            MERGE_MAIN.run([])
        self.assertIn(self.of_main, out.getvalue())
        self.git("merge", "--abort")
        # Main moves on, and the commit named is no longer its head.
        self.git("checkout", "--quiet", "main")
        self.commit(self.main, {"later.txt": "later\n"})
        self.git("checkout", "--quiet", "topic")
        self.assertEqual(self.run_script("--main", self.of_main)[1], "")
        self.git("merge", "--abort")
        self.git("checkout", "--quiet", "-b", "other", self.of_main)
        other = self.commit(self.main, {"other.txt": "other\n"})
        self.git("checkout", "--quiet", "topic")
        self.assertIn("not a commit of origin/main", self.run_script("--main", other)[1])
        self.assertFalse(self.merging())

    def test_a_conflict_elsewhere_leaves_the_branch_as_it_was(self):
        self.commit(self.branch, {"code.txt": "mine\n"})
        self.git("checkout", "--quiet", "main")
        self.commit(self.main, {"code.txt": "theirs\n"})
        self.git("checkout", "--quiet", "topic")
        _, refusal = self.run_script()
        self.assertIn("conflicts in code.txt", refusal)
        self.assertIn("goes to the reviewer", refusal)
        self.assertFalse(self.merging())
        self.assertEqual(self.git("status", "--porcelain"), "")
        self.assertEqual(self.ran, [])

    def test_measures_with_mains_baseline_when_nothing_conflicts(self):
        # The branch changed the end of the file, main its start: git merges both.
        self.git("checkout", "--quiet", "-B", "topic", "main~1")
        mine = {**self.base, "more": {str(line): line for line in range(9)}}
        self.commit(mine, {"crates/mine.rs": "mine\n"})
        self.merged = self.main
        printed, refusal = self.run_script()
        self.assertEqual(refusal, "")
        self.assertIn("nothing conflicted", printed)
        self.assertNotIn("accepted", printed)

    def test_a_failed_corpus_run_ends_it(self):
        self.status = 1
        self.assertIn("the corpus run in", self.run_script()[1])
        self.assertEqual(self.ran, ["main"])
        self.assertIn("has not measured", self.run_script()[1])

    def test_a_new_loss_goes_to_the_reviewer_with_the_merge_staged(self):
        self.results(
            (baseline({"a": 0.61, "b": 0.91, "c": 0.689}), {}, "c: ssim_mean 0.7 on main, 0.689"),
            (baseline({"a": 0.61, "b": 0.91, "c": 0.69}), {}, ""),
        )
        # What was accepted before stands beside it.
        self.merged = baseline({"a": 0.61, "b": 0.91, "c": 0.689})
        self.assertIn("(accepted in this pull request) b: ssim_mean", self.run_script()[1])

    def test_a_loss_the_baselines_do_not_show_is_seen_in_the_runs(self):
        # Main measures 0.006 over what it records, and the merge 0.006 below: both within the
        # tolerance of the recorded 0.7.
        self.main_measures = {"c": 0.706}
        line = "c: ssim_mean 0.7 on main, 0.7 here (measured 0.706 and 0.694)"
        self.results(
            (self.merged, {"c": 0.694}, line),
            (self.merged, {"c": 0.696}, ""),
        )
        # Nor may what is recorded fall, where the runs lie closer.
        self.main_measures = {"c": 0.694}
        self.results(
            (baseline({"a": 0.61, "b": 0.91, "c": 0.689}), {}, "c: ssim_mean 0.7 on main, 0.689"),
        )

    def test_an_accepted_loss_may_not_grow(self):
        # The branch took 0.05 from b. Main has 0.96 now, so 0.91 is as much, 0.909 more.
        self.results(
            (baseline({"a": 0.61, "b": 0.909, "c": 0.7}), {}, "b: ssim_mean 0.96 on main, 0.909"),
        )
        # What main measures may lie above what it records by the tolerance, not by more.
        self.main_measures = {"b": 0.968}
        merged = baseline({"a": 0.61, "b": 0.91, "c": 0.7})
        line = "b: ssim_mean 0.96 on main, 0.91 here"
        self.results(
            (merged, {"b": 0.908}, ""), (merged, {"b": 0.907}, f"{line} (measured 0.968 and 0.907)")
        )

    def test_what_the_branch_added_or_raised_may_not_fall(self):
        self.commit(baseline({"a": 0.6, "b": 0.9, "c": 0.8, "new": 0.99}), {})
        self.results(
            (baseline({"a": 0.61, "b": 0.91, "c": 0.7, "new": 0.98}), {}, ""),
            (
                baseline({"a": 0.61, "b": 0.91, "c": 0.7, "new": 0.979}),
                {},
                "new: ssim_mean 0.99 on the branch before, 0.979 here",
            ),
            (
                baseline({"a": 0.61, "b": 0.91, "c": 0.7, "new": None}),
                {},
                "new: ssim_mean 0.99 on the branch before, none here",
            ),
            (
                baseline({"a": 0.61, "b": 0.91, "c": 0.7}),
                {},
                "new: opened on the branch before, missing here",
            ),
            (
                baseline({"a": 0.5, "b": 0.91, "c": 0.7, "new": 0.99}),
                {},
                "a: ssim_mean 0.6 on the branch before, 0.5 here",
            ),
        )
        # The run counts, where the baseline keeps what main recorded.
        self.commit(baseline({"a": 0.52, "b": 0.9, "c": 0.8}), {})
        merged = baseline({"a": 0.5, "b": 0.91, "c": 0.7})
        self.results(
            (merged, {"a": 0.51}, ""),
            (merged, {"a": 0.509}, "a: ssim_mean 0.52 on the branch before, 0.509 here"),
        )

    def test_a_status_or_a_score_that_is_gone_goes_to_the_reviewer(self):
        scores = {"a": 0.61, "b": 0.91, "c": 0.7}
        self.results(
            (baseline(scores, c="panic"), {}, "c: opened on main, panic here"),
            (baseline({"a": 0.61, "b": 0.91}), {}, "c: opened on main, missing here"),
            (baseline({**scores, "c": None}), {}, "c: ssim_mean 0.7 on main, none here"),
        )

    def move_main(self, of):
        """Has main hold the baseline `of` where it had `self.main`."""
        self.git("checkout", "--quiet", "-B", "main", "main~1")
        self.main = of
        self.of_main = self.commit(of, {"theirs.txt": "theirs\n"})
        self.git("checkout", "--quiet", "topic")

    def test_what_main_added_or_changed_itself_counts_as_main_has_it(self):
        scores = {"a": 0.61, "b": 0.91, "c": None}
        self.move_main(baseline({"a": 0.5, "b": 0.96, "c": None, "d": 0.9}, c="expected-error"))
        gone = baseline({**scores, "d": None}, c="expected-error")
        self.results(
            (baseline({**scores, "d": 0.9}, c="expected-error"), {}, ""),
            (gone, {}, "d: ssim_mean 0.9 on main, none here"),
            (baseline(scores, c="expected-error"), {}, "d: opened on main, missing here"),
            # A document that opens on the merge alone is no loss.
            (baseline({**scores, "c": 0.7, "d": 0.9}), {}, ""),
        )

    def test_what_the_branch_had_taken_away_stays_accepted(self):
        self.commit(baseline({"a": 0.6, "b": 0.9, "c": None}, c="expected-error"), {})
        merged = baseline({"a": 0.61, "b": 0.91, "c": None}, c="expected-error")
        self.results((merged, {}, ""), (self.merged, {}, ""))

    def test_a_status_main_or_the_branch_repaired_stays_repaired(self):
        failed = "unexpected-error"
        broken = baseline({"a": 0.5, "b": 0.95, "c": None}, c=failed)
        repaired = baseline({"a": 0.5, "b": 0.95, "c": 0.7})
        self.git("checkout", "--quiet", "-B", "topic", "main~1")
        self.commit(broken, {})
        self.git("checkout", "--quiet", "-B", "main")
        self.commit(broken, {"theirs.txt": "first\n"})
        self.git("checkout", "--quiet", "topic")
        self.commit(broken, {"crates/mine.rs": "mine\n"})
        self.move_main(repaired)
        self.results((broken, {}, f"c: opened on main, {failed} here"), (repaired, {}, ""))
        self.git("checkout", "--quiet", "-B", "topic", "topic~1")
        self.commit(repaired, {"crates/mine.rs": "mine\n"})
        self.move_main(baseline({"a": 0.5, "b": 0.97, "c": None}, c=failed))
        self.results(
            (self.main, {}, f"c: opened on the branch before, {failed} here"),
            (baseline({"a": 0.5, "b": 0.97, "c": 0.7}), {}, ""),
        )

    def test_a_row_marked_worse_goes_to_the_reviewer_unless_explained(self):
        self.table = table(9, row_10=("4 s", "6 s"))
        self.assertIn("row 10 of the release gate", self.run_script()[1])
        self.git("merge", "--abort")
        self.assertIn("row 10 of the release gate", self.run_script("--explained", "4")[1])
        self.git("merge", "--abort")
        printed, refusal = self.run_script("--explained", "4,10")
        self.assertEqual(refusal, "")
        self.assertIn("(row 10). No re-check", printed)
        # The values of any other row are named, to compare with the explanation.
        self.git("merge", "--abort")
        self.table = table(9, row_7=("3 pt", "30 pt"), row_10=("4 s", "6 s"))
        printed, _ = self.run_script("--explained", "7,10")
        self.assertIn("(row 7: 3 pt on main, 30 pt here; row 10)", printed)

    def test_a_branch_that_cannot_change_the_output_needs_no_table(self):
        self.git("checkout", "--quiet", "-B", "topic", "main~1")
        self.commit(self.branch, {"tests/corpus/mine.txt": "mine\n"})
        self.mine = "tests/corpus/mine.txt"
        self.table = table(9, row_7=("3 pt", "30 pt"))
        self.write("target/merge-main/gate.md", "an earlier table")
        printed, refusal = self.run_script()
        self.assertEqual(refusal, "")
        self.assertIn("needs no release gate table", printed)
        self.assertEqual(self.ran, ["main", "merge"])
        self.assertFalse((self.tree / "target/merge-main/gate.md").exists())
        # Fonts and dependencies change it as code does.
        self.git("merge", "--abort")
        for self.mine in ("tests/fonts/a/new.ttf", "Cargo.lock"):
            with self.subTest(self.mine):
                self.git("checkout", "--quiet", "-B", "topic", "main~1")
                self.commit(self.branch, {self.mine: "mine\n"})
                self.assertIn("row 7", self.run_script()[1])
                self.git("merge", "--abort")

    def test_a_mark_is_explained_later_without_measuring_again(self):
        self.table = table(9, row_10=("4 s", "6 s"))
        build = self.tree / "target/merge-main/main"
        self.assertIn("row 10", self.run_script()[1])
        # Main's build stays for a comparison of the times, and goes once they are explained.
        self.assertTrue(build.is_dir())
        self.git("branch", "--force", "main", "main~1")
        printed, refusal = self.run_script("--explained", "10")
        self.assertEqual(refusal, "")
        self.assertIn(f"Merged main {self.of_main}: the only conflict was in", printed)
        self.assertEqual(self.ran, ["main", "merge", "gate", "gate"])
        self.assertFalse(build.exists())
        # A mark on another row leaves no build behind.
        self.git("branch", "--force", "main", self.of_main)
        self.git("merge", "--abort")
        self.table = table(10, row_9=("1", "2"))
        self.assertIn("row 9", self.run_script()[1])
        self.assertFalse(build.exists())

    def test_a_build_of_main_that_was_deleted_is_no_obstacle(self):
        self.table = table(9, row_10=("4 s", "6 s"))
        self.assertIn("row 10", self.run_script()[1])
        shutil.rmtree(self.tree / "target")
        self.git("merge", "--abort")
        self.assertIn("(row 10)", self.run_script("--explained", "10")[0])

    def test_takes_only_the_merge_it_measured(self):
        # One begun by hand, with and without its conflict solved.
        subprocess.run(["git", "merge", "--no-commit", "main"], cwd=self.tree, capture_output=True)
        self.assertIn("has not measured", self.run_script()[1])
        self.git("checkout", "main", "--", MERGE_MAIN.BASELINE)
        self.assertIn("has not measured", self.run_script()[1])
        self.git("merge", "--abort")
        # One changed after it was measured.
        self.assertEqual(self.run_script()[1], "")
        self.write("code.txt", "two\n")
        self.assertIn("have changed since", self.run_script()[1])
        self.git("add", "code.txt")
        self.assertIn("has not measured", self.run_script()[1])
        self.assertEqual(self.ran, ["main", "merge", "gate"])

    def test_a_gate_without_a_table_is_refused(self):
        self.table = ""
        self.assertIn("printed no table", self.run_script()[1])

    def test_takes_a_report_of_this_main_only(self):
        def given(of, name=self.of_main):
            path = self.write(f"target/{name}.json", json.dumps(report(of)))
            return self.run_script("--main-report", str(path))[1]

        self.assertEqual(given(self.main), "")
        self.assertEqual(self.ran, ["merge", "gate"])
        self.git("merge", "--abort")
        scores = {"a": 0.5, "b": 0.96, "c": 0.7}
        for other in (
            self.base,
            baseline({"a": 0.5, "b": 0.96}),
            baseline({**scores, "c": None}),
            baseline(scores, c="crash"),
        ):
            with self.subTest(other):
                self.assertIn("is not of this main", given(other))
                self.assertFalse(self.merging())
        self.assertIn("is not of this main", given(self.main, self.git("rev-parse", "main~1")))

    def test_checks_the_report_it_makes_of_main(self):
        self.main_measures = {"c": 0.711}
        self.assertIn("is not of this main: c has ssim_mean 0.711", self.run_script()[1])
        self.assertEqual(self.ran, ["main"])

    def test_refuses_uncommitted_changes_and_a_branch_that_holds_main(self):
        self.write("code.txt", "two\n")
        self.assertIn("not committed", self.run_script()[1])
        self.git("checkout", "--", "code.txt")
        self.git("checkout", "--quiet", "main")
        self.assertIn("already holds", self.run_script()[1])

    def test_lays_the_corpus_out_with_the_fonts_of_check_sh(self):
        check_sh = (REPOSITORY / "scripts/check.sh").read_text(encoding="utf-8")
        options = MERGE_MAIN.corpus_options(check_sh)
        folders = options[1::2]
        self.assertEqual(set(options[::2]), {"--font-dir"})
        self.assertEqual(folders[0], "tests/fonts-word/noto-truetype")
        self.assertIn("tests/fonts", folders)
        self.assertEqual(len(folders), check_sh.count("--font-dir tests/"))
        for folder in folders:
            self.assertTrue((REPOSITORY / folder).is_dir(), folder)
        with self.assertRaises(MERGE_MAIN.Refused):
            MERGE_MAIN.corpus_options("corpus_options=(--render target/corpus-pdf)\n")


if __name__ == "__main__":
    unittest.main()
