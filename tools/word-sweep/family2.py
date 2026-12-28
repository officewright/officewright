"""Family 2 (#500): on which numbers the pitch of lines depends, and where Word rounds it.

It carries the check of the method: the height of a line as the font's own height times size
times w:line is known (E-line-fonts, E-line-multiple). If the sweep does not give that formula
back, no family is used until the method is repaired.

The parameters: the font; size in points; rule and line as w:spacing writes them, line in 1/240
of a line for auto and in twips for exact and atLeast; before and after, the space around each
of twelve paragraphs, and top, the page's top margin, in twips.
"""

import json
import re
import statistics
from pathlib import Path

from sweep import Group, Page, case, rules

NUMBER = 2
TITLE = "the pitch of lines: font, size, w:line, space before and after, top margin"
LINES = 12
# Set solid, a line has no word that a narrow page could break; Hxgp shows ascent and descent.
SAMPLE = "Hxgp"
CORE = ("Calibri", "Arial", "Times New Roman", "Liberation Sans")
# The references that show the known formula: ten lines of each font at 11 and at 12 pt.
REFERENCES = Path(__file__).resolve().parents[2] / "tests/corpus/reference/word-rules"
KNOWN_GROUPS = ("size", "line", "mode14", "mode12")
# Word puts the baselines, not the pitches, on the dots of the 600 dpi printer it lays out for
# (in E-line-fonts pitches of 12.60 and 12.72 pt follow each other), so that the first and the
# last line of a case are together off by a dot at most, and the pitch averaged over the lines
# by a dot over their number less one. The known heights are off alike: by a dot in the nine
# pitches of the reference's lines of 12 pt, which grows with the case's size.
DOT = 72 / 600
REFERENCE_ERROR = DOT / 9 / 12
# Fonts business documents name, for the line height of a substitute; a font the laptop does
# not have shows in the PDF under another name, and the reader records that name.
NAMED = (
    "Aptos", "Aptos Display", "Book Antiqua", "Calibri Light", "Cambria", "Candara",
    "Century Gothic", "Consolas", "Constantia", "Corbel", "Courier New", "Franklin Gothic Book",
    "Garamond", "Georgia", "Gill Sans MT", "Lucida Sans Unicode", "Noto Sans",
    "Palatino Linotype", "Segoe UI", "Segoe UI Light", "Sylfaen", "Tahoma", "Trebuchet MS",
    "Verdana", "SimSun", "DengXian", "Microsoft JhengHei", "MS Gothic", "Yu Gothic Light",
    "Malgun Gothic", "Symbol", "Wingdings",
)


def lined(font: str, size: float, line: tuple[str, float], before: float = 0, after: float = 0,
          count: int = LINES, paragraphs: int = 1) -> str:
    space = rules.spacing(before=before, after=after, line=line)
    one = rules.para(rules.lines([SAMPLE] * count, font, size), widow_control=False, space=space)
    return one * paragraphs


def groups() -> list[Group]:
    single = ("auto", 240)
    sizes = [case(lined(font, half / 2, single), font=font, size=half / 2, rule="auto", line=240)
             for font in CORE for half in range(16, 73)]
    sizes += [case(lined(font, half / 2, single, count=8), font=font, size=half / 2, rule="auto",
                   line=240) for font in CORE for half in range(76, 145, 4)]
    named = [case(lined(font, size, single), font=font, size=size, rule="auto", line=240)
             for font in NAMED for size in (8, 9, 10, 10.5, 11, 12, 14, 18, 24, 36)]
    multiple = [case(lined(font, 11, ("auto", line)), font=font, size=11, rule="auto", line=line)
                for font in ("Calibri", "Liberation Sans")
                for line in (*range(200, 300), *range(300, 481, 6)) if line != 240]
    fixed = [case(lined("Calibri", 11, (rule, twips / 20)), font="Calibri", size=11, rule=rule,
                  line=twips)
             for rule in ("exact", "atLeast") for twips in range(240, 321)]
    space = [case(lined("Calibri", 11, single, count=1, paragraphs=LINES, **{side: twips / 20}),
                  font="Calibri", size=11, rule="auto", line=240, **{side: twips})
             for side in ("before", "after") for twips in range(1, 49)]
    margins = [case(lined(font, 11, single), font=font, size=11, rule="auto", line=240, top=top,
                    section=rules.section(margins=(top, 1440)))
               for font in ("Calibri", "Liberation Sans") for top in range(1441, 1465)]
    old = [case(lined(font, size, ("auto", line)), font=font, size=size, rule="auto", line=line)
           for font in ("Calibri", "Times New Roman") for size in (9, 11, 12.5, 16)
           for line in (240, 259, 276, 360)]
    return [Group("size", tuple(sizes)), Group("named", tuple(named)),
            Group("line", tuple(multiple)), Group("fixed", tuple(fixed)),
            Group("space", tuple(space)), Group("top", tuple(margins), per_document=60),
            Group("mode14", tuple(old), {"mode": 14}), Group("mode12", tuple(old), {"mode": 12})]


def measure(params: dict, pages: list[Page]) -> dict:
    """The baseline of every line from the top of the page, in points; the font and size the
    PDF has; two pages when the lines do not fit on one."""
    lines = [line for page in pages for line in page.lines()]
    if not lines:
        raise ValueError("no line under the label")
    glyph = lines[0].glyphs[0]
    return {"y": [[line.y for line in page.lines()] for page in pages], "font": glyph.font,
            "size": glyph.size}


def known_heights() -> dict[str, float]:
    """The height of a single line of each font of CORE, in parts of its size, as Word's
    reference of E-line-fonts shows it."""
    geometry = json.loads((REFERENCES / "E-line-fonts/geometry.json").read_text("utf-8"))
    bottoms: dict[tuple[str, int], list[float]] = {}
    for page in geometry["pages"]:
        for line in page["lines"]:
            label = re.match(r"(.+) (1[12]) pt, line \d\d: ", line["text"])
            if label and label[1] in CORE:
                bottoms.setdefault((label[1], int(label[2])), []).append(line["box"][3])
    heights: dict[str, list[float]] = {}
    for (font, size), found in bottoms.items():
        heights.setdefault(font, []).append((found[-1] - found[0]) / (len(found) - 1) / size)
    return {font: statistics.mean(found) for font, found in heights.items()}


def check(rows: dict) -> tuple[int, list[str]]:
    """The check of the method: how many shown cases there are of single and multiple spacing in
    the fonts of CORE, and those whose pitch is not the font's height x size x w:line / 240, that
    have no number or that only one copy measured."""
    heights = known_heights()
    count, wrong = 0, []
    for label, row in rows.items():
        if row["held_out"] or row["group"] not in KNOWN_GROUPS:
            continue
        count += 1
        params, measured = row["params"], row.get("measured")
        if measured is None:
            wrong.append(f"{label}: not measured")
            continue
        if row["copies"] < 2:
            wrong.append(f"{label}: measured in one copy only")
            continue
        if params["font"].replace(" ", "") not in measured["font"].replace(" ", ""):
            wrong.append(f"{label}: {params['font']} asked for, {measured['font']} in the PDF")
            continue
        page = measured["y"][0]
        pitch = (page[-1] - page[0]) / (len(page) - 1)
        scale = params["size"] * params["line"] / 240
        expected = heights[params["font"]] * scale
        if abs(pitch - expected) > DOT / (len(page) - 1) + REFERENCE_ERROR * scale:
            wrong.append(f"{label}: a pitch of {pitch:.3f} pt, {expected:.3f} by the formula")
    return count, wrong
