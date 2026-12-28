"""Family 8 (#511): on which numbers the place of a floating table and of the text beside it
depends.

Series (params["series"]):
  a  where a table placed by w:tblpPr stands: across and down, by anchors, alignments, borders,
     cell margins, w:tblInd, w:tblW, distances from text and space before the next paragraph
  b  how wide the room beside an object (table, picture, text box) must be for a line to use it
  c  which line is the first at full width below a floating table, and the last above it
  d  two tables at one place, and a table that reaches past the foot of the page

Every length in params is in twips (1/20 pt) unless its name says otherwise.
"""

import sweep
from sweep import Group, Page, case, rules

NUMBER = 8
TITLE = "floating tables and the room beside floating objects"

FONT = "Liberation Sans"
# Cell and box text has a size of its own, so that the reader tells it from the body's text
# (8, 11 or 20 pt) and from the label (8 pt, alone on its line and taken out by the sweep).
CELL_SIZE = 9
TEXT_TW = 9026  # A4 with margins of 1440 twips.
# The foot of the body, and the top of a case's own content (below the label), in twips.
FOOT_TW = 16838 - 1440
START_TW = 1440 + 240
# Exact line heights in twips by the body's size.
PITCH = {8: 200, 11: 280, 20: 500}
# Advances of Liberation Sans in units of 2048 per em.
UNITS = {"i": 455, "n": 1139, "o": 1139, "m": 1706, " ": 569}
BOX_GREY = "BFBFBF"
BLACK, RED = "000000", "FF0000"


def _word(size: int, target_pt: int) -> str:
    """The word of m, n and i whose width at the size is closest to the target; the shortest of
    equally close ones."""
    best = None
    for m in range(0, 7):
        for n in range(0, 8):
            for i in range(0, 8):
                if not m + n + i:
                    continue
                width = (m * UNITS["m"] + n * UNITS["n"] + i * UNITS["i"]) * size / 2048
                key = (round(abs(width - target_pt), 4), m + n + i)
                if best is None or key < best[0]:
                    best = (key, "m" * m + "n" * n + "i" * i)
    return best[1]


def _width_tw(word: str, size: float) -> float:
    return sum(UNITS[c] for c in word) * size / 2048 * 20


def _spacing(line: int, before: int = 0, after: int = 0) -> str:
    return (f'<w:spacing w:before="{before}" w:after="{after}" w:line="{line}" '
            'w:lineRule="exact"/>')


def _para(text: str, size: float = 11, line: int = 280, before: int = 0, after: int = 0,
          ind: dict | None = None) -> str:
    return rules.para(rules.run(text, FONT, size) if text else "", widow_control=False,
                      space=_spacing(line, before, after), ind=ind)


def _words(word: str, count: int) -> str:
    return " ".join([word] * count)


def _body(size: float = 11, count: int = 220, word: str = "no", before: int = 0,
          line: int = 280, ind: dict | None = None) -> str:
    return _para(_words(word, count), size, line, before=before, ind=ind)


def _table(*, pos: str, rows: tuple = (400, 400, 400), wide: int = 4000, border: int = 4,
           cm: int = 108, tbl_ind: int | None = None, tbl_w: tuple | None = None,
           overlap: str = "", color: str = BLACK, name: str = "r", cant_split: bool = False,
           header: bool = False) -> str:
    """A table of one column floated by w:tblpPr of the attributes pos, its rows of exact
    heights."""
    pr = f"<w:tblpPr {pos}/>"
    if overlap:
        pr += f'<w:tblOverlap w:val="{overlap}"/>'
    value, kind = tbl_w or (wide, "dxa")
    pr += f'<w:tblW w:w="{value}" w:type="{kind}"/>'
    if tbl_ind is not None:
        pr += f'<w:tblInd w:w="{tbl_ind}" w:type="dxa"/>'
    pr += "<w:tblBorders>" + "".join(
        f'<w:{s} w:val="single" w:sz="{border}" w:space="0" w:color="{color}"/>'
        for s in ("top", "left", "bottom", "right", "insideH", "insideV")) + "</w:tblBorders>"
    pr += ('<w:tblLayout w:type="fixed"/><w:tblCellMar>'
           f'<w:left w:w="{cm}" w:type="dxa"/><w:right w:w="{cm}" w:type="dxa"/>'
           "</w:tblCellMar>")
    trs = ""
    for k, height in enumerate(rows, 1):
        tr = "<w:cantSplit/>" if cant_split else ""
        tr += f'<w:trHeight w:val="{height}" w:hRule="exact"/>'
        if header and k == 1:
            tr += "<w:tblHeader/>"
        trs += (f'<w:tr><w:trPr>{tr}</w:trPr><w:tc><w:tcPr><w:tcW w:w="{wide}" '
                f'w:type="dxa"/></w:tcPr>{_para(f"{name}{k:02d}", CELL_SIZE, 240)}</w:tc></w:tr>')
    return (f'<w:tbl><w:tblPr>{pr}</w:tblPr><w:tblGrid><w:gridCol w:w="{wide}"/></w:tblGrid>'
            f"{trs}</w:tbl>")


