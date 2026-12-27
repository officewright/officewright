"""Family 7 (#804, #791): on which numbers the space above the first paragraph of a page depends,
and how a page break at the start of a paragraph behaves.

Paragraph A ends the page before; paragraph B starts the next page, which it reaches by
w:pageBreakBefore ("pbb"), by a new section on a next page ("section"), by a page break character
before its text ("br") or because A ends a full page ("flow"). Every line is exact, 12 pt, so
that B's baseline on the second page tells the space Word left above it.

The groups lead... (#791) put page and column breaks at the start of list items and indented
paragraphs. The groups more... give modes 11 and 12, which repeat a third of the changed cases
only, three pairs of spaces for each of the last changes.
"""

from sweep import Group, Page, case, rules

NUMBER = 7
TITLE = "the space above the first paragraph of a page, and breaks that start a paragraph"

BODY = 697.9
LINE = 12
PAGE_BREAK = '<w:r><w:br w:type="page"/></w:r>'
BREAKS = {
    "page": PAGE_BREAK,
    "two": PAGE_BREAK + PAGE_BREAK,
    "column": '<w:r><w:br w:type="column"/></w:r>',
    "line": "<w:r><w:br/></w:r>",
    "spaces": '<w:r><w:t xml:space="preserve">   </w:t></w:r>' + PAGE_BREAK,
}


def space(before: float = 0, after: float = 0, auto_before: bool = False,
          auto_after: bool = False) -> str:
    return rules.spacing(before=before, after=after, line=("exact", LINE),
                         before_auto=auto_before, after_auto=auto_after)


def line(text: str, **props) -> str:
    props.setdefault("space", space())
    return rules.para(rules.run(text) if text else "", widow_control=False, **props)


def top_case(start: str, a: int, b: int, extra: str = "none"):
    """extra: what is changed: ctx_both, ctx_a, ctx_b (w:contextualSpacing), auto_a, auto_b,
    auto_both (automatic spacing), empty (A has no text), table (A is in a table), br_end (the
    break ends A instead of starting B)."""
    ctx_a = extra in ("ctx_both", "ctx_a")
    ctx_b = extra in ("ctx_both", "ctx_b")
    auto_a = extra in ("auto_a", "auto_both")
    auto_b = extra in ("auto_b", "auto_both")

    def paragraph(text, sp, contextual=False, lead="", **props):
        xml = rules.para(lead + (rules.run(text) if text else ""), widow_control=False,
                         space=sp, **props)
        if contextual:
            # w:contextualSpacing stands after w:spacing and w:ind.
            xml = xml.replace(sp, sp + "<w:contextualSpacing/>", 1)
        return xml

    a_text = "" if extra == "empty" else "Aline talo"
    a_space = space(after=a, auto_after=auto_a)
    b_space = space(before=b, auto_before=auto_b)
    body = ""
    if start == "flow":
        # The label, the filler and A leave 4 pt: B's line cannot follow on the page. In a
        # table the space after A belongs to its row.
        used = LINE + LINE + 4 + (a if extra == "table" else 0)
        body += line("", space=rules.spacing(before=0, after=0, line=("exact", BODY - used)))
    props = {}
    if start == "section":
        props["sect"] = rules.sect_pr()
    end = PAGE_BREAK if extra == "br_end" else ""
    first = paragraph(a_text, a_space, ctx_a, **props)
    if end:
        first = first.replace("</w:p>", end + "</w:p>")
    if extra == "table":
        first = (
            '<w:tbl><w:tblPr><w:tblW w:w="9026" w:type="dxa"/></w:tblPr>'
            '<w:tblGrid><w:gridCol w:w="9026"/></w:tblGrid><w:tr><w:tc>'
            f'<w:tcPr><w:tcW w:w="9026" w:type="dxa"/></w:tcPr>{first}</w:tc></w:tr></w:tbl>')
    body += first
    second = {"page_break_before": True} if start == "pbb" else {}
    lead = PAGE_BREAK if start == "br" and not end else ""
    body += paragraph("Bline veni", b_space, ctx_b, lead, **second)
    body += line("Next sola")
    return case(body, part="top", start=start, after=a, before=b, extra=extra)


STARTS = ("pbb", "section", "br", "flow")
SPACES_AFTER = (0, 4, 6, 10, 12, 18, 24, 30, 48)
SPACES_BEFORE = (0, 4, 6, 12, 18, 24, 30, 48)
# Every pair but most of those without space before, where all formulas give nothing.
PAIRS = [(a, b) for a in SPACES_AFTER for b in SPACES_BEFORE if b or a in (0, 12, 24)]
FEW = [(0, 24), (10, 24), (24, 10), (12, 12), (24, 24), (24, 0)]


def top_cases(pairs) -> list:
    return [top_case(start, a, b) for start in STARTS for a, b in pairs]


