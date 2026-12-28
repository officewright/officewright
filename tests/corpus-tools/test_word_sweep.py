"""Tests of tools/word-sweep: how cases are placed, the documents that hold them, the reader of
Word's PDFs and the table of numbers."""

import collections
import io
import json
import re
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "word-sweep"))
import family2  # noqa: E402
import run  # noqa: E402
import sweep  # noqa: E402

W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"


def plain(count: int, **more) -> tuple[sweep.Case, ...]:
    return tuple(sweep.case(sweep.rules.para(sweep.rules.run(f"text {n}")), n=n, **more)
                 for n in range(count))


def trace(*pages: str) -> io.BytesIO:
    body = "".join(f'<page number="{n}" mediabox="0 0 595.32 841.92">{page}</page>'
                   for n, page in enumerate(pages, 1))
    return io.BytesIO(f"<document>{body}</document>".encode())


def text(x: float, y: float, chars: str, size: float = 11.04, font: str = "ABCDEF+Calibri") -> str:
    """A span as mutool trace writes it: y counts from the page's foot, the transform turns it."""
    glyphs = "".join(f'<g unicode="{c}" glyph="g" x="{x + n * size / 2}" y="{y}" adv="0.5"/>'
                     for n, c in enumerate(chars))
    return (f'<fill_text transform="1 0 0 -1 0 841.92"><span font="{font}" wmode="0" '
            f'trm="{size} 0 0 {size}">{glyphs}</span></fill_text>')


class Placing(unittest.TestCase):
    def test_whole_scans_are_held_out_too(self):
        cases = tuple(sweep.case("<w:p/>", word=word, over=over)
                      for word in range(60) for over in range(20))
        for steps, whole in ((("over",), True), ((), False)):
            items = sweep.place(9, [sweep.Group("one", cases, steps=steps)])["one"]
            held = collections.Counter(dict(i.case.params)["word"] for i in items if i.held_out)
            full = sum(count == 20 for count in held.values())
            self.assertEqual(4 < full < 18, whole, full)
            self.assertTrue(whole or full == 0)

    def test_the_placement_is_of_the_groups_asked_for(self):
        for n in range(100):
            self.assertEqual(list(sweep.place_cache(9, [sweep.Group(f"g{n}", plain(1))])),
                             [f"g{n}"])

    def test_every_case_has_a_label_of_its_own(self):
        groups = [sweep.Group("one", plain(30)), sweep.Group("two", plain(30))]
        placed = sweep.place(9, groups)
        labels = [item.label for items in placed.values() for item in items]
        self.assertEqual(labels, [f"S9-{n:04d}" for n in range(1, 61)])

    def test_two_equal_cases_are_refused(self):
        with self.assertRaisesRegex(ValueError, "once more"):
            sweep.place(9, [sweep.Group("one", plain(2) + plain(1))])
        with self.assertRaisesRegex(ValueError, "two groups"):
            sweep.place(9, [sweep.Group("one", plain(1)), sweep.Group("one", plain(1, m=1))])

    def test_a_fifth_is_held_out_whatever_else_the_family_holds(self):
        items = sweep.place(9, [sweep.Group("one", plain(2000))])["one"]
        held = {item.case.key() for item in items if item.held_out}
        self.assertTrue(330 < len(held) < 470, len(held))
        later = sweep.place(9, [sweep.Group("before", plain(7)), sweep.Group("one", plain(2000))])
        self.assertEqual(held, {i.case.key() for i in later["one"] if i.held_out})
        alone = sum(item.alone for item in items)
        self.assertTrue(35 < alone < 90, alone)


