"""Family 9 (#935, #904): the height and the baseline of lines in the Chinese fonts SimHei, FangSong
and KaiTi, and the height of Georgia's lines over whole pages.

Group lines15 asks them of every font of FONTS at the sizes of family 2's group named, twelve
lines a case, once with family 2's sample and once with Han characters; lines14 and lines12 ask
the Han sample again in those modes. SimSun is the control: its cases with family 2's sample are
family 2's own, so they must give its lines again (check). Group pages has a page of one size of
Georgia per case, filled with paragraphs of one line.

The parameters: the font; size in points; rule and line as w:spacing writes them; sample, the
text of every line. In group pages text is 1, or 2 for a second page of that size with other
text, and lines is how many lines the page has, each beginning with its number.
"""

import re

import family2
from sweep import LABEL_LINE, Group, Page, agree, case, rules

NUMBER = 9
TITLE = "the height of lines in SimHei, FangSong and KaiTi, and of whole pages in Georgia"
CONTROL = "SimSun"
FONTS = ("SimHei", "FangSong", "KaiTi", CONTROL)
SIZES = (8, 9, 10, 10.5, 11, 12, 14, 18, 24, 36)
# Characters of GB 2312, which all four fonts have.
HAN = "永国东高"
SINGLE = ("auto", 240)

GEORGIA = "Georgia"
# The height of a line of Georgia in parts of its size, as #904 took it from Word's pages.
GEORGIA_HEIGHT = 1.1361
PAGE_SIZES = (8, 9, 10, 10.5, 11, 12, 14, 16, 18, 20, 24, 28, 36)
# Short enough for one line at 36 pt.
TEXTS = {1: "Hxgp by the quay", 2: "Six jumpy kids"}
# Letter with margins of an inch, and the points its body has below the label.
LETTER = rules.section(size=rules.LETTER)
ROOM = 792 - 2 * 72 - LABEL_LINE


def lined(font: str, size: float, sample: str) -> str:
    """Family 2's twelve lines. The Han sample is told by w:hint to be East Asian text; the rest
    of the markup is the same for both samples."""
    body = family2.lined(font, size, SINGLE)
    if sample == HAN:
        body = body.replace(family2.SAMPLE, HAN).replace(
            "<w:rFonts ", '<w:rFonts w:hint="eastAsia" ')
    return body


def line_case(font: str, size: float, sample: str):
    return case(lined(font, size, sample), font=font, size=size, rule="auto", line=240,
                sample=sample)


def page_case(size: float, text: int):
    """As many lines as fill the page at GEORGIA_HEIGHT with room for one more left. The
    paragraph marks have the text's font and size, so that nothing else sets a line's height."""
    count = int(ROOM / (GEORGIA_HEIGHT * size)) - 1
    space = rules.spacing(before=0, after=0, line=SINGLE)
    body = "".join(
        rules.para(rules.run(f"{n} {TEXTS[text]}", GEORGIA, size), widow_control=False,
                   space=space, mark=rules.props_of(GEORGIA, size))
        for n in range(1, count + 1))
    return case(body, font=GEORGIA, size=size, rule="auto", line=240, text=text, lines=count)


def groups() -> list[Group]:
    both = [line_case(font, size, sample)
            for font in FONTS for sample in (family2.SAMPLE, HAN) for size in SIZES]
    old = [line_case(font, size, HAN) for font in FONTS for size in (11, 12)]
    pages = [page_case(size, 1) for size in PAGE_SIZES] + [page_case(n, 2) for n in (10, 11, 12)]
    return [Group("lines15", tuple(both), {"mode": 15}),
            Group("lines14", tuple(old), {"mode": 14}),
            Group("lines12", tuple(old), {"mode": 12}),
            Group("pages", tuple(pages), {"mode": 15, "last_section": LETTER})]


def measure(params: dict, pages: list[Page]) -> dict:
    """What family 2 measures: the baselines, the font and the size. In group pages every line
    must be there once and unbroken, by the numbers the lines begin with."""
    if "lines" in params:
        starts = [re.match(r"\d*", line.text.strip())[0] for page in pages
                  for line in page.lines()]
        if starts != [str(n) for n in range(1, params["lines"] + 1)]:
            raise ValueError(f"the lines are not 1 to {params['lines']}, each once: {starts}")
    return family2.measure(params, pages)


def check(rows: dict, known: dict) -> tuple[int, list[str]]:
    """The control: how many cases of SimSun with family 2's sample are shown both here and in
    family 2's table (known), and those whose lines do not stand where family 2 has them."""
    before = {row["params"]["size"]: row["measured"] for row in known.values()
              if row["group"] == "named" and row["params"]["font"] == CONTROL
              and not row["held_out"] and "measured" in row}
    count, wrong = 0, []
    for label, row in rows.items():
        params = row["params"]
        if (row["held_out"] or row["group"] != "lines15" or params["font"] != CONTROL
                or params["sample"] != family2.SAMPLE or params["size"] not in before):
            continue
        count += 1
        if "measured" not in row or row["copies"] < 2:
            wrong.append(f"{label}: not measured in two copies")
        elif not agree(row["measured"], before[params["size"]]):
            wrong.append(f"{label}: {CONTROL} at {params['size']} pt has other lines than in "
                         "family 2")
    return count, wrong
