"""What every family of the Word sweep shares: cases, the documents that hold them, and the
reader of Word's PDFs.

A family asks one question of the form "on which numbers does X depend". It lists cases, each a
set of parameters and the markup they make; the sweep puts every case on a page of its own under
a label (S1-0123) and packs up to a few hundred into one document. Word renders the documents
once, the reader takes every glyph and every painted path from the PDFs, and the family turns
the pages of a case into the few numbers its rule is about.

Three things guard the answer:
- every case is in two documents, in two orders with other neighbours, and about 3 % of the
  cases once more in a document of their own. A case whose copies differ is not used.
- a fifth of the cases, chosen by a hash of their parameters before anything is rendered, are
  held out: the tables name them, but their numbers are shown only on request, to check a rule
  already written down. Where a group scans one number in small steps, a held-out case stands
  between two shown ones and tests little, so a sixth of its scans is held out whole too.
- cases are generated from their parameters alone, so the same script writes the same bytes
  everywhere, and a table row can be traced to its markup.
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def _rule_docs():
    """scripts/make-rule-docs.py as a module: its markup helpers and its packing of a DOCX."""
    if "make_rule_docs" in sys.modules:
        return sys.modules["make_rule_docs"]
    path = ROOT / "scripts" / "make-rule-docs.py"
    spec = importlib.util.spec_from_file_location("make_rule_docs", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules["make_rule_docs"] = module
    spec.loader.exec_module(module)
    return module


rules = _rule_docs()

LABEL_FONT = "Liberation Sans"
LABEL_SIZE = 8
LABEL_LINE = 12
LABEL = re.compile(r"^S(\d)-(\d{4})$")
# Half a dot of the 1/600 inch grid Word puts baselines on; PDF numbers wobble by 0.03 pt.
COPIES_AGREE = 0.06
# Word writes a line into the PDF in pieces, and the rounding of each piece adds up along the
# line: the copies of a case give the same baselines and starts of lines, but the words and the
# end of a long line lie up to 0.8 pt apart. Less than the narrowest letter, so that a word more
# or less on a line still shows.
ALONG_LINE = 1.0


@dataclass(frozen=True)
class Case:
    """One case: its parameters (JSON values, which alone identify it) and its markup.

    body is block-level markup, or a function that takes the ids of the case's footnotes in
    its document and gives it. section is a w:sectPr for the case's pages, when not the
    document's usual one; the body must then end with a plain paragraph (rules.para())."""

    params: tuple[tuple[str, object], ...]
    body: object
    notes: tuple[str, ...] = ()
    section: str = ""

    def key(self) -> str:
        return json.dumps(dict(self.params), sort_keys=True, ensure_ascii=False)


def case(body, *, notes: tuple[str, ...] = (), section: str = "", **params) -> Case:
    return Case(tuple(sorted(params.items())), body, notes, section)


@dataclass(frozen=True)
class Group:
    """Cases that can share a document: name tells the group's documents apart (S1-<name>-...),
    options are Doc's of make-rule-docs.py (mode, compat_flags, styles, footnote_props ...).
    steps names the parameters that change within a scan: cases that differ in nothing else
    are one scan."""

    name: str
    cases: tuple[Case, ...]
    options: dict = field(default_factory=dict)
    per_document: int = 200
    steps: tuple[str, ...] = ()