class Documents(unittest.TestCase):
    def setUp(self):
        self.groups = [sweep.Group("one", plain(120), {"mode": 14}, per_document=50)]
        self.documents = list(sweep.documents(9, self.groups))

    def test_every_case_is_in_both_copies_with_other_neighbours(self):
        before = {}
        for copy in "ab":
            names = [name for name, c, _, _ in self.documents if c == copy]
            self.assertEqual(names, [f"S9-one-{copy}0{n}" for n in (1, 2, 3)])
            order = [i.label for _, c, items, _ in self.documents if c == copy for i in items]
            self.assertEqual(sorted(order), [f"S9-{n:04d}" for n in range(1, 121)])
            before[copy] = dict(zip(order[1:], order))
        same = sum(before["a"].get(k) == v for k, v in before["b"].items())
        self.assertLess(same, 5)

    def test_some_cases_are_rendered_alone_too(self):
        found = [(name, items) for name, copy, items, _ in
                 sweep.documents(9, [sweep.Group("one", plain(400))]) if copy == "alone"]
        self.assertGreater(len(found), 3)
        for name, items in found:
            self.assertEqual([f"{item.label}-alone" for item in items], [name])

    def test_labels_start_pages_and_the_mode_is_the_groups(self):
        name, _, items, options = self.documents[0]
        package = zipfile.ZipFile(io.BytesIO(
            sweep.rules.package(sweep.document(name, "test", items, options))))
        body = ET.fromstring(package.read("word/document.xml")).find(f"{W}body")
        found = []
        for paragraph in body.iter(f"{W}p"):
            words = "".join(t.text or "" for t in paragraph.iter(f"{W}t"))
            breaks = paragraph.find(f"{W}pPr/{W}pageBreakBefore") is not None
            if sweep.LABEL.match(words):
                found.append(words)
                self.assertEqual(breaks, len(found) > 1, words)
            else:
                self.assertFalse(breaks, words)
        self.assertEqual(found, [item.label for item in items])
        self.assertIn(b'w:name="compatibilityMode"', package.read("word/settings.xml"))
        self.assertIn(b'w:val="14"', package.read("word/settings.xml"))

    def test_a_section_starts_the_page_in_place_of_a_break(self):
        wide = sweep.rules.sect_pr().replace('w:h="16838"', 'w:h="12000"')
        self.assertNotEqual(wide, sweep.rules.sect_pr())
        body = sweep.rules.para(sweep.rules.run("text")) + sweep.rules.para()
        cases = tuple(sweep.case(body, section=wide if n % 2 else "", n=n) for n in range(6))
        _, _, items, options = next(iter(sweep.documents(9, [sweep.Group("s", cases)])))
        made = sweep.document("S9-s-a01", "test", items, options)
        self.assertEqual(made.body.count("<w:sectPr"), 1)
        self.assertEqual(made.body.count("<w:pageBreakBefore"), 4)
        self.assertEqual({i.case.section for i in items[:3]}, {""})
        with self.assertRaisesRegex(ValueError, "plain paragraph"):
            sweep._with_section("<w:tbl></w:tbl>", wide)

    def test_notes_get_the_ids_of_their_document(self):
        cases = tuple(sweep.case(
            lambda a, b: sweep.rules.para(sweep.rules.run(f"notes {a} {b}")),
            notes=(f"<w:p/>{n}a", f"<w:p/>{n}b"), n=n) for n in range(3))
        _, _, items, options = next(iter(sweep.documents(9, [sweep.Group("n", cases)])))
        made = sweep.document("S9-n-a01", "test", items, options)
        for place, item in enumerate(items):
            first = 2 * place + 1
            self.assertIn(f"notes {first} {first + 1}<", made.body)
            self.assertEqual(made.footnotes[first - 1:first + 1], item.case.notes)


