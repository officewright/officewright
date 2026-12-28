#!/usr/bin/env python3
"""Imports reference renders made by scripts/windows/make-reference.ps1 into tests/corpus/.

    corpus-import.py RESULTS_DIR --group word-rules [--font-dir DIR]... [--dry-run]
                     [--allow-locale]

RESULTS_DIR is the -OutputDir of make-reference.ps1 (for example /mnt/c/officewright-ref/out
under WSL). For every <name>.json there the script checks that

  - Word rendered the document and found no personal data in its output;
  - the input is the committed tests/corpus/<group>/<name>.docx, byte for byte;
  - the PDF and the re-saved DOCX are the files the JSON describes;
  - neither file names a person, a company or a user profile path in its metadata
    (a second check, independent of the one on Windows);
  - the re-saved copy names no language and no number format the input did not have
    (they would say where Word ran), unless --allow-locale accepts them;
  - the re-saved copy holds no font but the OFL test fonts that THIRD-PARTY-NOTICES.md names
    with their SHA-256 (#145), as far as two checks find: it names no part twice (its entry
    names read as OPC compares part names, part_key), and every font part (under
    word/fonts/, of a font content type, or the target of a font relationship or of any
    relationship of a font table) is reached by a font table entry and is such a font
    de-obfuscated with the entry's key or as stored, a font table being what a fontTable
    relationship leads to, whatever its name, and its entries' embedding elements read at
    any depth (embedded_fonts); besides, every entry, every entry of a package nested in it
    and such a package's own bytes are checked by what they hold, whatever names them, and
    what holds_font takes for a font, within the limits it names, must have the length and
    the bytes after the first 32 of such a font (foreign_fonts); a copy refused only for
    fonts Word embedded again from such fonts, renamed as Word renames them and otherwise
    byte for byte the same (word_reembedded_fonts), still gives the reference, but is not
    committed;
  - Word kept the compatibility mode of the input, and pdfinfo and pdftotext count the pages
    Word counted.

The PDF itself is not committed: it holds subsets of the fonts Word used, Microsoft's among
them. It stays with the maintainer, and its SHA-256 goes into SOURCES.md. Into
tests/corpus/reference/<group>/<name>/ go instead

  - page-001.png, ...: every page rasterized by pdftoppm at 110 dpi in 8-bit grey, the
    resolution and colour model the SSIM comparison uses;
  - geometry.json: page sizes and the position of every line and word (pdftotext
    -bbox-layout, in points from the top left of the page), the page count, Word's own page
    breaks (the w:lastRenderedPageBreak marks of the re-saved copy, without those Word repeats
    in the later cells of a table row or, as the reference's pages show, at the start of the
    next row), the fonts the PDF references without embedding them, and what Word changed
    when it saved the copy: the w:compat settings it dropped and added, the style and
    numbering properties it dropped, added and changed, the paragraphs whose style it
    changed, and the PDF's link annotations and named destinations (qpdf --json): each
    link's page, rectangle and quadrilaterals in the same points (from the top left of the
    MediaBox, as pdftotext measures; a turned page is refused) and its target (a URI, with
    a file: URI or a local path recorded as file: alone, a destination, or the kind of its
    action), each named destination's page and place; every value on a line of its own,
    without indentation (geometry_text);
  - formatting.json, from make-reference.ps1 format 3 on: the formatting Word computes for
    every paragraph of every story, with its runs of formatting when Word gave them, and the
    body paragraphs' style ids and names taken from the re-saved copy.

Word does not embed every font (Times New Roman and Arial, for example), and poppler would
draw those with substitutes of its own. So before rasterizing, the script embeds the font
Word used into a temporary copy of the PDF: the face in a --font-dir folder whose PostScript
name is the PDF's font name (under WSL, /mnt/c/Windows/Fonts and the user font folder
/mnt/c/Users/<name>/AppData/Local/Microsoft/Windows/Fonts). Helvetica and Helvetica,Bold,
which no Windows font is named, are drawn with the faces Windows substitutes for them,
ArialMT and Arial-BoldMT (SUBSTITUTES). Only the glyph shapes come from that file; the
positions stay those of the PDF. SOURCES.md and geometry.json name each such font with its
version and SHA-256, never with its path. The script cannot tell which build of a font Word
had (#224): if a font was replaced after Word's render, pass a folder with the file Word
used instead.

The re-saved DOCX goes to tests/corpus/resaved/<group>/<name>.docx (but for a copy that is not
committed, whose SHA-256 the row gives), and the document's row to the "Reference renders"
table of tests/corpus/SOURCES.md. Nothing is written unless every document passes. Needs
pdfinfo, pdffonts, pdftoppm and pdftotext (poppler-utils) of poppler 26 (POPPLER_MAJOR) and
qpdf 11 or later, which reads every PDF's links and embeds the fonts a PDF does not embed.
"""

from __future__ import annotations

import argparse
import base64
import difflib
import hashlib
import io
import json
import posixpath
import re
import shutil
import signal
import struct
import subprocess
import sys
import string
import tempfile
import unicodedata
import urllib.parse
import zipfile
import zlib
from dataclasses import dataclass
from pathlib import Path
from typing import Callable
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parent.parent
CORPUS = ROOT / "tests" / "corpus"

# Raster resolution, as CLAUDE.md prescribes for the SSIM comparison.
RASTER_DPI = 110

# The geometry.json format this script writes.
GEOMETRY_FORMAT = 1

XHTML = "{http://www.w3.org/1999/xhtml}"

# The make-reference.ps1 output formats this script reads: 3 adds the formatting export.
SCRIPT_VERSIONS = (2, 3)

# The formatting.json this script writes, and its size limit (a corpus file stays under
# 1 MB; runs are left out of a document that would not fit).
FORMATTING_FORMAT = 1
MAX_FORMATTING_BYTES = 900_000

# The printer references are made with. Another printer is noted without its name, which
# can say where the machine is (a network printer).
REFERENCE_PRINTER = "Microsoft Print to PDF"

# Metadata values our own documents carry; anything else in a name field is refused.
ALLOWED_NAMES = {"", "Officewright"}

# A path into a user profile: C:\Users\<name>, /Users/<name>, file:///C:/Users/<name>/...
PROFILE_PATH = re.compile(rb"(?i)(\\|/)(users|documents and settings)(\\|/)")

REFERENCE_HEADER = "| File | Rendered from | Application and version | Date | Notes |"

W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
WORD_URI = "http://schemas.microsoft.com/office/word"

# Embedded fonts (ECMA-376 Part 1, §17.8): the elements of a font table entry that embed its
# faces, the relationship types of their parts (Transitional and Strict), and ST_Guid, the
# type of w:fontKey. A re-saved copy may embed only the OFL test fonts that the notices name
# with their SHA-256 (ofl_test_fonts).
FONT_FACES = ("embedRegular", "embedBold", "embedItalic", "embedBoldItalic")
FONT_RELATIONSHIPS = (
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/font",
    "http://purl.oclc.org/ooxml/officeDocument/relationships/font",
)
FONT_TABLE_RELATIONSHIPS = (
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable",
    "http://purl.oclc.org/ooxml/officeDocument/relationships/fontTable",
)
GUID = re.compile(r"\{[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}\}")
OFL_NOTICE = "License: SIL Open Font License 1.1"
NOTICED_FONT = re.compile(
    r"`(tests/fonts(?:-word)?/[^`]+\.(?:ttf|otf|ttc))` \(SHA-256 `([0-9a-f]{64})`\)"
)

# Values written into the Markdown table: nothing that could break a row.
VERSION = re.compile(r"^[0-9][0-9.]*$")
DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
WORD = re.compile(r"^[0-9A-Za-z]*$")
FONT = re.compile(r"^[^|\x00-\x1f]{1,64}$")
FONT_VERSION = re.compile(r"^[^|\x00-\x1f]{0,64}$")
PRINTER = re.compile(r"^[^|\x00-\x1f]{0,256}$")

REQUIRED = {
    "script_version": int,
    "file": str,
    "sha256": str,
    "resaved_file": str,
    "resaved_sha256": str,
    "pdf_file": str,
    "pdf_sha256": str,
    "status": str,
    "pages": int,
    "compatibility_mode": int,
    "fonts": list,
    "fonts_missing": list,
    "privacy_findings": list,
    "word_version": str,
    "word_build": str,
    "printer": str,
    "default_printer": str,
    "windows_version": str,
    "rendered": str,
}


class Refused(Exception):
    """A result that must not enter the corpus; the message says why."""


@dataclass(frozen=True)
class Tools:
    """The poppler tools, replaceable in tests."""

    info: Callable[[Path], str]
    xmp: Callable[[Path], str]
    fonts: Callable[[Path], str]
    # Writes one PGM file per page into the directory and returns them in page order.
    raster: Callable[[Path, Path], list[Path]]
    # pdftotext -bbox-layout output.
    bbox: Callable[[Path], str]
    # The poppler version, for the provenance notes.
    version: Callable[[], str]
    # qpdf --json=2: the PDF's objects.
    objects: Callable[[Path], str]
    # qpdf --update-from-json: writes the PDF (first path) with the update (second) applied
    # to a new file (third).
    update: Callable[[Path, Path, Path], None]


def failure(status: int, stderr: bytes) -> str:
    """How a tool failed, from its status (subprocess gives a signal that killed it as a
    negative one) and what it printed, if anything."""
    ended = f"failed with exit status {status}"
    if status < 0:
        try:
            ended = f"was killed by {signal.Signals(-status).name}"
        except ValueError:
            ended = f"was killed by signal {-status}"
    printed = stderr.decode(errors="replace").strip()
    return f"{ended}: {printed}" if printed else ended


def run_tool(*args: str) -> str:
    try:
        done = subprocess.run(args, check=True, capture_output=True)
    except FileNotFoundError as error:
        package = "qpdf" if args[0] == "qpdf" else "poppler-utils"
        raise Refused(f"{args[0]} is not installed (apt install {package})") from error
    except subprocess.CalledProcessError as error:
        raise Refused(f"{' '.join(args)} {failure(error.returncode, error.stderr)}") from error
    return done.stdout.decode("utf-8", errors="replace")


def in_page_order(pages: list[Path]) -> list[Path]:
    """pdftoppm's page-N.pgm files by page number (it pads N to the page count's width)."""
    return sorted(pages, key=lambda path: int(path.stem.rsplit("-", 1)[1]))


def poppler_raster(pdf: Path, directory: Path) -> list[Path]:
    run_tool("pdftoppm", "-r", str(RASTER_DPI), "-gray", str(pdf), str(directory / "page"))
    return in_page_order(list(directory.glob("page-*.pgm")))


def qpdf_update(pdf: Path, update: Path, copy: Path) -> None:
    run_tool("qpdf", str(pdf), str(copy), f"--update-from-json={update}")


# The major version of poppler that reads references: that of the pdftotext with which CI's
# corpus runner reads our PDFs. pdftotext 24.02 groups letters drawn over each other into other
# words and lines than 26 does, so a reference read with another major version would differ
# from our PDF where the two PDFs do not (#571).
POPPLER_MAJOR = 26


def tool_version(tool: str) -> str:
    """The version a poppler tool prints, or "unknown"; refused when the tool does not run."""
    try:
        done = subprocess.run([tool, "-v"], capture_output=True, check=False)
    except FileNotFoundError as error:
        raise Refused(f"{tool} is not installed (apt install poppler-utils)") from error
    except OSError as error:
        raise Refused(f"{tool} cannot be started: {error.strerror}") from error
    match = re.search(r"version ([0-9.]+)", done.stderr.decode(errors="replace"))
    if match:
        return match.group(1)
    # A tool that lacks a shared library, for example, ends before it prints its version.
    if done.returncode != 0:
        raise Refused(f"{tool} -v {failure(done.returncode, done.stderr)}")
    return "unknown"


def poppler_version() -> str:
    """The version of the poppler tools: SOURCES.md and geometry.json name one for the text
    and the rasters, so pdftotext and pdftoppm must be of the same."""
    text, raster = tool_version("pdftotext"), tool_version("pdftoppm")
    if text != raster:
        raise Refused(f"pdftotext is of poppler {text}, but pdftoppm of poppler {raster}")
    return text


def check_poppler(version: str) -> None:
    """Refuses a poppler of another major version than references are read with."""
    if version.split(".")[0] != str(POPPLER_MAJOR):
        raise Refused(
            f"references are read with poppler {POPPLER_MAJOR}, the version CI reads our PDFs "
            f"with, not with {version}"
        )


TOOLS = Tools(
    info=lambda path: run_tool("pdfinfo", str(path)),
    xmp=lambda path: run_tool("pdfinfo", "-meta", str(path)),
    fonts=lambda path: run_tool("pdffonts", str(path)),
    raster=poppler_raster,
    bbox=lambda path: run_tool("pdftotext", "-bbox-layout", str(path), "-"),
    version=poppler_version,
    objects=lambda path: run_tool("qpdf", "--json=2", str(path)),
    update=qpdf_update,
)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load_record(path: Path) -> dict:
    """The JSON of one document, with its fields checked."""
    try:
        # PowerShell may write a byte order mark.
        record = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as error:
        raise Refused(f"{path.name}: cannot read it: {error}") from error
    if not isinstance(record, dict):
        raise Refused(f"{path.name}: not a JSON object")
    for key, kind in REQUIRED.items():
        value = record.get(key)
        # ConvertTo-Json in Windows PowerShell 5.1 writes a one-element array as its element.
        if kind is list and isinstance(value, str):
            value = record[key] = [value]
        if kind is list and value is None:
            value = record[key] = []
        if not isinstance(value, kind) or isinstance(value, bool):
            raise Refused(f"{path.name}: field {key} is missing or not a {kind.__name__}")
    if record["script_version"] not in SCRIPT_VERSIONS:
        raise Refused(
            f"{path.name}: written by make-reference.ps1 format {record['script_version']}, "
            f"this script reads formats {', '.join(map(str, SCRIPT_VERSIONS))}"
        )
    if record["script_version"] >= 3:
        for key, kind in (
            ("formatting_file", str),
            ("formatting_sha256", str),
            ("formatting_paragraphs", int),
            ("formatting_runs", bool),
            ("formatting_complete", bool),
        ):
            value = record.get(key)
            if not isinstance(value, kind) or (kind is int and isinstance(value, bool)):
                raise Refused(f"{path.name}: field {key} is missing or not a {kind.__name__}")
    if record["status"] != "rendered":
        detail = record.get("error") or ", ".join(record["privacy_findings"])
        raise Refused(f"{record['file']}: status {record['status']}: {detail}")
    if record["privacy_findings"]:
        findings = ", ".join(record["privacy_findings"])
        raise Refused(f"{record['file']}: personal data: {findings}")
    file = record["file"]
    if re.search(r"[\\/:]", file) or not file.endswith(".docx") or file == ".docx":
        raise Refused(f"{path.name}: file must be the name of a .docx file, not {file!r}")
    stem = file[: -len(".docx")]
    names = [("pdf_file", f"{stem}.pdf"), ("resaved_file", f"{stem}.resaved.docx")]
    if record["script_version"] >= 3:
        names.append(("formatting_file", f"{stem}.formatting.json"))
    for key, expected in names:
        if record[key] != expected:
            raise Refused(f"{path.name}: {key} must be {expected!r}, not {record[key]!r}")
    checks = [
        ("word_version", VERSION),
        ("word_build", VERSION),
        ("windows_version", VERSION),
        ("rendered", DATE),
    ]
    for key, pattern in checks:
        if not pattern.match(record[key]):
            raise Refused(f"{path.name}: {key} {record[key]!r} is not in the expected form")
    for key in ("printer", "default_printer"):
        if not PRINTER.match(record[key]):
            raise Refused(f"{path.name}: {key} is not a printer name")
    if not WORD.match(str(record.get("windows_display_version") or "")):
        raise Refused(f"{path.name}: windows_display_version is not in the expected form")
    for font in record["fonts_missing"]:
        if not isinstance(font, str) or not FONT.match(font):
            raise Refused(f"{path.name}: fonts_missing holds {font!r}, which is not a font name")
    return record


def local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def docx_privacy_problems(path: Path) -> list[str]:
    """Personal data in a DOCX package: names in the document properties, profile paths."""
    problems = []
    with zipfile.ZipFile(path) as archive:
        for info in archive.infolist():
            data = archive.read(info)
            if PROFILE_PATH.search(data):
                problems.append(f"{info.filename} contains a user profile path")
            if info.filename in ("docProps/core.xml", "docProps/app.xml"):
                try:
                    root = ElementTree.fromstring(data)
                except ElementTree.ParseError as error:
                    problems.append(f"{info.filename} is not well-formed: {error}")
                    continue
                for element in root:
                    name = local_name(element.tag)
                    value = (element.text or "").strip()
                    if name in ("creator", "lastModifiedBy") and value not in ALLOWED_NAMES:
                        problems.append(f"{info.filename}: {name} is {value!r}")
                    if name in ("Company", "Manager") and value:
                        problems.append(f"{info.filename}: {name} is {value!r}")
    return problems


ASCII_LOWER = str.maketrans(string.ascii_uppercase, string.ascii_lowercase)


def part_key(name: str) -> str:
    """An entry name as OPC compares part names (ECMA-376 Part 2), and as a lenient reader
    (officewright-opc, ZIP tools on Windows) reads it: percent-decoded, a backslash read as a
    slash, without a leading slash, and without regard to ASCII case. Two entries with one
    key are one part to such a reader."""
    decoded = urllib.parse.unquote(name.replace("\\", "/")).replace("\\", "/")
    return decoded.lstrip("/").translate(ASCII_LOWER)


def read_parts(path: Path) -> dict[str, bytes]:
    """The parts of a package by name. A package whose ZIP names a part twice, the names
    compared as part_key() compares them, is refused (ValueError): only one of the entries
    would be checked, while the file is committed with both."""
    parts: dict[str, bytes] = {}
    seen: dict[str, str] = {}
    with zipfile.ZipFile(path) as archive:
        for info in archive.infolist():
            name = info.filename
            first = seen.get(part_key(name))
            if first is not None:
                also = "" if first == name else f", also as {name}"
                raise ValueError(f"{path.name} names the entry {first} twice{also}")
            seen[part_key(name)] = name
            parts[name] = archive.read(info)
    return parts


def settings_root(parts: dict[str, bytes]) -> ElementTree.Element | None:
    data = parts.get("word/settings.xml")
    return ElementTree.fromstring(data) if data else None


def compatibility_mode(parts: dict[str, bytes]) -> int:
    """The compatibility mode a package asks for, as Word reads it; 12 when it names none
    ([MS-DOCX] 2.3.5). Word takes a value written with white space around its digits as no
    setting: given word-rules/E-whitespace-compat, whose value is " 15 ", Word 16.0.17932
    reported mode 12 and wrote w:val="12" into its re-saved copy (#243). Any other value that
    is not digits raises ValueError."""
    root = settings_root(parts)
    if root is not None:
        for setting in root.iter(f"{W}compatSetting"):
            if (
                setting.get(f"{W}name") == "compatibilityMode"
                and setting.get(f"{W}uri") == WORD_URI
            ):
                value = setting.get(f"{W}val", "12")
                if re.fullmatch(r"[0-9]+", value):
                    return int(value)
                if re.fullmatch(r"[ \t\r\n]*[0-9]+[ \t\r\n]*", value):
                    return 12
                raise ValueError(f"compatibilityMode {value!r} is not a number")
    return 12


