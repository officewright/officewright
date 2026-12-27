"""Family 5 (#482): on which numbers the line with a footnote reference stays on its page when
its footnote does not fit below it.

A case fills its page with one empty paragraph of exact height, so that "room" points are left
below the line with the reference, and ends with a line of 120 pt that never fits on the page,
so that every case has two pages and a note Word defers stays with its case.

The groups main15 and main14 vary the room, the note and the paragraph. The groups ec... rebuild
the ends of the pages of the two business documents where Word keeps the line (note 21 of
form-ec-state-aid-notification-de, note 27 of -el) with their properties as direct formatting
and invented words, and change one property at a time (param "change").
"""

import re

from sweep import Group, Page, case, rules

NUMBER = 5
TITLE = "footnotes: whether the line with the reference stays when its note does not fit"

BODY = 697.9
LEFT = 72.0  # sect_pr()'s left margin; the business documents' page has 70.85
LABEL = 12
LINE = 12
CALIBRI = 1.2207
TIMES = 1.1499
TAIL = 120


def exact(points: float) -> str:
    return rules.spacing(before=0, after=0, line=("exact", points))


def filler(points: float) -> str:
    return rules.para("", space=exact(points), widow_control=False)


def reference(kind: str, size: float | None = None) -> str:
    sz = f'<w:sz w:val="{rules.half_points(size)}"/>' if size else ""
    return f'<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/>{sz}</w:rPr>{kind}</w:r>'


def footnote(prefix: str, count: int, size: float = 10, before: float = 0, after: float = 0,
             widow: bool = True, tab: bool = False, font: str | None = None, **props) -> str:
    """One paragraph of count lines "<prefix> k", parted by line breaks."""
    values = [f"{prefix} {k} nira oltu" for k in range(1, count + 1)]
    values[0] = values[0] if tab else " " + values[0]
    small = size if size != 10 else None
    mark = reference("<w:footnoteRef/>", small) + (rules.tab(font, small) if tab else "")
    return rules.para(
        mark + rules.lines(values, font, small), p_style="FootnoteText", widow_control=widow,
        space=rules.spacing(before=before, after=after, line=("auto", 240)),
        mark=f'<w:sz w:val="{rules.half_points(small)}"/>' if small else None, **props)


# The main series: Calibri, as the rule documents of footnotes.

SEPARATOR = 11 * CALIBRI


def main_case(room: int, note_lines: int, n: int = 3, k: int = 3, *, before: int = 0,
              after: int = 0, size: int = 10, widow: bool = True, note_widow: bool = True,
              keep_lines: bool = False, keep_next: bool = False, prior: int = 0,
              prior_lines: int = 1, table: bool = False):
    """room is what is left below the line with the reference: for the separator and the note,
    or, when earlier notes are on the page, for the note below them (their heights computed
    from Calibri's line height)."""
    ids = prior + 1
    notes = [footnote(f"Prior {i}.", prior_lines) for i in range(1, prior + 1)]
    notes.append(footnote("Note", note_lines, size, before, after, note_widow))
    used = LABEL + k * LINE + room
    if prior:
        used += LINE + SEPARATOR + prior * prior_lines * 10 * CALIBRI
    height = round((BODY - used) * 20) / 20

    def body(*got: int) -> str:
        if len(got) != ids:
            raise ValueError("the ids do not match the notes")
        out = ""
        if prior:
            out += rules.para(rules.run("Held") + "".join(
                rules.note_reference(i) for i in got[:-1]), space=exact(LINE))
        out += filler(height)
        values = [f"Body {j} talo veni" for j in range(1, n + 1)]
        runs = ""
        for j, value in enumerate(values, 1):
            runs += rules.run(value)
            if j == k:
                runs += rules.note_reference(got[-1])
            if j < n:
                runs += rules.line_break_run()
        paragraph = rules.para(runs, space=exact(LINE), widow_control=widow,
                               keep_lines=keep_lines, keep_next=keep_next)
        if table:
            paragraph = (
                '<w:tbl><w:tblPr><w:tblW w:w="9026" w:type="dxa"/></w:tblPr>'
                '<w:tblGrid><w:gridCol w:w="9026"/></w:tblGrid><w:tr><w:tc>'
                f'<w:tcPr><w:tcW w:w="9026" w:type="dxa"/></w:tcPr>{paragraph}</w:tc>'
                "</w:tr></w:tbl>")
        out += paragraph
        if keep_next:
            out += rules.para(rules.run("Next 1"), space=exact(LINE))
        return out + rules.para(rules.run("After 1"), space=exact(TAIL))

    return case(body, notes=tuple(notes), room=room, note_lines=note_lines, para_lines=n,
                ref_line=k, note_before=before, note_after=after, note_size=size, widow=widow,
                note_widow=note_widow, keep_lines=keep_lines, keep_next=keep_next, prior=prior,
                prior_lines=prior_lines, table=table)


