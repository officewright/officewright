#!/usr/bin/env bash
# Quality gate for every pull request. CI runs exactly this script on Linux and Windows
# (Git Bash with the MSVC environment loaded) for every pull request and in the merge
# queue, and on macOS every night (#778). It stops at the first failure; the steps that need
# no build run beside the build and the tests, and their failures show when those are done.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
	echo "check.sh: $*" >&2
	exit 1
}
step() { printf '\n==> %s\n' "$1"; }

# Steps that run beside the others: `beside NAME COMMAND [ARGUMENT]...` starts one, with its
# output kept aside, and `finish_beside` waits for all of them, prints what each wrote as a
# step of its own, those that failed last, and fails if any did. Ending early stops them, and
# names those that still ran with the last lines of each, which show where one hung.
beside_names=() beside_pids=()
beside_logs=$(mktemp -d)
beside() {
	local name=$1
	shift
	"$@" >"$beside_logs/${#beside_names[@]}" 2>&1 &
	beside_pids+=($!)
	beside_names+=("$name")
}
finish_beside() {
	local i status failed='' logs=''
	for ((i = 0; i < ${#beside_names[@]}; i++)); do
		status=0
		wait "${beside_pids[i]}" || status=$?
		if [ "$status" -eq 0 ]; then
			step "${beside_names[i]}"
			cat "$beside_logs/$i"
		else
			failed+="${failed:+, }${beside_names[i]} (exit status $status)"
			logs+=" $i"
		fi
	done
	for i in $logs; do
		step "${beside_names[i]}"
		cat "$beside_logs/$i"
	done
	beside_names=() beside_pids=()
	[ -z "$failed" ] || fail "failed: $failed"
}
stop_beside() {
	local i running
	# Nobody may read the output any more (a closed terminal, `check.sh | head`): the steps are
	# stopped all the same. The script prints every line itself, and none after one that failed:
	# in Git Bash a program that starts to write to such a pipe after another one has died of it
	# waits forever.
	trap '' PIPE
	# Only those: the number of a step that has ended may be another process's by now.
	running=$'\n'$(jobs -pr)$'\n'
	for ((i = 0; i < ${#beside_pids[@]}; i++)); do
		case $running in
		*$'\n'"${beside_pids[i]}"$'\n'*) ;;
		*) continue ;;
		esac
		{
			step "${beside_names[i]}, stopped before its end" &&
				printf '%s\n' "$(tail -n 5 "$beside_logs/$i")"
		} 2>/dev/null || true
		kill "${beside_pids[i]}" 2>/dev/null || true
	done
	wait
	rm -rf "$beside_logs" || true
}
trap stop_beside EXIT

host=$(rustc -vV | sed -n 's/^host: //p')
case $host in
*-linux-*) os=linux python=python3 ;;
*-apple-darwin) os=macos python=python3 ;;
*-windows-msvc) os=windows python=python ;;
*) fail "unsupported host $host" ;;
esac

# CORPUS_JOBS, if set, is how many documents the corpus runner lays out at once; else as
# many as the cores it may use. A machine busy with other work sets fewer, so that no
# document passes the runner's time-out for want of a core. The digits are spelled out,
# since a range such as 0-9 can match other digits in some locales.
if [ -n "${CORPUS_JOBS:-}" ]; then
	[[ $CORPUS_JOBS =~ ^[123456789][0123456789]{0,3}$ ]] ||
		fail "CORPUS_JOBS must be a whole number from 1 to 9999, not '$CORPUS_JOBS'"
	echo "check.sh: the corpus runner lays out documents $CORPUS_JOBS at a time (CORPUS_JOBS)"
fi

# Every tool is checked up front, so a fresh machine sees the whole list at once.
missing=
need() { # command, install hint
	command -v "$1" >/dev/null 2>&1 || missing="$missing  $1: $2\n"
}
need_cargo() { # cargo subcommand, install hint
	cargo "$1" --version >/dev/null 2>&1 || missing="$missing  cargo $1: $2\n"
}
need_cargo fmt "rustup component add rustfmt"
need_cargo clippy "rustup component add clippy"
need_cargo deny "cargo install --locked cargo-deny"
need_cargo machete "cargo install --locked cargo-machete"
need_cargo cinstall "cargo install --locked cargo-c"
need typos "cargo install --locked typos-cli"
need taplo "cargo install --locked taplo-cli"
need shellcheck "apt install shellcheck | brew install shellcheck | https://github.com/koalaman/shellcheck/releases"
need actionlint "https://github.com/rhysd/actionlint/releases"
need "$python" "https://www.python.org/downloads/"
case $os in
linux)
	need qpdf "apt install qpdf"
	need pdftotext "apt install poppler-utils"
	need pdffonts "apt install poppler-utils"
	need pdftoppm "apt install poppler-utils"
	need pdfinfo "apt install poppler-utils"
	need pdftohtml "apt install poppler-utils"
	need cc "apt install gcc"
	need c++ "apt install g++"
	need nm "apt install binutils"
	need readelf "apt install binutils"
	;;