def _pos(v: str = "text", h: str = "margin", x: object = 1, y: int = 1, left: int = 180,
         right: int = 180, top: int = 0, bottom: int = 0) -> str:
    """The attributes of w:tblpPr; x is w:tblpX in twips, or a w:tblpXSpec value."""
    attrs = []
    for name, value in (("leftFromText", left), ("rightFromText", right),
                        ("topFromText", top), ("bottomFromText", bottom)):
        if value:
            attrs.append(f'w:{name}="{value}"')
    attrs.append(f'w:vertAnchor="{v}" w:horzAnchor="{h}"')
    if isinstance(x, str):
        attrs.append(f'w:tblpXSpec="{x}"')
    else:
        attrs.append(f'w:tblpX="{x}"')
    attrs.append(f'w:tblpY="{y}"')
    return " ".join(attrs)


# Series a.


def _place(mode: int = 15, *, v: str = "text", h: str = "margin", x: object = 1, y: int = 1,
           border: int = 4, cm: int = 108, dist: int = 180, tbl_ind: int | None = None,
           width: str = "dxa", top: int = 0, bottom: int = 0, before: int = 0,
           after: int = 0, pindent: int = 0, line: int = 280, parity: str = ""):
    """A case of series a: three lines, the table, and the paragraph it is anchored to."""
    tbl_w = {"dxa": None, "pct": (2500, "pct"), "auto": (0, "auto")}[width]
    ind = {"left": pindent} if pindent else None
    table = _table(pos=_pos(v, h, x, y, dist, dist, top, bottom), border=border, cm=cm,
                   tbl_ind=tbl_ind, tbl_w=tbl_w)
    first = rules.para(rules.lines([_words("no", 8)] * 3, FONT, 11), widow_control=False,
                       space=_spacing(280, 0, after), ind=ind)
    body = first + table + _body(before=before, line=line, ind=ind)
    if parity == "even":
        body = rules.para(rules.page_break_run(), widow_control=False,
                          space=_spacing(280)) + body
    params = dict(series="a", mode=mode, v=v, h=h, x=x, y=y, border=border, cm=cm, dist=dist,
                  tbl_ind=tbl_ind, width=width, top=top, bottom=bottom, before=before,
                  after=after, pindent=pindent, line=line, parity=parity)
    return mode, case(body, **params)