class Reader(unittest.TestCase):
    def test_glyphs_come_out_in_points_from_the_top_left(self):
        page = sweep.read_trace(trace(text(72, 741.92, "ab c") + text(72, 700, "x")))[0]
        self.assertEqual((page.width, page.height), (595.32, 841.92))
        first, second = page.lines()
        self.assertEqual((first.x, first.y, first.text), (72, 100, "ab c"))
        self.assertEqual(second.y, 141.92)
        glyph = first.glyphs[1]
        self.assertEqual((glyph.font, glyph.size, glyph.advance), ("Calibri", 11.04, 5.52))
        self.assertEqual(first.words(), [(72, "ab"), (88.56, "c")])

    def test_the_transform_scales_size_and_advance(self):
        # Word draws text in units of its own under a scaling matrix.
        span = ('<fill_text transform="0.24 0 0 -0.24 0 841.92"><span font="Calibri" wmode="0" '
                'trm="46 0 0 46"><g unicode="a" glyph="g" x="300" y="3000" adv="0.5"/></span>'
                '</fill_text>')
        glyph = sweep.read_trace(trace(span))[0].glyphs[0]
        self.assertEqual((glyph.x, glyph.y, glyph.size, glyph.advance), (72, 121.92, 11.04, 5.52))

    def test_a_damaged_pdf_is_an_error_of_its_own(self):
        class Mutool:
            def __init__(self, written, code):
                self.stdout, self.wait = io.BytesIO(written), lambda: code

        for written, code in ((b"", 1), (b'<document><page number="1"', 1),
                              (b'<document><a actualtext="b & c"/></document>', 0),
                              (b"<document></document>", 1)):
            with self.subTest(written=written), \
                    mock.patch.object(sweep.subprocess, "Popen",
                                      lambda *a, **k: Mutool(written, code)), \
                    self.assertRaisesRegex(RuntimeError, "cut.pdf"):
                sweep.read_pages(Path("cut.pdf"))

    def test_shapes_keep_their_box_and_colour(self):
        path = ('<fill_path winding="nonzero" color="1 0 0" transform="1 0 0 -1 0 841.92">'
                '<moveto x="10" y="800"/><lineto x="30" y="800"/><lineto x="30" y="790"/>'
                '<closepath/></fill_path>')
        image = '<fill_image transform="50 0 0 20 100 200"/>'
        shapes = sweep.read_trace(trace(path + image))[0].shapes
        self.assertEqual(shapes[0], sweep.Shape("fill_path", 10, 41.92, 30, 51.92, "1 0 0"))
        self.assertEqual(shapes[1], sweep.Shape("fill_image", 100, 200, 150, 220, ""))

    def test_a_page_without_a_label_goes_on_with_its_case(self):
        label = text(72, 760, "S9-0001", 8, "LiberationSans")
        other = text(72, 760, "S9-0002", 7.92, "LiberationSans")
        pages = sweep.read_trace(trace(label + text(72, 740, "one"), text(72, 740, "more"),
                                       other + text(72, 740, "two")))
        found = sweep.split_cases(pages)
        self.assertEqual({k: [p.number for p in v] for k, v in found.items()},
                         {"S9-0001": [1, 2], "S9-0002": [3]})
        self.assertEqual([line.text for line in found["S9-0001"][0].lines()], ["one"])

    def test_the_labels_paragraph_mark_goes_with_it(self):
        # Word ends the label with the blank of its paragraph mark, in the default font.
        label = text(72, 760, "S9-0001", 8, "LiberationSans") + text(110, 760, " ", 11.04)
        pages = sweep.read_trace(trace(label + text(72, 740, "one ")))
        [page] = sweep.split_cases(pages)["S9-0001"]
        self.assertEqual([(line.text, line.y) for line in page.lines()], [("one ", 101.92)])

    def test_labels_that_do_not_fit_the_document_are_refused(self):
        label = text(72, 760, "S9-0001", 8)
        with self.assertRaisesRegex(ValueError, "before the first label"):
            sweep.split_cases(sweep.read_trace(trace(text(72, 740, "one"), label)))
        with self.assertRaisesRegex(ValueError, "on two pages"):
            sweep.split_cases(sweep.read_trace(trace(label, label)))

    def test_measurements_agree_within_half_a_dot(self):
        self.assertTrue(sweep.agree({"y": [1.0, 2.0], "t": "a"}, {"y": [1.05, 2.0], "t": "a"}))
        for other in ({"y": [1.1, 2.0], "t": "a"}, {"y": [1.0], "t": "a"},
                      {"y": [1.0, 2.0], "t": "b"}, {"y": [1.0, 2.0]}):
            self.assertFalse(sweep.agree({"y": [1.0, 2.0], "t": "a"}, other), other)
        self.assertFalse(sweep.agree(True, 1))