def compat_flags(parts: dict[str, bytes]) -> set[str]:
    """What w:compat sets: legacy flags by name, compatSetting elements as name=value."""
    root = settings_root(parts)
    compat = root.find(f"{W}compat") if root is not None else None
    if compat is None:
        return set()
    flags = set()
    for element in compat:
        name = local_name(element.tag)
        value = element.get(f"{W}val", "true")
        if name == "compatSetting":
            flags.add(f"{element.get(f'{W}name', '')}={value}")
        elif value not in ("0", "false", "off"):
            flags.add(name)
    return flags


# Children of a style that say how Word's user interface shows it, not how it formats: Word
# adds and drops them freely when it saves, so they are left out of the comparison (#297).
STYLE_UI = {
    "name", "aliases", "uiPriority", "semiHidden", "unhideWhenUsed", "qFormat", "locked",
    "rsid", "autoRedefine", "personal", "personalCompose", "personalReply",
}

# Children of a list definition that name it rather than format it: its identity (which Word
# keeps while it renumbers the definitions), the template it came from, and its name.
NUMBERING_IDENTITY = {"nsid", "tmpl", "name"}

# Attributes of a list level that only Word's user interface reads.
LEVEL_UI_ATTRIBUTES = {"tplc", "tentative"}

# Elements that repeat among their siblings, and the attribute that tells them apart: the
# path names it, so that two of them never fold into one entry.
IDENTIFIED_BY = {"tblStylePr": "type", "lvl": "ilvl", "lvlOverride": "ilvl", "tab": "pos"}

# Elements that only hold others: empty, they set nothing.
CONTAINERS = {
    "pPr", "rPr", "tblPr", "trPr", "tcPr", "pPrDefault", "rPrDefault", "tblStylePr", "tabs",
    "pBdr", "tblBorders", "tcBorders", "tblCellMar", "tcMar", "numPr", "lvl", "lvlOverride",
}

# A property: who sets it (a style id, "docDefaults", "abstractNum 3", "num 2"), the path of
# its element below that owner, and the attribute, or None for an element that sets something
# by being there (<w:b/>, a style's w:default).
Property = tuple[str, str, "str | None"]


def property_values(
    element: ElementTree.Element, owner: str, skipped: set[str] = STYLE_UI, path: str = ""
) -> dict[Property, str]:
    """Every property set below a properties element: each WordprocessingML attribute of each
    element by itself, so that what Word keeps of an element is not reported with what it
    drops, and an element with no attribute by its presence (empty containers set nothing).
    A repeated element's path names the attribute that tells it apart
    (tblStylePr[type=firstRow], lvlOverride[ilvl=1]); one that has none is numbered.
    Attributes in other namespaces are not read, so an element of another namespace counts by
    its presence alone: a change of w14:ligatures' w14:val is not seen."""
    out: dict[Property, str] = {}
    children = [child for child in element if local_name(child.tag) not in skipped]
    segments = []
    for child in children:
        name = local_name(child.tag)
        key = IDENTIFIED_BY.get(name)
        ident = child.get(f"{W}{key}") if key else None
        segments.append(f"{name}[{key}={ident}]" if ident is not None else name)
    for index, (child, segment) in enumerate(zip(children, segments)):
        if segments.count(segment) > 1:
            segment = f"{segment}#{segments[:index].count(segment) + 1}"
        here = f"{path}/{segment}" if path else segment
        name = local_name(child.tag)
        ignored = {IDENTIFIED_BY.get(name)} | (LEVEL_UI_ATTRIBUTES if name == "lvl" else set())
        attributes = {
            local_name(attribute): value
            for attribute, value in child.attrib.items()
            if attribute.startswith(W) and local_name(attribute) not in ignored
        }
        for attribute, value in attributes.items():
            out[(owner, here, attribute)] = value
        if len(child):
            out.update(property_values(child, owner, skipped, here))
        elif not attributes and name not in CONTAINERS:
            out[(owner, here, None)] = ""
    return out


def style_values(parts: dict[str, bytes]) -> dict[Property, str]:
    """What styles.xml sets, owned by "docDefaults" or by the style's id; a style marked
    default has the property (id, "default", None)."""
    data = document_part(parts, "styles")
    if not data:
        return {}
    root = ElementTree.fromstring(data)
    out: dict[Property, str] = {}
    defaults = root.find(f"{W}docDefaults")
    if defaults is not None:
        out.update(property_values(defaults, "docDefaults"))
    for style in root.iter(f"{W}style"):
        style_id = style.get(f"{W}styleId", "")
        if style.get(f"{W}default") in ("1", "true", "on"):
            out[(style_id, "default", None)] = ""
        out.update(property_values(style, style_id))
    return out


def style_ids(parts: dict[str, bytes]) -> set[str]:
    """The ids of the styles styles.xml defines."""
    data = document_part(parts, "styles")
    if not data:
        return set()
    return {style.get(f"{W}styleId", "") for style in ElementTree.fromstring(data).iter(f"{W}style")}


def numbering_root(parts: dict[str, bytes]) -> ElementTree.Element | None:
    data = document_part(parts, "numbering")
    return ElementTree.fromstring(data) if data else None


def numbering_ids(
    original: ElementTree.Element | None, resaved: ElementTree.Element | None
) -> tuple[dict[str, str], dict[str, str], dict[str, tuple[list[str], list[str]]]]:
    """How the re-saved copy's list definitions and instances map onto the input's: Word
    numbers the definitions (w:abstractNumId) and sometimes the instances (w:numId) again when
    it saves, so they are matched by what stays. A definition by its w:nsid, else through the
    instances that use it, else by its id. The instances of a definition in the order of their
    ids when the copy has as many (so by id when it kept them), since Word keeps that order
    when it numbers them again (contract-zh: 1, 2, 3, 4, 6 became 1 to 5). When it has another
    number of them, nothing tells which is which (a dropped, an added or a changed one), so
    they are not paired, and the third result names those definitions, with their instances
    in the input and in the copy. A list with instances on one side only is not counted: the
    input's are dropped, and the copy's, like those of a list the input lacks, are paired by
    their ids with an instance of the input whose list the copy kept none of, the one guess
    left. Copy id -> input id; an id left out has no counterpart."""
    if original is None or resaved is None:
        return {}, {}, {}

    def definitions(root: ElementTree.Element) -> dict[str, str | None]:
        out = {}
        for definition in root.iter(f"{W}abstractNum"):
            nsid = definition.find(f"{W}nsid")
            out[definition.get(f"{W}abstractNumId", "")] = (
                nsid.get(f"{W}val", "").upper() if nsid is not None else None
            )
        return out

    def instances(root: ElementTree.Element) -> dict[str, str]:
        """Instance id -> definition id, in the order of numbering.xml."""
        out = {}
        for instance in root.iter(f"{W}num"):
            used = instance.find(f"{W}abstractNumId")
            out[instance.get(f"{W}numId", "")] = used.get(f"{W}val", "") if used is not None else ""
        return out

    before, after = definitions(original), definitions(resaved)
    uses_before, uses_after = instances(original), instances(resaved)
    abstract: dict[str, str] = {}
    for copy_id, nsid in after.items():
        same = [i for i, n in before.items() if nsid is not None and n == nsid]
        if len(same) == 1:
            abstract[copy_id] = same[0]
    for num, copy_id in uses_after.items():
        if copy_id not in abstract and num in uses_before and uses_before[num] not in abstract.values():
            abstract[copy_id] = uses_before[num]
    for copy_id in after:
        if copy_id not in abstract and copy_id in before and copy_id not in abstract.values():
            abstract[copy_id] = copy_id
    num: dict[str, str] = {}
    unpaired: dict[str, tuple[list[str], list[str]]] = {}
    for wanted in dict.fromkeys(abstract.get(i) for i in uses_after.values()):
        if wanted is None:
            continue
        # In the order of their ids, which is the order Word numbers them again in.
        copies = sorted((n for n, i in uses_after.items() if abstract.get(i) == wanted),
                        key=id_order)
        inputs = sorted((n for n, i in uses_before.items() if i == wanted), key=id_order)
        if len(copies) == len(inputs):
            num.update(zip(copies, inputs))
        elif inputs:
            unpaired[wanted] = (inputs, copies)
    for copy_num, copy_def in uses_after.items():
        if (copy_num not in num and abstract.get(copy_def) not in unpaired
                and copy_num in uses_before and uses_before[copy_num] not in unpaired
                and copy_num not in num.values()):
            num[copy_num] = copy_num
    return abstract, num, unpaired


def id_order(number: str) -> tuple[int, int | str]:
    """A list id as a number where it is one, so that 10 comes after 9."""
    return (0, int(number)) if number.isdecimal() else (1, number)


def copy_id(ids: dict[str, str] | None, number: str) -> str:
    """The input's id for a copy's id; one with no counterpart is named as the copy's, so that
    it cannot fall together with an input id another copy id was mapped onto."""
    if ids is None:
        return number
    return ids.get(number, f"copy {number}")


def numbering_values(
    root: ElementTree.Element | None, abstract: dict[str, str] | None = None,
    num: dict[str, str] | None = None,
) -> dict[Property, str]:
    """What numbering.xml sets, owned by "abstractNum N" (its type and links), "abstractNum N
    level L" and "num N" (the definition it uses and its overrides). For the re-saved copy,
    abstract and num map its ids onto the input's (numbering_ids), and an id with no
    counterpart becomes "copy N"; for the input they are None."""
    if root is None:
        return {}
    out: dict[Property, str] = {}
    for definition in root.iter(f"{W}abstractNum"):
        number = definition.get(f"{W}abstractNumId", "")
        owner = f"abstractNum {copy_id(abstract, number)}"
        out.update(property_values(definition, owner, NUMBERING_IDENTITY | {"lvl"}))
        for level in definition.findall(f"{W}lvl"):
            ilvl = level.get(f"{W}ilvl", "")
            out.update(property_values(level, f"{owner} level {ilvl}"))
    for instance in root.iter(f"{W}num"):
        number = instance.get(f"{W}numId", "")
        for key, value in property_values(instance, f"num {copy_id(num, number)}").items():
            if key[1:] == ("abstractNumId", "val"):
                value = copy_id(abstract, value)
            out[key] = value
    return out


def property_changes(
    before: dict[Property, str], after: dict[Property, str], owners: set[str]
) -> list[str]:
    """What the copy dropped ("- "), added ("+ ") and changed ("~ ", old -> new) of before's
    properties; additions only to owners the input had, since a style or list Word adds whole
    is not one the document used."""

    def entry(key: Property, value: str) -> str:
        owner, path, attribute = key
        return f"{owner}: {path}" + (f" {attribute}={value}" if attribute is not None else "")

    out = []
    for key in sorted(before.keys() | after.keys(), key=lambda k: (k[0], k[1], k[2] or "")):
        if key not in after:
            out.append(f"- {entry(key, before[key])}")
        elif key not in before:
            if key[0] in owners:
                out.append(f"+ {entry(key, after[key])}")
        elif before[key] != after[key]:
            out.append(f"~ {entry(key, before[key])} -> {after[key]}")
    return out


def style_changes(original: dict[str, bytes], resaved: dict[str, bytes]) -> list[str]:
    """property_changes over styles.xml, with the copy's list instances in w:numPr mapped
    onto the input's; additions to docDefaults (which every document has) and to the styles
    the input defines."""
    before_root, after_root = numbering_root(original), numbering_root(resaved)
    _, num, unpaired = numbering_ids(before_root, after_root)
    # A style that names an instance of a definition whose instances are not paired names
    # one of them on both sides: that is no change found.
    unpaired_pairs = {(i, c) for inputs, copies in unpaired.values() for i in inputs for c in copies}
    before_values = style_values(original)
    # Only ids an instance of the copy or of the input has are mapped: w:numId 0 means no
    # list, an id no instance has on either side names nothing, and without numbering.xml on
    # both sides ids stay as written. An id only the input's instances have becomes "copy N".
    instance_ids = set()
    if before_root is not None and after_root is not None:
        instance_ids = {n.get(f"{W}numId", "") for root in (before_root, after_root)
                        for n in root.iter(f"{W}num")}
    after = {}
    for key, value in style_values(resaved).items():
        if key[1].endswith("numPr/numId") and (before_values.get(key), value) in unpaired_pairs:
            value = before_values[key]
        elif key[1].endswith("numPr/numId") and value in instance_ids:
            value = copy_id(num, value)
        after[key] = value
    return property_changes(before_values, after, style_ids(original) | {"docDefaults"})


def numbering_changes(original: dict[str, bytes], resaved: dict[str, bytes]) -> list[str]:
    """property_changes over numbering.xml, the copy's ids mapped onto the input's;
    additions to the definitions, levels and instances the input had."""
    before_root, after_root = numbering_root(original), numbering_root(resaved)
    abstract, num, unpaired = numbering_ids(before_root, after_root)
    # Additions count only for the definitions, levels and instances the input had: Word
    # writes out every level of a definition the input gave one or two.
    owners = set()
    if before_root is not None:
        for definition in before_root.iter(f"{W}abstractNum"):
            owner = f"abstractNum {definition.get(f'{W}abstractNumId', '')}"
            owners.add(owner)
            owners |= {f"{owner} level {level.get(f'{W}ilvl', '')}"
                       for level in definition.findall(f"{W}lvl")}
        owners |= {f"num {n.get(f'{W}numId', '')}" for n in before_root.iter(f"{W}num")}
    before = numbering_values(before_root)
    after = numbering_values(after_root, abstract, num)
    # The instances of a definition with another number of them are not compared; the count
    # is the change.
    for definition, (inputs, copies) in unpaired.items():
        before = {key: value for key, value in before.items()
                  if key[0] not in {f"num {n}" for n in inputs}}
        before[(f"abstractNum {definition}", "num", "count")] = str(len(inputs))
        after[(f"abstractNum {definition}", "num", "count")] = str(len(copies))
    return property_changes(before, after, owners)


PACKAGE_RELATIONSHIPS = "{http://schemas.openxmlformats.org/package/2006/relationships}"
# The transitional relationships, whose parts are read in the transitional namespace W: a
# strict package would need both read in its own.
RELATIONSHIPS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"


def related(parts: dict[str, bytes], source: str, kind: str) -> str | None:
    """The part an internal relationship of this kind (Type RELATIONSHIPS/kind) of the
    source part names; the package's own relationships when source is ""."""
    folder, base = posixpath.split(source)
    data = parts.get(posixpath.join(folder, "_rels", f"{base}.rels"))
    if not data:
        return None
    for relationship in ElementTree.fromstring(data).iter(f"{PACKAGE_RELATIONSHIPS}Relationship"):
        if (relationship.get("Type") != f"{RELATIONSHIPS}/{kind}"
                or relationship.get("TargetMode") == "External"):
            continue
        target = relationship.get("Target", "")
        name = posixpath.normpath(
            target.lstrip("/") if target.startswith("/") else posixpath.join(folder, target)
        )
        if name in parts:
            return name
    return None


def main_name(parts: dict[str, bytes]) -> str | None:
    """The main part's name, as _rels/.rels names it, else word/document.xml."""
    if "_rels/.rels" in parts:
        return related(parts, "", "officeDocument")
    return "word/document.xml" if "word/document.xml" in parts else None


def main_document(parts: dict[str, bytes]) -> bytes | None:
    """The main part of a WordprocessingML package (main_name)."""
    name = main_name(parts)
    return parts.get(name) if name else None


def document_part(parts: dict[str, bytes], kind: str) -> bytes | None:
    """The part of this kind (styles, numbering) the main part's relationships name; a
    package without them, such as a test's few parts, by its usual name word/<kind>.xml."""
    main = main_name(parts)
    folder, base = posixpath.split(main or "word/document.xml")
    if main is None or posixpath.join(folder, "_rels", f"{base}.rels") not in parts:
        return parts.get(f"word/{kind}.xml")
    name = related(parts, main, kind)
    return parts.get(name) if name else None


def body_paragraphs(parts: dict[str, bytes]) -> list[tuple[str, str | None]]:
    """The text and w:pStyle (None where there is none) of every paragraph of the body, in
    order, those in tables and content controls included; text boxes and alternative content
    are left out, as Word's main story leaves them out."""
    MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
    skipped = (f"{W}txbxContent", f"{MC}AlternateContent")
    data = main_document(parts)
    body = ElementTree.fromstring(data).find(f"{W}body") if data else None
    out: list[tuple[str, str | None]] = []

    def text(paragraph: ElementTree.Element) -> str:
        return "".join(t.text or "" for t in paragraph.iter(f"{W}t"))

    def walk(element: ElementTree.Element) -> None:
        for child in element:
            if child.tag in skipped:
                continue
            if child.tag == f"{W}p":
                style = child.find(f"{W}pPr/{W}pStyle")
                out.append((text(child), style.get(f"{W}val") if style is not None else None))
            walk(child)

    if body is not None:
        walk(body)
    return out


def paragraph_style_changes(original: dict[str, bytes], resaved: dict[str, bytes]) -> list[str]:
    """The body paragraphs whose w:pStyle the re-saved copy writes otherwise than the input,
    as "paragraph N: input -> copy" ("none" where there is none), N counted in the input.
    When the copy has another number of paragraphs, that comes first, and the paragraphs are
    paired by their text."""
    before, after = body_paragraphs(original), body_paragraphs(resaved)
    pairs: list[tuple[int, str | None, str | None]] = []
    out = []
    if len(before) == len(after):
        pairs = [(n, a[1], b[1]) for n, (a, b) in enumerate(zip(before, after), 1)]
    else:
        def paragraphs(count: int) -> str:
            return f"{count} paragraph{'s' if count != 1 else ''}"

        out.append(f"the re-saved copy has {paragraphs(len(after))}, the input {len(before)}")
        matcher = difflib.SequenceMatcher(
            None, [t for t, _ in before], [t for t, _ in after], autojunk=False
        )
        for tag, i1, i2, j1, j2 in matcher.get_opcodes():
            if tag == "equal" or (tag == "replace" and i2 - i1 == j2 - j1):
                pairs += [
                    (n, a[1], b[1])
                    for n, (a, b) in enumerate(zip(before[i1:i2], after[j1:j2]), i1 + 1)
                ]
    out += [f"paragraph {n}: {a or 'none'} -> {b or 'none'}" for n, a, b in pairs if a != b]
    return out


def locale_marks(parts: dict[str, bytes]) -> tuple[set[str], dict[str, str]]:
    """The language tags a package names, and its decimal symbol and list separator."""
    languages = set()
    for name, data in parts.items():
        if not (name.startswith("word/") and name.endswith(".xml")):
            continue
        root = ElementTree.fromstring(data)
        for element in root.iter():
            if local_name(element.tag) in ("lang", "themeFontLang"):
                languages.update(v for v in element.attrib.values() if v and v != "x-none")
    numbers = {}
    root = settings_root(parts)
    if root is not None:
        for key in ("decimalSymbol", "listSeparator"):
            element = root.find(f"{W}{key}")
            if element is not None:
                numbers[key] = element.get(f"{W}val", "")
    return languages, numbers


