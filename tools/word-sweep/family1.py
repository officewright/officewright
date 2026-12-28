"""Family 1 (#497): on which numbers it depends whether Word narrows the spaces of a
justified line to keep one more word.

Each case is one justified paragraph of Liberation Sans whose first line holds `n` words, a space
after each, and then the tested word (`word`); the right indent, in steps of 1 twip, sets how far
the line with the word reaches past its end at the spaces' natural width (`over`, in twips). The
text of a scan stays the same, only the room changes. Two limits are searched apart: a share of
the tested word with the space before it, and a quarter of the line's spaces.

`right` is the right indent as written, in twips; `over` is rounded, by up to half a twip: the
overhang itself is the line's natural width less the 9026 twips of the text's width less `right`.
In group count `n` is still the words before the tested one, 14; the line's spaces, 13 to 16, are
those of `head`, its text up to the tested word's end. Kind bigspace has spaces of 24 pt, which
`head` does not show: the fourth and the ninth with limit quarter, the one before the tested word
with limit share.

A sixth of the scans of the groups share, quart and size is held out whole; each kind of group
count has one scan for each limit, and the groups coarse and m14 take coarse steps.

Group share: the share, over 8 numbers of spaces; the tested words are chosen for each number so
that the share binds before the quarter wherever it can (with 2 and 3 spaces it cannot, so
those scans decide whether the quarter is a limit of its own). Group quart: the quarter, with a
long word. Group size: both at 8 and 14 pt. Group count: which spaces and which words count,
in steps of 2 twips, with two controls per scan. Group coarse: every number of spaces with
words of about 15, 40 and 90 pt, in coarse steps from a tenth to half as much again of the
limits, so that a rule neither formula describes still shows where it lies. Group m14:
compatibility mode 14.

Widths are those of tests/fonts/liberation; Word's renders (E-justify-narrow) place glyphs at
the advances of the nominal size.
"""

import unicodedata

import sweep
from sweep import ROOT, Group, Page, case, rules

NUMBER = 1
TITLE = "the narrowing of the spaces of justified lines"
FONT = "Liberation Sans"
TEXT_TWIPS = 9026
TAB = 720
NUMBERS = (2, 3, 5, 8, 11, 14, 20, 30)
# Liberation Sans advances in 1/2048 of the em, of the characters the cases use.
_ADVANCES: dict[str, int] = {}


def advance(char: str) -> int:
    if not _ADVANCES:
        _ADVANCES.update(_read_advances())
    return _ADVANCES[char]


def _read_advances() -> dict[str, int]:
    """The advance of every Latin-1 character, from the font's cmap (format 4) and hmtx."""
    import struct

    data = (ROOT / "tests/fonts/liberation/LiberationSans-Regular.ttf").read_bytes()
    tables = {}
    for k in range(struct.unpack_from(">H", data, 4)[0]):
        tag, _, offset, length = struct.unpack_from(">4sIII", data, 12 + 16 * k)
        tables[tag.decode()] = offset
    metrics = struct.unpack_from(">H", data, tables["hhea"] + 34)[0]
    cmap = tables["cmap"]
    for k in range(struct.unpack_from(">H", data, cmap + 2)[0]):
        platform, encoding, offset = struct.unpack_from(">HHI", data, cmap + 4 + 8 * k)
        sub = cmap + offset
        if (platform, encoding) == (3, 1) and struct.unpack_from(">H", data, sub)[0] == 4:
            break
    count = struct.unpack_from(">H", data, sub + 6)[0] // 2
    ends = struct.unpack_from(f">{count}H", data, sub + 14)
    starts = struct.unpack_from(f">{count}H", data, sub + 16 + 2 * count)
    deltas = struct.unpack_from(f">{count}H", data, sub + 16 + 4 * count)
    ranges_at = sub + 16 + 6 * count
    ranges = struct.unpack_from(f">{count}H", data, ranges_at)
    found = {}
    for code in range(32, 256):
        for k in range(count):
            if starts[k] <= code <= ends[k]:
                if ranges[k]:
                    glyph = struct.unpack_from(
                        ">H", data, ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k]))[0]
                    glyph = (glyph + deltas[k]) & 0xFFFF if glyph else 0
                else:
                    glyph = (code + deltas[k]) & 0xFFFF
                found[chr(code)] = struct.unpack_from(
                    ">H", data, tables["hmtx"] + 4 * min(glyph, metrics - 1))[0]
                break
    return found