class Tables(unittest.TestCase):
    def rows(self, show: bool) -> dict:
        cases = {name: {"held_out": name.startswith("h"), "params": {}}
                 for name in ("good", "h-good", "differ", "h-differ", "error", "h-error")}
        results = {
            "good": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 1.02}})],
            "h-good": [("a", {"measured": {"y": 1.0}})],
            "differ": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 2.0}})],
            "h-differ": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 2.0}})],
            "error": [("a", {"measured": {"y": 1.0}}), ("b", {"error": "no page"})],
            "h-error": [("a", {"measured": {"y": 1.0}}), ("b", {"error": "it reads 'x'"})],
        }
        return run.table_rows(cases, results, show)

    def test_held_out_numbers_are_named_and_not_shown(self):
        rows = self.rows(False)
        self.assertEqual(rows["good"]["measured"], {"y": 1.0})
        self.assertEqual(rows["h-good"]["measured"], "held out")
        self.assertIs(rows["h-differ"]["copies_differ"], True)
        self.assertEqual(rows["error"]["errors"], ["b: no page"])
        # The text of an error can hold what was measured.
        self.assertEqual(rows["h-error"]["errors"], ["b"])
        self.assertEqual(self.rows(True)["h-error"]["errors"], ["b: it reads 'x'"])
        self.assertEqual(self.rows(True)["h-good"]["measured"], {"y": 1.0})

    def test_a_case_with_an_error_gives_no_number(self):
        for show in (False, True):
            for name in ("error", "h-error"):
                self.assertNotIn("measured", self.rows(show)[name])
                self.assertEqual(self.rows(show)[name]["copies"], 1)

    def test_copies_that_differ_give_no_number(self):
        for show in (False, True):
            self.assertNotIn("measured", self.rows(show)["differ"])
            self.assertEqual(self.rows(show)["differ"]["copies_differ"],
                             {"a": {"y": 1.0}, "b": {"y": 2.0}})

    def test_a_case_that_cannot_be_measured_says_why(self):
        pages = sweep.read_trace(trace(text(72, 760, "S9-0001", 8) + text(72, 740, "one")))

        class Family:
            @staticmethod
            def measure(params, pages):
                if params["fails"]:
                    raise ValueError("no second line")
                return {"lines": len(pages[0].lines())}

        with mock.patch.object(run, "family", lambda number: Family), \
                mock.patch.object(sweep, "read_pages", lambda pdf: pages):
            for fails, expected in ((False, {"measured": {"lines": 1}}),
                                    (True, {"error": "ValueError: no second line"})):
                pages[0].glyphs = sweep.read_trace(trace(
                    text(72, 760, "S9-0001", 8) + text(72, 740, "one")))[0].glyphs
                params = {label: {"fails": fails} for label in ("S9-0001", "S9-0002")}
                _, found = run.measure_document((9, "d", "d.pdf", list(params), params))
                self.assertEqual(found, {"S9-0001": expected,
                                         "S9-0002": {"error": "no page has the label"}})