def locale_problems(original: dict[str, bytes], resaved: dict[str, bytes]) -> list[str]:
    """Languages and number formats Word added: they tell where Word ran."""
    before_languages, before_numbers = locale_marks(original)
    after_languages, after_numbers = locale_marks(resaved)
    problems = [
        f"the re-saved copy names the language {tag}"
        for tag in sorted(after_languages - before_languages)
    ]
    for key, value in sorted(after_numbers.items()):
        if before_numbers.get(key) != value:
            problems.append(f"the re-saved copy has {key} {value!r}")
    return problems


def ofl_test_fonts(root: Path = ROOT) -> dict[str, str]:
    """The fonts a re-saved copy may embed (#145): the SHA-256 of each font file of
    tests/fonts and tests/fonts-word that a section of THIRD-PARTY-NOTICES.md under the SIL
    Open Font License 1.1 lists with that SHA-256, and that is there with it, mapped to the
    file's path. Only these fonts are already in the repository, under a license that lets
    a document carry them."""
    notices = (root / "THIRD-PARTY-NOTICES.md").read_text(encoding="utf-8")
    fonts = {}
    for section in re.split(r"\n(?=#{1,6} )", notices):
        flat = re.sub(r"\s+", " ", section)
        if OFL_NOTICE not in flat:
            continue
        for path, digest in NOTICED_FONT.findall(flat):
            file = root / path
            if file.is_file() and sha256(file) == digest:
                fonts[digest] = path
    return fonts


@dataclass(frozen=True)
class EmbeddedFont:
    """A font a package embeds that is one of the OFL test fonts: its part, the w:name of
    the font table entry that embeds it, and the test font it is, by path and SHA-256."""

    part: str
    font: str
    file: str
    sha256: str


@dataclass(frozen=True)
class ReembeddedFont:
    """A font a package embeds that is one of the OFL test fonts as Word embeds it again
    (word_reembedding): its part, the w:name of the font table entry that embeds it, the
    w:fontKey that obfuscates it ("" for a part stored plain), the test font it was made from,
    by path and SHA-256, and the name Word gave it."""

    part: str
    font: str
    key: str
    file: str
    sha256: str
    renamed: str


def font_key(value: str) -> bytes | None:
    """The 16 bytes of a w:fontKey, a GUID in braces: the pairs of its hexadecimal digits
    read from the last to the first (ECMA-376 Part 1, §17.8.1); None for another value."""
    if not GUID.fullmatch(value):
        return None
    return bytes.fromhex(value[1:-1].replace("-", ""))[::-1]


def font_program(data: bytes, key: bytes) -> bytes:
    """The font of an embedded font part (§17.8.1): its first 32 bytes XORed with the key,
    twice over, and the rest as it is."""
    return bytes(b ^ key[i % 16] for i, b in enumerate(data[:32])) + data[32:]


def resolve_target(folder: str, target: str) -> str:
    """A relationship's target joined to its source's folder (both as written, the folder
    without a leading slash), with its "." and ".." segments removed before anything is
    decoded, as officewright-opc resolves targets; without a leading slash. A ".." above the
    root is dropped, where opc names no part: the importer then checks a part opc does not
    read."""
    joined = target if target.startswith("/") else f"/{folder}/{target}" if folder else (
        f"/{target}")
    segments: list[str] = []
    for segment in joined.split("/")[1:]:
        if segment == "..":
            if segments:
                segments.pop()
        elif segment != ".":
            segments.append(segment)
    return "/".join(segments)


def package_relationships(
    parts: dict[str, bytes],
) -> dict[str, dict[str, tuple[str, str | None]]]:
    """The relationships of every part that has some, by the part_key() of its name ("" for
    the package), and by id: the type and the part it leads to, as named in the package, or
    None for a target outside it."""
    names = {part_key(name): name for name in parts}
    out: dict[str, dict[str, tuple[str, str | None]]] = {}
    for name, data in parts.items():
        folder, _, file = part_key(name).rpartition("/")
        if not (file.endswith(".rels") and folder.rpartition("/")[2] == "_rels"):
            continue
        base = folder.rpartition("/")[0]
        source = posixpath.join(base, file[: -len(".rels")]) if base else file[: -len(".rels")]
        # The source's folder as the entry writes it.
        written_base = posixpath.dirname(posixpath.dirname(name.replace("\\", "/").lstrip("/")))
        entries = {}
        for rel in ElementTree.fromstring(data):
            if local_name(rel.tag) != "Relationship":
                continue
            target, part = rel.get("Target", ""), None
            if rel.get("TargetMode") != "External":
                # Resolved as officewright-opc resolves a target (resolve_target), and only
                # then read as a part name (part_key), so that a %2E, %2F, %5C, a backslash
                # or an empty segment stays one segment for a ".." to remove. A target the
                # package does not have is named as resolved, as written.
                written = resolve_target(written_base, target)
                part = names.get(part_key(written), written)
            entries[rel.get("Id", "")] = (rel.get("Type", ""), part)
        out[source] = entries
    return out


def relationship_id_problems(parts: dict[str, bytes]) -> list[str]:
    """A problem for each relationships part that has a relationship without an Id or gives
    one Id twice. package_relationships() keeps one relationship per Id, while the reader
    takes the first of several that match, so either would let the importer check another
    part than the reader reads; Word writes every Id, and each once."""
    problems = []
    for name, data in parts.items():
        folder, _, file = part_key(name).rpartition("/")
        if not (file.endswith(".rels") and folder.rpartition("/")[2] == "_rels"):
            continue
        seen: set[str] = set()
        for rel in ElementTree.fromstring(data):
            if local_name(rel.tag) != "Relationship":
                continue
            rel_id = rel.get("Id", "")
            if not rel_id:
                problems.append(f"{name}: a relationship has no Id")
            elif rel_id in seen:
                problems.append(f"{name}: the relationship Id {rel_id!r} is given twice")
            seen.add(rel_id)
    return problems


def font_typed_parts(parts: dict[str, bytes]) -> set[str]:
    """The parts that [Content_Types].xml gives a font's content type (one that names a
    font and is not XML: obfuscatedFont, x-fontdata, x-font-ttf, font/ttf ...)."""
    data = next((d for n, d in parts.items() if part_key(n) == "[content_types].xml"), None)
    if data is None:
        return set()
    defaults, overrides = {}, {}
    for entry in ElementTree.fromstring(data):
        kind = entry.get("ContentType", "").casefold()
        if local_name(entry.tag) == "Default":
            defaults[part_key(entry.get("Extension", ""))] = kind
        elif local_name(entry.tag) == "Override":
            overrides[part_key(entry.get("PartName", ""))] = kind

    def font_type(kind: str) -> bool:
        return "font" in kind and not kind.endswith("xml")

    def kind_of(name: str) -> str:
        key = part_key(name)
        return overrides.get(key, defaults.get(key.rpartition(".")[2], ""))

    return {name for name in parts if font_type(kind_of(name))}


def face_elements(root: ElementTree.Element) -> list[tuple[str, ElementTree.Element]]:
    """The elements that embed a font's face (FONT_FACES) at any depth under a font element,
    wrappers such as mc:AlternateContent, mc:Choice and mc:Fallback included, in document
    order, each with the w:name of the nearest font element above it ("" for none)."""
    found = []
    stack: list[tuple[ElementTree.Element, str | None]] = [(root, None)]
    while stack:
        element, family = stack.pop()
        name = local_name(element.tag)
        if name == "font":
            family = next((v for k, v in element.attrib.items() if local_name(k) == "name"), "")
        elif family is not None and name in FONT_FACES:
            found.append((family, element))
        stack.extend((child, family) for child in reversed(element))
    return found


def embedded_fonts(
    parts: dict[str, bytes],
    allowed: dict[str, str],
    reembedded: list[ReembeddedFont] | None = None,
) -> tuple[list[str], list[EmbeddedFont]]:
    """The fonts a package embeds, checked against allowed (SHA-256 to file, as
    ofl_test_fonts() gives them): the problems, each naming its part, and the fonts that are
    allowed. Every element that embeds a font (w:embedRegular and the others), at any depth
    under a font element of an XML part or of a font table, must lead through a font
    relationship of its part to a part of the package, and that part's bytes, de-obfuscated
    with its w:fontKey (or as they are, for a part stored plain), must be an allowed font. A
    font table is what a fontTable relationship of any part leads to, whatever its name, as
    officewright-doc finds the main part's. A part that holds a font otherwise (under
    word/fonts/, the target of a font relationship, of any relationship of a font table, or
    of a font content type, its name read as part_key() reads it) that no such element names
    is refused, since nothing says how to read it. So is a relationships part with a relationship
    without an Id or with one Id given twice (relationship_id_problems()). Given a list
    reembedded, a part whose font is an allowed one as Word embeds it again (word_reembedding)
    goes into that list instead of the problems."""
    problems: list[str] = relationship_id_problems(parts)
    fonts: list[EmbeddedFont] = []
    relationships = package_relationships(parts)
    holding = {name for name in parts if part_key(name).startswith("word/fonts/")}
    holding |= font_typed_parts(parts)
    tables = set()
    for entries in relationships.values():
        for kind, target in entries.values():
            if kind in FONT_RELATIONSHIPS and target in parts:
                holding.add(target)
            if kind in FONT_TABLE_RELATIONSHIPS and target in parts:
                tables.add(target)
    # officewright-doc takes a font table's relationship by its id, whatever its type.
    for table in tables:
        holding |= {target for _, target in relationships.get(part_key(table), {}).values()
                    if target in parts}
    named = set()
    for name, data in parts.items():
        if not (part_key(name).endswith(".xml") or name in tables):
            continue
        for family, element in face_elements(ElementTree.fromstring(data)):
            face = local_name(element.tag)
            what = f"{name}: the {face} of {family!r}"
            attributes = {local_name(k): v for k, v in element.attrib.items()}
            rel = relationships.get(part_key(name), {}).get(attributes.get("id", ""))
            if rel is None or rel[0] not in FONT_RELATIONSHIPS:
                problems.append(f"{what} names no font relationship of its part")
                continue
            part = rel[1]
            if part is None or part not in parts:
                problems.append(f"{what} is in {part or 'a file outside the package'}, "
                                "which the package does not have")
                continue
            named.add(part)
            # Each reading of the bytes with the w:fontKey it takes ("" for none).
            candidates = [(parts[part], "")]
            if "fontKey" in attributes:
                key = font_key(attributes["fontKey"])
                if key is None:
                    problems.append(f"{what} has a w:fontKey that is not a GUID")
                    continue
                # A writer may store the font plain even with a key: either reading of the
                # bytes must be an allowed font.
                candidates.insert(0, (font_program(parts[part], key), attributes["fontKey"]))
            digests = [hashlib.sha256(c).hexdigest() for c, _ in candidates]
            found = next((d for d in digests if d in allowed), None)
            if found is None and reembedded is not None:
                again = next((ReembeddedFont(part, family, used, *match)
                              for font, used in candidates
                              if (match := reembedding_of(font, allowed)) is not None), None)
                if again is not None:
                    reembedded.append(again)
                    continue
            if found is None:
                problems.append(
                    f"{part}, the {face} of {family!r}, is not one of the OFL test fonts "
                    f"THIRD-PARTY-NOTICES.md names (SHA-256 {digests[0]})"
                )
                continue
            fonts.append(EmbeddedFont(part, family, allowed[found], found))
    problems += [
        f"{part} is an embedded font that no font table entry names"
        for part in sorted(holding - named)
    ]
    return problems, fonts


# Fonts found by what an entry holds, whatever its name, relationships and content type say
# (#145). The first four bytes of a font as stored: TrueType, Apple TrueType, OpenType with
# CFF outlines, a collection, WOFF and WOFF2. An obfuscated font (§17.8.1) keeps all but its
# first 32 bytes, so its table records from the third on stay as stored, and are looked for
# at every 4-aligned offset from RECORDS_FROM to RECORDS_TO (the records of the first font of
# a collection start further in); a nested package (an embedded document) is looked into, to
# NESTED_DEPTH levels.
FONT_SIGNATURES = (b"\x00\x01\x00\x00", b"true", b"OTTO", b"ttcf", b"wOFF", b"wOF2")
RECORDS_FROM, RECORDS_TO = 12, 1024
NESTED_DEPTH = 3


def table_records_at(data: bytes, start: int) -> bool:
    """Whether three records of an sfnt's table directory (OpenType: tag, checksum, offset
    and length, 16 bytes each) start at start: each tag four printable ASCII characters, and
    each table after the three records and within the data. The order of the tags and the
    alignment of the tables, which OpenType asks for, are not required, so that a font that
    breaks them is found too. Text of characters from tab (0x09) up cannot pass in a part
    under 289 MiB (an offset and a length read from it are each at least 0x09090909), nor
    zeros (no tag), and random bytes, as compressed data has, pass with a probability below
    2**-80 per offset in a part of a mebibyte."""
    if start + 48 > len(data):
        return False
    for k in range(3):
        tag, _, offset, length = struct.unpack_from(">4sIII", data, start + 16 * k)
        if not all(0x20 <= byte <= 0x7E for byte in tag):
            return False
        if offset < start + 48 or offset + length > len(data):
            return False
    return True


def holds_font(data: bytes) -> bool:
    """Whether bytes are a font: they start with a font's signature (FONT_SIGNATURES), are an
    Embedded OpenType file (its size first, little-endian, and the magic number 0x504C at
    byte 34), or hold three table records (table_records_at) at a 4-aligned offset from
    RECORDS_FROM to RECORDS_TO, as an sfnt does as stored and with its first 32 bytes
    obfuscated. Not found: an obfuscated sfnt of fewer than five tables (TrueType and CFF
    fonts have at least nine), one whose records start past RECORDS_TO (a collection's
    first font may be placed anywhere), one with a record that fails the test after every
    second (such as one of an empty table at offset 0), so that no three in a row pass, a
    font that starts at an offset of the data that is not a multiple of 4, and a font inside
    data compressed otherwise than in a nested package."""
    if data[:4] in FONT_SIGNATURES:
        return True
    if len(data) >= 36 and struct.unpack_from("<I", data)[0] == len(data) and (
        data[34:36] == b"\x4c\x50"
    ):
        return True
    return any(table_records_at(data, start) for start in range(RECORDS_FROM, RECORDS_TO + 1, 4))


def sha256_after_key(data: bytes) -> str:
    """The SHA-256 of the bytes after the first 32, which an embedded font keeps as stored."""
    return hashlib.sha256(data[32:]).hexdigest()


def font_tails(allowed: dict[str, str], root: Path = ROOT) -> set[tuple[int, str]]:
    """The length and the SHA-256 of the bytes after the first 32 of each allowed font file
    (ofl_test_fonts): what an embedded copy keeps of it, whatever key obfuscates the rest."""
    tails = set()
    for path in allowed.values():
        data = (root / path).read_bytes()
        tails.add((len(data), sha256_after_key(data)))
    return tails


def stored_fonts_hidden(data: bytes, nested: list[tuple[zipfile.ZipInfo, bytes]]) -> bytes:
    """The bytes of a package with the data of each entry stored uncompressed that holds a
    font (holds_font) set to zeros: those entries are checked as fonts of their own, so that
    only the rest of the bytes is left to check as a font. An entry's data starts after its
    local header, whose name and extra field lengths it gives (zipfile has read the header,
    so it is there)."""
    hidden = bytearray(data)
    for info, content in nested:
        if info.compress_type != zipfile.ZIP_STORED or not holds_font(content):
            continue
        header = info.header_offset
        name_length, extra_length = struct.unpack_from("<HH", data, header + 26)
        start = header + 30 + name_length + extra_length
        if data[start : start + len(content)] == content:
            hidden[start : start + len(content)] = bytes(len(content))
    return bytes(hidden)


def foreign_fonts(
    entries: list[tuple[str, bytes]], tails: set[tuple[int, str]], prefix: str = "", depth: int = 0
) -> list[str]:
    """The entries of a package that hold a font (holds_font) other than one of the OFL test
    fonts, each named: an allowed one has the length and the bytes after the first 32 of one
    of them (tails); the first 32 bytes are the key's, and 32 bytes cannot carry a font. An
    entry that is a ZIP package (an embedded document) is looked into the same way, its
    entries named after it, and one that cannot be read, or is nested deeper than
    NESTED_DEPTH, is refused, since its fonts cannot be checked. Such a package is checked by
    its own bytes as well, since a reader may take them for an obfuscated font whose key
    turns its first bytes into a ZIP's signature: all but the data of the entries it stores
    uncompressed that hold a font, which are checked as entries (stored_fonts_hidden)."""
    problems = []
    message = "holds a font that is none of the OFL test fonts THIRD-PARTY-NOTICES.md names"
    for name, data in entries:
        where = f"{prefix}{name}"
        if data[:4] == b"PK\x03\x04":
            if depth >= NESTED_DEPTH:
                problems.append(f"{where} is a package nested too deep to check for fonts")
                continue
            try:
                with zipfile.ZipFile(io.BytesIO(data)) as archive:
                    nested = [(info, archive.read(info)) for info in archive.infolist()]
                    rest = stored_fonts_hidden(data, nested)
            except (zipfile.BadZipFile, NotImplementedError, RuntimeError, ValueError,
                    EOFError, OSError, zlib.error) as error:
                problems.append(f"{where} is a package that cannot be read: {error}")
                continue
            if holds_font(rest) and (len(data), sha256_after_key(data)) not in tails:
                problems.append(f"{where} {message}")
            problems += foreign_fonts([(info.filename, content) for info, content in nested],
                                      tails, f"{where}/", depth + 1)
        elif holds_font(data) and (len(data), sha256_after_key(data)) not in tails:
            problems.append(f"{where} {message}")
    return problems


# How Word renames a font it embeds again in a copy it saves (word_reembedding): the records
# of the family, unique and full names (name IDs 1, 3 and 4) become ___WRD_EMBED_SUB_<n>, the
# unique name with ":Subset" after it, in the text of each record's platform (Unicode,
# Macintosh Roman, whose ASCII bytes are those of this name, and Windows).
WORD_EMBED_NAME = re.compile(r"___WRD_EMBED_SUB_[0-9]{1,10}")
RENAMED_NAME_IDS = {1: "", 3: ":Subset", 4: ""}
NAME_CODECS = {0: "utf-16-be", 1: "ascii", 3: "utf-16-be"}


def sfnt_records(data: bytes) -> list[tuple[bytes, int, int, int]]:
    """The table records of a single TrueType or OpenType font (SFNT_VERSIONS), in the order
    of its table directory: tag, checksum, offset and length. ValueError for other data and
    for a table past its end, struct.error for records past its end."""
    if data[:4] not in SFNT_VERSIONS:
        raise ValueError("not a TrueType or OpenType font")
    (count,) = struct.unpack_from(">H", data, 4)
    records = [struct.unpack_from(">4sIII", data, 12 + 16 * k) for k in range(count)]
    if any(offset + length > len(data) for _, _, offset, length in records):
        raise ValueError("a table past the end of the font")
    return records


