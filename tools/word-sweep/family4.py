"""Family 4 (#767, #715): on which numbers the size and the shift of small capitals,
superscripts and subscripts depend.

A case is one line in one font and size: a capital H, the tested piece and H again. The piece
is "Hxnnnn" in small capitals (caps), "2222" as a superscript (super) or a subscript (sub),
or "Hxnnnn" in small capitals as a superscript (capsuper): there the H shows the index's size
and the other letters the size of small capitals in it.

The parameters name the piece (kind), the font, w:sz in half points (sz) and the
compatibility mode.
"""

from sweep import Group, Page, case, rules

NUMBER = 4
TITLE = "the size and the shift of small capitals, superscripts and subscripts"
CALIBRI, ARIAL, TIMES, NOTO = "Calibri", "Arial", "Times New Roman", "Noto Sans"
TEST = "Officewright Test Subscript"
CAPS_PIECE, INDEX_PIECE = "Hxnnnn", "2222"
KINDS = {
    "caps": (CAPS_PIECE, "<w:smallCaps/>", ""),
    "super": (INDEX_PIECE, "", '<w:vertAlign w:val="superscript"/>'),
    "sub": (INDEX_PIECE, "", '<w:vertAlign w:val="subscript"/>'),
    "capsuper": (CAPS_PIECE, "<w:smallCaps/>", '<w:vertAlign w:val="superscript"/>'),
}
# Sizes are w:sz, in half points. 0.65 of a size falls half way between two half points at
# 5, 15, 25 ... 65 pt: w:sz 10, 30, 50 ... 130, which the lists take with their neighbours.
TIES = tuple(sz + d for sz in (10, 30, 50, 70, 90, 110, 130) for d in (-1, 0, 1))
UPPER = tuple(range(84, 145, 6))


def sizes(*parts) -> tuple[int, ...]:
    return tuple(sorted({sz for part in parts for sz in part if 2 <= sz <= 144}))


WIDE = sizes(range(2, 81), UPPER, (99, 101, 129, 143))
DENSE = sizes(range(2, 41), range(41, 81, 3), UPPER, TIES)
HALF = sizes(range(2, 17, 2), range(17, 49, 2), range(52, 81, 8), UPPER[::2], TIES[:12])
THIN = sizes((2, 3, 7, 13, 16, 17, 19, 21, 22, 23, 24, 26, 28, 33, 36, 40, 48, 56, 72, 96, 144),
             TIES[:9])
SIZES = {
    "caps": {CALIBRI: WIDE, NOTO: DENSE, ARIAL: THIN, TIMES: THIN, TEST: THIN},
    "super": {CALIBRI: HALF, NOTO: DENSE, ARIAL: THIN, TIMES: THIN, TEST: HALF},
    "sub": {CALIBRI: HALF, NOTO: DENSE, ARIAL: THIN, TIMES: THIN, TEST: HALF},
    "capsuper": {CALIBRI: HALF, NOTO: THIN, ARIAL: THIN[::2], TIMES: THIN[::2], TEST: THIN[::2]},
}
# Modes 12 and 14: every tenth size, and one tie of 0.65.
OLD_SIZES = (11, 21, 30, 51)


def props(font: str, sz: int, toggle: str = "", align: str = "") -> str:
    """Run properties in the schema's order, w:vertAlign after the sizes."""
    return (f'<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:eastAsia="{font}" w:cs="{font}"/>'
            f'{toggle}<w:sz w:val="{sz}"/><w:szCs w:val="{sz}"/>{align}')


def body(kind: str, font: str, sz: int) -> str:
    piece, toggle, align = KINDS[kind]
    full = props(font, sz)
    runs = "".join(
        f"<w:r><w:rPr>{style}</w:rPr>{rules.text(value)}</w:r>"
        for value, style in (("H", full), (piece, props(font, sz, toggle, align)), ("H", full)))
    return rules.para(runs, widow_control=False, mark=full,
                      space=rules.spacing(before=0, after=0, line=("auto", 240)))


_GROUPS: list[Group] = []


def groups() -> list[Group]:
    if _GROUPS:
        return _GROUPS
    for mode in (15, 14, 12):
        cases = [
            case(body(kind, font, sz), kind=kind, font=font, sz=sz, mode=mode)
            for kind, fonts in SIZES.items() for font, listed in fonts.items()
            for sz in (listed if mode == 15 else OLD_SIZES)
        ]
        _GROUPS.append(Group(f"m{mode}", tuple(cases), {} if mode == 15 else {"mode": mode}))
    return _GROUPS


def measure(params: dict, pages: list[Page]) -> dict:
    """The line's stretches of glyphs of one size on one baseline, from left to right: the
    text of each, the size in the PDF, the font, the baseline from the top of the page, the
    baseline below the first H's (negative above it), and the x of each glyph."""
    if len(pages) != 1:
        raise ValueError(f"{len(pages)} pages")
    glyphs = sorted((g for g in pages[0].glyphs if g.char.strip()), key=lambda g: g.x)
    piece = KINDS[params["kind"]][0]
    if "".join(g.char for g in glyphs).upper() != f"H{piece}H".upper():
        raise ValueError(f"the line reads {''.join(g.char for g in glyphs)!r}")
    first, last = glyphs[0], glyphs[-1]
    if abs(first.y - last.y) > 0.01 or abs(first.size - last.size) > 0.01:
        raise ValueError("the two full-size H differ: the line is broken")
    stretches: list[list] = []
    for glyph in glyphs:
        if stretches and (glyph.size, glyph.y, glyph.font) == (
                stretches[-1][0].size, stretches[-1][0].y, stretches[-1][0].font):
            stretches[-1].append(glyph)
        else:
            stretches.append([glyph])
    return {
        "text": ["".join(g.char for g in s) for s in stretches],
        "size": [s[0].size for s in stretches],
        "font": [s[0].font for s in stretches],
        "baseline": [s[0].y for s in stretches],
        "below": [round(s[0].y - first.y, 3) for s in stretches],
        "x": [g.x for g in glyphs],
        "glyph_size": [g.size for g in glyphs],
        "glyph_below": [round(g.y - first.y, 3) for g in glyphs],
    }