class Reading(unittest.TestCase):
    """run.py read, from a folder of PDFs to the table."""

    class Family:
        TITLE = "test"
        made = [sweep.Group("one", plain(3))]

        @classmethod
        def groups(cls):
            return cls.made

        @staticmethod
        def measure(params, pages):
            return {"text": pages[0].lines()[0].text}

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.pdfs, self.tables = Path(folder.name, "pdfs"), Path(folder.name, "tables")
        for target, name, value in (
                (run, "family", lambda number: self.Family),
                (run, "ProcessPoolExecutor", ThreadPoolExecutor),
                (sweep, "read_pages", self.pages)):
            patch = mock.patch.object(target, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        self.said = mock.patch("builtins.print").start()
        self.addCleanup(mock.patch.stopall)
        run.write(self.pdfs, [9])
        self.manifest = json.loads((self.pdfs / "manifest.json").read_text("utf-8"))
        for name, entry in self.manifest["documents"].items():
            (self.pdfs / f"{name}.pdf").write_bytes(b"")
            self.record(name, json.dumps({"sha256": entry["sha256"]}))

    def record(self, name, content):
        # Windows PowerShell writes UTF-8 with a byte order mark.
        (self.pdfs / f"{name}.json").write_text(content, "utf-8-sig")

    def pages(self, pdf):
        if pdf.stem in self.damaged:
            raise RuntimeError("cut off")
        return sweep.read_trace(trace(*(
            text(72, 760, label, 8) + text(72, 740, f"text of {label}")
            for label in self.manifest["documents"][pdf.stem]["cases"])))

    damaged: tuple = ()

    def read(self, numbers=(9,), **more):
        code = run.read(self.pdfs, self.tables, list(numbers), {9}, **more)
        path = self.tables / "S9.json"
        return code, json.loads(path.read_text("utf-8")) if path.exists() else None

    def test_the_table_has_what_each_case_measures(self):
        code, table = self.read()
        self.assertEqual((code, table["missing_documents"]), (0, []))
        self.assertEqual({k: (r["measured"], r["copies"]) for k, r in table["cases"].items()},
                         {f"S9-000{n}": ({"text": f"text of S9-000{n}"}, 2) for n in (1, 2, 3)})

    def errors(self, table):
        return {e for row in table["cases"].values() for e in row.get("errors", ())}

    def test_a_pdf_of_another_document_is_refused(self):
        for content, why in (
                (json.dumps({"sha256": "0" * 64}),
                 "the PDF was made from another document than the manifest's"),
                ("{", "the record beside the PDF cannot be read"),
                ("[]", "the record beside the PDF cannot be read"),
                (None, "the PDF has no record beside it")):
            if content is None:
                (self.pdfs / "S9-one-b01.json").unlink()
            else:
                self.record("S9-one-b01", content)
            code, table = self.read()
            self.assertEqual((code, self.errors(table)), (1, {f"S9-one-b01: {why}"}))
            self.assertFalse(any("measured" in row for row in table["cases"].values()))
        self.assertEqual(self.read(records=False)[0], 0)

    def test_a_damaged_pdf_costs_its_own_cases_only(self):
        self.Family.made = [sweep.Group("one", plain(3)), sweep.Group("two", plain(2))]
        self.addCleanup(setattr, self.Family, "made", [sweep.Group("one", plain(3))])
        self.setUp()
        self.damaged = ("S9-two-a01",)
        code, table = self.read()
        self.assertEqual((code, self.errors(table)), (1, {"S9-two-a01: cut off"}))
        self.assertEqual([k for k, row in table["cases"].items() if "measured" in row],
                         ["S9-0001", "S9-0002", "S9-0003"])

    def test_a_missing_document_fails_the_command(self):
        (self.pdfs / "S9-one-a01.pdf").unlink()
        code, table = self.read()
        self.assertEqual((code, table["missing_documents"]), (1, ["S9-one-a01"]))
        self.assertEqual({row["copies"] for row in table["cases"].values()}, {1})

    def test_a_family_the_manifest_lacks_writes_no_table(self):
        self.assertEqual(self.read(numbers=(9, 8)), (2, None))


class KnownHeight(unittest.TestCase):
    """The check of the method: family 2 must give the height of a line that E-line-fonts and
    E-line-multiple show."""

    @staticmethod
    def row(pitch: float, font: str = "Calibri", size: float = 11, line: int = 240,
            **more) -> dict:
        return {"held_out": False, "group": "line",
                "params": {"font": font, "size": size, "line": line, "rule": "auto"},
                "measured": {"y": [[100 + n * pitch for n in range(12)]], "size": size,
                             "font": "ABCDEF+" + font.replace(" ", "")}, "copies": 2, **more}

    def test_words_own_lines_agree(self):
        # The lines of E-line-multiple in Word's reference: Calibri 11 pt.
        geometry = json.loads((family2.REFERENCES / "E-line-multiple/geometry.json").read_text())
        found = collections.defaultdict(list)
        for page in geometry["pages"]:
            for line in page["lines"]:
                label = re.match(r"multiple \S+ lines \(w:line (\d+)\), line \d: ", line["text"])
                if label and len(found[int(label[1])]) < 4:
                    found[int(label[1])].append(line["box"][3])
        rows = {str(line): {**self.row(0, line=line),
                            "measured": {"y": [bottoms], "font": "Calibri", "size": 11.04}}
                for line, bottoms in found.items()}
        self.assertLessEqual({120, 200, 240, 259, 276, 360}, set(found))
        self.assertEqual(family2.check(rows), (len(found), []))

    def test_another_formula_is_found(self):
        single = 13.428
        self.assertEqual(family2.check({"S2-1": self.row(single)}), (1, []))
        # The first and the last baseline may each be half a dot off, over eleven pitches.
        self.assertEqual(family2.check({"S2-1": self.row(single + 0.12 / 11)}), (1, []))
        # Every line a dot too tall, or a quarter of one; a multiple that leaves the line gap, a
        # fifth, alone.
        for row in (self.row(single + 0.12), self.row(single + 0.03),
                    self.row(single * 1.4, line=360)):
            count, wrong = family2.check({"S2-1": row})
            self.assertEqual((count, len(wrong)), (1, 1))
            self.assertRegex(wrong[0], r"^S2-1: a pitch of [\d.]+ pt, [\d.]+ by the formula$")

    def test_a_case_without_a_number_or_in_another_font_does_not_agree(self):
        other = self.row(13.428)
        other["measured"]["font"] = "Ubuntu"
        failed = self.row(13.428)
        del failed["measured"]
        self.assertEqual(family2.check({"S2-1": other, "S2-2": failed}),
                         (2, ["S2-1: Calibri asked for, Ubuntu in the PDF",
                              "S2-2: not measured"]))

    def test_a_case_of_one_copy_does_not_agree(self):
        self.assertEqual(family2.check({"S2-1": self.row(13.428, copies=1)}),
                         (1, ["S2-1: measured in one copy only"]))

    def test_only_cases_shown_and_known_count(self):
        held = self.row(1, held_out=True)
        held["measured"] = "held out"
        self.assertEqual(family2.check({"S2-1": held, "S2-2": self.row(1, group="fixed")}),
                         (0, []))

    def test_no_case_or_a_wrong_one_fails_the_command(self):
        for rows, code in (({}, 1), ({"S2-1": self.row(13.428)}, 0),
                           ({"S2-1": self.row(14)}, 1)):
            with tempfile.TemporaryDirectory() as folder, mock.patch("builtins.print"):
                Path(folder, "S2.json").write_text(json.dumps({"cases": rows}))
                self.assertEqual(run.check(Path(folder)), code)


WP = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
VML = "{urn:schemas-microsoft-com:vml}"


def value(element, path: str, name: str = "val"):
    found = element.find("/".join(W + part for part in path.split("/")))
    return None if found is None else found.get(W + name)


class Markup(unittest.TestCase):
    """What the documents hold is what the parameters of the tables say."""

    def cases(self, number: int, every: int):
        """(group, parameters, the case's block elements, its section) of every so many cases,
        read back from the documents of copy A."""
        found = []
        for _, copy, items, options in sweep.documents(number, run.family(number).groups()):
            if copy != "a":
                continue
            chunk = items[::every]
            package = zipfile.ZipFile(io.BytesIO(
                sweep.rules.package(sweep.document("S", "test", chunk, options))))
            body = list(ET.fromstring(package.read("word/document.xml")).find(f"{W}body"))
            by_label, open_cases, blocks = {i.label: i for i in chunk}, [], None
            for element in body:
                words = "".join(t.text or "" for t in element.iter(f"{W}t"))
                if words in by_label:
                    blocks = []
                    open_cases.append((by_label.pop(words), blocks))
                elif element.tag != f"{W}sectPr":
                    blocks.append(element)
                section = element if element.tag == f"{W}sectPr" else element.find(
                    f"{W}pPr/{W}sectPr")
                if section is not None:
                    found += [(i.group, dict(i.case.params), b, section) for i, b in open_cases]
                    open_cases = []
            self.assertEqual((by_label, open_cases), ({}, []))
        self.assertGreater(len(found), 100)
        return found

    def test_family_1(self):
        family = run.family(1)
        scans = collections.defaultdict(list)
        for group, p, [paragraph], _ in self.cases(1, 7):
            words = "".join(t.text for t in paragraph.iter(f"{W}t"))
            self.assertEqual(value(paragraph, "pPr/jc"), "both")
            self.assertEqual(value(paragraph, "pPr/ind", "right"), str(p["right"]), p)
            line = p["head"] if "head" in p else f"{p['before']} {p['word']}"
            if p.get("kind") != "softhyphen":
                self.assertTrue(words.startswith(line.replace("\t", "")), (words, p))
            if "before" in p:
                self.assertEqual(p["n"], len(p["before"].split()))
                reach = family.width(line, p["size"]) * 20 - (9026 - p["right"])
                self.assertLessEqual(abs(reach - p["over"]), 0.5, p)
            sizes = {int(s.get(f"{W}val")) / 2 for s in paragraph.iter(f"{W}sz")}
            self.assertEqual(sizes, {p["size"], 24} if p.get("kind") == "bigspace"
                             else {p["size"]})
        for group in family.groups():
            for item in group.cases:
                p = dict(item.params)
                if group.name == "quart" or group.name == "share" and p["n"] < 5:
                    scans[group.name, p["n"], p["word"]].append(p["over"])
        # A space of Liberation Sans is 569/2048 em: each scan holds a quarter of its spaces,
        # and so do the scans of a short word after two or three, where the share is larger.
        self.assertEqual({n for name, n, _ in scans if name == "quart"}, set(family.NUMBERS))
        self.assertEqual({n for name, n, _ in scans if name == "share"}, {2, 3})
        for (_, n, _), overs in scans.items():
            limit = 0.25 * n * 12 * 569 / 2048 * 20
            self.assertTrue(min(overs) < limit < max(overs), (n, limit, overs))

    def test_family_2(self):
        for group, p, blocks, section in self.cases(2, 5):
            self.assertEqual(value(section, "pgMar", "top"), str(p.get("top", 1440)))
            count = 0
            for paragraph in blocks:
                marks = [value(r, "rPr/rFonts", "ascii") for r in paragraph.iter(f"{W}r")
                         if r.find(f"{W}t") is not None]
                if not marks:
                    continue  # the plain paragraph that ends a section
                count += len(list(paragraph.iter(f"{W}t")))
                self.assertEqual(set(marks), {p["font"]})
                self.assertEqual({s.get(f"{W}val") for s in paragraph.iter(f"{W}sz")},
                                 {f"{p['size'] * 2:g}"})
                space = paragraph.find(f"{W}pPr/{W}spacing")
                self.assertEqual({k: space.get(W + k) for k in
                                  ("line", "lineRule", "before", "after")},
                                 {"line": str(p["line"]), "lineRule": p["rule"],
                                  "before": str(p.get("before", 0)),
                                  "after": str(p.get("after", 0))}, p)
            self.assertEqual(count, 8 if p["size"] > 36 else 12, p)

    def test_family_3(self):
        kinds = set()
        for group, p, blocks, _ in self.cases(3, 3):
            self.assertEqual(["".join(t.text or "" for t in blocks[k].iter(f"{W}t"))
                              for k in (0, -1)], ["Bef", "Aft"])
            tested = blocks[1]
            self.assertEqual(tested.tag == f"{W}tbl", p["place"].startswith("cell"))
            if tested.tag == f"{W}tbl":
                inside = tested.findall(f"{W}tr/{W}tc/{W}p")
                self.assertEqual(len(inside), 2 if p["place"] == "cellfirst" else 1)
                tested = inside[0]
            space = tested.find(f"{W}pPr/{W}spacing")
            unit = 1 if p["rule"] == "auto" else 20
            self.assertEqual([space.get(W + k) for k in ("line", "lineRule", "before", "after")],
                             [str(p["line"] * unit), p["rule"], str(p["before"] * 20),
                              str(p["after"] * 20)], p)
            self.assertEqual(value(tested, "pPr/rPr/sz"), str(p["mark"] * 2))
            runs = tested.findall(f"{W}r")
            self.assertEqual(len(runs), 2 if p["text"] else 1)
            self.assertEqual([int(value(r, "rPr/sz")) / 2 for r in runs],
                             ([p["text"]] if p["text"] else []) + [p["run"]])
            extent = runs[-1].find(f".//{WP}extent")
            shape = next((e for e in runs[-1].iter() if e.tag.startswith(VML)
                          and "height" in e.get("style", "")), None)
            self.assertEqual(extent is None, p["kind"].startswith("vml"))
            if extent is not None:
                width, height = int(extent.get("cx")) / 12700, int(extent.get("cy")) / 12700
            else:
                width, height = map(float, re.search(r"width:([\d.]+)pt;height:([\d.]+)pt",
                                                     shape.get("style")).groups())
            self.assertEqual((width, height), (72 if "pic" in p["kind"] else 144, p["h"]), p)
            kinds.add((p["kind"], p["place"]))
        self.assertGreaterEqual({k for k, _ in kinds}, {"pic", "box", "vmlpic", "vmlbox"})

    def test_family_4(self):
        styles = {"caps": (True, None), "super": (False, "superscript"),
                  "sub": (False, "subscript"), "capsuper": (True, "superscript")}
        for group, p, [paragraph], _ in self.cases(4, 5):
            self.assertEqual(group, f"m{p['mode']}")
            first, piece, last = paragraph.findall(f"{W}r")
            for r in (first, piece, last):
                self.assertEqual((value(r, "rPr/rFonts", "ascii"), value(r, "rPr/sz")),
                                 (p["font"], str(p["sz"])))
                self.assertEqual((r.find(f"{W}rPr/{W}smallCaps") is not None,
                                  value(r, "rPr/vertAlign")),
                                 styles[p["kind"]] if r is piece else (False, None))


class Measuring(unittest.TestCase):
    """What each family makes of a page as Word's PDFs have it: y in points from the top."""

    def measure(self, number: int, params: dict, *pages: str) -> dict:
        return run.family(number).measure(params, sweep.read_trace(trace(*pages)))

    @staticmethod
    def at(x, y, chars, size=12.0, font="LiberationSans"):
        return text(x, 841.92 - y, chars, size, font)

    def test_family_1(self):
        params = {"before": "ab cd", "word": "ef"}
        for held, first, second in ((True, "ab cd ef", "gh i"), (False, "ab cd", "ef gh")):
            found = self.measure(1, params, self.at(72, 96, first + " ")
                                 + self.at(72, 110, second + " "))
            self.assertEqual((found["held"], found["x"], found["last"]),
                             (held, [72, 90, 108][: 3 if held else 2], first.split()[-1]))
            self.assertEqual(found["end"], 72 + 6 * len(first))
            self.assertEqual(found["second"], [second.split()[0], 72])
        with self.assertRaisesRegex(ValueError, "does not hold the words before"):
            self.measure(1, params, self.at(72, 96, "ab") + self.at(72, 110, "cd ef"))

    def test_family_2(self):
        page = self.at(72, 100, "Hxgp") + self.at(80, 113.5, "Hxgp") + self.at(72, 127, "Hxgp ")
        self.assertEqual(self.measure(2, {}, page, self.at(72, 90, "Hxgp")),
                         {"y": [[100, 113.5, 127], [90]], "font": "LiberationSans", "size": 12})

    def test_family_3(self):
        image = '<fill_image transform="72 0 0 40 90 103"/>'
        page = (self.at(72, 100, "Bef ") + self.at(72, 140, "Hxgp") + image
                + self.at(162, 140, " ", 11.04, "Calibri") + self.at(72, 165, "Aft "))
        found = self.measure(3, {"kind": "pic", "text": 11}, page)
        self.assertEqual((found["between"], found["object"], found["object_below_bef"]),
                         (45, [90, 103, 162, 143], [3, 43]))
        self.assertEqual((found["text_y"], found["text_x"], found["pages"]), ([140], [72], 1))
        with self.assertRaisesRegex(ValueError, "stands alone"):
            self.measure(3, {"kind": "pic", "text": 0}, page)
        with self.assertRaisesRegex(ValueError, "no picture"):
            self.measure(3, {"kind": "box", "text": 11}, page)

    def test_family_4(self):
        page = (self.at(72, 100, "H") + self.at(80, 96, "2222", 7.92) + self.at(100, 100, "H "))
        found = self.measure(4, {"kind": "super"}, page)
        self.assertEqual((found["text"], found["size"], found["below"]),
                         (["H", "2222", "H"], [12, 7.92, 12], [0, -4, 0]))
        self.assertEqual(found["baseline"], [100, 96, 100])
        self.assertEqual(found["glyph_below"], [0, -4, -4, -4, -4, 0])


class Families(unittest.TestCase):
    def test_every_family_writes_documents_word_can_read(self):
        for number in run.FAMILIES:
            with self.subTest(family=number):
                module = run.family(number)
                self.assertEqual(module.NUMBER, number)
                groups = module.groups()
                items = [i for group in sweep.place_cache(number, groups).values()
                         for i in group]
                self.assertGreater(len(items), 500)
                for item in items:
                    json.dumps(dict(item.case.params))
                first = {}
                for name, copy, chunk, options in sweep.documents(number, groups):
                    if copy == "a":
                        first.setdefault(chunk[0].group, (name, chunk[:12], options))
                self.assertEqual(set(first), {group.name for group in groups})
                for name, chunk, options in first.values():
                    made = sweep.document(name, module.TITLE, chunk, options)
                    package = zipfile.ZipFile(io.BytesIO(sweep.rules.package(made)))
                    for part in package.namelist():
                        if part.endswith((".xml", ".rels")):
                            ET.fromstring(package.read(part))
                    root = ET.fromstring(package.read("word/document.xml"))
                    labels = ["".join(t.text or "" for t in p.iter(f"{W}t"))
                              for p in root.iter(f"{W}p")]
                    counts = collections.Counter(x for x in labels if sweep.LABEL.match(x))
                    self.assertEqual(counts, {item.label: 1 for item in chunk}, name)

    def test_the_manifest_names_every_document_and_case(self):
        class Family:
            TITLE = "test"
            made = [sweep.Group("one", plain(10))]

            @classmethod
            def groups(cls):
                return cls.made

        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(run, "family", lambda number: Family), \
                mock.patch("builtins.print"):
            out = Path(folder)
            self.assertEqual(run.write(out, [9]), 0)
            manifest = json.loads((out / "manifest.json").read_text("utf-8"))
            self.assertEqual({p.stem for p in out.glob("*.docx")}, set(manifest["documents"]))
            self.assertEqual(len(manifest["cases"]), 10)
            for name, entry in manifest["documents"].items():
                data = (out / f"{name}.docx").read_bytes()
                self.assertEqual(run.hashlib.sha256(data).hexdigest(), entry["sha256"])


if __name__ == "__main__":
    unittest.main()
