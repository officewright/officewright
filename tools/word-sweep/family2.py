"""Family 2 (#500): on which numbers the pitch of lines depends, and where Word rounds it.

It carries the check of the method: the height of a line as the font's own height times size
times w:line is known (E-line-fonts, E-line-multiple). If the sweep does not give that formula
back, no family is used until the method is repaired.
"""

from sweep import Group, Page, case, rules

NUMBER = 2
TITLE = "the pitch of lines: font, size, w:line, space before and after, top margin"
LINES = 12
# Set solid, a line has no word that a narrow page could break; Hxgp shows ascent and descent.
SAMPLE = "Hxgp"
CORE = ("Calibri", "Arial", "Times New Roman", "Liberation Sans")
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