def width(text: str, size: float) -> float:
    return sum(advance(c) for c in text) * size / 2048


def space(size: float) -> float:
    return width(" ", size)


# Words before the tested one: each list cycles to the number of spaces. Fewer spaces take
# longer words, so that no line is very short; many take very short ones.
BEFORE = {
    2: ["through", "another"], 3: ["house", "under", "place"],
    5: ["more", "clear", "round", "carry", "them"],
    8: ["home", "here", "even", "which", "under", "years", "much", "stand"],
    11: ["open", "been", "often", "page", "seem", "learn", "came", "name", "each", "hand", "work"],
    14: ["the", "was", "our", "new", "day", "all", "one", "two", "old", "set", "far", "got",
         "let", "see"],
    20: ["go", "we", "my", "is", "of", "it", "in", "as", "to", "on", "be", "he", "by", "up",
         "no", "so", "at", "an", "or", "us"],
    30: ["is", "it", "a", "in", "if", "of", "i", "to", "a", "it", "is", "i", "an", "it", "a"],
}
# With a long tested word the line of 30 spaces must still fit the page.
BEFORE_30_LONG = ["it", "a", "i", "is", "a", "i"]
# The tested words of the share scans, by number of spaces (24 scans).
SHARE_WORDS = {
    2: ("i",), 3: ("i", "a"), 5: ("i", "r", "a"), 8: ("i", "a", "of"),
    11: ("a", "the", "that"), 14: ("a", "the", "that", "these"),
    20: ("the", "these", "around", "another"),
    30: ("the", "mountain", "everything", "understand"),
}
LONG_WORD = "international"  # 69 pt at 12 pt: longer than any share the quarter allows
AFTER = "and then the text goes on to end the case."


def before_words(n: int, long_word: bool = False) -> list[str]:
    source = BEFORE_30_LONG if n == 30 and long_word else BEFORE[n]
    return [source[k % len(source)] for k in range(n)]


def quarter(n: int, size: float) -> float:
    return 0.25 * n * space(size)


def shares(n: int, word: float, size: float) -> tuple[float, float]:
    """The two share formulas: 35 % and n / (3n - 2) of the word with the space before it."""
    unit = word + space(size)
    return 0.35 * unit, n / (3 * n - 2) * unit


def window(centre: float, count: int, step: int = 1) -> list[int]:
    """count overhangs in twips, step apart, around the centre in points."""
    first = round(centre * 20 - (count - 1) * step / 2)
    return [first + k * step for k in range(count)]