def _series_a() -> dict:
    found: list = []
    seen: set = set()

    def add(item) -> None:
        key = item[1].key()
        if key not in seen:
            seen.add(key)
            found.append(item)

    for mode in (14, 15):
        for h in ("text", "margin", "page"):
            for x in (-400, -100, 1, 200, 1000):
                for border in (4, 48):
                    for cm in (0, 108):
                        add(_place(mode, h=h, x=x, border=border, cm=cm))
        for h in ("margin", "page"):
            for tbl_ind in (360, -360):
                for x in (200, 600):
                    for cm in (0, 108):
                        add(_place(mode, h=h, x=x, cm=cm, tbl_ind=tbl_ind))
        for x in ("left", "center", "right"):
            for tbl_ind in (360, -360):
                add(_place(mode, x=x, tbl_ind=tbl_ind))
        for x in ("left", "right"):
            for h in ("text", "margin", "page"):
                for border in (4, 24, 48):
                    for cm in (0, 108):
                        add(_place(mode, h=h, x=x, border=border, cm=cm))
        for h in ("text", "margin", "page"):
            for border in (4, 48):
                add(_place(mode, h=h, x="center", border=border))
        for h in ("text", "margin"):
            for x in (1, "left"):
                add(_place(mode, h=h, x=x, pindent=720))
    for h in ("margin", "page"):
        for dist in (0, 180, 400):
            for x in (1, 200, "left", "right", "center"):
                add(_place(15, h=h, x=x, dist=dist))
            for x in ("left", "right"):
                add(_place(14, h=h, x=x, dist=dist))
    for width in ("pct", "auto"):
        for x in (1, "left", "center", "right"):
            add(_place(15, x=x, width=width))
    for mode in (14, 15):
        for y in (-400, -200, 1, 100, 200, 475, 1000):
            for border in (4, 48):
                for before in (0, 240):
                    add(_place(mode, y=y, border=border, before=before))
        for y in (1, 300):
            for top, bottom in ((200, 0), (0, 200), (400, 400)):
                add(_place(mode, y=y, top=top, bottom=bottom))
    for y in (1, 300):
        for before in (0, 240):
            add(_place(15, y=y, before=before, after=240))
            add(_place(15, y=y, before=before, after=240, border=24))
            add(_place(15, y=y, before=before, after=120))
            for border in (12, 24):
                add(_place(15, y=y, before=before, border=border))
        add(_place(15, y=y, border=48, cm=0))
        for line in (400, 560):
            add(_place(15, y=y, line=line))
    # Space before against the previous paragraph's space after: added or the larger one.
    for after in (240, 480):
        for before in (120, 360, 480):
            add(_place(15, y=100, before=before, after=after))
    for v, ys in (("margin", (1440, 2200)), ("page", (3000, 3701))):
        for y in ys:
            for border in (4, 48):
                add(_place(15, v=v, y=y, border=border))
    # Values Word's binary format gives a meaning of their own.
    for y in (0, -4, -8, -12):
        add(_place(15, y=y))
    for x in (0, -4, -8):
        add(_place(15, x=x))
    for x in (1, 200):
        for border in (4, 48):
            for cm in (0, 108):
                add(_place(12, x=x, border=border, cm=cm))
    for y in (1, 300):
        for before in (0, 240):
            add(_place(12, y=y, before=before))
    # The tables of tests/corpus/business, with their own numbers and Word's cell margins.
    for mode in (14, 15):
        for h, x, y in (("text", 930, 1), ("margin", 0, 475), ("margin", 39, 16),
                        ("margin", "center", 119), ("margin", "center", 9), ("text", 0, 1),
                        ("margin", 930, 16), ("margin", 39, 475)):
            add(_place(mode, h=h, x=x, y=y, border=6))
    # inside and outside depend on the page's parity, so each stands alone in its document.
    sided = [_place(15, h=h, x=x, parity=parity)
             for h in ("margin", "page") for x in ("inside", "outside")
             for parity in ("odd", "even")]
    by_mode: dict = {}
    for mode, item in found:
        by_mode.setdefault(mode, []).append(item)
    by_mode["sided"] = [item for _, item in sided]
    return by_mode


# Series b.


def _emu_anchor(n: int, width_tw: int, height_tw: int, graphic: str, across_tw: int,
                dist_left_tw: int, dist_right_tw: int) -> str:
    """rules.anchored_drawing() with every length in whole twips (1 twip is 635 EMU), square
    wrapping, at across_tw from the left margin and at the paragraph's top."""
    return (
        f'<wp:anchor distT="0" distB="0" distL="{dist_left_tw * 635}" '
        f'distR="{dist_right_tw * 635}" simplePos="0" relativeHeight="{251658240 + n}" '
        'behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">'
        '<wp:simplePos x="0" y="0"/>'
        f'<wp:positionH relativeFrom="margin"><wp:posOffset>{across_tw * 635}</wp:posOffset>'
        "</wp:positionH>"
        '<wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>'
        f'<wp:extent cx="{width_tw * 635}" cy="{height_tw * 635}"/>'
        '<wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapSquare wrapText="bothSides"/>'
        f"{rules.doc_pr(n)}<wp:cNvGraphicFramePr/>{graphic}</wp:anchor>"
    )


def _picture_graphic(width_tw: int, height_tw: int) -> str:
    size = f'<a:ext cx="{width_tw * 635}" cy="{height_tw * 635}"/>'
    return rules.graphic(
        rules.PIC_NS,
        f'<pic:pic xmlns:pic="{rules.PIC_NS}"><pic:nvPicPr><pic:cNvPr id="0" '
        'name="image1.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill>'
        f'<a:blip r:embed="{rules.media_id("image1.png")}"/><a:stretch><a:fillRect/>'
        f'</a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/>{size}</a:xfrm>'
        '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>')


def _box_graphic(width_tw: int, height_tw: int) -> str:
    size = f'<a:ext cx="{width_tw * 635}" cy="{height_tw * 635}"/>'
    content = _para("T", CELL_SIZE, 240)
    return rules.graphic(
        rules.WPS_NS,
        '<wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/>'
        f'{size}</a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>'
        f"{rules.solid(BOX_GREY)}{rules.NO_LINE}</wps:spPr>"
        f"<wps:txbx><w:txbxContent>{content}</w:txbxContent></wps:txbx>"
        '<wps:bodyPr rot="0" vert="horz" wrap="square" lIns="0" tIns="0" rIns="0" bIns="0" '
        'anchor="t" anchorCtr="0"><a:noAutofit/></wps:bodyPr></wps:wsp>')


