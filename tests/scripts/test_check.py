"""Tests of scripts/check.sh: what it makes of CORPUS_JOBS, and the steps it runs beside others.

The script runs in a copy of itself in a throwaway tree. For CORPUS_JOBS it has a fake rustc and
a cargo that always fails, so it stops at its list of missing tools; for the steps every tool
it uses is a stub that logs its call. Nothing is built or run.
"""

import fnmatch
import os
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "check.sh"
BASH = shutil.which("bash")

FAKE_RUSTC = "#!/bin/sh\nprintf 'host: x86_64-unknown-linux-gnu\\n'\n"
FAKE_CARGO = "#!/bin/sh\nexit 1\n"
REFUSED = "CORPUS_JOBS must be a whole number from 1 to 9999"


class CorpusJobs(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(BASH, "bash is needed to run scripts/check.sh")
        self.tree = Path(tempfile.mkdtemp(prefix="check-"))
        self.addCleanup(shutil.rmtree, self.tree)
        for name, text in [
            ("scripts/check.sh", SCRIPT.read_text(encoding="utf-8")),
            ("bin/rustc", FAKE_RUSTC),
            ("bin/cargo", FAKE_CARGO),
        ]:
            path = self.tree / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode("utf-8"))
            path.chmod(0o755)

    def run_script(self, jobs):
        env = {**os.environ, "PATH": str(self.tree / "bin") + os.pathsep + os.environ["PATH"]}
        # In this locale a range such as 0-9 also matches digits of other scripts, which the
        # script must refuse; where the locale is missing, bash only warns.
        env["LC_ALL"] = "en_US.UTF-8"
        env.pop("CORPUS_JOBS", None)
        if jobs is not None:
            env["CORPUS_JOBS"] = jobs
        result = subprocess.run(
            [BASH, "scripts/check.sh"], cwd=self.tree, env=env,
            capture_output=True, encoding="utf-8",
        )
        return result.returncode, result.stdout, result.stderr

    def test_refuses_what_is_not_a_number_of_documents(self):
        # Zero, signs, spaces, leading zeros, more than four digits, digits of other
        # scripts and numbers past the runner's integers.
        for jobs in ["abc", "0", "-1", "+2", " 2", "2 ", "02", "1.5", "10000", "²", "٢",
                     "99999999999999999999999", "2;id"]:
            with self.subTest(jobs=jobs):
                status, out, err = self.run_script(jobs)
                self.assertEqual(status, 1)
                self.assertIn(f"{REFUSED}, not '{jobs}'", err)
                # It stops before the list of missing tools.
                self.assertNotIn("missing tools", err)
                self.assertNotIn("lays out", out)

    def test_takes_a_number_and_says_so(self):
        for jobs in ["1", "2", "16", "9999"]:
            with self.subTest(jobs=jobs):
                status, out, err = self.run_script(jobs)
                self.assertIn(
                    f"check.sh: the corpus runner lays out documents {jobs} at a time", out
                )
                self.assertNotIn(REFUSED, err)
                # It goes on to the tools, and stops there for the fake cargo.
                self.assertEqual(status, 1)
                self.assertIn("missing tools", err)

    def test_unset_or_empty_changes_nothing(self):
        for jobs in [None, ""]:
            with self.subTest(jobs=jobs):
                status, out, err = self.run_script(jobs)
                self.assertNotIn("lays out", out)
                self.assertNotIn(REFUSED, err)
                self.assertEqual(status, 1)
                self.assertIn("missing tools", err)