macos)
	need qpdf "brew install qpdf"
	need pdftotext "brew install poppler"
	need pdffonts "brew install poppler"
	need pdftoppm "brew install poppler"
	need pdfinfo "brew install poppler"
	need pdftohtml "brew install poppler"
	need cc "xcode-select --install"
	need c++ "xcode-select --install"
	need nm "xcode-select --install"
	need otool "xcode-select --install"
	need install_name_tool "xcode-select --install"
	need codesign "xcode-select --install"
	;;
windows)
	need powershell.exe "Windows PowerShell 5.1 ships with Windows; check that C:\\Windows\\System32\\WindowsPowerShell\\v1.0 is on PATH"
	need cl "run from a Visual Studio Developer Command Prompt (vcvars64.bat)"
	need dumpbin "run from a Visual Studio Developer Command Prompt (vcvars64.bat)"
	need cygpath "run from Git Bash"
	;;
esac
if [ -n "$missing" ]; then
	printf 'check.sh: missing tools:\n%b' "$missing" >&2
	exit 1
fi

if [ "$os" = windows ]; then
	# In a Developer environment rustc runs the first link.exe on PATH, and Git Bash puts
	# its coreutils link.exe first. Point cargo at MSVC's, which sits next to cl.exe.
	linker_var=CARGO_TARGET_$(printf '%s' "$host" | tr 'a-z-' 'A-Z_')_LINKER
	export "$linker_var=$(cygpath -w "$(dirname "$(command -v cl)")/link.exe")"
fi

step "rustfmt"
cargo fmt --all --check

