"""Family 3 (#795, #729, #802, #820): on which numbers the height of a line that holds a
picture or an inline box depends.

Every case stands between two plain lines of exactly 20 pt, "Bef" and "Aft", so that the
distance of their baselines less 20 pt is the height of what stands between them (in a table
cell: of the row, the table having no borders and no cell margins at top and bottom). The
tested line holds an inline object alone, or "Hxgp " and then the object.

The parameters name the object's kind (pic: DrawingML picture, box: DrawingML text box, vmlpic:
VML picture, vmlbox: VML text box) and height h in points; the font; the size of the paragraph
mark (mark), of the run that holds the object (run) and of the text beside it (text, 0 for
none); w:spacing's line and lineRule (in 1/240 of a line for auto, in points otherwise), before
and after; the place (body; cell: the last paragraph of a table cell; cellfirst: a cell's first
paragraph, followed by an empty one of exactly 10 pt) and the compatibility mode.
"""

from sweep import Group, Page, case, rules

NUMBER = 3
TITLE = "the height of a line that holds a picture or an inline box"
FRAME = "Liberation Sans"
FRAME_LINE = 20
CELL_AFTER = 10
TEXT = "Hxgp"
PICTURE = ("image1.png", rules.grey_png(96, 16))
WIDTH = {"pic": 72, "vmlpic": 72, "box": 144, "vmlbox": 144}
CAL, TNR, ARIAL, LIB = "Calibri", "Times New Roman", "Arial", "Liberation Sans"


def spec(h, font=LIB, mark=11, run=None, text=0, line=240, rule="auto", before=0, after=0,
         place="body", kind="pic") -> dict:
    return dict(kind=kind, h=float(h), font=font, mark=mark,
                run=run if run is not None else (text or mark), text=text, line=line, rule=rule,
                before=before, after=after, place=place)


def steps(first: float, last: float, step: float) -> list[float]:
    return [round(first + step * k, 2) for k in range(round((last - first) / step) + 1)]


def low() -> list[dict]:
    """Single lines around the height of the text: where the object starts to set the line."""
    found = []
    for font, size, first, last, step in (
            (LIB, 11, 7.5, 15, 0.5), (LIB, 20, 16, 25, 0.5), (CAL, 11, 8, 15.5, 0.5),
            (TNR, 11, 8, 14.5, 0.5), (ARIAL, 36, 30, 43, 1), (CAL, 8, 6, 11, 0.5),
            (TNR, 24, 20, 29, 1)):
        found += [spec(h, font, size) for h in steps(first, last, step)]
    found += [spec(h, font, size) for h in (2, 3, 4, 5)
              for font, size in ((LIB, 11), (CAL, 20), (TNR, 36))]
    # The run that holds the picture is of another size than the paragraph mark.
    found += [spec(h, LIB, mark, run) for mark, run, heights in (
        (11, 20, (8, 10, 11, 14, 18, 19, 21, 24)), (20, 11, (8, 10, 11, 14, 18, 19, 21, 24)),
        (8, 36, (6, 10, 20, 34, 38, 43))) for h in heights]
    # Heights a quarter of a point off a half point, for a rounding of the object's height.
    found += [spec(h, LIB, 11, kind=kind) for kind in ("pic", "box")
              for h in (20.25, 24.75, 40.25, 40.75, 72.25, 100.75)]
    return found


def mult() -> list[dict]:
    """Pictures alone under multiple spacing."""
    found = [spec(h, font, 11, line=line) for font in (LIB, CAL)
             for h in (5, 9, 11, 13, 16) for line in (192, 259, 276, 480)]
    found += [spec(h, font, 11, line=line) for font in (LIB, CAL)
              for h in (14.5, 20, 33, 50, 71.05, 100.5, 150, 200)
              for line in (192, 216, 259, 276, 300, 360, 480, 720)
              if h * line / 240 <= 600]
    found += [spec(h, font, size, line=line) for font, size in ((TNR, 24), (ARIAL, 8), (LIB, 36),
                                                                (CAL, 20))
              for h in (20, 50, 120) for line in (216, 276, 480, 720)]
    # The mark and the picture's run differ: whose line does the multiple take?
    found += [spec(h, LIB, mark, run, line=line) for mark, run in ((11, 28), (28, 11))
              for h in (8, 40, 90) for line in (192, 276, 480)]
    return found