def name_records(table: bytes) -> tuple[int, list[tuple[tuple[int, int, int, int], int, int]]]:
    """A name table of format 0: the offset of its strings, and its records in their order,
    each (platform, encoding, language, name ID) with the start and end of its string in the
    table. ValueError for another format and for a string past its end, struct.error for
    records past its end."""
    version, count, storage = struct.unpack_from(">HHH", table)
    if version != 0:
        raise ValueError(f"name table of format {version}")
    records = []
    for k in range(count):
        platform, encoding, language, name_id, length, offset = struct.unpack_from(
            ">HHHHHH", table, 6 + 12 * k)
        start = storage + offset
        if start + length > len(table):
            raise ValueError("a name past the end of the table")
        records.append(((platform, encoding, language, name_id), start, start + length))
    return storage, records


def renamed_by_word(table: bytes, original: bytes) -> str | None:
    """The name Word gives a font it embeds again, ___WRD_EMBED_SUB_<n> (WORD_EMBED_NAME), when
    the name table is the original's as Word writes it then: both of format 0, the same
    records in the same order, every record of the family, unique and full names (name IDs 1,
    3 and 4) that name, the unique name with ":Subset" after it, as text of the record's
    platform (NAME_CODECS), one <n> for all, and every other record's string the original's.
    Its strings start right after its records, and every byte of them is part of a string
    (Word writes a string once for records that share it or a part of it), so the table holds
    nothing else. None otherwise, and when no record was renamed."""
    try:
        storage, records = name_records(table)
        _, originals = name_records(original)
    except (ValueError, struct.error):
        return None
    if storage != 6 + 12 * len(records) or len(records) != len(originals):
        return None
    used = bytearray(len(table) - storage)
    names = set()
    for (ids, start, end), (original_ids, original_start, original_end) in zip(records, originals):
        if ids != original_ids:
            return None
        used[start - storage : end - storage] = bytes([1]) * (end - start)
        text = table[start:end]
        suffix = RENAMED_NAME_IDS.get(ids[3])
        if suffix is None:
            if text != original[original_start:original_end]:
                return None
            continue
        codec = NAME_CODECS.get(ids[0])
        if codec is None:
            return None
        try:
            name = text.decode(codec)
        except UnicodeDecodeError:
            return None
        base = name[: len(name) - len(suffix)]
        if not (name.endswith(suffix) and WORD_EMBED_NAME.fullmatch(base)):
            return None
        names.add(base)
    if 0 in used or len(names) != 1:
        return None
    return names.pop()


def word_reembedding(font: bytes, original: bytes) -> str | None:
    """The name Word gave the font (renamed_by_word) when the font is the original as Word
    embeds a font again in a copy it saves (Word 16.0.17932 in E-embedded-font's re-saved
    copy, which the reference's SOURCES.md row describes):
    the original with its name table replaced by one that renamed_by_word() accepts, laid out
    where the original's was, padded to four bytes, the record of that table given its checksum
    and length, the tables after it moved by the change in its padded length, and head's
    checkSumAdjustment computed again for the whole font (OpenType); every other byte the
    original's: the offset table, the other records in their order, the other tables, and the
    bytes between and after the tables. None for any other font, and for the original itself."""
    try:
        records, originals = sfnt_records(font), sfnt_records(original)
    except (ValueError, struct.error):
        return None
    tags = [tag for tag, _, _, _ in originals]
    if tags.count(b"name") != 1 or tags.count(b"head") != 1 or len(records) != len(originals):
        return None
    _, _, offset, length = originals[tags.index(b"name")]
    end = offset + length + (-length % 4)
    for tag, _, start, size in originals:
        if tag != b"name" and start < end and start + size > offset:
            return None  # a table that shares bytes with the name table
    _, _, new_offset, new_length = records[tags.index(b"name")]
    table = font[new_offset : new_offset + new_length]
    renamed = renamed_by_word(table, original[offset : offset + length])
    if renamed is None:
        return None
    padded = table + bytes(-len(table) % 4)
    shift = len(padded) - (end - offset)
    expected = bytearray(original[:offset] + padded + original[end:])
    head = 0
    for k, (tag, checksum, start, size) in enumerate(originals):
        if tag == b"name":
            checksum, size = checksum32(table), len(table)
        elif start >= end:
            start += shift
        if tag == b"head":
            if size < 12:
                return None
            head = start
        struct.pack_into(">4sIII", expected, 12 + 16 * k, tag, checksum, start, size)
    expected[head + 8 : head + 12] = bytes(4)
    struct.pack_into(">I", expected, head + 8, (0xB1B0AFBA - checksum32(expected)) & 0xFFFFFFFF)
    return renamed if expected == font else None


def reembedding_of(
    font: bytes, allowed: dict[str, str], root: Path = ROOT
) -> tuple[str, str, str] | None:
    """The allowed font (SHA-256 to file, as ofl_test_fonts() gives them) that font is as Word
    embeds it again (word_reembedding): its file and SHA-256, and the name Word gave it. None
    when font is none of them so."""
    for digest, path in sorted(allowed.items(), key=lambda item: item[1]):
        renamed = word_reembedding(font, (root / path).read_bytes())
        if renamed is not None:
            return path, digest, renamed
    return None


def word_reembedded_fonts(
    parts: dict[str, bytes], allowed: dict[str, str], tails: set[tuple[int, str]]
) -> list[ReembeddedFont] | None:
    """The fonts Word embedded again from OFL test fonts (word_reembedding) in a package, when
    they are all that fails embedded_fonts() and foreign_fonts(): with each such part taken
    as the test font it was made from, neither finds a problem. None otherwise, and for a
    package without such a font. Such a font is not a file of the repository, so the package
    is not committed."""
    reembedded: list[ReembeddedFont] = []
    problems, _ = embedded_fonts(parts, allowed, reembedded)
    renamed = {font.part for font in reembedded}
    problems += foreign_fonts([(n, d) for n, d in parts.items() if n not in renamed], tails)
    return reembedded if reembedded and not problems else None


def png_from_pgm(data: bytes) -> bytes:
    """An 8-bit grey PNG from a binary PGM (P5) with a maximum value of 255."""
    fields = []
    position = 0
    while len(fields) < 4:
        while data[position : position + 1].isspace():
            position += 1
        if data[position : position + 1] == b"#":
            position = data.index(b"\n", position) + 1
            continue
        end = position
        while not data[end : end + 1].isspace():
            end += 1
        fields.append(data[position:end])
        position = end
    magic, width, height, maximum = fields[0], int(fields[1]), int(fields[2]), int(fields[3])
    if magic != b"P5" or maximum != 255:
        raise Refused(f"pdftoppm wrote an unexpected image ({magic!r}, maximum {maximum})")
    pixels = data[position + 1 :]
    if len(pixels) != width * height:
        raise Refused("pdftoppm wrote an image of the wrong size")
    rows = b"".join(b"\x00" + pixels[y * width : (y + 1) * width] for y in range(height))

    def chunk(kind: bytes, body: bytes) -> bytes:
        crc = zlib.crc32(kind + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    # The resolution, in pixels per metre, so the file says its scale.
    per_metre = round(RASTER_DPI / 0.0254)
    physical = struct.pack(">IIB", per_metre, per_metre, 1)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"pHYs", physical)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def box(element: ElementTree.Element) -> list[float]:
    return [round(float(element.get(key, "0")), 3) for key in ("xMin", "yMin", "xMax", "yMax")]


def page_geometry(bbox: str) -> list[dict]:
    """Pages, lines and words from pdftotext -bbox-layout output."""
    root = ElementTree.fromstring(bbox)
    pages = []
    for number, page in enumerate(root.iter(f"{XHTML}page"), 1):
        lines = []
        for line in page.iter(f"{XHTML}line"):
            words = [
                {"text": word.text or "", "box": box(word)} for word in line.iter(f"{XHTML}word")
            ]
            text = " ".join(word["text"] for word in words)
            lines.append({"text": text, "box": box(line), "words": words})
        pages.append(
            {
                "number": number,
                "width": round(float(page.get("width", "0")), 3),
                "height": round(float(page.get("height", "0")), 3),
                "lines": lines,
            }
        )
    return pages


# The elements a paragraph holds that show nothing on the reference's pages, which
# make-reference.ps1 exports without markup: properties; markers of ranges (bookmarks such as
# the _Hlk ones Word writes before a mark, proofing errors, comments and the reference mark
# Word writes after a comment's range, permissions, moves); the fldChar and instrText of a
# field's code; and text deleted or moved away, which Word's references do not show: they
# show the text as it is without the markup (word-rules/E-row-break-revisions). leads and
# paragraph_text also skip hidden runs (Hiding), which Word prints only with its "Print
# hidden text" option, off by default.
# Nothing else is taken for unshown, and a field is read by these names only: a field nested
# in another field's code counts as shown, and a legacy form field's box, which has no
# result runs, counts as unshown (#410).
UNSHOWN = {
    "pPr", "rPr", "sdtPr", "sdtEndPr", "smartTagPr", "customXmlPr",
    "bookmarkStart", "bookmarkEnd", "proofErr", "commentRangeStart", "commentRangeEnd",
    "commentReference", "permStart", "permEnd", "moveFromRangeStart", "moveFromRangeEnd",
    "moveToRangeStart", "moveToRangeEnd", "fldChar", "instrText", "del", "moveFrom",
}
# What wraps runs: what it holds counts as the paragraph's own, inserted and moved text too.
WRAPPERS = {"r", "hyperlink", "ins", "moveTo", "smartTag", "sdt", "sdtContent", "customXml",
            "fldSimple", "dir", "bdo"}


def vanish(properties: ElementTree.Element | None) -> bool | None:
    """The w:vanish of a w:rPr: True or False when it sets one, else None."""
    element = properties.find(f"{W}vanish") if properties is not None else None
    if element is None:
        return None
    return element.get(f"{W}val", "true") not in ("0", "false", "off")


@dataclass(frozen=True)
class Hiding:
    """Which runs hide their text: the first w:vanish found in the run's own w:rPr, in its
    character style, in its paragraph's style (the first style marked as the default
    paragraph style when it names none) and in the document's default run properties, a
    style's own before those of the styles it is w:basedOn. Word toggles a w:vanish that
    styles of two levels both set (ECMA-376 Part 1, §17.7.3); that case is taken for the
    nearer level's value."""

    # By style id (unique across the types of style): its w:vanish, through w:basedOn.
    styles: dict[str, bool]
    default_paragraph: str | None
    default: bool

    def hides(self, run: ElementTree.Element, paragraph: ElementTree.Element) -> bool:
        own = vanish(run.find(f"{W}rPr"))
        if own is not None:
            return own
        character = run.find(f"{W}rPr/{W}rStyle")
        if character is not None and character.get(f"{W}val") in self.styles:
            return self.styles[character.get(f"{W}val", "")]
        style = paragraph.find(f"{W}pPr/{W}pStyle")
        style_id = style.get(f"{W}val") if style is not None else self.default_paragraph
        return self.styles.get(style_id or "", self.default)


# Only a run's own w:vanish hides it: a document without styles.
OWN_VANISH = Hiding({}, None, False)


