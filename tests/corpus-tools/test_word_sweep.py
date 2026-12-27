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
                 for name in ("good", "h-good", "differ", "h-differ", "error")}
        results = {
            "good": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 1.02}})],
            "h-good": [("a", {"measured": {"y": 1.0}})],
            "differ": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 2.0}})],
            "h-differ": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 2.0}})],
            "error": [("a", {"measured": {"y": 1.0}}), ("b", {"error": "no page"})],
        }
        return run.table_rows(cases, results, show)

    def test_held_out_numbers_are_named_and_not_shown(self):
        rows = self.rows(False)
        self.assertEqual(rows["good"]["measured"], {"y": 1.0})
        self.assertEqual(rows["h-good"]["measured"], "held out")
        self.assertIs(rows["h-differ"]["copies_differ"], True)
        self.assertEqual(rows["error"]["errors"], ["b: no page"])
        self.assertEqual(self.rows(True)["h-good"]["measured"], {"y": 1.0})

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


class KnownHeight(unittest.TestCase):
    """The check of the method: family 2 must give the height of a line that E-line-fonts and
    E-line-multiple show."""

    @staticmethod
    def row(pitch: float, font: str = "Calibri", size: float = 11, line: int = 240,
            **more) -> dict:
        return {"held_out": False, "group": "line",
                "params": {"font": font, "size": size, "line": line, "rule": "auto"},
                "measured": {"y": [[100 + n * pitch for n in range(12)]], "size": size,
                             "font": "ABCDEF+" + font.replace(" ", "")}, **more}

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
        # A dot and a half off; a multiple that leaves the line gap, a fifth, alone.
        for row in (self.row(single + 0.18), self.row(single * 1.4, line=360)):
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