def gap() -> list[dict]:
    """An object beside text, single spacing: is the font's line gap above the object?"""
    found = []
    # ascent and ascent with line gap of each font, in em, to centre the scan on them
    for font, ascent, top in ((TNR, 0.891, 0.934), (ARIAL, 0.905, 0.938), (LIB, 0.905, 0.938),
                              (CAL, 0.952, 0.952)):
        for size in (11, 20, 36):
            heights = [ascent * size - 1, ascent * size, top * size + 0.5, top * size + 1.5,
                       top * size + 3]
            found += [spec(round(h * 4) / 4, font, size, text=size) for h in heights]
            found += [spec(h, font, size, text=size) for h in (60, 120.5)]
    found += [spec(h, LIB, 11, text=11) for h in (5, 8, 9, 10, 10.5, 11, 12, 13)]
    found += [spec(h, TNR, 12, text=12) for h in (8, 10, 11, 11.5, 12, 13, 14, 16)]
    return found


def beside() -> list[dict]:
    """Text and object under multiple spacing, and text of another size than the mark."""
    found = [spec(h, font, 11, text=11, line=line) for font in (LIB, CAL)
             for h in (8, 12, 16, 24, 40, 71, 120.5)
             for line in (192, 216, 259, 276, 360, 480)]
    found += [spec(h, LIB, mark, text=text, line=line)
              for mark, text in ((24, 11), (11, 24), (36, 8))
              for h in (16, 30, 90) for line in (240, 276, 480)]
    found += [spec(h, font, size, text=size, line=line) for font, size in ((TNR, 20), (ARIAL, 8),
                                                                           (TNR, 36))
              for h in (30, 90) for line in (216, 276, 480)]
    # The object's run is larger than the text beside it.
    found += [spec(h, LIB, 11, 28, text=11, line=line) for h in (8, 20, 40)
              for line in (240, 480)]
    return found


def fixed() -> list[dict]:
    """exact and atLeast, and space before and after."""
    found = [spec(h, LIB, 11, text=text, rule="exact", line=line) for text in (0, 11)
             for line in (10, 14, 20, 40, 80) for h in (8, 20, 40, 100)]
    found += [spec(h, LIB, 11, text=text, rule="atLeast", line=line) for text in (0, 11)
              for line in (6, 12, 20, 40, 80) for h in (8, 20, 40, 100)]
    found += [spec(h, LIB, 11, text=text, line=line, before=before, after=after)
              for text in (0, 11) for h in (20, 60) for line in (240, 276, 480)
              for before, after in ((12, 0), (0, 12), (6, 6))]
    return found


def cell() -> list[dict]:
    found = [spec(h, LIB, 11, line=line, place="cell")
             for h in (8, 10, 12, 14, 20, 40, 71) for line in (240, 276, 480)]
    found += [spec(h, LIB, 20, line=line, place="cell")
              for h in (16, 19, 22, 24) for line in (240, 276, 480)]
    found += [spec(h, LIB, 11, text=11, line=line, place="cell")
              for h in (12, 20, 40, 71) for line in (240, 276, 480)]
    found += [spec(h, LIB, 11, line=line, place="cellfirst")
              for h in (9, 20, 71) for line in (240, 276, 480)]
    found += [spec(h, CAL, 11, line=line, place="cell") for h in (20, 71) for line in (276, 480)]
    found += [spec(h, TNR, 20, text=text, place="cell") for text in (0, 20) for h in (20, 40)]
    found += [spec(h, LIB, 11, rule=rule, line=line, place="cell")
              for rule, line in (("exact", 14), ("exact", 40), ("atLeast", 40)) for h in (20, 60)]
    return found


def kinds() -> list[dict]:
    """The same questions for a DrawingML text box, a VML picture and a VML text box."""
    found = []
    for kind in ("box", "vmlpic", "vmlbox"):
        found += [spec(h, LIB, 11, text=text, line=line, kind=kind) for text in (0, 11)
                  for h in (10, 20, 40, 90) for line in (240, 276, 480)]
        found += [spec(h, font, size, text=size, kind=kind)
                  for font, size in ((TNR, 11), (TNR, 36)) for h in (50, 90)]
        found += [spec(h, LIB, 20, kind=kind) for h in (16, 20, 24)]
        found += [spec(h, LIB, 11, kind=kind, place="cell") for h in (10, 40)]
    return found