def _room(mode: int = 15, *, obj: str = "picture", side: str = "right", free: int,
          target: int = 5, size: int = 11, ind: int = 0, dist: int = 0, other: int = 0):
    """A case of series b. free is the width from the margin of the free side to the object's
    edge, less the object's distance from text (dist): with an indent on that side the text's
    own room is free - ind. side is the side of the object the text has room on: right (the
    object at the left margin), left (at the right margin) or both, with other the free width
    on the left and free the one on the right."""
    word = _word(size, target)
    height = 800
    if side == "right":
        left_edge, width = 0, TEXT_TW - free - dist
    elif side == "left":
        left_edge, width = free + dist, TEXT_TW - free - dist
    else:
        left_edge, width = other + dist, TEXT_TW - free - other - 2 * dist
    attrs = {}
    if ind:
        attrs = {"right": ind} if side == "right" else {"left": ind}
    pitch = PITCH[size]
    lines = 1000 // pitch + 3
    step = _width_tw(word + " ", size)
    count = int(lines * TEXT_TW / step) + 4
    text = _words(word, count)
    params = dict(series="b", mode=mode, obj=obj, side=side, free=free, word=word, size=size,
                  word_tw=round(_width_tw(word, size), 2), ind=ind, dist=dist, other=other)
    if obj == "table":
        spec = {"right": "left", "left": "right"}.get(side)
        x: object = spec if spec else left_edge
        table = _table(pos=_pos("text", "margin", x, 1, dist, dist), rows=(400, 400),
                       wide=width, cm=0)
        body = table + _para(text, size, pitch, ind=attrs or None)
    else:
        graphic = (_picture_graphic if obj == "picture" else _box_graphic)(width, height)

        def body(*_, graphic=graphic):
            anchor = _emu_anchor(1, width, height, graphic, left_edge,
                                 dist if side != "right" else 0,
                                 dist if side != "left" else 0)
            run = (rules.picture_run(anchor) if obj == "picture" else rules.shape_run(anchor))
            return rules.para(run + rules.run(text, FONT, size), widow_control=False,
                              space=_spacing(pitch), ind=attrs or None)

    # docPr ids are unique only if each drawing of a document has its own.
    return mode, (body, params)


def _series_b() -> dict:
    found: list = []
    seen: set = set()

    def add(item) -> None:
        key = tuple(sorted(item[1][1].items()))
        if key not in seen:
            seen.add(key)
            found.append(item)

    candidates = (720, 1080, 1440)
    # The base scans.
    for pt in range(10, 81):
        add(_room(free=pt * 20))
    for half in range(61, 90, 2):
        add(_room(free=half * 10))
    for pt in range(10, 81, 2):
        add(_room(obj="table", free=pt * 20))
    for centre in candidates:
        for d in (-6, -4, -3, -2, -1, 1, 2, 3, 4, 6):
            add(_room(free=centre + d))
        for d in (-12, -9, -7, -6, -5, -4, -3, -2, -1, 1, 2, 3, 4, 5, 7, 9):
            add(_room(obj="table", free=centre + d))
    for d in (-6, -5, -3, -1, 0, 1, 3, 5, 6, 10):
        add(_room(obj="textbox", free=720 + d))
    # The first word.
    for pt in range(12, 61, 4):
        add(_room(free=pt * 20, target=15))
    for pt in range(20, 63, 3):
        add(_room(free=pt * 20, target=30))
    for pt in range(40, 81, 3):
        add(_room(free=pt * 20, target=60))
    for target in (60, 45):
        fit = round(_width_tw(_word(11, target), 11))
        for d in (-6, -3, -2, -1, 0, 1, 2, 3, 6):
            add(_room(free=fit + d, target=target))
    # The text's size.
    for size in (8, 20):
        for pt in range(10, 81, 3):
            add(_room(free=pt * 20, size=size))
        for d in (-3, -1, 1, 3):
            add(_room(free=720 + d, size=size))
            add(_room(free=1440 + d, size=size))
    # An indent of 18 pt on the free side.
    for pt in range(28, 107, 3):
        add(_room(free=pt * 20, ind=360))
    for centre in (1080, 1440, 1800):
        for d in (-3, -1, 0, 1, 3):
            add(_room(free=centre + d, ind=360))
    for pt in range(36, 71, 2):
        add(_room(free=pt * 20, ind=360, target=30))
    # Text boxes, distances from text, room at the left and at both sides.
    for pt in range(24, 77, 3):
        add(_room(obj="textbox", free=pt * 20))
    for pt in range(24, 77, 4):
        add(_room(free=pt * 20, dist=180))
        add(_room(obj="table", free=pt * 20, dist=180))
    # A distance of 9 pt puts the two readings of the free width apart from 27 to 36 pt.
    for pt in range(26, 37):
        add(_room(free=pt * 20, dist=180))
    for pt in (30, 33, 35):
        add(_room(obj="table", free=pt * 20, dist=180))
    for pt in range(24, 77, 2):
        add(_room(side="left", free=pt * 20))
    for pt in (32, 36, 40, 52, 56, 72):
        add(_room(obj="table", side="left", free=pt * 20))
    for pt in range(20, 77, 4):
        add(_room(side="both", free=pt * 20, other=pt * 20))
        add(_room(side="both", free=pt * 20, other=2000))
    for pt in (32, 36, 40, 54, 72):
        add(_room(obj="table", side="both", free=pt * 20, other=2000))
    # Older modes.
    for mode in (12, 14):
        for pt in range(10, 81, 3):
            add(_room(mode, free=pt * 20))
        for d in (-6, -3, -1, 0, 1, 3, 6, 9):
            add(_room(mode, obj="table", free=720 + d))
    return _drawn(found, 0)