def near(lines: int, size: int = 10) -> list[int]:
    """Whole points of room around the separator with one line, two lines and the whole note,
    and a few between and beyond."""
    pitch = size * CALIBRI
    rooms = set()
    for count in {1, min(2, lines), lines}:
        limit = int(SEPARATOR + count * pitch)
        rooms.update(range(limit - 1, limit + 3))
    rooms.update((8, int(SEPARATOR + lines * pitch) + 7))
    return sorted(rooms)


PLACES = [(1, 1), (2, 1), (2, 2), (3, 1), (3, 2), (3, 3), (4, 1), (4, 2), (4, 3), (4, 4),
          (5, 1), (5, 3), (5, 4), (5, 5), (6, 1), (6, 3), (6, 5), (6, 6)]


def main_series() -> list:
    found = {}

    def add(*args, **kwargs):
        item = main_case(*args, **kwargs)
        found[item.key()] = item

    # The limits, for every length of note, in four places.
    for lines in range(1, 7):
        for n, k in ((1, 1), (3, 2), (4, 4), (4, 1)):
            for room in near(lines):
                add(room, lines, n, k)
    # Every place of the line in its paragraph.
    for lines in (1, 3, 4):
        for n, k in PLACES:
            for room in (4, 18, 30, 36, 47, 66):
                add(room, lines, n, k)
    # Widow control of the paragraph and of the note.
    for lines in (3, 4):
        for n, k in ((2, 2), (3, 1), (4, 3)):
            for widow, note_widow in ((False, True), (True, False), (False, False)):
                for room in (16, 30, 45):
                    add(room, lines, n, k, widow=widow, note_widow=note_widow)
    # Spacing and size of the note.
    for lines in (1, 3):
        for size in (8, 10):
            base = int(SEPARATOR + lines * size * CALIBRI)
            for before, after in ((0, 0), (6, 0), (0, 6), (6, 6), (12, 0), (0, 12)):
                for delta in (-3, 3, 9, 15):
                    if (size, before, after) != (10, 0, 0):
                        add(base + delta, lines, 3, 2, size=size, before=before, after=after)
    # keepLines and keepNext.
    for lines in (1, 3):
        for n, k in ((1, 1), (3, 1), (3, 3)):
            for room in (10, 30, 45, 70):
                add(room, lines, n, k, keep_lines=True)
                add(room, lines, n, k, keep_next=True)
    # Notes before this one on the page: room is what is left below them.
    for lines in (1, 3, 4):
        for prior, prior_lines in ((1, 1), (2, 1), (3, 1), (1, 4), (3, 3)):
            for room in (4, 14, 27, 40):
                add(room, lines, 2, 2, prior=prior, prior_lines=prior_lines)
    # The reference in a table cell.
    for lines in (1, 3, 4):
        for n, k in ((1, 1), (3, 2), (3, 3)):
            for room in (10, 22, 28, 34, 42, 56):
                add(room, lines, n, k, table=True)
    return list(found.values())


def older(items: list) -> list:
    """The part of the main series that mode 14 repeats: one case in six, and one in three of
    the cases with earlier notes."""
    return [item for i, item in enumerate(items)
            if i % 6 == 0 or (dict(item.params)["prior"] and i % 3 == 0)]