def old_mode() -> list[dict]:
    """A part of every question once more, for compatibility mode 14."""
    found = [spec(h, LIB, 11) for h in (5, 9, 10, 11, 12, 12.5, 13, 14)]
    found += [spec(h, LIB, 20) for h in (17, 19, 21, 22, 24)]
    found += [spec(h, LIB, 11, line=line) for h in (9, 20, 50, 71.05, 150)
              for line in (192, 276, 480)]
    found += [spec(h, CAL, 11, line=line) for h in (20, 71.05) for line in (259, 480)]
    found += [spec(h, font, size, text=size) for font in (TNR, ARIAL) for size in (11, 36)
              for h in (size, size + 2, 60)]
    found += [spec(h, LIB, 11, text=11, line=line) for h in (8, 24, 71)
              for line in (192, 276, 480)]
    found += [spec(h, LIB, 24, text=11, line=line) for h in (16, 90) for line in (240, 480)]
    found += [spec(h, LIB, 11, text=text, rule=rule, line=line) for text in (0, 11)
              for rule, line in (("exact", 20), ("atLeast", 40)) for h in (8, 40)]
    found += [spec(h, LIB, 11, line=line, place="cell") for h in (10, 20, 71)
              for line in (240, 480)]
    found += [spec(h, LIB, 11, text=text, line=276, kind=kind)
              for kind in ("box", "vmlpic", "vmlbox") for text in (0, 11) for h in (10, 40)]
    found += [spec(h, TNR, 11, text=11, kind=kind) for kind in ("box", "vmlbox") for h in (50, 90)]
    return found


def twips_of(points: float) -> float:
    return round(points * 20) / 20


def frame(value: str, height: float = FRAME_LINE) -> str:
    content = rules.run(value, FRAME, 10) if value else ""
    return rules.para(content, widow_control=False, mark=rules.rpr(FRAME, 10)[7:-8],
                      space=rules.spacing(before=0, after=0, line=("exact", height)))


def object_run(n: int, p: dict) -> str:
    kind, h, width = p["kind"], p["h"], WIDTH[p["kind"]]
    props = rules.rpr(p["font"], p["run"])[7:-8]
    style = f"width:{width}pt;height:{h:g}pt"
    empty = rules.para(mark=rules.rpr(FRAME, 1)[7:-8],
                       space=rules.spacing(before=0, after=0, line=("auto", 240)))
    if kind == "pic":
        return rules.picture_run(rules.inline_drawing(
            n, width, h, rules.drawing_picture(PICTURE[0], width, h)), props)
    if kind == "box":
        return rules.shape_run(rules.inline_drawing(
            n, width, h, rules.wps_shape(width, h, empty, insets=(0, 0, 0, 0))), props)
    if kind == "vmlpic":
        # Each case has the picture frame's shape type under an id of its own, so that no
        # case depends on one another case of its document defines, and none is twice.
        frame_id = f"_x0000_t75_{n}"
        shape_type = rules.PICTURE_FRAME.replace('id="_x0000_t75"', f'id="{frame_id}"')
        return (f'<w:r><w:rPr>{props}</w:rPr><w:pict>{shape_type}<v:shape id="p{n}" '
                f'type="#{frame_id}" style="{style}"><v:imagedata '
                f'r:id="{rules.media_id(PICTURE[0])}" o:title=""/></v:shape></w:pict></w:r>')
    return rules.vml_text_shape("rect", f"b{n}", style, empty, props=props)


def table(content: str) -> str:
    width = rules.TEXT_W
    none = "".join(f'<w:{side} w:val="nil"/>'
                   for side in ("top", "left", "bottom", "right", "insideH", "insideV"))
    return (f'<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/><w:tblBorders>{none}</w:tblBorders>'
            '<w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="108" w:type="dxa"/>'
            '<w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr>'
            f'<w:tblGrid><w:gridCol w:w="{width}"/></w:tblGrid><w:tr><w:tc><w:tcPr>'
            f'<w:tcW w:w="{width}" w:type="dxa"/></w:tcPr>{content}</w:tc></w:tr></w:tbl>')


