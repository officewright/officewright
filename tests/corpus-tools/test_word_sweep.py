"""Tests of tools/word-sweep: how cases are placed, the documents that hold them, the reader of
Word's PDFs and the table of numbers."""

import collections
import contextlib
import hashlib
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
from test_make_rule_docs import carlito_width  # noqa: E402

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

    def test_the_families_that_scan_name_their_steps(self):
        """In a group with small steps some scans are held out whole, never the most of them;
        the groups without steps are those of coarse values or of one scan."""
        named = {}
        for number in run.FAMILIES:
            groups = run.family(number).groups()
            for group in groups:
                if group.steps:
                    named.setdefault(number, set()).add(group.name)
                    scans = {}
                    for item in sweep.place_cache(number, groups)[group.name]:
                        same = tuple(v for v in item.case.params if v[0] not in group.steps)
                        scans.setdefault(same, set()).add(item.scan_held_out)
                    self.assertTrue(all(len(v) == 1 for v in scans.values()), group.name)
                    held = sum(True in v for v in scans.values())
                    self.assertLessEqual(held, len(scans) / 2, group.name)
                    if len(scans) > 6:
                        self.assertGreater(held, 0, group.name)
        self.assertEqual(named, {1: {"share", "quart", "size"}, 5: {"main14", "main15"},
                                 6: {"hang", "squeeze"},
                                 8: {"b12", "b14", "b15", "low15", "c14", "c15"}})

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


    def test_a_case_of_two_groups_is_held_out_in_both_or_in_neither(self):
        """From family 9 on (#940); the earlier families draw for each group anew."""
        cases = tuple(sweep.case("<w:p/>", word=word, over=over)
                      for word in range(30) for over in range(10))
        for family, alike in ((8, False), (9, True)):
            groups = [sweep.Group(f"mode{mode}", cases, {"mode": mode}, steps=("over",))
                      for mode in (14, 15)]
            one, two = sweep.place(family, groups).values()
            for held in (lambda i: i.digest % 5 == 0, lambda i: i.scan_held_out):
                self.assertEqual([held(i) for i in one] == [held(i) for i in two], alike, family)
                self.assertEqual({held(i) for i in one}, {True, False})
        for number in (n for n in run.FAMILIES if n >= 9):
            held = collections.defaultdict(set)
            for items in sweep.place_cache(number, run.family(number).groups()).values():
                for item in items:
                    held[item.case.key()].add(item.held_out)
            self.assertEqual([key for key, found in held.items() if len(found) > 1], [])
            self.assertEqual(set.union(*held.values()), {True, False})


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

    def assert_agree(self, module, measured, same, others):
        """The copy `same` agrees with what was measured, each of `others` does not."""
        self.assertTrue(module.agree(measured, dict(measured, **same)))
        for other in others:
            self.assertFalse(module.agree(measured, dict(measured, **other)), other)

    def test_words_of_a_justified_line_may_drift_along_it(self):
        measured = {"held": True, "words": 3, "x": [72.0, 140.9, 172.5], "after": "",
                    "end": 175.1, "last": "i", "second": ["and", 72.0]}
        self.assert_agree(run.family(1), measured, {"x": [72.0, 141.4, 173.2], "end": 175.9}, (
            {"x": [72.0, 140.9, 173.6]}, {"x": [72.0, 142.0, 172.5]}, {"end": 176.2},
            {"x": [72.0, 140.9]}, {"x": [72.1, 140.9, 172.5]}, {"x": []}, {"held": False},
            {"words": 4}, {"second": ["and", 72.1]}))

    def test_right_ends_of_lines_beside_an_object_may_drift(self):
        measured = {"pages": 1, "objects": [{"black": [76.3, 126.0, 276.9, 186.6]}],
                    "cells": [],
                    "lines": [[[95.3, 72.0, 191.4], [109.2, 72.0, 191.4, 285.9, 512.5]]],
                    "beside_left": True, "first_left": [109.2, 72.0, 191.4], "first_right": []}

        def lines(*second):
            return {"lines": [[[95.3, 72.0, 191.4], list(second)]]}

        self.assert_agree(run.family(8), measured, dict(
            lines(109.2, 72.0, 192.1, 285.9, 511.7), first_left=[109.2, 72.0, 192.1]), (
            lines(109.3, 72.0, 191.4, 285.9, 512.5), lines(109.2, 72.1, 191.4, 285.9, 512.5),
            lines(109.2, 72.0, 191.4, 286.0, 512.5), lines(109.2, 72.0, 191.4, 285.9, 511.4),
            lines(109.2, 72.0, 191.4), {"first_left": [109.3, 72.0, 191.4]},
            lines(109.2, 72.0, 192.5, 285.9, 512.5),
            {"first_left": [109.2, 72.0, 192.5]}, {"first_left": []},
            {"objects": [{"black": [76.4, 126.0, 276.9, 186.6]}]}))
        # The text right of the object, and a case of a series that measures neither side.
        right = dict(measured, first_left=[], first_right=[109.2, 285.9, 512.5])
        self.assert_agree(run.family(8), right, {"first_right": [109.2, 285.9, 511.8]}, (
            {"first_right": [109.2, 285.9, 511.4]}, {"first_right": [109.2, 286.0, 512.5]}))
        plain = {k: v for k, v in measured.items() if not k.startswith("first_")}
        self.assert_agree(run.family(8), plain, lines(109.2, 72.0, 191.9, 285.9, 512.5), (
            lines(109.2, 72.0, 192.5, 285.9, 512.5),))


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

    def test_a_family_can_say_itself_when_copies_agree(self):
        results = {"c": [("a", {"measured": {"y": 1.0}}), ("b", {"measured": {"y": 2.0}})]}
        rows = run.table_rows({"c": {"held_out": False}}, results, False, lambda a, b: True)
        self.assertEqual(rows["c"]["measured"], {"y": 1.0})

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

    def record(self, name, content, encoding="utf-8"):
        (self.pdfs / f"{name}.json").write_text(content, encoding)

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

    def test_the_table_names_word_s_build_and_has_a_line_for_each_case(self):
        for (name, entry), build in zip(self.manifest["documents"].items(),
                                        ("16.0.17932", "16.0.17928")):
            self.record(name, json.dumps({"sha256": entry["sha256"], "word_build": build}))
        _, table = self.read()
        self.assertEqual(table["word_builds"], ["16.0.17928", "16.0.17932"])
        text = (self.tables / "S9.json").read_text("utf-8")
        self.assertEqual(text.count('"S9-0001":'), 1)
        lines = text.splitlines()
        rows = [json.loads("{" + line.rstrip(",") + "}") for line in lines[1:-1]]
        self.assertEqual([list(row) for row in rows], [["S9-0001"], ["S9-0002"], ["S9-0003"]])
        self.assertEqual({k: v for row in rows for k, v in row.items()}, table["cases"])
        self.assertTrue(lines[0].endswith('"cases":{') and lines[-1] == "}}", lines)
        self.assertEqual(len(rows), 3)
        # A record without a build is told apart; a refused PDF and those of another program
        # name none.
        documents = list(self.manifest["documents"].items())
        for (name, entry), build in zip(documents, (None, "16.0.17932")):
            self.record(name, json.dumps({"sha256": entry["sha256"], "word_build": build}))
        self.assertEqual(self.read()[1]["word_builds"], ["16.0.17932", "not recorded"])
        self.record(documents[0][0], json.dumps({"sha256": "0" * 64, "word_build": "16.0.1"}))
        self.assertEqual(self.read()[1]["word_builds"], ["16.0.17932"])
        self.assertEqual(self.read(records=False)[1]["word_builds"], [])

    def errors(self, table):
        return {e for row in table["cases"].values() for e in row.get("errors", ())}

    def test_a_pdf_of_another_document_is_refused(self):
        for content, why in (
                (json.dumps({"sha256": "0" * 64}),
                 "the PDF was made from another document than the manifest's"),
                ("{", "the record beside the PDF cannot be read"),
                ("[]", "the record beside the PDF cannot be read"),
                ('{"name": "S9-one-b01"}', "the record beside the PDF cannot be read"),
                (None, "the PDF has no record beside it")):
            if content is None:
                (self.pdfs / "S9-one-b01.json").unlink()
            else:
                self.record("S9-one-b01", content)
            code, table = self.read()
            self.assertEqual((code, self.errors(table)), (1, {f"S9-one-b01: {why}"}))
            self.assertFalse(any("measured" in row for row in table["cases"].values()))
        self.assertEqual(self.read(records=False)[0], 0)

    def test_a_record_may_begin_with_a_byte_order_mark(self):
        # make-reference.ps1 writes none; other programs of Windows do.
        sha256 = self.manifest["documents"]["S9-one-b01"]["sha256"]
        self.record("S9-one-b01", json.dumps({"sha256": sha256}), "utf-8-sig")
        self.assertEqual(self.read()[0], 0)

    def test_copies_that_differ_fail_the_command(self):
        with mock.patch.object(self.Family, "measure",
                               lambda params, pages, seen=[]: seen.append(1) or len(seen)):
            code, table = self.read()
        self.assertEqual(code, 1)
        self.assertEqual({len(row["copies_differ"]) for row in table["cases"].values()}, {2})

    def test_copies_a_family_says_agree_pass_the_command(self):
        with mock.patch.object(self.Family, "measure",
                               lambda params, pages, seen=[]: seen.append(1) or len(seen)), \
                mock.patch.object(self.Family, "agree", lambda a, b: True, create=True):
            code, table = self.read()
        self.assertEqual(code, 0)
        self.assertTrue(all("measured" in row for row in table["cases"].values()))

    def test_the_command_hands_on_what_it_is_given(self):
        """main: the folders, the families (all unless named), those whose held-out numbers are
        shown (none unless named) and whether the PDFs have records (yes unless told)."""
        calls = []
        for name in ("read", "write", "check"):
            patch = mock.patch.object(run, name, lambda *a, name=name: calls.append((name, a)) or 7)
            patch.start()
            self.addCleanup(patch.stop)
        every = list(run.FAMILIES)
        for arguments, expected in (
                (["read", "p", "t"], ("read", (Path("p"), Path("t"), every, set(), True))),
                (["read", "p", "t", "--no-records", "--family", "3", "--family", "2",
                  "--held-out", "2"], ("read", (Path("p"), Path("t"), [2, 3], {2}, False))),
                (["write", "o"], ("write", (Path("o"), every))),
                (["write", "o", "--family", "8"], ("write", (Path("o"), [8]))),
                (["check", "t"], ("check", (Path("t"),)))):
            with mock.patch.object(sys, "argv", ["run.py", *arguments]):
                self.assertEqual(run.main(), 7)
            self.assertEqual(calls.pop(), expected)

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
        # The formula's height is known to a hundred and eighth of a dot in an em: at 72 pt that
        # is a dot more over eleven pitches than the baselines' own.
        height = family2.known_heights()["Calibri"]
        slack = 0.12 / 11 + 0.12 / 9 / 12 * 72
        for off, wrong in ((0.98, 0), (1.05, 1)):
            row = self.row(height * 72 + slack * off, size=72)
            self.assertEqual(len(family2.check({"S2-1": row})[1]), wrong, off)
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


