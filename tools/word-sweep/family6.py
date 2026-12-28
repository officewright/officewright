"""Family 6 (#794): the gap between a Chinese character and Latin text or a digit
(w:autoSpaceDE, w:autoSpaceDN), and the punctuation mark that hangs past the right edge
(w:overflowPunct).

Group size: one left-aligned line with three digits or letters (two at the largest sizes)
between Chinese characters, so three gaps before and three after; the size of one side varies
with the other at 12 pt, or both together. Group hang: a line of 20 characters of 12 pt and a
mark, with the right indent set so that the line up to the mark's end reaches `over` twips past
it, in a document that does not compress punctuation. Group just: a justified line with five gaps
and right indents of 0 to 240 twips. Group squeeze: the lines of hang, and lines with a comma
inside as well, in a document that compresses punctuation (w:characterSpacingControl), as the
Chinese business documents do: there a mark can be held because it hangs or because it is
narrower, and its x tells which.

The Chinese text is in SimSun, 1 em wide (w:eastAsia, language zh-CN).
"""

from sweep import Group, Page, case, rules

NUMBER = 6
TITLE = "the space between Chinese and Latin text, and hanging punctuation"
HAN = "SimSun"
LATIN = "Times New Roman"
TEXT_TWIPS = 9026
CHARS = "中文测试内容版面排列方式字体大小行距段落标题正文说明合同条款项目"
MARKS = ("\uff0c", "\u3002", "\uff09", "\u201d")


def run(value: str, size: float, latin: str = LATIN) -> str:
    half = int(size * 2)
    hint = ' w:hint="eastAsia"' if value == "\u201d" else ""
    return (f'<w:r><w:rPr><w:rFonts w:ascii="{latin}" w:hAnsi="{latin}" w:eastAsia="{HAN}" '
            f'w:cs="{latin}"{hint}/><w:sz w:val="{half}"/><w:szCs w:val="{half}"/>'
            f'<w:lang w:val="en-US" w:eastAsia="zh-CN"/></w:rPr>{rules.text(value)}</w:r>')


def paragraph(runs: str, *, right: int = 0, jc: str = "left", hang: bool = True,
              de: bool = True, dn: bool = True) -> str:
    """rules.para() has no w:overflowPunct and no w:autoSpace*; they stand in the schema's
    order here."""
    def flag(name: str, on: bool) -> str:
        return f"<w:{name}/>" if on else f'<w:{name} w:val="0"/>'
    return ('<w:p><w:pPr><w:widowControl w:val="0"/>'
            f'{flag("overflowPunct", hang)}{flag("autoSpaceDE", de)}{flag("autoSpaceDN", dn)}'
            f'<w:ind w:right="{right}"/><w:jc w:val="{jc}"/></w:pPr>{runs}</w:p>')


def gaps_case(han: float, other: float, sign: str, latin: str = LATIN, de: bool = True,
              dn: bool = True):
    runs = run("中", han, latin)
    # Two digits instead of three where three would wrap the line.
    pairs = 3 if 4 * han + 1.5 * other + 1.5 * max(han, other) < 430 else 2
    for k in range(pairs):
        runs += run(sign, other, latin) + run(CHARS[k + 1], han, latin)
    return case(paragraph(runs, de=de, dn=dn), han=han, other=other, sign=sign, latin=latin,
                de=de, dn=dn)


def size_cases():
    sizes = [k / 2 for k in range(10, 41)] + [float(k) for k in range(21, 73, 3)]
    found = {}

    def add(*args, **kwargs):
        item = gaps_case(*args, **kwargs)
        found.setdefault(item.key(), item)

    for sign in ("1", "x"):
        for size in sizes:
            add(size, 12.0, sign)
            add(12.0, size, sign)
    for size in range(5, 73):
        add(float(size), float(size), "1")
    for size in range(6, 73, 2):
        add(float(size), float(size), "1", latin="Calibri")
    for size in (10.5, 16.0, 36.0):
        for de, dn in ((False, True), (True, False)):
            for sign in ("1", "x"):
                add(size, size, sign, de=de, dn=dn)
    return list(found.values())


# Overhangs in twips of the line up to the mark's end: 0, half the mark (120) and the whole
# mark (240) are where the plausible limits lie.
ON = (-12, -4, 4, 12, 24, 48, 72, 96, 108, 112, 116, 120, 124, 128, 132, 144, 168, 192, 216,
      228, 232, 236, 240, 244, 248, 252, 264, 288, 320, 360)