# The pages of the business documents. Times New Roman 12, mode 14, A4 with side margins of
# 1417 twips; the footer's paragraph has 18 pt before, so the body ends 774.7 pt from the top.

EC_TOP = 56.7
EC_BOTTOM = 774.7
EC_FONT = "Times New Roman"
BOX = "☐"
EC_SETTINGS = "".join(
    f'<w:compatSetting w:name="{name}" w:uri="{rules.WORD_URI}" w:val="{value}"/>'
    for name, value in (("compatibilityMode", 14),
                        ("overrideTableStyleFontSizeAndJustification", 1),
                        ("enableOpenTypeFeatures", 1), ("doNotFlipMirrorIndents", 1),
                        ("useWord2013TrackBottomHyphenation", 0)))
EC_DEFAULTS = {
    "run_default_fonts": f'w:ascii="{EC_FONT}" w:hAnsi="{EC_FONT}" w:eastAsia="{EC_FONT}" '
                         f'w:cs="{EC_FONT}"',
    "run_default_size": 12,
}


def ec_section(kind: str) -> str:
    """footer: the business documents' page with their footer; margin: the same body without a
    footer, by the bottom margin; plain: the page of the rule documents."""
    if kind == "plain":
        return ""
    return rules.section(
        size=(11907, 16839), sides=(1417, 1417), header_distance=709,
        margins=(1134, 1134 if kind == "footer" else 1345),
        refs=(("footerReference", "default", "footer1.xml"),) if kind == "footer" else ())


FOOTER = rules.header_part("footer1.xml", rules.para(
    rules.run("7"), jc="center", space=rules.spacing(before=18, after=0, line=("auto", 240))))

# What a business document has, by name, and the plain value "change" gives one of them.
DE = {"free": 12, "note_lines": 4, "note_before": 6, "note_jc": "both", "note_hang": True,
      "note_widow": True, "para_before": 6, "para_after": 6, "para_jc": "both",
      "para_indent": 850, "para_lines": 2, "ref_line": 2, "widow": True, "before_para": "dots",
      "next": "heading", "prior": "one", "prior_before": 6, "box": False}
EL = {"free": 33, "note_lines": 3, "note_before": 6, "note_jc": "both", "note_hang": True,
      "note_widow": True, "para_before": 6, "para_after": 6, "para_jc": "both",
      "para_indent": 1417, "para_lines": 1, "ref_line": 1, "widow": True, "before_para": "none",
      "next": "noted", "prior": "three", "prior_before": 6, "box": True}
CHANGES = {
    "none": {},
    "note_before_0": {"note_before": 0},
    "all_note_before_0": {"note_before": 0, "prior_before": 0},
    "note_left": {"note_jc": None},
    "note_no_hang": {"note_hang": False},
    "note_widow_off": {"note_widow": False},
    "note_1_line": {"note_lines": 1},
    "note_2_lines": {"note_lines": 2},
    "note_6_lines": {"note_lines": 6},
    "para_spacing_0": {"para_before": 0, "para_after": 0},
    "para_after_0": {"para_after": 0},
    "para_left": {"para_jc": None},
    "para_no_indent": {"para_indent": 0},
    "widow_off": {"widow": False},
    "para_1_line": {"para_lines": 1, "ref_line": 1},
    "para_2_lines_ref_1": {"para_lines": 2, "ref_line": 1},
    "para_2_lines_ref_2": {"para_lines": 2, "ref_line": 2},
    "para_4_lines_ref_4": {"para_lines": 4, "ref_line": 4},
    "before_dots": {"before_para": "dots"},
    "before_none": {"before_para": "none"},
    "next_tall": {"next": "tall"},
    "next_heading": {"next": "heading"},
    "next_heading_no_keep": {"next": "loose"},
    "next_noted": {"next": "noted"},
    "prior_none": {"prior": "none"},
    "prior_one": {"prior": "one"},
    "prior_three": {"prior": "three"},
    "prior_one_line": {"prior": "short"},
    "box": {"box": True},
    "no_box": {"box": False},
    "plain_note": {"note_before": 0, "prior_before": 0, "note_jc": None, "note_hang": False},
    "plain_para": {"para_before": 0, "para_after": 0, "para_jc": None, "para_indent": 0},
}
PRIORS = {"none": [], "short": [1], "one": [4], "three": [3, 5, 3]}