@dataclass(frozen=True)
class Placed:
    """A case with the number its family gives it; scan_held_out when its scan is held out
    whole."""

    label: str
    case: Case
    group: str
    digest: int
    scan_held_out: bool = False

    @property
    def held_out(self) -> bool:
        return self.digest % 5 == 0 or self.scan_held_out

    @property
    def alone(self) -> bool:
        return (self.digest // 5) % 33 == 0


def _digest(key: str) -> int:
    return int.from_bytes(hashlib.sha256(key.encode()).digest()[:8], "big")


def _drawn_by(family: int, group: Group, key: str) -> str:
    """The key by which cases are drawn to be held out. The same case in two groups, which differ
    in the mode, say, mostly gives the same numbers, so a group's name in the key would let one
    group show what the other holds out (#940). Without it the case is held out in both or in
    neither, if both groups name the same steps: scans are drawn by what the steps leave. Families
    1 to 8 have the name in the key, because Word's pages and the tables were made with that
    draw."""
    return f"{family}:{group.name}:{key}" if family < 9 else f"{family}:{key}"


def _scan_held_out(family: int, group: Group, item: Case) -> bool:
    if not group.steps:
        return False
    same = {name: value for name, value in item.params if name not in group.steps}
    key = json.dumps(same, sort_keys=True, ensure_ascii=False)
    return _digest(f"scan {_drawn_by(family, group, key)}") % 6 == 0


def place(family: int, groups: list[Group]) -> dict[str, list[Placed]]:
    """The cases of every group with their labels; two equal cases are a mistake."""
    placed: dict[str, list[Placed]] = {}
    seen: dict[str, str] = {}
    number = 0
    for group in groups:
        if group.name in placed:
            raise ValueError(f"family {family} has two groups named {group.name}")
        found = placed.setdefault(group.name, [])
        for item in group.cases:
            number += 1
            label = f"S{family}-{number:04d}"
            key = f"{family}:{group.name}:{item.key()}"
            if key in seen:
                raise ValueError(f"{label} is {seen[key]} once more: {key}")
            seen[key] = label
            drawn_by = _drawn_by(family, group, item.key())
            found.append(Placed(label, item, group.name, _digest(drawn_by),
                                _scan_held_out(family, group, item)))
    if number > 9999:
        raise ValueError(f"family {family} has {number} cases, more than a label can name")
    return placed


def label_paragraph(label: str, first: bool) -> str:
    return rules.para(
        rules.run(label, LABEL_FONT, LABEL_SIZE), page_break_before=not first,
        widow_control=False, space=rules.spacing(before=0, after=0, line=("exact", LABEL_LINE)))


def _with_section(body: str, section: str) -> str:
    """The body with a w:sectPr in its last paragraph, which must be one of rules.para()."""
    at = body.rfind("<w:p>")
    if at < 0 or not body.endswith("</w:p>") or body.count("</w:p>", at) != 1:
        raise ValueError("a case with a section ends with a plain paragraph")
    head, last = body[:at], body[at:]
    if last.startswith("<w:p><w:pPr>"):
        return head + last.replace("</w:pPr>", f"{section}</w:pPr>", 1)
    return f"{head}<w:p><w:pPr>{section}</w:pPr>{last[len('<w:p>'):]}"


def document(name: str, purpose: str, items: list[Placed], options: dict):
    """A Doc of make-rule-docs.py with the cases in this order, each on pages of its own."""
    options = dict(options)
    usual = options.pop("last_section", "") or rules.sect_pr()
    body: list[str] = []
    notes: list[str] = []
    for n, item in enumerate(items):
        content = item.case.body
        if callable(content):
            ids = [len(notes) + k for k in range(1, len(item.case.notes) + 1)]
            content = content(*ids)
        notes.extend(item.case.notes)
        section = item.case.section or usual
        after = (items[n + 1].case.section or usual) if n + 1 < len(items) else None
        before = (items[n - 1].case.section or usual) if n else section
        # A section starts on a new page, so its first label needs no page break; a break in
        # both would leave an empty page.
        block = label_paragraph(item.label, first=n == 0 or section != before) + content
        if after is not None and after != section:
            block = _with_section(block, section)
        body.append(block)
    last = items[-1].case.section or usual
    return rules.Doc(name, purpose, "".join(body), last_section=last, footnotes=tuple(notes),
                     **options)


def documents(family: int, groups: list[Group]):
    """The documents of a family and their entries of the manifest: copy A in the order of the
    cases' hashes, copy B in the reverse order of the cases' numbers, and one document for each
    case rendered alone."""
    for group in groups:
        items = place_cache(family, groups)[group.name]
        orders = {
            "a": sorted(items, key=lambda p: (_sections_first(p), p.digest)),
            "b": sorted(items, key=lambda p: (_sections_first(p), p.label), reverse=True),
        }
        for copy, ordered in orders.items():
            for part in range(0, len(ordered), group.per_document):
                chunk = ordered[part:part + group.per_document]
                name = f"S{family}-{group.name}-{copy}{part // group.per_document + 1:02d}"
                yield name, copy, chunk, group.options
        for item in items:
            if item.alone:
                yield f"{item.label}-alone", "alone", [item], group.options


def _sections_first(item: Placed) -> str:
    """Cases of one section stand together, so that a document has no more sections than it
    needs."""
    return item.case.section


_PLACED: dict[int, tuple[list[Group], dict[str, list[Placed]]]] = {}


def place_cache(family: int, groups: list[Group]) -> dict[str, list[Placed]]:
    known = _PLACED.get(family)
    if known is None or known[0] is not groups:
        known = (groups, place(family, groups))
        _PLACED[family] = known
    return known[1]


# The reader. mutool trace gives every glyph with its place on the page's own axes and the
# matrix to the page; Word turns the y axis, so places come out in points from the top left.


@dataclass(frozen=True)
class Glyph:
    x: float
    y: float
    char: str
    font: str
    size: float
    advance: float


@dataclass(frozen=True)
class Shape:
    """A painted path or picture: its kind (fill_path, stroke_path, fill_image ...), its box
    and its colour as mutool names it."""

    kind: str
    x0: float
    y0: float
    x1: float
    y1: float
    color: str


@dataclass
class Page:
    number: int
    width: float = 0.0
    height: float = 0.0
    glyphs: list[Glyph] = field(default_factory=list)
    shapes: list[Shape] = field(default_factory=list)

    def lines(self, tolerance: float = 0.5) -> list["Line"]:
        """The glyphs by baseline, from the top down and from left to right; glyphs whose
        baselines are within the tolerance of the first of a line belong to it."""
        rows: list[list[Glyph]] = []
        for glyph in sorted(self.glyphs, key=lambda g: (g.y, g.x)):
            if rows and glyph.y - rows[-1][0].y <= tolerance:
                rows[-1].append(glyph)
            else:
                rows.append([glyph])
        return [Line(sorted(row, key=lambda g: g.x)) for row in rows]


@dataclass
class Line:
    glyphs: list[Glyph]

    @property
    def y(self) -> float:
        return self.glyphs[0].y

    @property
    def x(self) -> float:
        return next((g.x for g in self.glyphs if g.char.strip()), self.glyphs[0].x)

    @property
    def text(self) -> str:
        return "".join(g.char for g in self.glyphs)

    def words(self) -> list[tuple[float, str]]:
        """Each word with the x of its first glyph."""
        found: list[tuple[float, str]] = []
        inside = False
        for glyph in self.glyphs:
            if not glyph.char.strip():
                inside = False
            elif inside:
                found[-1] = (found[-1][0], found[-1][1] + glyph.char)
            else:
                found.append((glyph.x, glyph.char))
                inside = True
        return found


def _matrix(value: str) -> tuple[float, ...]:
    return tuple(float(part) for part in value.split())


def _apply(m: tuple[float, ...], x: float, y: float) -> tuple[float, float]:
    return m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]


