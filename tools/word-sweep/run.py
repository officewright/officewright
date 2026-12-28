#!/usr/bin/env python3
"""Writes the documents of the Word sweep, and reads the numbers back from Word's PDFs.

    run.py write DIR [--family N]...        the documents and DIR/manifest.json
    run.py read PDFS TABLES [--family N]... [--held-out N]... [--no-records]
                                            TABLES/S<N>.json from the PDFs of the documents
    run.py check TABLES                     whether family 2 gives the known height of a line,
                                            and family 9, if read, the lines of family 2 again
                                            and every line in the font asked for

A table names the builds of Word that made the PDFs and lists every case, on a line of its own,
with its parameters and, unless the case is held out, what the family measures on its pages.
--held-out N shows the held-out numbers of a family; use it once, to check a rule that is already
written down. No family is used before check passes.

PDFS holds the documents' manifest.json and, beside each PDF, the record make-reference.ps1
wrote (<document>.json): a PDF whose record names another document than the manifest is
refused, and so is one without a record, unless --no-records says that the PDFs are another
program's.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib
import json
import sys
from collections import defaultdict
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import sweep  # noqa: E402

FAMILIES = (1, 2, 3, 4, 5, 6, 7, 8, 9)
# How many lines a check prints of what it found wrong.
FINDINGS = 20


def family(number: int):
    return importlib.import_module(f"family{number}")


def chosen(numbers: list[int] | None) -> list[int]:
    return sorted(set(numbers)) if numbers else list(FAMILIES)


def write(out: Path, numbers: list[int]) -> int:
    out.mkdir(parents=True, exist_ok=True)
    manifest = {"documents": {}, "cases": {}}
    for number in numbers:
        module = family(number)
        groups = module.groups()
        purpose = f"Word sweep, family {number}: {module.TITLE}"
        for items in sweep.place_cache(number, groups).values():
            for item in items:
                manifest["cases"][item.label] = {
                    "group": item.group, "held_out": item.held_out,
                    "params": dict(item.case.params)}
        for name, copy, items, options in sweep.documents(number, groups):
            data = sweep.rules.package(sweep.document(name, purpose, items, options))
            (out / f"{name}.docx").write_bytes(data)
            manifest["documents"][name] = {
                "copy": copy, "sha256": hashlib.sha256(data).hexdigest(),
                "cases": [item.label for item in items]}
        cases = sum(len(g.cases) for g in groups)
        count = sum(name.startswith(f"S{number}-") for name in manifest["documents"])
        print(f"family {number}: {cases} cases in {count} documents")
    (out / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=0, sort_keys=True) + "\n", "utf-8")
    return 0


def measure_document(job: tuple[int, str, str, list[str], dict]) -> tuple[str, dict]:
    """What the family measures for each case of one PDF, or the reason it cannot."""
    number, name, pdf, labels, params = job
    module = family(number)
    try:
        found = sweep.split_cases(sweep.read_pages(Path(pdf)))
    except (ValueError, RuntimeError) as error:
        return name, {label: {"error": str(error)} for label in labels}
    results = {}
    for label in labels:
        if label not in found:
            results[label] = {"error": "no page has the label"}
            continue
        try:
            results[label] = {"measured": module.measure(params[label], found[label])}
        except (ValueError, IndexError, KeyError) as error:
            results[label] = {"error": f"{type(error).__name__}: {error}"}
    return name, results


def table_rows(cases: dict, results: dict[str, list[tuple[str, dict]]], show: bool,
               agree=sweep.agree) -> dict:
    """A row for each case: its entry of the manifest, how many copies were measured and what
    they gave, or "errors" or "copies_differ" when they give no answer to use; agree says
    whether two copies gave the same. Unless show is set, what a case held out gave stays out
    of the row, numbers and the texts of errors, which can quote them."""
    rows = {}
    for label, found in sorted(results.items()):
        row = dict(cases[label])
        hidden = row["held_out"] and not show
        good = [(name, result["measured"]) for name, result in found if "measured" in result]
        bad = [name if hidden else f"{name}: {result['error']}"
               for name, result in found if "error" in result]
        row["copies"] = len(good)
        if any(not agree(good[0][1], other) for _, other in good[1:]):
            row["copies_differ"] = True if hidden else dict(good)
        if bad:
            row["errors"] = bad
        elif good and "copies_differ" not in row:
            row["measured"] = "held out" if hidden else good[0][1]
        rows[label] = row
    return rows


def not_of_the_manifest(pdf: Path, sha256: str) -> tuple[str, str]:
    """Why a PDF cannot be taken for the manifest's document, by the record beside it, empty
    when it can; and the build of Word the record names."""
    try:
        record = json.loads(pdf.with_suffix(".json").read_text("utf-8-sig"))
        rendered = record["sha256"]
    except FileNotFoundError:
        return "the PDF has no record beside it", ""
    except (ValueError, KeyError, TypeError):
        return "the record beside the PDF cannot be read", ""
    if rendered != sha256:
        return "the PDF was made from another document than the manifest's", ""
    return "", str(record.get("word_build") or "not recorded")


def table_text(table: dict) -> str:
    """A table as JSON with each case on a line of its own, so that a table of 1,500 cases is
    small enough for the corpus and a change of one case is a change of one line."""
    def line(value: object) -> str:
        return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))

    head = {key: value for key, value in table.items() if key != "cases"}
    cases = ",\n".join(f"{line(label)}:{line(row)}"
                       for label, row in sorted(table["cases"].items()))
    return f'{line(head)[:-1]},"cases":{{\n{cases}\n}}}}\n'


def read(pdfs: Path, tables: Path, numbers: list[int], shown: set[int],
         records: bool = True) -> int:
    path = pdfs / "manifest.json"
    if not path.exists():
        print("run.py: the folder of PDFs needs the manifest.json of its documents",
              file=sys.stderr)
        return 2
    manifest = json.loads(path.read_text("utf-8"))
    absent = [n for n in numbers
              if not any(name.startswith(f"S{n}-") for name in manifest["documents"])]
    if absent:
        print(f"run.py: the manifest has no document of family {', '.join(map(str, absent))}",
              file=sys.stderr)
        return 2
    tables.mkdir(parents=True, exist_ok=True)
    failed = 0
    for number in numbers:
        prefix = f"S{number}-"
        cases = {k: v for k, v in manifest["cases"].items() if k.startswith(prefix)}
        by_case: dict[str, list[tuple[str, dict]]] = {label: [] for label in cases}
        jobs, missing, builds = [], [], set()
        for name, entry in manifest["documents"].items():
            if not name.startswith(prefix):
                continue
            pdf = pdfs / f"{name}.pdf"
            if not pdf.exists():
                missing.append(name)
                continue
            why, build = not_of_the_manifest(pdf, entry["sha256"]) if records else ("", "")
            if why:
                for label in entry["cases"]:
                    by_case[label].append((name, {"error": why}))
                continue
            builds.update({build} - {""})
            jobs.append((number, name, str(pdf), entry["cases"],
                         {label: cases[label]["params"] for label in entry["cases"]}))
        with ProcessPoolExecutor(max_workers=8) as pool:
            for name, results in pool.map(measure_document, jobs):
                for label, result in results.items():
                    by_case[label].append((name, result))
        rows = table_rows(cases, by_case, number in shown,
                          getattr(family(number), "agree", sweep.agree))
        errors = [label for label, row in rows.items() if "errors" in row]
        unequal = [label for label, row in rows.items() if "copies_differ" in row]
        table = {"family": number, "word_builds": sorted(builds), "missing_documents": missing,
                 "cases": rows}
        (tables / f"S{number}.json").write_text(table_text(table), "utf-8")
        failed += len(errors) + len(unequal) + len(missing)
        print(f"family {number}: {len(rows)} cases, {len(errors)} with an error "
              f"{errors[:3]}, {len(unequal)} whose copies differ {unequal[:3]}, "
              f"{len(missing)} documents missing {missing[:3]}")
    return 1 if failed else 0


def findings(wrong: list[str]) -> list[str]:
    """The lines to print of what a check found wrong, each a case's label and its fault: one line
    for all the cases with the same fault, under the label of the first, so that in a check of
    fonts one that many cases miss does not crowd out the others. Past FINDINGS lines, the last
    says how many cases the others would hold."""
    faults: dict[str, list[str]] = defaultdict(list)
    for finding in wrong:
        label, _, fault = finding.partition(": ")
        faults[fault].append(label)
    lines = []
    for fault, labels in list(faults.items())[:FINDINGS]:
        more = f" and {len(labels) - 1} more" if len(labels) > 1 else ""
        lines.append(f"{labels[0]}{more}: {fault}")
    left = sum(len(labels) for labels in list(faults.values())[FINDINGS:])
    return lines + ([f"cases not listed: {left}"] if left else [])


def check(tables: Path) -> int:
    known = json.loads((tables / "S2.json").read_text("utf-8"))["cases"]
    checks = [("the known height of a line", *family(2).check(known))]
    if (tables / "S9.json").exists():
        rows = json.loads((tables / "S9.json").read_text("utf-8"))["cases"]
        checks += family(9).check(rows, known)
    for what, count, wrong in checks:
        print("\n".join([*findings(wrong),
                         f"{what}: {count - len(wrong)} of {count} cases shown agree"]))
    return 1 if any(wrong or not count for _, count, wrong in checks) else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    writing = commands.add_parser("write")
    writing.add_argument("out", type=Path)
    reading = commands.add_parser("read")
    reading.add_argument("pdfs", type=Path)
    reading.add_argument("tables", type=Path)
    reading.add_argument("--held-out", type=int, action="append", default=[], choices=FAMILIES)
    reading.add_argument("--no-records", action="store_true")
    checking = commands.add_parser("check")
    checking.add_argument("tables", type=Path)
    for command in (writing, reading):
        command.add_argument("--family", type=int, action="append", choices=FAMILIES)
    args = parser.parse_args()
    if args.command == "check":
        return check(args.tables)
    if args.command == "write":
        return write(args.out, chosen(args.family))
    return read(args.pdfs, args.tables, chosen(args.family), set(args.held_out),
                not args.no_records)


if __name__ == "__main__":
    sys.exit(main())