# Stands for every tool: logs its call, and fails when it starts as the pattern in FAKE_FAILURE
# says, once FAKE_STEPS lines of the log start with FAKE_UNTIL, or after a minute or more without
# them. The steps beside others print a line and, a moment later, one to stderr, where unittest
# writes; they log "started", and "ended" or "stopped".
STUB = r"""#!/bin/sh
call="${0##*/} $*"
[ "${0##*/}" != taplo ] || call="$call, RUST_LOG=$RUST_LOG"
echo "$call" >> "$FAKE_LOG"
case $call in
typos* | "taplo fmt"* | shellcheck* | actionlint* | check-added-files.sh* | \
	python*" scripts/check-corpus-size.py" | python*" tests/scripts -v" | \
	python*" tests/corpus-tools -v" | powershell.exe*)
	trap 'kill $!; sleep 0.2; echo "stopped $call" >> "$FAKE_LOG"; exit 1' TERM
	echo "first line of $call"
	echo "started $call" >> "$FAKE_LOG"
	sleep "$FAKE_SECONDS" &
	wait $!
	echo "last line of $call" >&2
	echo "ended $call" >> "$FAKE_LOG"
	;;
esac
case $call in $FAKE_FAILURE*)
	rounds=0
	while [ "$(grep -c "^$FAKE_UNTIL " "$FAKE_LOG")" -lt "$FAKE_STEPS" ] && [ $rounds -lt 600 ]; do
		sleep 0.1
		rounds=$((rounds + 1))
	done
	# A step that has logged its end is gone a moment later.
	[ "$FAKE_UNTIL" = started ] || sleep 1
	echo "broken on purpose"
	exit 3
	;;
esac
"""
# A tail that never ends when nobody reads what it writes.
TAIL = """#!/bin/sh
trap '' PIPE
PATH=${PATH#*:}
tail "$@" 2>/dev/null || sleep 1000
"""
TOOLS = """cargo typos taplo shellcheck actionlint python3 python git cp qpdf pdftotext pdffonts
pdftoppm pdfinfo pdftohtml cc c++ nm readelf cl dumpbin cygpath powershell.exe""".split()
# The steps beside others, by the start of their names, and the whole call of each.
BESIDE = {
    "typos": "typos ",
    "taplo": "taplo fmt --check, RUST_LOG=warn",
    "shellcheck": "shellcheck scripts/*check.sh scripts/*.sh .githooks/pre-commit",
    "actionlint": "actionlint ",
    "committed corpus": "python* -B scripts/check-corpus-size.py",
    "committed files": "check-added-files.sh ",
    "tests of the scripts": "python* -B -m unittest discover -s tests/scripts -v",
    "corpus tools": "python* -B -m unittest discover -s tests/corpus-tools -v",
}
POWERSHELL = (
    "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass "
    "-File tests/corpus-tools/test_make_reference.ps1"
)
LINUX = "x86_64-unknown-linux-gnu"
HOSTS = {LINUX: BESIDE}
# Git Bash cannot run a script by the name powershell.exe.
if os.name != "nt":
    HOSTS["x86_64-pc-windows-msvc"] = {**BESIDE, "make-reference.ps1": POWERSHELL}
CORPUS = "cargo run --quiet -p corpus-runner"