# A case's first line is a list of segments: (text, size) is a run, "\t" a tab, "\u00ad" a soft
# hyphen. `natural` is the width of the line up to the end of the tested word (or its part).
def natural(head: list) -> float:
    x = 0.0
    for item in head:
        if item == "\t":
            x = (int(x * 20 // TAB) + 1) * TAB / 20
        else:
            x += width(item[0], item[1])
    return x


def markup(segments: list, size: float) -> str:
    runs = []
    for item in segments:
        if item == "\t":
            runs.append(rules.tab(FONT, size))
        elif item == "\u00ad":
            runs.append(f"<w:r>{rules.rpr(FONT, size)}<w:softHyphen/></w:r>")
        else:
            runs.append(rules.run(item[0], FONT, item[1]))
    return "".join(runs)


def one(line: list, tail: list, size: float, over: int, written: list | None = None, **params):
    """The case whose line up to the tested word's end is `head` and reaches `over` twips past
    its end; `written` is the markup's segments where they are not head and tail."""
    right = round(over - natural(line) * 20 + TEXT_TWIPS)
    if not 0 <= right < TEXT_TWIPS - 400:
        raise ValueError(f"the line of {params} does not fit: right indent {right}")
    body = rules.para(markup(written or line + tail, size), jc="both", widow_control=False,
                      ind={"right": right})
    return case(body, size=size, over=over, right=right, **params)


def plain(before: list[str], word: str, size: float, over: int, **params):
    head = [(" ".join(before) + " " + word, size)]
    return one(head, [(" " + AFTER, size)], size, over, before=" ".join(before), word=word,
               n=len(before), **params)


def share_scan(n: int, word: str, size: float, count: int = 30, **params):
    before = before_words(n)
    low, high = shares(n, width(word, size), size)
    mean = (low + high) / 2
    cap = quarter(n, size)
    centre = mean if mean <= cap else cap + 0.2
    return [plain(before, word, size, over, limit="share", **params)
            for over in window(centre, count)]


def quarter_scan(n: int, size: float, count: int = 30, **params):
    before = before_words(n, long_word=True)
    # Between a quarter of all n spaces and a quarter of all but one of them.
    centre = 0.25 * (n - 0.5) * space(size)
    return [plain(before, LONG_WORD, size, over, limit="quarter", **params)
            for over in window(centre, count)]


CONTROLS = (20, 60)  # overhangs in twips that every plausible reading holds


def count_scan(kind: str, limit: str, head: list, tail: list, word: str, overs: list[int],
               written: list | None = None):
    size = 12
    text = "".join(i if isinstance(i, str) else i[0] for i in head)
    return [one(head, tail, size, over, written, kind=kind, limit=limit, word=word, head=text, n=14)
            for over in list(CONTROLS) + overs]


def mid(a: float, b: float) -> list[int]:
    """23 overhangs, 2 twips apart, around two candidate limits."""
    return window((a + b) / 2, 23, 2)


def two(a: float, b: float) -> list[int]:
    """Two clusters of 1-twip steps, 12 around a and 11 around b."""
    return window(a, 12) + window(b, 11)


def count_cases():
    size = 12
    s = space(size)
    words = before_words(14)
    tail = [(" " + AFTER, size)]
    found = []
    long_w, short_w = LONG_WORD, "that"
    cap = quarter(14, size)

    def share(unit: float) -> float:
        return 0.35 * unit

    def join(parts: list[str], seps: dict[int, str]) -> str:
        return "".join(w + (seps.get(k, " ") if k < len(parts) - 1 else "")
                       for k, w in enumerate(parts))

    # Double spaces: two of them inside the line (quarter); one before the word (share).
    text = join(words + [long_w], {3: "  ", 8: "  "})
    found += count_scan("double", "quarter", [(text, size)], tail, long_w,
                        mid(cap, quarter(16, size)))
    text = join(words + [short_w], {13: "  "})
    w = width(short_w, size)
    found += count_scan("double", "share", [(text, size)], tail, short_w,
                        mid(share(w + s), share(w + 2 * s)))
    # No-break spaces: two inside the line (quarter); one inside the tested word (share).
    text = join(words + [long_w], {3: "\u00a0", 8: "\u00a0"})
    found += count_scan("nbsp", "quarter", [(text, size)], tail, long_w,
                        mid(quarter(12, size), cap))
    unit = "of\u00a0it"
    w = width(unit, size)
    found += count_scan("nbsp", "share", [(join(words + [unit], {}), size)], tail, unit,
                        window(share(w + s), 23, 2))
    # Spaces of 24 pt: two inside the line (quarter); the one before the word (share).
    head = [(" ".join(words[:4]), size), (" ", 24), (" ".join(words[4:9]), size), (" ", 24),
            (" ".join(words[9:]) + " " + long_w, size)]
    found += count_scan("bigspace", "quarter", head, tail, long_w, mid(cap, quarter(16, size)))
    w = width(short_w, size)
    head = [(" ".join(words), size), (" ", 24), (short_w, size)]
    found += count_scan("bigspace", "share", head, tail, short_w,
                        mid(share(w + s), share(w + space(24))))
    # A tab after the second word: 13 words and the tested one, 12 spaces after the tab.
    for limit, word, overs in (
            ("quarter", long_w, mid(quarter(12, size), cap)),
            ("share", short_w, window(share(width(short_w, size) + s), 23, 2))):
        head = [(" ".join(words[:2]), size), "\t", (" ".join(words[2:]) + " " + word, size)]
        found += count_scan("tab", limit, head, tail, word, overs)
    # A word with a hyphen or a soft hyphen: the tested part is what may stay on the line.
    for kind in ("hyphen", "softhyphen"):
        for limit, part, rest, overs in (
                ("quarter", "understand", "ingly", window(cap, 23)),
                ("share", "the", "internationally", None)):
            w = width(part + "-", size)
            if overs is None:
                overs = two(share(w + s), cap)
            start = " ".join(words) + " " + part
            head = [(start + "-", size)]
            after = [(rest + " " + AFTER, size)]
            written = None
            if kind == "softhyphen":
                # The hyphen shows only where the line breaks here, and takes its width there.
                written = [(start, size), "\u00ad", *after]
            found += count_scan(kind, limit, head, after, part, overs, written)
    return found


COARSE_WORDS = ("the", "nothing", "misunderstanding")  # 17, 39 and 93 pt at 12 pt


def coarse_cases():
    """Overhangs from 0.1 to 1.5 of the lower limit and around the higher one, for each number
    of spaces and each width of the tested word, as long as the words before it fit."""
    size = 12
    found = []
    for n in NUMBERS:
        cap = quarter(n, size)
        for word in COARSE_WORDS:
            share = shares(n, width(word, size), size)[0]
            room = 0.95 * (width(word, size) + space(size)) * 20
            low, high = min(share, cap), max(share, cap)
            points = {round(low * 20 * k / 10) for k in range(1, 16)}
            points |= {round(high * 20 * k / 10) for k in (8, 9, 10, 11, 12)}
            before = before_words(n, long_word=word == COARSE_WORDS[-1])
            found += [plain(before, word, size, over, limit="coarse")
                      for over in sorted(points) if over < room]
    return found


def old_cases():
    """Mode 14: a control that fits, then overhangs that mode 15 would hold."""
    return [plain(before_words(n, word == LONG_WORD), word, 12, over, limit="mode14")
            for n in (5, 14) for word in ("a", LONG_WORD) for over in (-10, 4, 12, 30, 50)]


def groups() -> list[Group]:
    share = [c for n in NUMBERS for word in SHARE_WORDS[n] for c in share_scan(n, word, 12)]
    quart = [c for n in NUMBERS for c in quarter_scan(n, 12)]
    sizes = [c for size in (8, 14) for n, word in ((5, "i"), (14, "that"))
             for c in share_scan(n, word, size)]
    sizes += [c for size in (8, 14) for n in (5, 14) for c in quarter_scan(n, size)]
    scans = {"steps": ("over", "right")}
    return [Group("share", tuple(share), **scans), Group("quart", tuple(quart), **scans),
            Group("size", tuple(sizes), **scans), Group("count", tuple(count_cases())),
            Group("coarse", tuple(coarse_cases())),
            Group("m14", tuple(old_cases()), {"mode": 14})]


HYPHENS = "-\u00ad\u2010\u2011"


def bare(value: str) -> str:
    """The characters that show, without spaces and hyphens."""
    return "".join(c for c in unicodedata.normalize("NFKC", value)
                   if not c.isspace() and c not in HYPHENS)


def words_of(glyphs: list) -> list[tuple[float, str]]:
    """Each word with the x of its first glyph. A space ends a word, and so does a gap of more
    than a point, which is how a tab shows."""
    found: list[tuple[float, str]] = []
    end = None
    for glyph in glyphs:
        if not glyph.char.strip():
            end = None
            continue
        if end is None or glyph.x - end > 1.0:
            found.append((glyph.x, glyph.char))
        else:
            found[-1] = (found[-1][0], found[-1][1] + glyph.char)
        end = glyph.x + glyph.advance
    return found


def measure(params: dict, pages: list[Page]) -> dict:
    """The first line: its words with their x, whether the tested word (or, for a hyphenated
    one, its first part) stands on it, what stands after it, and the right end of its last
    glyph; the x of the second line's first word."""
    lines = [line for page in pages for line in page.lines()]
    if len(lines) < 2:
        raise ValueError("fewer than two lines")
    first = lines[0]
    shown = [g for g in first.glyphs if g.char.strip()]
    if "head" in params:
        head = bare(params["head"])
        word = bare(params["word"])
    else:
        word = bare(params["word"])
        head = bare(params["before"]) + word
    text = bare(first.text)
    start = head[: len(head) - len(word)]
    if not text.startswith(start):
        raise ValueError(f"line 1 does not hold the words before the tested one: {first.text!r}")
    held = text.startswith(head)
    words = words_of(first.glyphs)
    return {
        "held": held,
        "words": len(words),
        "x": [round(x, 2) for x, _ in words],
        "after": text[len(head):] if held else "",
        "end": round(shown[-1].x + shown[-1].advance, 2),
        "last": words[-1][1],
        "second": [lines[1].words()[0][1], round(lines[1].x, 2)],
    }


def agree(a: dict, b: dict) -> bool:
    """Whether two copies measured the same: the places along the line, after its start, drift
    in the PDF."""
    def parted(measured: dict) -> tuple[dict, list]:
        rest = dict(measured, x=measured["x"][:1])
        return rest, [measured["x"][1:], rest.pop("end")]

    (rest_a, drift_a), (rest_b, drift_b) = parted(a), parted(b)
    return sweep.agree(rest_a, rest_b) and sweep.agree(drift_a, drift_b, sweep.ALONG_LINE)