def hiding(parts: dict[str, bytes]) -> Hiding:
    """The Hiding of a document's styles (word/styles.xml)."""
    if "word/styles.xml" not in parts:
        return OWN_VANISH
    root = ElementTree.fromstring(parts["word/styles.xml"])
    styles = {style.get(f"{W}styleId", ""): style for style in root.iter(f"{W}style")}

    def resolved(style_id: str) -> bool | None:
        seen = set()
        while style_id in styles and style_id not in seen:
            seen.add(style_id)
            value = vanish(styles[style_id].find(f"{W}rPr"))
            if value is not None:
                return value
            based_on = styles[style_id].find(f"{W}basedOn")
            style_id = based_on.get(f"{W}val", "") if based_on is not None else ""
        return None

    found = {}
    defaults = []
    for style_id, style in styles.items():
        value = resolved(style_id)
        if value is not None:
            found[style_id] = value
        marked = style.get(f"{W}default") in ("1", "true", "on")
        if style.get(f"{W}type") == "paragraph" and marked:
            defaults.append(style_id)
    default = vanish(root.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr"))
    return Hiding(found, defaults[0] if defaults else None, bool(default))


def drop_down_text(field: ElementTree.Element) -> str:
    """The entry a legacy drop-down form field (FORMDROPDOWN) shows, given the w:fldChar
    that begins it: the w:listEntry its w:ddList's w:result names, else its w:default, else
    the first (ECMA-376 Part 1, §17.16.9 to §17.16.12). It has no result runs, yet Word's
    reference shows the entry (word-rules/E-row-break-fields). Empty for any other
    w:fldChar."""
    choices = field.find(f"{W}ffData/{W}ddList")
    if choices is None:
        return ""
    entries = [entry.get(f"{W}val", "") for entry in choices.findall(f"{W}listEntry")]
    chosen = choices.find(f"{W}result")
    if chosen is None:
        chosen = choices.find(f"{W}default")
    try:
        index = int(chosen.get(f"{W}val", "0")) if chosen is not None else 0
    except ValueError:
        index = 0
    return entries[index] if 0 <= index < len(entries) else ""


def leads(
    paragraph: ElementTree.Element, mark: ElementTree.Element, hidden: Hiding = OWN_VANISH
) -> bool:
    """Whether the mark comes before everything the paragraph shows on the reference's
    pages: only what UNSHOWN names and hidden runs precede it, within runs and what WRAPPERS
    names; a mark inside what UNSHOWN names or a hidden run leads when nothing shown comes
    before it there (Word writes it inside deleted and moved-away text,
    word-rules/E-row-break-revisions). Anything else a run holds (text, a tab, a break, a
    picture, a symbol, a field's result, the entry of a drop-down form field) shows."""

    def walk(element: ElementTree.Element) -> bool | None:
        for child in element:
            if child is mark:
                return True
            name = local_name(child.tag)
            if name == "fldChar" and drop_down_text(child):
                return False
            if name in UNSHOWN or (name == "r" and hidden.hides(child, paragraph)):
                if any(element is mark for element in child.iter()):
                    return True
                continue
            if name not in WRAPPERS:
                return False
            found = walk(child)
            if found is not None:
                return found
        return None

    return walk(paragraph) is True


def row_repeats(root: ElementTree.Element, hidden: Hiding = OWN_VANISH) -> set[int]:
    """The ids of the w:lastRenderedPageBreak marks that repeat a page a table row has
    already marked, so that within a row each page counts once (#410).

    Word's re-saved copies of the row references show three kinds of mark in a row. A row
    that starts a page is marked at the start of its first cell (E-table-row-cant-split). A
    cell that crosses a page is marked where it does. And the cell right after it is marked
    at its start, though its text is on the page before ("r3c2" in E-table-row-split and
    E-table-row-cant-split-tall, "Outer b" in E-table-row-split-nested).

    So a mark that leads a cell's first paragraph starts no page of its own, since every
    cell starts on the row's first page: the first such mark of a row stays, and one after
    an earlier cell's mark repeats a page. Of the other marks, the n-th of each cell is the
    row's n-th page after its first, kept in the first cell that has it; no reference shows
    two cells crossing one page, and the rule counts such a page once whichever cells mark
    it. Nested rows come first, so that the marks they leave out do not count for the cell
    around them.

    When the last cell of a row crosses a page, Word marks the start of the next row too,
    though that row goes on on the same page (paragraph 71 of contract-hhs-teaming-agreement).
    The marks alone do not tell that mark from a next row that starts a page of its own, so
    row_repeats leaves it, and next_row_repeats decides it by the reference's pages.
    """
    parents = {child: parent for parent in root.iter() for child in parent}

    def rows_above(element: ElementTree.Element) -> list[ElementTree.Element]:
        rows = []
        while element in parents:
            element = parents[element]
            if element.tag == f"{W}tr":
                rows.append(element)
        return rows

    repeats: set[int] = set()
    rows = sorted(root.iter(f"{W}tr"), key=lambda row: len(rows_above(row)), reverse=True)
    for row in rows:
        reached = 0  # pages after its first that the row's earlier cells mark
        marked = False  # whether an earlier cell holds a mark
        for cell in (c for c in row.iter(f"{W}tc") if rows_above(c)[0] is row):
            marks = [m for m in cell.iter(f"{W}lastRenderedPageBreak") if id(m) not in repeats]
            first = next(cell.iter(f"{W}p"), None)
            if marks and first is not None and leads(first, marks[0], hidden):
                if marked:
                    repeats.add(id(marks[0]))
                marked = True
                marks = marks[1:]
            for page, mark in enumerate(marks):
                if page < reached:
                    repeats.add(id(mark))
            reached = max(reached, len(marks))
            marked = marked or bool(marks)
    return repeats


def paragraph_text(
    paragraph: ElementTree.Element, hidden: Hiding = OWN_VANISH
) -> tuple[str, dict[int, int]]:
    """The text a paragraph shows (its w:t and w:tab, but in what UNSHOWN names and in hidden
    runs, and the entries of its drop-down form fields, drop_down_text) and, by id, how many of
    its characters come before each of its w:lastRenderedPageBreak marks."""
    text = ""
    offsets = {}

    def walk(element: ElementTree.Element, shown: bool) -> None:
        nonlocal text
        for child in element:
            name = local_name(child.tag)
            if name == "lastRenderedPageBreak":
                offsets[id(child)] = len(text)
            elif name == "t":
                text += child.text or "" if shown else ""
            elif name == "tab":
                text += "\t" if shown else ""
            elif name == "fldChar":
                text += drop_down_text(child) if shown else ""
            else:
                walk(child, shown and name not in UNSHOWN
                     and not (name == "r" and hidden.hides(child, paragraph)))

    walk(paragraph, True)
    return text, offsets


def words(text: str) -> list[str]:
    """The words of a text as the reference's lines are compared with it: in NFKC, case
    folded, of letters and digits only, so that bullets and punctuation drop out; a numbered
    list label such as "1." or "a)" stays a word of its line, so a line whose label falls
    among the words compared does not match."""
    found = []
    for word in text.split():
        word = "".join(c for c in unicodedata.normalize("NFKC", word).casefold() if c.isalnum())
        if word:
            found.append(word)
    return found


# How many words of a text its lines on a page are found by.
KEY_WORDS = 4


def page_words(page: dict) -> tuple[list[str], list[int]]:
    """The words of a page of the reference in reading order, and where each line's words
    begin among them."""
    found: list[str] = []
    starts = []
    for line in page.get("lines", []):
        starts.append(len(found))
        found += words(line.get("text", ""))
    return found, starts


def line_key(line: dict) -> tuple[str, ...]:
    """A line's words without numbers, so that the lines of a running header or footer
    compare equal whatever page number they carry."""
    return tuple(w for w in words(line.get("text", "")) if not w.isdigit())


def running_lines(pages: list[dict], end: int) -> set[tuple[str, ...]]:
    """The first lines (end 0) or last lines (end -1) of the pages that recur as such on
    more than one page, as running headers and footers do (line_key)."""
    seen: dict[tuple[str, ...], set[int]] = {}
    for number, page in enumerate(pages):
        lines = page.get("lines", [])
        if lines:
            seen.setdefault(line_key(lines[end]), set()).add(number)
    return {key for key, numbers in seen.items() if key and len(numbers) > 1}


def last_paragraph(text: str) -> str:
    """The last paragraph of a text whose paragraphs are joined by line feeds that has
    words."""
    return next((p for p in reversed(text.split("\n")) if words(p)), "")


def follows_on_crossed_page(
    pages: list[dict], ended: str, crossing: str, after: str, occurrence: int = 0,
    occurrences: int = 1,
) -> bool:
    """Whether the reference shows a cell crossing from one page to the next and, on that next
    page, the next row's text right after the cell's.

    The crossing shows on a pair of pages when a line of the first ends with the end of the last
    paragraph of the text `ended` (paragraphs joined by line feeds; pdftotext may read the lines
    of the cells beside it in between, word-rules/E-row-break-fields) and a line of the second
    starts with the text `crossing`. The document has `occurrences` crossings with these texts,
    counted by their marks (one in a nested table is also one of the cell around it, and counts
    once), and this one comes `occurrence`-th of them (from 0, in document order): the crossing
    must show on as many pairs of pages, and the pair it shows on is the `occurrence`-th of them
    (word-rules/E-row-break-fields repeats one table for each case). A form that repeats its
    blocks without their crossing shows it on more pairs, and then nothing is shown. On that
    second page a line must start with the text `after` right after the lines that end with the
    end of `crossing`, below the crossing, and not be the page's last line when the last line of
    another page repeats it, as a running footer's does. And the page after must not start with
    the text `after`, past the lines that top it (the first lines that recur on other pages, and
    the lines that lie above the crossing on its page, such as a repeated header row): when it
    does, the next row may start there, and the line found is not the next row's."""
    ended_key = words(last_paragraph(ended))[-KEY_WORDS:]
    head_key = words(crossing)[:KEY_WORDS]
    tail_key = words(crossing)[-KEY_WORDS:]
    after_key = words(after)[:KEY_WORDS]
    if not (ended_key and head_key and after_key):
        return False
    shown = []
    for number, (before_page, page) in enumerate(zip(pages, pages[1:]), 1):
        earlier, earlier_starts = page_words(before_page)
        line_ends = earlier_starts[1:] + [len(earlier)]
        found, starts = page_words(page)
        crossed = [s for s in starts if found[s : s + len(head_key)] == head_key]
        if crossed and any(
            earlier[max(0, end - len(ended_key)) : end] == ended_key for end in line_ends
        ):
            shown.append((number, found, starts, crossed[0]))
    if len(shown) != occurrences or not 0 <= occurrence < occurrences:
        return False
    number, found, starts, crossed = shown[occurrence]
    lines = pages[number].get("lines", [])
    if number + 1 < len(pages):
        # What tops a page of the table: running headers, and the lines above the crossing
        # on its page, such as header rows that repeat on every page.
        headers = running_lines(pages, 0) | {
            line_key(line) for line, start in zip(lines, starts) if start < crossed
        }
        later = list(pages[number + 1].get("lines", []))
        while later and line_key(later[0]) in headers:
            later = later[1:]
        if page_words({"lines": later})[0][: len(after_key)] == after_key:
            return False
    footers = running_lines(pages, -1)
    for line, start in enumerate(starts):
        # A first line cannot lie below the crossing; a last one may be a running footer.
        if line == len(starts) - 1 and line_key(lines[line]) in footers:
            continue
        if (
            crossed < start
            and found[max(0, start - len(tail_key)) : start] == tail_key
            and found[start : start + len(after_key)] == after_key
        ):
            return True
    return False


def crossing_marks(
    cell: ElementTree.Element, hidden: Hiding = OWN_VANISH
) -> list[ElementTree.Element]:
    """The marks where a table cell crosses a page: each of its w:lastRenderedPageBreak marks
    but one that leads its first paragraph, which marks the start of its row or repeats a
    page (#410). A cell's crossing that row_repeats takes for a repeat is one still."""
    paragraphs = list(cell.iter(f"{W}p"))
    marks = list(cell.iter(f"{W}lastRenderedPageBreak"))
    if marks and paragraphs and leads(paragraphs[0], marks[0], hidden):
        marks = marks[1:]
    return marks


def crossing_pieces(cell: ElementTree.Element, hidden: Hiding = OWN_VANISH) -> list[str]:
    """The text a table cell shows (paragraph_text, its paragraphs joined by line feeds),
    cut at its crossing_marks. Empty when the cell crosses no page."""
    paragraphs = list(cell.iter(f"{W}p"))
    marks = crossing_marks(cell, hidden)
    if not marks:
        return []
    crossing_ids = {id(mark) for mark in marks}
    texts = []
    for paragraph in paragraphs:
        text, offsets = paragraph_text(paragraph, hidden)
        cuts = sorted(offset for mark, offset in offsets.items() if mark in crossing_ids)
        texts.append("\x00".join(text[a:b] for a, b in zip([0, *cuts], [*cuts, None])))
    return "\n".join(texts).split("\x00")


def crossing_key(pieces: list[str]) -> tuple[tuple[str, ...], tuple[str, ...]]:
    """The words follows_on_crossed_page finds a cell's last crossing by: those that end the
    text before it and those that start the text after it."""
    return (tuple(words(last_paragraph(pieces[-2]))[-KEY_WORDS:]),
            tuple(words(pieces[-1])[:KEY_WORDS]))


def next_row_repeats(
    root: ElementTree.Element, repeats: set[int], pages: list[dict],
    hidden: Hiding = OWN_VANISH,
) -> set[int]:
    """The ids of the w:lastRenderedPageBreak marks at the start of a table row that repeat
    the page its row before crosses in its last cell (#410).

    Word marks the start of the cell right after a cell that crosses a page, in document
    order. After the last cell of a row, that is the next row's first cell, though the next
    row goes on on the same page: paragraph 71 of business/contract-hhs-teaming-agreement
    goes on the sixth line of page 4. The marks alone do not tell that repeat from a next row
    that starts a page of its own, so the reference's pages decide, for a row before whose
    last cell crosses a page (crossing_marks). The mark repeats the page when, for a cell of
    that row that crosses a page, the pair of pages its last crossing shows on (a line of
    one page ending with the cell's words before the crossing and a line of the next
    starting with its words after it, follows_on_crossed_page) shows the next row's text
    further down that next page, starting the line right after the cell's, a line that is
    not the page's last when another page's last line repeats it; and the page after does
    not start with the next row's text past the lines that top it, where the next row may
    start instead. Any cell of the row may show it, since pdftotext reads the cells of a page
    as columns, each with what lies below it: the next row's text follows the first cell's
    lines (word-rules/E-row-break-fields). The next row's text is the text of the first
    paragraph of its first cell that shows words, from the mark on, without hidden, deleted
    and moved-away text (word-rules/E-row-break-hidden, word-rules/E-row-break-revisions).
    Every other such mark stays.
    """
    parents = {child: parent for parent in root.iter() for child in parent}

    def nearest(element: ElementTree.Element, tag: str) -> ElementTree.Element | None:
        while element in parents:
            element = parents[element]
            if element.tag == tag:
                return element
        return None

    # Each cell of the document that crosses a page: its text cut at its crossings, and the
    # last of them. A crossing in a nested table is also one of the cells around it, so
    # crossings are counted by their marks, each once.
    crossings = {}
    for cell in root.iter(f"{W}tc"):
        marks = crossing_marks(cell, hidden)
        if marks:
            crossings[id(cell)] = (crossing_pieces(cell, hidden), id(marks[-1]))
    order = {id(mark): n for n, mark in enumerate(root.iter(f"{W}lastRenderedPageBreak"))}
    found: set[int] = set()
    for table in root.iter(f"{W}tbl"):
        rows = [row for row in table.iter(f"{W}tr") if nearest(row, f"{W}tbl") is table]
        for previous, row in zip(rows, rows[1:]):
            cells = [c for c in previous.iter(f"{W}tc") if nearest(c, f"{W}tr") is previous]
            first = next((c for c in row.iter(f"{W}tc") if nearest(c, f"{W}tr") is row), None)
            if not cells or first is None or id(cells[-1]) not in crossings:
                continue
            paragraphs = list(first.iter(f"{W}p"))
            marks = [m for m in first.iter(f"{W}lastRenderedPageBreak") if id(m) not in repeats]
            if not paragraphs or not marks or not leads(paragraphs[0], marks[0], hidden):
                continue
            start_text, start_offsets = paragraph_text(paragraphs[0], hidden)
            texts = [start_text[start_offsets[id(marks[0])] :],
                     *(paragraph_text(p, hidden)[0] for p in paragraphs[1:])]
            after = next((text for text in texts if words(text)), "")
            for cell in cells:
                if id(cell) not in crossings:
                    continue
                piece, last = crossings[id(cell)]
                key = crossing_key(piece)
                same = {mark for other, mark in crossings.values() if crossing_key(other) == key}
                occurrence = sum(1 for mark in same if order[mark] < order[last])
                if follows_on_crossed_page(pages, piece[-2], piece[-1], after, occurrence,
                                           len(same)):
                    found.add(id(marks[0]))
                    break
    return found


def rendered_page_breaks(parts: dict[str, bytes], pages: list[dict] | None = None) -> list[dict]:
    """Word's page breaks: the w:lastRenderedPageBreak marks of a saved document, but for
    the repeats within a table row that row_repeats leaves out and, given the pages of its
    reference (geometry.json's "pages"), the repeats at the start of the next row that
    next_row_repeats finds there.

    Paragraphs are counted in document order from 0, table cells included; the offset is
    the number of characters of the text the paragraph shows before the mark
    (paragraph_text), and the texts around it are of that text too.
    """
    root = ElementTree.fromstring(parts["word/document.xml"])
    hidden = hiding(parts)
    repeats = row_repeats(root, hidden)
    if pages is not None:
        repeats |= next_row_repeats(root, repeats, pages, hidden)
    breaks = []
    for index, paragraph in enumerate(root.iter(f"{W}p")):
        text, offsets = paragraph_text(paragraph, hidden)
        marks = [offset for mark, offset in offsets.items() if mark not in repeats]
        for offset in marks:
            breaks.append(
                {
                    "paragraph": index,
                    "offset": offset,
                    "text_before": text[max(0, offset - 30) : offset],
                    "text_after": text[offset : offset + 30],
                }
            )
    return breaks


# Word's computed formatting (make-reference.ps1 format 3).

STORIES = {
    "main", "footnotes", "endnotes", "comments", "text-boxes", "even-pages-header",
    "primary-header", "even-pages-footer", "primary-footer", "first-page-header",
    "first-page-footer",
}
# make-reference.ps1's story for each kind of header and footer reference of a section.
HEADER_FOOTER_STORIES = {
    ("headerReference", "default"): "primary-header",
    ("headerReference", "first"): "first-page-header",
    ("headerReference", "even"): "even-pages-header",
    ("footerReference", "default"): "primary-footer",
    ("footerReference", "first"): "first-page-footer",
    ("footerReference", "even"): "even-pages-footer",
}
LINE_RULES = {"single", "one-and-a-half", "double", "at-least", "exactly", "multiple"}
ALIGNMENTS = {
    "left", "center", "right", "justify", "distribute", "justify-medium", "justify-high",
    "justify-low", "thai-justify",
}
COLOUR = re.compile(r"^(auto|[0-9A-F]{6})$")
OTHER = re.compile(r"^other-\d+$")
# Theme fonts as make-reference.ps1 classifies Word's font box placeholders: ST_Theme
# values (ECMA-376 Part 1, 17.18.96), or "unresolved". The placeholders themselves are in
# the language of Word's user interface and are refused.
THEMES = {
    f"{kind}{script}"
    for kind in ("major", "minor")
    for script in ("HAnsi", "Ascii", "EastAsia", "Bidi")
} | {"unresolved"}
# Theme colours as make-reference.ps1 names them: ST_ThemeColor (ECMA-376 Part 1, 17.18.97).
THEME_COLOURS = {
    "dark1", "light1", "dark2", "light2", "accent1", "accent2", "accent3", "accent4", "accent5",
    "accent6", "hyperlink", "followedHyperlink", "background1", "text1", "background2", "text2",
}
# make-reference.ps1's notes about runs: fixed sentences, never Word's own messages.
RUNS_NOTES = {
    "",
    "not collected: the paragraphs did not fit in the time budget",
    "left out: they took longer than the paragraphs",
    "left out: they did not fit in the time budget",
    "left out: reading them failed",
    "left out: Word failed the check of the run reader",
}
# Style names (Word allows 253 characters) and list labels.
STYLE_NAME = re.compile(r"^[^|\x00-\x1f]{1,253}$")
MAX_LIST_LABEL = 255
PARAGRAPH_FORMAT = (
    "left_indent", "right_indent", "first_line_indent", "space_before", "space_after",
    "space_before_auto", "space_after_auto", "line_spacing", "line_spacing_rule", "alignment",
)


def as_list(value: object, where: str) -> list:
    """A JSON array; ConvertTo-Json in Windows PowerShell 5.1 can write a one-element array
    as its element and an empty one as null."""
    if value is None:
        return []
    if isinstance(value, dict):
        return [value]
    if isinstance(value, list):
        return value
    raise ValueError(f"{where} is not a list")


def checked_number(value: object, where: str) -> float | int | None:
    if value is None or (isinstance(value, (int, float)) and not isinstance(value, bool)):
        return value
    raise ValueError(f"{where} is not a number")


def checked_flag(value: object, where: str) -> bool | None:
    if value is None or isinstance(value, bool):
        return value
    raise ValueError(f"{where} is not true, false or null")


def checked_font(font: object, where: str) -> dict:
    keys = {"name", "size", "bold", "italic", "color", "theme", "theme_color", "tint_shade"}
    if not isinstance(font, dict) or not set(font) <= keys:
        raise ValueError(f"{where} is not a font")
    name, theme = font.get("name"), font.get("theme")
    if name is not None and not (
        isinstance(name, str) and FONT.match(name) and not name.startswith("+")
    ):
        raise ValueError(f"{where}: unexpected font name")
    if theme is not None and not (isinstance(theme, str) and theme in THEMES):
        raise ValueError(f"{where}: unexpected theme font")
    if theme == "unresolved" and name is not None:
        raise ValueError(f"{where}: an unresolved theme font has a name")
    colour = font.get("color")
    if colour is not None and not (isinstance(colour, str) and COLOUR.match(colour)):
        raise ValueError(f"{where}: unexpected colour")
    out = {
        "name": name,
        "size": checked_number(font.get("size"), f"{where} size"),
        "bold": checked_flag(font.get("bold"), f"{where} bold"),
        "italic": checked_flag(font.get("italic"), f"{where} italic"),
        "color": colour,
    }
    if theme is not None:
        out["theme"] = theme
    theme_colour, tint_shade = font.get("theme_color"), font.get("tint_shade")
    if theme_colour is not None or tint_shade is not None:
        # A theme colour Word gave no RGB value for: its ST_ThemeColor name and Word's
        # TintAndShade, from -1 (darkest) to 1 (lightest).
        if not (isinstance(theme_colour, str) and theme_colour in THEME_COLOURS):
            raise ValueError(f"{where}: unexpected theme colour")
        if not (
            isinstance(tint_shade, (int, float))
            and not isinstance(tint_shade, bool)
            and -1 <= tint_shade <= 1
        ):
            raise ValueError(f"{where}: unexpected tint or shade")
        if colour is not None:
            raise ValueError(f"{where}: a theme colour next to an RGB colour")
        out["theme_color"] = theme_colour
        out["tint_shade"] = tint_shade
    return out


def is_on(element: ElementTree.Element | None) -> bool:
    """Whether an on/off property (ST_OnOff) is there and not turned off."""
    return element is not None and element.get(f"{W}val", "true") not in ("0", "false", "off")


def header_footer_stories(parts: dict[str, bytes]) -> set[str]:
    """The header and footer stories of a package that make-reference.ps1's formatting export
    reads, by its names: one for each kind of reference a section makes, a first-page one only
    in a section with w:titlePg, and an even-pages one only when the settings ask for
    w:evenAndOddHeaders. A first-page one that a later section only inherits is not counted,
    since the export does not read it."""
    main = main_document(parts)
    if main is None:
        return set()
    settings = document_part(parts, "settings")
    even = settings is not None and is_on(
        ElementTree.fromstring(settings).find(f"{W}evenAndOddHeaders")
    )
    stories = set()
    for section in ElementTree.fromstring(main).iter(f"{W}sectPr"):
        title = is_on(section.find(f"{W}titlePg"))
        for reference in section:
            kind = (reference.tag.removeprefix(W), reference.get(f"{W}type", "default"))
            story = HEADER_FOOTER_STORIES.get(kind)
            if story is None:
                continue
            if story.startswith("first-page") and not title:
                continue
            if story.startswith("even-pages") and not even:
                continue
            stories.add(story)
    return stories


def read_formatting(data: bytes) -> dict:
    """make-reference.ps1's formatting export, every field checked; raises ValueError."""
    export = json.loads(data.decode("utf-8-sig"))
    if not isinstance(export, dict) or export.get("format") != 1:
        raise ValueError("not a formatting export of format 1")
    for key in ("complete", "runs"):
        if not isinstance(export.get(key), bool):
            raise ValueError(f"{key} is not true or false")
    note = export.get("runs_note", "")
    if not isinstance(note, str) or note not in RUNS_NOTES:
        raise ValueError("unexpected runs_note")
    stories = []
    for s_index, story in enumerate(as_list(export.get("stories"), "stories")):
        where = f"story {s_index}"
        if not isinstance(story, dict) or not isinstance(story.get("story"), str) or (
            story["story"] not in STORIES
        ):
            raise ValueError(f"{where} is not a known story")
        instance = story.get("instance")
        if not isinstance(instance, int) or isinstance(instance, bool) or instance < 0:
            raise ValueError(f"{where}: instance is not a count")
        paragraphs = []
        listed = as_list(story.get("paragraphs"), f"{where} paragraphs")
        for p_index, paragraph in enumerate(listed):
            at = f"{where} paragraph {p_index}"
            if not isinstance(paragraph, dict) or paragraph.get("index") != p_index:
                raise ValueError(f"{at} is not paragraph {p_index}")
            text, style = paragraph.get("text"), paragraph.get("style")
            if not isinstance(text, str) or len(text) > 60:
                raise ValueError(f"{at}: text is not an excerpt")
            if style is not None and not (isinstance(style, str) and STYLE_NAME.match(style)):
                raise ValueError(f"{at}: unexpected style name")
            rule, alignment = paragraph.get("line_spacing_rule"), paragraph.get("alignment")
            if not (isinstance(rule, str) and (rule in LINE_RULES or OTHER.match(rule))):
                raise ValueError(f"{at}: unexpected line spacing rule")
            if not (
                isinstance(alignment, str) and (alignment in ALIGNMENTS or OTHER.match(alignment))
            ):
                raise ValueError(f"{at}: unexpected alignment")
            label, level = paragraph.get("list_string"), paragraph.get("list_level")
            if not isinstance(label, str) or len(label) > MAX_LIST_LABEL:
                raise ValueError(f"{at}: list_string is not a label")
            if level is not None and (not isinstance(level, int) or isinstance(level, bool)):
                raise ValueError(f"{at}: list_level is not a level")
            paragraph_format: dict[str, object] = {}
            for key in PARAGRAPH_FORMAT:
                value = paragraph.get(key)
                if key.endswith("_auto"):
                    paragraph_format[key] = checked_flag(value, f"{at} {key}")
                elif key in ("line_spacing_rule", "alignment"):
                    paragraph_format[key] = value  # checked above
                else:
                    paragraph_format[key] = checked_number(value, f"{at} {key}")
            checked = {
                "index": p_index,
                "text": text,
                "style": style,
                "style_builtin": checked_flag(
                    paragraph.get("style_builtin"), f"{at} style_builtin"
                ),
                "format": paragraph_format,
                "list_string": label,
                "list_level": level,
                "font": checked_font(paragraph.get("font"), f"{at} font"),
            }
            if "runs" in paragraph:
                runs = []
                for r_index, run in enumerate(as_list(paragraph["runs"], f"{at} runs")):
                    length = run.get("length") if isinstance(run, dict) else None
                    if not isinstance(length, int) or isinstance(length, bool) or length < 1:
                        raise ValueError(f"{at} run {r_index}: length is not a count")
                    runs.append((length, checked_font(run.get("font"), f"{at} run {r_index} font")))
                checked["runs"] = runs
            paragraphs.append(checked)
        stories.append({"story": story["story"], "instance": instance, "paragraphs": paragraphs})
    return {
        "complete": export["complete"],
        "runs": export["runs"],
        "runs_note": export.get("runs_note", ""),
        "stories": stories,
    }


def alnum(text: str) -> str:
    return re.sub(r"\W+", "", text)


def hidden_mark(paragraph: ElementTree.Element) -> bool:
    """Whether the paragraph's own formatting hides its mark (w:vanish in w:pPr/w:rPr)."""
    vanish = paragraph.find(f"{W}pPr/{W}rPr/{W}vanish")
    return vanish is not None and vanish.get(f"{W}val", "true") not in ("0", "false", "off")


def body_paragraph_styles(
    parts: dict[str, bytes],
) -> list[tuple[str, str | None, str | None]]:
    """(text, style id, style name) of the paragraphs of the body in order, the order of
    Word's main story: text boxes, alternative content and notes are stories of their own.
    Word's Paragraphs also count the end-of-row mark of every table row, which has no w:p;
    it is ("", None, None) here, after the row's cells. They fold an empty paragraph whose
    mark is hidden into the paragraph after it, and so does this list; that paragraph gets
    no style, since Word gives it the formatting of the first paragraph folded into it. The
    style is None where the copy does not say which one Word applied."""
    root = ElementTree.fromstring(parts["word/document.xml"])
    styles = None
    if "word/styles.xml" in parts:
        styles = ElementTree.fromstring(parts["word/styles.xml"])
    names, defaults = {}, []
    for style in styles.iter(f"{W}style") if styles is not None else ():
        if style.get(f"{W}type") != "paragraph":
            continue
        style_id = style.get(f"{W}styleId", "")
        name = style.find(f"{W}name")
        names[style_id] = name.get(f"{W}val", style_id) if name is not None else style_id
        if style.get(f"{W}default") in ("1", "true", "on"):
            defaults.append(style_id)
    # A paragraph without w:pStyle has the default paragraph style. When the copy marks none,
    # or more than one (word-rules/E-default-paragraph-style asks which Word takes), it does
    # not say which style Word applied, and a guess would contradict Word's own (#149).
    default = defaults[0] if len(defaults) == 1 else None
    MC = "{http://schemas.openxmlformats.org/markup-compatibility/2006}"
    other_stories = (f"{W}txbxContent", f"{MC}AlternateContent")
    out = []
    folding = False

    def own_text(element: ElementTree.Element) -> str:
        """The text of a paragraph without the text of the text boxes it anchors."""
        text = element.text or "" if element.tag == f"{W}t" else ""
        for child in element:
            if child.tag not in other_stories:
                text += own_text(child)
        return text

    def walk(element: ElementTree.Element) -> None:
        nonlocal folding
        for child in element:
            if child.tag in other_stories:
                continue
            if child.tag == f"{W}p":
                text = own_text(child)
                # In business/report-hhs-usability-test-plan, two empty list paragraphs with
                # a hidden mark come before the Heading3 paragraph "Impact". Word's export has
                # one entry for the three, with the text of "Impact" and the indents, spacing
                # and list label of the first: Word drew "Impact" as Heading 3, unnumbered.
                if not text and hidden_mark(child):
                    folding = True
                    continue
                style = child.find(f"{W}pPr/{W}pStyle")
                style_id = style.get(f"{W}val", default) if style is not None else default
                if folding:
                    style_id, folding = None, False
                out.append((text, style_id, names.get(style_id, style_id)))
                walk(child)  # a text box inside is skipped above
            elif child.tag == f"{W}tr":
                walk(child)
                out.append(("", None, None))
            else:
                walk(child)

    body = root.find(f"{W}body")
    walk(body if body is not None else root)
    return out


def compact_formatting(
    export: dict, parts: dict[str, bytes], document: str, made_with: str
) -> tuple[dict, str]:
    """The committed form: fonts and paragraph formats in tables that paragraphs and runs
    point into, body paragraphs with their style id and name from the re-saved copy.
    Returns the object and a note for SOURCES.md."""
    fonts: list[dict] = []
    formats: list[dict] = []
    font_index: dict[str, int] = {}
    format_index: dict[str, int] = {}

    def index_of(table: list, index: dict, value: dict) -> int:
        key = json.dumps(value, sort_keys=True)
        if key not in index:
            index[key] = len(table)
            table.append(value)
        return index[key]

    xml = body_paragraph_styles(parts)
    main = [s for s in export["stories"] if s["story"] == "main"]
    styles_aligned = False
    if len(main) == 1 and len(main[0]["paragraphs"]) == len(xml):
        styles_aligned = all(
            alnum(xml_text).startswith(alnum(p["text"])[:20])
            for p, (xml_text, _, _) in zip(main[0]["paragraphs"], xml)
        )
    stories = []
    for story in export["stories"]:
        paragraphs = []
        for number, paragraph in enumerate(story["paragraphs"]):
            out = {"index": paragraph["index"], "text": paragraph["text"]}
            if paragraph["style"] is not None:
                out["style"] = paragraph["style"]
            # Left out when Word could not say, so that it differs from a built-in style.
            if paragraph["style_builtin"] is not None:
                out["style_builtin"] = paragraph["style_builtin"]
            if story["story"] == "main" and styles_aligned and xml[number][1] is not None:
                out["style_id"], out["style_name"] = xml[number][1], xml[number][2]
            out["format"] = index_of(formats, format_index, paragraph["format"])
            if paragraph["list_string"]:
                out["list_string"] = paragraph["list_string"]
                out["list_level"] = paragraph["list_level"]
            out["font"] = index_of(fonts, font_index, paragraph["font"])
            if "runs" in paragraph:
                out["runs"] = [
                    [length, index_of(fonts, font_index, font)]
                    for length, font in paragraph["runs"]
                ]
            paragraphs.append(out)
        stories.append(
            {"story": story["story"], "instance": story["instance"], "paragraphs": paragraphs}
        )
    result = {
        "format": FORMATTING_FORMAT,
        "document": document,
        "made_with": made_with,
        "units": "points",
        "complete": export["complete"],
        "runs": export["runs"],
        "runs_note": export["runs_note"],
        "styles_from_resaved_copy": styles_aligned,
        "fonts": fonts,
        "paragraph_formats": formats,
        "stories": stories,
    }
    return result, formatting_note(result)


SIZE_RUNS_NOTE = "left out to keep the file under 1 MB"


def formatting_note(result: dict) -> str:
    """SOURCES.md's note on a committed formatting.json, made from the file itself, so that
    tests/corpus-tools can check the two agree."""
    count = sum(len(story["paragraphs"]) for story in result["stories"])
    note = f"formatting as Word computes it: {count} paragraphs"
    if result["runs"]:
        note += ", with runs"
    elif result["runs_note"] == SIZE_RUNS_NOTE:
        note += ", runs left out (size)"
    else:
        note += ", without runs"
    if not result["complete"]:
        note += ", incomplete (time budget)"
    if not result["styles_from_resaved_copy"]:
        note += ", body styles not matched to the re-saved copy"
    return note


def formatting_bytes(result: dict) -> bytes:
    return (json.dumps(result, ensure_ascii=False, separators=(",", ":")) + "\n").encode("utf-8")


def geometry_text(geometry: dict) -> str:
    """The text of geometry.json: every value on a line of its own, as indented JSON, but with
    no indentation, which would make the file nearly twice as large. officewright-layout's
    tests read the lines of text and the boxes after them line by line."""
    return json.dumps(geometry, indent=0, separators=(",", ": "), ensure_ascii=False) + "\n"


def within_size(result: dict, note: str) -> tuple[bytes, str]:
    """The committed bytes; runs are dropped from a document that would pass the limit."""
    data = formatting_bytes(result)
    if len(data) > MAX_FORMATTING_BYTES and result["runs"]:
        paragraphs = [p for story in result["stories"] for p in story["paragraphs"]]
        for paragraph in paragraphs:
            paragraph.pop("runs", None)
        # Fonts only runs used go with them.
        used = sorted({paragraph["font"] for paragraph in paragraphs})
        renumbered = {old: new for new, old in enumerate(used)}
        result["fonts"] = [result["fonts"][old] for old in used]
        for paragraph in paragraphs:
            paragraph["font"] = renumbered[paragraph["font"]]
        result["runs"] = False
        result["runs_note"] = SIZE_RUNS_NOTE
        note = formatting_note(result)
        data = formatting_bytes(result)
    if len(data) > MAX_FORMATTING_BYTES:
        raise Refused(f"{result['document']}: formatting.json would be {len(data)} bytes")
    return data, note



def pdf_privacy_problems(info: str, xmp: str, data: bytes) -> list[str]:
    """Personal data in a PDF: the Author entry, XMP creator fields, profile paths."""
    problems = []
    for line in info.splitlines():
        key, _, value = line.partition(":")
        if key.strip() == "Author" and value.strip() not in ALLOWED_NAMES:
            problems.append(f"PDF Author is {value.strip()!r}")
    if xmp.strip():
        for tag in ("dc:creator", "pdf:Author", "xmp:Author"):
            for match in re.finditer(rf"<{tag}>(.*?)</{tag}>", xmp, re.S):
                names = re.findall(r"<rdf:li[^>]*>(.*?)</rdf:li>", match.group(1), re.S)
                for name in names or [match.group(1)]:
                    if name.strip() not in ALLOWED_NAMES:
                        problems.append(f"PDF XMP {tag} is {name.strip()!r}")
    if PROFILE_PATH.search(data):
        problems.append("PDF contains a user profile path")
    return problems


# The link annotations and named destinations of a reference PDF (#569), from qpdf --json=2:
# where Word puts a link's rectangle, and where a bookmark's destination is.

# How qpdf's JSON writes a reference to an object: "12 0 R".
OBJECT_REFERENCE = re.compile(r"\d+ \d+ R")
# A URI that is a local path without the file: scheme: a drive (C:\, C:/) or a share (\\host).
LOCAL_PATH = re.compile(r"[A-Za-z]:[\\/]|\\\\")


def pdf_string(value: object) -> str | None:
    """A PDF string of qpdf's JSON, or None for another value: qpdf gives text it can read
    (PDFDocEncoding, or UTF-16 with its mark) after u:, other bytes in hexadecimal after b:,
    read here as Latin-1."""
    if not isinstance(value, str):
        return None
    if value.startswith("u:"):
        return value[2:]
    if value.startswith("b:"):
        try:
            return bytes.fromhex(value[2:]).decode("latin-1")
        except ValueError:
            return None
    return None


class PdfObjects:
    """The objects of qpdf --json=2 output, with references resolved."""

    def __init__(self, text: str):
        try:
            data = json.loads(text)
            objects = data["qpdf"][1]
        except (json.JSONDecodeError, KeyError, IndexError, TypeError) as error:
            raise ValueError(f"not qpdf's JSON of a PDF: {error}") from error
        if not isinstance(objects, dict):
            raise ValueError("not qpdf's JSON of a PDF: no objects")
        self.objects = objects

    def get(self, value: object, depth: int = 0) -> object:
        """value, or the object it refers to (a chain of references is followed a little)."""
        while isinstance(value, str) and OBJECT_REFERENCE.fullmatch(value) and depth < 8:
            entry = self.objects.get(f"obj:{value}")
            value = entry.get("value") if isinstance(entry, dict) else None
            depth += 1
        return value

    def dict(self, value: object) -> dict:
        found = self.get(value)
        return found if isinstance(found, dict) else {}

    def list(self, value: object) -> list:
        found = self.get(value)
        return found if isinstance(found, list) else []

    def number(self, value: object) -> float | None:
        found = self.get(value)
        if isinstance(found, bool) or not isinstance(found, (int, float)):
            return None
        return float(found)

    def pages(self) -> list[tuple[str, dict, list[float]]]:
        """The pages in order: each one's reference, dictionary and MediaBox, as the page
        inherits it. The MediaBox, not the CropBox, is the box pdftotext -bbox-layout and
        pdftoppm measure from as the importer runs them; a page they would turn (its /Rotate,
        as inherited, not a multiple of 360) is refused, as no box of geometry.json is
        turned."""
        trailer = self.objects.get("trailer")
        trailer = trailer.get("value") if isinstance(trailer, dict) else None
        if not isinstance(trailer, dict):
            raise ValueError("the PDF has no trailer")
        root = self.dict(self.dict(trailer).get("/Root")).get("/Pages")
        found, seen = [], set()
        stack = [(root, {})]
        while stack:
            reference, inherited = stack.pop()
            if not isinstance(reference, str) or reference in seen or len(seen) > 100_000:
                continue
            seen.add(reference)
            node = self.dict(reference)
            if not node:
                # A reference to an object qpdf's JSON lacks: the page count tells.
                continue
            boxes = dict(inherited)
            box = [self.number(v) for v in self.list(node.get("/MediaBox"))]
            if len(box) == 4 and all(v is not None for v in box):
                boxes["/MediaBox"] = box
            if "/Rotate" in node:
                boxes["/Rotate"] = self.number(node.get("/Rotate"))
            if self.get(node.get("/Type")) == "/Pages":
                kids = self.list(node.get("/Kids"))
                stack.extend((kid, boxes) for kid in reversed(kids))
            else:
                box = boxes.get("/MediaBox")
                if box is None:
                    raise ValueError(f"page {len(found) + 1} has no MediaBox")
                rotate = boxes.get("/Rotate", 0.0)
                if rotate is None:
                    raise ValueError(f"page {len(found) + 1} has a /Rotate that is no number")
                if rotate % 360 != 0:
                    raise ValueError(f"page {len(found) + 1} is turned (/Rotate {rotate:g})")
                found.append((reference, node, box))
        return found


def top_left(box: list[float], x: float, y: float) -> tuple[float, float]:
    """A point of PDF user space in points from the page box's top left, y downwards, as the
    line boxes of pdftotext are."""
    left, top = min(box[0], box[2]), max(box[1], box[3])
    return round(x - left, 3), round(top - y, 3)


def destination(objects: PdfObjects, value: object, page_numbers: dict[str, int],
                boxes: dict[str, list[float]]) -> dict | None:
    """A destination: an explicit one ([page /XYZ left top zoom] and the other fits) on one of
    the PDF's pages, as its page, fit and the place it names in points from the top left, or a
    named one; None for anything else."""
    found = objects.get(value)
    if isinstance(found, dict) and "/D" in found:
        found = objects.get(found["/D"])
    name = pdf_string(found)
    if name is not None:
        return {"name": name}
    if isinstance(found, str) and found.startswith("/"):
        return {"name": found[1:]}
    if not isinstance(found, list) or not found:
        return None
    page_ref = found[0]
    page = page_numbers.get(page_ref) if isinstance(page_ref, str) else None
    if page is None:
        # Not one of the PDF's pages: no destination the reader can record.
        return None
    fit = objects.get(found[1]) if len(found) > 1 else None
    out: dict = {"page": page, "fit": fit[1:] if isinstance(fit, str) else None}
    box = boxes[page_ref]
    if fit == "/XYZ":
        left = objects.number(found[2]) if len(found) > 2 else None
        top = objects.number(found[3]) if len(found) > 3 else None
        x, y = top_left(box, left if left is not None else box[0],
                        top if top is not None else box[3])
        out["x"] = None if left is None else x
        out["y"] = None if top is None else y
    return out


def link_target(objects: PdfObjects, annotation: dict, number: int,
                page_numbers: dict[str, int], boxes: dict[str, list[float]]) -> dict:
    """What a link on page number goes to: a URI, a destination, or the kind of action it
    runs. A file: URI, or a local path written without that scheme (a drive or a share), is
    recorded as file: alone, since its path names a folder of the machine Word ran on. A URI
    action without a URI, and a destination that is none, are refused."""
    action = objects.dict(annotation.get("/A"))
    kind = objects.get(action.get("/S")) if action else None
    if kind == "/URI":
        uri = pdf_string(objects.get(action.get("/URI")))
        if uri is None:
            raise ValueError(f"a link on page {number} has a URI action without a URI")
        if uri.lstrip().lower().startswith("file:") or LOCAL_PATH.match(uri.lstrip()):
            return {"uri": "file:"}
        return {"uri": uri}
    if kind == "/GoTo" or (not action and "/Dest" in annotation):
        value = action.get("/D") if kind == "/GoTo" else annotation.get("/Dest")
        target = destination(objects, value, page_numbers, boxes)
        if target is None:
            raise ValueError(f"a link on page {number} goes to no destination")
        return {"dest": target}
    if action:
        return {"action": kind[1:] if isinstance(kind, str) else None}
    return {}


def named_destinations(objects: PdfObjects, page_numbers: dict[str, int],
                       boxes: dict[str, list[float]]) -> list[dict]:
    """The named destinations of the catalog's /Dests dictionary and of the /Dests name
    tree of its /Names, in name order. A value that is no destination array or dictionary
    (ISO 32000-1 12.3.2.3), such as another name, and one whose page is none of the PDF's
    pages, are refused."""
    trailer = objects.objects.get("trailer", {}).get("value", {})
    catalog = objects.dict(trailer.get("/Root") if isinstance(trailer, dict) else None)
    found: dict[str, object] = {}
    for key, value in objects.dict(catalog.get("/Dests")).items():
        found[key[1:]] = value
    stack, seen = [objects.dict(catalog.get("/Names")).get("/Dests")], set()
    while stack:
        node_ref = stack.pop()
        if isinstance(node_ref, str):
            if node_ref in seen:
                continue
            seen.add(node_ref)
        node = objects.dict(node_ref)
        names = objects.list(node.get("/Names"))
        for at in range(0, len(names) - 1, 2):
            name = pdf_string(objects.get(names[at]))
            if name is not None:
                found[name] = names[at + 1]
        stack.extend(objects.list(node.get("/Kids")))
    out = []
    for name in sorted(found):
        target = destination(objects, found[name], page_numbers, boxes)
        if target is None or "name" in target:
            raise ValueError(f"the named destination {name} is not a destination")
        out.append({"name": name, **target})
    return out


def pdf_links(text: str, page_count: int) -> tuple[list[dict], list[dict]]:
    """The link annotations of every page (its number, rectangle and quadrilaterals in
    points from the top left of its MediaBox, and target) and the named destinations of a
    PDF of page_count pages, from qpdf --json=2. A page tree that does not hold those pages
    is refused, and so are malformed quadrilaterals."""
    objects = PdfObjects(text)
    pages = objects.pages()
    if len(pages) != page_count:
        raise ValueError(f"the page tree of qpdf's JSON holds {len(pages)} pages, not "
                         f"{page_count}")
    page_numbers = {reference: n for n, (reference, _, _) in enumerate(pages, 1)}
    boxes = {reference: box for reference, _, box in pages}
    links = []
    for number, (_, page, box) in enumerate(pages, 1):
        for annotation_ref in objects.list(page.get("/Annots")):
            annotation = objects.dict(annotation_ref)
            if objects.get(annotation.get("/Subtype")) != "/Link":
                continue
            rect = [objects.number(v) for v in objects.list(annotation.get("/Rect"))]
            if len(rect) != 4 or any(v is None for v in rect):
                raise ValueError(f"a link on page {number} has no rectangle")
            (x0, y0), (x1, y1) = top_left(box, rect[0], rect[1]), top_left(box, rect[2], rect[3])
            link = {"page": number, "box": [min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)]}
            if "/QuadPoints" in annotation:
                quads = [objects.number(v) for v in objects.list(annotation.get("/QuadPoints"))]
                if not quads or len(quads) % 8 != 0 or any(v is None for v in quads):
                    raise ValueError(f"a link on page {number} has malformed /QuadPoints")
                link["quad_points"] = [list(top_left(box, quads[k], quads[k + 1]))
                                       for k in range(0, len(quads), 2)]
            link.update(link_target(objects, annotation, number, page_numbers, boxes))
            links.append(link)
    return links, named_destinations(objects, page_numbers, boxes)