def body(n: int, p: dict) -> str:
    content = object_run(n, p)
    if p["text"]:
        content = rules.run(TEXT + " ", p["font"], p["text"]) + content
    tested = rules.para(
        content, widow_control=False, mark=rules.rpr(p["font"], p["mark"])[7:-8],
        space=rules.spacing(before=p["before"], after=p["after"], line=(p["rule"], p["line"])))
    if p["place"] == "cell":
        tested = table(tested)
    elif p["place"] == "cellfirst":
        tested = table(tested + frame("", CELL_AFTER))
    return frame("Bef") + tested + frame("Aft")


_GROUPS: list[Group] = []


def groups() -> list[Group]:
    if _GROUPS:
        return _GROUPS
    number = 0
    for name, make, mode in (("low", low, 15), ("mult", mult, 15), ("gap", gap, 15),
                             ("text", beside, 15), ("rule", fixed, 15), ("cell", cell, 15),
                             ("kind", kinds, 15), ("m14", old_mode, 14)):
        cases, seen = [], set()
        for item in make():
            key = tuple(sorted(item.items()))
            if key in seen:
                continue
            seen.add(key)
            number += 1
            cases.append(case(body(number, item), mode=mode, **item))
        options = {"media": (PICTURE,)}
        if mode != 15:
            options["mode"] = mode
        _GROUPS.append(Group(name, tuple(cases), options))
    return _GROUPS


def measure(params: dict, pages: list[Page]) -> dict:
    """The baselines of "Bef", of the tested line's text and of its blank glyphs (the mark's),
    and of "Aft", from the top of the page; the box of the picture or of the box's outline;
    the page of each, counted from the case's first. between is the distance of the two frame
    baselines less the frame line's 20 pt."""
    frames: dict[str, list[tuple[int, float]]] = {"Bef": [], "Aft": []}
    text: list[tuple[int, float, float, str]] = []
    blanks: list[tuple[int, float, float]] = []
    found: list[tuple[int, float, float, float, float]] = []
    picture = params["kind"] in ("pic", "vmlpic")
    for number, page in enumerate(pages):
        for line in page.lines(0.05):
            word = line.text.strip()
            for name in frames:
                if word.startswith(name):
                    frames[name].append((number, line.y))
                    break
            else:
                if word:
                    text.append((number, line.y, line.x, word))
                else:
                    blanks.append((number, line.y, line.glyphs[0].x))
        for shape in page.shapes:
            wanted = shape.kind == "fill_image" if picture else shape.kind == "stroke_path"
            if wanted:
                found.append((number, shape.x0, shape.y0, shape.x1, shape.y1))
    if len(frames["Bef"]) != 1 or len(frames["Aft"]) != 1:
        raise ValueError(f"the frame lines are not once each: {frames}")
    if not found:
        raise ValueError("no picture or outline")
    (bef_page, bef), (aft_page, aft) = frames["Bef"][0], frames["Aft"][0]
    words = "".join(t[3] for t in text)
    if params["text"] and words.replace(" ", "") != TEXT:
        raise ValueError(f"the tested text is {words!r}")
    if not params["text"] and words:
        raise ValueError(f"text where the object stands alone: {words!r}")
    object_page = found[0][0]
    x0, y0 = min(f[1] for f in found), min(f[2] for f in found)
    x1, y1 = max(f[3] for f in found), max(f[4] for f in found)
    result = {
        "pages": len(pages), "bef": bef, "bef_page": bef_page, "aft": aft, "aft_page": aft_page,
        "object": [x0, y0, x1, y1], "object_page": object_page, "objects": len(found),
        "text_y": [t[1] for t in text], "text_x": [t[2] for t in text],
        "text_page": [t[0] for t in text],
        "blank_y": [b[1] for b in blanks], "blank_x": [b[2] for b in blanks],
    }
    if bef_page == aft_page:
        result["between"] = round(aft - bef - FRAME_LINE, 3)
    if object_page == bef_page:
        result["object_below_bef"] = [round(y0 - bef, 3), round(y1 - bef, 3)]
    return result