beside "typos" typos
beside "taplo" env RUST_LOG=warn taplo fmt --check
beside "shellcheck" shellcheck scripts/*.sh .githooks/pre-commit
beside "actionlint" actionlint
beside "committed corpus: each file at most 1 MB, tests/corpus at most 100 MB" \
	"$python" -B scripts/check-corpus-size.py
beside "committed files: no Python bytecode, no home directory paths" scripts/check-added-files.sh
beside "tests of the scripts (tests/scripts)" \
	"$python" -B -m unittest discover -s tests/scripts -v
# The committed rule documents must be what scripts/make-rule-docs.py writes.
beside "corpus tools (tests/corpus-tools)" \
	"$python" -B -m unittest discover -s tests/corpus-tools -v
# make-reference.ps1 is written for Windows PowerShell 5.1, which exists only on Windows.
if [ "$os" = windows ]; then
	beside "make-reference.ps1 without Word (Windows PowerShell)" \
		powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass \
		-File tests/corpus-tools/test_make_reference.ps1
fi

step "clippy"
cargo clippy --workspace --all-targets --all-features -- -D warnings

step "officewright-doc without its features (clippy, doc tests)"
# The crate's tests and doc examples also build without the feature pdf, as
# `cargo test -p officewright-doc` builds them (#354); clippy does not build doc examples.
cargo clippy -p officewright-doc --all-targets -- -D warnings
cargo test -p officewright-doc --doc

step "rustdoc"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features

step "tests"
cargo test --workspace --all-features

# fuzz/ is a cargo workspace of its own, so the steps above do not reach it. cargo-fuzz
# runs on Unix-like systems only; nightly.sh runs the targets.
if [ "$os" != windows ]; then
	step "fuzz targets (rustfmt, clippy)"
	cargo fmt --manifest-path fuzz/Cargo.toml --check
	cargo clippy --manifest-path fuzz/Cargo.toml --all-targets -- -D warnings
fi

step "cargo deny"
cargo deny check

step "cargo machete"
cargo machete

step "published crates leave out third-party data"
# Adobe's AFM files, the test fonts and the tests that read them are not under
# Officewright's license; see THIRD-PARTY-NOTICES.md. The test fonts live outside every crate.
packaged=$(cargo package --list --allow-dirty --quiet -p officewright-pdf)
if printf '%s\n' "$packaged" | grep -E '^(data/afm/|tests/(helvetica_afm|embedded_fonts|glyph_runs|page_memory)\.rs$)'; then
	fail "officewright-pdf would publish the files above"
fi
packaged=$(cargo package --list --allow-dirty --quiet -p officewright-font)
if printf '%s\n' "$packaged" | grep -E '^tests/(metric_compatible|third_party_fonts)\.rs$'; then
	fail "officewright-font would publish the file above"
fi
packaged=$(cargo package --list --allow-dirty --quiet -p officewright-layout)
if printf '%s\n' "$packaged" | grep -E '^(data/|tests/(shaping|fonts|symbol_table)\.rs$)'; then
	fail "officewright-layout would publish the file above"
fi
packaged=$(cargo package --list --allow-dirty --quiet -p officewright-metafile)
if printf '%s\n' "$packaged" | grep -E '^tests/files\.rs$'; then
	fail "officewright-metafile would publish the file above"
fi
packaged=$(cargo package --list --allow-dirty --quiet -p officewright-cli)
if printf '%s\n' "$packaged" | grep -E '^tests/fonts\.rs$'; then
	fail "officewright-cli would publish the file above"
fi

# The corpus runner has a time-out for each document, so nothing else runs beside it.
finish_beside

step "corpus runner over tests/corpus (against tests/corpus/baseline.json)"
# Every committed Word document opens and is rendered into PDF in a child process, with the
# fonts of tests/fonts-word/noto-truetype, tests/fonts-word/test-symbol, tests/fonts,
# tests/fonts-word/libre-barcode-128, tests/fonts-word/test-dmap,
# tests/fonts-word/test-descent and tests/fonts-word/test-subscript and none of the
# system's; a panic, hang, memory blow-up, a document that opens but cannot be rendered,
# or any change of a file's status from the baseline fails. On Linux each document with a
# Word reference is also scored, and a score that moves by more than 0.01 fails; macOS and
# Windows compare the statuses only, since rasterizing differs between poppler builds and
# Windows has no official one. An improvement is accepted by running this on Linux with
# --update-baseline, which leaves the scores that moved by less as recorded, and committing
# the baseline.
# The TrueType Noto Sans comes first: of two faces of one family and style, the font book
# takes the one added first, and the references that use Noto Sans were rendered by Word
# with that build, but for E-line-fonts (THIRD-PARTY-NOTICES.md). The symbol font of
# tests/fonts-word/test-symbol is the one installed when Word renders E-symbol-font, the
# barcode font of tests/fonts-word/libre-barcode-128 the one installed when it renders
# E-barcode-font, the DMAP font of tests/fonts-word/test-dmap the one installed when it
# renders E-dmap-font, and the subscript fonts of tests/fonts-word/test-descent and
# tests/fonts-word/test-subscript the ones installed when it renders
# E-subscript-drop-derived. The DMAP font comes after the others, so that the layout falls
# back to it only where no other face has a character, or for a family that shares its
# first word (Officewright Test Symbol); the subscript fonts come last, after it, so that
# such a family still falls back to the DMAP font, and any other text to a face before
# them, since the TrueType Noto Sans has every character they have.
rm -rf target/corpus-pdf
corpus_options=(--render target/corpus-pdf --font-dir tests/fonts-word/noto-truetype
	--font-dir tests/fonts-word/test-symbol --font-dir tests/fonts
	--font-dir tests/fonts-word/libre-barcode-128 --font-dir tests/fonts-word/test-dmap
	--font-dir tests/fonts-word/test-descent --font-dir tests/fonts-word/test-subscript)
if [ "$os" = linux ]; then
	corpus_options+=(--references tests/corpus/reference)
else
	corpus_options+=(--statuses-only)
fi
if [ -n "${CORPUS_JOBS:-}" ]; then
	corpus_options+=(--jobs "$CORPUS_JOBS")
fi
cargo run --quiet -p corpus-runner -- run --baseline tests/corpus/baseline.json \
	--expected tools/corpus-runner/expected-errors.tsv "${corpus_options[@]}" tests/corpus

step "C library (cargo cinstall)"
# The same layout the release archives ship; scripts/check-capi.sh tests it as a user would.
rm -rf target/capi
scripts/install-capi.sh target/capi --debug

step "header is up to date"
header=crates/officewright-ffi/include/officewright.h
cp target/capi/include/officewright.h "$header"
git ls-files --error-unmatch "$header" >/dev/null 2>&1 || fail "$header is not committed"
git diff --exit-code -- "$header" || fail "$header was stale and has been regenerated; commit it"

scripts/check-capi.sh target/capi

# The PDF bytes do not depend on the platform (the golden snapshot test checks them on
# every OS), and Windows has no official poppler build, so this runs on Linux and macOS.
if [ "$os" != windows ]; then
	step "PDF output (qpdf, pdftotext, pdffonts, pdfimages, pdftoppm, pdfinfo, pdftohtml)"
	cargo build -p officewright-cli
	cargo build -p officewright-pdf --example primitives --example images --example embed_report \
		--example synthetic --example links
	OW_CLI=${CARGO_TARGET_DIR:-target}/debug/officewright \
		OW_PRIMITIVES=${CARGO_TARGET_DIR:-target}/debug/examples/primitives \
		OW_SYNTHETIC=${CARGO_TARGET_DIR:-target}/debug/examples/synthetic \
		OW_LINKS=${CARGO_TARGET_DIR:-target}/debug/examples/links \
		OW_IMAGES=${CARGO_TARGET_DIR:-target}/debug/examples/images \
		OW_EMBED_REPORT=${CARGO_TARGET_DIR:-target}/debug/examples/embed_report \
		"$python" -B -m unittest discover -s tests/pdf-output -v

	step "reference font embedding and links (qpdf, pdffonts, pdftoppm)"
	# corpus-import.py embeds the fonts Word did not embed before rasterizing its PDFs, and
	# reads their links from qpdf's JSON.
	"$python" -B -m unittest discover -s tests/corpus-tools/poppler -v
fi

printf '\nAll checks passed.\n'