def link_privacy_problems(links: list[dict], destinations: list[dict]) -> list[str]:
    """Profile paths in the URIs and names the links and destinations record."""
    texts = [link.get("uri") for link in links]
    texts += [(link.get("dest") or {}).get("name") for link in links]
    texts += [target.get("name") for target in destinations]
    return ["a link of the PDF names a user profile path"
            for value in texts if value and PROFILE_PATH.search(value.encode())][:1]


def pdf_pages(info: str) -> int:
    match = re.search(r"^Pages:\s+(\d+)\s*$", info, re.M)
    if not match:
        raise Refused("pdfinfo reports no page count")
    return int(match.group(1))


# The font types pdffonts prints, longest first so that "Type 1C" is not read as "Type 1".
# Each may carry a two-letter suffix in brackets for an OpenType wrapper.
PDFFONTS_TYPES = (
    "CID TrueType",
    "CID Type 0C",
    "CID Type 0",
    "TrueType",
    "Type 1C",
    "Type 1",
    "Type 3",
    "unknown",
)
# A pdffonts row: name, type, encoding, emb, sub, uni, and the object number and generation,
# or "[none]" for a font dictionary that is not an object of its own. A long name pushes the
# columns aside, and a name may hold spaces (a "#20" in the PDF), so the row is read by the
# known types rather than by column positions.
# The name is the shortest prefix before a known type. A name whose last word is "CID" and that
# fills its column (36 characters or more) loses that word to the type "CID TrueType"; the
# emb column is still read right, so such a font is never missed, only named short in a
# refusal. pdffonts adds a bracketed suffix of two capitals to the type of an OpenType font.
PDFFONTS_ROW = re.compile(
    r"^(?P<name>.+?)\s+(?:" + "|".join(map(re.escape, PDFFONTS_TYPES)) + r")(?: \([A-Z]{2}\))?"
    r"\s+\S+\s+(?P<emb>yes|no)\s+(?:yes|no)\s+(?:yes|no)\s+(?:\[none\]|\d+\s+\d+)\s*$"
)