def ec_case(document: str, change: str, free: int, group: str = "footer"):
    base = DE if document == "de" else EL
    p = dict(base)
    p.update(CHANGES[change])
    pitch, note_pitch, gothic = 12 * TIMES, 10 * TIMES, 15.6
    priors = PRIORS[p["prior"]]
    notes = [footnote(f"Prior {i}.", count, before=p["prior_before"], tab=True, jc="both",
                      ind={"left": 720, "hanging": 720})
             for i, count in enumerate(priors, 1)]
    notes.append(footnote(
        "Note", p["note_lines"], before=p["note_before"], widow=p["note_widow"],
        tab=p["note_hang"], jc=p["note_jc"],
        ind={"left": 720, "hanging": 720} if p["note_hang"] else None))
    if p["next"] == "noted":
        notes.append(footnote("Tail", 3, before=6, tab=True, jc="both",
                              ind={"left": 720, "hanging": 720}))
    spaced = rules.spacing(before=p["para_before"], after=p["para_after"], line=("auto", 240))
    # Heights in points; Word takes the larger of the space after and the space before.
    used = LABEL
    ahead = 0.0
    if priors:
        used += LINE
    if p["before_para"] == "dots":
        used += 6 + pitch
        ahead = 12
    used += max(ahead, p["para_before"])
    first = gothic if p["box"] else pitch
    used += first + (p["ref_line"] - 1) * pitch
    notes_area = sum(p["prior_before"] + c * note_pitch for c in priors)
    bottom, top = (770.0, 72.0) if group == "plain" else (EC_BOTTOM, EC_TOP)
    # free: from the bottom of the line with the reference to where the separator begins when
    # only the earlier notes are on the page (without earlier notes, to where a separator
    # would begin at the bottom of the body).
    separator = pitch
    height = round((bottom - top - used - notes_area - separator - free) * 20) / 20

    def body(*got: int) -> str:
        mine = got[len(priors)]
        out = filler(height)
        if priors:
            out += rules.para(rules.run("Held") + "".join(
                rules.note_reference(i) for i in got[:len(priors)]), space=exact(LINE))
        if p["before_para"] == "dots":
            out += rules.para(
                rules.run("Pre 1 ragu sel an ") + rules.tab(), jc="both",
                tabs=[("left", 9072, "dot")], ind={"left": 720},
                space=rules.spacing(before=6, after=12, line=("auto", 240)))
        runs = ""
        for j in range(1, p["para_lines"] + 1):
            if j == 1 and p["box"]:
                runs += rules.run("a)") + rules.tab() + rules.run(BOX, "MS Gothic")
            runs += rules.run(f"Body {j} talo veni sul ragu melo")
            if j == p["ref_line"]:
                runs += rules.note_reference(mine) + rules.run(" ira.")
            if j < p["para_lines"]:
                runs += rules.line_break_run()
        ind = None
        if p["para_indent"]:
            ind = {"left": p["para_indent"]}
            if p["box"]:
                ind["hanging"] = 567
        out += rules.para(runs, space=spaced, jc=p["para_jc"], ind=ind,
                          widow_control=p["widow"])
        normal = rules.spacing(before=6, after=6, line=("auto", 240))
        if p["next"] in ("heading", "loose"):
            out += rules.para(
                rules.styled_run("9.", "<w:b/><w:smallCaps/>") + rules.tab()
                + rules.styled_run("Head ulm", "<w:b/><w:smallCaps/>"),
                keep_next=p["next"] == "heading", tabs=[("left", 850)],
                ind={"left": 850, "hanging": 850},
                space=rules.spacing(before=18, after=6, line=("auto", 240)))
            out += rules.para(rules.lines([f"After {j} sola" for j in (1, 2)]), jc="both",
                              space=normal)
        elif p["next"] == "noted":
            out += rules.para(
                rules.run("After 1 sola") + rules.line_break_run() + rules.run("After 2 sola")
                + rules.note_reference(got[-1]), jc="both",
                ind={"left": 1417, "hanging": 567}, space=normal)
        return out + rules.para(rules.run("Tall 1"), space=exact(TAIL))

    return case(body, notes=tuple(notes), section=ec_section(group), document=document,
                change=change, free=free, variant=group)