OFF = (-12, -4, 4, 12, 24, 48, 72, 96, 108, 116, 120, 124, 132, 168, 216, 232, 240, 248, 264,
       320)
BEFORE_MARK = 20


def hang_case(mark: str, hang: bool, jc: str, over: int, inner: int | None = None):
    """A line of BEFORE_MARK characters and the mark, `over` twips too long; inner is the place
    of a comma among those characters."""
    right = TEXT_TWIPS - ((BEFORE_MARK + 1) * 240 - over)
    head = CHARS[:BEFORE_MARK]
    if inner is not None:
        head = head[:inner] + MARKS[0] + head[inner + 1:]
    runs = run(head, 12) + run(mark, 12) + run(CHARS[BEFORE_MARK:] + CHARS[:10], 12)
    more = {} if inner is None else {"inner": inner}
    return case(paragraph(runs, right=right, jc=jc, hang=hang), mark=mark, hang=hang, jc=jc,
                over=over, right=right, **more)


def hang_cases():
    found = []
    for mark in MARKS:
        for hang in (True, False):
            for jc in ("left", "both"):
                for over in (ON if hang else OFF):
                    found.append(hang_case(mark, hang, jc, over))
    return found


def squeeze_cases():
    """The lines of hang_cases(), and with a comma inside, which can give up half its width
    too, so that up to one and a half marks could go."""
    return hang_cases() + [
        hang_case(MARKS[0], hang, jc, over, inner=10)
        for hang in (True, False) for jc in ("left", "both")
        for over in (*ON[::2], 356, 364, 420, 476, 484)]


def just_cases():
    # Five gaps on the first line: after x, around 1 and around 2.
    text = [("x", True), ("中文测试", False), ("1", True), ("内容版面", False), ("2", True),
            ((CHARS * 2)[8:56], False)]
    runs = "".join(run(value, 12) for value, _ in text)
    return [case(paragraph(runs, right=right, jc="both"), right=right)
            for right in range(0, 241, 4)]


def groups() -> list[Group]:
    scan = ("over", "right")
    return [Group("size", tuple(size_cases())),
            Group("hang", tuple(hang_cases()), steps=scan),
            Group("just", tuple(just_cases())),
            Group("squeeze", tuple(squeeze_cases()), {"character_spacing": "compressPunctuation"},
                  steps=scan)]


def han(char: str) -> bool:
    return "\u4e00" <= char <= "\u9fff"


def latin(char: str) -> bool:
    return char.isascii() and char.isalnum()


def measure(params: dict, pages: list[Page]) -> dict:
    """The first line's glyphs: their characters, x, advances and sizes; the gap after each
    glyph (the next one's x less this one's x and advance); those between Chinese and Latin
    text apart, before and after the Latin; the right end of the line."""
    lines = [line for page in pages for line in page.lines()]
    if not lines:
        raise ValueError("no line under the label")
    shown = [g for g in lines[0].glyphs if g.char.strip()]
    text = "".join(g.char for g in shown)
    if not any(han(c) for c in text):
        raise ValueError(f"no Chinese character on line 1: {text!r}")
    pairs = list(zip(shown, shown[1:]))
    gap = [round(b.x - a.x - a.advance, 3) for a, b in pairs]
    result = {
        "text": text,
        "x": [g.x for g in shown],
        "advance": [g.advance for g in shown],
        "size": [g.size for g in shown],
        "gap": gap,
        "han_latin": [d for d, (a, b) in zip(gap, pairs) if han(a.char) and latin(b.char)],
        "latin_han": [d for d, (a, b) in zip(gap, pairs) if latin(a.char) and han(b.char)],
        "end": round(shown[-1].x + shown[-1].advance, 3),
        "lines": len(lines),
    }
    if "mark" in params:
        if len(lines) < 2:
            raise ValueError("fewer than two lines")
        # The comma inside is the same character: the mark is the one after BEFORE_MARK others.
        result["held"] = params["mark"] in text[BEFORE_MARK:]
        result["chars"] = len(text)
        result["second"] = "".join(g.char for g in lines[1].glyphs if g.char.strip())[:3]
    return result