def not_embedded(pdffonts: str) -> list[str]:
    """Fonts pdffonts lists with emb = no; a row it cannot read is refused, since it might
    hide one."""
    lines = pdffonts.splitlines()
    rule = next((i for i, line in enumerate(lines) if line.startswith("---")), None)
    if rule is None:
        return []
    names = []
    for line in lines[rule + 1 :]:
        if not line.strip():
            continue
        row = PDFFONTS_ROW.match(line)
        if not row:
            raise Refused(f"cannot read this pdffonts row: {line!r}")
        if row["emb"] == "no":
            names.append(re.sub(r"^[A-Z]{6}\+", "", row["name"]))
    return sorted(set(names))


FONT_SUFFIXES = {".ttf", ".otf", ".ttc", ".otc"}
SFNT_VERSIONS = {b"\x00\x01\x00\x00", b"OTTO", b"true"}


class FontFormatError(ValueError):
    """A file in a --font-dir folder that is not a font this script reads; it is skipped."""


@dataclass(frozen=True)
class FontFace:
    """One face of a font file in a --font-dir folder."""

    path: Path
    # The face's index in a collection (.ttc), 0 in a single font.
    index: int
    collection: bool
    postscript: str
    full_name: str
    version: str
    # CFF outlines, which a PDF embeds as /FontFile3 /Subtype /OpenType.
    cff: bool


def name_strings(table: bytes) -> dict[int, str]:
    """The strings of a name table by name ID, in US English where the font has it."""
    if len(table) < 6:
        raise FontFormatError("name table too short")
    count, storage = struct.unpack(">HH", table[2:6])
    best: dict[int, tuple[int, str]] = {}
    for record in range(count):
        start = 6 + 12 * record
        if start + 12 > len(table):
            raise FontFormatError("name records past the end of the table")
        platform, encoding, language, name_id, length, offset = struct.unpack(
            ">HHHHHH", table[start : start + 12]
        )
        data = table[storage + offset : storage + offset + length]
        if len(data) != length:
            continue
        if platform == 3 and encoding in (0, 1, 10):
            rank = 3 if language == 0x409 else 2
            text = data.decode("utf-16-be", errors="replace")
        elif platform == 1 and encoding == 0:
            rank, text = 1, data.decode("mac_roman")
        else:
            continue
        if rank > best.get(name_id, (0, ""))[0]:
            best[name_id] = (rank, text.strip())
    return {name_id: text for name_id, (_, text) in best.items()}


def table_directory(read: Callable[[int, int], bytes], offset: int) -> dict[bytes, tuple[int, int]]:
    """The tables of the face whose offset table is at offset: tag -> (offset, length)."""
    if read(offset, 4) not in SFNT_VERSIONS:
        raise FontFormatError("not a TrueType or OpenType font")
    (count,) = struct.unpack(">H", read(offset + 4, 2))
    records = read(offset + 12, 16 * count)
    tables = {}
    for start in range(0, len(records), 16):
        tag, _, table_offset, length = struct.unpack(">4sIII", records[start : start + 16])
        tables[tag] = (table_offset, length)
    return tables


def font_faces(path: Path) -> list[FontFace]:
    """The faces of a font file, read from its table directories and name tables only."""
    with path.open("rb") as file:

        def read(offset: int, size: int) -> bytes:
            file.seek(offset)
            data = file.read(size)
            if len(data) != size:
                raise FontFormatError("truncated")
            return data

        collection = read(0, 4) == b"ttcf"
        if collection:
            (count,) = struct.unpack(">I", read(8, 4))
            if count > 1024:
                raise FontFormatError("implausible collection")
            offsets = struct.unpack(f">{count}I", read(12, 4 * count))
        else:
            offsets = (0,)
        faces = []
        for index, offset in enumerate(offsets):
            tables = table_directory(read, offset)
            if b"name" not in tables:
                continue
            names = name_strings(read(*tables[b"name"]))
            postscript = names.get(6, "")
            if not postscript:
                continue
            faces.append(
                FontFace(
                    path=path,
                    index=index,
                    collection=collection,
                    postscript=postscript,
                    full_name=names.get(4, postscript),
                    version=names.get(5, ""),
                    cff=b"CFF " in tables or b"CFF2" in tables,
                )
            )
        return faces


def font_index(directories: list[Path]) -> dict[str, list[FontFace]]:
    """The faces in the folders by PostScript name; files that are no fonts are skipped."""
    index: dict[str, list[FontFace]] = {}
    for directory in directories:
        if not directory.is_dir():
            raise Refused(f"--font-dir {directory} is not a folder")
        try:
            paths = sorted(directory.iterdir())
        except OSError as error:
            raise Refused(f"--font-dir {directory} cannot be listed: {error}") from error
        for path in paths:
            if path.suffix.lower() not in FONT_SUFFIXES or not path.is_file():
                continue
            try:
                faces = font_faces(path)
            except (OSError, FontFormatError, struct.error):
                continue
            for face in faces:
                index.setdefault(face.postscript, []).append(face)
    return index


