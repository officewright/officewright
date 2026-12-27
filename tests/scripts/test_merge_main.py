"""Tests of scripts/merge-main.py in throwaway git repositories, with the corpus runs faked."""

import contextlib
import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

REPOSITORY = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("merge_main", REPOSITORY / "scripts/merge-main.py")
MERGE_MAIN = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MERGE_MAIN)

ROW = "| {} | A criterion | a target | every file | 1 | 2{} | yes |\n"


def baseline(scores, **statuses):
    """A baseline of documents with one score each; a status is "opened" unless given."""
    files = {name: "opened" for name in scores} | statuses
    scored = {name: {"ssim_mean": value} for name, value in scores.items() if value is not None}
    return {"format": 1, "files": files, "scores": scored}


def report(of):
    """The report of a run that gives the baseline `of`."""
    return {"files": [{"path": name, "scores": of["scores"].get(name)} for name in of["files"]]}


class MergeMain(unittest.TestCase):
    """The branch lowered b from 0.95 to 0.90 and raised a; main, meanwhile, changed c."""

    base = baseline({"a": 0.5, "b": 0.95, "c": 0.8})
    branch = baseline({"a": 0.6, "b": 0.90, "c": 0.8})
    main = baseline({"a": 0.5, "b": 0.96, "c": 0.7})
    merged = baseline({"a": 0.61, "b": 0.91, "c": 0.7})

    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="merge-main-")
        self.addCleanup(folder.cleanup)
        self.tree = Path(folder.name)
        self.addCleanup(setattr, MERGE_MAIN, "ROOT", MERGE_MAIN.ROOT)
        MERGE_MAIN.ROOT = self.tree
        for name in ("measure", "gate"):
            self.addCleanup(setattr, MERGE_MAIN, name, getattr(MERGE_MAIN, name))
        MERGE_MAIN.measure = self.measure
        MERGE_MAIN.gate = lambda main_report, _: self.table
        self.table = "".join(ROW.format(number, "") for number in range(1, 13))
        self.measured = []
        self.git("init", "--quiet", "--initial-branch=main")
        for key, value in {
            "user.name": "Test",
            "user.email": "test@example.invalid",
            "commit.gpgsign": "false",
            "core.autocrlf": "false",
            "core.hooksPath": "no-hooks",
        }.items():
            self.git("config", key, value)
        self.commit(self.base, {".gitignore": "/target/\n", "code.txt": "one\n"})
        self.git("checkout", "--quiet", "-b", "topic")
        self.commit(self.branch, {"mine.txt": "mine\n"})
        self.git("checkout", "--quiet", "main")
        self.of_main = self.commit(self.main, {"theirs.txt": "theirs\n"})
        self.git("checkout", "--quiet", "topic")

    def git(self, *args):
        done = subprocess.run(
            ["git", *args], cwd=self.tree, capture_output=True, text=True, encoding="utf-8"
        )
        self.assertEqual(done.returncode, 0, f"git {args}: {done.stderr}")
        return done.stdout.strip()

    def commit(self, of, files):
        for name, text in files.items():
            (self.tree / name).write_text(text, encoding="utf-8")
        path = self.tree / MERGE_MAIN.BASELINE
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(of, indent=2) + "\n", encoding="utf-8")
        self.git("add", "--all")
        self.git("commit", "--quiet", "-m", "test")
        return self.git("rev-parse", "HEAD")

    def measure(self, tree, path, renders, jobs, update):
        """A corpus run: of main in its own worktree, and of the merge with main's baseline."""
        found = json.loads((tree / MERGE_MAIN.BASELINE).read_text(encoding="utf-8"))
        self.assertEqual(found, self.main)
        self.measured.append(("merge" if update else "main", jobs))
        if update:
            self.assertEqual(tree, self.tree)
            self.assertTrue((tree / "theirs.txt").is_file())
            text = json.dumps(self.merged)
            (tree / MERGE_MAIN.BASELINE).write_text(text, encoding="utf-8")
        else:
            self.assertFalse((tree / "mine.txt").exists())
            path.write_text(json.dumps(report(self.main)), encoding="utf-8")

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

    def test_merges_measures_and_prints_the_line(self):
        printed, refusal = self.run_script("--jobs", "4")
        self.assertEqual(refusal, "")
        self.assertEqual(self.measured, [("main", 4), ("merge", 4)])
        self.assertIn(f"Merged main {self.of_main}: the only conflict was in", printed)
        self.assertIn("already lists", printed)
        self.assertNotIn("rows", printed)
        # The merge is staged with the measured baseline, ready to be committed.
        self.assertTrue(self.merging())
        self.assertEqual(json.loads(self.git("show", f":{MERGE_MAIN.BASELINE}")), self.merged)
        self.assertEqual(self.git("diff", "--name-only"), "")
        self.git("commit", "--quiet", "--no-edit")
        self.assertEqual(self.git("rev-parse", "HEAD^2"), self.of_main)
        table = (self.tree / "target/merge-main/gate.md").read_text(encoding="utf-8")
        self.assertEqual(table, self.table)
        # Main's worktree is gone.
        self.assertEqual(len(self.git("worktree", "list").splitlines()), 1)

    def test_fetches_main_when_none_is_named(self):
        self.git("remote", "add", "origin", str(self.tree))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            with contextlib.redirect_stderr(io.StringIO()):
                MERGE_MAIN.run([])
        self.assertIn(self.of_main, out.getvalue())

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
        self.assertEqual(self.measured, [])

    def test_says_when_nothing_was_in_conflict(self):
        self.git("checkout", "--quiet", "-B", "topic", "main~1")
        self.commit(self.base, {"mine.txt": "mine\n"})
        self.merged = self.main
        printed, refusal = self.run_script()
        self.assertEqual(refusal, "")
        self.assertIn("no file was in conflict", printed)
        self.assertNotIn("already lists", printed)

    def test_a_new_loss_goes_to_the_reviewer_with_the_merge_staged(self):
        self.merged = baseline({"a": 0.61, "b": 0.91, "c": 0.689})
        printed, refusal = self.run_script()
        self.assertEqual(printed, "")
        self.assertIn("c: ssim_mean 0.7 on main, 0.689 here", refusal)
        self.assertNotIn("b:", refusal)
        self.assertTrue(self.merging())
        self.merged = baseline({"a": 0.61, "b": 0.91, "c": 0.69})
        self.git("merge", "--abort")
        self.assertEqual(self.run_script()[1], "")

    def test_an_accepted_loss_may_not_grow(self):
        # The branch took 0.05 from b. Main has 0.96 now, so 0.91 is as much, 0.909 more.
        self.merged = baseline({"a": 0.61, "b": 0.909, "c": 0.7})
        _, refusal = self.run_script()
        self.assertIn("b: ssim_mean 0.96 on main, 0.909 here", refusal)

    def test_a_status_or_a_score_that_is_gone_goes_to_the_reviewer(self):
        for merged, expected in [
            (baseline({"a": 0.61, "b": 0.91, "c": 0.7}, c="panic"), "c: opened on main, panic here"),
            (baseline({"a": 0.61, "b": 0.91}), "c: opened on main, missing here"),
            (baseline({"a": 0.61, "b": 0.91, "c": None}), "c: ssim_mean 0.7 on main, none here"),
        ]:
            with self.subTest(expected):
                self.merged = merged
                self.assertIn(expected, self.run_script()[1])
                self.git("merge", "--abort")

    def test_what_the_branch_had_taken_away_stays_accepted(self):
        self.commit(baseline({"a": 0.6, "b": 0.9, "c": None}, c="expected-error"), {})
        self.merged = baseline({"a": 0.61, "b": 0.91, "c": None}, c="expected-error")
        self.assertEqual(self.run_script()[1], "")

    def test_a_row_marked_worse_goes_to_the_reviewer_unless_explained(self):
        self.table = ROW.format(9, "") + ROW.format(10, " " + MERGE_MAIN.MARK)
        self.assertIn("row 10 of the release gate", self.run_script()[1])
        self.git("merge", "--abort")
        self.assertIn("row 10 of the release gate", self.run_script("--explained", "4")[1])
        self.git("merge", "--abort")
        printed, refusal = self.run_script("--explained", "4,10")
        self.assertEqual(refusal, "")
        self.assertIn("(rows 10)", printed)

    def test_a_mark_is_explained_later_without_measuring_again(self):
        self.table = ROW.format(9, "") + ROW.format(10, " " + MERGE_MAIN.MARK)
        build = self.tree / "target/merge-main/main"
        self.assertIn("row 10", self.run_script()[1])
        # Main's build stays for a comparison of the times, and goes once they are explained.
        self.assertTrue(build.is_dir())
        self.git("branch", "--force", "main", "main~1")
        printed, refusal = self.run_script("--explained", "10")
        self.assertEqual(refusal, "")
        self.assertIn(f"Merged main {self.of_main}: the only conflict was in", printed)
        self.assertEqual(self.measured, [("main", None), ("merge", None)])
        self.assertFalse(build.exists())
        # A mark on another row leaves no build behind.
        self.git("branch", "--force", "main", self.of_main)
        self.git("merge", "--abort")
        self.table = ROW.format(9, " " + MERGE_MAIN.MARK)
        self.assertIn("row 9", self.run_script()[1])
        self.assertFalse(build.exists())

    def test_takes_only_the_merge_it_measured(self):
        # One begun by hand, with and without its conflict solved.
        subprocess.run(["git", "merge", "--no-commit", "main"], cwd=self.tree, capture_output=True)
        self.assertIn("has not measured", self.run_script()[1])
        self.git("checkout", "main", "--", MERGE_MAIN.BASELINE)
        self.assertIn("has not measured", self.run_script()[1])
        self.git("merge", "--abort")
        # One changed after it was measured.
        self.assertEqual(self.run_script()[1], "")
        (self.tree / "code.txt").write_text("two\n", encoding="utf-8")
        self.assertIn("have changed since", self.run_script()[1])
        self.git("add", "code.txt")
        self.assertIn("has not measured", self.run_script()[1])
        self.assertEqual(len(self.measured), 2)

    def test_a_gate_without_a_table_is_refused(self):
        self.table = ""
        self.assertIn("printed no table", self.run_script()[1])

    def test_takes_a_report_of_this_main_only(self):
        path = self.tree / "target/main.json"
        path.parent.mkdir()
        path.write_text(json.dumps(report(self.main)), encoding="utf-8")
        self.assertEqual(self.run_script("--main-report", str(path))[1], "")
        self.assertEqual(self.measured, [("merge", None)])
        self.git("merge", "--abort")
        for other in (self.base, baseline({"a": 0.5, "b": 0.96}), baseline({"a": 0.5, "b": 0.96, "c": None})):
            path.write_text(json.dumps(report(other)), encoding="utf-8")
            self.assertIn("is not of this main", self.run_script("--main-report", str(path))[1])
            self.assertFalse(self.merging())

    def test_refuses_uncommitted_changes_and_a_branch_that_holds_main(self):
        (self.tree / "code.txt").write_text("two\n", encoding="utf-8")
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