def _drawn(found: list, number: int) -> dict:
    """The cases of series b by mode, their drawings numbered from the number after this."""
    by_mode: dict = {}
    for mode, (body, params) in found:
        if callable(body):
            # A docPr id of the case's own: documents hold cases in two orders.
            number += 1
            body = body().replace('<wp:docPr id="1" name="Drawing 1"/>',
                                  f'<wp:docPr id="{number}" name="Drawing {number}"/>')
        by_mode.setdefault(mode, []).append(case(body, **params))
    return by_mode


def _series_b_low() -> dict:
    """More of series b, below 23 pt: Word puts a word into 20 pt beside a picture
    (E-wrap-parts), so the least room is looked for there with a distance from text, beside
    text boxes, on the left and on both sides too. free leaves out the distance (180), so
    that a limit on the room with it is reached 180 twips earlier than one on the room
    without; the same tells whether a word may take the distance's room."""
    found: list = []
    low = range(100, 461, 20)
    for free in low:
        found.append(_room(free=free, dist=180))
        found.append(_room(obj="textbox", free=free))
        found.append(_room(side="left", free=free))
        found.append(_room(side="both", free=free, other=2000))
    for free in low[::2]:
        found.append(_room(obj="table", free=free, dist=180))
        found.append(_room(obj="table", side="left", free=free))
        found.append(_room(obj="table", side="both", free=free, other=2000))
        found.append(_room(side="both", free=free, other=free))
    # Below the 10 pt where the other scans begin.
    for free in range(110, 200, 10):
        found.append(_room(free=free))
        found.append(_room(obj="table", free=free))
    # A first word about as wide as the room, with the distance (d from -180) or without it.
    for target in (15, 30):
        fit = round(_width_tw(_word(11, target), 11))
        for obj in ("picture", "table"):
            for d in (-240, -190, -170, -120, -60, -20, -4, 4, 20):
                if fit + d > 0:
                    found.append(_room(obj=obj, free=fit + d, target=target, dist=180))
    return _drawn(found, 1000)


# Series c.


def _edge(mode: int = 15, *, rows: int, last: int = 400, y: int = 1, border: int = 4,
          top: int = 0, bottom: int = 0):
    """A case of series c: a table of rows exact rows of 20 pt, the last of height last,
    anchored to the paragraph of lines of 14 pt that follows it."""
    heights = (400,) * (rows - 1) + (last,)
    table = _table(pos=_pos("text", "margin", 1, y, 180, 180, top, bottom), rows=heights,
                   border=border)
    count = 100 + rows * 45 + y // 20
    params = dict(series="c", mode=mode, rows=rows, last=last, y=y, border=border, top=top,
                  bottom=bottom)
    return mode, case(table + _body(count=count), **params)