class Beside(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(BASH, "bash is needed to run scripts/check.sh")
        self.tree = Path(tempfile.mkdtemp(prefix="check-"))
        self.addCleanup(shutil.rmtree, self.tree, ignore_errors=True)
        self.log = self.tree / "log.txt"
        self.write("scripts/check.sh", SCRIPT.read_text(encoding="utf-8"))
        for name in ("check-added-files.sh", "install-capi.sh", "check-capi.sh"):
            self.write(f"scripts/{name}", STUB)
        for name in TOOLS:
            self.write(f"bin/{name}", STUB)
        (self.tree / "temp").mkdir()

    def write(self, name, text):
        path = self.tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8"))
        path.chmod(0o755)

    def prepare(self, host, failure="nothing", seconds="0.2", until=("started", 0)):
        """The environment of a run on `host`, whose log is empty."""
        self.write("bin/rustc", f"#!/bin/sh\nprintf 'host: {host}\\n'\n")
        self.log.write_bytes(b"")
        env = {
            **os.environ,
            "PATH": str(self.tree / "bin") + os.pathsep + os.environ["PATH"],
            "TMPDIR": (self.tree / "temp").as_posix(),
            "FAKE_LOG": self.log.as_posix(),
            "FAKE_FAILURE": failure,
            "FAKE_SECONDS": seconds,
            "FAKE_UNTIL": until[0],
            "FAKE_STEPS": str(until[1]),
        }
        env.pop("CORPUS_JOBS", None)
        return env

    def logged(self):
        return self.log.read_text(encoding="utf-8").splitlines()

    def run_script(self, host, **how):
        """The script's exit status, what it prints, its errors, and the calls it made."""
        done = subprocess.run(
            [BASH, "scripts/check.sh"], cwd=self.tree, env=self.prepare(host, **how),
            capture_output=True, encoding="utf-8",
        )
        # It leaves none of the outputs it kept aside.
        self.assertEqual(list((self.tree / "temp").iterdir()), [])
        return done.returncode, done.stdout, done.stderr, self.logged()

    def test_each_step_runs_once_and_is_printed_whole_before_the_corpus_runner(self):
        for host, beside in HOSTS.items():
            with self.subTest(host):
                status, out, err, log = self.run_script(host)
                self.assertEqual((status, err), (0, ""))
                self.assertTrue(out.endswith("All checks passed.\n"), out)
                (corpus,) = [i for i, call in enumerate(log) if call.startswith(CORPUS)]
                for name, call in beside.items():
                    (title,) = [line for line in out.splitlines() if line.startswith(f"==> {name}")]
                    text = out.split(f"{title}\n")[1].split("\n==> ")[0].splitlines()
                    self.assertEqual(len(text), 2, text)
                    self.assertTrue(fnmatch.fnmatch(text[0], f"first line of {call}"), text)
                    self.assertEqual(text[1], text[0].replace("first", "last", 1))
                    ends = [i for i, line in enumerate(log)
                            if fnmatch.fnmatch(line, f"ended {call}")]
                    self.assertEqual(len(ends), 1, log)
                    self.assertLess(ends[0], corpus)

    def test_a_step_that_fails_fails_the_run_and_is_named_at_its_end(self):
        for host, beside in HOSTS.items():
            for name, call in beside.items():
                with self.subTest(host=host, step=name):
                    status, out, err, log = self.run_script(host, failure=call)
                    self.assertEqual(status, 1)
                    said = rf"^check\.sh: failed: {re.escape(name)}.* \(exit status 3\)\n$"
                    self.assertRegex(err, said)
                    self.assertEqual(err.count("(exit status"), 1, err)
                    # Its output is whole, and the last of all.
                    last = out.split("\n==> ")[-1].splitlines()
                    self.assertTrue(last[0].startswith(name), last)
                    self.assertEqual(last[-1], "broken on purpose")
                    self.assertEqual(len(last), 4, last)
                    for other in beside:
                        self.assertIn(f"==> {other}", out)
                    self.assertFalse([line for line in log if line.startswith(CORPUS)])

    def test_every_step_that_fails_is_named(self):
        status, _, err, _ = self.run_script(LINUX, failure="python3 -B -m unittest")
        self.assertEqual(status, 1)
        named = [r"tests of the scripts \(tests/scripts\)", r"corpus tools \(tests/corpus-tools\)"]
        self.assertRegex(err, r" \(exit status 3\), ".join(named) + r" \(exit status 3\)\n$")

    def test_a_failure_of_the_build_stops_and_names_the_steps_beside_it(self):
        status, out, _, log = self.run_script(
            LINUX, failure="cargo test --workspace", seconds="300",
            until=("started", len(BESIDE)),
        )
        self.assertEqual(status, 3)
        self.assertIn("cargo test --workspace --all-features", log)
        after = out.split("broken on purpose\n")[1]
        for name, call in BESIDE.items():
            with self.subTest(name):
                self.assertIn(f"\n==> {name}", after)
                # What it had written, and it is gone before the script is.
                (title,) = [line for line in after.splitlines() if line.startswith(f"==> {name}")]
                self.assertTrue(title.endswith(", stopped before its end"), title)
                text = after.split(f"{title}\n")[1].split("\n==> ")[0].splitlines()
                self.assertEqual(len(text), 1, text)
                self.assertTrue(fnmatch.fnmatch(text[0], f"first line of {call}"), text)
                stopped = [line for line in log if fnmatch.fnmatch(line, f"stopped {call}")]
                self.assertEqual(len(stopped), 1, log)

    def test_the_steps_are_stopped_when_nobody_reads_the_output_any_more(self):
        # As `check.sh 2>&1 | head` does: the build fails after the reader has gone. In Git Bash
        # a program that then writes to the pipe may wait forever; `tail` stands for it here.
        self.write("bin/tail", TAIL)
        env = self.prepare(
            LINUX, failure="cargo test --workspace", seconds="300", until=("closed", 1)
        )
        with subprocess.Popen(
            [BASH, "scripts/check.sh"], cwd=self.tree, env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8",
        ) as run:
            until = time.monotonic() + 60
            calls = 0
            while calls < len(BESIDE) and time.monotonic() < until:
                time.sleep(0.1)
                calls = len([line for line in self.logged() if line.startswith("started ")])
            run.stdout.close()
            with self.log.open("a", encoding="utf-8") as log:
                log.write("closed now\n")
            try:
                self.assertNotEqual(run.wait(timeout=60), 0)
            finally:
                run.kill()
        self.assertEqual(list((self.tree / "temp").iterdir()), [])
        for call in BESIDE.values():
            with self.subTest(call):
                stopped = [line for line in self.logged() if fnmatch.fnmatch(line, f"stopped {call}")]
                self.assertEqual(len(stopped), 1, self.logged())

    def test_a_step_that_has_ended_is_neither_stopped_nor_named_when_the_build_fails(self):
        status, out, _, log = self.run_script(
            LINUX, failure="cargo test --workspace", until=("ended", len(BESIDE))
        )
        self.assertEqual(status, 3)
        self.assertTrue(out.endswith("broken on purpose\n"), out)
        self.assertFalse([line for line in log if line.startswith("stopped ")], log)


if __name__ == "__main__":
    unittest.main()