class Control(unittest.TestCase):
    """The checks of family 9: Word had the fonts asked for, and SimSun stands on the lines
    family 2 has."""

    def row(self, size: float = 12, off: float = 0, sample: str = "Hxgp", font: str = "SimSun",
            found: str = "", **more) -> dict:
        row = KnownHeight.row(1.297 * size + off, font, size, **{"group": "lines15", **more})
        if isinstance(row["measured"], dict):
            row["measured"]["font"] = found or font.replace(" ", "")
        return {**row, "params": {**row["params"], "sample": sample}}

    def known(self) -> dict:
        # The last three are no lines of SimSun of the group named that family 2 shows.
        return {"S2-1": KnownHeight.row(13.428),
                "S2-2": self.row(group="named"), "S2-3": self.row(18, group="named"),
                "S2-4": self.row(24, group="named", held_out=True, measured="held out"),
                "S2-5": self.row(off=1, group="named", font="DengXian"),
                "S2-6": self.row(off=1, group="top")}

    def check(self, *rows: dict) -> tuple[tuple[int, list[str]], tuple[int, list[str]]]:
        """What the check of the fonts and the control give."""
        fonts, control = run.family(9).check({f"S9-{n}": row for n, row in enumerate(rows, 1)},
                                             self.known())
        self.assertEqual([fonts[0], control[0]],
                         ["the fonts of family 9", "the control of family 9"])
        return fonts[1:], control[1:]

    def test_the_lines_of_family_2_agree_and_others_do_not(self):
        self.assertEqual(self.check(self.row(), self.row(18))[1], (2, []))
        # A dot more, or less, on the last of twelve lines.
        other = "S9-2: SimSun at 12 pt has other lines than in family 2"
        for off in (0.12 / 11, -0.12 / 11):
            self.assertEqual(self.check(self.row(18), self.row(off=off))[1], (2, [other]))

    def test_a_case_without_a_number_or_of_one_copy_does_not_agree(self):
        failed = self.row()
        del failed["measured"]
        for row, named in ((failed, 0), (self.row(copies=1), 1)):
            self.assertEqual(self.check(row),
                             ((named, []), (1, ["S9-1: not measured in two copies"])))

    def test_only_cases_shown_in_both_families_count(self):
        held = self.row(held_out=True, measured="held out")
        self.assertEqual(self.check(held, self.row(24), self.row(sample="永国东高", off=1),
                                    self.row(font="KaiTi", off=1),
                                    self.row(group="lines14", off=1))[1], (0, []))

    def test_a_font_word_did_not_have_is_named(self):
        """SimSun in the place of a missing font would give the very height that is expected."""
        missing = self.row(font="KaiTi", found="SimSun")
        self.assertEqual(self.check(self.row(), missing),
                         ((2, ["S9-2: KaiTi asked for, SimSun in the PDF"]), (1, [])))
        for asked, group in (("SimHei", "optional14"), ("Georgia", "pages")):
            self.assertEqual(self.check(self.row(font=asked, group=group, found="Calibri"))[0],
                             (1, [f"S9-1: {asked} asked for, Calibri in the PDF"]))
        # Copies that differ name a font each; a case held out shows none.
        torn = self.row(font="KaiTi")
        torn["copies_differ"] = {"a": torn.pop("measured"), "b": missing["measured"]}
        self.assertEqual(self.check(torn, self.row(held_out=True, measured="held out"))[0],
                         (1, ["S9-1: KaiTi asked for, SimSun in the PDF"]))

    def test_the_cases_of_a_document_that_was_not_rendered_count_in_neither(self):
        absent = self.row(font="KaiTi", group="optional15", copies=0)
        del absent["measured"]
        self.assertEqual(self.check(self.row(), absent), ((1, []), (1, [])))

    def test_a_font_goes_by_the_names_word_writes(self):
        for asked, found, same in (
                ("Microsoft YaHei", "MicrosoftYaHei", True),
                ("Microsoft YaHei", "Microsoft YaHei", True),
                ("Microsoft YaHei", "MicrosoftYaHeiRegular", True),
                ("Microsoft YaHei", "MicrosoftYaHei-Regular", True),
                ("Microsoft YaHei", "MicrosoftYaHeiUI", False),
                ("Microsoft YaHei", "MicrosoftYaHei-Bold", False),
                ("KaiTi", "KaiTi_GB2312", False), ("SimSun", "NSimSun", False),
                ("SimSun", "SimSun-ExtB", False), ("Georgia", "Georgia", True)):
            wrong = self.check(self.row(font=asked, found=found))[0][1]
            self.assertEqual(wrong == [], same, found)

    def test_the_command_fails_with_a_check(self):
        missing = {"S9-1": self.row(), "S9-2": self.row(font="KaiTi", found="SimSun")}
        for rows, code in ((None, 0), ({"S9-1": self.row()}, 0), ({"S9-1": self.row(off=1)}, 1),
                           (missing, 1), ({"S9-1": self.row(font="KaiTi")}, 1), ({}, 1)):
            with tempfile.TemporaryDirectory() as folder, mock.patch("builtins.print"):
                for name, cases in (("S2", self.known()), ("S9", rows)):
                    if cases is not None:
                        Path(folder, f"{name}.json").write_text(json.dumps({"cases": cases}))
                self.assertEqual(run.check(Path(folder)), code, rows)

    def printed(self, *rows: dict) -> list[str]:
        """What the command prints of the check of the fonts, its count with it."""
        with tempfile.TemporaryDirectory() as folder, mock.patch("builtins.print") as said:
            for name, cases in (("S2", self.known()),
                                ("S9", {f"S9-{n}": row for n, row in enumerate(rows, 1)})):
                Path(folder, f"{name}.json").write_text(json.dumps({"cases": cases}))
            run.check(Path(folder))
        lines = "\n".join(call.args[0] for call in said.call_args_list).splitlines()
        first = lines.index("the known height of a line: 1 of 1 cases shown agree") + 1
        last = next(n for n, line in enumerate(lines) if line.startswith("the fonts of family 9"))
        return lines[first:last + 1]

    def test_the_command_names_every_font_that_is_missing(self):
        fonts = ("SimHei", "FangSong", "KaiTi")
        rows = [self.row(font=font, found="SimSun") for font in fonts for _ in range(30)]
        rows += [self.row(font="Georgia", found="Calibri"), self.row()]
        self.assertEqual(self.printed(*rows), [
            "S9-1 and 29 more: SimHei asked for, SimSun in the PDF",
            "S9-31 and 29 more: FangSong asked for, SimSun in the PDF",
            "S9-61 and 29 more: KaiTi asked for, SimSun in the PDF",
            "S9-91: Georgia asked for, Calibri in the PDF",
            "the fonts of family 9: 1 of 92 cases shown agree"])

    def test_the_command_prints_what_each_check_found(self):
        """Family 2's height and the control print their findings above their counts too."""
        with tempfile.TemporaryDirectory() as folder, mock.patch("builtins.print") as said:
            for name, cases in (("S2", {**self.known(), "S2-1": KnownHeight.row(14)}),
                                ("S9", {"S9-1": self.row(off=1)})):
                Path(folder, f"{name}.json").write_text(json.dumps({"cases": cases}))
            self.assertEqual(run.check(Path(folder)), 1)
        lines = "\n".join(call.args[0] for call in said.call_args_list).splitlines()
        self.assertEqual(lines, [
            "S2-1: a pitch of 14.000 pt, 13.432 by the formula",
            "the known height of a line: 0 of 1 cases shown agree",
            "the fonts of family 9: 1 of 1 cases shown agree",
            "S9-1: SimSun at 12 pt has other lines than in family 2",
            "the control of family 9: 0 of 1 cases shown agree"])

    def test_the_command_says_how_many_cases_it_leaves_out(self):
        """Twenty lines of findings are printed; the cases of the others are counted."""
        twice = [self.row(found=f"Font{n}") for n in range(1, 23) for _ in range(2)]
        for rows, left in ((twice[:40], []), (twice[:41], ["cases not listed: 1"]),
                           (twice, ["cases not listed: 4"])):
            lines = self.printed(*rows)
            self.assertEqual(lines[19], "S9-39 and 1 more: SimSun asked for, Font20 in the PDF")
            self.assertEqual(lines[20:-1], left)
            self.assertEqual(lines[-1],
                             f"the fonts of family 9: 0 of {len(rows)} cases shown agree")


