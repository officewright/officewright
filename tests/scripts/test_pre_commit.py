"""Tests of .githooks/pre-commit in a throwaway git repository, with a fake cargo."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPOSITORY = Path(__file__).resolve().parents[2]
BASH = shutil.which("bash")

FAKE_CARGO = """#!/bin/sh
printf '%s\\n' "$*" >> "$FAKE_LOG"
[ "$1" != "$FAKE_FAILURE" ]
"""
FMT = "fmt --all --check"
CLIPPY = "clippy {} --all-targets --all-features -- -D warnings"


class PreCommit(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(BASH, "bash is needed to run .githooks/pre-commit")
        self.tree = Path(tempfile.mkdtemp(prefix="pre-commit-"))
        self.addCleanup(shutil.rmtree, self.tree, ignore_errors=True)
        self.log = self.tree / "log.txt"
        for script in ("scripts/check-added-files.sh", ".githooks/pre-commit"):
            self.write(script, (REPOSITORY / script).read_text(encoding="utf-8"))
        self.write("bin/cargo", FAKE_CARGO)
        self.write(".gitignore", "/bin/\n/log.txt\n")
        for name in (
            "Cargo.toml",
            "README.md",
            "crates/officewright/src/lib.rs",
            "crates/officewright-doc/src/lib.rs",
            "crates/officewright-doc/src/old.rs",
            "crates/officewright-pdf/src/lib.rs",
            "tools/corpus-runner/src/main.rs",
        ):
            self.write(name, f"{name}\n")
        self.git("init", "--quiet")
        for key, value in {
            "user.name": "Test",
            "user.email": "test@example.invalid",
            "commit.gpgsign": "false",
            "core.autocrlf": "false",
            "core.hooksPath": "no-hooks",
        }.items():
            self.git("config", key, value)
        self.git("add", "--all")
        self.git("commit", "--quiet", "-m", "test")

    def write(self, name, text):
        path = self.tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8"))
        path.chmod(0o755)

    def git(self, *args):
        done = subprocess.run(
            ["git", *args], cwd=self.tree, capture_output=True, text=True, encoding="utf-8"
        )
        self.assertEqual(done.returncode, 0, f"git {args}: {done.stderr}")

    def stage(self, *names):
        for name in names:
            self.write(name, "changed\n")
            self.git("add", "--", name)

    def hook(self, failure=""):
        """The hook's exit status, and what it ran cargo with."""
        env = {
            **os.environ,
            "PATH": str(self.tree / "bin") + os.pathsep + os.environ["PATH"],
            "FAKE_LOG": str(self.log),
            "FAKE_FAILURE": failure,
        }
        done = subprocess.run(
            [BASH, ".githooks/pre-commit"], cwd=self.tree, env=env, capture_output=True
        )
        ran = self.log.read_text(encoding="utf-8").splitlines() if self.log.exists() else []
        self.log.unlink(missing_ok=True)
        return done.returncode, ran

    def test_lints_each_crate_with_staged_files_once(self):
        self.stage(
            "crates/officewright-doc/src/lib.rs",
            "crates/officewright-doc/src/new.rs",
            "crates/officewright/src/lib.rs",
            "tools/corpus-runner/src/main.rs",
            "README.md",
        )
        # A change that is not staged does not count.
        self.write("crates/officewright-pdf/src/lib.rs", "changed\n")
        packages = "-p officewright-doc -p officewright -p corpus-runner"
        self.assertEqual(self.hook(), (0, [FMT, CLIPPY.format(packages)]))

    def test_a_removed_or_moved_file_counts_for_the_crate_it_was_in(self):
        self.git("rm", "--quiet", "crates/officewright-doc/src/old.rs")
        self.assertEqual(self.hook(), (0, [FMT, CLIPPY.format("-p officewright-doc")]))
        self.git("reset", "--quiet", "--hard")
        self.git("mv", "crates/officewright-doc/src/old.rs", "crates/officewright-pdf/src/old.rs")
        both = CLIPPY.format("-p officewright-doc -p officewright-pdf")
        self.assertEqual(self.hook(), (0, [FMT, both]))

    def test_lints_the_workspace_when_its_build_changes(self):
        for name in ("Cargo.toml", "Cargo.lock", "clippy.toml", "rust-toolchain.toml", ".cargo/config.toml"):
            with self.subTest(name):
                self.stage("crates/officewright-doc/src/lib.rs", name)
                self.assertEqual(self.hook(), (0, [FMT, CLIPPY.format("--workspace")]))
                self.git("reset", "--quiet", "--hard")

    def test_lints_nothing_when_no_crate_changes(self):
        self.stage("README.md", "tests/corpus/SOURCES.md", "crates/notes.md", "fuzz/Cargo.toml")
        self.assertEqual(self.hook(), (0, [FMT]))

    def test_a_failed_check_stops_the_commit(self):
        self.stage("crates/officewright-doc/src/lib.rs")
        self.assertEqual(self.hook("fmt"), (1, [FMT]))
        self.assertEqual(self.hook("clippy")[0], 1)
        # A file that names a home directory is refused before anything is run.
        self.write("notes.txt", "/".join(["", "home", "someone", "notes"]) + "\n")
        self.git("add", "notes.txt")
        self.assertEqual(self.hook(), (1, []))


if __name__ == "__main__":
    unittest.main()