def read_pages(pdf: Path) -> list[Page]:
    """Every page of a PDF, as mutool trace draws it; a RuntimeError for a PDF that is damaged
    or cut off, or whose trace is not XML."""
    process = subprocess.Popen(["mutool", "trace", str(pdf)], stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL)
    try:
        pages = read_trace(process.stdout)
    except ET.ParseError as error:
        raise RuntimeError(f"the trace of {pdf.name} cannot be read: {error}") from error
    finally:
        process.stdout.close()
        code = process.wait()
    if code != 0:
        raise RuntimeError(f"mutool trace fails on {pdf.name} with {code}")
    return pages


def read_trace(stream) -> list[Page]:
    """The pages in the XML that mutool trace writes."""
    pages: list[Page] = []
    matrix: tuple[float, ...] = (1, 0, 0, 1, 0, 0)
    font, size = "", 0.0
    points: list[tuple[float, float]] = []
    drawn = {"fill_text", "stroke_text", "ignore_text"}
    paths = {"fill_path", "stroke_path"}
    for event, element in ET.iterparse(stream, events=("start", "end")):
        tag = element.tag
        if event == "start":
            if tag == "page":
                box = _matrix(element.get("mediabox", "0 0 0 0"))
                pages.append(Page(int(element.get("number", len(pages) + 1)),
                                  box[2] - box[0], box[3] - box[1]))
            elif tag in drawn or tag in paths:
                matrix = _matrix(element.get("transform", "1 0 0 1 0 0"))
                points = []
            elif tag == "span":
                font = element.get("font", "").split("+", 1)[-1]
                trm = _matrix(element.get("trm", "0 0 0 0"))
                size = abs(trm[3] * matrix[3]) or abs(trm[1] * matrix[2])
            continue
        if tag == "g" and pages:
            x, y = _apply(matrix, float(element.get("x", 0)), float(element.get("y", 0)))
            pages[-1].glyphs.append(Glyph(
                round(x, 3), round(y, 3), element.get("unicode", ""), font, round(size, 3),
                round(float(element.get("adv", 0)) * size, 3)))
        elif tag in ("moveto", "lineto"):
            points.append(_apply(matrix, float(element.get("x", 0)),
                                 float(element.get("y", 0))))
        elif tag == "curveto":
            for k in ("1", "2", "3"):
                points.append(_apply(matrix, float(element.get("x" + k, 0)),
                                     float(element.get("y" + k, 0))))
        elif tag in paths and pages:
            if points:
                xs, ys = [p[0] for p in points], [p[1] for p in points]
                pages[-1].shapes.append(Shape(
                    tag, round(min(xs), 3), round(min(ys), 3), round(max(xs), 3),
                    round(max(ys), 3), element.get("color", "")))
        elif tag == "fill_image" and pages:
            m = _matrix(element.get("transform", "0 0 0 0 0 0"))
            corners = [_apply(m, x, y) for x in (0, 1) for y in (0, 1)]
            xs, ys = [p[0] for p in corners], [p[1] for p in corners]
            pages[-1].shapes.append(Shape(tag, round(min(xs), 3), round(min(ys), 3),
                                          round(max(xs), 3), round(max(ys), 3), ""))
        if tag not in ("span",):
            element.clear()
    return pages