WP = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
VML = "{urn:schemas-microsoft-com:vml}"


def value(element, path: str, name: str = "val"):
    found = element.find("/".join(W + part for part in path.split("/")))
    return None if found is None else found.get(W + name)


class Markup(unittest.TestCase):
    """What the documents hold is what the parameters of the tables say."""

    def cases(self, number: int, every: int):
        """(group, parameters, the case's block elements, its section, the document's footnotes
        by their ids) of every so many cases, read back from the documents of copy A."""
        found = []
        for _, copy, items, options in sweep.documents(number, run.family(number).groups()):
            if copy != "a":
                continue
            chunk = items[::every]
            package = zipfile.ZipFile(io.BytesIO(
                sweep.rules.package(sweep.document("S", "test", chunk, options))))
            body = list(ET.fromstring(package.read("word/document.xml")).find(f"{W}body"))
            notes = {}
            if "word/footnotes.xml" in package.namelist():
                notes = {note.get(f"{W}id"): note
                         for note in ET.fromstring(package.read("word/footnotes.xml"))}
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
                    found += [(i.group, dict(i.case.params), b, section, notes)
                              for i, b in open_cases]
                    open_cases = []
            self.assertEqual((by_label, open_cases), ({}, []))
        self.assertGreater(len(found), 100)
        return found

    def test_family_1(self):
        family = run.family(1)
        scans = collections.defaultdict(list)
        for group, p, [paragraph], *_ in self.cases(1, 7):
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
        for group, p, blocks, section, _ in self.cases(2, 5):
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
        for group, p, blocks, *_ in self.cases(3, 3):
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
        for group, p, [paragraph], *_ in self.cases(4, 5):
            self.assertEqual(group, f"m{p['mode']}")
            first, piece, last = paragraph.findall(f"{W}r")
            for r in (first, piece, last):
                self.assertEqual((value(r, "rPr/rFonts", "ascii"), value(r, "rPr/sz")),
                                 (p["font"], str(p["sz"])))
                self.assertEqual((r.find(f"{W}rPr/{W}smallCaps") is not None,
                                  value(r, "rPr/vertAlign")),
                                 styles[p["kind"]] if r is piece else (False, None))


    @staticmethod
    def words(element) -> str:
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    @staticmethod
    def on(element, path: str) -> bool:
        """Whether a toggle of w:pPr is on."""
        found = element.find("/".join(W + part for part in path.split("/")))
        return found is not None and found.get(f"{W}val") not in ("0", "false")

    def points(self, paragraph, name: str) -> float:
        return int(paragraph.find(f"{W}pPr/{W}spacing").get(W + name, 0)) / 20

    def test_family_5_the_room_below_the_line(self):
        for group, p, blocks, _, notes in self.cases(5, 7):
            if "room" not in p:
                continue
            used, after = 0.0, blocks[0]
            for block in blocks:
                tested = block
                if "Body" in self.words(block):
                    break
                self.assertEqual(value(block, "pPr/spacing", "lineRule"), "exact")
                used += self.points(block, "line")
            self.assertEqual(tested.tag == f"{W}tbl", p["table"])
            if p["table"]:
                [tested] = tested.findall(f"{W}tr/{W}tc/{W}p")
            self.assertEqual([self.on(tested, f"pPr/{name}")
                              for name in ("widowControl", "keepLines", "keepNext")],
                             [p["widow"], p["keep_lines"], p["keep_next"]], p)
            # The line that holds the reference, and the notes.
            line, ids = 1, []
            for element in tested.iter():
                line += element.tag == f"{W}br"
                if element.tag == f"{W}footnoteReference":
                    ids.append((line, element.get(f"{W}id")))
            self.assertEqual([at for at, _ in ids], [p["ref_line"]], p)
            self.assertEqual(self.words(tested).count("Body"), p["para_lines"])
            [note] = notes[ids[0][1]].findall(f"{W}p")
            self.assertEqual(self.words(note).count("Note"), p["note_lines"])
            self.assertEqual([self.points(note, "before"), self.points(note, "after"),
                              self.on(note, "pPr/widowControl")],
                             [p["note_before"], p["note_after"], p["note_widow"]])
            self.assertEqual(value(note, "pPr/rPr/sz"), "16" if p["note_size"] == 8 else None)
            earlier = [r.get(f"{W}id") for b in blocks[:-1] if b is not tested
                       for r in b.iter(f"{W}footnoteReference")]
            earlier = [i for i in earlier if i != ids[0][1]]
            self.assertEqual([self.words(notes[i]).count("Prior") for i in earlier],
                             [p["prior_lines"]] * p["prior"], p)
            # A4 less its margins; the label's line; Calibri's separator of 11 pt and notes of
            # 10 pt, 1.2207 of their size high.
            room = 841.9 - 144 - 12 - used - 12 * p["ref_line"]
            if earlier:
                room -= (11 + 10 * p["prior"] * p["prior_lines"]) * 1.2207
            self.assertAlmostEqual(room, p["room"], delta=0.06, msg=p)

    def test_family_5_the_business_documents(self):
        family = run.family(5)
        seen = set()
        for group, p, blocks, section, notes in self.cases(5, 3):
            if "change" not in p:
                continue
            base = family.DE if p["document"] == "de" else family.EL
            have = {**base, **family.CHANGES[p["change"]]}
            seen.add(p["change"])
            counted = re.fullmatch(r"(note|para)_(\d)_lines?(?:_ref_(\d))?", p["change"])
            if counted:
                kind, count, line = counted.groups()
                self.assertEqual(have[f"{kind}_lines"], int(count), p)
                self.assertEqual(have["ref_line"], int(line) if line else
                                 base["ref_line"] if kind == "note" else 1, p)
            tested = next(b for b in blocks if "Body" in self.words(b))
            place = blocks.index(tested)
            self.assertEqual((self.points(tested, "before"), self.points(tested, "after"),
                              value(tested, "pPr/jc"), self.on(tested, "pPr/widowControl")),
                             (have["para_before"], have["para_after"], have["para_jc"],
                              have["widow"]), p)
            self.assertEqual(value(tested, "pPr/ind", "left"),
                             str(have["para_indent"]) if have["para_indent"] else None)
            self.assertEqual("\u2610" in self.words(tested), have["box"])
            [mine] = tested.iter(f"{W}footnoteReference")
            before = [e.tag for e in tested.iter()]
            before = before[:before.index(f"{W}footnoteReference")]
            self.assertEqual(before.count(f"{W}br") + 1, have["ref_line"], p)
            [note] = notes[mine.get(f"{W}id")].findall(f"{W}p")
            self.assertEqual((self.words(note).count("Note"), self.points(note, "before"),
                              value(note, "pPr/jc"), self.on(note, "pPr/widowControl"),
                              value(note, "pPr/ind", "hanging")),
                             (have["note_lines"], have["note_before"], have["note_jc"],
                              have["note_widow"], "720" if have["note_hang"] else None), p)
            # What is free between the line with the reference and the separator: lines of Times
            # New Roman, 1.1499 of the size high, the box's font 15.6 pt, and between two
            # paragraphs the larger of the two spaces.
            used, space = 12.0, 0.0
            for block in blocks[:place]:
                used += max(space, self.points(block, "before"))
                exact = value(block, "pPr/spacing", "lineRule") == "exact"
                used += self.points(block, "line") if exact else 12 * 1.1499
                space = self.points(block, "after")
            used += max(space, have["para_before"])
            used += (15.6 if have["box"] else 12 * 1.1499) \
                + (have["ref_line"] - 1) * 12 * 1.1499
            for reference in (r for b in blocks[:place] for r in b.iter(f"{W}footnoteReference")):
                [prior] = notes[reference.get(f"{W}id")].findall(f"{W}p")
                used += (self.points(prior, "before")
                         + 10 * 1.1499 * self.words(prior).count("Prior"))
            top = int(section.find(f"{W}pgMar").get(f"{W}top")) / 20
            low = int(section.find(f"{W}pgMar").get(f"{W}bottom")) / 20
            page = int(section.find(f"{W}pgSz").get(f"{W}h")) / 20
            if p["variant"] == "footer":
                # The footer: 709 twips from the edge, 18 pt before a line of 12 pt.
                self.assertIsNotNone(section.find(f"{W}footerReference"))
                low = 709 / 20 + 18 + 12 * 1.1499
            self.assertAlmostEqual(page - low - top - used - 12 * 1.1499, p["free"], delta=0.2,
                                   msg=p)
        self.assertGreater(len(seen), 25)

    def test_family_6(self):
        for group, p, [paragraph], *_ in self.cases(6, 5):
            text = self.words(paragraph)
            right = int(value(paragraph, "pPr/ind", "right"))
            flags = [self.on(paragraph, f"pPr/{name}")
                     for name in ("overflowPunct", "autoSpaceDE", "autoSpaceDN")]
            sizes = {bool(run.family(6).han(self.words(r)[0])): int(value(r, "rPr/sz")) / 2
                     for r in paragraph.findall(f"{W}r")}
            if group == "size":
                self.assertEqual(flags, [True, p["de"], p["dn"]], p)
                self.assertEqual(sizes, {True: p["han"], False: p["other"]}, p)
                self.assertRegex(text, f"^(?:[\u4e00-\u9fff]{p['sign']}){{2,3}}[\u4e00-\u9fff]$")
                self.assertEqual({value(r, "rPr/rFonts", "ascii") for r in paragraph.iter(f"{W}r")},
                                 {p["latin"]})
                # A Latin character is about half an em wide, a gap a quarter of one at most:
                # the line fits on the page.
                pairs = text.count(p["sign"])
                self.assertLess((pairs + 1) * p["han"] + pairs * p["other"] * 0.51
                                + pairs * max(p["han"], p["other"]) / 2, 451.3, p)
            elif group in ("hang", "squeeze"):
                self.assertEqual((flags, value(paragraph, "pPr/jc")),
                                 ([p["hang"], True, True], p["jc"]))
                self.assertEqual(set(sizes.values()), {12})
                marks = [k for k, c in enumerate(text[:21]) if not run.family(6).han(c)]
                self.assertEqual((marks, text[20]), ([p["inner"], 20] if "inner" in p else [20],
                                                     p["mark"]))
                # The comma inside is the mark's own character.
                self.assertEqual({text[k] for k in marks}, {p["mark"]})
                # 21 characters of 12 pt, on a line of 9026 twips less the indent.
                self.assertEqual(21 * 240 - (9026 - right), p["over"], p)
            else:
                self.assertEqual((right, value(paragraph, "pPr/jc")), (p["right"], "both"))

    def test_family_6_what_is_compressed(self):
        """The groups with a mark at the line's end, by the document's setting."""
        found = {}
        for name, copy, items, options in sweep.documents(6, run.family(6).groups()):
            if copy != "alone":
                package = zipfile.ZipFile(io.BytesIO(
                    sweep.rules.package(sweep.document("S", "test", items[:1], options))))
                settings = ET.fromstring(package.read("word/settings.xml"))
                found.setdefault(items[0].group, set()).add(
                    value(settings, "characterSpacingControl"))
        self.assertEqual(found, {"size": {"doNotCompress"}, "hang": {"doNotCompress"},
                                 "just": {"doNotCompress"}, "squeeze": {"compressPunctuation"}})
        inner = [p for _, p, *_ in self.cases(6, 1) if "inner" in p]
        self.assertEqual({(p["hang"], p["jc"]) for p in inner},
                         {(hang, jc) for hang in (True, False) for jc in ("left", "both")})
        overs = {p["over"] for p in inner}
        # A half and a whole mark, and one and a half and two with the comma inside.
        for limit in (120, 240, 360, 480):
            self.assertTrue(any(limit - 13 < v < limit for v in overs), limit)
            self.assertTrue(any(limit < v < limit + 13 for v in overs), limit)

    def test_the_mode_a_groups_name_ends_with(self):
        for number in (5, 6, 7, 8, 9):
            read = {}
            for _, _, items, options in sweep.documents(number, run.family(number).groups()):
                group = items[0].group
                if group in read:
                    continue
                package = zipfile.ZipFile(io.BytesIO(
                    sweep.rules.package(sweep.document("S", "test", items[:1], options))))
                settings = ET.fromstring(package.read("word/settings.xml"))
                read[group] = [e.get(f"{W}val") for e in settings.iter(f"{W}compatSetting")
                               if e.get(f"{W}name") == "compatibilityMode"]
            for group, modes in read.items():
                named = re.search(r"1[1245]$", group)
                # A document without the setting is in mode 12.
                self.assertIn(modes, [[named[0]]] + [[]] * (named[0] == "12") if named
                              else [["15"]] if number == 9 else [["14"], ["15"]], group)

    def test_family_7(self):
        for group, p, blocks, *_ in self.cases(7, 5):
            def of(name):
                return next(e for b in blocks for e in b.iter(f"{W}p") if name in self.words(e))
            b = of("Bline")
            self.assertEqual(self.points(b, "before"), p["before"])
            breaks = [e.get(f"{W}type") for e in b.iter(f"{W}br")]
            if p["part"] == "lead":
                self.assertEqual(breaks, {"page": ["page"], "two": ["page", "page"],
                                          "column": ["column"], "line": [None],
                                          "spaces": ["page"]}[p["breaks"]] + [None], p)
                self.assertEqual(self.words(b).startswith("   "), p["breaks"] == "spaces")
                self.assertEqual({
                    "list": value(b, "pPr/numPr/numId"), "plain": b.find(f"{W}pPr/{W}ind") is None,
                    "hanging": value(b, "pPr/ind", "hanging"),
                    "first": value(b, "pPr/ind", "firstLine")}[p["kind"]],
                    {"list": "1", "plain": True, "hanging": "504", "first": "360"}[p["kind"]], p)
                self.assertEqual(self.points(of("Aline"), "after"), p["after"])
                above = sum(self.points(x, "line") for x in blocks[:blocks.index(b)])
                self.assertAlmostEqual(above, {"middle": 24, "bottom": 697.9 - 12 - 4}[p["place"]],
                                       delta=0.06)
                continue
            extra = p["extra"]
            place = next(k for k, x in enumerate(blocks) if b in x.iter(f"{W}p"))
            a = [e for x in blocks[:place] for e in x.iter(f"{W}p")][-1]
            self.assertEqual(self.words(a), "" if extra == "empty" else "Aline talo")
            self.assertEqual(self.points(a, "after"), p["after"])
            self.assertEqual([self.on(x, "pPr/contextualSpacing") for x in (a, b)],
                             [extra in ("ctx_a", "ctx_both"), extra in ("ctx_b", "ctx_both")])
            self.assertEqual([value(a, "pPr/spacing", "afterAutospacing"),
                              value(b, "pPr/spacing", "beforeAutospacing")],
                             ["1" if extra in ("auto_a", "auto_both") else None,
                              "1" if extra in ("auto_b", "auto_both") else None])
            self.assertEqual(blocks[place - 1].tag == f"{W}tbl", extra == "table")
            ends = extra == "br_end"
            self.assertEqual((self.on(b, "pPr/pageBreakBefore"), breaks,
                              [e.get(f"{W}type") for e in a.iter(f"{W}br")],
                              a.find(f"{W}pPr/{W}sectPr") is not None),
                             (p["start"] == "pbb", ["page"] if p["start"] == "br" and not ends
                              else [], ["page"] if ends else [], p["start"] == "section"), p)
            if p["start"] == "flow":
                # The space after a paragraph in a cell belongs to the table's row.
                row = p["after"] if extra == "table" else 0
                self.assertAlmostEqual(12 + self.points(blocks[0], "line") + 12 + row, 697.9 - 4,
                                       delta=0.06, msg=p)

    def test_family_7_asks_modes_11_and_12_with_unequal_spaces(self):
        """A in a table and a break that ends A: "none" and "the larger less the smaller" both
        give nothing where the spaces are equal."""
        pairs = collections.defaultdict(set)
        for group, items in sweep.place_cache(7, run.family(7).groups()).items():
            for p in (dict(i.case.params) for i in items):
                if group[-2:] in ("11", "12") and p.get("extra") in ("table", "br_end"):
                    pairs[group[-2:], p["start"], p["extra"]].add((p["after"], p["before"]))
        self.assertEqual(len(pairs), 8)
        for key, found in pairs.items():
            self.assertLessEqual({(0, 24), (10, 24), (24, 10)}, found, key)

    def test_family_8_tables(self):
        for group, p, blocks, *_ in self.cases(8, 3):
            tables = [b for b in blocks if b.tag == f"{W}tbl"]
            if p["series"] == "b" and p["obj"] != "table":
                self.assertEqual(tables, [])
                continue
            self.assertEqual(len(tables), 2 if p.get("kind") == "two" else 1, p)
            place = tables[0].find(f"{W}tblPr/{W}tblpPr")
            wide = int(value(tables[0], "tblGrid/gridCol", "w"))
            heights = [int(value(r, "trPr/trHeight")) for r in tables[0].findall(f"{W}tr")]
            border = value(tables[0], "tblPr/tblBorders/top", "sz")
            if p["series"] == "a":
                x = place.get(f"{W}tblpXSpec") or int(place.get(f"{W}tblpX"))
                self.assertEqual(
                    (place.get(f"{W}vertAnchor"), place.get(f"{W}horzAnchor"), x,
                     int(place.get(f"{W}tblpY")), border), (p["v"], p["h"], p["x"], p["y"],
                                                            str(p["border"])), p)
                self.assertEqual([int(place.get(f"{W}{n}FromText", 0))
                                  for n in ("left", "right", "top", "bottom")],
                                 [p["dist"], p["dist"], p["top"], p["bottom"]])
                self.assertEqual(value(tables[0], "tblPr/tblCellMar/left", "w"), str(p["cm"]))
                indent = value(tables[0], "tblPr/tblInd", "w")
                self.assertEqual(indent, None if p["tbl_ind"] is None else str(p["tbl_ind"]))
                self.assertEqual(value(tables[0], "tblPr/tblW", "type"), p["width"])
                after = blocks[blocks.index(tables[0]) + 1]
                self.assertEqual((self.points(after, "before") * 20, self.points(after, "line")
                                  * 20), (p["before"], p["line"]))
            elif p["series"] == "b":
                # The free width: the text's 9026 twips less the table and its distance.
                self.assertEqual(9026 - wide - p["dist"] * (2 if p["side"] == "both" else 1)
                                 - p["other"], p["free"], p)
            elif p["series"] == "c":
                self.assertEqual((heights, int(place.get(f"{W}tblpY")), border),
                                 ([400] * (p["rows"] - 1) + [p["last"]], p["y"],
                                  str(p["border"])))
            elif p["kind"] == "two":
                second = tables[1].find(f"{W}tblPr/{W}tblpPr")
                self.assertEqual([int(second.get(W + n)) - int(place.get(W + n))
                                  for n in ("tblpX", "tblpY")], [p["dx"], p["dy"]])
                self.assertEqual([value(t, "tblPr/tblOverlap") or "" for t in tables],
                                 [p["over_a"], p["over_b"]])
            else:
                # The foot of the rows against that of the body, 13958 twips below its top.
                above = 240 + sum(
                    self.points(b, "line") * 20 * (len(list(b.iter(f"{W}t"))) or 1)
                    for b in blocks[:blocks.index(tables[0])])
                y = int(place.get(f"{W}tblpY"))
                top = {"text": above, "margin": y, "page": y - 1440}[p["v"]]
                self.assertEqual(top + sum(heights) - 13958, p["past"], p)

    def test_family_8_distances_above_and_below(self):
        found = set()
        for group, p, blocks, *_ in self.cases(8, 1):
            if p["series"] == "a" and p["top"] != p["bottom"]:
                place = next(b for b in blocks if b.tag == f"{W}tbl").find(
                    f"{W}tblPr/{W}tblpPr")
                self.assertEqual([int(place.get(f"{W}{n}FromText", 0)) for n in ("top", "bottom")],
                                 [p["top"], p["bottom"]], p)
                found.add((p["top"], p["bottom"]))
        self.assertGreater(len(found), 1)

    def test_family_8_tells_the_plausible_limits_apart(self):
        items = [dict(i.case.params) for group in
                 sweep.place_cache(8, run.family(8).groups()).values() for i in group]
        def near(values, limit, reach):
            return any(limit - reach <= v < limit for v in values) \
                and any(limit < v <= limit + reach for v in values)
        # Two tables that may not overlap, the first 3000 wide and 1200 tall: its box, with
        # one distance from text (180) and with both.
        for mode, reach in ((15, 5), (14, 10)):
            pairs = [p for p in items if p.get("kind") == "two" and p["mode"] == mode
                     and p["v"] == "page" and p["wide"] == 3000
                     and (p["over_a"], p["over_b"]) == ("never", "never")]
            for limit in (3000, 3180, 3360):
                self.assertTrue(near([p["dx"] for p in pairs if not p["dy"]], limit, reach), limit)
            self.assertTrue(near([p["dy"] for p in pairs if not p["dx"]], 1200,
                                 reach * 2), mode)
        # The least room from 5 to 23 pt, in steps of 1 pt, 2 pt beside tables.
        for obj, side, dist, step in (
                ("picture", "right", 0, 20), ("picture", "right", 180, 20),
                ("textbox", "right", 0, 20), ("picture", "left", 0, 20),
                ("picture", "both", 0, 20), ("table", "right", 180, 40),
                ("table", "left", 0, 40), ("table", "both", 0, 40)):
            rooms = sorted({p["free"] for p in items if p["series"] == "b" and p["size"] == 11
                            and (p["obj"], p["side"], p["dist"], p["mode"], p["ind"])
                            == (obj, side, dist, 15, 0) and 90 <= p["free"] <= 460
                            and p["word_tw"] < 100})
            self.assertLessEqual(rooms[0], 110, (obj, side, dist))
            self.assertLessEqual(max(b - a for a, b in zip(rooms, rooms[1:])), step,
                                 (obj, side, dist))
        # A word that fits the room only with the distance, and one that does not even so.
        for obj in ("picture", "table"):
            over = [p["word_tw"] - p["free"] for p in items if p["series"] == "b"
                    and p["obj"] == obj and p["dist"] == 180 and p["word_tw"] > 300]
            self.assertTrue(near(over, 0, 25) and near(over, 180, 15), obj)

    def test_family_8_the_room_beside_a_drawing(self):
        family = run.family(8)
        seen = collections.Counter()
        for group, p, blocks, *_ in self.cases(8, 3):
            if p["series"] != "b" or p["obj"] == "table":
                continue
            seen[p["obj"], p["side"]] += 1
            [paragraph] = blocks
            [anchor] = paragraph.iter(f"{WP}anchor")
            width = int(anchor.find(f"{WP}extent").get("cx")) / 635
            left = int(anchor.find(f"{WP}positionH/{WP}posOffset").text) / 635
            dists = int(anchor.get("distL")) / 635, int(anchor.get("distR")) / 635
            right = 9026 - left - width
            free = {"right": right - dists[1], "left": left - dists[0],
                    "both": right - dists[1]}[p["side"]]
            self.assertEqual(free, p["free"], p)
            if p["side"] == "both":
                self.assertEqual(left - dists[0], p["other"])
            ind = paragraph.find(f"{W}pPr/{W}ind")
            # The indent is on the side the text has room on.
            side = "right" if p["side"] == "right" else "left"
            self.assertEqual({} if ind is None else dict(ind.attrib),
                             {f"{W}{side}": str(p["ind"])} if p["ind"] else {}, p)
            texts = [t.text for t in paragraph.findall(f"{W}r/{W}t")]
            self.assertEqual("".join(texts).split()[0], p["word"])
            self.assertAlmostEqual(
                sum({"m": 1706, "n": 1139, "i": 455, "o": 1139}[c] for c in p["word"])
                * p["size"] / 2048 * 20, p["word_tw"], delta=0.01)
        self.assertGreaterEqual(set(seen), {("picture", "right"), ("picture", "left"),
                                            ("picture", "both"), ("textbox", "right")})
        self.assertEqual(family.TEXT_TW, 9026)


    def test_family_9(self):
        """Every case is asked for once, and its markup says what its parameters say; a page of
        Georgia is as full as the known height of its lines lets it be, with a line of room."""
        fonts = {"SimHei": "optional", "FangSong": "optional", "KaiTi": "optional",
                 "Microsoft YaHei": "lines", "SimSun": "lines"}
        han = "永国东高"
        self.assertEqual(len(han.encode("gb2312")), 8)  # characters every Chinese font has
        expected = {(f"{group}15", font, size, sample) for font, group in fonts.items()
                    for sample in ("Hxgp", han)
                    for size in (8, 9, 10, 10.5, 11, 12, 14, 18, 24, 36)}
        expected |= {(f"{group}{mode}", font, size, han) for mode in (12, 14)
                     for font, group in fonts.items() for size in (11, 12)}
        expected |= {("pages", "Georgia", size, 1)
                     for size in (8, 9, 10, 10.5, 11, 12, 14, 16, 18, 20, 24, 28, 36)}
        expected |= {("pages", "Georgia", size, 2) for size in (10, 11, 12)}
        asked, texts = [], collections.defaultdict(set)
        for group, p, blocks, section, _ in self.cases(9, 1):
            asked.append((group, p["font"], p["size"], p["text"] if group == "pages"
                          else p["sample"]))
            said = [t.text for b in blocks for t in b.iter(f"{W}t")]
            marks = [f for b in blocks for f in b.iter(f"{W}rFonts")]
            slots = dict.fromkeys(("ascii", "hAnsi", "eastAsia", "cs"), p["font"])
            if p.get("sample") == han:
                slots["hint"] = "eastAsia"
            for mark in marks:
                self.assertEqual({k.removeprefix(W): v for k, v in mark.items()}, slots, p)
            for name in ("sz", "szCs"):
                self.assertEqual([e.get(f"{W}val") for b in blocks for e in b.iter(W + name)],
                                 [f"{p['size'] * 2:g}"] * len(marks), p)
            for block in blocks:
                space = block.find(f"{W}pPr/{W}spacing")
                self.assertEqual({k.removeprefix(W): v for k, v in space.items()},
                                 {"before": "0", "after": "0", "line": str(p["line"]),
                                  "lineRule": p["rule"]}, p)
            page = [value(section, "pgSz", "w"), value(section, "pgSz", "h")]
            if group != "pages":
                self.assertEqual((said, len(blocks), len(marks)), ([p["sample"]] * 12, 1, 1), p)
                self.assertEqual(page, ["11906", "16838"])
                continue
            self.assertEqual(page, ["12240", "15840"])
            # A paragraph for each line, whose mark has the text's font and size too.
            self.assertEqual((len(said), len(blocks), len(marks)),
                             (p["lines"], p["lines"], 2 * p["lines"]), p)
            self.assertEqual([line.split()[0] for line in said],
                             [str(n) for n in range(1, p["lines"] + 1)])
            texts[p["text"]] |= {line.split(maxsplit=1)[1] for line in said}
            height, room = 1.1361 * p["size"], 648 - 12
            self.assertTrue((p["lines"] + 1) * height <= room < (p["lines"] + 2) * height, p)
            # Gelasio has Georgia's widths; the lines keep a tenth of the 468 pt free.
            gelasio = sweep.ROOT / "tests/fonts/gelasio/Gelasio-Regular.ttf"
            self.assertLess(max(carlito_width(line, p["size"], gelasio) for line in said), 421, p)
        self.assertEqual((sorted(asked, key=str), len(expected)), (sorted(expected, key=str), 136))
        self.assertEqual([len(texts[n]) for n in (1, 2)], [1, 1])
        self.assertNotEqual(texts[1], texts[2])

    def test_family_9_keeps_the_fonts_of_the_optional_feature_in_documents_of_their_own(self):
        """A machine without SimHei, FangSong and KaiTi can render every other document."""
        optional, kinds = {"SimHei", "FangSong", "KaiTi"}, collections.Counter()
        for name, _, items, options in sweep.documents(9, run.family(9).groups()):
            package = zipfile.ZipFile(io.BytesIO(
                sweep.rules.package(sweep.document(name, "test", items, options))))
            named = {font for part in package.namelist() if part.endswith(".xml")
                     for e in ET.fromstring(package.read(part)).iter()
                     for font in (*(e.get(W + slot) for slot in ("ascii", "hAnsi", "eastAsia", "cs")
                                    if e.tag == f"{W}rFonts"),
                                  e.get(f"{W}name") if e.tag == f"{W}font" else None)
                     if font in {*optional, "Microsoft YaHei", "SimSun", "Georgia"}}
            self.assertTrue(named)
            self.assertIn(named & optional, (set(), named), name)
            kinds[bool(named & optional)] += 1
        self.assertEqual(set(kinds), {True, False})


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


    @staticmethod
    def bar(x0, y0, x1, y1, color="0"):
        """A filled rectangle, y from the top."""
        points = ((x0, y0), (x1, y0), (x1, y1), (x0, y1))
        return (f'<fill_path winding="nonzero" color="{color}" transform="1 0 0 1 0 0">'
                + "".join(f'<{"lineto" if n else "moveto"} x="{x}" y="{y}"/>'
                          for n, (x, y) in enumerate(points)) + "<closepath/></fill_path>")

    def test_family_5(self):
        one = (self.at(72, 700, "Body 1 talo") + self.at(72, 712, "Body 2 talo ")
               + self.bar(72, 730, 216, 730.7) + self.at(72, 745, " Note 1 nira", 10))
        two = (self.at(72, 84, "After 1 ") + self.bar(72, 740, 523, 740.7)
               + self.at(72, 755, "Note 2 nira", 10))
        found = self.measure(5, {"ref_line": 2}, one, two)
        self.assertEqual((found["ref_page"], found["ref_y"], found["note_pages"],
                          found["note_y"], found["pages"]), (0, 712, [0, 1], [745, 755], 2))
        self.assertEqual(found["separators"], [[0, 730, 72, 144], [1, 740, 72, 451]])
        self.assertIn(["After1", 1, 84], found["lines"])
        # A heading in small capitals, which the PDF holds as capitals of two sizes.
        heading = self.at(72, 100, "9.") + self.at(114, 100, "H") + self.at(120, 100, "EAD ULM", 9.6)
        found = self.measure(5, {"ref_line": 2}, one, heading)
        self.assertIn(["Head", 1, 100], found["lines"])
        with self.assertRaisesRegex(ValueError, "no line of the note"):
            self.measure(5, {"ref_line": 2}, one.split("<fill_path")[0])

    def test_family_6(self):
        line = "".join(self.at(x, 100, c) for x, c in
                       ((72, "\u4e2d"), (81, "1"), (89, "\u6587"), (95, "\uff0c")))
        found = self.measure(6, {"mark": "\uff0c"}, line + self.at(72, 116, "\u6d4b\u8bd5 "))
        # Half an em of 12 pt is each glyph's advance here.
        self.assertEqual((found["han_latin"], found["latin_han"], found["gap"]),
                         ([3], [2], [3, 2, 0]))
        self.assertEqual((found["held"], found["chars"], found["end"], found["second"]),
                         (False, 4, 101, "\u6d4b\u8bd5"))

    def test_family_6_the_mark_that_is_held(self):
        """Twenty characters, a comma among them, then the mark: the last comma counts."""
        head = "\u4e2d" * 10 + "\uff0c" + "\u6587" * 9
        for first, second, held in ((head, "\uff0c\u6d4b", False), (head + "\uff0c", "\u6d4b", True),
                                    (head + "\uff0c\u6d4b", "\u8bd5", True),
                                    (head[:19], "\u6587\uff0c", False)):
            found = self.measure(6, {"mark": "\uff0c"},
                                 self.at(72, 100, first) + self.at(72, 116, second + " "))
            self.assertEqual((found["held"], found["chars"]), (held, len(first)), first)

    def test_family_7(self):
        found = self.measure(7, {}, self.at(72, 90, "Aline talo "),
                             self.at(90, 106, "Q.") + self.at(108, 106, "Bline veni")
                             + self.at(72, 118, "Next sola"))
        self.assertEqual((found["pages"], found["b_page"], found["b_y"], found["b_x"]),
                         (2, 1, 106, 108))
        self.assertEqual((found["a"], found["label"], found["next"]),
                         ([0, 90, 72], [1, 106, 90], [1, 118, 72]))
        with self.assertRaisesRegex(ValueError, "no line of B"):
            self.measure(7, {}, self.at(72, 90, "Aline talo"))

    def test_family_8(self):
        table = (self.bar(72, 80, 73, 120) + self.bar(171, 80, 172, 120)
                 + self.bar(72, 80, 172, 80.5) + self.bar(72, 119.5, 172, 120)
                 + self.at(78, 92, "r01", 9))
        page = (table + self.at(180, 90, "no no", 11) + self.at(72, 134, "no no no ", 11)
                + self.at(200, 134, "no", 11))
        params = {"series": "b", "obj": "table"}
        found = self.measure(8, params, page)
        self.assertEqual(found["objects"], [{"black": [72, 80, 172, 120],
                                             "black_border": [1, 0.5]}])
        self.assertEqual(found["cells"], [[["r01", 78, 92]]])
        self.assertEqual(found["lines"], [[[90, 180, 207.5], [134, 72, 116, 200, 211]]])
        self.assertEqual((found["beside_left"], found["beside_right"], found["first_right"]),
                         (False, True, [90, 180, 207.5]))
        # The parity is that of the table's page.
        params = {"series": "a", "parity": "even"}
        self.assertEqual([self.measure(8, params, *pages)["parity"] for pages in
                          ((page,), (self.at(72, 90, "no", 11), page))], [1, 0])
        with self.assertRaisesRegex(ValueError, "no picture on"):
            self.measure(8, {"series": "b", "obj": "picture"}, page)

    def test_family_8_the_gap_that_parts_a_line(self):
        # 1.2 em, but 8 pt at least: a line with a narrower gap is one part.
        table = self.bar(72, 80, 172, 120)
        for size, limit in ((6, 8), (11, 13.2), (22, 26.4)):
            for gap, parted in ((limit - 0.1, False), (limit + 0.1, True)):
                with self.subTest(size=size, gap=gap):
                    end = 72 + size
                    found = self.measure(8, {"series": "a", "size": size}, table
                                         + self.at(72, 160, "no", size)
                                         + self.at(end + gap, 160, "no", size))
                    middle = [end, round(end + gap, 2)] if parted else []
                    self.assertEqual(found["lines"],
                                     [[[160, 72, *middle, round(end + gap + size, 2)]]])

    def test_family_8_lines_and_colours(self):
        params = {"series": "b", "obj": "table"}
        table = self.bar(172, 80, 272, 120)
        # Lines above and below the object are not beside it, on whichever side they are.
        around = self.at(300, 79, "no", 11) + self.at(72, 121, "no", 11)
        found = self.measure(8, params, table + around)
        self.assertEqual((found["beside_left"], found["beside_right"]), (False, False))
        found = self.measure(8, params, table + around + self.at(72, 100, "no", 11))
        self.assertEqual((found["beside_left"], found["beside_right"], found["first_left"]),
                         (True, False, [100, 72, 83]))
        # Glyphs up to half a point apart in height are one line.
        for apart, count in ((0.4, 1), (0.6, 2)):
            found = self.measure(8, params, table + self.at(72, 100, "no", 11)
                                 + self.at(300, 100 + apart, "no", 11))
            self.assertEqual(len(found["lines"][0]), count, apart)
        # The second table's borders are red.
        found = self.measure(8, {"series": "d"}, table + self.bar(300, 90, 400, 130, "1 0 0")
                             + self.at(72, 140, "no", 11))
        self.assertEqual({k: v for k, v in found["objects"][0].items() if "_" not in k},
                         {"black": [172, 80, 272, 120], "red": [300, 90, 400, 130]})


    def test_family_9(self):
        lines = [self.at(72, 100, "1 Hxgp"), self.at(72, 113.5, "2 Hxgp"),
                 self.at(72, 127, "3 Hxgp ")]
        found = {"y": [[100, 113.5, 127]], "font": "LiberationSans", "size": 12}
        self.assertEqual(self.measure(9, {"lines": 3}, "".join(lines)), found)
        # A line broken in two, one that is missing, one too many; and one that the next page has.
        for wrong in ([*lines, self.at(72, 140, "gp")], lines[:2], [lines[0], *lines[2:]],
                      [*lines, self.at(72, 140, "4 Hxgp")]):
            with self.assertRaisesRegex(ValueError, "the lines are not 1 to 3, each once"):
                self.measure(9, {"lines": 3}, "".join(wrong))
        self.assertEqual(self.measure(9, {"lines": 3}, "".join(lines[:2]), lines[2])["y"],
                         [[100, 113.5], [127]])
        self.assertEqual(self.measure(9, {"sample": "Hxgp"}, self.at(72, 100, "Hxgp"))["y"],
                         [[100]])