def face_bytes(face: FontFace) -> bytes:
    """The face as a font file of its own: the file itself, or the face cut out of a
    collection, with its tables copied after a new table directory."""
    data = face.path.read_bytes()
    if not face.collection:
        return data
    (offset,) = struct.unpack(">I", data[12 + 4 * face.index : 16 + 4 * face.index])

    def read(start: int, size: int) -> bytes:
        chunk = data[start : start + size]
        if len(chunk) != size:
            raise FontFormatError("truncated")
        return chunk

    tables = sorted(table_directory(read, offset).items())
    count = len(tables)
    power = 1 << (count.bit_length() - 1)
    header = read(offset, 4) + struct.pack(
        ">HHHH", count, power * 16, power.bit_length() - 1, count * 16 - power * 16
    )
    position = 12 + 16 * count
    directory, body = b"", b""
    head = None
    for tag, (start, length) in tables:
        padded = bytearray(read(start, length).ljust((length + 3) // 4 * 4, b"\0"))
        if tag == b"head" and length >= 12:
            # checkSumAdjustment is computed over the whole file with itself at zero.
            padded[8:12] = b"\0\0\0\0"
            head = position + len(body) + 8
        directory += struct.pack(">4sIII", tag, checksum32(padded), position + len(body), length)
        body += padded
    font = bytearray(header + directory + body)
    if head is not None:
        font[head : head + 4] = struct.pack(">I", (0xB1B0AFBA - checksum32(font)) & 0xFFFFFFFF)
    return bytes(font)


def checksum32(data: bytes) -> int:
    """The OpenType table checksum: the sum of big-endian 32-bit words, zero-padded."""
    padded = bytes(data).ljust((len(data) + 3) // 4 * 4, b"\0")
    return sum(struct.unpack(f">{len(padded) // 4}I", padded)) & 0xFFFFFFFF


# Fonts the PDF names that Windows draws with another installed font, by the PostScript name
# of the face it draws them with. Windows' FontSubstitutes registry key maps Helvetica to
# Arial, and Word lays such text out with Arial: the widths in Word's PDFs for Helvetica are
# Arial's, and those for Helvetica,Bold are Arial Bold's, a real bold face of weight 700
# (business/contract-hhs-teaming-agreement, K2 run). After the comma, Word names the style of
# the face it substituted. Only the names Word's PDFs have shown are listed.
SUBSTITUTES = {
    "Helvetica": "ArialMT",
    "Helvetica,Bold": "Arial-BoldMT",
}


@dataclass(frozen=True)
class DrawnFont:
    """A font the PDF does not embed, and the face the rasters draw it with."""

    name: str
    face: FontFace
    data: bytes
    # The PostScript name of the face Windows substitutes for the font, if it does.
    substitute: str = ""

    def describe(self) -> dict:
        entry = {
            "font": self.name,
            "full_name": self.face.full_name,
            "version": self.face.version,
            "sha256": hashlib.sha256(self.face.path.read_bytes()).hexdigest(),
        }
        if self.substitute:
            entry["windows_substitute"] = self.substitute
        if self.face.collection:
            entry["face_in_collection"] = self.face.index
        return entry


def drawn_font(name: str, index: dict[str, list[FontFace]]) -> DrawnFont:
    """The face for a font the PDF names without embedding it; refused unless exactly one."""
    if not FONT.match(name):
        raise Refused(f"{name!r}: unexpected font name in the PDF")
    substitute = SUBSTITUTES.get(name, "")
    postscript = substitute or name
    if "," in postscript:
        raise Refused(
            f"{name}: Word names a style it synthesizes after the comma, which an embedded "
            "face would lose"
        )
    faces = index.get(postscript, [])
    if not faces:
        wanted = "that PostScript name"
        if substitute:
            wanted = f"the PostScript name {substitute}, which Windows draws it with"
        raise Refused(
            f"{name} is not embedded in the PDF, and no --font-dir folder has a font with "
            f"{wanted} (under WSL: /mnt/c/Windows/Fonts, and "
            "/mnt/c/Users/<name>/AppData/Local/Microsoft/Windows/Fonts for fonts installed "
            "for one user)"
        )
    by_content = {}
    unreadable = []
    for face in faces:
        try:
            by_content.setdefault(face_bytes(face), face)
        except (OSError, FontFormatError, struct.error):
            unreadable.append(face.path.name)
    if unreadable:
        raise Refused(f"{name}: the font file cannot be read: {', '.join(sorted(unreadable))}")
    if len(by_content) > 1:
        files = ", ".join(sorted({face.path.name for face in faces}))
        raise Refused(f"{name}: --font-dir folders hold different fonts of that name: {files}")
    ((data, face),) = by_content.items()
    if not FONT.match(face.full_name) or not FONT_VERSION.match(face.version):
        raise Refused(
            f"{name}: unexpected name or version in {face.path.name}: "
            f"{face.full_name!r}, {face.version!r}"
        )
    return DrawnFont(name, face, data, substitute)


def embedding_update(objects: dict, fonts: dict[str, bytes], cff: dict[str, bool]) -> dict:
    """A qpdf JSON update that embeds each font file into the font descriptors that name
    the font and embed nothing; fonts maps the PDF font name to the bytes of the file to
    embed. The bytes go into the update itself, so qpdf opens no other file: Ubuntu 26.04's
    AppArmor profile for qpdf lets it open only .pdf, .json and .qdf files."""
    header, body = objects["qpdf"]
    next_id = header["maxobjectid"]
    update = {}
    for key, value in sorted(body.items()):
        descriptor = value.get("value") if isinstance(value, dict) else None
        if not isinstance(descriptor, dict) or descriptor.get("/Type") != "/FontDescriptor":
            continue
        name = str(descriptor.get("/FontName", ""))[1:]
        if name not in fonts or any(
            k in descriptor for k in ("/FontFile", "/FontFile2", "/FontFile3")
        ):
            continue
        next_id += 1
        data = fonts[name]
        if cff[name]:
            stream, entry = {"/Subtype": "/OpenType"}, "/FontFile3"
        else:
            stream, entry = {"/Length1": len(data)}, "/FontFile2"
        encoded = base64.b64encode(data).decode("ascii")
        update[f"obj:{next_id} 0 R"] = {"stream": {"dict": stream, "data": encoded}}
        update[key] = {"value": {**descriptor, entry: f"{next_id} 0 R"}}
    return {
        "qpdf": [
            {
                "jsonversion": 2,
                "pushedinheritedpageresources": False,
                "calledgetallpages": False,
                "maxobjectid": next_id,
            },
            update,
        ]
    }


def with_fonts_embedded(pdf: Path, drawn: list[DrawnFont], directory: Path, tools: Tools) -> Path:
    """A copy of the PDF in the directory with the drawn fonts embedded."""
    fonts, cff = {}, {}
    for font in drawn:
        fonts[font.name] = font.data
        cff[font.name] = font.face.cff
    try:
        objects = json.loads(tools.objects(pdf))
        update = embedding_update(objects, fonts, cff)
    except (json.JSONDecodeError, KeyError, TypeError, ValueError) as error:
        raise Refused(f"{pdf.name}: cannot read qpdf's JSON: {error}") from error
    update_path = directory / "embed.json"
    update_path.write_text(json.dumps(update), encoding="utf-8")
    copy = directory / "embedded.pdf"
    tools.update(pdf, update_path, copy)
    left = not_embedded(tools.fonts(copy))
    if left:
        raise Refused(f"{pdf.name}: still not embedded after embedding: {', '.join(left)}")
    return copy


def locale_note(accepted: list[str]) -> str:
    """How SOURCES.md names the language tags and number formats --allow-locale accepted."""
    return "accepted with --allow-locale: " + ", ".join(accepted)


def drawn_font_note(entry: dict) -> str:
    """How SOURCES.md names a font the rasters draw with the maintainer's copy, made from its
    entry in geometry.json (DrawnFont.describe), so that tests/corpus-tools can check the two
    agree."""
    substitute = ""
    if "windows_substitute" in entry:
        substitute = f"drawn with {entry['windows_substitute']} as Windows substitutes it, "
    return (
        f"{entry['font']} ({substitute}{entry['full_name']}, "
        f"{entry['version'] or 'no version'}, SHA-256 {entry['sha256']})"
    )


def rasterized_note(entries: list[dict]) -> str:
    """SOURCES.md's note on the fonts the rasters draw with the maintainer's copies, made from
    geometry.json's fonts_rasterized_with."""
    return "fonts the PDF does not embed, rasterized with the maintainer's installed copies: " + (
        ", ".join(drawn_font_note(entry) for entry in entries) or "none"
    )


def style_notes(geometry: dict) -> list[str]:
    """The SOURCES.md notes on what Word changed in the styles and numbering and in the
    paragraph styles of the re-saved copy, which geometry.json lists (#297). Two notes, since
    "; " separates the notes of a row. The paragraphs counted are those whose style changed,
    not the line that says the copy has another number of paragraphs."""
    entries = geometry["styles_changed"] + geometry["numbering_changed"]
    counts = {mark: sum(entry.startswith(mark) for entry in entries) for mark in "-+~"}
    paragraphs = sum(entry.startswith("paragraph ") for entry in geometry["paragraph_styles_changed"])
    return [
        f"style and numbering properties of the re-saved copy: {counts['-']} dropped, "
        f"{counts['+']} added, {counts['~']} changed (listed in geometry.json)",
        f"paragraph styles of the re-saved copy changed: {paragraphs} (listed in geometry.json)",
    ]


def embedded_note(embedded: list[EmbeddedFont]) -> str:
    """The SOURCES.md note on the OFL test fonts a re-saved copy embeds, each once, by the
    file of tests/fonts or tests/fonts-word it is and its SHA-256 (which ofl_test_fonts()
    took from THIRD-PARTY-NOTICES.md, so nothing Word wrote reaches the row)."""
    files = dict.fromkeys((font.file, font.sha256) for font in embedded)
    return "fonts the re-saved copy embeds, OFL test fonts: " + ", ".join(
        f"{file} (SHA-256 {digest})" for file, digest in files
    )


# The start of the SOURCES.md note of a reference whose re-saved copy is not committed.
NOT_COMMITTED = "re-saved copy not committed"


def font_keys(parts: dict[str, bytes]) -> set[str]:
    """The w:fontKey of every element that embeds a font in the XML parts of a package
    (face_elements), in upper case."""
    keys = set()
    for name, data in parts.items():
        if part_key(name).endswith(".xml"):
            for _, element in face_elements(ElementTree.fromstring(data)):
                keys |= {v.upper() for k, v in element.attrib.items() if local_name(k) == "fontKey"}
    return keys


def reembedded_notes(
    record: dict, reembedded: list[ReembeddedFont], input_keys: set[str]
) -> list[str]:
    """The SOURCES.md notes of a reference whose re-saved copy holds fonts Word embedded again
    from OFL test fonts (word_reembedded_fonts): that the copy, by its SHA-256, is not
    committed, and for each such font the test font it was made from, by the file and SHA-256
    that ofl_test_fonts() took from THIRD-PARTY-NOTICES.md, the key that obfuscates it, a new
    one or one of the input's (input_keys, as font_keys() gives them), and what Word changed.
    Of what Word wrote, only the name it gave the font, in the form renamed_by_word() accepts,
    reaches the row."""
    notes = [
        f"{NOT_COMMITTED} (SHA-256 {record['resaved_sha256']}), as it holds OFL test fonts that "
        "Word embedded again under names of its own"
    ]
    for font in reembedded:
        key = "with a new w:fontKey"
        if not font.key:
            key = "stored plain"
        elif font.key.upper() in input_keys:
            key = "with the input's w:fontKey"
        notes.append(
            f"font Word embedded again in the re-saved copy: {font.file} (SHA-256 {font.sha256}), "
            f"{key}, its family, unique and full names (name IDs 1, 3 and 4) renamed to "
            f"{font.renamed} (ID 3 with :Subset) and head's checkSumAdjustment recomputed, "
            "every other table byte for byte the test font's"
        )
    return list(dict.fromkeys(notes))


def reference_row(
    group: str,
    record: dict,
    drawn: list[DrawnFont],
    poppler: str,
    dropped: list[str],
    formatting_note: str = "",
    locale_accepted: list[str] | None = None,
    styles: list[str] | None = None,
    embedded: list[EmbeddedFont] | None = None,
    reembedded: list[ReembeddedFont] | None = None,
    input_keys: set[str] | None = None,
) -> str:
    """The document's row of the SOURCES.md table of reference renders. A reference whose
    re-saved copy holds fonts Word embedded again from test fonts (reembedded) names the copy
    as not committed, with reembedded_notes()."""
    base = Path(record["file"]).stem
    windows = record["windows_version"]
    display = record.get("windows_display_version") or ""
    if display:
        windows = f"{windows} ({display})"
    printer = f"printer {REFERENCE_PRINTER}"
    if record["printer"] != REFERENCE_PRINTER:
        printer = f"printer other than {REFERENCE_PRINTER}, name not recorded"
    notes = [
        f"compatibility mode {record['compatibility_mode']}",
        f"{record['pages']} page{'s' if record['pages'] != 1 else ''}",
        printer,
        "fonts Word substituted: " + (", ".join(record["fonts_missing"]) or "none"),
        "w:compat settings Word dropped from the re-saved copy: " + (", ".join(dropped) or "none"),
        *(styles or []),
        "fields as saved",
        f"PDF not committed, SHA-256 {record['pdf_sha256']}",
        f"rasters and geometry by poppler {poppler} at {RASTER_DPI} dpi, grey",
        rasterized_note([font.describe() for font in drawn]),
    ]
    if locale_accepted:
        notes.append(locale_note(locale_accepted))
    if embedded:
        notes.append(embedded_note(embedded))
    copy = f" as resaved/{group}/{base}.docx"
    if reembedded:
        notes += reembedded_notes(record, reembedded, input_keys or set())
        copy = ", copy not committed"
    if formatting_note:
        notes.append(formatting_note)
    # tests/corpus-tools reads the notes back by splitting the cell at "; ".
    for note in notes:
        if "; " in note:
            raise Refused(f"{record['file']}: the SOURCES.md note {note!r} would read as two notes")
    return (
        f"| reference/{group}/{base}/ "
        f"| {group}/{record['file']}, re-saved by Word{copy} "
        f"| Microsoft Word {record['word_version']}, build {record['word_build']}, "
        f"Windows {windows} "
        f"| {record['rendered']} "
        f"| {'; '.join(notes)} |"
    )


def upsert_reference_row(sources: str, row: str) -> str:
    """SOURCES.md with the row in the reference table, replacing a row for the same file."""
    lines = sources.split("\n")
    try:
        header = lines.index(REFERENCE_HEADER)
    except ValueError as error:
        raise Refused(f"SOURCES.md has no table header {REFERENCE_HEADER!r}") from error
    key = row.split("|")[1].strip()
    end = header + 2  # past the header and the separator
    while end < len(lines) and lines[end].startswith("|"):
        if lines[end].split("|")[1].strip() == key:
            lines[end] = row
            return "\n".join(lines)
        end += 1
    rows = sorted(lines[header + 2 : end] + [row])
    return "\n".join(lines[: header + 2] + rows + lines[end:])


@dataclass(frozen=True)
class Checked:
    record: dict
    pdf: Path
    resaved: Path
    row: str
    geometry: dict
    drawn: list[DrawnFont]
    # formatting.json, from make-reference.ps1 format 3 on, and its SOURCES.md note.
    formatting: bytes | None = None
    formatting_note: str = ""
    # The OFL test fonts the re-saved copy embeds.
    embedded: tuple[EmbeddedFont, ...] = ()
    # The fonts Word embedded again from OFL test fonts (word_reembedded_fonts); a copy that
    # holds such fonts is not committed.
    reembedded: tuple[ReembeddedFont, ...] = ()


def check_result(
    json_path: Path,
    group: str,
    corpus: Path,
    tools: Tools,
    allow_locale: bool = False,
    fonts: dict[str, list[FontFace]] | None = None,
    test_fonts: dict[str, str] | None = None,
    test_font_tails: set[tuple[int, str]] | None = None,
) -> Checked:
    record = load_record(json_path)
    results = json_path.parent
    original = corpus / group / record["file"]
    if not original.is_file():
        raise Refused(f"{record['file']}: tests/corpus/{group}/ has no such document")
    if sha256(original) != record["sha256"]:
        raise Refused(f"{record['file']}: Word rendered other bytes than the committed file")
    pdf = results / record["pdf_file"]
    resaved = results / record["resaved_file"]
    for path, key in ((pdf, "pdf_sha256"), (resaved, "resaved_sha256")):
        if not path.is_file():
            raise Refused(f"{record['file']}: {path.name} is missing")
        if sha256(path) != record[key]:
            raise Refused(f"{record['file']}: {path.name} changed after Word wrote it")
    info = tools.info(pdf)
    try:
        original_parts = read_parts(original)
        resaved_parts = read_parts(resaved)
        problems = docx_privacy_problems(resaved)
        allowed = ofl_test_fonts() if test_fonts is None else test_fonts
        font_problems, embedded = embedded_fonts(resaved_parts, allowed)
        # Besides, by content: every entry, whatever names it, that holds_font() takes for a
        # font must be a test font, within the limits holds_font() names.
        tails = font_tails(allowed) if test_font_tails is None else test_font_tails
        font_problems += foreign_fonts(list(resaved_parts.items()), tails)
        problems += font_problems
        # Fonts that Word embedded again from test fonts, renamed, refuse the copy, but if
        # nothing else does, the reference is imported without it (word_reembedded_fonts).
        reembedded = None
        if font_problems:
            reembedded = word_reembedded_fonts(resaved_parts, allowed, tails)
        input_keys = font_keys(original_parts) if reembedded else set()
        # Accepted only by the maintainer's --allow-locale, and then named in SOURCES.md, so
        # that tests/corpus-tools can tell an accepted trace from a later change.
        accepted = locale_problems(original_parts, resaved_parts)
        if not allow_locale:
            problems += accepted
            accepted = []
        problems += [
            f"{trace}, which would break the SOURCES.md table"
            for trace in accepted
            if not FONT.match(trace)
        ]
        mode = compatibility_mode(original_parts)
        resaved_mode = compatibility_mode(resaved_parts)
        # Word drops a legacy flag it does not apply in the document's mode, and adds
        # settings of its own (useWord2013TrackBottomHyphenation). The render is still
        # Word's for this input, so the import records the difference rather than refusing.
        dropped = sorted(compat_flags(original_parts) - compat_flags(resaved_parts))
        added = sorted(compat_flags(resaved_parts) - compat_flags(original_parts))
        # Word also drops style and numbering properties it takes as given, fills in others,
        # and writes paragraph styles into paragraphs; the render is of the copy, so what it
        # changed is recorded too (#297).
        styles_changed = style_changes(original_parts, resaved_parts)
        numbering_changed = numbering_changes(original_parts, resaved_parts)
        paragraph_styles = paragraph_style_changes(original_parts, resaved_parts)
    except (zipfile.BadZipFile, ElementTree.ParseError, ValueError, KeyError) as error:
        raise Refused(f"{record['file']}: cannot read a package: {error}") from error
    problems += pdf_privacy_problems(info, tools.xmp(pdf), pdf.read_bytes())
    if reembedded is not None and len(problems) == len(font_problems):
        problems = []
    if problems:
        raise Refused(f"{record['file']}: {'; '.join(problems)}")
    for source, value in (
        ("Word reported", record["compatibility_mode"]),
        ("the re-saved copy has", resaved_mode),
    ):
        if value != mode:
            raise Refused(
                f"{record['file']}: {source} compatibility mode {value}, the input asks for {mode}"
            )
    pages = pdf_pages(info)
    if pages != record["pages"]:
        raise Refused(
            f"{record['file']}: Word counted {record['pages']} pages, the PDF has {pages}"
        )
    try:
        geometry_pages = page_geometry(tools.bbox(pdf))
    except (ElementTree.ParseError, ValueError) as error:
        raise Refused(f"{record['file']}: cannot read pdftotext's output: {error}") from error
    if len(geometry_pages) != pages:
        raise Refused(f"{record['file']}: pdftotext found {len(geometry_pages)} pages, not {pages}")
    try:
        page_breaks = rendered_page_breaks(resaved_parts, geometry_pages)
    except (ElementTree.ParseError, KeyError) as error:
        raise Refused(f"{record['file']}: cannot read a package: {error}") from error
    try:
        links, destinations = pdf_links(tools.objects(pdf), pages)
    except ValueError as error:
        raise Refused(f"{record['file']}: cannot read the PDF's links: {error}") from error
    problems = link_privacy_problems(links, destinations)
    if problems:
        raise Refused(f"{record['file']}: {'; '.join(problems)}")
    missing_embeds = not_embedded(tools.fonts(pdf))
    try:
        drawn = [drawn_font(name, fonts or {}) for name in missing_embeds]
    except Refused as error:
        raise Refused(f"{record['file']}: {error}") from error
    poppler = tools.version()
    geometry = {
        "format": GEOMETRY_FORMAT,
        "document": f"{group}/{record['file']}",
        "pdf_sha256": record["pdf_sha256"],
        "made_with": f"pdftotext {poppler} -bbox-layout",
        "units": "points, origin at the top left of the page, y downwards",
        "page_count": pages,
        "fonts_not_embedded": missing_embeds,
        "fonts_rasterized_with": [font.describe() for font in drawn],
        "compat_flags_dropped": dropped,
        "compat_flags_added": added,
        "styles_changed": styles_changed,
        "numbering_changed": numbering_changed,
        "paragraph_styles_changed": paragraph_styles,
        "page_breaks": page_breaks,
        "links": links,
        "destinations": destinations,
        "pages": geometry_pages,
    }
    formatting, formatting_note = None, ""
    if record["script_version"] >= 3:
        formatting, formatting_note = checked_formatting(record, results, resaved_parts, group)
    row = reference_row(
        group, record, drawn, poppler, dropped, formatting_note, accepted, style_notes(geometry),
        embedded, reembedded, input_keys,
    )
    return Checked(
        record, pdf, resaved, row, geometry, drawn, formatting, formatting_note, tuple(embedded),
        tuple(reembedded or ()),
    )


def checked_formatting(
    record: dict, results: Path, resaved_parts: dict[str, bytes], group: str
) -> tuple[bytes, str]:
    """The committed formatting.json of a result and its SOURCES.md note."""
    path = results / record["formatting_file"]
    if not path.is_file():
        raise Refused(f"{record['file']}: {path.name} is missing")
    data = path.read_bytes()
    if sha256(path) != record["formatting_sha256"]:
        raise Refused(f"{record['file']}: {path.name} changed after Word wrote it")
    if PROFILE_PATH.search(data):
        raise Refused(f"{record['file']}: {path.name} names a user profile path")
    try:
        export = read_formatting(data)
    except (ValueError, UnicodeDecodeError) as error:
        raise Refused(f"{record['file']}: cannot read {path.name}: {error}") from error
    count = sum(len(story["paragraphs"]) for story in export["stories"])
    if (
        count != record["formatting_paragraphs"]
        or export["runs"] != record["formatting_runs"]
        or export["complete"] != record["formatting_complete"]
    ):
        raise Refused(f"{record['file']}: {path.name} does not match its record")
    # A complete export holds every header and footer story of the re-saved copy that it
    # reads; one that lacks some was read by a make-reference.ps1 that missed those only later
    # sections have.
    missing = sorted(header_footer_stories(resaved_parts) - {s["story"] for s in export["stories"]})
    if export["complete"] and missing:
        raise Refused(
            f"{record['file']}: {path.name} has no {', '.join(missing)} story, which the "
            "re-saved copy has; read the formatting again (make-reference.ps1 -FormattingOnly)"
        )
    made_with = (
        f"Microsoft Word {record['word_version']}, build {record['word_build']}, "
        f"make-reference.ps1 format {record['script_version']}"
    )
    try:
        document = f"{group}/{record['file']}"
        result, note = compact_formatting(export, resaved_parts, document, made_with)
    except (ElementTree.ParseError, KeyError) as error:
        message = f"{record['file']}: cannot read the re-saved copy's styles: {error}"
        raise Refused(message) from error
    return within_size(result, note)


def import_results(
    results: Path,
    group: str,
    corpus: Path,
    tools: Tools,
    dry_run: bool,
    allow_locale: bool = False,
    font_dirs: list[Path] | None = None,
) -> list[Checked]:
    if not (corpus / group).is_dir():
        raise Refused(f"tests/corpus/{group} does not exist")
    check_poppler(tools.version())
    fonts = font_index(font_dirs or [])
    test_fonts = ofl_test_fonts()
    tails = font_tails(test_fonts)
    records = sorted(
        p
        for p in results.glob("*.json")
        if p.name != "run.json" and not p.name.endswith(".formatting.json")
    )
    if not records:
        raise Refused(f"no results in {results}")
    checked = []
    errors = []
    for path in records:
        try:
            checked.append(
                check_result(path, group, corpus, tools, allow_locale, fonts, test_fonts, tails)
            )
        except Refused as error:
            errors.append(str(error))
    if errors:
        raise Refused("nothing imported:\n  " + "\n  ".join(errors))
    if dry_run:
        return checked
    # Rasterize everything before writing anything, so a failure leaves the corpus as it was.
    rasters = {}
    with tempfile.TemporaryDirectory() as scratch:
        for item in checked:
            directory = Path(scratch) / Path(item.record["file"]).stem
            directory.mkdir()
            pdf = item.pdf
            if item.drawn:
                pdf = with_fonts_embedded(item.pdf, item.drawn, directory, tools)
            pages = [png_from_pgm(page.read_bytes()) for page in tools.raster(pdf, directory)]
            if len(pages) != item.geometry["page_count"]:
                raise Refused(
                    f"{item.record['file']}: pdftoppm wrote {len(pages)} pages, "
                    f"not {item.geometry['page_count']}"
                )
            rasters[item.record["file"]] = pages
    sources_path = corpus / "SOURCES.md"
    sources = sources_path.read_text(encoding="utf-8")
    for item in checked:
        base = Path(item.record["file"]).stem
        reference = corpus / "reference" / group / base
        if reference.exists():
            shutil.rmtree(reference)
        reference.mkdir(parents=True)
        for number, png in enumerate(rasters[item.record["file"]], 1):
            (reference / f"page-{number:03}.png").write_bytes(png)
        (reference / "geometry.json").write_text(geometry_text(item.geometry), encoding="utf-8")
        if item.formatting is not None:
            (reference / "formatting.json").write_bytes(item.formatting)
        resaved = corpus / "resaved" / group / f"{base}.docx"
        if item.reembedded:
            # Not committed (word_reembedded_fonts), nor left from an earlier import.
            resaved.unlink(missing_ok=True)
        else:
            resaved.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(item.resaved, resaved)
        sources = upsert_reference_row(sources, item.row)
    sources_path.write_text(sources, encoding="utf-8")
    return checked


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("results", type=Path, help="the -OutputDir of make-reference.ps1")
    parser.add_argument(
        "--group", required=True, help="the folder under tests/corpus/, e.g. word-rules"
    )
    parser.add_argument(
        "--font-dir",
        type=Path,
        action="append",
        default=[],
        help="a folder with the fonts Word used, for fonts the PDFs do not embed (repeatable)",
    )
    parser.add_argument("--dry-run", action="store_true", help="check everything, copy nothing")
    parser.add_argument(
        "--allow-locale",
        action="store_true",
        help="accept language tags and number formats Word added (the maintainer decides)",
    )
    args = parser.parse_args()
    try:
        checked = import_results(
            args.results,
            args.group,
            CORPUS,
            TOOLS,
            args.dry_run,
            args.allow_locale,
            args.font_dir,
        )
    except Refused as error:
        print(f"corpus-import.py: {error}", file=sys.stderr)
        return 1
    verb = "would import" if args.dry_run else "imported"
    for line in summary(checked, verb):
        print(line)
    return 0


def summary(checked: list[Checked], verb: str) -> list[str]:
    """What the import says about each document, and the count."""
    lines = []
    for item in checked:
        pages = item.geometry["page_count"]
        lines.append(f"{verb} {item.record['file']}: {pages} page{'s' if pages != 1 else ''}")
        for flag in item.geometry["compat_flags_dropped"]:
            lines.append(f"  note: Word dropped the w:compat setting {flag} from the re-saved copy")
        for kind, what in (("styles_changed", "styles"), ("numbering_changed", "numbering")):
            for entry in item.geometry.get(kind, []):
                lines.append(f"  note: {what} of the re-saved copy: {entry}")
        for entry in item.geometry.get("paragraph_styles_changed", []):
            if entry.startswith("paragraph "):
                lines.append(f"  note: Word changed the paragraph style of {entry}")
            else:
                lines.append(f"  note: {entry}")
        if item.formatting_note:
            lines.append(f"  {item.formatting_note}")
        for font in item.reembedded:
            lines.append(
                f"  note: the re-saved copy is not committed: Word embedded {font.file} again "
                f"as {font.renamed}"
            )
        for font in item.drawn:
            substitute = ""
            if font.substitute:
                substitute = f", as Windows substitutes it for {font.name}"
            lines.append(
                f"  note: {font.name} is not embedded; rasterized with "
                f"{font.face.full_name} {font.face.version}{substitute}"
            )
    lines.append(f"corpus-import.py: {verb} {len(checked)} reference renders")
    return lines


if __name__ == "__main__":
    sys.exit(main())