def split_cases(pages: list[Page]) -> dict[str, list[Page]]:
    """The pages of every case, by its label, with the label's line taken out: its glyphs, and
    every blank on it, since Word draws the paragraph mark as a blank in the mark's own font
    and size. A page without a label goes on with the case before it."""
    found: dict[str, list[Page]] = {}
    current: list[Page] | None = None
    for page in pages:
        for line in page.lines():
            head = "".join(g.char for g in line.glyphs if abs(g.size - LABEL_SIZE) < 0.2)
            if LABEL.match(head.strip()):
                label = head.strip()
                if label in found:
                    raise ValueError(f"{label} is on two pages")
                current = found.setdefault(label, [])
                gone = {id(g) for g in line.glyphs
                        if abs(g.size - LABEL_SIZE) < 0.2 or not g.char.strip()}
                page.glyphs = [g for g in page.glyphs if id(g) not in gone]
                break
        if current is None:
            raise ValueError(f"page {page.number} stands before the first label")
        current.append(page)
    return found


def agree(a: object, b: object, tolerance: float = COPIES_AGREE) -> bool:
    """Whether two measurements are the same, numbers within the tolerance."""
    if isinstance(a, bool) or isinstance(b, bool):
        return a is b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return abs(a - b) <= tolerance
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(agree(a[k], b[k], tolerance) for k in a)
    if isinstance(a, (list, tuple)) and isinstance(b, (list, tuple)):
        return len(a) == len(b) and all(agree(x, y, tolerance) for x, y in zip(a, b))
    return a == b