class Families(unittest.TestCase):
    def test_every_family_of_the_folder_is_one_the_command_takes(self):
        folder = sweep.ROOT / "tools" / "word-sweep"
        self.assertEqual({path.stem for path in folder.glob("family*.py")},
                         {f"family{number}" for number in run.FAMILIES})

    def test_every_family_writes_documents_word_can_read(self):
        for number in run.FAMILIES:
            with self.subTest(family=number):
                module = run.family(number)
                self.assertEqual(module.NUMBER, number)
                groups = module.groups()
                items = [i for group in sweep.place_cache(number, groups).values()
                         for i in group]
                self.assertGreater(len(items), 100 if number == 9 else 500)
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


class CommittedTables(unittest.TestCase):
    """The tables of tests/corpus/word-sweep: whole, of the cases the families write today."""

    # Word has not rendered family 9 yet: it has no table and no row in SOURCES.md.
    FAMILIES = tuple(number for number in run.FAMILIES if number != 9)
    FOLDER = Path(__file__).resolve().parents[1] / "corpus" / "word-sweep"
    # The rows of SOURCES.md: table, question, cases, held out, SHA-256 of the table and of the
    # list of the family's documents.
    ROW = re.compile(r"^\| `S(\d)\.json` \| [^|]+ \| (\d+) \| (\d+) \| (\w{64}) \| (\w{64}) \|$",
                     re.MULTILINE)

    def recorded(self):
        text = (self.FOLDER.parent / "SOURCES.md").read_text("utf-8")
        rows = {int(number): row for number, *row in self.ROW.findall(text)}
        self.assertEqual(list(rows), list(self.FAMILIES))
        return rows

    def tables(self):
        for number in self.FAMILIES:
            text = (self.FOLDER / f"S{number}.json").read_text("utf-8")
            yield number, text, json.loads(text)

    def test_there_is_a_table_for_each_family_and_nothing_else(self):
        self.assertEqual({path.name for path in self.FOLDER.iterdir()},
                         {f"S{number}.json" for number in self.FAMILIES})

    def test_a_table_is_of_one_word_and_of_every_document(self):
        for number, text, table in self.tables():
            self.assertEqual(table["family"], number)
            self.assertEqual(table["word_builds"], ["16.0.17932"], number)
            self.assertEqual(table["missing_documents"], [], number)
            self.assertTrue(text == run.table_text(table), number)

    def test_sources_md_has_the_counts_and_the_sha_256_of_every_table(self):
        # Only the holder of the PDFs can read the tables again, so nothing else would tell a
        # damaged number.
        recorded = self.recorded()
        for number, text, table in self.tables():
            held_out = sum(row["held_out"] for row in table["cases"].values())
            self.assertEqual(
                recorded[number][:3],
                [str(len(table["cases"])), str(held_out),
                 hashlib.sha256(text.encode()).hexdigest()], number)

    def test_the_documents_word_rendered_are_those_the_family_writes(self):
        # A change of what a case writes, its markup or its place in a document, asks for new
        # documents, Word's PDFs of them and a new table.
        recorded = self.recorded()
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(run.write(Path(folder), list(self.FAMILIES)), 0)
            for number in self.FAMILIES:
                listed = "".join(
                    f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                    for path in sorted(Path(folder).glob(f"S{number}-*.docx"),
                                       key=lambda path: path.name))
                self.assertEqual(hashlib.sha256(listed.encode()).hexdigest(),
                                 recorded[number][3], number)

    def test_the_cases_are_those_the_family_writes(self):
        for number, _, table in self.tables():
            placed = sweep.place_cache(number, run.family(number).groups())
            written = {item.label: [item.group, item.held_out, dict(item.case.params)]
                       for items in placed.values() for item in items}
            self.assertEqual(
                {label: [row["group"], row["held_out"], row["params"]]
                 for label, row in table["cases"].items()},
                json.loads(json.dumps(written)))

    def test_every_case_has_numbers_and_only_the_held_out_ones_hide_them(self):
        for number, _, table in self.tables():
            self.assertEqual(set(table), {"cases", "family", "missing_documents", "word_builds"},
                             number)
            for label, row in table["cases"].items():
                self.assertGreaterEqual(row["copies"], 2, label)
                answer = "copies_differ" if "copies_differ" in row else "measured"
                self.assertEqual(set(row), {"copies", "group", "held_out", "params", answer}, label)
                if row["held_out"]:
                    hidden = "held out" if answer == "measured" else True
                    self.assertIs(type(row[answer]), type(hidden), label)
                    self.assertEqual(row[answer], hidden, label)
                elif answer == "measured":
                    self.assertTrue(row[answer] and isinstance(row[answer], dict), label)
                else:
                    self.assertEqual(len(row[answer]), row["copies"], label)
                    self.assertTrue(all(row[answer].values()), label)

    def test_family_2_gives_the_known_height_of_a_line(self):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(run.check(self.FOLDER), 0)
        self.assertIn("502 of 502 cases shown agree", out.getvalue())


if __name__ == "__main__":
    unittest.main()