def ec_changes(group: str, changes) -> list:
    """Every change of each document at the document's own free space and at one other; a
    change that gives the document what it has already is left out."""
    out = []
    for document, base, frees in (("de", DE, (12, 24, 4)), ("el", EL, (33, 20, 38))):
        for change in changes:
            if change != "none" and all(base[k] == v for k, v in CHANGES[change].items()):
                continue
            out += [ec_case(document, change, free, group) for free in frees]
    return out


def groups() -> list[Group]:
    main = main_series()
    ec = ec_changes("footer", CHANGES)
    for document, business in (("de", 12), ("el", 33)):
        ec += [ec_case(document, "none", free) for free in
               (2, 6, 18, 27, 30, 36, 40, 44, 50)
               if free not in ((business, 24, 4) if document == "de" else (business, 20, 38))]
    ec14 = {"compat_settings_written": EC_SETTINGS, "mode": 14, **EC_DEFAULTS}
    core = ("none", "note_before_0", "prior_none", "next_tall", "plain_para", "plain_note")
    other = []
    for name, options in (("ec15", {"mode": 15}), ("ec12", {"mode": 12}),
                          ("ecset", {"mode": 14})):
        other.append(Group(name, tuple(ec_changes("footer", core)),
                           {**EC_DEFAULTS, **options, "headers": (FOOTER,)}, per_document=120))
    return [
        Group("main15", tuple(main), per_document=120, steps=("room",)),
        Group("main14", tuple(older(main)), {"mode": 14}, per_document=120, steps=("room",)),
        Group("ec14", tuple(ec), {**ec14, "headers": (FOOTER,)}, per_document=120),
        *other,
        Group("ecmargin", tuple(ec_changes("margin", core)), ec14, per_document=120),
        Group("ecplain", tuple(ec_changes("plain", core)), ec14, per_document=120),
    ]


# The heading is in small capitals, which a PDF holds as capitals.
MARK = re.compile(r"(Body|Note|Prior|After|Head|HEAD|Pre|Next|Tail|Tall|Held)"
                  r"(\d*(?:\.\d+)?)")


def measure(params: dict, pages: list[Page]) -> dict:
    """The page (0 for the case's first) and baseline of every line of the case by its mark,
    and every separator: page, y, left edge and width."""
    lines: dict[str, list[float]] = {}
    separators = []
    for number, page in enumerate(pages):
        for line in page.lines():
            found = MARK.search("".join(line.text.split()))
            if not found:
                continue
            name = found.group(1).capitalize() + found.group(2)
            if name in lines:
                raise ValueError(f"the line {name} is shown twice")
            lines[name] = [number, line.y]
        for shape in page.shapes:
            if shape.kind.endswith("path") and shape.y1 - shape.y0 < 1.5 \
                    and shape.x1 - shape.x0 > 100 and shape.x0 < LEFT + 10:
                mark = [number, shape.y0, shape.x0, round(shape.x1 - shape.x0, 3)]
                if mark not in separators:  # a path can be both filled and stroked
                    separators.append(mark)
    if "change" in params:
        base = DE if params["document"] == "de" else EL
        ref = f"Body{ {**base, **CHANGES[params['change']]}['ref_line']}"
    else:
        ref = f"Body{params['ref_line']}"
    if ref not in lines:
        raise ValueError(f"no line {ref}")
    note = sorted((k for k in lines if k.startswith("Note")), key=lambda k: int(k[4:]))
    if not note:
        raise ValueError("no line of the note")
    return {
        "ref_page": lines[ref][0], "ref_y": lines[ref][1],
        "note_pages": [lines[k][0] for k in note], "note_y": [lines[k][1] for k in note],
        "lines": sorted([name, *where] for name, where in lines.items()),
        "separators": separators, "pages": len(pages),
    }