def _series_c() -> dict:
    found = []
    # The bottom edge at steps of 1 pt through a line.
    for rows in (1, 2, 3, 6):
        for k in range(14):
            found.append(_edge(rows=rows, last=400 + 20 * k))
    # Around the place where the table's bottom meets the top of a line (3 lines: 840 twips).
    for d in (-31, -21, -16, -12, -10, -8, -6, -4, -3, -2, -1, 1, 3, 5, 8):
        found.append(_edge(rows=2, last=440 + d))
    # With wide borders: around no, half, one and three border widths below the rows.
    for border in (24, 48):
        width = border * 5 // 2
        for centre in (0, -width // 2, -width, -3 * width):
            for d in (-7, -1, 3, 9):
                found.append(_edge(rows=2, last=440 + centre + d, border=border))
    for bottom in (100, 200):
        for k in range(0, 14, 2):
            found.append(_edge(rows=2, last=400 + 20 * k, bottom=bottom))
    # The top edge: w:tblpY below the anchor paragraph's top.
    for top in (0, 180):
        for k in range(14):
            found.append(_edge(rows=3, y=400 + 20 * k, top=top))
    for border in (4, 48):
        for d in (-31, -20, -15, -12, -10, -8, -6, -4, -2, -1, 1, 3, 5, 8, 12):
            found.append(_edge(rows=3, y=560 + d, border=border))
    for centre in (60, 120):
        for d in (-5, -1, 1, 5):
            found.append(_edge(rows=3, y=560 + centre + d, border=48))
    for k in range(0, 14):
        found.append(_edge(14, rows=2, last=400 + 20 * k))
    by_mode: dict = {}
    for mode, item in dict.fromkeys(found):
        by_mode.setdefault(mode, []).append(item)
    return by_mode


# Series d.


def _two(mode: int = 15, *, dx: int, dy: int = 0, over_a: str, over_b: str, v: str = "page",
         parted: bool = True, wide: int = 3000):
    y = 3000 if v == "page" else 1
    a = _table(pos=_pos(v, "margin", 1, y), wide=wide, overlap=over_a, name="A")
    b = _table(pos=_pos(v, "margin", 1 + dx, y + dy), wide=wide, overlap=over_b, color=RED,
               name="B")
    between = _para("", 11, 280) if parted else ""
    params = dict(series="d", kind="two", mode=mode, dx=dx, dy=dy, over_a=over_a,
                  over_b=over_b, v=v, parted=parted, wide=wide)
    return mode, case(a + between + b + _body(count=260), **params)


def _foot(mode: int = 15, *, past: int, v: str = "text", rows: str = "five", top: int = 0,
          bottom: int = 0):
    """A table 100 pt tall whose rows' foot stands past twips below the foot of the body,
    were it to stay where it is put."""
    heights = (2000,) if rows == "one" else (400,) * 5
    y = 1
    filler = ""
    if v == "text":
        above = FOOT_TW + past - 2000 - START_TW
        count = (above - 20) // 400
        rest = above - 400 * count
        filler = rules.para(rules.lines(["no no no"] * count, FONT, 11), widow_control=False,
                            space=_spacing(400))
        filler += _para("", 11, rest)
    else:
        y = FOOT_TW + past - 2000 - (1440 if v == "margin" else 0)
    table = _table(pos=_pos(v, "margin", 1, y, 180, 180, top, bottom), rows=heights,
                   cant_split=rows == "one", header=rows == "header")
    after = rules.para(rules.lines(["no no no no"] * 6, FONT, 11), widow_control=False,
                       space=_spacing(400))
    if v != "text":
        filler = _para(_words("no", 8), 11, 280)
    params = dict(series="d", kind="foot", mode=mode, past=past, v=v, rows=rows, top=top,
                  bottom=bottom)
    return mode, case(filler + table + after, **params)


def _series_d() -> dict:
    found = []
    both = (("never", "never"), ("", ""))
    for over_a, over_b in both:
        for dx in (0, 1000, 2900, 5000):
            for dy in (0, 200):
                found.append(_two(dx=dx, dy=dy, over_a=over_a, over_b=over_b))
        for dx in (0, 5000):
            for parted in (True, False):
                found.append(_two(dx=dx, over_a=over_a, over_b=over_b, v="text",
                                  parted=parted))
        for parted in (True, False):
            found.append(_two(dx=0, over_a=over_a, over_b=over_b, wide=6000, parted=parted))
        for dy in (200, 700):
            found.append(_two(dx=0, dy=dy, over_a=over_a, over_b=over_b, v="text"))
        for dx in (0, 1000):
            found.append(_two(14, dx=dx, over_a=over_a, over_b=over_b))
    for dx in (0, 1000):
        for over_a, over_b in (("never", ""), ("", "never")):
            found.append(_two(dx=dx, over_a=over_a, over_b=over_b))
    past = (-200, -20, 20, 40, 60, 100, 160, 200, 240, 300, 360, 400, 420, 500, 600, 800,
            1000, 1200)
    for value in past:
        found.append(_foot(past=value))
        found.append(_foot(past=value, rows="one"))
        found.append(_foot(past=value, v="page"))
        found.append(_foot(14, past=value))
    for value in past[1::2]:
        found.append(_foot(past=value, v="margin"))
    for value in (20, 200, 600):
        found.append(_foot(past=value, rows="header"))
        found.append(_foot(past=value, bottom=200))
    for value in (-20, -100):
        found.append(_foot(past=value, bottom=200))
    by_mode: dict = {}
    for mode, item in found:
        by_mode.setdefault(mode, []).append(item)
    return by_mode


def _series_d_edges() -> dict:
    """More pairs of tables: the second one's offset about the first one's width (3000), that
    and one distance from text (3180) and that and both (3360), and about the first one's
    height (1200)."""
    found = []
    never, free = ("never", "never"), ("", "")
    across = (2940, 2990, 2996, 3004, 3010, 3060, 3120, 3170, 3176, 3184, 3190, 3240, 3300,
              3350, 3356, 3364, 3370, 3450)
    down = (1100, 1160, 1190, 1196, 1204, 1210, 1220, 1240, 1300, 1370, 1390, 1500)
    for dx in across:
        found.append(_two(dx=dx, over_a=never[0], over_b=never[1]))
    for dy in down:
        found.append(_two(dx=0, dy=dy, over_a=never[0], over_b=never[1]))
    for dx in (2990, 3100, 3270):
        found.append(_two(dx=dx, over_a=free[0], over_b=free[1]))
    for dy in (1190, 1300):
        found.append(_two(dx=0, dy=dy, over_a=free[0], over_b=free[1]))
    for dx in (2990, 3010, 3170, 3190, 3350, 3370):
        found.append(_two(14, dx=dx, over_a=never[0], over_b=never[1]))
    for dy in (1190, 1220):
        found.append(_two(14, dx=0, dy=dy, over_a=never[0], over_b=never[1]))
    by_mode: dict = {}
    for mode, item in found:
        by_mode.setdefault(mode, []).append(item)
    return by_mode


def groups() -> list[Group]:
    result = []
    a = _series_a()
    sided = a.pop("sided")
    media = (rules.WRAP_PICTURE,)
    scans = {"b": ("free", "other"), "low": ("free", "other"), "c": ("last", "y")}

    def add(prefix: str, series: dict, options: dict) -> None:
        for mode in sorted(series):
            result.append(Group(f"{prefix}{mode}", tuple(series[mode]),
                                {"mode": mode, **options}, per_document=150,
                                steps=scans.get(prefix, ())))

    add("a", a, {})
    add("b", _series_b(), {"media": media})
    add("c", _series_c(), {})
    add("d", _series_d(), {})
    result.append(Group("asided", tuple(sided), {"mode": 15}, per_document=1))
    add("low", _series_b_low(), {"media": media})
    add("edge", _series_d_edges(), {})
    return result


# The reader.


def _shapes(page: Page) -> dict:
    """The painted shapes by what they are: table borders black and red, the grey of a text
    box and pictures."""
    found: dict = {}
    for shape in page.shapes:
        if shape.kind == "fill_image":
            found.setdefault("picture", []).append(shape)
            continue
        # Word fills its borders as thin rectangles; a stroked line counts too.
        if shape.kind not in ("fill_path", "stroke_path"):
            continue
        parts = [float(v) for v in shape.color.split()]
        if parts in ([0.0], [0.0, 0.0, 0.0]):
            found.setdefault("black", []).append(shape)
        elif parts == [1.0, 0.0, 0.0]:
            found.setdefault("red", []).append(shape)
        elif len(set(parts)) == 1 and 0.5 < parts[0] < 0.9:
            found.setdefault("grey", []).append(shape)
    return found


def _outline(shapes: list) -> list[float]:
    """x0, y0, x1, y1 of all the shapes."""
    return [round(min(s.x0 for s in shapes), 2), round(min(s.y0 for s in shapes), 2),
            round(max(s.x1 for s in shapes), 2), round(max(s.y1 for s in shapes), 2)]


def _border_widths(shapes: list) -> list[float]:
    """The width of the vertical border at the left and of the horizontal one at the top."""
    x0, y0 = min(s.x0 for s in shapes), min(s.y0 for s in shapes)
    across = [s.x1 - s.x0 for s in shapes if s.x0 - x0 < 0.05]
    down = [s.y1 - s.y0 for s in shapes if s.y0 - y0 < 0.05]
    return [round(min(across), 2), round(min(down), 2)]


def _body_lines(page: Page, size: float) -> list[list[float]]:
    """For every line of the body's text its baseline, then for each of its parts the x of the
    first glyph and the right end of the last one. A part ends where a gap wider than 1.2 em,
    spaces not counted, parts two glyphs."""
    glyphs = [g for g in page.glyphs if abs(g.size - size) < 0.3 and g.char.strip()]
    rows: list = []
    for glyph in sorted(glyphs, key=lambda g: (g.y, g.x)):
        if rows and glyph.y - rows[-1][0].y <= 0.5:
            rows[-1].append(glyph)
        else:
            rows.append([glyph])
    result = []
    for row in rows:
        row.sort(key=lambda g: g.x)
        line = [round(row[0].y, 2), round(row[0].x, 2)]
        end = row[0].x + row[0].advance
        for glyph in row[1:]:
            if glyph.x - end > max(8.0, 1.2 * size):
                line += [round(end, 2), round(glyph.x, 2)]
            end = glyph.x + glyph.advance
        line.append(round(end, 2))
        result.append(line)
    return result


def _cells(page: Page) -> list[list]:
    """The text of every cell or box line, with its first x and its baseline."""
    glyphs = [g for g in page.glyphs if abs(g.size - CELL_SIZE) < 0.2 and g.char.strip()]
    rows: list = []
    for glyph in sorted(glyphs, key=lambda g: (round(g.y, 1), g.x)):
        if (rows and abs(glyph.y - rows[-1][-1].y) <= 0.5
                and glyph.x - (rows[-1][-1].x + rows[-1][-1].advance) < 8):
            rows[-1].append(glyph)
        else:
            rows.append([glyph])
    return [["".join(g.char for g in row), round(row[0].x, 2), round(row[0].y, 2)]
            for row in rows]


def measure(params: dict, pages: list[Page]) -> dict:
    """Of every page of the case: the outlines of its tables (black and red borders), text box
    (grey) or picture, the text of cells with its first x and baseline, and the body's lines.
    For series b also the first line with text on a side of the object and beside it, and the
    words of the first lines."""
    size = params.get("size", 11)
    out: dict = {"pages": len(pages), "objects": [], "cells": [], "lines": []}
    total = 0
    for page in pages:
        shapes = _shapes(page)
        objects = {}
        for name, found in sorted(shapes.items()):
            objects[name] = _outline(found)
            if name in ("black", "red"):
                objects[name + "_border"] = _border_widths(found)
                total += 1
            else:
                total += 1
        out["objects"].append(objects)
        out["cells"].append(_cells(page))
        out["lines"].append(_body_lines(page, size))
    if not total:
        raise ValueError("no table, picture or box on the case's pages")
    if params.get("parity"):
        # Of the table's page. Only these cases stand alone in their documents, so that both
        # copies have the same pages.
        out["parity"] = next(page.number for page, objects in zip(pages, out["objects"])
                             if objects) % 2
    if not any(out["lines"]):
        raise ValueError("no line of body text")
    if params["series"] == "b":
        name = {"table": "black", "picture": "picture", "textbox": "grey"}[params["obj"]]
        if name not in out["objects"][0]:
            raise ValueError(f"no {params['obj']} on the case's first page")
        x0, y0, x1, y1 = out["objects"][0][name]
        first: dict = {"left": None, "right": None}
        for line in out["lines"][0]:
            baseline, spans = line[0], list(zip(line[1::2], line[2::2]))
            if not y0 < baseline < y1:
                continue
            for start, end in spans:
                side = "left" if end <= x0 + 1 else "right" if start >= x1 - 1 else None
                if side and first[side] is None:
                    first[side] = [baseline, start, end]
        out["beside_left"] = first["left"] is not None
        out["beside_right"] = first["right"] is not None
        out["first_left"] = first["left"] or []
        out["first_right"] = first["right"] or []
    return out


def _parted(measured: dict) -> tuple[dict, list]:
    """What was measured without the right ends of the lines of text, and those ends."""
    ends = []

    def without_ends(line: list) -> list:
        ends.append(line[2::2])
        return line[:1] + line[1::2]

    rest = dict(measured, lines=[[without_ends(line) for line in page]
                                 for page in measured["lines"]])
    for side in ("first_left", "first_right"):
        if side in rest:
            rest[side] = without_ends(rest[side])
    return rest, ends


def agree(a: dict, b: dict) -> bool:
    """Whether two copies measured the same: the right ends of lines drift in the PDF."""
    (rest_a, ends_a), (rest_b, ends_b) = _parted(a), _parted(b)
    return sweep.agree(rest_a, rest_b) and sweep.agree(ends_a, ends_b, sweep.ALONG_LINE)