def extras(autos: bool = True) -> list:
    out = [top_case(start, a, b, "ctx_both") for start in STARTS for a, b in FEW]
    out += [top_case(start, a, b, side) for start in ("pbb", "section", "flow")
            for side in ("ctx_a", "ctx_b") for a, b in ((10, 24), (24, 10))]
    if autos:
        out += [top_case(start, a, b, side) for start in STARTS
                for side, a, b in (("auto_a", 0, 24), ("auto_a", 0, 6), ("auto_b", 10, 0),
                                   ("auto_b", 30, 0), ("auto_both", 0, 0))]
    out += [top_case(start, a, b, "empty") for start in STARTS for a, b in FEW]
    out += [top_case(start, a, b, "table") for start in ("pbb", "br", "flow") for a, b in FEW]
    out += [top_case("br", a, b, "br_end") for a, b in FEW]
    return out


def more_cases(known) -> list:
    """Spaces that tell "none", the larger less the smaller and the space before alone apart,
    where A is in a table or ends with the break, but for the cases that are known already."""
    seen = {item.key() for item in known}
    found = [top_case(start, a, b, extra)
             for start, extra in (("pbb", "table"), ("br", "table"), ("flow", "table"),
                                  ("br", "br_end"))
             for a, b in ((0, 24), (10, 24), (24, 10))]
    return [item for item in found if item.key() not in seen]


# #791. Paragraph kinds: a list item with a literal label, one hanging indent without a list,
# a first-line indent, and no indent.
LABEL = "Q."
NUMBERING = (
    rules.abstract_num(1, "5A7E0001", [rules.level(0, "none", LABEL, left=720, hanging=360)])
    + rules.num(1, 1))
KINDS = {
    "list": {"list_item": (1, 0)},
    "hanging": {"ind": {"left": 504, "hanging": 504}},
    "first": {"ind": {"left": 720, "firstLine": 360}},
    "plain": {},
}


def lead_case(kind: str, breaks: str, before: int, place: str = "middle", after: int = 0):
    """place: middle (two lines above it on the page) or bottom (the page has 4 pt left, so the
    line of the break does not fit on it)."""
    body = line("Upper 1") if place == "middle" else line(
        "", space=rules.spacing(before=0, after=0, line=("exact", BODY - LINE - LINE - 4)))
    body += line("Aline talo", space=space(after=after))
    text = (rules.tab() if kind == "hanging" else "") + rules.run("Bline veni")
    body += rules.para(BREAKS[breaks] + text + rules.line_break_run() + rules.run("Cline sola"),
                       widow_control=False, space=space(before=before), **KINDS[kind])
    body += line("Next sola")
    return case(body, part="lead", kind=kind, breaks=breaks, before=before, place=place,
                after=after)


def lead_cases() -> list:
    out = [lead_case(kind, breaks, before) for kind in KINDS
           for breaks in ("page", "two", "column") for before in (0, 12, 24)]
    out += [lead_case(kind, "page", before, after=24) for kind in KINDS for before in (12, 24)]
    out += [lead_case(kind, breaks, before) for kind in ("list", "first")
            for breaks in ("line", "spaces") for before in (0, 24)]
    out += [lead_case(kind, "page", before, "bottom") for kind in KINDS for before in (0, 24)]
    return out


def groups() -> list[Group]:
    out = []
    for mode in (14, 15):
        out.append(Group(f"top{mode}", tuple(top_cases(PAIRS) + extras()), {"mode": mode}))
    some = {mode: extras(autos=mode == 12)[::3] for mode in (11, 12)}
    for mode in (11, 12):
        out.append(Group(f"top{mode}", tuple(top_cases(PAIRS) + some[mode]), {"mode": mode}))
    for mode in (12, 14, 15):
        out.append(Group(f"lead{mode}", tuple(lead_cases()),
                         {"mode": mode, "numbering": NUMBERING}, per_document=100))
    for mode in (11, 12):
        out.append(Group(f"more{mode}", tuple(more_cases(some[mode])), {"mode": mode}))
    return out


def measure(params: dict, pages: list[Page]) -> dict:
    """Where each of the case's lines stands: the page (0 for the case's first), the baseline and
    the x of its first glyph; the list label and the text of B with it."""
    found: dict[str, list] = {}
    for number, page in enumerate(pages):
        for row in page.lines():
            text = "".join(row.text.split())
            for name in ("Upper", "Aline", "Bline", "Cline", "Next"):
                if name in text:
                    if name in found:
                        raise ValueError(f"the line {name} is shown twice")
                    start = text.index(name)
                    inked = [g for g in row.glyphs if g.char.strip()]
                    found[name] = [number, row.y, inked[start].x]
            if "Q." in text:
                inked = [g for g in row.glyphs if g.char.strip()]
                found["label"] = [number, row.y, inked[text.index("Q.")].x]
    if "Bline" not in found:
        raise ValueError("no line of B")
    page, y, x = found["Bline"]
    return {"pages": len(pages), "b_page": page, "b_y": y, "b_x": x,
            "a": found.get("Aline", []), "label": found.get("label", []),
            "c": found.get("Cline", []), "next": found.get("Next", []),
            "upper": found.get("Upper", [])}
