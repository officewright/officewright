"""Checks scripts/make-rule-docs.py and the documents it committed to tests/corpus/word-rules/.

The documents' markup is checked against the ECMA-376 schemas by hand (see the script's
pull request); these tests keep the committed files, the generator and SOURCES.md in step
and check the package structure that Word needs to open a file at all.
"""

import dataclasses
import hashlib
import importlib.util
import json
import math
import re
import shutil
import struct
import sys
import tempfile
import unicodedata
import unittest
import uuid
import zipfile
import zlib
from pathlib import Path
from unittest import mock
from xml.etree import ElementTree

SCRIPTS = Path(__file__).resolve().parents[2] / "scripts"
CARLITO = Path(__file__).resolve().parents[2] / "tests/fonts/carlito/Carlito-Regular.ttf"
W = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
W14 = "{http://schemas.microsoft.com/office/word/2010/wordml}"
CT = "{http://schemas.openxmlformats.org/package/2006/content-types}"
PR = "{http://schemas.openxmlformats.org/package/2006/relationships}"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


rules = load("make-rule-docs")
# Building them takes a tenth of a second, which every test would spend again; they are frozen.
DOCUMENTS = tuple(rules.documents())


def part(parts, name):
    return ElementTree.fromstring(dict(parts)[name])


def note_parts(parts):
    """The names of a document's footnotes and endnotes parts, if it has them."""
    return [name for name, _ in parts if name in ("word/footnotes.xml", "word/endnotes.xml")]


def carlito_width(text, size=11, font=CARLITO):
    """The width in points of text in Carlito, Calibri's metric twin, or in the TrueType
    font, at size points: the advances of hmtx for the glyphs that its (3, 1) cmap, of
    format 4, maps the text to."""
    data = font.read_bytes()
    (count,) = struct.unpack(">H", data[4:6])
    tables = {}
    for i in range(count):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        tables[tag] = data[offset : offset + length]
    (units,) = struct.unpack(">H", tables[b"head"][18:20])
    (metrics,) = struct.unpack(">H", tables[b"hhea"][34:36])
    cmap = tables[b"cmap"]
    (subtables,) = struct.unpack(">H", cmap[2:4])
    for i in range(subtables):
        platform, encoding, offset = struct.unpack(">HHI", cmap[4 + 8 * i : 12 + 8 * i])
        if (platform, encoding) == (3, 1):
            sub = cmap[offset:]
    assert struct.unpack(">H", sub[0:2]) == (4,)
    segments = struct.unpack(">H", sub[6:8])[0] // 2
    ends = struct.unpack(f">{segments}H", sub[14 : 14 + 2 * segments])
    at = 16 + 2 * segments
    starts = struct.unpack(f">{segments}H", sub[at : at + 2 * segments])
    deltas = struct.unpack(f">{segments}h", sub[at + 2 * segments : at + 4 * segments])
    ranges_at = at + 4 * segments
    ranges = struct.unpack(f">{segments}H", sub[ranges_at : ranges_at + 2 * segments])

    def glyph(code):
        for k in range(segments):
            if starts[k] <= code <= ends[k]:
                if ranges[k] == 0:
                    return (code + deltas[k]) & 0xFFFF
                place = ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k])
                (found,) = struct.unpack(">H", sub[place : place + 2])
                return (found + deltas[k]) & 0xFFFF if found else 0
        return 0

    total = 0
    for character in text:
        index = min(glyph(ord(character)), metrics - 1)
        total += struct.unpack(">H", tables[b"hmtx"][4 * index : 4 * index + 2])[0]
    return total * size / units


def carlito_line_height(size):
    """The height in points of a single line of Carlito at size points, as Word sets one:
    the ascent and descent of the OS/2 table's Windows metrics (Calibri's are the same)."""
    data = CARLITO.read_bytes()
    (count,) = struct.unpack(">H", data[4:6])
    tables = {}
    for i in range(count):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        tables[tag] = data[offset : offset + length]
    (units,) = struct.unpack(">H", tables[b"head"][18:20])
    ascent, descent = struct.unpack(">HH", tables[b"OS/2"][74:78])
    return (ascent + descent) * size / units


class CommittedDocuments(unittest.TestCase):
    def test_match_the_generator_and_sources(self):
        self.assertEqual(rules.check(DOCUMENTS), [])


class Check(unittest.TestCase):
    """check() itself: it must notice every way the committed files can drift."""

    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.temp)
        self.out = self.temp / "word-rules"
        shutil.copytree(rules.OUT_DIR, self.out)
        self.sources = self.temp / "SOURCES.md"
        shutil.copyfile(rules.SOURCES, self.sources)
        for name, value in (("OUT_DIR", self.out), ("SOURCES", self.sources)):
            original = getattr(rules, name)
            setattr(rules, name, value)
            self.addCleanup(setattr, rules, name, original)
        self.docs = DOCUMENTS

    def sources_row(self, name: str) -> str:
        return next(line for line in self.sources.read_text(encoding="utf-8").splitlines()
                    if line.startswith(f"| word-rules/{name} |"))

    def replace_row(self, row: str, new: str) -> int:
        """Replaces the row in SOURCES.md; returns the number of its line, counted from 1."""
        lines = self.sources.read_text(encoding="utf-8").splitlines()
        number = lines.index(row) + 1
        self.sources.write_text(
            self.sources.read_text(encoding="utf-8").replace(row, new), "utf-8"
        )
        return number

    def test_clean_copy_passes(self):
        self.assertEqual(rules.check(self.docs), [])

    def test_changed_part_is_reported(self):
        path = self.out / "E-line-exact.docx"
        parts = rules.stored_parts(path)
        with zipfile.ZipFile(path, "w") as archive:
            for name, data in parts:
                if name == "word/document.xml":
                    data = data.replace(b"exact 8 pt", b"exact 9 pt")
                archive.writestr(name, data)
        self.assertEqual(
            rules.check(self.docs),
            ["tests/corpus/word-rules/E-line-exact.docx differs from what this script writes"],
        )

    def test_other_zip_bytes_with_the_same_parts_are_reported(self):
        # The bytes are what Word renders and what corpus-import.py checks by hash.
        path = self.out / "E-line-exact.docx"
        parts = rules.stored_parts(path)
        with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as archive:
            for name, data in parts:
                info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                info.external_attr = 0o644 << 16
                archive.writestr(info, data)
            archive.comment = b"rezipped"
        self.assertEqual(
            rules.check(self.docs),
            [
                "tests/corpus/word-rules/E-line-exact.docx has the parts this script writes "
                "in other ZIP bytes"
            ],
        )

    def test_missing_and_unknown_files_are_reported(self):
        (self.out / "E-line-exact.docx").unlink()
        (self.out / "stray.docx").write_bytes(b"")
        self.assertEqual(
            rules.check(self.docs),
            [
                "tests/corpus/word-rules/stray.docx is not written by this script",
                "tests/corpus/word-rules/E-line-exact.docx is missing",
            ],
        )

    def test_a_sources_row_outside_the_table_is_reported(self):
        text = self.sources.read_text(encoding="utf-8")
        row = "| word-rules/E-line-exact.docx |"
        # A blank line before the row ends the table there.
        self.sources.write_text(text.replace(row, "\n" + row), "utf-8")
        self.assertEqual(
            rules.check(self.docs),
            ["the word-rules rows of tests/corpus/SOURCES.md are not one block of its table"],
        )
        # Nor may the block begin anywhere but right under the table's header.
        first = next(line for line in text.splitlines() if line.startswith("| word-rules/"))
        self.sources.write_text(text.replace(first, "Some text\n" + first), "utf-8")
        self.assertEqual(
            rules.check(self.docs),
            ["the word-rules rows of tests/corpus/SOURCES.md are not one block of its table"],
        )
        # A row text further in a line is no row.
        self.sources.write_text(text.replace(row, "| note " + row), "utf-8")
        self.assertEqual(
            rules.check(self.docs),
            ["tests/corpus/SOURCES.md has no row for word-rules/E-line-exact.docx"],
        )

    def test_missing_sources_row_is_reported(self):
        text = self.sources.read_text(encoding="utf-8")
        self.sources.write_text(text.replace("| word-rules/E-line-exact.docx |", "|"), "utf-8")
        self.assertEqual(
            rules.check(self.docs),
            ["tests/corpus/SOURCES.md has no row for word-rules/E-line-exact.docx"],
        )

    def test_a_stale_sources_row_is_reported(self):
        # The description of a document changed in the script, its row in SOURCES.md did not.
        row = self.sources_row("E-line-exact.docx")
        self.assertTrue(row.endswith(" |"))
        stale = row[:-2] + " (an older description) |"
        number = self.replace_row(row, stale)
        self.assertEqual(
            rules.check(self.docs),
            [f"line {number} of tests/corpus/SOURCES.md, a row of word-rules/E-line-exact.docx, "
             "is not the one --list prints"],
        )

    def test_a_document_listed_twice_is_reported(self):
        # As a merge that keeps both sides of SOURCES.md can leave it, also with the row
        # repeated exactly.
        row = self.sources_row("E-line-exact.docx")
        number = self.replace_row(row, row + "\n" + row)
        self.assertEqual(
            rules.check(self.docs),
            ["tests/corpus/SOURCES.md lists word-rules/E-line-exact.docx 2 times "
             f"(lines {number}, {number + 1})"],
        )

    def test_a_stale_copy_beside_the_right_row_is_reported(self):
        # Before the right row or after it.
        row = self.sources_row("E-line-exact.docx")
        stale = row[:-2] + " (an older description) |"
        for pair, stale_line in ((stale + "\n" + row, 0), (row + "\n" + stale, 1)):
            with self.subTest(stale_line=stale_line):
                text = self.sources.read_text(encoding="utf-8")
                number = self.replace_row(row, pair)
                self.assertEqual(
                    rules.check(self.docs),
                    [f"line {number + stale_line} of tests/corpus/SOURCES.md, a row of "
                     "word-rules/E-line-exact.docx, is not the one --list prints",
                     "tests/corpus/SOURCES.md lists word-rules/E-line-exact.docx 2 times "
                     f"(lines {number}, {number + 1})"],
                )
                self.sources.write_text(text, "utf-8")

    def test_a_second_row_in_another_form_is_reported(self):
        # A row whose first cell names the document in another spelling, next to the right
        # one: without the space, padded, with the path from the repository's root, as code.
        row = self.sources_row("E-line-exact.docx")
        rest = row.removeprefix("| word-rules/E-line-exact.docx |")
        for first in ("|word-rules/E-line-exact.docx |", "|  word-rules/E-line-exact.docx  |",
                      "| tests/corpus/word-rules/E-line-exact.docx |",
                      "| `word-rules/E-line-exact.docx` |"):
            with self.subTest(first=first):
                text = self.sources.read_text(encoding="utf-8")
                number = self.replace_row(row, row + "\n" + first + rest)
                self.assertEqual(
                    rules.check(self.docs),
                    [f"line {number + 1} of tests/corpus/SOURCES.md, a row of "
                     "word-rules/E-line-exact.docx, is not the one --list prints",
                     "tests/corpus/SOURCES.md lists word-rules/E-line-exact.docx 2 times "
                     f"(lines {number}, {number + 1})"],
                )
                self.sources.write_text(text, "utf-8")

    def test_a_row_for_no_document_is_reported(self):
        row = self.sources_row("E-line-exact.docx")
        gone = row.replace("E-line-exact.docx", "E-gone.docx")
        number = self.replace_row(row, row + "\n" + gone)
        self.assertEqual(
            rules.check(self.docs),
            ["tests/corpus/SOURCES.md has a row for word-rules/E-gone.docx, which this script "
             f"does not write (line {number + 1})"],
        )


class Packages(unittest.TestCase):
    def setUp(self):
        self.docs = DOCUMENTS

    def test_names_are_unique(self):
        names = [doc.name for doc in self.docs]
        self.assertEqual(len(names), len(set(names)))

    def test_bytes_do_not_depend_on_the_run(self):
        for doc in self.docs:
            self.assertEqual(rules.package(doc), rules.package(doc), doc.name)

    def test_markup_that_is_not_well_formed_is_refused(self):
        doc = DOCUMENTS[0]
        other = f'xmlns:v="{W[1:-1]}"'
        for markup in ("<w:p>", "<w:p w:a='1' w:a='2'/>", f"<w:p {other} w:a='1' v:a='2'/>",
                       "<nowhere:p/>", "&nbsp;"):
            with self.subTest(markup), self.assertRaisesRegex(
                ValueError, r"word/document\.xml is not well-formed XML"
            ):
                rules.parts(dataclasses.replace(doc, body=doc.body + markup))

    def test_entries_are_stored_with_a_fixed_date(self):
        for doc in self.docs:
            with zipfile.ZipFile(rules.OUT_DIR / f"{doc.name}.docx") as archive:
                for info in archive.infolist():
                    self.assertEqual(info.compress_type, zipfile.ZIP_STORED, info.filename)
                    self.assertEqual(info.date_time, (1980, 1, 1, 0, 0, 0), info.filename)

    def test_every_part_is_typed_and_every_relationship_resolves(self):
        for doc in self.docs:
            parts = rules.parts(doc)
            names = {name for name, _ in parts}
            types = part(parts, "[Content_Types].xml")
            overrides = {e.get("PartName") for e in types.iter(f"{CT}Override")}
            defaults = {e.get("Extension") for e in types.iter(f"{CT}Default")}
            for name in names - {"[Content_Types].xml"}:
                typed = f"/{name}" in overrides or name.rsplit(".", 1)[-1] in defaults
                self.assertTrue(typed, f"{doc.name}: {name} has no content type")
            for override in overrides:
                self.assertIn(override[1:], names, f"{doc.name}: {override} does not exist")
            for rels, base in (("_rels/.rels", ""), ("word/_rels/document.xml.rels", "word/")):
                for rel in part(parts, rels).iter(f"{PR}Relationship"):
                    self.assertIn(base + rel.get("Target"), names, f"{doc.name}: {rels}")

    def test_header_and_footer_parts_are_typed_and_referenced_by_their_kind(self):
        # ECMA-376 §17.10.1 and §17.10.4: a w:headerReference names a header part through a
        # header relationship, with the header content type and a w:hdr root; likewise for
        # footers. The Default for .xml would type such a part as plain XML.
        R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
        relationship = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/"
        content = "application/vnd.openxmlformats-officedocument.wordprocessingml."
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            types = ElementTree.fromstring(parts["[Content_Types].xml"])
            overrides = {e.get("PartName"): e.get("ContentType")
                         for e in types.iter(f"{CT}Override")}
            rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
            by_id = {r.get("Id"): r for r in rels.iter(f"{PR}Relationship")}
            body = ElementTree.fromstring(parts["word/document.xml"])
            referenced = set()
            for kind, root in (("header", "hdr"), ("footer", "ftr")):
                for reference in body.iter(f"{W}{kind}Reference"):
                    rel = by_id.get(reference.get(f"{R}id"))
                    self.assertIsNotNone(rel, doc.name)
                    self.assertEqual(rel.get("Type"), relationship + kind, doc.name)
                    name = "word/" + rel.get("Target")
                    self.assertEqual(overrides.get("/" + name), f"{content}{kind}+xml", name)
                    self.assertEqual(ElementTree.fromstring(parts[name]).tag, f"{W}{root}", name)
                    referenced.add(rel.get("Id"))
            # No header or footer part that nothing references.
            for rel in by_id.values():
                if rel.get("Type") in (relationship + "header", relationship + "footer"):
                    self.assertIn(rel.get("Id"), referenced, doc.name)

    def test_font_table_lists_every_font_the_document_names(self):
        for doc in self.docs:
            parts = rules.parts(doc)
            table = {f.get(f"{W}name") for f in part(parts, "word/fontTable.xml")}
            named = set()
            for name in ("word/document.xml", "word/styles.xml", *note_parts(parts)):
                for fonts in part(parts, name).iter(f"{W}rFonts"):
                    for attribute, value in fonts.attrib.items():
                        # w:hint names a slot, not a font.
                        if attribute == f"{W}hint":
                            continue
                        # A theme attribute names the theme's font for its slot (CT_Fonts
                        # spells the complex script one w:cstheme), or none, which the East
                        # Asian slot has.
                        if attribute in (f"{W}asciiTheme", f"{W}hAnsiTheme",
                                         f"{W}eastAsiaTheme", f"{W}cstheme"):
                            value = rules.THEME_FONTS[rules.THEME_SLOTS[value]]
                            if not value:
                                continue
                        named.add(value)
            # The documents of missing fonts leave the fonts out whose cases say so.
            left_out = {name for name, entry in doc.font_entries if entry is None}
            self.assertEqual(bool(left_out), doc.name.startswith("E-missing-fonts"), doc.name)
            self.assertEqual(table, named - left_out, doc.name)

    def test_compatibility_settings_match_the_name(self):
        for doc in self.docs:
            compat = part(rules.parts(doc), "word/settings.xml").find(f"{W}compat")
            modes = [
                int(s.get(f"{W}val"))
                for s in compat.iter(f"{W}compatSetting")
                if s.get(f"{W}name") == "compatibilityMode"
            ]
            if doc.name.endswith("-12"):
                self.assertEqual(modes, [], doc.name)
            elif doc.name.endswith("-14"):
                self.assertEqual(modes, [14], doc.name)
            elif doc.name.endswith("-11"):
                self.assertEqual(modes, [11], doc.name)
            else:
                self.assertEqual(modes, [15], doc.name)
            # The settings Word writes only into documents in mode 15.
            others = {
                s.get(f"{W}name")
                for s in compat.iter(f"{W}compatSetting")
                if s.get(f"{W}name") != "compatibilityMode"
            }
            # E-table-style-override-off-11pt-14 writes one in mode 14, as another application
            # might (#532).
            self.assertEqual(bool(others),
                             modes == [15] or doc.name == "E-table-style-override-off-11pt-14",
                             doc.name)
            flags = {
                child.tag.replace(W, "") for child in compat if child.tag != f"{W}compatSetting"
            }
            expected = {
                "E-autospacing-nohtml": {"doNotUseHTMLParagraphAutoSpacing"},
                "E-tab-hanging-noindenttab": {"doNotUseIndentAsNumberingTabStop"},
                "E-tab-hanging-noindenttab-14": {"doNotUseIndentAsNumberingTabStop"},
                "E-underline-trailspace": {"ulTrailSpace"},
                "E-underline-trailspace-margin": {"ulTrailSpace"},
                "E-table-autofit-constrained-14": {"doNotAutofitConstrainedTables"},
                "E-table-autofit-grow-14": {"growAutofit"},
                "E-table-autofit-beside-constrained-14": {"doNotAutofitConstrainedTables"},
                "E-table-autofit-grow-15": {"growAutofit"},
                "E-underline-trailspace-indent": {"ulTrailSpace"},
                "E-whitespace-compat": {"doNotUseIndentAsNumberingTabStop"},
                "E-object-line-height-noleading": {"noLeading"},
                "E-object-line-height-noleading-14": {"noLeading"},
                "E-line-multiple-picture-noleading-14": {"noLeading"},
                "E-columns-fill-nobalance": {"noColumnBalance"},
                "E-columns-fill-nobalance-14": {"noColumnBalance"},
            }.get(doc.name, set())
            self.assertEqual(flags, expected, doc.name)
            # The documents about a setting name its value; every other document in mode 15
            # turns each of the four on, as Word does in a new document.
            named = {
                "E-opentype-on": ("enableOpenTypeFeatures", ["1"]),
                "E-opentype-off": ("enableOpenTypeFeatures", ["0"]),
                "E-opentype-none": ("enableOpenTypeFeatures", []),
                "E-opentype-12": ("enableOpenTypeFeatures", []),
                "E-table-style-header-rows-on": ("differentiateMultirowTableHeaders", ["1"]),
                "E-table-style-header-rows-off": ("differentiateMultirowTableHeaders", ["0"]),
                "E-table-style-header-rows-3-on": ("differentiateMultirowTableHeaders", ["1"]),
                "E-table-style-header-rows-3-off": ("differentiateMultirowTableHeaders", ["0"]),
            }
            for name in ("E-table-style-override-off-11pt", "E-table-style-override-off-12pt",
                         "E-table-style-override-off-11pt-14"):
                named[name] = ("overrideTableStyleFontSizeAndJustification", ["0"])
            for size in (11, 12, 13):
                named[f"E-table-style-size-{size}pt"] = (
                    "overrideTableStyleFontSizeAndJustification", ["1"])
                named[f"E-table-style-size-{size}pt-none"] = (
                    "overrideTableStyleFontSizeAndJustification", [])
                named[f"E-table-style-size-{size}pt-14"] = (
                    "overrideTableStyleFontSizeAndJustification", [])
            for setting in ("overrideTableStyleFontSizeAndJustification",
                            "enableOpenTypeFeatures", "doNotFlipMirrorIndents",
                            "differentiateMultirowTableHeaders"):
                values = [
                    s.get(f"{W}val")
                    for s in compat.iter(f"{W}compatSetting")
                    if s.get(f"{W}name") == setting
                ]
                expected = ["1"] if modes == [15] else []
                if doc.name in named and named[doc.name][0] == setting:
                    expected = named[doc.name][1]
                # E-whitespace-compat writes each with a space around it (#243).
                if doc.name == "E-whitespace-compat":
                    expected = [" 1 "]
                self.assertEqual(values, expected, f"{doc.name}: {setting}")

    def test_lists_only_use_defined_numbering(self):
        for doc in self.docs:
            parts = rules.parts(doc)
            # Instance 0 takes a paragraph out of a list; it never names one (ECMA-376
            # §17.9.18).
            used = {
                n.get(f"{W}val")
                for name in ("word/document.xml", "word/styles.xml")
                for n in part(parts, name).iter(f"{W}numId")
            } - {"0"}
            if not used:
                continue
            numbering = part(parts, "word/numbering.xml")
            defined = {n.get(f"{W}numId") for n in numbering.iter(f"{W}num")}
            self.assertLessEqual(used, defined, doc.name)

    def test_styles_named_are_defined(self):
        # Word falls back to Normal for a style it does not find, so a mistyped name would
        # only show in the render. The documents about how Word matches style ids (#40) name
        # ids in another case and a style's name, and a style of no type of the schema, on
        # purpose: only those values are left out here (BatchFourteenStyles checks them).
        odd_names = {"E-style-id-case": {"mixedcase", "MIXEDCASE", "linkedchar"},
                     "E-style-id-missing": {"NoIdStyle", "No Id Style"}}
        odd_types = {"E-style-type-unknown": {"UnknownType"}}
        for doc in self.docs:
            odd = odd_names.get(doc.name, set())
            untyped = odd_types.get(doc.name, set())
            parts = rules.parts(doc)
            styles = part(parts, "word/styles.xml")
            defined = {s.get(f"{W}styleId") for s in styles.iter(f"{W}style")}
            # A list level names a paragraph style too (w:pStyle), and a definition a
            # numbering style (w:numStyleLink, w:styleLink).
            roots = [part(parts, "word/document.xml"), styles]
            if any(name == "word/numbering.xml" for name, _ in parts):
                roots.append(part(parts, "word/numbering.xml"))
            roots += [part(parts, name) for name in note_parts(parts)]
            named = {
                n.get(f"{W}val")
                for root in roots
                for tag in ("pStyle", "rStyle", "basedOn", "numStyleLink", "styleLink", "tblStyle")
                for n in root.iter(f"{W}{tag}")
            }
            self.assertLessEqual(named - odd, defined, doc.name)
            # The odd values are named and match no id as written.
            self.assertLessEqual(odd, named - defined, doc.name)
            # And of the right type: a paragraph or a list level names a paragraph style, a
            # run or a paragraph mark a character style, and a style is based on its own type.
            kind = {s.get(f"{W}styleId"): s.get(f"{W}type") for s in styles.iter(f"{W}style")}
            self.assertLessEqual(untyped, {i for i, k in kind.items() if k == "unknown"},
                                 doc.name)
            for root in roots:
                for tag, expected in (
                    ("pStyle", "paragraph"), ("rStyle", "character"), ("tblStyle", "table")
                ):
                    for n in root.iter(f"{W}{tag}"):
                        if n.get(f"{W}val") in odd | untyped:
                            continue
                        self.assertEqual(kind[n.get(f"{W}val")], expected, doc.name)
            for style in styles.iter(f"{W}style"):
                base = style.find(f"{W}basedOn")
                if base is not None and base.get(f"{W}val") not in odd:
                    self.assertEqual(kind[base.get(f"{W}val")], style.get(f"{W}type"), doc.name)

    def test_refuses_a_colour_mapping_value_that_is_not_a_theme_colour(self):
        doc = next(doc for doc in self.docs if doc.color_mapping)
        # A value that is no colour, and one that is the name of a mapping attribute.
        for value in ("accent7", "t1"):
            mistyped = dataclasses.replace(doc, color_mapping=(("t2", value),))
            with self.assertRaisesRegex(ValueError, f"{value} is not a theme colour"):
                rules.settings_xml(mistyped)

    def test_paragraph_properties_lists_and_styles_follow_the_schema_order(self):
        # Like CT_RPr, these are sequences (ECMA-376 Part 1: CT_PPr 17.3.1.26, CT_NumPr
        # 17.9.18, CT_Lvl 17.9.6, CT_Style 17.7.4.17); an element the list does not name
        # fails too.
        orders = {
            "pPr": [
                "pStyle", "keepNext", "keepLines", "pageBreakBefore", "framePr",
                "widowControl", "numPr", "suppressLineNumbers", "pBdr", "shd", "tabs",
                "suppressAutoHyphens", "kinsoku", "wordWrap", "overflowPunct",
                "topLinePunct", "autoSpaceDE", "autoSpaceDN", "bidi", "adjustRightInd",
                "snapToGrid", "spacing", "ind", "contextualSpacing", "mirrorIndents",
                "suppressOverlap", "jc", "textDirection", "textAlignment",
                "textboxTightWrap", "outlineLvl", "divId", "cnfStyle", "rPr", "sectPr",
                "pPrChange",
            ],
            "numPr": ["ilvl", "numId", "numberingChange", "ins"],
            "lvl": [
                "start", "numFmt", "lvlRestart", "pStyle", "isLgl", "suff", "lvlText",
                "lvlPicBulletId", "legacy", "lvlJc", "pPr", "rPr",
            ],
            "style": [
                "name", "aliases", "basedOn", "next", "link", "autoRedefine", "hidden",
                "uiPriority", "semiHidden", "unhideWhenUsed", "qFormat", "locked",
                "personal", "personalCompose", "personalReply", "rsid", "pPr", "rPr",
                "tblPr", "trPr", "tcPr", "tblStylePr",
            ],
            # CT_TblPr 17.4.60 (with CT_TblPrBase), CT_TcPr 17.4.70, CT_TblStylePr 17.7.6.6.
            "tblPr": [
                "tblStyle", "tblpPr", "tblOverlap", "bidiVisual", "tblStyleRowBandSize",
                "tblStyleColBandSize", "tblW", "jc", "tblCellSpacing", "tblInd",
                "tblBorders", "shd", "tblLayout", "tblCellMar", "tblLook", "tblCaption",
                "tblDescription", "tblPrChange",
            ],
            "tcPr": [
                "cnfStyle", "tcW", "gridSpan", "hMerge", "vMerge", "tcBorders", "shd",
                "noWrap", "tcMar", "textDirection", "tcFitText", "vAlign", "hideMark",
            ],
            "tblStylePr": ["pPr", "rPr", "tblPr", "trPr", "tcPr"],
            # CT_TblBorders, CT_TcBorders, CT_TblCellMar and CT_TcMar; left and right are the
            # transitional names of start and end, in their places.
            "tblBorders": [
                "top", "start", "left", "bottom", "end", "right", "insideH", "insideV",
            ],
            "tcBorders": [
                "top", "start", "left", "bottom", "end", "right", "insideH", "insideV",
                "tl2br", "tr2bl",
            ],
            "tblCellMar": ["top", "start", "left", "bottom", "end", "right"],
            "tcMar": ["top", "start", "left", "bottom", "end", "right"],
            # CT_Tbl 17.4.38 and CT_Row 17.4.79.
            "tbl": ["bookmarkStart", "bookmarkEnd", "tblPr", "tblGrid", "tr"],
            "tr": ["tblPrEx", "trPr", "tc"],
            # CT_SectPr 17.6.17; the header and footer references come first, in any order.
            "sectPr": [
                "headerReference", "footnotePr", "endnotePr", "type", "pgSz", "pgMar",
                "paperSrc", "pgBorders", "lnNumType", "pgNumType", "cols", "formProt",
                "vAlign", "noEndnote", "titlePg", "textDirection", "bidi", "rtlGutter",
                "docGrid", "printerSettings", "sectPrChange",
            ],
            # A section's footnote and endnote properties, 17.11.11 and 17.11.5.
            "footnotePr": ["pos", "numFmt", "numStart", "numRestart"],
            "endnotePr": ["pos", "numFmt", "numStart", "numRestart"],
        }
        for doc in self.docs:
            parts = rules.parts(doc)
            for name, _ in parts:
                stories = ("word/document.xml", "word/styles.xml", "word/numbering.xml",
                           "word/footnotes.xml", "word/endnotes.xml")
                if name not in stories and not name.startswith(("word/header", "word/footer")):
                    continue
                root = part(parts, name)
                for kind, order in orders.items():
                    for element in root.iter(f"{W}{kind}"):
                        tags = [child.tag.replace(W, "") for child in element]
                        tags = ["headerReference" if t == "footerReference" else t for t in tags]
                        for tag in tags:
                            self.assertIn(tag, order, f"{doc.name}: {kind} {tags}")
                        places = [order.index(tag) for tag in tags]
                        self.assertEqual(places, sorted(places), f"{doc.name}: {tags}")
                        # Only a style's conditional formats, a section's header and footer
                        # references, a table's rows and a row's cells may come more than once.
                        repeated = {tag for tag in tags if tags.count(tag) > 1}
                        self.assertLessEqual(
                            repeated, {"tblStylePr", "headerReference", "tr", "tc"},
                            f"{doc.name}: {tags}"
                        )

    def test_properties_come_first_in_their_element(self):
        # w:pPr, w:rPr, w:tcPr and w:trPr are the first child of their paragraph, run, cell
        # or row (CT_P 17.3.1.22, CT_R 17.3.2.25, CT_Tc 17.4.66, CT_Row 17.4.79), after a
        # row's w:tblPrEx at most.
        for doc in self.docs:
            for name, _ in rules.parts(doc):
                if not name.startswith(("word/document.xml", "word/header", "word/footer",
                                        "word/footnotes", "word/endnotes")):
                    continue
                root = part(rules.parts(doc), name)
                for parent, props in (("p", "pPr"), ("r", "rPr"), ("tc", "tcPr"), ("tr", "trPr")):
                    for element in root.iter(f"{W}{parent}"):
                        tags = [c.tag.replace(W, "") for c in element if c.tag != f"{W}tblPrEx"]
                        if props in tags:
                            self.assertEqual(tags.index(props), 0, f"{doc.name}: {tags}")

    def test_run_properties_follow_the_schema_order(self):
        # CT_RPr is a sequence (ECMA-376 Part 1, 17.3.2.28); Word refuses a document whose
        # run properties are out of order.
        order = [
            "rStyle",
            "rFonts",
            "b",
            "bCs",
            "i",
            "iCs",
            "caps",
            "smallCaps",
            "strike",
            "dstrike",
            "outline",
            "shadow",
            "emboss",
            "imprint",
            "noProof",
            "snapToGrid",
            "vanish",
            "webHidden",
            "color",
            "spacing",
            "w",
            "kern",
            "position",
            "sz",
            "szCs",
            "highlight",
            "u",
            "effect",
            "bdr",
            "shd",
            "fitText",
            "vertAlign",
            "rtl",
            "cs",
            "em",
            "lang",
            "eastAsianLayout",
            "specVanish",
            "oMath",
        ]
        # Word 2010's run properties ([MS-DOCX] 2.6) follow every one of ECMA-376, in this
        # order.
        order += [
            f"{W14}{tag}"
            for tag in (
                "glow", "shadow", "reflection", "textOutline", "textFill", "scene3d",
                "props3d", "ligatures", "numForm", "numSpacing", "stylisticSets", "cntxtAlts",
            )
        ]
        for doc in self.docs:
            parts = rules.parts(doc)
            names = {name for name, _ in parts}
            stories = [n for n in sorted(names) if n.startswith(("word/header", "word/footer"))]
            for name in ["word/document.xml", "word/styles.xml", "word/numbering.xml"] + stories:
                if name not in names:
                    continue
                for properties in part(parts, name).iter(f"{W}rPr"):
                    tags = [child.tag.replace(W, "") for child in properties]
                    for tag in tags:
                        self.assertIn(tag, order, f"{doc.name}: {name} {tags}")
                    places = [order.index(tag) for tag in tags]
                    self.assertEqual(places, sorted(set(places)), f"{doc.name}: {tags}")

    def test_cases_have_the_formatting_their_labels_name(self):
        def paragraphs(name):
            """Per paragraph: its runs as (text, font, size in pt, toggles), and its breaks as
            (number of runs before the break, w:type of the break)."""
            doc = next(doc for doc in self.docs if doc.name == name)
            body = part(rules.parts(doc), "word/document.xml")
            for paragraph in body.iter(f"{W}p"):
                runs, breaks = [], []
                for r in paragraph.iter(f"{W}r"):
                    brk = r.find(f"{W}br")
                    if brk is not None and r.find(f"{W}t") is None:
                        breaks.append((len(runs), brk.get(f"{W}type")))
                        continue
                    props = r.find(f"{W}rPr")
                    fonts = props.find(f"{W}rFonts")
                    size = props.find(f"{W}sz")
                    toggles = {c.tag.replace(W, "") for c in props} - {"rFonts", "sz", "szCs"}
                    text = "\n".join(t.text or "" for t in r.iter(f"{W}t"))
                    runs.append(
                        (text, fonts.get(f"{W}ascii"), int(size.get(f"{W}val")) / 2, toggles)
                    )
                yield runs, breaks

        def label_of(text):
            match = re.match(r"(.+?) (\d+(?:\.\d+)?) pt[, ]", text)
            self.assertIsNotNone(match, text)
            return match.group(1), float(match.group(2))

        italic = list(paragraphs("E-italic-missing"))
        styles = {
            "regular": set(),
            "italic": {"i", "iCs"},
            "bold": {"b", "bCs"},
            "bold italic": {"b", "bCs", "i", "iCs"},
        }
        # Every planned case exactly once: a duplicate cannot stand in for a missing one.
        self.assertEqual(
            sorted((runs[0][1], runs[0][2], sorted(runs[0][3])) for runs, _ in italic),
            sorted(
                (font, size, sorted(toggles))
                for font in ("Noto Sans", "Liberation Sans")
                for size in (11, 20)
                for toggles in styles.values()
            ),
        )
        for runs, _ in italic:
            ((text, font, size, toggles),) = runs
            words = text.split(":")[0]
            self.assertEqual(label_of(text), (font, size), text)
            self.assertEqual("italic" in words, {"i", "iCs"} <= toggles, text)
            self.assertEqual("bold" in words, {"b", "bCs"} <= toggles, text)

        for mode in (12, 14, 15):
            name = f"E-smallcaps-{mode}"
            self.assertEqual(next(d for d in self.docs if d.name == name).mode, mode)
            cases = list(paragraphs(name))
            self.assertEqual(
                sorted((runs[1][1], runs[1][2], runs[1][0]) for runs, _ in cases),
                sorted(
                    (font, size, word)
                    for font in ("Liberation Sans", "Carlito", "Noto Sans")
                    for size in (9, 10.5, 11, 13, 21, 40, 72)
                    for word in ("hamburg", "HAMBURG", "Hamburg")
                ),
            )
            for runs, breaks in cases:
                (label, label_font, label_size, label_toggles), (word, font, size, toggles) = runs
                # One plain line break, between the label and the word.
                self.assertEqual(breaks, [(1, None)], label)
                self.assertEqual(label_toggles, set(), label)
                self.assertEqual(label_font, font, label)
                self.assertEqual(label_of(label), (font, size), label)
                kind = label.split(", ")[-1].rstrip(":")
                expected = {
                    "small caps": ("hamburg", {"smallCaps"}),
                    "capitals": ("HAMBURG", set()),
                    "mixed small caps": ("Hamburg", {"smallCaps"}),
                }[kind]
                self.assertEqual((word, toggles), expected, label)

        pages = list(paragraphs("E-line-fonts-truetype"))
        self.assertEqual(
            [runs[0][1:3] for runs, _ in pages],
            [
                (font, size)
                for font in ("Noto Sans", "Aptos", "Liberation Sans")
                for size in (11, 12)
            ],
        )
        for runs, _ in pages:
            ((text, font, size, _),) = runs
            self.assertEqual(len(text.split("\n")), 10, text)
            for line in text.split("\n"):
                self.assertEqual(label_of(line), (font, size), line)

    def test_paragraph_rule_cases_have_the_markup_their_labels_name(self):
        def val(element, tag):
            child = None if element is None else element.find(f"{W}{tag}")
            return None if child is None else child.get(f"{W}val")

        def load(name):
            """The document's styles by id, and per body paragraph its label without the
            case number, its w:pStyle and its w:pPr, checking the case numbers."""
            parts = rules.parts(next(doc for doc in self.docs if doc.name == name))
            styles = {
                style.get(f"{W}styleId"): style
                for style in part(parts, "word/styles.xml").iter(f"{W}style")
            }
            cases = []
            body = part(parts, "word/document.xml").find(f"{W}body")
            for n, paragraph in enumerate(body.findall(f"{W}p"), 1):
                text = "".join(t.text for t in paragraph.iter(f"{W}t"))
                prefix = f"Case {n:02d}: "
                self.assertTrue(text.startswith(prefix), text)
                p_pr = paragraph.find(f"{W}pPr")
                cases.append((text.removeprefix(prefix), val(p_pr, "pStyle"), p_pr))
            return parts, styles, cases

        # E-list-level-inherit: what each label says the style, the list definition and
        # the paragraph give.
        parts, styles, cases = load("E-list-level-inherit")
        numbering = part(parts, "word/numbering.xml")
        definition_of = {
            n.get(f"{W}numId"): val(n, "abstractNumId") for n in numbering.iter(f"{W}num")
        }
        self.assertEqual(len(cases), 8)
        for label, style, p_pr in cases:
            styled, *rest = label.split("; ")
            if style is None:
                self.assertEqual(styled, "no style", label)
            else:
                said = re.fullmatch(
                    r"the style gives (?:instance (\d+))?(?: and )?(?:level (\d+)|(no level))?",
                    styled,
                )
                self.assertIsNotNone(said, label)
                style_num_pr = styles[style].find(f"{W}pPr/{W}numPr")
                instance = val(style_num_pr, "numId")
                if said.group(1):
                    self.assertEqual(instance, said.group(1), label)
                if said.group(2) or said.group(3):
                    self.assertEqual(val(style_num_pr, "ilvl"), said.group(2), label)
            direct = ""
            for clause in rest:
                linked = re.fullmatch(r"level (\d+) names the style", clause)
                if linked:
                    definition = numbering.find(
                        f"{W}abstractNum[@{W}abstractNumId='{definition_of[instance]}']"
                    )
                    # That level names the style, and no other level does.
                    naming = [
                        level.get(f"{W}ilvl")
                        for level in definition.findall(f"{W}lvl")
                        if val(level, "pStyle") == style
                    ]
                    self.assertEqual(naming, [linked.group(1)], label)
                    # Nor does a level of any other definition.
                    elsewhere = [
                        number.get(f"{W}abstractNumId")
                        for number in numbering.findall(f"{W}abstractNum")
                        if number is not definition
                        and any(
                            val(level, "pStyle") == style
                            for level in number.findall(f"{W}lvl")
                        )
                    ]
                    self.assertEqual(elsewhere, [], label)
                else:
                    direct += clause
            said = dict(re.findall(r"direct (numId|ilvl) (\d+)", direct))
            for tag in ("numId", "ilvl"):
                self.assertEqual(val(p_pr.find(f"{W}numPr"), tag), said.get(tag), label)
        # Instances 1 and 2 use definitions of different number formats, so a render
        # tells which one a paragraph took.
        formats = {
            d.get(f"{W}abstractNumId"): {val(lvl, "numFmt") for lvl in d.iter(f"{W}lvl")}
            for d in numbering.iter(f"{W}abstractNum")
        }
        self.assertTrue(formats[definition_of["1"]].isdisjoint(formats[definition_of["2"]]))

        # E-paragraph-units: every value the paragraph or its style writes in w:ind and
        # w:spacing is in the label, and nothing else is.
        def written(p_pr):
            values = {}
            for tag in ("ind", "spacing"):
                element = None if p_pr is None else p_pr.find(f"{W}{tag}")
                if element is not None:
                    values.update((k.replace(W, ""), v) for k, v in element.items())
            return {
                (name, f"{int(value) / 20:g}" if name in ("left", "before") else value)
                for name, value in values.items()
            }

        def said(text):
            found = set(re.findall(r"(leftChars|beforeLines) (\d+)", text))
            found |= {("left", n) for n in re.findall(r"left(?: indent)? (\d+) pt", text)}
            before = r"(?<!left )(?<!indent )\b(\d+) pt"
            found |= {("before", n) for n in re.findall(before, text)}
            return found

        _, styles, cases = load("E-paragraph-units")
        self.assertEqual(len(cases), 8)
        previous = None
        for label, style, p_pr in cases:
            styled, _, direct = label.partition("; ")
            if style is None:
                self.assertEqual(styled, "no style", label)
            elif styled == "the same style":
                self.assertEqual(style, previous, label)
            else:
                self.assertEqual(said(styled), written(styles[style].find(f"{W}pPr")), label)
            self.assertEqual(said(direct), written(p_pr), label)
            previous = style

        # E-default-paragraph-style: each label names the paragraph's style, and the
        # styles are what the purpose says, in that order.
        doc = next(doc for doc in self.docs if doc.name == "E-default-paragraph-style")
        _, styles, cases = load(doc.name)
        self.assertEqual(len(cases), 5)
        for label, style, _ in cases:
            pattern = r"a paragraph that names (no style|\w+)(, after the others)?"
            named = re.fullmatch(pattern, label)
            self.assertIsNotNone(named, label)
            name = named.group(1)
            self.assertEqual(style, None if name == "no style" else name, label)
        paragraph_styles = [
            (style_id, element.get(f"{W}default"))
            for style_id, element in styles.items()
            if element.get(f"{W}type") == "paragraph"
        ]
        self.assertEqual(
            paragraph_styles, [("FirstDefault", "1"), ("Normal", None), ("LastDefault", "1")]
        )
        described = re.findall(
            r"(\w+) \((right-aligned|centred|left-aligned), (?:(\d+) pt after|no space after)\)",
            doc.purpose,
        )
        self.assertEqual(
            [style_id for style_id, _, _ in described], ["FirstDefault", "LastDefault", "Normal"]
        )
        alignment_of = {"right-aligned": "right", "centred": "center", "left-aligned": None}
        for style_id, alignment, after in described:
            p_pr = styles[style_id].find(f"{W}pPr")
            self.assertEqual(val(p_pr, "jc"), alignment_of[alignment], style_id)
            spacing = None if p_pr is None else p_pr.find(f"{W}spacing")
            space = None if spacing is None else spacing.get(f"{W}after")
            self.assertEqual(space, str(int(after) * 20) if after else None, style_id)

    def test_list_label_cases_have_the_markup_their_labels_name(self):
        def described(properties):
            """The run properties as a label says them."""
            words = []
            for tag, on, off in (("b", "bold", "not bold"), ("i", "italic", "not italic")):
                element = None if properties is None else properties.find(f"{W}{tag}")
                if element is not None:
                    words.append(off if element.get(f"{W}val") == "0" else on)
            if properties is not None:
                color = properties.find(f"{W}color")
                if color is not None:
                    self.assertEqual(color.get(f"{W}val"), "FF0000")
                    words.append("red")
                size = properties.find(f"{W}sz")
                if size is not None:
                    words.append(f"{int(size.get(f'{W}val')) / 2:g} pt")
                if properties.find(f"{W}u") is not None:
                    words.append("underlined")
                highlight = properties.find(f"{W}highlight")
                if highlight is not None:
                    words.append(f"highlight {highlight.get(f'{W}val')}")
                # Every property has its complex-script twin, and nothing else is there.
                for tag in ("b", "i", "sz"):
                    twin = properties.find(f"{W}{tag}Cs")
                    element = properties.find(f"{W}{tag}")
                    self.assertEqual(
                        None if element is None else element.attrib,
                        None if twin is None else twin.attrib,
                    )
                known = {"rStyle", "b", "bCs", "i", "iCs", "color", "sz", "szCs", "u",
                         "highlight"}
                self.assertLessEqual({c.tag.replace(W, "") for c in properties}, known)
            return ", ".join(words)

        def check_level(level, text):
            """Level 0 of a decimal list whose label reads "1."."""
            self.assertEqual(level.get(f"{W}ilvl"), "0", text)
            self.assertEqual(level.find(f"{W}start").get(f"{W}val"), "1", text)
            self.assertEqual(level.find(f"{W}numFmt").get(f"{W}val"), "decimal", text)
            self.assertEqual(level.find(f"{W}lvlText").get(f"{W}val"), "%1.", text)

        for name, count in (("E-list-label-format", 8), ("E-list-label-rstyle", 2)):
            parts = rules.parts(next(doc for doc in self.docs if doc.name == name))
            styles = {
                s.get(f"{W}styleId"): s for s in part(parts, "word/styles.xml").iter(f"{W}style")
            }
            numbering = part(parts, "word/numbering.xml")
            instances = {n.get(f"{W}numId"): n for n in numbering.iter(f"{W}num")}
            definitions = {
                d.get(f"{W}abstractNumId"): d for d in numbering.iter(f"{W}abstractNum")
            }
            body = part(parts, "word/document.xml").find(f"{W}body")
            paragraphs = body.findall(f"{W}p")
            self.assertEqual(len(paragraphs), count, name)
            used = []
            for n, paragraph in enumerate(paragraphs, 1):
                text = "".join(t.text for t in paragraph.iter(f"{W}t"))
                p_pr = paragraph.find(f"{W}pPr")
                clauses = []
                style = p_pr.find(f"{W}pStyle")
                if style is not None:
                    style_id = style.get(f"{W}val")
                    clauses.append(
                        f"style {style_id} ({described(styles[style_id].find(f'{W}rPr'))})"
                    )
                mark = p_pr.find(f"{W}rPr")
                if mark is not None:
                    char_style = mark.find(f"{W}rStyle")
                    if char_style is not None:
                        style_id = char_style.get(f"{W}val")
                        props = styles[style_id].find(f"{W}rPr")
                        clauses.append(f"mark style {style_id} ({described(props)})")
                    else:
                        clauses.append(f"mark {described(mark)}")
                num_pr = p_pr.find(f"{W}numPr")
                self.assertEqual(num_pr.find(f"{W}ilvl").get(f"{W}val"), "0", text)
                instance = instances[num_pr.find(f"{W}numId").get(f"{W}val")]
                definition_id = instance.find(f"{W}abstractNumId").get(f"{W}val")
                used.append((instance.get(f"{W}numId"), definition_id))
                (level,) = definitions[definition_id].findall(f"{W}lvl")
                check_level(level, text)
                override = instance.find(f"{W}lvlOverride/{W}lvl")
                if override is not None:
                    self.assertEqual(instance.find(f"{W}lvlOverride").get(f"{W}ilvl"), "0")
                    check_level(override, text)
                    self.assertIsNone(override.find(f"{W}pStyle"), text)
                    clauses.append(f"definition's level {described(level.find(f'{W}rPr'))}")
                    clauses.append(f"override level {described(override.find(f'{W}rPr'))}")
                else:
                    linked = level.find(f"{W}pStyle")
                    if linked is not None:
                        style_id = linked.get(f"{W}val")
                        props = styles[style_id].find(f"{W}rPr")
                        # Whether the style names this list back, as Word writes it.
                        back = styles[style_id].find(f"{W}pPr/{W}numPr")
                        if back is not None:
                            self.assertIsNone(back.find(f"{W}ilvl"), text)
                            self.assertEqual(back.find(f"{W}numId").get(f"{W}val"),
                                             instance.get(f"{W}numId"), text)
                        way = "both ways" if back is not None else "one way"
                        clauses.append(
                            f"level style {style_id} ({described(props)}), linked {way}"
                        )
                    label = level.find(f"{W}rPr")
                    char_style = None if label is None else label.find(f"{W}rStyle")
                    if char_style is not None:
                        style_id = char_style.get(f"{W}val")
                        props = styles[style_id].find(f"{W}rPr")
                        clauses.append(f"level character style {style_id} ({described(props)})")
                        self.assertEqual(len(label), 1, text)
                    elif label is not None:
                        clauses.append(f"level {described(label)}")
                self.assertEqual(text, f"Case {n:02d}: " + "; ".join(clauses))
            # A list and a definition of its own for every case, so each label reads "1.".
            self.assertEqual(len({i for i, _ in used}), count, name)
            self.assertEqual(len({d for _, d in used}), count, name)

    def test_open_type_cases_have_the_markup_their_labels_name(self):
        expected = {
            "plain": set(),
            "standard ligatures": {f"{W14}ligatures"},
            "kerning from 1 pt": {f"{W}kern"},
            "standard ligatures and kerning from 1 pt": {f"{W}kern", f"{W14}ligatures"},
        }
        names = {
            "E-opentype-on": (15, 1), "E-opentype-off": (15, 0), "E-opentype-none": (15, None),
            "E-opentype-12": (12, None),
        }
        for name, (mode, setting) in names.items():
            doc = next(doc for doc in self.docs if doc.name == name)
            values = dict(doc.compat_values)
            self.assertEqual(doc.mode, mode, name)
            self.assertEqual(values.get("enableOpenTypeFeatures", 1 if mode == 15 else None),
                             setting, name)
            said = {1: "on", 0: "off", None: "not written"}[setting]
            self.assertIn(f"mode {mode} with the setting enableOpenTypeFeatures {said}",
                          doc.purpose)
            paragraphs = part(rules.parts(doc), "word/document.xml").find(f"{W}body")
            paragraphs = paragraphs.findall(f"{W}p")
            labels, samples = paragraphs[0::2], paragraphs[1::2]
            self.assertEqual(len(labels), len(expected), name)
            seen = []
            for n, (label, sample) in enumerate(zip(labels, samples), 1):
                text = "".join(t.text for t in label.iter(f"{W}t"))
                self.assertTrue(text.startswith(f"Case {n:02d}: "), text)
                case = text.removeprefix(f"Case {n:02d}: ")
                seen.append(case)
                (r,) = sample.findall(f"{W}r")
                # Standard ligatures (fi, ff, ffl) and kerning pairs (AV, VA, Ty).
                self.assertEqual(r.find(f"{W}t").text, "office affine fluffy AVATAR Type", name)
                props = r.find(f"{W}rPr")
                found = set() if props is None else {c.tag for c in props}
                # No font or size of its own: the document defaults, Calibri 11 pt.
                self.assertFalse(found & {f"{W}rFonts", f"{W}sz", f"{W}szCs"}, text)
                self.assertEqual(found, expected[case], text)
                if props is not None and props.find(f"{W}kern") is not None:
                    self.assertEqual(props.find(f"{W}kern").get(f"{W}val"), "2", text)
                if props is not None and props.find(f"{W14}ligatures") is not None:
                    value = props.find(f"{W14}ligatures").get(f"{W14}val")
                    self.assertEqual(value, "standard", text)
            self.assertEqual(sorted(seen), sorted(expected), name)
            styles = part(rules.parts(doc), "word/styles.xml")
            defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
            self.assertEqual(defaults.find(f"{W}rFonts").get(f"{W}ascii"), "Calibri", name)
            self.assertEqual(defaults.find(f"{W}sz").get(f"{W}val"), "22", name)
            normal = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Normal")
            self.assertIsNone(normal.find(f"{W}rPr"), name)
            # The w14 namespace is declared, and ignorable, where it is used.
            document = dict(rules.parts(doc))["word/document.xml"].decode()
            self.assertIn('mc:Ignorable="w14"', document)

    def test_only_documents_with_w14_markup_declare_its_namespace(self):
        for doc in self.docs:
            document = dict(rules.parts(doc))["word/document.xml"].decode()
            self.assertEqual("xmlns:w14=" in document, "<w14:" in document, doc.name)

    def test_default_after_normal_cases_name_their_styles(self):
        doc = next(d for d in self.docs if d.name == "E-default-paragraph-style-after-normal")
        parts = rules.parts(doc)
        styles = part(parts, "word/styles.xml")
        paragraph_styles = [
            (s.get(f"{W}styleId"), s.get(f"{W}default"))
            for s in styles.iter(f"{W}style")
            if s.get(f"{W}type") == "paragraph"
        ]
        self.assertEqual(paragraph_styles, [("Normal", "1"), ("LaterDefault", "1")])
        later = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "LaterDefault")
        self.assertEqual(later.find(f"{W}pPr/{W}jc").get(f"{W}val"), "center")
        self.assertEqual(later.find(f"{W}pPr/{W}spacing").get(f"{W}after"), "480")
        self.assertIn("Normal (left-aligned, no space after)", doc.purpose)
        self.assertIn("LaterDefault (centred, 24 pt after), written after it", doc.purpose)
        body = part(parts, "word/document.xml").find(f"{W}body")
        for n, paragraph in enumerate(body.findall(f"{W}p"), 1):
            text = "".join(t.text for t in paragraph.iter(f"{W}t"))
            named = re.fullmatch(
                rf"Case {n:02d}: a paragraph that names (no style|\w+)(, after the others)?", text
            )
            self.assertIsNotNone(named, text)
            style = paragraph.find(f"{W}pPr/{W}pStyle")
            self.assertEqual(
                None if style is None else style.get(f"{W}val"),
                None if named.group(1) == "no style" else named.group(1),
                text,
            )

    def test_table_style_cases_have_the_markup_their_labels_name(self):
        def doc_parts(name):
            parts = rules.parts(next(doc for doc in self.docs if doc.name == name))
            styles = {
                s.get(f"{W}styleId"): s for s in part(parts, "word/styles.xml").iter(f"{W}style")
            }
            body = part(parts, "word/document.xml").find(f"{W}body")
            return styles, list(body)

        def cases(children):
            """(label without the case number, table) of each labelled table, checking the
            numbers and that an empty paragraph follows every table."""
            found = []
            for i, child in enumerate(children):
                if child.tag != f"{W}tbl":
                    continue
                label = "".join(t.text for t in children[i - 1].iter(f"{W}t"))
                n = len(found) + 1
                self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
                if i + 1 < len(children):
                    after = children[i + 1]
                    self.assertTrue(after.tag == f"{W}p" and not list(after.iter(f"{W}t")))
                found.append((label.removeprefix(f"Case {n:02d}: "), child))
            return found

        def cell_texts(table):
            return [
                ["".join(t.text for t in tc.iter(f"{W}t")) for tc in tr.findall(f"{W}tc")]
                for tr in table.findall(f"{W}tr")
            ]

        def conditions(style):
            return {
                c.get(f"{W}type"): (
                    c.find(f"{W}rPr/{W}color").get(f"{W}val"),
                    c.find(f"{W}tcPr/{W}shd").get(f"{W}fill"),
                )
                for c in style.findall(f"{W}tblStylePr")
            }

        def look_of(table):
            element = table.find(f"{W}tblPr/{W}tblLook")
            return None if element is None else {
                k.replace(W, ""): v for k, v in element.attrib.items()
            }

        def named(rows, cols):
            return [[f"r{r}c{c}" for c in range(1, cols + 1)] for r in range(1, rows + 1)]

        # E-table-style-look.
        styles, children = doc_parts("E-table-style-look")
        found = conditions(styles["Conditions"])
        # Every conditional format of ST_TblStyleOverrideType but the whole table.
        self.assertEqual(sorted(found), sorted([
            "firstRow", "lastRow", "firstCol", "lastCol", "band1Vert", "band2Vert", "band1Horz",
            "band2Horz", "neCell", "nwCell", "seCell", "swCell",
        ]))
        # Band sizes of 1 written: without them Word's default of 0 turns banding off.
        for kind in ("Row", "Col"):
            size = styles["Conditions"].find(f"{W}tblPr/{W}tblStyle{kind}BandSize")
            self.assertEqual(size.get(f"{W}val"), "1", kind)
        colours = [colour for colour, _ in found.values()]
        fills = [fill for _, fill in found.values()]
        self.assertEqual(len(set(colours)), len(colours))
        self.assertEqual(len(set(fills)), len(fills))
        self.assertNotIn("000000", colours)
        on = {"firstRow": "1", "lastRow": "1", "firstColumn": "1", "lastColumn": "1",
              "noHBand": "0", "noVBand": "0"}
        expected = {
            "every condition on": on,
            "no w:tblLook": None,
            "first row and last column on, the rest off": {
                "firstRow": "1", "lastRow": "0", "firstColumn": "0", "lastColumn": "1",
                "noHBand": "1", "noVBand": "1"},
            "only the old bitmask, w:val 04A0": {"val": "04A0"},
            "w:val 04A0 and w:firstRow 0": {"val": "04A0", "firstRow": "0"},
            "only w:firstRow 1": {"firstRow": "1"},
        }
        tables = cases(children)
        self.assertEqual([label for label, _ in tables], list(expected))
        for label, table in tables:
            self.assertEqual(look_of(table), expected[label], label)
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "Conditions")
            self.assertEqual(cell_texts(table), named(5, 5), label)

        # E-table-style-bands.
        styles, children = doc_parts("E-table-style-bands")
        tables = cases(children)
        self.assertEqual(len(tables), 5)
        sizes = []
        for label, table in tables:
            style_id = table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val")
            style = styles[style_id]
            said = re.fullmatch(
                r"(row|column) band(?:s, no band size written| size (\d)"
                r"(, which Word restricts to 0 to 3)?)", label)
            self.assertIsNotNone(said, label)
            kind = "Row" if said.group(1) == "row" else "Col"
            size = style.find(f"{W}tblPr/{W}tblStyle{kind}BandSize")
            other = style.find(f"{W}tblPr/{W}tblStyle{'Col' if kind == 'Row' else 'Row'}BandSize")
            self.assertIsNone(other, label)
            self.assertEqual(None if size is None else size.get(f"{W}val"), said.group(2), label)
            self.assertEqual(bool(said.group(3)), said.group(2) is not None
                             and int(said.group(2)) > 3, label)
            sizes.append((said.group(1), said.group(2)))
            bands = {"Row": ("band1Horz", "band2Horz"), "Col": ("band1Vert", "band2Vert")}[kind]
            self.assertEqual(sorted(conditions(style)), sorted(bands), label)
            rows, cols = (6, 3) if kind == "Row" else (3, 6)
            self.assertEqual(cell_texts(table), named(rows, cols), label)
            self.assertEqual(look_of(table), {
                "firstRow": "0", "lastRow": "0", "firstColumn": "0", "lastColumn": "0",
                "noHBand": "0" if kind == "Row" else "1",
                "noVBand": "1" if kind == "Row" else "0"}, label)
        self.assertEqual(sizes, [("row", None), ("row", "0"), ("row", "1"), ("row", "2"),
                                 ("column", "2")])

        # E-table-style-bands-5: the size above Word's limit, alone.
        styles, children = doc_parts("E-table-style-bands-5")
        (label, table), = cases(children)
        self.assertEqual(label, "row band size 5, which Word restricts to 0 to 3")
        self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "RowBands5")
        size = styles["RowBands5"].find(f"{W}tblPr/{W}tblStyleRowBandSize")
        self.assertEqual(size.get(f"{W}val"), "5")
        self.assertEqual(sorted(conditions(styles["RowBands5"])), ["band1Horz", "band2Horz"])
        self.assertEqual(cell_texts(table), named(8, 3))
        self.assertEqual(look_of(table), {
            "firstRow": "0", "lastRow": "0", "firstColumn": "0", "lastColumn": "0",
            "noHBand": "0", "noVBand": "1"})

        # E-table-style-size-*: Normal's size and the setting are the name's.
        sized = [doc for doc in self.docs if doc.name.startswith("E-table-style-size-")]
        self.assertEqual(
            sorted(doc.name for doc in sized),
            sorted(f"E-table-style-size-{n}pt{s}" for n in (11, 12, 13)
                   for s in ("", "-none", "-14")),
        )
        for doc in sized:
            size = int(re.search(r"-(\d+)pt", doc.name).group(1))
            self.assertEqual(doc.mode, 14 if doc.name.endswith("-14") else 15, doc.name)
            said = "on" if doc.name.endswith("pt") else "not written"
            if doc.mode == 14:
                said = "not written, in compatibility mode 14"
            self.assertTrue(doc.purpose.endswith(
                f"overrideTableStyleFontSizeAndJustification {said}"), doc.name)
            styles, children = doc_parts(doc.name)
            normal = styles["Normal"]
            self.assertEqual(normal.find(f"{W}rPr/{W}sz").get(f"{W}val"), str(size * 2))
            self.assertEqual(normal.find(f"{W}pPr/{W}jc").get(f"{W}val"), "left")
            big = styles["Big"]
            self.assertEqual(big.find(f"{W}rPr/{W}sz").get(f"{W}val"), "28")
            self.assertEqual(big.find(f"{W}pPr/{W}jc").get(f"{W}val"), "center")
            (label, table), = cases(children)
            self.assertEqual(
                label, f"a table in the style Big (14 pt, centred); Normal {size} pt, left")
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "Big")
            # Nothing in the table's own paragraphs or runs competes with the style.
            for cell in table.iter(f"{W}tc"):
                self.assertIsNone(cell.find(f"{W}p/{W}pPr"))
                self.assertIsNone(cell.find(f"{W}p/{W}r/{W}rPr"))

        # E-table-style-not-allowed.
        styles, children = doc_parts("E-table-style-not-allowed")
        (first, with_width), (second, without), (third, wide), (fourth, fixed) = cases(children)
        self.assertEqual(third, "the style Width5000 gives only w:tblW 250 pt, otherwise the same")
        self.assertEqual(
            fourth, "the style FixedOnly gives only a fixed layout, otherwise the same")
        wide_pr = styles["Width5000"].find(f"{W}tblPr")
        self.assertEqual(wide_pr.find(f"{W}tblW").attrib, {f"{W}w": "5000", f"{W}type": "dxa"})
        self.assertIsNone(wide_pr.find(f"{W}tblLayout"))
        fixed_pr = styles["FixedOnly"].find(f"{W}tblPr")
        self.assertIsNone(fixed_pr.find(f"{W}tblW"))
        self.assertEqual(fixed_pr.find(f"{W}tblLayout").get(f"{W}type"), "fixed")
        width = styles["Width2000"].find(f"{W}tblPr")
        self.assertEqual(width.find(f"{W}tblW").attrib, {f"{W}w": "2000", f"{W}type": "dxa"})
        self.assertEqual(width.find(f"{W}tblLayout").get(f"{W}type"), "fixed")
        self.assertIn("w:tblW 100 pt and a fixed layout", first)
        # NoWidth is the autofit table the other three are measured against.
        self.assertIsNone(styles["NoWidth"].find(f"{W}tblPr/{W}tblW"))
        self.assertIsNone(styles["NoWidth"].find(f"{W}tblPr/{W}tblLayout"))
        self.assertIn("a grid of two 40 pt columns, each holding one word wider than 40 pt", first)
        self.assertEqual(second, "the style NoWidth, otherwise the same")
        for table, style_id in ((with_width, "Width2000"), (without, "NoWidth"),
                                (wide, "Width5000"), (fixed, "FixedOnly")):
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), style_id)
            self.assertIsNone(table.find(f"{W}tblPr/{W}tblW"))
            self.assertIsNone(table.find(f"{W}tblPr/{W}tblLayout"))
            self.assertIsNone(table.find(f".//{W}tcW"))
            # 80 pt in all, so a table that takes the style's 100 pt is wider than its grid.
            self.assertEqual([g.get(f"{W}w") for g in table.iter(f"{W}gridCol")],
                             ["800", "800"])
            # One word, wider than 40 pt in Calibri 11 pt, per cell.
            self.assertEqual(cell_texts(table), [["Hamburgefontsiv", "Hamburgefontsiv"]])

        def bold_of(styles, style_id):
            """The w:b of a style: True, False, or None when it has none."""
            element = styles[style_id].find(f"{W}rPr/{W}b")
            return None if element is None else element.get(f"{W}val") != "0"

        def cell_styles(table):
            """Per cell: (text, paragraph style, character style of its one run)."""
            out = []
            for paragraph in table.iter(f"{W}p"):
                p_style = paragraph.find(f"{W}pPr/{W}pStyle")
                runs = paragraph.findall(f"{W}r")
                self.assertEqual(len(runs), 1)
                r_style = runs[0].find(f"{W}rPr/{W}rStyle")
                self.assertTrue(runs[0].find(f"{W}rPr") is None or r_style is not None)
                if r_style is not None:
                    self.assertEqual(len(runs[0].find(f"{W}rPr")), 1)
                out.append((
                    "".join(t.text for t in paragraph.iter(f"{W}t")),
                    None if p_style is None else p_style.get(f"{W}val"),
                    None if r_style is None else r_style.get(f"{W}val"),
                ))
            return out

        # E-table-style-toggles: defaults not bold; a bold table style under a bold paragraph
        # style, Normal, and a bold character style. Each cell's text names its style.
        doc = next(d for d in self.docs if d.name == "E-table-style-toggles")
        self.assertEqual(doc.run_defaults_extra, "")
        styles, children = doc_parts(doc.name)
        (label, table), = cases(children)
        self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "BoldTable")
        self.assertEqual(
            [bold_of(styles, s) for s in ("BoldTable", "BoldPara", "CharBold")],
            [True, True, True])
        self.assertEqual(cell_styles(table), [("in BoldPara", "BoldPara", None),
                                              ("in Normal", None, None),
                                              ("in CharBold", None, "CharBold")])
        self.assertIn("BoldPara (bold)", label)
        self.assertIn("CharBold (bold)", label)
        # Normal is not a style that flips bold: the predictions count on it.
        self.assertIsNone(styles["Normal"].find(f"{W}rPr"))

        # E-table-style-toggles-defaults: bold defaults; BoldOn over Normal, BoldOff over
        # Normal, CharBoldOff and CharBold.
        doc = next(d for d in self.docs if d.name == "E-table-style-toggles-defaults")
        self.assertEqual(doc.run_defaults_extra, "<w:b/><w:bCs/>")
        # Over bold defaults, w:b on shows only whether it toggles them off.
        self.assertIn("whether its w:b on toggles the defaults off", doc.purpose)
        styles, children = doc_parts(doc.name)
        (on_label, on), (off_label, off) = cases(children)
        self.assertEqual(on_label, "the table style BoldOn (w:b on); a paragraph in Normal")
        self.assertIn("the table style BoldOff (w:b off)", off_label)
        self.assertIn("CharBoldOff (w:b off)", off_label)
        self.assertIn("CharBold (w:b on)", off_label)
        self.assertEqual(on.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "BoldOn")
        self.assertEqual(off.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "BoldOff")
        self.assertEqual(
            [bold_of(styles, s) for s in ("BoldOn", "BoldOff", "CharBold", "CharBoldOff")],
            [True, False, True, False])
        self.assertEqual(cell_styles(on), [("in Normal", None, None)])
        self.assertEqual(cell_styles(off), [("in Normal", None, None),
                                            ("in CharBoldOff", None, "CharBoldOff"),
                                            ("in CharBold", None, "CharBold")])
        self.assertIsNone(styles["Normal"].find(f"{W}rPr"))

        # E-table-style-header-rows-on and -off: rows 1 and 2 repeat as header rows, the
        # style formats only its first row, and w:tblLook asks for that alone.
        for name in ("E-table-style-header-rows-on", "E-table-style-header-rows-off"):
            styles, children = doc_parts(name)
            (label, table), = cases(children)
            self.assertEqual(label, "rows 1 and 2 are header rows (w:tblHeader); the style "
                                    "formats its first row and bands rows by one")
            doc = next(d for d in self.docs if d.name == name)
            said = name.rsplit("-", 1)[1]
            self.assertIn(f"differentiateMultirowTableHeaders {said}:", doc.purpose)
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "HeaderRows")
            self.assertEqual(sorted(conditions(styles["HeaderRows"])),
                             ["band1Horz", "band2Horz", "firstRow"])
            size = styles["HeaderRows"].find(f"{W}tblPr/{W}tblStyleRowBandSize")
            self.assertEqual(size.get(f"{W}val"), "1")
            self.assertEqual(look_of(table), {
                "firstRow": "1", "lastRow": "0", "firstColumn": "0", "lastColumn": "0",
                "noHBand": "0", "noVBand": "1"})
            headers = [tr.find(f"{W}trPr/{W}tblHeader") is not None
                       for tr in table.findall(f"{W}tr")]
            self.assertEqual(headers, [True, True, False, False, False, False], name)
            self.assertEqual(cell_texts(table), named(6, 3), name)

    def test_markup_word_does_not_allow_stays_in_its_own_document(self):
        # A file Word refuses must cost no other case: a band size above 3 (MS-OI29500
        # §17.7.6.7(c)) only in E-table-style-bands-5, and the elements a table style's
        # w:tblPr may not hold (§17.7.6.4(a)) only in E-table-style-not-allowed.
        disallowed = {"bidiVisual", "tblLayout", "tblLook", "tblOverlap", "tblpPr", "tblStyle",
                      "tblW"}
        for doc in self.docs:
            styles = part(rules.parts(doc), "word/styles.xml")
            bands, held = [], set()
            for style in styles.iter(f"{W}style"):
                tbl_pr = style.find(f"{W}tblPr")
                if tbl_pr is None:
                    continue
                for tag in ("tblStyleRowBandSize", "tblStyleColBandSize"):
                    size = tbl_pr.find(f"{W}{tag}")
                    if size is not None:
                        bands.append(int(size.get(f"{W}val")))
                held |= {c.tag.replace(W, "") for c in tbl_pr} & disallowed
            over = [size for size in bands if not 0 <= size <= 3]
            self.assertEqual(bool(over), doc.name == "E-table-style-bands-5", doc.name)
            self.assertEqual(bool(held), doc.name == "E-table-style-not-allowed", doc.name)

    def test_line_and_drawing_cases_have_the_markup_their_labels_name(self):
        def cases(name):
            """Per paragraph with a case label: the label without its number, the sample
            runs (text, run properties by tag, tab or not) and the w:pPr of the paragraph
            that holds them: the label's own, or that of the paragraph after it."""
            doc = next(doc for doc in self.docs if doc.name == name)
            body = part(rules.parts(doc), "word/document.xml").find(f"{W}body")
            found, n = [], 0
            for paragraph in body.findall(f"{W}p"):
                runs = paragraph.findall(f"{W}r")
                first = "".join(t.text for t in runs[0].iter(f"{W}t")) if runs else ""
                if not first.startswith("Case "):
                    # A sample paragraph of its own: its runs and its w:pPr are the case's.
                    label, samples, _ = found[-1]
                    samples.extend(sample(r) for r in runs)
                    found[-1] = (label, samples, paragraph.find(f"{W}pPr"))
                    continue
                n += 1
                self.assertTrue(first.startswith(f"Case {n:02d}: "), first)
                label = first.removeprefix(f"Case {n:02d}: ").rstrip(": ")
                found.append((label, [sample(r) for r in runs[1:]], paragraph.find(f"{W}pPr")))
            return found

        def sample(r):
            props = r.find(f"{W}rPr")
            tags = {} if props is None else {
                c.tag.replace(W, ""): {k.replace(W, ""): v for k, v in c.attrib.items()}
                for c in props
            }
            # The text in order, a soft hyphen (w:softHyphen) as U+00AD.
            value = "".join(
                (c.text or "") if c.tag == f"{W}t" else "\u00ad"
                for c in r
                if c.tag in (f"{W}t", f"{W}softHyphen")
            )
            return value, tags, r.find(f"{W}tab") is not None

        def tabs(p_pr):
            stops = [] if p_pr is None else p_pr.findall(f"{W}tabs/{W}tab")
            return [{k.replace(W, ""): v for k, v in t.attrib.items()} for t in stops]

        # E-spacing-condensed: every sample run is condensed by the label's amount.
        found = cases("E-spacing-condensed")
        self.assertEqual(len(found), 10)
        for label, samples, p_pr in found:
            points = int(re.match(r"condensed by (\d) pt", label).group(1))
            text_runs = [s for s in samples if not s[2]]
            self.assertTrue(text_runs, label)
            expected = {"spacing": {"val": str(-points * 20)}}
            if "24 pt text" in label:
                expected.update(sz={"val": "48"}, szCs={"val": "48"})
            for _, tags, _ in text_runs:
                self.assertEqual(tags, expected, label)
            if "soft hyphens" in label:
                # One word of 150 letters, a soft hyphen after each syllable, no space.
                word = text_runs[0][0]
                self.assertNotIn(" ", word, label)
                self.assertEqual(len(word.replace("\u00ad", "")), 150, label)
                self.assertEqual(word.count("\u00ad"), 69, label)
                ind = p_pr.find(f"{W}ind")
                self.assertEqual(int(ind.get(f"{W}right")), rules.TEXT_W - 3000)
                # At -6 pt most letters at 11 pt would take no room.
                self.assertEqual("24 pt text" in label, points == 6, label)
            if "zero-width" in label:
                self.assertEqual(text_runs[0][0].count("\u200b"), 2)
            if "right tab" in label:
                self.assertEqual(tabs(p_pr), [{"val": "right", "pos": str(rules.TEXT_W)}])
                self.assertTrue(samples[0][2], label)

        # E-tab-margin: the stops the labels name.
        found = cases("E-tab-margin")
        edge = rules.TEXT_W + 360, rules.PAGE_W - rules.MARGIN + 360
        expected = [
            ("a left stop 18 pt into the right margin", [{"val": "left", "pos": str(edge[0])}]),
            ("a left stop 18 pt past the right edge of the page",
             [{"val": "left", "pos": str(edge[1])}]),
            ("a right stop 18 pt into the right margin", [{"val": "right", "pos": str(edge[0])}]),
        ]
        self.assertEqual([(label, tabs(p_pr)) for label, _, p_pr in found[:3]], expected)
        for label, samples, _ in found[3:]:
            count = int(re.match(r"(\d+) x, then an opening bracket and two tabs", label).group(1))
            self.assertEqual(
                [(value, is_tab) for value, _, is_tab in samples],
                [("x" * count + "(", False), ("", True), ("", True), ("end", False)], label)
        self.assertEqual(len(found), 8)

        # E-highlight: each sample the label calls highlighted is.
        found = cases("E-highlight")
        self.assertEqual(len(found), 8)
        for label, samples, p_pr in found:
            marked = [tags for _, tags, _ in samples if "highlight" in tags]
            self.assertTrue(marked, label)
            for tags in marked:
                self.assertEqual(tags["highlight"], {"val": "darkYellow"}, label)
            raised = {"superscript": "superscript", "subscript": "subscript"}
            for word, value in raised.items():
                if f"highlighted {word}" in label:
                    self.assertEqual(marked[0]["vertAlign"], {"val": value}, label)
            if "raised 6 pt" in label:
                self.assertEqual(marked[0]["position"], {"val": "12"}, label)
            if "exact 9 pt" in label:
                spacing = p_pr.find(f"{W}spacing")
                self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                                 ("180", "exact"))
            if "justified" in label:
                self.assertEqual(p_pr.find(f"{W}jc").get(f"{W}val"), "both")
                self.assertIn("highlighted   highlighted", samples[0][0], label)
                self.assertNotIn("highlighted    highlighted", samples[0][0], label)
            if "run shading" in label:
                self.assertIn("shd", marked[0], label)
            if "tab" in label:
                self.assertTrue(any(is_tab and "highlight" in tags
                                    for _, tags, is_tab in samples), label)

        # E-underline: every kind of ST_Underline once, in its own case.
        found = cases("E-underline")
        kinds = [
            "single", "words", "double", "thick", "dotted", "dottedHeavy", "dash", "dashedHeavy",
            "dashLong", "dashLongHeavy", "dotDash", "dashDotHeavy", "dotDotDash",
            "dashDotDotHeavy", "wave", "wavyHeavy", "wavyDouble",
        ]
        for (label, samples, _), kind in zip(found, kinds):
            self.assertEqual(label, f"underline {kind}")
            ((_, tags, _),) = samples
            self.assertEqual(tags, {"u": {"val": kind}}, label)
        rest = found[len(kinds):]
        self.assertEqual(len(rest), 6)
        for label, samples, p_pr in rest:
            for _, tags, _ in samples:
                expected_kind = "words" if label.startswith("words only") else "single"
                self.assertEqual(tags["u"], {"val": expected_kind}, label)
            if "small capitals" in label:
                self.assertIn("smallCaps", samples[0][1])
            if "superscript" in label:
                self.assertEqual([t.get("vertAlign") for _, t, _ in samples],
                                 [None, {"val": "superscript"}, None])
            if "under a tab" in label:
                self.assertTrue(samples[1][2], label)
            if "soft hyphen" in label:
                self.assertIn("\u00ad", samples[0][0], label)
                ind = p_pr.find(f"{W}ind")
                self.assertEqual(int(ind.get(f"{W}right")), rules.TEXT_W - 3000, label)
            if "three spaces" in label:
                self.assertIn("underlined   underlined", samples[0][0], label)
                self.assertNotIn("underlined    underlined", samples[0][0], label)
        trailing = [(label, p_pr) for label, _, p_pr in rest[-2:]]
        self.assertEqual(
            [(label, p_pr is not None and p_pr.find(f"{W}jc") is not None)
             for label, p_pr in trailing],
            [("underlined words ending a line in three spaces, left aligned", False),
             ("underlined words ending a line in three spaces, justified", True)])
        # E-underline-trailspace has the same two cases, with the setting on.
        again = cases("E-underline-trailspace")
        self.assertEqual([(l, s) for l, s, _ in again], [(l, s) for l, s, _ in rest[-2:]])

        # E-strike.
        found = cases("E-strike")
        self.assertEqual(
            sorted(label for label, _, _ in found),
            sorted(f"{k} strikethrough, {n} pt" for k in ("single", "double") for n in (11, 24)))
        for label, ((_, tags, _),), _ in found:
            kind = "strike" if label.startswith("single") else "dstrike"
            size = str(int(re.search(r"(\d+) pt", label).group(1)) * 2)
            self.assertEqual(tags, {kind: {}, "sz": {"val": size}, "szCs": {"val": size}}, label)

        # E-tab-leader: every leader to every kind of stop, then the three variants. Each
        # label is a paragraph of its own, so that its text does not pass the stop: the
        # sample paragraph starts with its tab.
        doc = next(doc for doc in self.docs if doc.name == "E-tab-leader")
        for paragraph in part(rules.parts(doc), "word/document.xml").iter(f"{W}p"):
            text = "".join(t.text for t in paragraph.iter(f"{W}t"))
            if text.startswith("Case "):
                self.assertIsNone(paragraph.find(f".//{W}tab"), text)
                self.assertIsNone(paragraph.find(f"{W}pPr/{W}tabs"), text)
            else:
                first = paragraph.find(f"{W}r")
                self.assertIsNotNone(first.find(f"{W}tab"), text)
        found = cases("E-tab-leader")
        leaders = ["dot", "hyphen", "middleDot", "underscore", "heavy"]
        stops = ["left", "right", "center", "decimal"]
        self.assertEqual(
            [label for label, _, _ in found[:20]],
            [f"{leader} leader to a {kind} stop at 216 pt" for leader in leaders for kind in stops])
        for label, samples, p_pr in found[:20]:
            leader, kind = re.match(r"(\w+) leader to a (\w+) stop", label).groups()
            self.assertEqual(tabs(p_pr), [{"val": kind, "leader": leader, "pos": "4320"}])
            self.assertTrue(samples[0][2], label)
        variants = {
            "dot leader at 1 pt": {"sz": {"val": "2"}, "szCs": {"val": "2"}},
            "dot leader at a character scale of 50 %": {"w": {"val": "50"}},
            "dot leader under an underlined tab": {"u": {"val": "single"}},
        }
        self.assertEqual([label for label, _, _ in found[20:]], list(variants))
        for label, samples, p_pr in found[20:]:
            self.assertEqual(tabs(p_pr), [{"val": "left", "leader": "dot", "pos": "4320"}])
            self.assertEqual((samples[0][1], samples[0][2]), (variants[label], True), label)

        # E-bar-tab: a bar stop at 144 pt in every case, and the spacing the label names.
        found = cases("E-bar-tab")
        self.assertEqual(len(found), 7)
        for label, _, p_pr in found:
            self.assertEqual(tabs(p_pr), [{"val": "bar", "pos": "2880"}], label)
            spacing = p_pr.find(f"{W}spacing")
            values = {} if spacing is None else {
                k.replace(W, ""): v for k, v in spacing.attrib.items()
            }
            expected = {
                "1.5 lines spacing": {"line": "360", "lineRule": "auto"},
                "exact 18 pt spacing": {"line": "360", "lineRule": "exact"},
                "12 pt before and after": {"before": "240", "after": "240"},
            }.get(label, {})
            self.assertEqual(values, expected, label)
            shading = p_pr.find(f"{W}shd")
            self.assertEqual(shading is not None, label == "dark paragraph shading", label)

        # E-auto-color: every grey from 10 % to 90 % and the colours, as run shading and as
        # paragraph shading, with no colour of the text's own.
        found = cases("E-auto-color")
        self.assertEqual(len(found), 28)
        greys = {f"{k * 10} % grey" for k in range(1, 10)}
        named = set()
        for label, samples, p_pr in found:
            kind, name, fill = re.fullmatch(r"(run|paragraph) shading (.+) \((\w{6})\)",
                                            label).groups()
            named.add((kind, name))
            if name in greys:
                level = round(255 * (1 - int(name.split()[0]) / 100))
                self.assertEqual(fill, f"{level:02X}" * 3, label)
            ((_, tags, _),) = samples
            self.assertNotIn("color", tags, label)
            if kind == "run":
                self.assertEqual(tags["shd"]["fill"], fill, label)
                self.assertIsNone(p_pr, label)
            else:
                self.assertEqual(tags, {}, label)
                self.assertEqual(p_pr.find(f"{W}shd").get(f"{W}fill"), fill, label)
        names = greys | {"red", "green", "blue", "yellow", "dark blue"}
        self.assertEqual(named, {(k, n) for k in ("run", "paragraph") for n in names})

        # E-superscript.
        found = cases("E-superscript")
        self.assertEqual(
            sorted(label for label, _, _ in found),
            sorted(f"{k} at {n} pt" for k in ("superscript", "subscript") for n in (11, 24)))
        for label, (base, raised), _ in found:
            kind, size = re.fullmatch(r"(\w+) at (\d+) pt", label).groups()
            half = {"val": str(int(size) * 2)}
            self.assertEqual(base[1], {"sz": half, "szCs": half}, label)
            self.assertEqual(raised[1], {"sz": half, "szCs": half, "vertAlign": {"val": kind}})

    def test_page_cases_have_the_markup_their_labels_name(self):
        R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"

        def load(name):
            doc = next(doc for doc in self.docs if doc.name == name)
            parts = dict(rules.parts(doc))
            body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
            rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
            targets = {r.get("Id"): r.get("Target") for r in rels}
            return doc, parts, body, targets

        def lines_of(paragraph):
            """The lines of a paragraph: its text split at line breaks."""
            out = [""]
            for element in paragraph.iter():
                if element.tag == f"{W}t":
                    out[-1] += element.text or ""
                elif element.tag == f"{W}br":
                    out.append("")
            return out

        def flag(paragraph, tag):
            return paragraph.find(f"{W}pPr/{W}{tag}") is not None

        def sections(body, doc):
            """Per section: its paragraphs and its w:sectPr."""
            found, current = [], []
            for paragraph in body.findall(f"{W}p"):
                current.append(paragraph)
                sect = paragraph.find(f"{W}pPr/{W}sectPr")
                if sect is not None:
                    found.append((current, sect))
                    current = []
            found.append((current, body.find(f"{W}sectPr")))
            return found

        def kind(sect):
            element = sect.find(f"{W}type")
            return None if element is None else element.get(f"{W}val")

        def header_text(parts, targets, sect, element="headerReference"):
            refs = sect.findall(f"{W}{element}")
            return ["".join(t.text for t in ElementTree.fromstring(
                parts["word/" + targets[r.get(f"{R}id")]]).iter(f"{W}t")) for r in refs]

        # Every paragraph of the page documents has exact 12 pt lines, so that line counts
        # are what the labels say.
        names = ["E-section-odd", "E-section-odd-first", "E-section-continuous-headers",
                 "E-section-next-column", "E-keeplines-long", "E-keepnext-chain",
                 "E-page-break-before-top", "E-para-shading", "E-header-tall",
                 "E-header-space-after", "E-header-negative-margin"]
        for name in names:
            _, parts, body, _ = load(name)
            # The headers and footers too, so that their heights are known whatever the font.
            stories = [body] + [ElementTree.fromstring(data) for part_name, data in parts.items()
                                if re.fullmatch(r"word/(header|footer)\d+\.xml", part_name)]
            for story in stories:
                for paragraph in story.findall(f"{W}p"):
                    spacing = paragraph.find(f"{W}pPr/{W}spacing")
                    self.assertIsNotNone(spacing, name)
                    self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                                     ("240", "exact"), name)
        self.assertEqual(rules.LINES_PER_PAGE, int((rules.PAGE_H - 2 * rules.MARGIN) / 240))

        # E-section-odd: each section's label says its start type and numbering, and the
        # parity of the page the section before ends on, as the start types and page counts
        # give it (no page number is restarted before Section 6).
        doc, parts, body, targets = load("E-section-odd")
        found = sections(body, doc)
        self.assertEqual(len(found), 7)
        parity = {"odd": 1, "even": 0}
        last_page = 0  # of the section before, by its parity only
        for n, (paragraphs, sect) in enumerate(found, 1):
            label = lines_of(paragraphs[0])[0]
            said = re.fullmatch(
                rf"Section {n}: (?:one page|(odd|even) page start(?: after a section that ends "
                r"on an? (odd|even) page)?(, page numbers restarted at 1)?(; two pages)?)",
                label)
            self.assertIsNotNone(said, label)
            start, before, restart, two = said.groups()
            self.assertEqual(kind(sect), None if start is None else f"{start}Page", label)
            numbers = sect.find(f"{W}pgNumType")
            self.assertEqual(numbers is not None and numbers.get(f"{W}start") == "1",
                             bool(restart), label)
            if before is not None:
                self.assertEqual(last_page % 2, parity[before], label)
            pages = len(paragraphs)
            self.assertEqual(pages, 2 if two else 1, label)
            for paragraph in paragraphs[1:]:
                self.assertTrue(flag(paragraph, "pageBreakBefore"), label)
            first_page = last_page + 1
            if start is not None and first_page % 2 != parity[start]:
                first_page += 1
            last_page = first_page + pages - 1
            # The header and footer are named once, by the first section.
            refs = sect.findall(f"{W}headerReference") + sect.findall(f"{W}footerReference")
            self.assertEqual(len(refs), 2 if n == 1 else 0, label)
        # Section 6 begins after an odd page, on an even physical page numbered 1, and so
        # tells the two rules apart; Section 7 follows a section of one page.
        self.assertIn("ends on an odd page, page numbers restarted", lines_of(found[5][0][0])[0])
        self.assertEqual(len(found[5][0]), 1)
        self.assertEqual(header_text(parts, targets, found[0][1]), ["header"])
        footer = parts["word/" + targets[found[0][1].find(f"{W}footerReference").get(f"{R}id")]]
        self.assertIn(b'w:instr=" PAGE "', footer)

        # E-section-odd-first.
        doc, parts, body, targets = load("E-section-odd-first")
        (first, sect), (second, last) = sections(body, doc)
        self.assertIn("even page start", lines_of(first[0])[0])
        self.assertEqual((kind(sect), kind(last)), ("evenPage", None))

        # E-section-continuous-headers.
        doc, parts, body, targets = load("E-section-continuous-headers")
        (first, sect), (second, last) = sections(body, doc)
        self.assertEqual(len(lines_of(first[0])), 29)
        self.assertEqual(len(lines_of(second[0])), 60)
        self.assertEqual((kind(sect), kind(last)), (None, "continuous"))
        self.assertEqual(header_text(parts, targets, sect), ["Header A"])
        self.assertEqual(header_text(parts, targets, last), ["Header B"])
        self.assertIn("Header A", lines_of(first[0])[0])
        self.assertIn("Header B", lines_of(second[0])[0])

        # E-section-next-column.
        doc, parts, body, targets = load("E-section-next-column")
        (_, sect), (_, last) = sections(body, doc)
        self.assertEqual((kind(sect), kind(last)), (None, "nextColumn"))

        # E-keeplines-long.
        _, _, body, _ = load("E-keeplines-long")
        before, long = body.findall(f"{W}p")
        self.assertEqual(len(lines_of(before)), 29)
        self.assertEqual(len(lines_of(long)), 80)
        self.assertTrue(len(lines_of(long)) > rules.LINES_PER_PAGE)
        self.assertEqual((flag(before, "keepLines"), flag(long, "keepLines")), (False, True))

        # E-keepnext-chain: each case's filler has the lines its label says, and the chain
        # is that many one-line paragraphs, all but the last with keep with next.
        doc, _, body, _ = load("E-keepnext-chain")
        paragraphs = body.findall(f"{W}p")
        starts = [i for i, p in enumerate(paragraphs)
                  if re.match(r"Case \d\d: \d+ lines", lines_of(p)[0])]
        self.assertEqual(len(starts), 5)
        for number, start in enumerate(starts, 1):
            label = lines_of(paragraphs[start])[0]
            self.assertTrue(label.startswith(f"Case {number:02d}: "), label)
            count = int(re.search(r": (\d+) lines", label).group(1))
            self.assertEqual(len(lines_of(paragraphs[start])), count, label)
            self.assertEqual(flag(paragraphs[start], "pageBreakBefore"), number > 1, label)
            size = int(re.search(r"chain of (\d+)", label).group(1))
            chain = paragraphs[start + 1 : start + 1 + size]
            self.assertEqual([lines_of(p)[0] for p in chain],
                             [f"Case {number:02d} chain {k}" for k in range(1, size + 1)], label)
            keeps = [flag(p, "keepNext") for p in chain]
            if "section break" in label:
                # The chain's last paragraph keeps with the next, which is past the break: the
                # chain's section ends there, and the type of the break is that of the
                # section after it, in its own w:sectPr (ECMA-376 §17.6.22).
                self.assertEqual(keeps, [True] * size, label)
                self.assertIsNotNone(chain[-1].find(f"{W}pPr/{W}sectPr"), label)
                after_chain = paragraphs[start + 1 + size :]
                sect = next((p.find(f"{W}pPr/{W}sectPr") for p in after_chain
                             if p.find(f"{W}pPr/{W}sectPr") is not None), body.find(f"{W}sectPr"))
                said = re.search(r"ends at a (next page|continuous) section break", label)
                self.assertIsNotNone(said, label)
                expected = {"next page": "nextPage", "continuous": "continuous"}[said.group(1)]
                self.assertEqual(kind(sect), expected, label)
            else:
                self.assertEqual(keeps, [True] * (size - 1) + ["before a paragraph with page "
                                 "break before" in label], label)
            after = paragraphs[start + 1 + size] if start + 1 + size < len(paragraphs) else None
            if "page break before" in label:
                self.assertTrue(flag(after, "pageBreakBefore"), label)
            if "fits a page" in label:
                self.assertTrue(size <= rules.LINES_PER_PAGE < count + size, label)
            if "70 lines" in label:
                self.assertTrue(size > rules.LINES_PER_PAGE, label)
            if number in (3, 5):
                self.assertTrue(count + size <= rules.LINES_PER_PAGE, label)
            if number == 4:
                self.assertEqual(len(lines_of(after)), 2, label)
                self.assertTrue(count + size <= rules.LINES_PER_PAGE < count + size + 2, label)

        # E-page-break-before-top.
        _, _, body, _ = load("E-page-break-before-top")
        first, fill, second = body.findall(f"{W}p")
        self.assertTrue(flag(first, "pageBreakBefore") and flag(second, "pageBreakBefore"))
        self.assertEqual(1 + len(lines_of(fill)), rules.LINES_PER_PAGE)
        self.assertFalse(flag(fill, "pageBreakBefore"))

        # E-para-shading.
        _, _, body, _ = load("E-para-shading")
        paragraphs = body.findall(f"{W}p")
        shaded = [p for p in paragraphs if p.find(f"{W}pPr/{W}shd") is not None]
        self.assertEqual(len(shaded), 6)
        for paragraph in shaded:
            label = lines_of(paragraph)[0]
            ind = paragraph.find(f"{W}pPr/{W}ind")
            values = {} if ind is None else {k.replace(W, ""): v for k, v in ind.attrib.items()}
            expected = {}
            if "hanging first line" in label:
                expected = {"left": "1440", "hanging": "720"}
            if "negative indents" in label:
                expected = {"left": "-360", "right": "-360"}
            self.assertEqual(values, expected, label)
            spacing = paragraph.find(f"{W}pPr/{W}spacing")
            said = re.search(r"(\d+) pt before and after", label)
            points = (str(int(said.group(1)) * 20),) * 2 if said else (None, None)
            self.assertEqual((spacing.get(f"{W}before"), spacing.get(f"{W}after")), points, label)
        # Cases 01 to 03 stand apart, between unshaded paragraphs; Cases 04 and 05 touch.
        cases = [paragraphs.index(p) for p in shaded[:5]]
        self.assertEqual([b - a for a, b in zip(cases, cases[1:])], [2, 2, 2, 1])
        self.assertIn("first of two shaded paragraphs in a row", lines_of(shaded[3])[0])
        self.assertIn("second of two shaded paragraphs in a row", lines_of(shaded[4])[0])
        # Case 06 starts on the line its label says, on a page of its own, and splits.
        split, before = shaded[-1], paragraphs[-2]
        self.assertIs(paragraphs[-1], split)
        self.assertTrue(flag(before, "pageBreakBefore"))
        first = int(re.search(r"starts on line (\d+)", lines_of(split)[0]).group(1))
        self.assertEqual(len(lines_of(before)) + 1, first)
        self.assertEqual(len(lines_of(split)), 10)
        # At least two lines on each page, so widow control leaves the split where it is.
        on_first = rules.LINES_PER_PAGE - first + 1
        self.assertTrue(2 <= on_first <= len(lines_of(split)) - 2, on_first)

        # The header documents.
        for name, top, header_lines, footer_lines in (
            ("E-header-tall", "1440", 8, 8),
            ("E-header-space-after", "1440", 2, None),
            ("E-header-negative-margin", "-1440", 8, 8),
        ):
            doc, parts, body, targets = load(name)
            sect = body.find(f"{W}sectPr")
            margins = sect.find(f"{W}pgMar")
            self.assertEqual((margins.get(f"{W}top"), margins.get(f"{W}bottom")), (top, top))
            distance = int(margins.get(f"{W}header")) / 20
            self.assertEqual(int(margins.get(f"{W}footer")) / 20, distance, name)
            margin = abs(int(top)) / 20
            header = ElementTree.fromstring(
                parts["word/" + targets[sect.find(f"{W}headerReference").get(f"{R}id")]])
            got = sum(len(lines_of(p)) for p in header.findall(f"{W}p"))
            self.assertEqual(got, header_lines, name)
            footer = sect.find(f"{W}footerReference")
            if footer_lines is None:
                self.assertIsNone(footer, name)
            else:
                root = ElementTree.fromstring(parts["word/" + targets[footer.get(f"{R}id")]])
                self.assertEqual(sum(len(lines_of(p)) for p in root.findall(f"{W}p")),
                                 footer_lines, name)
            (paragraph,) = body.findall(f"{W}p")
            self.assertEqual(len(lines_of(paragraph)), 70, name)
            if name == "E-header-space-after":
                last = header.findall(f"{W}p")[-1]
                self.assertEqual(last.find(f"{W}pPr/{W}spacing").get(f"{W}after"), "480")
                # Inside the margin without the space after, past it with it.
                self.assertTrue(distance + 12 * header_lines < margin
                                < distance + 12 * header_lines + 24, name)
            else:
                # The header and the footer are taller than their margins.
                self.assertTrue(distance + 12 * header_lines > margin, name)
                self.assertTrue(distance + 12 * footer_lines > margin, name)

    def test_second_page_cases_have_the_markup_their_labels_name(self):
        R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"

        def load(name):
            doc = next(doc for doc in self.docs if doc.name == name)
            parts = dict(rules.parts(doc))
            body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
            rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
            targets = {r.get("Id"): r.get("Target") for r in rels}
            return parts, body, targets

        def lines_of(paragraph):
            """The lines of a paragraph: its text split at line and page breaks."""
            out = [""]
            for element in paragraph.iter():
                if element.tag == f"{W}t":
                    out[-1] += element.text or ""
                elif element.tag == f"{W}br":
                    out.append("")
            return out

        def page_breaks(paragraph):
            return [b for b in paragraph.iter(f"{W}br") if b.get(f"{W}type") == "page"]

        def flag(paragraph, tag):
            element = paragraph.find(f"{W}pPr/{W}{tag}")
            return element is not None and element.get(f"{W}val") != "0"

        def sections(body):
            """Per section: its paragraphs and its w:sectPr."""
            found, current = [], []
            for paragraph in body.findall(f"{W}p"):
                current.append(paragraph)
                sect = paragraph.find(f"{W}pPr/{W}sectPr")
                if sect is not None:
                    found.append((current, sect))
                    current = []
            found.append((current, body.find(f"{W}sectPr")))
            return found

        def kind(sect):
            element = sect.find(f"{W}type")
            return None if element is None else element.get(f"{W}val")

        def story(parts, targets, sect, element, ref_type="default"):
            """The root of the header or footer a section names for a kind of page."""
            ref = next((r for r in sect.findall(f"{W}{element}")
                        if r.get(f"{W}type") == ref_type), None)
            return None if ref is None else ElementTree.fromstring(
                parts["word/" + targets[ref.get(f"{R}id")]])

        def story_text(root):
            return "".join(t.text for t in root.iter(f"{W}t"))

        def instructions(root):
            return [f.get(f"{W}instr").strip() for f in root.iter(f"{W}fldSimple")]

        def story_lines(root):
            return sum(len(lines_of(p)) for p in root.findall(f"{W}p"))

        lines_per_page, page_height = rules.LINES_PER_PAGE, rules.PAGE_H / 20
        distance = 708 / 20  # of headers and footers from the page's edge

        # Every paragraph of these documents and of their headers and footers has exact
        # 12 pt lines, so that line counts are what the labels say.
        for name in ("E-section-restart-parity", "E-section-continuous-title",
                     "E-keepnext-break", "E-header-no-room", "E-header-taller-than-page",
                     "E-header-space-before", "E-para-shading-borders", "E-number-formats"):
            parts, body, _ = load(name)
            roots = [body] + [ElementTree.fromstring(data) for part_name, data in parts.items()
                              if re.fullmatch(r"word/(header|footer)\d+\.xml", part_name)]
            for root in roots:
                for paragraph in root.findall(f"{W}p"):
                    spacing = paragraph.find(f"{W}pPr/{W}spacing")
                    self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                                     ("240", "exact"), name)

        # E-section-restart-parity: each section's start type, first number and pages are
        # those of its label. The page numbers are followed under both readings of a restart
        # with an odd or even start (#301): "restart + 1", and the restart ignored, where the
        # numbering continues. A blank page comes, under both, where a section continues the
        # numbering and its next number has the wrong parity. Each restart tells the two
        # readings apart, and each "ends on" claim of a label holds under both.
        parts, body, targets = load("E-section-restart-parity")
        found = sections(body)
        self.assertEqual(len(found), 5)
        last = {"plus one": 0, "ignored": 0}  # the last page number of the section before
        for n, (paragraphs, sect) in enumerate(found, 1):
            label = lines_of(paragraphs[0])[0]
            said = re.fullmatch(
                rf"Section {n}: (?:one page|(odd|even|next) page start(?: after a section that "
                r"ends on (?:page (\d+)|an? (odd|even) page number))?(?:, page numbers "
                r"(?:restarted at (\d+)|(continued)))?(; two pages)?)", label)
            self.assertIsNotNone(said, label)
            start, page, parity, restart, _, two = said.groups()
            expected_kind = None if start in (None, "next") else f"{start}Page"
            self.assertEqual(kind(sect), expected_kind, label)
            numbers = sect.find(f"{W}pgNumType")
            self.assertEqual(None if numbers is None else numbers.get(f"{W}start"), restart, label)
            for reading, before in last.items():
                if page is not None:
                    self.assertEqual(before, int(page), (label, reading))
                if parity is not None:
                    self.assertEqual(before % 2, {"odd": 1, "even": 0}[parity], (label, reading))
            self.assertEqual(len(paragraphs), 2 if two else 1, label)
            for paragraph in paragraphs[1:]:
                self.assertTrue(flag(paragraph, "pageBreakBefore"), label)
            first = {}
            for reading, before in last.items():
                number = before + 1
                if restart is not None and reading == "plus one":
                    number = int(restart)
                if expected_kind and (number % 2 == 1) != (start == "odd"):
                    number += 1  # the next number, or a blank page before it
                first[reading] = number
                last[reading] = number + len(paragraphs) - 1
            if restart is not None:
                self.assertNotEqual(first["plus one"], first["ignored"], label)
            refs = sect.findall(f"{W}headerReference") + sect.findall(f"{W}footerReference")
            self.assertEqual(len(refs), 2 if n == 1 else 0, label)
        footer = story(parts, targets, found[0][1], "footerReference")
        self.assertEqual(instructions(footer), ["PAGE", "NUMPAGES", "SECTIONPAGES"])
        self.assertEqual(story_text(story(parts, targets, found[0][1], "headerReference")),
                         "header")
        # The questions of #298 the sections ask: an even start restarted at 5 after page 1,
        # an odd start restarted at 0, and an even start that continues after an even number
        # and so gets a blank page.
        self.assertEqual([(kind(sect), None if sect.find(f"{W}pgNumType") is None
                           else sect.find(f"{W}pgNumType").get(f"{W}start"))
                          for _, sect in found],
                         [(None, None), ("evenPage", "5"), ("evenPage", None), ("oddPage", "0"),
                          (None, None)])

        # E-section-continuous-title: Section 1 names Header A and Footer A; Section 2 is
        # continuous, has a title page and names its own default and first-page header and
        # footer, as the labels say; it starts on page 1 and runs onto page 3.
        parts, body, targets = load("E-section-continuous-title")
        (first, sect), (second, last) = sections(body)
        self.assertEqual((kind(sect), kind(last)), (None, "continuous"))
        self.assertIsNone(sect.find(f"{W}titlePg"))
        self.assertIsNotNone(last.find(f"{W}titlePg"))
        self.assertEqual(story_text(story(parts, targets, sect, "headerReference")), "Header A")
        self.assertIsNone(story(parts, targets, sect, "headerReference", "first"))
        for element, ref_type, said in (
            ("headerReference", "default", "Header B"),
            ("headerReference", "first", "First header B"),
            ("footerReference", "default", "Footer B"),
            ("footerReference", "first", "First footer B"),
        ):
            root = story(parts, targets, last, element, ref_type)
            self.assertTrue(story_text(root).startswith(said), said)
            self.assertIn(said, lines_of(second[0])[0])
        for footer in (story(parts, targets, sect, "footerReference"),
                       story(parts, targets, last, "footerReference"),
                       story(parts, targets, last, "footerReference", "first")):
            self.assertEqual(instructions(footer), ["PAGE", "NUMPAGES", "SECTIONPAGES"])
        before, after = len(lines_of(first[0])), len(lines_of(second[0]))
        self.assertEqual((before, after), (29, 100))
        self.assertTrue(before < lines_per_page < before + after - lines_per_page)

        # E-keepnext-break: per case, the lines before, the kept paragraph with its page
        # break, and the paragraph kept together, all without widow control. Each label fits
        # one line (Calibri 11 pt is under 6 pt a character), so the line counts are exact:
        # Case 01's kept line ends the page of the lines before, and its 6 lines and the 3
        # fit the next page; Case 02's 56 lines and the 3 do not.
        _, body, _ = load("E-keepnext-break")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 9)
        for number in range(1, 4):
            filler, kept, together = paragraphs[3 * number - 3 : 3 * number]
            label = lines_of(filler)[0]
            said = re.fullmatch(rf"Case {number:02d}: (\d+) lines, then (a paragraph with a page "
                                r"break|a heading after a page break), kept with the next", label)
            self.assertIsNotNone(said, label)
            self.assertLessEqual(len(label), 75, label)
            count = int(said.group(1))
            self.assertEqual(len(lines_of(filler)), count, label)
            self.assertEqual(flag(filler, "pageBreakBefore"), number > 1, label)
            for paragraph in (filler, kept, together):
                self.assertFalse(flag(paragraph, "widowControl"), label)
                self.assertIsNotNone(paragraph.find(f"{W}pPr/{W}widowControl"), label)
            self.assertTrue(flag(kept, "keepNext"), label)
            self.assertEqual(len(page_breaks(kept)), 1, label)
            self.assertTrue(flag(together, "keepLines"), label)
            self.assertFalse(flag(together, "keepNext"), label)
            self.assertEqual(len(lines_of(together)), 3, label)
            if "heading" in said.group(2):
                # The heading's first run is the page break.
                self.assertIsNotNone(kept.find(f"{W}r").find(f"{W}br"), label)
                self.assertEqual(lines_of(kept)[0], "", label)
                self.assertEqual(count, lines_per_page - 2, label)
                continue
            after = len(lines_of(kept)) - 1
            self.assertEqual(lines_of(kept)[0], f"Case {number:02d} kept: A")
            # The line before the break ends the page of the lines before it, with a line to
            # spare in case a label wraps after all.
            self.assertTrue(count + 1 < lines_per_page, label)
            self.assertEqual(after + 3 <= lines_per_page, number == 1, label)
        self.assertEqual([len(lines_of(p)) - 1 for p in paragraphs[1:6:3]], [6, 56])
        self.assertEqual([len(lines_of(p)) for p in paragraphs[0::3]], [56, 20, 56])

        # The header documents: the heights the purposes claim.
        parts, body, targets = load("E-header-no-room")
        sect = body.find(f"{W}sectPr")
        header = story_lines(story(parts, targets, sect, "headerReference"))
        footer = story_lines(story(parts, targets, sect, "footerReference"))
        self.assertEqual((header, footer), (33, 33))
        # The header ends below where the footer starts.
        self.assertTrue(distance + 12 * header > page_height - distance - 12 * footer)
        parts, body, targets = load("E-header-taller-than-page")
        sect = body.find(f"{W}sectPr")
        self.assertIsNone(sect.find(f"{W}footerReference"))
        header = story_lines(story(parts, targets, sect, "headerReference"))
        self.assertEqual(header, 80)
        self.assertTrue(12 * header > page_height)
        parts, body, targets = load("E-header-space-before")
        sect = body.find(f"{W}sectPr")
        root = story(parts, targets, sect, "headerReference")
        first_paragraph = root.findall(f"{W}p")[0]
        self.assertEqual(first_paragraph.find(f"{W}pPr/{W}spacing").get(f"{W}before"), "480")
        self.assertIn("24 pt before", lines_of(first_paragraph)[0])
        header = story_lines(root)
        margin = rules.MARGIN / 20
        self.assertTrue(distance + 12 * header < margin < distance + 12 * header + 24)
        for name in ("E-header-no-room", "E-header-taller-than-page", "E-header-space-before"):
            _, body, _ = load(name)
            (paragraph,) = body.findall(f"{W}p")
            said = int(re.search(r"(\d+) lines", lines_of(paragraph)[0]).group(1))
            self.assertEqual(len(lines_of(paragraph)), said, name)

        # E-footer-tall-bottom: a footer of 8 lines and no header; each case a first line of
        # the height its label says and 52 lines of 12 pt, all without widow control. The
        # cases' 53rd lines end over the whole range E-header-tall leaves open.
        parts, body, targets = load("E-footer-tall-bottom")
        sect = body.find(f"{W}sectPr")
        self.assertIsNone(sect.find(f"{W}headerReference"))
        self.assertEqual(story_lines(story(parts, targets, sect, "footerReference")), 8)
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 2 * len(rules.FOOTER_FIRST_LINES))
        ends = []
        for n in range(len(rules.FOOTER_FIRST_LINES)):
            first, rest = paragraphs[2 * n : 2 * n + 2]
            label = lines_of(first)[0]
            height = int(re.fullmatch(rf"Case {n + 1:02d}: a first line of (\d+) pt, then 52 "
                                      r"lines of 12 pt", label).group(1))
            spacing = first.find(f"{W}pPr/{W}spacing")
            self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                             (str(height * 20), "exact"), label)
            self.assertEqual(rest.find(f"{W}pPr/{W}spacing").get(f"{W}line"), "240", label)
            self.assertEqual(len(lines_of(rest)), 52, label)
            for paragraph in (first, rest):
                self.assertFalse(flag(paragraph, "widowControl"), label)
                self.assertIsNotNone(paragraph.find(f"{W}pPr/{W}widowControl"), label)
            self.assertEqual(flag(first, "pageBreakBefore"), n > 0, label)
            ends.append(rules.MARGIN / 20 + height + 12 * 52)
        self.assertEqual(sorted(ends), ends)
        self.assertTrue(ends[0] <= 707.4 and ends[-1] >= 719.4, ends)

        # E-para-shading-borders: the borders and spacing each label names; the two pairs
        # touch, the other cases stand between unshaded paragraphs.
        _, body, _ = load("E-para-shading-borders")
        paragraphs = body.findall(f"{W}p")
        shaded = [p for p in paragraphs if p.find(f"{W}pPr/{W}shd") is not None]
        self.assertEqual(len(shaded), 7)
        for n, paragraph in enumerate(shaded, 1):
            label = lines_of(paragraph)[0]
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            sides = {c.tag.replace(W, ""): c.get(f"{W}space")
                     for c in paragraph.findall(f"{W}pPr/{W}pBdr/*")}
            expected = {}
            box = re.search(r"box border(?: (\d) pt from the text)?", label)
            if box:
                space = box.group(1) or "4"
                expected = {side: space for side in ("top", "left", "bottom", "right")}
            if "left border only, 4 pt" in label:
                expected = {"left": "4"}
            self.assertEqual(sides, expected, label)
            spacing = paragraph.find(f"{W}pPr/{W}spacing")
            values = (spacing.get(f"{W}before"), spacing.get(f"{W}after"))
            self.assertEqual(values, ("240" if "12 pt before" in label else None,
                                      "240" if "12 pt after" in label else None), label)
        places = [paragraphs.index(p) for p in shaded]
        self.assertEqual([b - a for a, b in zip(places, places[1:])], [2, 2, 2, 1, 2, 1])
        for first, second in ((shaded[3], shaded[4]), (shaded[5], shaded[6])):
            self.assertIn("first of two shaded paragraphs", lines_of(first)[0])
            self.assertIn("second of two shaded paragraphs", lines_of(second)[0])

        # E-number-formats: each section's numbers start where its label says, and each line
        # holds the field its text names.
        _, body, _ = load("E-number-formats")
        found = sections(body)
        self.assertEqual(len(found), len(rules.NUMBER_STARTS) + 3)
        for n, (paragraphs, sect) in enumerate(found, 1):
            label = lines_of(paragraphs[0])[0]
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            numbers = sect.find(f"{W}pgNumType")
            said = re.search(r"(Chicago )?page numbers restarted at (\d+)", label)
            if said:
                self.assertEqual(numbers.get(f"{W}start"), said.group(2), label)
                self.assertEqual(numbers.get(f"{W}fmt"), "chicago" if said.group(1) else None)
            else:
                self.assertIsNone(numbers, label)
            for paragraph in paragraphs[1:]:
                line = lines_of(paragraph)[0]
                instr = re.fullmatch(r"(.+?)( in German)?: 1", line)
                self.assertIsNotNone(instr, line)
                simple = [f.get(f"{W}instr") for f in paragraph.iter(f"{W}fldSimple")]
                codes = "".join(t.text for t in paragraph.iter(f"{W}instrText"))
                if instr.group(2):
                    # Every run of the field, its code too, is in German.
                    self.assertEqual((simple, codes), ([], f" {instr.group(1)} "), line)
                    field_runs = [r for r in paragraph.findall(f"{W}r")][1:]
                    self.assertEqual(len(field_runs), 5, line)
                    for r in field_runs:
                        self.assertEqual(r.find(f"{W}rPr/{W}lang").get(f"{W}val"), "de-DE")
                else:
                    self.assertEqual((simple, codes), ([f" {instr.group(1)} "], ""), line)
            if n <= len(rules.NUMBER_STARTS):
                switches = [lines_of(p)[0] for p in paragraphs[1:]
                            if "German" not in lines_of(p)[0]]
                self.assertEqual(switches, [f"PAGE \\* {s}: 1" for s in rules.NUMBER_SWITCHES])
        self.assertEqual(rules.NUMBER_STARTS, [0, 27, 53, 1665, 4000, 4999])
        self.assertEqual(rules.NUMBER_SWITCHES, [
            "Arabic", "ArabicDash", "ALPHABETIC", "alphabetic", "ROMAN", "roman", "Ordinal",
            "CardText", "OrdText", "Hex", "DollarText"])
        # Chicago numbers at 116 and 117 (MS-OI29500 2.1.548 k: nothing past 116), German on
        # the page numbered 27.
        chicago = [lines_of(paragraphs[0])[0] for paragraphs, _ in found
                   if "Chicago" in lines_of(paragraphs[0])[0]]
        self.assertEqual(chicago, ["Case 07: Chicago page numbers restarted at 116",
                                   "Case 08: Chicago page numbers restarted at 117"])
        german = [(lines_of(paragraphs[0])[0], lines_of(p)[0])
                  for paragraphs, _ in found for p in paragraphs if "German" in lines_of(p)[0]]
        self.assertEqual(german, [("Case 02: page numbers restarted at 27", f"PAGE \\* {s} in "
                                   "German: 1") for s in ("Ordinal", "OrdText", "CardText")])
        # 27 and 53 are two and three letters, 1665 is 65 (ECMA-376 §17.18.59, upperLetter).
        self.assertEqual([(n - 1) // 26 + 1 for n in (27, 53, 1665)], [2, 3, 65])

        # E-bold-missing: each sample is in the font, size and style its label names, after
        # a label in the document's default font.
        _, body, _ = load("E-bold-missing")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 14)
        seen = []
        for n, paragraph in enumerate(paragraphs, 1):
            label_run, sample = paragraph.findall(f"{W}r")
            label = "".join(t.text for t in label_run.iter(f"{W}t"))
            font, size, style = re.fullmatch(
                rf"Case {n:02d}: (Lucida Console|Impact) (\d+) pt (regular|bold|italic|bold "
                r"italic): ", label).groups()
            self.assertIsNone(label_run.find(f"{W}rPr"), label)
            props = sample.find(f"{W}rPr")
            self.assertEqual(props.find(f"{W}rFonts").get(f"{W}ascii"), font, label)
            self.assertEqual(props.find(f"{W}sz").get(f"{W}val"), str(int(size) * 2), label)
            self.assertEqual(props.find(f"{W}b") is not None, "bold" in style, label)
            self.assertEqual(props.find(f"{W}i") is not None, "italic" in style, label)
            seen.append((font, size, style))
        expected = [(24, "regular")] + [(size, "bold") for size in (8, 11, 24, 48)] + [
            (24, "italic"), (24, "bold italic")]
        self.assertEqual(seen, [(font, str(size), style) for font in ("Lucida Console", "Impact")
                                for size, style in expected])

        # E-soft-hyphen-font: a label paragraph, then the two halves in the default font with
        # the soft hyphen or the w:sym between them, in a narrow paragraph where the label
        # says "end of a line"; there the word is wider than the paragraph.
        _, body, _ = load("E-soft-hyphen-font")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 8)
        for n in range(4):
            label = lines_of(paragraphs[2 * n])[0]
            sample = paragraphs[2 * n + 1]
            self.assertTrue(label.startswith(f"Case {n + 1:02d}: "), label)
            first, middle, last = sample.findall(f"{W}r")
            for half in (first, last):
                self.assertIsNone(half.find(f"{W}rPr"), label)
                self.assertEqual(half.find(f"{W}t").text, "Hamburgefontsiv", label)
            soft = middle.find(f"{W}softHyphen")
            symbol = middle.find(f"{W}sym")
            if "w:sym" in label or (n == 3):
                self.assertIsNone(soft, label)
                self.assertEqual((symbol.get(f"{W}font"), symbol.get(f"{W}char")),
                                 ("Noto Sans", "F0AD"), label)
            else:
                self.assertIsNone(symbol, label)
                self.assertIsNotNone(soft, label)
                props = middle.find(f"{W}rPr")
                self.assertEqual(props.find(f"{W}rFonts").get(f"{W}ascii"), "Noto Sans")
                self.assertEqual(props.find(f"{W}sz").get(f"{W}val"), "40")
            ind = sample.find(f"{W}pPr/{W}ind")
            narrow = "end of a line" in label
            self.assertEqual(ind is not None, narrow, label)
            if narrow:
                self.assertEqual(int(ind.get(f"{W}right")), rules.TEXT_W - 3000, label)
            else:
                self.assertIn("middle of a line", label)

    def test_second_drawing_label_and_table_cases_have_the_markup_their_labels_name(self):
        def load(name):
            doc = next(doc for doc in self.docs if doc.name == name)
            parts = dict(rules.parts(doc))
            return doc, parts, ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")

        def props_of(element, path):
            """The children of a properties element as {tag: {attribute: value}}."""
            found = element.find(path)
            return {} if found is None else {
                c.tag.replace(W, ""): {k.replace(W, ""): v for k, v in c.attrib.items()}
                for c in found
            }

        def cases(name):
            """Per case: the label without its number, the sample runs (text, run
            properties, tab or not) and the w:pPr of the paragraph that holds them."""
            _, _, body = load(name)
            found, n = [], 0
            for paragraph in body.findall(f"{W}p"):
                runs = paragraph.findall(f"{W}r")
                first = "".join(t.text for t in runs[0].iter(f"{W}t")) if runs else ""
                sample = [("".join(t.text for t in r.iter(f"{W}t")), props_of(r, f"{W}rPr"),
                           r.find(f"{W}tab") is not None) for r in runs]
                if not first.startswith("Case "):
                    label, samples, _ = found[-1]
                    found[-1] = (label, samples + sample, paragraph.find(f"{W}pPr"))
                    continue
                n += 1
                self.assertTrue(first.startswith(f"Case {n:02d}: "), first)
                label = first.removeprefix(f"Case {n:02d}: ").rstrip(": ")
                found.append((label, sample[1:], paragraph.find(f"{W}pPr")))
            return found

        def tabs(p_pr):
            stops = [] if p_pr is None else p_pr.findall(f"{W}tabs/{W}tab")
            return [{k.replace(W, ""): v for k, v in t.attrib.items()} for t in stops]

        def spacing_of(p_pr):
            return props_of(p_pr, ".").get("spacing", {}) if p_pr is not None else {}

        size_24 = {"sz": {"val": "48"}, "szCs": {"val": "48"}}
        single = {"u": {"val": "single"}}

        # E-underline-24: every kind at 24 pt, then the three cases across runs.
        found = cases("E-underline-24")
        kinds = rules.UNDERLINES
        self.assertEqual(len(kinds), 17)
        for (label, samples, _), kind in zip(found, kinds):
            self.assertEqual(label, f"underline {kind} at 24 pt")
            ((_, tags, _),) = samples
            self.assertEqual(tags, {**size_24, "u": {"val": kind}}, label)
        rest = found[len(kinds):]
        self.assertEqual([label for label, _, _ in rest], [
            "single across runs of 11, 24 and 11 pt",
            "single under a superscript whose neighbours are not underlined",
            "double across runs of 11 and 24 pt",
        ])
        self.assertEqual([tags for _, tags, _ in rest[0][1]],
                         [single, {**size_24, **single}, single])
        self.assertEqual([tags for _, tags, _ in rest[1][1]],
                         [{}, {**single, "vertAlign": {"val": "superscript"}}, {}])
        double = {"u": {"val": "double"}}
        self.assertEqual([tags for _, tags, _ in rest[2][1]], [double, {**size_24, **double}])

        # E-superscript-sizes: every size its purpose names, twice: superscript and subscript.
        doc, _, _ = load("E-superscript-sizes")
        listed = re.search(r"at ([\d, ]+) and (\d+) pt", doc.purpose)
        sizes = [int(n) for n in listed.group(1).split(", ")] + [int(listed.group(2))]
        self.assertEqual(sizes, [8, 9, 10, 12, 16, 20, 36, 48])
        found = cases("E-superscript-sizes")
        self.assertEqual([label for label, _, _ in found],
                         [f"{kind} at {size} pt" for size in sizes
                          for kind in ("superscript", "subscript")])
        for label, (base, raised), _ in found:
            kind, size = re.fullmatch(r"(\w+) at (\d+) pt", label).groups()
            half = {"val": str(int(size) * 2)}
            self.assertEqual(base[1], {"sz": half, "szCs": half}, label)
            self.assertEqual(raised[1], {"sz": half, "szCs": half, "vertAlign": {"val": kind}})

        # E-auto-color-threshold: run shading of every grey between the ones where text stayed
        # black (404040) and turned white (333333), and of a red the two luma formulas put on
        # either side of their thresholds; then bar tabs on dark paragraph shading.
        found = cases("E-auto-color-threshold")
        fills = rules.AUTO_COLOR_THRESHOLD_FILLS
        self.assertEqual(len(found), len(fills) + 2)
        for (label, samples, p_pr), fill in zip(found, fills):
            self.assertEqual(label, f"run shading {fill}")
            ((_, tags, _),) = samples
            self.assertEqual(tags, {"shd": {"val": "clear", "color": "auto", "fill": fill}})
            self.assertIsNone(p_pr, label)
        greys = [int(fill[:2], 16) for fill in fills if fill == fill[:2] * 3]
        self.assertEqual(greys, list(range(0x34, 0x40)))
        # The red: black text by Rec. 601 luma (above 0.251), white by Rec. 709 (below 0.200).
        red = fills[-1]
        self.assertEqual(red[2:], "0000")
        level = int(red[:2], 16) / 255
        self.assertTrue(0.299 * level > 0.251 and 0.2126 * level < 0.200, red)
        for (label, _, p_pr), fill in zip(found[len(fills):], ("333333", "000000")):
            self.assertEqual(label, f"a bar tab on paragraph shading {fill}")
            self.assertEqual(tabs(p_pr), [{"val": "bar", "pos": "2880"}], label)
            self.assertEqual(p_pr.find(f"{W}shd").get(f"{W}fill"), fill, label)

        # E-highlight-tall: the spacing each label names, and the highlight.
        found = cases("E-highlight-tall")
        highlight = {"highlight": {"val": "darkYellow"}}
        expected = {
            "highlighted, 1.5 lines spacing": {"line": "360", "lineRule": "auto"},
            "highlighted, double spacing": {"line": "480", "lineRule": "auto"},
            "highlighted, at least 24 pt spacing": {"line": "480", "lineRule": "atLeast"},
            "highlighted, exact 24 pt spacing": {"line": "480", "lineRule": "exact"},
        }
        self.assertEqual([label for label, _, _ in found[:4]], list(expected))
        for label, samples, p_pr in found[:4]:
            self.assertEqual(spacing_of(p_pr), expected[label], label)
            self.assertEqual([tags for _, tags, _ in samples], [highlight], label)
        label, samples, p_pr = found[4]
        self.assertEqual(label, "highlighted 11 pt text on a line with a 24 pt run")
        self.assertEqual([tags for _, tags, _ in samples], [highlight, size_24])
        self.assertIsNone(p_pr)

        # E-underline-trailspace-margin: words, spaces and a word, all underlined, in a
        # paragraph after the label's, so the words start the line; the spaces end where
        # the label says, in Carlito, and the word after them cannot share their line.
        found = cases("E-underline-trailspace-margin")
        self.assertEqual(len(found), 4)
        _, _, body = load("E-underline-trailspace-margin")
        self.assertEqual([len(p.findall(f"{W}r")) for p in body.findall(f"{W}p")], [1] * 8)
        margin, edge = rules.TEXT_W / 20, (rules.PAGE_W - rules.MARGIN) / 20
        past = []
        for label, ((value, tags, _),), p_pr in found:
            words, count, where = re.fullmatch(
                r"(\d+) underlined words, (\d+) spaces and an underlined word, left aligned; "
                r"in Calibri 11 pt the spaces end (.+)", label).groups()
            words = " ".join(["underlined"] * int(words))
            self.assertEqual(value, words + " " * int(count) + "underlined")
            self.assertEqual(tags, single, label)
            self.assertIsNone(p_pr, label)
            end = carlito_width(words + " " * int(count))
            self.assertLess(carlito_width(words), margin, label)
            self.assertGreater(end + carlito_width("underlined"), margin, label)
            distance, side, beyond = re.fullmatch(
                r"(\d+) pt (before|past) the right margin(?:, (\d+) pt past the edge of the "
                r"page)?", where).groups()
            self.assertEqual(side, "past" if end > margin else "before", label)
            self.assertAlmostEqual(abs(end - margin), int(distance), delta=1, msg=label)
            self.assertEqual(beyond is not None, end > edge, label)
            if beyond is not None:
                self.assertAlmostEqual(end - edge, int(beyond), delta=1, msg=label)
            past.append(end - margin)
        # Before the margin, just past it, well past it, and past the edge of the page.
        self.assertTrue(past[0] < -5 and 5 < past[1] < 20 < past[2] < edge - margin < past[3])

        # E-tab-margin-alone in modes 15, 14 and 12: the same cases; each sample paragraph has
        # the stop its label names, and its tab is underlined where the label says so.
        in_margin, past_edge = rules.TEXT_W + 360, rules.PAGE_W - rules.MARGIN + 360
        for suffix in ("", "-14", "-12"):
            found = cases(f"E-tab-margin-alone{suffix}")
            self.assertEqual(len(found), 3, suffix)
            # Each label has a paragraph of its own, so the tab follows "before" alone.
            _, _, body = load(f"E-tab-margin-alone{suffix}")
            self.assertEqual([len(p.findall(f"{W}r")) for p in body.findall(f"{W}p")],
                             [1, 3] * 3, suffix)
            for label, samples, p_pr in found:
                place = re.search(r"a left stop 18 pt (into the right margin|past the right edge "
                                  r"of the page)", label).group(1)
                pos = in_margin if place == "into the right margin" else past_edge
                stop = {"val": "left", "pos": str(pos)}
                if "dot leader" in label:
                    stop = {"val": "left", "leader": "dot", "pos": str(pos)}
                self.assertEqual(tabs(p_pr), [stop], label)
                self.assertEqual([(value, is_tab) for value, _, is_tab in samples],
                                 [("before", False), ("", True), ("after", False)], label)
                underlined = samples[1][1] == single
                self.assertEqual(underlined, "tab underlined" in label, label)

        # E-list-label-height: each list case's level and mark have the sizes and underline
        # its label names; then two paragraphs outside any list.
        doc, parts, body = load("E-list-label-height")
        numbering = ElementTree.fromstring(parts["word/numbering.xml"])
        levels = {a.get(f"{W}abstractNumId"): a.find(f"{W}lvl")
                  for a in numbering.iter(f"{W}abstractNum")}
        instances = {n.get(f"{W}numId"): n.find(f"{W}abstractNumId").get(f"{W}val")
                     for n in numbering.iter(f"{W}num")}
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 6)
        size_20 = {"sz": {"val": "40"}, "szCs": {"val": "40"}}
        for n, paragraph in enumerate(paragraphs, 1):
            label = "".join(t.text for t in paragraph.iter(f"{W}t"))
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            mark = props_of(paragraph, f"{W}pPr/{W}rPr")
            num_id = paragraph.find(f"{W}pPr/{W}numPr/{W}numId")
            if label.endswith("no list, mark 20 pt") or label.endswith("no list, mark 11 pt"):
                self.assertIsNone(num_id, label)
                self.assertEqual(mark, size_20 if "20 pt" in label else {}, label)
                continue
            level = props_of(levels[instances[num_id.get(f"{W}val")]], f"{W}rPr")
            self.assertEqual(level, size_20 if "level 20 pt" in label else {}, label)
            expected = {}
            if "mark 20 pt" in label:
                expected = size_20
            if "mark underlined" in label:
                expected = single
            self.assertEqual(mark, expected, label)
        self.assertEqual(len(set(instances.values())), 4)
        self.assertEqual(list(numbering.iter(f"{W}lvlOverride")), [])

        # E-table-style-defaults-size: document defaults 12 pt and right-aligned, Normal 11 pt
        # and left-aligned, the table style Big 14 pt and centred; mode 15 with the setting
        # on, and mode 14.
        # The control: Normal right-aligned over defaults that leave the alignment out.
        for name, mode, normal_jc in (("E-table-style-defaults-size", 15, "left"),
                                      ("E-table-style-defaults-size-14", 14, "left"),
                                      ("E-table-style-defaults-size-right-14", 14, "right")):
            doc, parts, body = load(name)
            styles = ElementTree.fromstring(parts["word/styles.xml"])
            defaults = props_of(styles, f"{W}docDefaults/{W}rPrDefault/{W}rPr")
            self.assertEqual((defaults["sz"], defaults["szCs"]), ({"val": "24"}, {"val": "24"}))
            defaults = props_of(styles, f"{W}docDefaults/{W}pPrDefault/{W}pPr")
            self.assertEqual(defaults.get("jc"), {"val": "right"} if normal_jc == "left" else None,
                             name)
            normal = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Normal")
            self.assertEqual(props_of(normal, f"{W}rPr"), {"sz": {"val": "22"},
                                                           "szCs": {"val": "22"}}, name)
            self.assertEqual(props_of(normal, f"{W}pPr"), {"jc": {"val": normal_jc}}, name)
            big = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Big")
            self.assertEqual(props_of(big, f"{W}rPr"), {"sz": {"val": "28"},
                                                        "szCs": {"val": "28"}}, name)
            self.assertEqual(props_of(big, f"{W}pPr"), {"jc": {"val": "center"}}, name)
            self.assertEqual(doc.mode, mode)
            label = "".join(t.text for t in body.find(f"{W}p").iter(f"{W}t"))
            if normal_jc == "left":
                self.assertIn("document defaults 12 pt and right-aligned, Normal 11 pt and "
                              "left-aligned", label)
            else:
                self.assertIn("document defaults 12 pt, Normal 11 pt and right-aligned", label)
            # The table is in Big, and its cells' text is short enough that left, centre and
            # right put it in different places.
            (table,) = body.findall(f"{W}tbl")
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "Big")
            for cell in table.iter(f"{W}tc"):
                width = int(cell.find(f"{W}tcPr/{W}tcW").get(f"{W}w")) / 20
                value = "".join(t.text for t in cell.iter(f"{W}t"))
                self.assertLess(carlito_width(value, 14), width / 3, value)
                # Nothing but the styles sizes and aligns the cells' text.
                self.assertIsNone(cell.find(f"{W}p/{W}pPr"), value)
                self.assertIsNone(cell.find(f"{W}p/{W}r/{W}rPr"), value)

        def table_styles(parts):
            styles = ElementTree.fromstring(parts["word/styles.xml"])
            return {s.get(f"{W}styleId"): s for s in styles.iter(f"{W}style")
                    if s.get(f"{W}type") == "table"}

        def formats(style):
            return [p.get(f"{W}type") for p in style.findall(f"{W}tblStylePr")]

        def look_of(table):
            look = table.find(f"{W}tblPr/{W}tblLook")
            return {k.replace(W, ""): v for k, v in look.attrib.items()}

        def band_size(style, kind):
            found = style.find(f"{W}tblPr/{W}tblStyle{kind}BandSize")
            return None if found is None else found.get(f"{W}val")

        def shape(table):
            rows = table.findall(f"{W}tr")
            return len(rows), len(rows[0].findall(f"{W}tc"))

        def header_rows(table):
            return [n for n, row in enumerate(table.findall(f"{W}tr"), 1)
                    if row.find(f"{W}trPr/{W}tblHeader") is not None]

        on = {"firstRow": "1", "lastRow": "1", "firstColumn": "1", "lastColumn": "1",
              "noHBand": "1", "noVBand": "1"}
        off = {key: "0" for key in on} | {"noHBand": "1", "noVBand": "1"}

        # Every conditional format has a text colour and a grey of its own.
        colours = {kind: (color, fill) for kind, color, fill in rules.CONDITIONS}
        self.assertEqual(len(set(colours.values())), len(colours))

        def format_colours(found):
            color, fill = found.find(f"{W}rPr/{W}color"), found.find(f"{W}tcPr/{W}shd")
            return (None if color is None else color.get(f"{W}val"),
                    None if fill is None else fill.get(f"{W}fill"))

        # E-table-style-rows-cols: a style without corner formats, then band formats only,
        # with a first or a last row or column on; bands by one.
        _, parts, body = load("E-table-style-rows-cols")
        styles = table_styles(parts)
        self.assertEqual(formats(styles["NoCorners"]),
                         ["firstRow", "lastRow", "firstCol", "lastCol"])
        self.assertEqual(formats(styles["RowBandsOnly"]), ["band1Horz", "band2Horz"])
        self.assertEqual(formats(styles["ColBandsOnly"]), ["band1Vert", "band2Vert"])
        self.assertEqual((band_size(styles["RowBandsOnly"], "Row"),
                          band_size(styles["RowBandsOnly"], "Col")), ("1", None))
        self.assertEqual((band_size(styles["ColBandsOnly"], "Row"),
                          band_size(styles["ColBandsOnly"], "Col")), (None, "1"))
        tables = body.findall(f"{W}tbl")
        found = cases("E-table-style-rows-cols")
        expected = [
            ("NoCorners", on, (5, 5)),
            ("RowBandsOnly", off | {"firstRow": "1", "noHBand": "0"}, (6, 3)),
            ("ColBandsOnly", off | {"firstColumn": "1", "noVBand": "0"}, (3, 6)),
            # The last row or column is the fourth: band 2 if the bands count it.
            ("RowBandsOnly", off | {"lastRow": "1", "noHBand": "0"}, (4, 3)),
            ("ColBandsOnly", off | {"lastColumn": "1", "noVBand": "0"}, (3, 4)),
        ]
        self.assertEqual(len(tables), len(expected))
        self.assertEqual(len(found), len(expected))
        for (label, _, _), table, (style, look, size) in zip(found, tables, expected):
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), style)
            self.assertEqual(look_of(table), look, label)
            self.assertEqual(shape(table), size, label)
            if style != "NoCorners":
                kind = "row" if style == "RowBandsOnly" else "column"
                which = "first" if look[f"first{kind.title()}"] == "1" else "last"
                self.assertEqual(label, f"a style with {kind} band formats only; {which} {kind} "
                                 f"flag on, {kind} bands on")

        # E-table-style-header-rows-3: three header rows of 70, a first-row format with a
        # 3 pt bottom border, row bands by one; 70 rows of at least 12 pt are more than a
        # page. The setting on and off in mode 15, and mode 14, which has none.
        for suffix, mode, values in (("on", 15, {"differentiateMultirowTableHeaders": 1}),
                                     ("off", 15, {"differentiateMultirowTableHeaders": 0}),
                                     ("14", 14, {})):
            doc, parts, body = load(f"E-table-style-header-rows-3-{suffix}")
            self.assertEqual((doc.mode, dict(doc.compat_values)), (mode, values))
            style = table_styles(parts)["ThreeHeaders"]
            self.assertEqual(formats(style), ["firstRow", "band1Horz", "band2Horz"])
            self.assertEqual(band_size(style, "Row"), "1")
            for found in style.findall(f"{W}tblStylePr"):
                self.assertEqual(format_colours(found), colours[found.get(f"{W}type")], suffix)
            first = style.find(f"{W}tblStylePr")
            bottom = first.find(f"{W}tcPr/{W}tcBorders/{W}bottom")
            self.assertEqual((bottom.get(f"{W}val"), bottom.get(f"{W}sz")), ("single", "24"))
            (table,) = body.findall(f"{W}tbl")
            self.assertEqual(shape(table), (70, 3))
            self.assertEqual(header_rows(table), [1, 2, 3])
            self.assertEqual(look_of(table), off | {"firstRow": "1", "noHBand": "0"})
            self.assertTrue(70 * 12 > rules.PAGE_H / 20 - 2 * rules.MARGIN / 20)

        # E-table-style-header-rows-format: the header rows each label names, the format of
        # the style each table is in, and the flags its label names.
        _, parts, body = load("E-table-style-header-rows-format")
        styles = table_styles(parts)
        self.assertEqual(formats(styles["HeaderBorders"]), ["firstRow"])
        self.assertEqual(formats(styles["HeaderCorners"]),
                         ["firstRow", "firstCol", "lastCol", "neCell", "nwCell"])
        self.assertEqual(formats(styles["HeaderBands"]), ["firstRow", "band1Horz", "band2Horz"])
        self.assertEqual(band_size(styles["HeaderBands"], "Row"), "1")
        for style_id in ("HeaderBorders", "HeaderCorners", "HeaderBands"):
            for found in styles[style_id].findall(f"{W}tblStylePr"):
                self.assertEqual(format_colours(found), colours[found.get(f"{W}type")], style_id)
        # The first-row format's borders differ from the style's own, which are all single
        # and ½ pt, and from each other.
        own = styles["HeaderBorders"].find(f"{W}tblPr/{W}tblBorders")
        self.assertEqual({(b.get(f"{W}val"), b.get(f"{W}sz")) for b in own}, {("single", "4")})
        format_borders = styles["HeaderBorders"].find(f"{W}tblStylePr/{W}tcPr/{W}tcBorders")
        self.assertEqual({b.tag.replace(W, ""): (b.get(f"{W}val"), b.get(f"{W}sz"))
                          for b in format_borders},
                         {"top": ("double", "4"), "bottom": ("single", "24"),
                          "insideH": ("dotted", "8")})
        tables = body.findall(f"{W}tbl")
        found = cases("E-table-style-header-rows-format")
        expected = [
            ("HeaderBorders", off | {"firstRow": "1"}, (4, 3)),
            ("HeaderCorners", off | {"firstRow": "1", "firstColumn": "1", "lastColumn": "1"},
             (4, 4)),
            ("HeaderBands", off | {"firstRow": "1", "noHBand": "0"}, (6, 3)),
            ("HeaderBands", off | {"noHBand": "0"}, (6, 3)),
        ]
        self.assertEqual(len(tables), len(expected))
        self.assertEqual(len(found), len(expected))
        for (label, _, _), table, (style, look, size) in zip(found, tables, expected):
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), style)
            self.assertEqual(look_of(table), look, label)
            self.assertEqual(shape(table), size, label)
            named = re.match(r"rows (\d) and (\d) are header rows", label).groups()
            self.assertEqual(header_rows(table), [int(n) for n in named], label)
            self.assertEqual("first row flag off" in label, look["firstRow"] == "0", label)
            self.assertEqual("no bands" in label, look["noHBand"] == "1", label)
            self.assertEqual("row bands on" in label, look["noHBand"] == "0", label)
        self.assertEqual(header_rows(tables[2]), [1, 3])

        # E-table-style-two-defaults: Normal Table and two styles of their own are marked
        # w:default; each of the two gives the table a colour and a grey; the table names
        # no style.
        _, parts, body = load("E-table-style-two-defaults")
        styles = ElementTree.fromstring(parts["word/styles.xml"]).iter(f"{W}style")
        marked = [s for s in styles if s.get(f"{W}type") == "table"
                  and s.get(f"{W}default") == "1"]
        self.assertEqual([s.get(f"{W}styleId") for s in marked],
                         ["TableNormal", "FirstDefault", "SecondDefault"])
        looks = [(s.find(f"{W}rPr/{W}color").get(f"{W}val"),
                  s.find(f"{W}tcPr/{W}shd").get(f"{W}fill")) for s in marked[1:]]
        self.assertEqual(looks, [("C00000", "D9D9D9"), ("0070C0", "A6A6A6")])
        self.assertIsNone(marked[0].find(f"{W}tcPr"))
        (table,) = body.findall(f"{W}tbl")
        self.assertIsNone(table.find(f"{W}tblPr/{W}tblStyle"))
        ((label, _, _),) = cases("E-table-style-two-defaults")
        self.assertIn("FirstDefault (red text, light grey) and SecondDefault (blue text, dark "
                      "grey)", label)

        def margins(element):
            return {c.tag.replace(W, ""): (c.get(f"{W}w"), c.get(f"{W}type"))
                    for c in ([] if element is None else element)}

        def fixed(table):
            return table.find(f"{W}tblPr/{W}tblLayout").get(f"{W}type") == "fixed"

        def wraps(cell):
            """Whether the cell's text is wider than the cell, in Carlito 11 pt."""
            width = int(cell.find(f"{W}tcPr/{W}tcW").get(f"{W}w")) / 20
            return carlito_width("".join(t.text for t in cell.iter(f"{W}t"))) > width

        # E-table-cell-margins: the table's margins of 5 pt, and each cell's own margins of
        # the type its text names; fixed widths, and text that wraps in each cell.
        _, _, body = load("E-table-cell-margins")
        (table,) = body.findall(f"{W}tbl")
        self.assertTrue(fixed(table))
        self.assertTrue(all(wraps(cell) for cell in table.iter(f"{W}tc")))
        five = ("100", "dxa")
        self.assertEqual(margins(table.find(f"{W}tblPr/{W}tblCellMar")),
                         {side: five for side in rules.SIDES})
        cells = table.findall(f"{W}tr/{W}tc")
        self.assertEqual(len(cells), 4)
        expected = [("pct", "500"), ("auto", "200"), ("nil", "0"), None]
        for cell, want in zip(cells, expected):
            value = "".join(t.text for t in cell.iter(f"{W}t"))
            own = margins(cell.find(f"{W}tcPr/{W}tcMar"))
            if want is None:
                self.assertTrue(value.startswith("no cell margins of its own"), value)
                self.assertEqual(own, {})
            else:
                kind, width = want
                self.assertTrue(value.startswith(f"cell margins of type {kind}: "), value)
                self.assertEqual(own, {side: (width, kind) for side in rules.SIDES})

        # E-table-cell-margins-nil: one table per side, whose only cell margin is that side,
        # of type nil, in a style whose margin on that side differs from 0 and from Normal
        # Table's, so the side shows whether Word ignores nil.
        found = cases("E-table-cell-margins-nil")
        _, parts, body = load("E-table-cell-margins-nil")
        styles = {s.get(f"{W}styleId"): s
                  for s in ElementTree.fromstring(parts["word/styles.xml"]).iter(f"{W}style")}
        normal = margins(styles["TableNormal"].find(f"{W}tblPr/{W}tblCellMar"))
        style = margins(styles["Margins10"].find(f"{W}tblPr/{W}tblCellMar"))
        tables = body.findall(f"{W}tbl")
        self.assertEqual(len(tables), 4)
        self.assertEqual(len(found), 4)
        for (label, _, _), table, side in zip(found, tables, rules.SIDES):
            points = int(re.fullmatch(rf"the table's {side} cell margin of type nil; the style "
                                      r"Margins10 has (\d+) pt on every side", label).group(1))
            self.assertEqual(table.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val"), "Margins10")
            self.assertEqual(margins(table.find(f"{W}tblPr/{W}tblCellMar")), {side: ("0", "nil")})
            self.assertEqual(style[side], (str(points * 20), "dxa"), label)
            self.assertNotIn(int(style[side][0]), (0, int(normal[side][0])), label)
            self.assertTrue(fixed(table))
            self.assertTrue(all(wraps(cell) for cell in table.iter(f"{W}tc")), label)

        # E-table-float-align: each table floats by the one alignment its label names.
        _, _, body = load("E-table-float-align")
        tables = body.findall(f"{W}tbl")
        found = cases("E-table-float-align")
        self.assertEqual(len(tables), 2)
        placed = []
        for (label, _, p_pr), table in zip(found, tables):
            attribute, value = re.search(r"only w:(tblp[XY]Spec) (\w+)", label).groups()
            attributes = table.find(f"{W}tblPr/{W}tblpPr").attrib
            width = table.find(f"{W}tblPr/{W}tblW")
            self.assertEqual((width.get(f"{W}w"), width.get(f"{W}type")), ("4000", "dxa"))
            self.assertLess(4000, rules.TEXT_W / 2)
            self.assertEqual({k.replace(W, ""): v for k, v in attributes.items()},
                             {attribute: value}, label)
            placed.append((attribute, value))
        # #172's case 11 asks about these two.
        self.assertEqual(placed, [("tblpYSpec", "bottom"), ("tblpXSpec", "center")])
        labels = [p for p in body.findall(f"{W}p")
                  if "".join(t.text for t in p.iter(f"{W}t")).startswith("Case ")]
        self.assertEqual([p.find(f"{W}pPr/{W}pageBreakBefore") is not None for p in labels],
                         [False, True])
        # Each table comes right after its label, and text after it.
        children = list(body)
        for label, table in zip(labels, tables):
            self.assertIs(children[children.index(label) + 1], table)
            after = children[children.index(table) + 1]
            text = "".join(t.text for t in after.iter(f"{W}t"))
            self.assertTrue(text.startswith("Text around"))
            # Enough text to flow around the table for several lines.
            self.assertGreater(carlito_width(text), 5 * rules.TEXT_W / 20)

        # E-bold-italic-missing: each sample is in the font, size and style its label names.
        _, _, body = load("E-bold-italic-missing")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 16)
        styles_seen = set()
        for n, paragraph in enumerate(paragraphs, 1):
            label_run, sample = paragraph.findall(f"{W}r")
            label = "".join(t.text for t in label_run.iter(f"{W}t"))
            font, size, style = re.fullmatch(
                rf"Case {n:02d}: (Garamond|Liberation Sans) (11|20) pt (regular|italic|bold|bold "
                r"italic): ", label).groups()
            styles_seen.add((font, size, style))
            self.assertIsNone(label_run.find(f"{W}rPr"), label)
            props = props_of(sample, f"{W}rPr")
            self.assertEqual(props["rFonts"]["ascii"], font, label)
            self.assertEqual(props["sz"], {"val": str(int(size) * 2)}, label)
            self.assertEqual("b" in props, "bold" in style, label)
            self.assertEqual("i" in props, "italic" in style, label)
        self.assertEqual(len(styles_seen), 16)

        # E-list-level-linked-no-level and -defaults: each case's paragraph is in the style
        # its label names and nothing else; the style and the styles it is based on give the
        # instance and the level the label says; level 2 of that instance's definition, and
        # no other level, names the style; each level renders a label and an indent of its
        # own.
        def list_parts(name):
            _, parts, body = load(name)
            styles = {s.get(f"{W}styleId"): s for s in
                      ElementTree.fromstring(parts["word/styles.xml"]).iter(f"{W}style")}
            numbering = ElementTree.fromstring(parts["word/numbering.xml"])
            definitions = {a.get(f"{W}abstractNumId"): a
                           for a in numbering.iter(f"{W}abstractNum")}
            instances = {n.get(f"{W}numId"): definitions[n.find(f"{W}abstractNumId").get(
                f"{W}val")] for n in numbering.iter(f"{W}num")}
            return parts, styles, numbering, instances, body.findall(f"{W}p")

        def num_pr_of(element, path):
            found = element.find(path)
            return {} if found is None else {
                c.tag.replace(W, ""): c.get(f"{W}val") for c in found}

        def inherited(styles, style_id):
            """The w:numPr values the style gives, itself or through w:basedOn."""
            values = {}
            while style_id is not None:
                for key, value in num_pr_of(styles[style_id], f"{W}pPr/{W}numPr").items():
                    values.setdefault(key, value)
                based = styles[style_id].find(f"{W}basedOn")
                style_id = None if based is None else based.get(f"{W}val")
            return values

        def first_label(levels, lvl):
            """The label the level renders for the first item of each level: every %N its
            template holds becomes 1 in the number format of level N - 1."""
            ones = {"decimal": "1", "lowerLetter": "a", "upperLetter": "A", "lowerRoman": "i",
                    "upperRoman": "I"}
            formats = [ones[level.find(f"{W}numFmt").get(f"{W}val")] for level in levels]
            return re.sub(r"%([1-9])", lambda m: formats[int(m.group(1)) - 1],
                          lvl.find(f"{W}lvlText").get(f"{W}val"))

        def check_list_case(styles, instances, paragraph, style_id, label):
            self.assertEqual(props_of(paragraph, f"{W}pPr"), {"pStyle": {"val": style_id}})
            instance, level = re.search(r"gives instance (\d+) and (?:no level|level (\d+))",
                                        label).groups()
            given = {"numId": instance} | ({"ilvl": level} if level is not None else {})
            self.assertEqual(inherited(styles, style_id), given, label)
            naming = [(lvl.get(f"{W}ilvl"), definition is instances[instance])
                      for definition in instances.values() for lvl in definition.iter(f"{W}lvl")
                      if num_pr_of(lvl, ".").get("pStyle") == style_id]
            self.assertEqual(naming, [("2", True)], label)
            self.assertRegex(label, rf"; level 2 names (the style|{style_id})$")
            levels = instances[instance].findall(f"{W}lvl")
            self.assertEqual(len({first_label(levels, lvl) for lvl in levels}), len(levels), label)
            self.assertEqual(len({lvl.find(f"{W}pPr/{W}ind").get(f"{W}left") for lvl in levels}),
                             len(levels), label)
            return levels

        _, styles, _, instances, paragraphs = list_parts("E-list-level-linked-no-level")
        self.assertEqual(len(paragraphs), 4)
        labels = ["".join(t.text for t in p.iter(f"{W}t")) for p in paragraphs]
        for n, label in enumerate(labels, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
        # Case 01 and its second paragraph, in the first list: lower-case letters.
        levels = check_list_case(styles, instances, paragraphs[0], "LinkedNoLevel",
                                 labels[0])
        self.assertEqual([(lvl.find(f"{W}numFmt").get(f"{W}val"),
                           lvl.find(f"{W}lvlText").get(f"{W}val")) for lvl in levels],
                         [("lowerLetter", "%1)"), ("lowerLetter", "(%2)"),
                          ("lowerLetter", "[%3]")])
        self.assertTrue(labels[1].endswith("a second paragraph in the same style"))
        self.assertEqual(props_of(paragraphs[1], f"{W}pPr"), {"pStyle": {"val": "LinkedNoLevel"}})
        # Case 03: level 9, past the last of nine levels.
        levels = check_list_case(styles, instances, paragraphs[2], "LinkedLevel9",
                                 labels[2])
        self.assertIn("level 9, past the last of its nine levels", labels[2])
        self.assertEqual([lvl.get(f"{W}ilvl") for lvl in levels], [str(i) for i in range(9)])
        # Case 04: a style of nothing of its own, based on one that gives level 0.
        levels = check_list_case(styles, instances, paragraphs[3], "LinkedBasedOn",
                                 labels[3])
        self.assertIn("LinkedBasedOn writes nothing and is based on LinkedBase", labels[3])
        based_on = styles["LinkedBasedOn"]
        self.assertEqual([c.tag.replace(W, "") for c in based_on], ["name", "basedOn"])
        self.assertEqual(based_on.find(f"{W}basedOn").get(f"{W}val"), "LinkedBase")
        self.assertEqual(num_pr_of(styles["LinkedBase"], f"{W}pPr/{W}numPr"),
                         {"ilvl": "0", "numId": "3"})
        self.assertEqual(len(levels), 3)
        # The three lists use definitions of their own.
        self.assertEqual(len({id(d) for d in instances.values()}), 3)

        # E-list-level-linked-defaults: the document defaults give level 1 and no list.
        parts, styles, _, instances, paragraphs = list_parts("E-list-level-linked-defaults")
        defaults = ElementTree.fromstring(parts["word/styles.xml"]).find(
            f"{W}docDefaults/{W}pPrDefault/{W}pPr")
        # Level 1: neither the level that names the style nor level 0.
        self.assertEqual(num_pr_of(defaults, f"{W}numPr"), {"ilvl": "1"})
        doc = next(doc for doc in self.docs if doc.name == "E-list-level-linked-defaults")
        self.assertIn("the document defaults give level 1 and level 2 of the list names the style",
                      doc.purpose)
        labels = ["".join(t.text for t in p.iter(f"{W}t")) for p in paragraphs]
        self.assertEqual(len(paragraphs), 2)
        self.assertIn("the document defaults give level 1", labels[0])
        check_list_case(styles, instances, paragraphs[0], "LinkedDefaults", labels[0])
        self.assertTrue(labels[1].startswith("Case 02: a paragraph in Normal, which has level 1 "
                                             "from the document defaults but no list"))
        self.assertIsNone(paragraphs[1].find(f"{W}pPr"))

    def test_table_autofit_and_page_cases_have_the_markup_their_labels_name(self):
        # #368: table autofit, rows across pages and repeated header rows.
        def body(name):
            doc = next(doc for doc in self.docs if doc.name == name)
            return ElementTree.fromstring(
                dict(rules.parts(doc))["word/document.xml"]).find(f"{W}body")

        def attrs(element, path):
            found = element.find(path)
            return None if found is None else {
                k.replace(W, ""): v for k, v in found.attrib.items()}

        def labelled_tables(name):
            """{case number: its table}, from the "Case NN:" paragraph before each table."""
            found, number = {}, None
            for child in body(name):
                if child.tag == f"{W}p":
                    words = "".join(t.text or "" for t in child.iter(f"{W}t"))
                    match = re.match(r"Case (\d\d): ", words)
                    number = int(match.group(1)) if match else number
                elif child.tag == f"{W}tbl":
                    found[number] = child
            return found

        def cell_widths(tbl):
            return [attrs(tc, f"{W}tcPr/{W}tcW") for tc in tbl.find(f"{W}tr").findall(f"{W}tc")]

        tables = labelled_tables("E-table-autofit-15")
        self.assertEqual(sorted(tables), [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12])
        for n, tbl in tables.items():
            fixed = attrs(tbl, f"{W}tblPr/{W}tblLayout")
            self.assertEqual(fixed, {"type": "fixed"} if n == 10 else None, n)
        self.assertEqual(attrs(tables[1], f"{W}tblPr/{W}tblW"), {"w": "0", "type": "auto"})
        self.assertEqual(cell_widths(tables[1]), [None] * 3)
        expected = {2: ("5000", "pct", "0", "auto"), 3: ("0", "auto", "1440", "dxa"),
                    4: ("0", "auto", "4000", "dxa"), 5: ("0", "auto", "2000", "pct")}
        for name in ("E-table-autofit-15", "E-table-autofit-14", "E-table-autofit-constrained-14",
                     "E-table-autofit-grow-14"):
            found = labelled_tables(name)
            for n, (tbl_w, tbl_type, tc_w, tc_type) in expected.items():
                with self.subTest(name, case=n):
                    self.assertEqual(attrs(found[n], f"{W}tblPr/{W}tblW"),
                                     {"w": tbl_w, "type": tbl_type})
                    self.assertEqual(cell_widths(found[n]), [{"w": tc_w, "type": tc_type}] * 3)
        # Cases 11 and 12, which the settings of mode 14 act on (ISO/IEC 29500 §17.15.3), in
        # every autofit document: minimum widths wider than the text width, and a table
        # beside a floating picture with square wrap.
        v = "{urn:schemas-microsoft-com:vml}"
        for name in ("E-table-autofit-15", "E-table-autofit-14", "E-table-autofit-constrained-14",
                     "E-table-autofit-grow-14"):
            found = labelled_tables(name)
            with self.subTest(name):
                self.assertEqual(sorted(found)[-2:], [11, 12])
                words = ["".join(t.text for t in tc.iter(f"{W}t"))
                         for tc in found[11].find(f"{W}tr").findall(f"{W}tc")]
                self.assertEqual(words, [rules.AUTOFIT_WORD] * 3)
                # Calibri's twin Carlito: three of the word are wider than the text width.
                self.assertGreater(3 * carlito_width(rules.AUTOFIT_WORD), rules.TEXT_W / 20)
                children = list(body(name))
                labels = ["".join(t.text or "" for t in c.iter(f"{W}t")) for c in children]
                at = next(i for i, text in enumerate(labels) if text.startswith("Case 12: "))
                self.assertEqual(children[at + 2].tag, f"{W}tbl")
                shape = children[at + 1].find(f".//{v}shape")
                self.assertIn("position:absolute", shape.get("style"))
                style = dict(i.split(":", 1) for i in shape.get("style").split(";"))
                self.assertEqual((style["margin-left"], style["margin-top"], style["width"],
                                  style["height"], style["mso-position-horizontal-relative"],
                                  style["mso-position-vertical-relative"]),
                                 ("0", "0", "216pt", "108pt", "margin", "text"))
                # The table must be narrowed to fit beside the picture: its content, the
                # widest text of each column with 5.4 pt cell margins on each side, is wider
                # than the room the picture leaves, and its longest words are not.
                tbl = children[at + 2]
                self.assertIsNone(tbl.find(f"{W}tblPr/{W}tblLayout"))
                # No preferred width anywhere: the only kind of table Word narrows to fit
                # beside a floating object (MS-OI29500 2.1.1777).
                self.assertEqual(attrs(tbl, f"{W}tblPr/{W}tblW"), {"w": "0", "type": "auto"})
                self.assertEqual({tuple(attrs(tc, f"{W}tcPr/{W}tcW").items())
                                  for tc in tbl.iter(f"{W}tc")},
                                 {(("w", "0"), ("type", "auto"))})
                columns = zip(*[["".join(t.text for t in tc.iter(f"{W}t"))
                                 for tc in tr.findall(f"{W}tc")] for tr in tbl.findall(f"{W}tr")])
                content = sum(max(carlito_width(t) for t in col) + 10.8 for col in columns)
                # The room beside the picture, less the 9 pt wrap distance Word writes on
                # its VML shapes.
                room = rules.TEXT_W / 20 - 216 - 9
                self.assertGreater(content, room)
                words = [w for tr in tbl.findall(f"{W}tr") for tc in tr.findall(f"{W}tc")
                         for w in "".join(t.text for t in tc.iter(f"{W}t")).split()]
                self.assertLess(3 * (max(carlito_width(w) for w in words) + 10.8), room)
                self.assertEqual(shape.find("{urn:schemas-microsoft-com:office:word}wrap")
                                 .get("type"), "square")
        # Case 3 sums to less than the text width, case 4 to more, case 5 to 120 %.
        self.assertLess(3 * 1440, rules.TEXT_W)
        self.assertGreater(3 * 4000, rules.TEXT_W)
        # Case 6: the long word alone in a narrow column; case 10: the same word, fixed.
        for n, column in ((6, "720"), (10, "1440")):
            first = tables[n].find(f"{W}tr/{W}tc")
            self.assertEqual(attrs(first, f"{W}tcPr/{W}tcW")["w"], column)
            self.assertEqual("".join(t.text for t in first.iter(f"{W}t")), rules.AUTOFIT_WORD)
        self.assertNotIn(" ", rules.AUTOFIT_WORD)
        # Case 7: a nested table in the first cell; case 8: a spanning cell of 300 pt.
        self.assertIsNotNone(tables[7].find(f"{W}tr/{W}tc/{W}tbl"))
        first_row = tables[8].find(f"{W}tr/{W}tc")
        self.assertEqual(attrs(first_row, f"{W}tcPr/{W}gridSpan"), {"val": "2"})
        self.assertEqual(attrs(first_row, f"{W}tcPr/{W}tcW"), {"w": "6000", "type": "dxa"})

        def only_table(name):
            (tbl,) = body(name).findall(f"{W}tbl")
            borders = tbl.find(f"{W}tblPr/{W}tblBorders")
            self.assertEqual({b.get(f"{W}sz") for b in borders}, {"48"}, name)
            return tbl

        def lines_before_table(name):
            return sum(1 for child in body(name).iter() if child.tag == f"{W}t"
                       and (child.text or "").startswith("Filler"))

        for name, cant_split, lines, filler in (
            ("E-table-row-split", False, 40, 30),
            ("E-table-row-cant-split", True, 40, 30),
            ("E-table-row-cant-split-tall", True, 80, 0),
        ):
            with self.subTest(name):
                rows = only_table(name).findall(f"{W}tr")
                self.assertEqual(rows[2].find(f"{W}trPr/{W}cantSplit") is not None, cant_split)
                self.assertEqual(len(rows[2].find(f"{W}tc").findall(f"{W}p")), lines)
                self.assertEqual(lines_before_table(name), filler)
        rows = only_table("E-table-header-repeat").findall(f"{W}tr")
        self.assertEqual(len(rows), 62)
        self.assertEqual([r.find(f"{W}trPr/{W}tblHeader") is not None for r in rows],
                         [True, True] + [False] * 60)
        rows = only_table("E-table-header-repeat-tall").findall(f"{W}tr")
        self.assertEqual([r.find(f"{W}trPr/{W}tblHeader") is not None for r in rows],
                         [True, True] + [False] * 60)
        self.assertEqual([len(r.find(f"{W}tc").findall(f"{W}p")) for r in rows[:2]], [35, 35])
        nested = only_table("E-table-row-split-nested").find(f"{W}tr/{W}tc/{W}tbl")
        self.assertEqual(len(nested.findall(f"{W}tr")), 30)
        self.assertEqual(lines_before_table("E-table-row-split-nested"), 30)
        # Rows of exact height whose content is taller than the row (the maintainer's
        # addition to #368).
        exact = labelled_tables("E-table-row-exact-height")
        self.assertEqual(sorted(exact), [1, 2, 3, 4, 5, 6])
        rows = {n: tbl.findall(f"{W}tr")[1] for n, tbl in exact.items()}
        self.assertEqual({n: attrs(r, f"{W}trPr/{W}trHeight") for n, r in rows.items()},
                         {1: {"val": "600", "hRule": "exact"}, 2: {"val": "160", "hRule": "exact"},
                          **{n: {"val": "400", "hRule": "exact"} for n in (3, 4, 5, 6)}})
        self.assertEqual(len(rows[1].find(f"{W}tc").findall(f"{W}p")), 5)
        for n, align in ((3, None), (4, {"val": "center"}), (5, {"val": "bottom"})):
            first = rows[n].find(f"{W}tc")
            self.assertEqual(attrs(first, f"{W}tcPr/{W}vAlign"), align, n)
            self.assertEqual(attrs(first, f"{W}p/{W}r/{W}rPr/{W}sz"), {"val": "56"}, n)
        shape = rows[6].find(f"{W}tc/{W}p/{W}r/{W}pict/{v}shape")
        self.assertIn("height:60pt", shape.get("style"))

    def test_vml_picture_cases_have_the_markup_their_labels_name(self):
        v = "{urn:schemas-microsoft-com:vml}"
        r_ns = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
        doc = next(doc for doc in self.docs if doc.name == "E-vml-pictures")
        parts = dict(rules.parts(doc))
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        shapes = list(body.iter(f"{v}shape"))
        styles = [dict(item.split(":", 1) for item in shape.get("style").split(";"))
                  for shape in shapes]
        self.assertEqual([s.get("position") for s in styles],
                         [None, None, "absolute", "absolute", "absolute"])
        self.assertEqual([(s["width"], s["height"]) for s in styles],
                         [("72pt", "36pt"), ("36pt", "48pt")] + [("72pt", "72pt")] * 3)
        self.assertEqual([s.get("mso-position-vertical-relative") for s in styles[2:]],
                         ["text", "text", "page"])
        self.assertEqual([s.get("mso-position-horizontal-relative") for s in styles[2:]],
                         ["margin", "margin", "page"])
        self.assertEqual([(s.get("margin-left"), s.get("margin-top")) for s in styles[2:]],
                         [("144pt", "6pt"), ("36pt", "0pt"), ("300pt", "150pt")])
        self.assertLess(int(styles[3]["z-index"]), 0)
        # Case 05 starts a page of its own.
        label = next(p for p in body.iter(f"{W}p")
                     if "".join(t.text or "" for t in p.iter(f"{W}t")).startswith("Case 05: "))
        self.assertIsNotNone(label.find(f"{W}pPr/{W}pageBreakBefore"))
        w10 = "{urn:schemas-microsoft-com:office:word}"
        self.assertEqual([None if shape.find(f"{w10}wrap") is None
                          else shape.find(f"{w10}wrap").get("type") for shape in shapes],
                         [None, None, "square", "none", "square"])
        # Each picture names a PNG part of the package, of the pixel size its label implies.
        rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
        targets = {rel.get("Id"): rel.get("Target") for rel in rels}
        for shape in shapes:
            target = targets[shape.find(f"{v}imagedata").get(f"{r_ns}id")]
            data = parts[f"word/{target}"]
            self.assertTrue(data.startswith(b"\x89PNG\r\n\x1a\n"), target)
        self.assertEqual(struct.unpack(">II", parts["word/media/image1.png"][16:24]), (96, 48))
        self.assertIn(b'Extension="png"', parts["[Content_Types].xml"])

    def wrap_cases(self, name: str) -> dict[int, tuple[str, ElementTree.Element]]:
        """Each case of a wrap document by number: its label and the paragraph after it,
        which holds the case's object."""
        doc = next(doc for doc in self.docs if doc.name == name)
        body = ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"]).find(
            f"{W}body")
        paragraphs = body.findall(f"{W}p")
        cases = {}
        for p, after in zip(paragraphs, paragraphs[1:]):
            label = "".join(t.text or "" for t in p.iter(f"{W}t"))
            if label.startswith("Case "):
                cases[int(label[5:7])] = (label, after)
        return cases

    def test_drawingml_wrap_cases_have_the_markup_their_labels_name(self):
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        emu = rules.EMU_PER_PT

        def summary(after: ElementTree.Element) -> tuple:
            anchor = after.find(f".//{wp}anchor")
            wrap = next(child for child in anchor
                        if child.tag.startswith(wp) and child.tag[len(wp):].startswith("wrap"))
            across, down = (anchor.find(f"{wp}position{axis}") for axis in "HV")

            def place(position):
                offset = position.find(f"{wp}posOffset")
                value = (int(offset.text) / emu if offset is not None
                         else position.find(f"{wp}align").text)
                return position.get("relativeFrom"), value

            polygon = [(int(point.get("x")), int(point.get("y")))
                       for point in wrap.iter() if point.tag in (f"{wp}start", f"{wp}lineTo")]
            edited = wrap.find(f"{wp}wrapPolygon")
            extent = anchor.find(f"{wp}extent")
            return (wrap.tag[len(wp):], wrap.get("wrapText"), place(across), place(down),
                    tuple(int(anchor.get(f"dist{side}")) / emu for side in "TBLR"),
                    anchor.get("behindDoc"), tuple(polygon),
                    None if edited is None else edited.get("edited"),
                    (int(extent.get("cx")) / emu, int(extent.get("cy")) / emu))

        margin = ("margin", 0.0)
        top = ("paragraph", 0.0)
        usual = (0.0, 0.0, 9.0, 9.0)
        square = (108.0, 108.0)
        # The polygons, in the space of 21600 x 21600 (MS-OI29500 2.1.1354), each closed.
        whole = ((0, 0), (0, 21600), (21600, 21600), (21600, 0), (0, 0))
        triangle = ((0, 0), (0, 21600), (21600, 10800), (0, 0))
        diamond = ((10800, 0), (0, 10800), (10800, 21600), (21600, 10800), (10800, 0))
        middle = ((5400, 5400), (5400, 16200), (16200, 16200), (16200, 5400), (5400, 5400))
        open_top = ((0, 0), (0, 21600), (21600, 21600), (21600, 0), (18900, 0), (18900, 18900),
                    (2700, 18900), (2700, 0), (0, 0))
        expected = {
            "E-wrap-square": [
                ("wrapSquare", "bothSides", margin, top, usual, "0", (), None, square),
                ("wrapSquare", "bothSides", ("margin", "right"), top, usual, "0", (), None,
                 square),
                ("wrapSquare", "bothSides", ("margin", "center"), top, usual, "0", (), None,
                 square),
                ("wrapSquare", "largest", ("margin", 120.0), top, usual, "0", (), None, square),
                ("wrapSquare", "left", ("margin", 200.0), top, usual, "0", (), None, square),
                ("wrapSquare", "right", ("margin", 200.0), top, usual, "0", (), None, square),
                ("wrapSquare", "bothSides", margin, top, (0.0,) * 4, "0", (), None, square),
                ("wrapSquare", "bothSides", margin, top, (18.0,) * 4, "0", (), None, square),
                ("wrapSquare", "bothSides", margin, ("paragraph", 36.0), usual, "0", (), None,
                 square),
                ("wrapSquare", "bothSides", margin, top, usual, "0", (), None, square),
            ],
            "E-wrap-tight": [
                ("wrapTight", "bothSides", margin, top, usual, "0", whole, "0", square),
                ("wrapSquare", "bothSides", margin, top, usual, "0", (), None, square),
                ("wrapTight", "bothSides", margin, top, usual, "0", triangle, "1", square),
                ("wrapTight", "bothSides", ("margin", "center"), top, usual, "0", diamond, "1",
                 square),
                ("wrapTight", "bothSides", margin, top, usual, "0", middle, "1", square),
                ("wrapTight", "bothSides", margin, top, (18.0, 18.0, 9.0, 9.0), "0", whole,
                 "0", square),
                ("wrapTight", "bothSides", ("margin", "center"), top, usual, "0", open_top, "1",
                 square),
                ("wrapThrough", "bothSides", ("margin", "center"), top, usual, "0", open_top, "1",
                 square),
            ],
            "E-wrap-top-bottom": [
                ("wrapTopAndBottom", None, margin, top, usual, "0", (), None, (144.0, 72.0)),
                ("wrapTopAndBottom", None, margin, top, (12.0, 12.0, 9.0, 9.0), "0", (), None,
                 (144.0, 72.0)),
                ("wrapTopAndBottom", None, ("margin", "center"), top, usual, "0", (), None,
                 (72.0, 72.0)),
                ("wrapTopAndBottom", None, margin, ("paragraph", 40.0), usual, "0", (), None,
                 (144.0, 72.0)),
                ("wrapTopAndBottom", None, margin, top, usual, "0", (), None, (144.0, 72.0)),
                ("wrapTopAndBottom", None, margin, ("page", 150.0), usual, "0", (), None,
                 (144.0, 72.0)),
            ],
            "E-wrap-textbox": [
                ("wrapSquare", "bothSides", margin, top, usual, "0", (), None, (180.0, 90.0)),
                ("wrapSquare", "bothSides", ("margin", "center"), top, usual, "0", (), None,
                 (180.0, 90.0)),
                ("wrapTight", "bothSides", margin, top, usual, "0", whole, "0", (180.0, 90.0)),
                ("wrapTopAndBottom", None, margin, top, usual, "0", (), None, (180.0, 90.0)),
                ("wrapNone", None, margin, top, usual, "0", (), None, (180.0, 90.0)),
                ("wrapNone", None, margin, top, usual, "1", (), None, (180.0, 90.0)),
                ("wrapSquare", "bothSides", margin, top, usual, "0", (), None, (180.0, 90.0)),
            ],
        }
        for name, cases in expected.items():
            found = self.wrap_cases(name)
            self.assertEqual(sorted(found), list(range(1, len(cases) + 1)), name)
            for n, case in enumerate(cases, 1):
                with self.subTest(name=name, case=n):
                    self.assertEqual(summary(found[n][1]), case)
        # Each case's paragraph holds 24 sentences after its object, enough to run beside it
        # and on below it (case 06 of E-wrap-top-bottom 40, on a page of its own).
        for name in expected:
            for n, (label, after) in self.wrap_cases(name).items():
                text = "".join(t.text or "" for t in after.iter(f"{W}t"))
                sentences = 40 if (name, n) == ("E-wrap-top-bottom", 6) else 24
                if (name, n) != ("E-wrap-square", 10):
                    with self.subTest(name=name, case=n):
                        self.assertIn(f"Text {sentences:02d} of case {n:02d} ", text)
                        self.assertNotIn(f"Text {sentences + 1:02d} of case {n:02d} ", text)
        # Case 10 of E-wrap-square: a one-line anchor paragraph, then the 24 sentences in two
        # paragraphs that wrap around its picture.
        doc = next(doc for doc in self.docs if doc.name == "E-wrap-square")
        body = ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"]).find(
            f"{W}body")
        texts = ["".join(t.text or "" for t in p.iter(f"{W}t")) for p in body.findall(f"{W}p")]
        at = next(i for i, text in enumerate(texts) if text.startswith("Case 10: "))
        self.assertEqual(texts[at + 1], "The anchor of case 10, one line.")
        # Four sentences, short enough that the next paragraph starts beside the picture too.
        self.assertTrue(texts[at + 2].startswith("Text 01 of case 10 ")
                        and texts[at + 2].endswith("Text 04 of case 10 wraps around the object."))
        self.assertTrue(texts[at + 3].startswith("Text 05 of case 10 ")
                        and texts[at + 3].endswith("Text 24 of case 10 wraps around the object."))
        # Each label is kept with the paragraph after it.
        for name in expected:
            doc = next(doc for doc in self.docs if doc.name == name)
            labels = [p for p in ElementTree.fromstring(dict(rules.parts(doc))[
                "word/document.xml"]).iter(f"{W}p")
                if "".join(t.text or "" for t in p.iter(f"{W}t")).startswith("Case ")]
            with self.subTest(name=name):
                self.assertTrue(all(p.find(f"{W}pPr/{W}keepNext") is not None for p in labels))
        # Case 05 of E-wrap-top-bottom holds its anchor after the paragraph's third sentence.
        label, after = self.wrap_cases("E-wrap-top-bottom")[5]
        runs = after.findall(f"{W}r")
        self.assertTrue("".join(t.text or "" for t in runs[0].iter(f"{W}t")).endswith(
            "Text 03 of case 05 wraps around the object. "))
        self.assertIsNotNone(runs[1].find(f".//{wp}anchor"))
        # The text boxes are filled light grey with an outline, but the white one of case 07.
        a = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
        boxes = self.wrap_cases("E-wrap-textbox")
        fills = [after.find(f".//{a}solidFill/{a}srgbClr").get("val") for _, after in
                 (boxes[n] for n in sorted(boxes))]
        self.assertEqual(fills, ["BFBFBF"] * 6 + ["FFFFFF"])
        self.assertIsNotNone(boxes[7][1].find(f".//{a}ln/{a}noFill"))
        # Two cases to a page: every odd case after the first starts a page, and case 10 of
        # E-wrap-square; in E-wrap-top-bottom cases 03, 05 and 06.
        for name in expected:
            doc = next(doc for doc in self.docs if doc.name == name)
            body = ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"])
            starts = []
            for p in body.iter(f"{W}p"):
                label = "".join(t.text or "" for t in p.iter(f"{W}t"))
                if label.startswith("Case ") and p.find(f"{W}pPr/{W}pageBreakBefore") is not None:
                    starts.append(int(label[5:7]))
            with self.subTest(name=name):
                self.assertEqual(starts, [3, 5, 6] if name == "E-wrap-top-bottom"
                                 else [n for n in range(3, len(expected[name]) + 1)
                                       if n % 2 == 1 or n == 10])

    def test_vml_wrap_cases_have_the_markup_their_labels_name(self):
        v = "{urn:schemas-microsoft-com:vml}"
        w10 = "{urn:schemas-microsoft-com:office:word}"

        def summary(after: ElementTree.Element) -> tuple:
            shape = after.find(f".//{v}shape")
            style = dict(item.split(":", 1) for item in shape.get("style").split(";"))
            wrap = shape.find(f"{w10}wrap")
            if wrap is None:
                wrap = ElementTree.Element("none")
            distances = tuple(style.get(f"mso-wrap-distance-{side}")
                              for side in ("left", "top", "right", "bottom"))
            self.assertEqual(style.get("position"), "absolute")
            return (wrap.get("type"), wrap.get("side"), style.get("margin-left"),
                    style.get("mso-position-horizontal"), shape.get("wrapcoords"), distances,
                    int(style["z-index"]) < 0, shape.get("fillcolor"), shape.get("stroked"))

        none = (None,) * 4
        pictures = [
            ("square", None, "0", None, None, none, False, None, None),
            ("square", None, "0", "center", None, none, False, None, None),
            ("tight", None, "0", None, None, none, False, None, None),
            ("tight", None, "0", None, "0 0 0 21600 21600 10800 0 0", none, False, None, None),
            ("topAndBottom", None, "0", None, None, none, False, None, None),
            ("square", "left", "200pt", None, None, none, False, None, None),
            ("square", None, "0", None, None, ("18pt",) * 4, False, None, None),
            ("through", None, "0", "center",
             "0 0 0 21600 21600 21600 21600 0 18900 0 18900 18900 2700 18900 2700 0 0 0",
             none, False, None, None),
            (None, None, "0", None, None, none, False, None, None),
        ]
        boxes = [
            ("square", None, "0", None, None, none, False, "#BFBFBF", None),
            ("tight", None, "0", None, None, none, False, "#BFBFBF", None),
            ("topAndBottom", None, "0", None, None, none, False, "#BFBFBF", None),
            ("none", None, "0", None, None, none, False, "#BFBFBF", None),
            ("none", None, "0", None, None, none, True, "#BFBFBF", None),
            ("square", None, "0", None, None, none, False, "#FFFFFF", "f"),
        ]
        for name, cases in (("E-wrap-vml", pictures), ("E-wrap-vml-textbox", boxes)):
            found = self.wrap_cases(name)
            self.assertEqual(sorted(found), list(range(1, len(cases) + 1)), name)
            for n, case in enumerate(cases, 1):
                with self.subTest(name=name, case=n):
                    self.assertEqual(summary(found[n][1]), case)
        # The wrap follows the text box's v:textbox, inside its v:shape.
        shape = self.wrap_cases("E-wrap-vml-textbox")[1][1].find(f".//{v}shape")
        self.assertEqual([child.tag for child in shape], [f"{v}textbox", f"{w10}wrap"])

    def doc_parts(self, name: str) -> dict[str, bytes]:
        return dict(rules.parts(next(doc for doc in self.docs if doc.name == name)))

    def test_cell_mark_height_sizes_are_the_ones_its_labels_name(self):
        for name, mode in (("E-cell-mark-height", "15"), ("E-cell-mark-height-14", "14")):
            with self.subTest(name=name):
                parts = self.doc_parts(name)
                settings = ElementTree.fromstring(parts["word/settings.xml"])
                self.assertEqual([s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
                                  if s.get(f"{W}name") == "compatibilityMode"], [mode])
                # Every font the document names is Liberation Sans, the defaults' too.
                fonts = {v for part in parts.values() if part.startswith(b"<")
                         for element in re.findall(rb"<w:rFonts [^>]*>", part)
                         for v in re.findall(rb'w:(?:ascii|hAnsi|eastAsia|cs)="([^"]*)"',
                                             element)}
                self.assertEqual(fonts, {b"Liberation Sans"})
                body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
                tables = body.findall(f"{W}tbl")
                self.assertEqual(len(tables), 3)

                def marks(tbl):
                    found = []
                    for p in tbl.iter(f"{W}p"):
                        size = p.find(f"{W}pPr/{W}rPr/{W}sz")
                        found.append(None if size is None else size.get(f"{W}val"))
                    return found

                def breaks(tbl):
                    return [r.find(f"{W}rPr/{W}sz").get(f"{W}val") for r in tbl.iter(f"{W}r")
                            if r.find(f"{W}br") is not None]

                self.assertEqual(marks(tables[0]), [None, "40"])
                self.assertEqual(breaks(tables[1]), ["18", "18", "22", "22", "40", "40"])
                self.assertEqual(marks(tables[1]), ["18"] * 3)
                self.assertEqual(marks(tables[2]), ["18", "40", "18", "18"])
                text_sizes = {r.find(f"{W}rPr/{W}sz").get(f"{W}val")
                              for r in body.iter(f"{W}r") if re.match(
                                  r"Case \d\d cell", "".join(t.text or "" for t in r.iter(
                                      f"{W}t")))}
                self.assertEqual(text_sizes, {"18"})
                header = ElementTree.fromstring(parts["word/header1.xml"])
                self.assertEqual(len(header.findall(f"{W}tbl")), 2)
                # Each line between the breaks fits its cell (a third of the column, less
                # the cell margins of 5.4 pt), so a cell has the three lines its label says.
                liberation = CARLITO.parents[1] / "liberation" / "LiberationSans-Regular.ttf"
                room = (rules.TEXT_W // 3 - 2 * 108) / 20
                for cell in tables[1].iter(f"{W}tc"):
                    lines, line = [], ""
                    for r in cell.iter(f"{W}r"):
                        if r.find(f"{W}br") is not None:
                            lines.append(line)
                            line = ""
                        line += "".join(t.text or "" for t in r.iter(f"{W}t"))
                    lines.append(line)
                    self.assertEqual(len(lines), 3)
                    for text in lines:
                        self.assertLess(carlito_width(text, 9, liberation), room, text)

    def test_inline_vml_text_box_cases_have_their_space_before(self):
        v = "{urn:schemas-microsoft-com:vml}"
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        body = ElementTree.fromstring(self.doc_parts("E-textbox-vml-inline")[
            "word/document.xml"]).find(f"{W}body")
        holders = [p for p in body.findall(f"{W}p")
                   if "".join(t.text or "" for t in p.iter(f"{W}t")).startswith("Before the")]
        before = [p.find(f"{W}pPr/{W}spacing").get(f"{W}before") for p in holders]
        self.assertEqual(before, ["0", "240", "240", "240"])
        kinds = []
        for p in holders:
            shape = p.find(f".//{v}shape")
            if shape is not None:
                self.assertNotIn("position", shape.get("style"))
                kinds.append("box" if shape.find(f"{v}textbox") is not None else "picture")
            else:
                self.assertIsNotNone(p.find(f".//{wp}inline"))
                kinds.append("drawingml box")
        self.assertEqual(kinds, ["box", "box", "picture", "drawingml box"])

    def test_override_off_documents_write_the_setting_0(self):
        cases = {"E-table-style-override-off-11pt": ("15", "22", "24"),
                 "E-table-style-override-off-12pt": ("15", "24", "26"),
                 "E-table-style-override-off-11pt-14": ("14", "22", "24")}
        for name, (mode, normal, defaults) in cases.items():
            with self.subTest(name=name):
                parts = self.doc_parts(name)
                settings = {s.get(f"{W}name"): s.get(f"{W}val") for s in ElementTree.fromstring(
                    parts["word/settings.xml"]).iter(f"{W}compatSetting")}
                self.assertEqual(settings["compatibilityMode"], mode)
                self.assertEqual(settings["overrideTableStyleFontSizeAndJustification"], "0")
                if mode == "14":
                    self.assertEqual(set(settings), {"compatibilityMode",
                                                     "overrideTableStyleFontSizeAndJustification"})
                styles = ElementTree.fromstring(parts["word/styles.xml"])
                normal_style = next(s for s in styles.iter(f"{W}style")
                                    if s.get(f"{W}styleId") == "Normal")
                self.assertEqual(normal_style.find(f"{W}rPr/{W}sz").get(f"{W}val"), normal)
                self.assertEqual(normal_style.find(f"{W}pPr/{W}jc").get(f"{W}val"), "left")
                doc_defaults = styles.find(f"{W}docDefaults")
                self.assertEqual(doc_defaults.find(f".//{W}rPrDefault//{W}sz").get(f"{W}val"),
                                 defaults)
                self.assertEqual(doc_defaults.find(f".//{W}pPrDefault//{W}jc").get(f"{W}val"),
                                 "right")
                big = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Big")
                self.assertEqual(big.find(f"{W}rPr/{W}sz").get(f"{W}val"), "28")
                self.assertEqual(big.find(f"{W}pPr/{W}jc").get(f"{W}val"), "center")

    def test_cell_margins_style_cases_have_the_margins_their_labels_name(self):
        parts = self.doc_parts("E-table-cell-margins-style")
        styles = {s.get(f"{W}styleId"): s for s in
                  ElementTree.fromstring(parts["word/styles.xml"]).iter(f"{W}style")}

        def sides(mar):
            return [(c.tag[len(W):], c.get(f"{W}w"), c.get(f"{W}type")) for c in mar]

        whole = styles["Margins15"].find(f"{W}tcPr/{W}tcMar")
        self.assertEqual(sides(whole), [(s, "300", "dxa") for s in rules.SIDES])
        first = styles["FirstColMargins15"]
        self.assertIsNone(first.find(f"{W}tcPr"))
        conditional = first.find(f"{W}tblStylePr")
        self.assertEqual(conditional.get(f"{W}type"), "firstCol")
        self.assertEqual(sides(conditional.find(f"{W}tcPr/{W}tcMar")),
                         [(s, "300", "dxa") for s in rules.SIDES])
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        tables = body.findall(f"{W}tbl")
        self.assertEqual([t.find(f"{W}tblPr/{W}tblStyle").get(f"{W}val") for t in tables],
                         ["Margins15", "FirstColMargins15"])
        for tbl in tables:
            self.assertEqual(sides(tbl.find(f"{W}tblPr/{W}tblCellMar")),
                             [(s, "100", "dxa") for s in rules.SIDES])
        own = [[(c.get(f"{W}w"), c.get(f"{W}type")) for c in mar] if mar is not None else None
               for mar in (tc.find(f"{W}tcPr/{W}tcMar") for tc in tables[0].iter(f"{W}tc"))]
        self.assertEqual(own, [[("0", "nil")] * 4, [("500", "pct")] * 4, [("200", "auto")] * 4,
                               None])
        look = tables[1].find(f"{W}tblPr/{W}tblLook")
        self.assertEqual(look.get(f"{W}firstColumn"), "1")
        self.assertEqual(look.get(f"{W}firstRow"), "0")
        first_cell = next(tables[1].iter(f"{W}tc"))
        self.assertEqual([c.get(f"{W}type") for c in first_cell.find(f"{W}tcPr/{W}tcMar")],
                         ["nil"] * 4)

    def test_code_128_and_ean_13_encode_their_text(self):
        # Each symbol is 3 bars and 3 spaces over 11 modules (the stop symbol 4 bars over
        # 13), and no two are alike.
        self.assertEqual(len(rules.CODE128), 107)
        self.assertEqual(len(set(rules.CODE128)), 107)
        self.assertTrue(all(len(w) == 6 and sum(map(int, w)) == 11 for w in rules.CODE128[:106]))
        self.assertEqual((len(rules.CODE128[106]), sum(map(int, rules.CODE128[106]))), (7, 13))
        # Reading the modules back gives the start symbol of code set B, the text, and the
        # check symbol.
        modules = rules.code128_modules("Ab-12")
        self.assertEqual(modules[:10] + modules[-10:], [False] * 20)
        widths = [len(m.group()) for m in re.finditer(r"1+|0+", "".join(
            "1" if d else "0" for d in modules[10:-10]))]
        joined = "".join(map(str, widths))
        symbols = [rules.CODE128.index(joined[i:i + 6]) for i in range(0, len(joined) - 7, 6)]
        self.assertEqual(joined[-7:], rules.CODE128[106])
        start, *text, check = symbols
        self.assertEqual(start, 104)
        self.assertEqual("".join(chr(v + 32) for v in text), "Ab-12")
        self.assertEqual(check, (104 + sum(n * v for n, v in enumerate(text, 1))) % 103)
        # Known values: Code 128's symbol 0 (space), 33 (A) and the stop; an EAN-13 check
        # digit of the GS1 example.
        self.assertEqual(rules.CODE128[0], "212222")
        self.assertEqual(rules.CODE128[33], "111323")
        # The barcode of the documents, module by module, as zxing-cpp 2.3 decodes the PNG
        # picture drawn from it back to OW-2026-0001 (checked once, not a dependency).
        self.assertEqual("".join("1" if d else "0" for d in rules.code128_modules("OW-2026-0001")),
                         "0000000000110100100001000111011011101000110100110111001100111001010011"
                         "1011001100111001011001110100100110111001001110110010011101100100111011"
                         "00100111001101110111101011000111010110000000000")
        self.assertEqual(rules.ean13_check("590123412345"), "5901234123457")
        with self.assertRaises(ValueError):
            rules.code128_modules("é")

    def test_the_qr_code_is_the_one_an_independent_encoder_gives(self):
        # INV-2026-0001 in byte mode, version 1, level M, mask 0, as the qrcode package of
        # PyPI (8.x) draws it with those settings.
        expected = [
            "#######..##.#.#######",
            "#.....#.####..#.....#",
            "#.###.#...#...#.###.#",
            "#.###.#....##.#.###.#",
            "#.###.#.#.#.#.#.###.#",
            "#.....#..##.#.#.....#",
            "#######.#.#.#.#######",
            "...........##........",
            "#.#.#.#..#.#....#..#.",
            "##.....#..##....#.##.",
            ".##.#.##....#...#..##",
            "#.##.........#.##....",
            "##.#####..#.#...###..",
            "........#.#.#.#.#..#.",
            "#######..##.###.#..##",
            "#.....#..#.#.#.#.#...",
            "#.###.#.###.##..#..#.",
            "#.###.#..#..##..#.##.",
            "#.###.#.##..#.#.###.#",
            "#.....#..#.#.#.###.#.",
            "#######.#.#.##..##.##",
        ]
        self.assertEqual(["".join("#" if d else "." for d in row)
                          for row in rules.qr_version1_m("INV-2026-0001")], expected)
        with self.assertRaises(ValueError):
            rules.qr_version1_m("fifteen bytes!!")

    def test_barcode_pictures_are_pngs_emfs_and_wmfs_of_the_codes(self):
        parts = self.doc_parts("E-barcode-pictures")
        bars, qr = rules.barcode_rows(), rules.qr_rows()
        # The codes the pictures draw: the barcode of 167 modules and its quiet zones of 10,
        # 40 modules tall; the QR code of 21 modules and its quiet zone of 4.
        self.assertEqual((len(bars[0]), len(bars)), (187, 40))
        self.assertEqual(bars[0], rules.code128_modules("OW-2026-0001"))
        self.assertEqual(qr[4:-4], [[False] * 4 + row + [False] * 4
                                    for row in rules.qr_version1_m("INV-2026-0001")])
        self.assertEqual(qr[:4] + qr[-4:], [[False] * 29] * 8)
        # Every pixel of the PNG pictures is its module's: black or white.
        for name, rows, size in (("image1.png", bars, (374, 80)), ("image2.png", qr, (116, 116))):
            data = parts[f"word/media/{name}"]
            width, height = struct.unpack(">II", data[16:24])
            self.assertEqual((width, height), size, name)
            scale = width // len(rows[0])
            pixels = zlib.decompress(data[data.index(b"IDAT") + 4:data.index(b"IEND") - 8])
            grid = [pixels[y * (width + 1) + 1:(y + 1) * (width + 1)] for y in range(height)]
            self.assertEqual(grid, [bytes(0 if d else 255 for d in row for _ in range(scale))
                                    for row in rows for _ in range(scale)], name)

        def painted(width: int, height: int, rects, unit: int) -> list[list[bool]]:
            """The modules a picture covers, from its filled rectangles in its units."""
            grid = [[False] * width for _ in range(height)]
            for left, top, right, bottom in rects:
                for y in range(top // unit, -(-(bottom - 1) // unit)):
                    for x in range(left // unit, -(-(right - 1) // unit)):
                        grid[y][x] = True
            return grid

        for name, rows, unit in (("image3.emf", bars, 20), ("image4.emf", qr, 20)):
            data = parts[f"word/media/{name}"]
            self.assertEqual((struct.unpack("<II", data[:8]), data[40:44]), ((1, 88), b" EMF"))
            self.assertEqual(struct.unpack("<I", data[48:52])[0], len(data))
            self.assertEqual(struct.unpack("<4i", data[8:24]),
                             (0, 0, len(rows[0]) * unit - 1, len(rows) * unit - 1))
            offset, records, brushes, selected, rects = 88, 1, {}, [], []
            while offset < len(data):
                kind, size = struct.unpack("<II", data[offset:offset + 8])
                payload = data[offset + 8:offset + size]
                if kind == 39:  # EMR_CREATEBRUSHINDIRECT: index, style, colour
                    index, style, colour, _ = struct.unpack("<IIII", payload)
                    brushes[index] = (style, colour)
                elif kind == 37:  # EMR_SELECTOBJECT
                    selected.append(struct.unpack("<I", payload)[0])
                elif kind == 43:  # EMR_RECTANGLE, one past its last pixel without a pen
                    self.assertEqual(selected, [1, 0x80000008], name)
                    left, top, right, bottom = struct.unpack("<4i", payload)
                    rects.append((left, top, right - 1, bottom - 1))
                    self.assertTrue(all(v % unit == 0 for v in rects[-1]), name)
                offset, records = offset + size, records + 1
            self.assertEqual(brushes, {1: (0, 0x000000)}, name)  # solid, black
            self.assertEqual(struct.unpack("<I", data[52:56])[0], records)
            self.assertEqual(painted(len(rows[0]), len(rows), rects, unit), rows, name)
        for name, rows, unit in (("image5.wmf", bars, 30), ("image6.wmf", qr, 60)):
            data = parts[f"word/media/{name}"]
            self.assertEqual(struct.unpack("<I", data[:4])[0], 0x9AC6CDD7)
            checksum = 0
            for (word,) in struct.iter_unpack("<H", data[:20]):
                checksum ^= word
            self.assertEqual(struct.unpack("<H", data[20:22])[0], checksum)
            self.assertEqual(struct.unpack("<hhhhH", data[6:16]),
                             (0, 0, len(rows[0]) * unit, len(rows) * unit, 1440))
            self.assertEqual(struct.unpack("<I", data[28:32])[0] * 2, len(data) - 22)
            offset, objects, selected, rects = 40, [], [], []
            while offset < len(data):
                size, function = struct.unpack("<IH", data[offset:offset + 6])
                words = struct.unpack(f"<{size - 3}h", data[offset + 6:offset + size * 2])
                if function == 0x02FC:  # META_CREATEBRUSHINDIRECT: style, colour, hatch
                    objects.append(("brush", words[0], words[1] | words[2] << 16))
                elif function == 0x02FA:  # META_CREATEPENINDIRECT: style ...
                    objects.append(("pen", words[0]))
                elif function == 0x012D:  # META_SELECTOBJECT
                    selected.append(objects[words[0]])
                elif function == 0x041B:  # META_RECTANGLE: bottom, right, top, left
                    bottom, right, top, left = words
                    rects.append((left, top, right - 1, bottom - 1))
                    self.assertTrue(all(v % unit == 0 for v in rects[-1]), name)
                elif function == 0x020C:  # META_SETWINDOWEXT: height, width
                    self.assertEqual(words, (len(rows) * unit, len(rows[0]) * unit))
                offset += size * 2
            self.assertEqual(selected, [("brush", 0, 0x000000), ("pen", 5)], name)  # PS_NULL
            self.assertEqual(painted(len(rows[0]), len(rows), rects, unit), rows, name)
        content_types = parts["[Content_Types].xml"]
        for ext, kind in (("png", "image/png"), ("emf", "image/x-emf"), ("wmf", "image/x-wmf")):
            self.assertIn(f'<Default Extension="{ext}" ContentType="{kind}"/>'.encode(),
                          content_types)

    def test_barcode_fields_have_the_codes_their_labels_name(self):
        body = ElementTree.fromstring(self.doc_parts("E-barcode-field")[
            "word/document.xml"]).find(f"{W}body")
        codes = [t.text.strip() for t in body.iter(f"{W}instrText")]
        self.assertEqual(codes, ['DISPLAYBARCODE "INV-2026-0001" QR \\q 1',
                                 'DISPLAYBARCODE "OW-2026-0001" CODE128 \\t',
                                 'DISPLAYBARCODE "5901234123457" EAN13 \\t',
                                 'DISPLAYBARCODE "OW-2026-0001" CODE128 \\h 720'])
        for p in body.findall(f"{W}p"):
            kinds = [c.get(f"{W}fldCharType") for c in p.iter(f"{W}fldChar")]
            if kinds:
                self.assertEqual(kinds, ["begin", "separate", "end"])
                runs = p.findall(f"{W}r")
                between = runs[runs.index(next(r for r in runs if r.find(
                    f"{W}fldChar[@{W}fldCharType='separate']") is not None)) + 1]
                self.assertIsNotNone(between.find(f"{W}fldChar"))  # the result is empty

    def test_cut_line_cases_have_the_markup_their_labels_name(self):
        body = ElementTree.fromstring(self.doc_parts("E-cut-lines-text")[
            "word/document.xml"]).find(f"{W}body")
        borders = [(side.tag[len(W):], side.get(f"{W}val"), side.get(f"{W}sz"),
                    side.get(f"{W}space"), side.get(f"{W}color"))
                   for p in body.iter(f"{W}pBdr") for side in p]
        self.assertEqual(borders, [
            ("bottom", "single", "4", "1", "000000"), ("bottom", "thick", "12", "1", "000000"),
            ("bottom", "double", "4", "1", "000000"), ("bottom", "dashed", "4", "1", "000000"),
            ("bottom", "dotted", "4", "1", "000000"),
            ("bottom", "dashSmallGap", "4", "1", "000000"),
            ("top", "single", "4", "1", "000000"),
            ("bottom", "single", "6", "1", "auto"), ("bottom", "double", "6", "1", "auto"),
        ])
        texts = ["".join(t.text or "" for t in p.iter(f"{W}t")) for p in body.findall(f"{W}p")]
        self.assertIn("- " * 76, texts)
        self.assertIn("✂ " + "- " * 73, texts)
        self.assertIn("_" * 80, texts)
        # The document's lines of characters each fit on one line of the column in Carlito,
        # the scissors given a generous 15 pt, as Carlito has no glyph for them.
        column = rules.TEXT_W / 20
        lines = [t for t in texts if t and set(t) <= set("- _\u2702")]
        self.assertEqual(len(lines), 3)
        for line in lines:
            scissors = line.count("\u2702")
            self.assertLess(15 * scissors + carlito_width(line.replace("\u2702", "")), column,
                            line)
        leaders = [(t.get(f"{W}val"), t.get(f"{W}pos"), t.get(f"{W}leader"))
                   for t in body.iter(f"{W}tab") if t.get(f"{W}val")]
        self.assertEqual(leaders, [("right", str(rules.TEXT_W), leader)
                                   for leader in ("hyphen", "dot", "underscore")])
        v = "{urn:schemas-microsoft-com:vml}"
        o = "{urn:schemas-microsoft-com:office:office}"
        a = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        body = ElementTree.fromstring(self.doc_parts("E-cut-lines-shapes")[
            "word/document.xml"]).find(f"{W}body")
        rules_hr = [(r.get(f"{o}hr"), r.get(f"{o}hrstd"), r.get(f"{o}hrpct"), r.get("style"))
                    for r in body.iter(f"{v}rect")]
        self.assertEqual(rules_hr, [("t", "t", None, "width:0;height:1.5pt"),
                                    ("t", "t", "500", "width:225.65pt;height:1.5pt")])
        drawings = [(d.tag[len(wp):], ln.find(f"{a}prstDash") is not None,
                     d.find(f".//{a}prstGeom").get("prst"))
                    for d in body.iter() if d.tag in (f"{wp}inline", f"{wp}anchor")
                    for ln in d.iter(f"{a}ln")]
        self.assertEqual(drawings, [("inline", False, "line"), ("inline", True, "line"),
                                    ("anchor", False, "line"), ("anchor", True, "line")])
        lines = [("position:absolute" in (ln.get("style") or ""),
                  ln.find(f"{v}stroke") is not None, ln.get("from"), ln.get("to"))
                 for ln in body.iter(f"{v}line")]
        self.assertEqual(lines, [(False, False, "0,6pt", "432pt,6pt"),
                                 (False, True, "0,6pt", "432pt,6pt"),
                                 (True, False, "0,6pt", "432pt,6pt"),
                                 (True, True, "0,6pt", "432pt,6pt")])

    def test_barcode_font_text_draws_the_code_128_symbols(self):
        # The characters as Libre Barcode 128 draws them back into the values, checked once
        # by drawing them with the font (Pillow) and decoding the image (zxing-cpp 2.3):
        # the check symbol of BB is 0, drawn by U+00C2; that of AA is 100, by U+00C8.
        self.assertEqual(rules.code128_font_text("OW-2026-0001"),
                         "\u00ccOW-2026-0001\\\u00ce")
        self.assertEqual(rules.code128_font_text("BB")[-2:], "\u00c2\u00ce")
        self.assertEqual(rules.code128_font_text("AA")[-2:], "\u00c8\u00ce")
        # For any value, the characters stand for the symbols code128_modules draws.
        for value in ("OW-2026-0001", "BB", "AA", "Ab-12 ~"):
            with self.subTest(value=value):
                symbols = [0 if c == "\u00c2" else ord(c) - 32 if ord(c) < 127 else ord(c) - 100
                           for c in rules.code128_font_text(value)]
                widths = "".join(rules.CODE128[v] for v in symbols)
                modules = rules.code128_modules(value)[10:-10]
                runs = "".join(str(len(m.group())) for m in re.finditer(
                    r"1+|0+", "".join("1" if d else "0" for d in modules)))
                self.assertEqual(widths, runs)
        with self.assertRaises(ValueError):
            rules.code128_font_text("é")

    def test_barcode_font_cases_have_the_markup_their_labels_name(self):
        parts = self.doc_parts("E-barcode-font")
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        bars = rules.code128_font_text("OW-2026-0001")

        def slots(font):
            return {slot: font for slot in ("ascii", "hAnsi", "eastAsia", "cs")}

        def props(rpr):
            """Each property of the run properties rpr, with its attributes."""
            return [] if rpr is None else [
                (e.tag[len(W):], {k[len(W):]: v for k, v in e.attrib.items()}) for e in rpr]

        def runs(p):
            """The text and the properties of each run of paragraph p, which holds nothing
            but its runs and paragraph properties that give its mark no run properties."""
            self.assertEqual([e.tag for e in p if e.tag != f"{W}pPr"],
                             [f"{W}r"] * len(p.findall(f"{W}r")))
            self.assertIsNone(p.find(f"{W}pPr/{W}rPr"))
            found = []
            for r in p.findall(f"{W}r"):
                self.assertEqual([e.tag for e in r if e.tag != f"{W}rPr"], [f"{W}t"])
                found.append((r.find(f"{W}t").text, props(r.find(f"{W}rPr"))))
            return found

        def barcode(half_points):
            return [("rFonts", slots("Libre Barcode 128")), ("sz", {"val": half_points}),
                    ("szCs", {"val": half_points})]

        self.assertEqual([e.tag for e in body], [f"{W}p"] * 8 + [f"{W}sectPr"])
        self.assertEqual([runs(p) for p in body.findall(f"{W}p")], [
            # Case 01: the barcode at 36 pt alone in its paragraph, and its value in the
            # paragraph below it, in the default font.
            [("Case 01: the Code 128 barcode of OW-2026-0001 in Libre Barcode 128 at 36 pt, "
              "a paragraph of its own, its text below it in Calibri", [])],
            [(bars, barcode("72"))],
            [("OW-2026-0001", [])],
            # Case 02: the barcode at 24 pt inside a line of text in the default font.
            [("Case 02: the same barcode in Libre Barcode 128 at 24 pt, inline in a line of "
              "text", [])],
            [("Total due: 125.00 ", []), (bars, barcode("48")), (" Thank you.", [])],
            # Case 03: the same characters in the default font and size.
            [("Case 03: the same characters in Calibri, 11 pt: the text the barcode is made "
              "of", [])],
            [(bars, [])],
            [("End of the document.", [])],
        ])
        # The default font is Calibri at 11 pt, and no style of a paragraph or run gives
        # another: no paragraph or run names a style, and no style has run properties.
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        self.assertEqual(props(styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")), [
            ("rFonts", slots("Calibri")), ("sz", {"val": "22"}), ("szCs", {"val": "22"}),
            ("lang", {"val": "en-US", "eastAsia": "en-US", "bidi": "ar-SA"})])
        self.assertIsNone(body.find(f".//{W}pStyle"))
        self.assertIsNone(body.find(f".//{W}rStyle"))
        self.assertEqual(styles.findall(f".//{W}style//{W}rPr"), [])
        normal = styles.find(f"{W}style[@{W}type='paragraph'][@{W}default='1']")
        self.assertEqual(normal.get(f"{W}styleId"), "Normal")
        self.assertIn(b'w:name="Libre Barcode 128"', parts["word/fontTable.xml"])

    def test_symbol_font_cases_have_the_markup_their_labels_name(self):
        # The font is the family scripts/make-symbol-font.py names, which Word has installed.
        self.assertEqual(rules.SYMBOL_FONT, load("make-symbol-font").FAMILY)
        doc = next(doc for doc in self.docs if doc.name == "E-symbol-font")
        parts = dict(rules.parts(doc))
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        symbol, other = rules.SYMBOL_FONT, "Liberation Sans"
        every = {slot: symbol for slot in ("ascii", "hAnsi", "eastAsia", "cs")}

        def fonts(r):
            found = r.find(f"{W}rPr/{W}rFonts")
            return {} if found is None else {k[len(W):]: v for k, v in found.attrib.items()}

        cases = {}
        for p in body.iter(f"{W}p"):
            runs = p.findall(f"{W}r")
            label = "".join(t.text or "" for t in runs[0].iter(f"{W}t")) if runs else ""
            if label.startswith("Case "):
                self.assertEqual(fonts(runs[0])["ascii"], other, label)
                cases[int(label[5:7])] = (p, runs[1:])
        self.assertEqual(sorted(cases), list(range(1, 25)))

        def sample(n):
            """The text and fonts of each run of case n after its label."""
            return [("".join(t.text or "" for t in r.iter(f"{W}t")), fonts(r))
                    for r in cases[n][1]]

        def codes(value):
            return "".join(chr(0xF000 + ord(c)) for c in value)

        letters = "ABC xyz 0123 !?&"
        self.assertEqual(sample(1), [(letters, every)])
        self.assertEqual(sample(2), [(codes(letters), every)])
        self.assertEqual(sample(3)[0][0], letters)
        self.assertEqual(sample(3)[0][1]["ascii"], "Noto Sans")
        for n, chars in ((4, ["F041", "F062", "F033"]), (5, ["0041", "0062", "0033"])):
            syms = [r.find(f"{W}sym") for r in cases[n][1]]
            self.assertEqual([s.get(f"{W}font") for s in syms], [symbol] * 3, n)
            self.assertEqual([s.get(f"{W}char") for s in syms], chars, n)
        self.assertEqual(sample(6), [("Äéß·", every)])
        # Cyrillic, Greek and the euro sign: none is a code of the font, U+0020 to U+00FF or
        # U+F020 to U+F0FF.
        self.assertEqual(sample(7), [("\u0416\u0436 \u03a9\u03c9 \u20ac", every)])
        for c in sample(7)[0][0].replace(" ", ""):
            self.assertFalse(0x20 <= ord(c) <= 0xFF or 0xF020 <= ord(c) <= 0xF0FF, c)
        alone = {"ascii": other, "hAnsi": other, "eastAsia": other, "cs": other}
        for n, value, slots in (
            (8, "ABC", {"ascii": symbol}),
            (9, "ABC", {"hAnsi": symbol}),
            (10, codes("ABC"), {"ascii": symbol}),
            (11, codes("ABC"), {"hAnsi": symbol}),
            (12, codes("ABC"), {"eastAsia": symbol, "hint": "eastAsia"}),
        ):
            self.assertEqual(sample(n), [(value, {**alone, **slots})], n)
        for n, toggle in ((13, "caps"), (14, "smallCaps")):
            self.assertEqual(sample(n), [("abc", every)], n)
            self.assertIsNotNone(cases[n][1][0].find(f"{W}rPr/{W}{toggle}"), n)
        bold, italic = cases[15][1]
        self.assertEqual(sample(15), [("ABC", every), (" ABC", every)])
        self.assertIsNotNone(bold.find(f"{W}rPr/{W}b"))
        self.assertIsNone(bold.find(f"{W}rPr/{W}i"))
        self.assertIsNotNone(italic.find(f"{W}rPr/{W}i"))
        self.assertIsNone(italic.find(f"{W}rPr/{W}b"))
        self.assertEqual(sample(16), [("A B  C\u00a0D", every)])
        sym = cases[17][1][0]
        self.assertEqual(sym.find(f"{W}sym").get(f"{W}char"), "F0B7")
        self.assertEqual(sym.find(f"{W}sym").get(f"{W}font"), symbol)
        self.assertEqual(fonts(sym)["ascii"], other)
        self.assertEqual(sym.find(f"{W}rPr/{W}sz").get(f"{W}val"), "40")
        self.assertEqual(sample(18), [(codes("\u00c4\u00e9\u00df\u00b7"), every)])
        # Codes of the symbol range that Noto Sans maps nothing to at U+007F to U+009F.
        self.assertEqual(sample(19), [("\uf07f\uf080\uf09f", every)])
        # Cases 20 and 21 are list items whose bullet is in the symbol font.
        numbering = ElementTree.fromstring(parts["word/numbering.xml"])
        abstract = {a.get(f"{W}abstractNumId"): a for a in numbering.iter(f"{W}abstractNum")}
        instances = {n.get(f"{W}numId"): n.find(f"{W}abstractNumId").get(f"{W}val")
                     for n in numbering.iter(f"{W}num")}
        for n, bullet in ((20, ""), (21, "·")):
            num_id = cases[n][0].find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val")
            lvl = abstract[instances[num_id]].find(f"{W}lvl")
            self.assertEqual(lvl.find(f"{W}numFmt").get(f"{W}val"), "bullet", n)
            self.assertEqual(lvl.find(f"{W}lvlText").get(f"{W}val"), bullet, n)
            self.assertEqual(lvl.find(f"{W}rPr/{W}rFonts").get(f"{W}ascii"), symbol, n)
        # Cases 22 and 23: the next paragraph is shaded, five lines in the symbol font.
        paragraphs = list(body.iter(f"{W}p"))
        for n, size in ((22, "22"), (23, "40")):
            shaded = paragraphs[paragraphs.index(cases[n][0]) + 1]
            self.assertIsNotNone(shaded.find(f"{W}pPr/{W}shd"), n)
            (r,) = shaded.findall(f"{W}r")
            self.assertEqual(fonts(r), every, n)
            self.assertEqual(r.find(f"{W}rPr/{W}sz").get(f"{W}val"), size, n)
            self.assertEqual(len(r.findall(f"{W}br")), 4, n)
        # Case 24: the next paragraph is justified, one run of words in the symbol font, wider
        # than two text columns in Carlito (Calibri's twin), so wider still in Noto Sans.
        justified = paragraphs[paragraphs.index(cases[24][0]) + 1]
        self.assertEqual(justified.find(f"{W}pPr/{W}jc").get(f"{W}val"), "both")
        (r,) = justified.findall(f"{W}r")
        self.assertEqual(fonts(r), every)
        words = "".join(t.text or "" for t in r.iter(f"{W}t"))
        self.assertGreater(carlito_width(words), 2 * rules.TEXT_W / 20)
        # The font table gives the symbol font the symbol character set, and no other font
        # a character set.
        table = ElementTree.fromstring(parts["word/fontTable.xml"])
        charsets = {f.get(f"{W}name"): f.find(f"{W}charset") for f in table}
        self.assertEqual(charsets[symbol].get(f"{W}val"), "02")
        self.assertEqual([name for name, c in charsets.items() if c is not None], [symbol])

    def test_batch_8_documents_have_the_markup_their_labels_name(self):
        by_name = {doc.name: doc for doc in self.docs}

        def load(name):
            doc = by_name[name]
            parts = dict(rules.parts(doc))
            return doc, parts, ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")

        def texts(element):
            return "".join(t.text or "" for t in element.iter(f"{W}t"))

        def val(element, path, name="val"):
            found = element.find(path)
            return None if found is None else found.get(f"{W}{name}")

        def borders(table):
            return {side.tag[len(W):]: int(side.get(f"{W}sz"))
                    for side in table.find(f"{W}tblPr/{W}tblBorders")}

        def labels(body):
            return [p for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]

        # E-table-split-borders: four cases, each on a page of its own, with the borders
        # the purpose names; the nested table has its own.
        _, _, body = load("E-table-split-borders")
        # The label of each case: "Case NN: " and not the paragraph after its table.
        starts = [p for p in body.findall(f"{W}p")
                  if re.match(r"Case \d\d: ", texts(p)) and "after the table" not in texts(p)]
        self.assertEqual([texts(p)[:7] for p in starts],
                         ["Case 01", "Case 02", "Case 03", "Case 04"])
        self.assertEqual([p.find(f"{W}pPr/{W}pageBreakBefore") is not None for p in starts],
                         [False, True, True, True])
        tables = body.findall(f"{W}tbl")
        self.assertEqual(len(tables), 4)
        for table in tables:
            self.assertEqual(borders(table), rules.SPLIT_BORDERS)
        self.assertEqual(rules.SPLIT_BORDERS,
                         {"top": 48, "bottom": 24, "insideH": 12, "left": 4, "right": 4,
                          "insideV": 4})
        rows = [table.findall(f"{W}tr") for table in tables]
        self.assertEqual([len(r) for r in rows], [4, 3, 42, 1])
        for case_rows in (rows[0], rows[1]):
            self.assertEqual(texts(case_rows[2].find(f"{W}tc")).count("Long"), 40)
        self.assertEqual([r.find(f"{W}trPr/{W}tblHeader") is not None for r in rows[2]],
                         [True, True] + [False] * 40)
        (inner,) = tables[3].findall(f".//{W}tbl")
        self.assertEqual(borders(inner), rules.INNER_BORDERS)
        self.assertEqual(len(inner.findall(f"{W}tr")), 30)
        # Each table starts on its case's page and crosses it: counted in lines of Calibri
        # 11 pt (13.43 pt; 51 fill the 697.9 pt of the body, borders left aside), the label,
        # the filler and the rows before the long one leave room for the long one to start,
        # and the whole table does not fit.
        page_lines = int(697.9 / 13.43)

        def cell_lines(tc):
            nested = [len(t.findall(f"{W}tr")) for t in tc.findall(f"{W}tbl")]
            written = [p for p in tc.findall(f"{W}p") if texts(p)]
            return len(written) + sum(nested)

        children = list(body)
        for case, (table, filler) in enumerate(zip(tables, (30, 30, 20, 30)), 1):
            at = children.index(table)
            before = children[at - filler - 1:at]
            self.assertTrue(texts(before[0]).startswith(f"Case {case:02d}: "), case)
            self.assertEqual([texts(p) for p in before[1:]],
                             [f"Case {case:02d} filler {k:02d}" for k in range(1, filler + 1)])
            lines = [max(cell_lines(tc) for tc in tr.findall(f"{W}tc"))
                     for tr in table.findall(f"{W}tr")]
            longest = lines.index(max(lines))
            self.assertLess(1 + filler + sum(lines[:longest]) + 1, page_lines - 5, case)
            self.assertGreater(1 + filler + sum(lines), page_lines + 5, case)

        # E-table-autofit-shares.
        _, parts, body = load("E-table-autofit-shares")
        self.assertNotIn("word/media/image1.png", parts)
        tables = body.findall(f"{W}tbl")
        self.assertEqual(len(tables), 6)
        span = tables[5].findall(f"{W}tr")
        self.assertEqual([val(tc, f"{W}tcPr/{W}gridSpan") for tc in span[0]], ["2", None])
        self.assertEqual([val(tc, f"{W}tcPr/{W}tcW", "w") for tc in span[0]], ["6000", "1000"])
        self.assertEqual([val(tc, f"{W}tcPr/{W}tcW", "w") for tc in span[1]],
                         ["1000", "2000", "1000"])
        self.assertEqual(len(tables[5].findall(f"{W}tblGrid/{W}gridCol")), 3)
        span = tables[0].findall(f"{W}tr")
        self.assertEqual(val(span[0], f"{W}tc/{W}tcPr/{W}gridSpan"), "3")
        self.assertEqual(val(span[0], f"{W}tc/{W}tcPr/{W}tcW", "w"), "8000")
        self.assertEqual([val(tc, f"{W}tcPr/{W}tcW", "w") for tc in span[1]],
                         ["1000", "2000", "3000"])
        span = tables[1].findall(f"{W}tr")
        self.assertEqual(val(span[0], f"{W}tc/{W}tcPr/{W}gridSpan"), "2")
        self.assertEqual(val(span[0], f"{W}tc/{W}tcPr/{W}tcW", "w"), "6000")
        self.assertEqual([val(tc, f"{W}tcPr/{W}tcW", "w") for tc in span[1]], ["3000", "1000"])
        words = [texts(tc) for tc in tables[2].iter(f"{W}tc")]
        self.assertEqual(words, list(rules.SHARE_WORDS))
        self.assertEqual(len({carlito_width(w) for w in words}), 3)
        # Their minimum widths, cell margins included, exceed the 451.3 pt of text.
        self.assertGreater(sum(carlito_width(w) + 10.8 for w in words), rules.TEXT_W / 20)
        for table, eighths in ((tables[3], 48), (tables[4], 24)):
            self.assertEqual(val(table, f"{W}tblPr/{W}tblW", "type"), "pct")
            self.assertEqual(set(borders(table).values()), {eighths})

        # E-table-autofit-beside-*: the picture and the two tables beside it.
        for name, mode in (("E-table-autofit-beside-15", 15), ("E-table-autofit-beside-14", 14),
                           ("E-table-autofit-beside-constrained-14", 14)):
            doc, parts, body = load(name)
            self.assertEqual(doc.mode, mode)
            self.assertIn("word/media/image1.png", parts)
            shapes = list(body.iter("{urn:schemas-microsoft-com:vml}shape"))
            self.assertEqual(len(shapes), 2, name)
            for shape in shapes:
                self.assertIn("width:216pt;height:108pt", shape.get("style"))
                self.assertIn("mso-position-horizontal-relative:margin", shape.get("style"))
            autofit, fixed = body.findall(f"{W}tbl")
            starts = [p for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]
            self.assertEqual([p.find(f"{W}pPr/{W}pageBreakBefore") is not None for p in starts],
                             [False, True], name)
            self.assertIsNone(autofit.find(f"{W}tblPr/{W}tblLayout"))
            cells = [[texts(tc) for tc in tr.findall(f"{W}tc")] for tr in autofit.iter(f"{W}tr")]
            widest = sum(max(carlito_width(row[c]) for row in cells) + 10.8 for c in range(3))
            # About 120 pt: well within the 226 pt beside the picture and its 9 pt gap.
            self.assertLess(abs(widest - 120), 5, name)
            self.assertEqual(val(fixed, f"{W}tblPr/{W}tblLayout", "type"), "fixed")
            self.assertEqual(val(fixed, f"{W}tblPr/{W}tblW", "w"), "3000")

        # E-table-header-repeat-limit and -single-tall.
        for name, heads in (("E-table-header-repeat-limit", [22, 22]),
                            ("E-table-header-repeat-single-tall", [60])):
            _, _, body = load(name)
            (table,) = body.findall(f"{W}tbl")
            rows = table.findall(f"{W}tr")
            self.assertEqual(len(rows), len(heads) + 10, name)
            for row, count in zip(rows, heads):
                self.assertIsNotNone(row.find(f"{W}trPr/{W}tblHeader"))
                self.assertEqual(texts(row.find(f"{W}tc")).count("Head"), count)
            self.assertIsNone(rows[len(heads)].find(f"{W}trPr/{W}tblHeader"))
            after = [texts(p) for p in body.findall(f"{W}p")][-2:]
            self.assertEqual(after[-1], "End of the document.")
            self.assertEqual(after[0] == "After the table.", len(heads) == 2, name)

        # E-table-row-exact-valign.
        _, _, body = load("E-table-row-exact-valign")
        seen = []
        for table in body.findall(f"{W}tbl"):
            row = table.findall(f"{W}tr")[1]
            seen.append((val(row, f"{W}trPr/{W}trHeight"), val(row, f"{W}trPr/{W}trHeight", "hRule"),
                         val(row, f"{W}tc/{W}tcPr/{W}vAlign"), texts(row.find(f"{W}tc"))))
        self.assertEqual(seen, [("800", "exact", "top", "Short"), ("800", "exact", "center", "Short"),
                                ("800", "exact", "bottom", "Short"),
                                ("800", "atLeast", "center", "Short")])

        # E-table-nested-empty-para-14: the first cell ends with a nested table and then an
        # empty paragraph, or one of text.
        doc, _, body = load("E-table-nested-empty-para-14")
        self.assertEqual(doc.mode, 14)
        ends = []
        for table in body.findall(f"{W}tbl"):
            first = table.find(f"{W}tr/{W}tc")
            children = [child.tag for child in first if child.tag != f"{W}tcPr"]
            self.assertEqual(children[-2:], [f"{W}tbl", f"{W}p"])
            ends.append(texts(list(first)[-1]))
        self.assertEqual(ends, ["", "After the nested table"])

        # E-header-cut: one section per case, with its page size, header distance and part.
        _, parts, body = load("E-header-cut")
        sections = list(body.iter(f"{W}sectPr"))
        self.assertEqual(len(sections), 6)
        sizes = [(val(s, f"{W}pgSz", "w"), val(s, f"{W}pgSz", "h")) for s in sections]
        a4, letter, a5 = ("11906", "16838"), ("12240", "15840"), ("8391", "11906")
        self.assertEqual(sizes, [a4, a4, a4, letter, a5, a4])
        self.assertEqual([val(s, f"{W}pgMar", "header") for s in sections],
                         ["708", "708", "1440", "708", "708", "708"])
        rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
        targets = {rel.get("Id"): rel.get("Target") for rel in rels}
        r_id = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
        # A section without a default header or footer of its own shows the previous one's
        # (E-section-restart-parity); what each section shows:
        shown, header, footer = [], None, None
        for s in sections:
            for ref in s:
                if ref.tag in (f"{W}headerReference", f"{W}footerReference"):
                    self.assertEqual(ref.get(f"{W}type"), "default")
                    if ref.tag == f"{W}headerReference":
                        header = targets[ref.get(r_id)]
                    else:
                        footer = targets[ref.get(r_id)]
            shown.append((header, footer))
        self.assertEqual(shown, [(f"header{n}.xml", None) for n in range(1, 6)]
                         + [("header6.xml", "footer6.xml")])
        (empty,) = ElementTree.fromstring(parts["word/header6.xml"]).findall(f"{W}p")
        self.assertEqual(texts(empty), "")
        self.assertIsNone(empty.find(f"{W}pPr/{W}shd"))
        for target, count, height in (("header1.xml", 400, "20"), ("header2.xml", 200, "40"),
                                      ("footer6.xml", 200, "40")):
            paragraphs = ElementTree.fromstring(parts[f"word/{target}"]).findall(f"{W}p")
            self.assertEqual(len(paragraphs), count, target)
            self.assertEqual({(val(p, f"{W}pPr/{W}spacing", "line"),
                               val(p, f"{W}pPr/{W}spacing", "lineRule")) for p in paragraphs},
                             {(height, "exact")}, target)
            self.assertEqual({texts(p) for p in paragraphs}, {""}, target)
            # Bands of 20 (1 pt) or 10 (2 pt) lines, alternately grey and dark grey.
            band = 20 if height == "20" else 10
            fills = [val(p, f"{W}pPr/{W}shd", "fill") for p in paragraphs]
            self.assertEqual(fills, [("D9D9D9", "808080")[(n // band) % 2] for n in range(count)],
                             target)
        for target in ("header3.xml", "header4.xml", "header5.xml"):
            (paragraph,) = ElementTree.fromstring(parts[f"word/{target}"]).findall(f"{W}p")
            self.assertEqual(len(paragraph.findall(f"{W}r/{W}br")), 39, target)
            self.assertEqual(val(paragraph, f"{W}pPr/{W}spacing", "line"), "240", target)

        # E-number-formats-letters: the sections restart at the numbers the purpose names.
        _, _, body = load("E-number-formats-letters")
        sections = list(body.iter(f"{W}sectPr"))
        self.assertEqual([int(val(s, f"{W}pgNumType", "start")) for s in sections],
                         [520, 780, 781, 1040, 1300, 1664, 5000, 10000])
        instructions = [f.get(f"{W}instr").strip() for f in body.iter(f"{W}fldSimple")]
        self.assertEqual(len(instructions), 40)
        self.assertEqual(set(instructions), {f"PAGE \\* {s}" for s in
                                             ("Arabic", "ALPHABETIC", "alphabetic", "ROMAN",
                                              "roman")})

        # E-superscript-steps: every half point from 8 to 14 pt in both fonts.
        _, _, body = load("E-superscript-steps")
        found = []
        for p in labels(body):
            runs = p.findall(f"{W}r")[1:]
            self.assertEqual([val(r, f"{W}rPr/{W}vertAlign") for r in runs],
                             [None, "superscript", None, "subscript"])
            self.assertEqual(len({val(r, f"{W}rPr/{W}sz") for r in runs}), 1)
            found.append((val(runs[0], f"{W}rPr/{W}rFonts", "ascii"),
                          int(val(runs[0], f"{W}rPr/{W}sz"))))
        self.assertEqual(found, [(font, hp) for font in ("Calibri", "Liberation Sans")
                                 for hp in range(16, 29)])

        # E-table-float-center-margins: unequal margins, four anchors, placed from the page.
        _, _, body = load("E-table-float-center-margins")
        (section,) = body.iter(f"{W}sectPr")
        self.assertEqual((val(section, f"{W}pgMar", "left"), val(section, f"{W}pgMar", "right")),
                         ("2880", "720"))
        placed = [(val(t, f"{W}tblPr/{W}tblpPr", "horzAnchor"),
                   val(t, f"{W}tblPr/{W}tblpPr", "vertAnchor"),
                   val(t, f"{W}tblPr/{W}tblpPr", "tblpXSpec"),
                   val(t, f"{W}tblPr/{W}tblpPr", "tblpY")) for t in body.findall(f"{W}tbl")]
        self.assertEqual(placed, [(None, "page", "center", "2000"),
                                  ("margin", "page", "center", "4400"),
                                  ("page", "page", "center", "6800"),
                                  ("text", "page", "center", "9200")])

        # E-table-style-defaults-size-13-12-14 and -10-11-14: the sizes the name gives.
        for defaults_pt, normal_pt in ((13, 12), (10, 11)):
            name = f"E-table-style-defaults-size-{defaults_pt}-{normal_pt}-14"
            doc, parts, body = load(name)
            self.assertEqual(doc.mode, 14)
            styles = ElementTree.fromstring(parts["word/styles.xml"])
            self.assertEqual(val(styles, f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}sz"),
                             str(2 * defaults_pt), name)
            self.assertIsNone(styles.find(f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}jc"), name)
            normal = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Normal")
            self.assertEqual(val(normal, f"{W}rPr/{W}sz"), str(2 * normal_pt), name)
            self.assertEqual(val(normal, f"{W}pPr/{W}jc"), "left", name)
            big = next(s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Big")
            self.assertEqual(val(big, f"{W}rPr/{W}sz"), "28")
            (table,) = body.findall(f"{W}tbl")
            self.assertEqual(val(table, f"{W}tblPr/{W}tblStyle"), "Big")
            self.assertIn(f"document defaults {defaults_pt} pt, Normal {normal_pt} pt",
                          texts(body.find(f"{W}p")))

        # E-underline-trailspace-indent: the spaces end where the labels say, for Carlito's
        # space (Calibri's twin) and the 72 pt right indent.
        _, _, body = load("E-underline-trailspace-indent")
        samples = [p for p in body.findall(f"{W}p") if p.find(f"{W}pPr/{W}ind") is not None]
        self.assertEqual([val(p, f"{W}pPr/{W}ind", "right") for p in samples], ["1440"] * 4)
        right_margin = rules.TEXT_W / 20
        for sample, (count, _) in zip(samples, rules.TRAILING_SPACES_INDENT):
            value = texts(sample)
            self.assertEqual(value.count(" "), 4 + count)
            self.assertIsNotNone(sample.find(f"{W}r/{W}rPr/{W}u"))
            words = carlito_width(" ".join(["underlined"] * 5))
            end = words + count * carlito_width(" ")
            label = dict(rules.TRAILING_SPACES_INDENT)[count]
            if label.startswith("11 pt before the right indent"):
                self.assertAlmostEqual(end, right_margin - 72 - 11, delta=2)
            elif label.startswith("36 pt past the right indent"):
                self.assertAlmostEqual(end, right_margin - 36, delta=2)
            elif label.startswith("11 pt past the right margin"):
                self.assertAlmostEqual(end, right_margin + 11, delta=2)
            else:
                self.assertAlmostEqual(end, right_margin + 101, delta=2)

        # E-para-shading-borders-sides: per paragraph its text's start, shading, the sides of
        # its border with their distance from the text, and its space before and after.
        _, _, body = load("E-para-shading-borders-sides")
        seen = []
        for p in body.findall(f"{W}p"):
            sides = p.find(f"{W}pPr/{W}pBdr")
            seen.append((
                texts(p).split(":")[0],
                val(p, f"{W}pPr/{W}shd", "fill"),
                None if sides is None else [(side.tag[len(W):], side.get(f"{W}space"))
                                             for side in sides],
                val(p, f"{W}pPr/{W}spacing", "before"),
                val(p, f"{W}pPr/{W}spacing", "after"),
            ))
        plain = ("not shaded", None, None, None, None)
        self.assertEqual(seen, [
            ("Case 01", "D9D9D9", [("left", "4"), ("right", "4")], None, None), plain,
            ("Case 02", "D9D9D9", [("top", "4"), ("bottom", "4")], None, None), plain,
            ("Case 03", "D9D9D9", [("left", "0")], None, None), plain,
            ("Case 04", "D9D9D9", None, None, "240"), ("Case 04", None, None, "240", None),
            plain,
            ("Case 05", None, None, None, "240"), ("Case 05", "D9D9D9", None, "240", None),
        ])

    def test_drawing_namespaces_are_declared_where_they_are_used(self):
        # A part declares wp, wps and mc only when it uses them (mc also for mc:Ignorable),
        # and an mc:Choice requires only prefixes its part declares on its root.
        for doc in self.docs:
            for name, data in rules.parts(doc):
                if not name.endswith(".xml") or b"<w:" not in data:
                    continue
                xml = data.decode()
                root = xml[xml.index("<w:"):xml.index(">", xml.index("<w:"))]
                for prefix in ("wp", "wps", "mc"):
                    used = f"<{prefix}:" in xml or f" {prefix}:Ignorable=" in root
                    self.assertEqual(f"xmlns:{prefix}=" in root, used,
                                     f"{doc.name}: {name}: {prefix}")
                for required in re.findall(r'<mc:Choice Requires="([^"]*)"', xml):
                    for prefix in required.split():
                        self.assertIn(f"xmlns:{prefix}=", root, f"{doc.name}: {name}")

    def test_drawing_markup_follows_the_schema_order(self):
        # The sequences of ECMA-376 Part 1 for wp:inline (§20.4.2.8), wp:anchor (§20.4.2.3),
        # the shape properties (§20.1.2.2.35), bodyPr (§21.1.2.1.1) and pic:pic (§20.2.2.5),
        # and of [MS-ODRAWXML] 2.3.4 for wps:wsp: every child at its place in the sequence,
        # once, and the required ones there. Word refuses a document that breaks them.
        a = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        wps = "{http://schemas.microsoft.com/office/word/2010/wordprocessingShape}"
        pic = "{http://schemas.openxmlformats.org/drawingml/2006/picture}"
        wrap = {f"{wp}{k}" for k in ("wrapNone", "wrapSquare", "wrapTight", "wrapThrough",
                                      "wrapTopAndBottom")}
        fill = {f"{a}{k}" for k in ("noFill", "solidFill", "gradFill", "blipFill", "pattFill",
                                     "grpFill")}
        shape_properties = ([{f"{a}xfrm"}, {f"{a}prstGeom"}, fill, {f"{a}ln"},
                             {f"{a}effectLst", f"{a}effectDag"}], [])
        sequences = {
            f"{wp}inline": ([{f"{wp}extent"}, {f"{wp}effectExtent"}, {f"{wp}docPr"},
                             {f"{wp}cNvGraphicFramePr"}, {f"{a}graphic"}], [0, 2, 4]),
            f"{wp}anchor": ([{f"{wp}simplePos"}, {f"{wp}positionH"}, {f"{wp}positionV"},
                             {f"{wp}extent"}, {f"{wp}effectExtent"}, wrap, {f"{wp}docPr"},
                             {f"{wp}cNvGraphicFramePr"}, {f"{a}graphic"}], [0, 1, 2, 3, 5, 6, 8]),
            f"{wps}wsp": ([{f"{wps}cNvPr"}, {f"{wps}cNvSpPr", f"{wps}cNvCnPr"}, {f"{wps}spPr"},
                           {f"{wps}style"}, {f"{wps}txbx"}, {f"{wps}bodyPr"}], [1, 2, 5]),
            f"{wps}spPr": shape_properties,
            f"{pic}spPr": shape_properties,
            f"{wps}bodyPr": ([{f"{a}prstTxWarp"},
                              {f"{a}noAutofit", f"{a}normAutofit", f"{a}spAutoFit"}], []),
            f"{pic}pic": ([{f"{pic}nvPicPr"}, {f"{pic}blipFill"}, {f"{pic}spPr"}], [0, 1, 2]),
            f"{pic}nvPicPr": ([{f"{pic}cNvPr"}, {f"{pic}cNvPicPr"}], [0, 1]),
            f"{pic}blipFill": ([{f"{a}blip"}, {f"{a}srcRect"}, {f"{a}tile", f"{a}stretch"}],
                               []),
            f"{a}xfrm": ([{f"{a}off"}, {f"{a}ext"}], []),
        }
        seen = set()
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            for name, data in parts.items():
                if not re.fullmatch(r"word/(document|header\d+|footer\d+)\.xml", name):
                    continue
                for element in ElementTree.fromstring(data).iter():
                    if element.tag not in sequences:
                        continue
                    seen.add(element.tag)
                    order, required = sequences[element.tag]
                    places = []
                    for child in element:
                        place = [k for k, tags in enumerate(order) if child.tag in tags]
                        self.assertEqual(len(place), 1, f"{doc.name}: {child.tag} in {element.tag}")
                        places.append(place[0])
                    where = f"{doc.name}: {element.tag}"
                    self.assertEqual(places, sorted(set(places)), where)
                    for k in required:
                        self.assertIn(k, places, f"{where} lacks {order[k]}")
        self.assertEqual(seen, set(sequences))

    def test_box_case_labels_stay_with_their_boxes(self):
        # A label whose drawing follows in one of the next two paragraphs is kept on the page
        # of that paragraph (w:keepNext), and so is a paragraph between them, so that no
        # label ends a page without its box.
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        v = "{urn:schemas-microsoft-com:vml}"

        def drawn(p):
            return any(p.find(f".//{tag}") is not None
                       for tag in (f"{wp}inline", f"{wp}anchor", f"{v}shape"))

        seen = 0
        for doc in self.docs:
            # The floating boxes of E-textbox-inline-floating are placed from the margin and
            # the page, wherever their anchors fall.
            if not doc.name.startswith(("E-textbox-", "E-shape-colors")) or (
                doc.name == "E-textbox-inline-floating"
            ):
                continue
            body = ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"])
            paragraphs = body.find(f"{W}body").findall(f"{W}p")
            for k, p in enumerate(paragraphs):
                label = "".join(t.text or "" for t in p.findall(f"{W}r/{W}t"))
                following = paragraphs[k + 1:k + 3]
                if not label.startswith("Case ") or drawn(p) or not any(map(drawn, following)):
                    continue
                seen += 1
                held = next(n for n, q in enumerate(following) if drawn(q))
                for kept in [p] + following[:held]:
                    self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepNext"), f"{doc.name}: {label}")
        self.assertGreater(seen, 30)

    def test_drawing_revision_and_form_field_ids_are_unique(self):
        # Word refuses a document whose drawings share a docPr id; revisions and the ranges
        # of moves have ids of their own, a move's two ranges share a name, and no two legacy
        # form fields have one name.
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            roots = [ElementTree.fromstring(data) for name, data in parts.items()
                     if re.fullmatch(r"word/(document|header\d+|footer\d+)\.xml", name)]
            drawings = [e.get("id") for root in roots for e in root.iter(f"{wp}docPr")]
            self.assertEqual(len(drawings), len(set(drawings)), doc.name)
            revisions = [e.get(f"{W}id") for root in roots for e in root.iter()
                         if e.tag[len(W):] in ("del", "ins", "moveFrom", "moveTo",
                                               "moveFromRangeStart", "moveToRangeStart")]
            self.assertEqual(len(revisions), len(set(revisions)), doc.name)
            moves = {}
            for root in roots:
                for kind in ("moveFrom", "moveTo"):
                    for e in root.iter(f"{W}{kind}RangeStart"):
                        moves.setdefault(e.get(f"{W}name"), []).append(kind)
            for name, kinds in moves.items():
                self.assertEqual(sorted(kinds), ["moveFrom", "moveTo"], f"{doc.name}: {name}")
            forms = [name.get(f"{W}val") for root in roots for data in root.iter(f"{W}ffData")
                     for name in data.iter(f"{W}name")]
            self.assertEqual(len(forms), len(set(forms)), doc.name)

    def test_batch_9_documents_have_the_markup_their_labels_name(self):
        by_name = {doc.name: doc for doc in self.docs}
        a = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        wps = "{http://schemas.microsoft.com/office/word/2010/wordprocessingShape}"
        v = "{urn:schemas-microsoft-com:vml}"
        emu = 12700

        def load(name):
            doc = by_name[name]
            parts = dict(rules.parts(doc))
            return doc, parts, ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")

        def texts(element):
            return "".join(t.text or "" for t in element.iter(f"{W}t"))

        def labels(body):
            return [texts(p) for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]

        def boxes(element):
            return list(element.iter(f"{wps}wsp"))

        def insets(shape):
            body_pr = shape.find(f"{wps}bodyPr")
            return tuple(body_pr.get(f"{side}Ins") for side in "ltrb")

        def size(element):
            ext = element.find(f".//{wp}extent")
            return int(ext.get("cx")) / emu, int(ext.get("cy")) / emu

        def box_paragraphs(shape):
            return shape.findall(f"{wps}txbx/{W}txbxContent/{W}p")

        def twips(p, path, name):
            found = p.find(f"{W}pPr/{path}")
            return None if found is None else found.get(f"{W}{name}")

        # E-textbox-insets: four inline boxes of 216 x 90 pt with the insets their labels
        # name, in EMUs.
        _, _, body = load("E-textbox-insets")
        shapes = boxes(body)
        self.assertEqual([insets(s) for s in shapes], [
            (None,) * 4, ("0",) * 4, (str(18 * emu),) * 4,
            (str(36 * emu), str(12 * emu), "0", "0")])
        self.assertEqual({size(d) for d in body.iter(f"{wp}inline")}, {(216, 90)})
        self.assertEqual(len(labels(body)), 4)
        for shape in shapes:
            self.assertEqual(shape.find(f"{wps}cNvSpPr").get("txBox"), "1")
            line = shape.find(f"{wps}spPr/{a}ln")
            self.assertEqual(line.get("w"), "6350")

        # E-textbox-anchor: top, centre and bottom, with one line and with six.
        _, _, body = load("E-textbox-anchor")
        shapes = boxes(body)
        self.assertEqual([s.find(f"{wps}bodyPr").get("anchor") for s in shapes],
                         ["t", "ctr", "b"] * 2)
        self.assertEqual([len(box_paragraphs(s)) for s in shapes], [1] * 3 + [6] * 3)
        # Six lines of Calibri 11 pt (13.43 pt each) are taller than the box.
        self.assertEqual({size(d) for d in body.iter(f"{wp}inline")}, {(216, 48)})
        self.assertGreater(6 * 13.43, size(body.find(f".//{wp}inline"))[1])
        for label, shape in zip(labels(body), shapes):
            self.assertIn(f"anchor {shape.find(f'{wps}bodyPr').get('anchor')} ", label)

        # E-textbox-spacing: 12 pt before the first paragraph and after the last only where
        # the label says so, at each anchor, insets of 0.
        _, _, body = load("E-textbox-spacing")
        shapes = boxes(body)
        self.assertEqual([s.find(f"{wps}bodyPr").get("anchor") for s in shapes],
                         ["t", "t", "b", "b", "ctr", "ctr", "ctr"])
        self.assertEqual({insets(s) for s in shapes}, {("0",) * 4})
        spaced = [(twips(box_paragraphs(s)[0], f"{W}spacing", "before"),
                   twips(box_paragraphs(s)[-1], f"{W}spacing", "after")) for s in shapes]
        # At the centre, space before alone and after alone: both kept and both dropped
        # would put the text of one box with both at the same place.
        self.assertEqual(spaced, [(None, None), ("240", None), (None, None), (None, "240"),
                                  (None, None), ("240", None), (None, "240")])

        # E-textbox-autofit: spAutoFit on the boxes written too short and too tall.
        _, _, body = load("E-textbox-autofit")
        shapes = boxes(body)
        fits = [s.find(f"{wps}bodyPr")[0].tag[len(a):] for s in shapes]
        self.assertEqual(fits, ["spAutoFit", "spAutoFit", "noAutofit", "spAutoFit"])
        self.assertEqual([size(d)[1] for d in body.iter(f"{wp}inline")], [20, 120, 20, 20])
        self.assertEqual([len(box_paragraphs(s)) for s in shapes], [4, 1, 4, 1])
        last = box_paragraphs(shapes[3])[0]
        self.assertEqual((twips(last, f"{W}spacing", "before"),
                          twips(last, f"{W}spacing", "after")), ("240", "240"))

        # E-textbox-fill-outline: three dark fills without an outline, outlines of 6 pt
        # without an alignment and aligned inside, and one of 0.5 pt; no w:color on the text.
        _, _, body = load("E-textbox-fill-outline")
        shapes = boxes(body)
        fills = [s.find(f"{wps}spPr/{a}solidFill/{a}srgbClr") for s in shapes]
        self.assertEqual([f.get("val") if f is not None else None for f in fills],
                         ["404040", "7F7F7F", "002060", None, None, None])
        lines = [s.find(f"{wps}spPr/{a}ln") for s in shapes]
        self.assertEqual([(ln.get("w"), ln.get("algn"), ln.find(f"{a}noFill") is not None)
                          for ln in lines],
                         [(None, None, True)] * 3 + [("76200", None, False),
                                                     ("76200", "in", False),
                                                     ("6350", None, False)])
        self.assertEqual(list(body.iter(f"{W}color")), [])

        # E-textbox-lists: one list (numId 1) in the body, in a box of the body and in a box
        # of the header.
        _, parts, body = load("E-textbox-lists")
        (box,) = boxes(body)
        in_box = [texts(p) for p in box_paragraphs(box)
                  if p.find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val") == "1"]
        self.assertEqual(in_box, ["Box item, first", "Box item, second"])
        in_body = [texts(p) for p in body.findall(f"{W}p")
                   if p.find(f"{W}pPr/{W}numPr/{W}numId") is not None]
        self.assertEqual(len(in_body), 5)
        header = ElementTree.fromstring(parts["word/header1.xml"])
        (header_box,) = boxes(header)
        self.assertEqual(
            [p.find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val")
             for p in box_paragraphs(header_box)], ["1"])
        numbering = ElementTree.fromstring(parts["word/numbering.xml"])
        self.assertEqual([n.get(f"{W}numId") for n in numbering.iter(f"{W}num")], ["1"])

        # E-textbox-footer-page: the footer's box holds a PAGE field; three pages.
        _, parts, body = load("E-textbox-footer-page")
        footer = ElementTree.fromstring(parts["word/footer1.xml"])
        (box,) = boxes(footer)
        self.assertEqual([f.get(f"{W}instr") for f in box.iter(f"{W}fldSimple")], [" PAGE "])
        breaks = [b for b in body.iter(f"{W}br") if b.get(f"{W}type") == "page"]
        self.assertEqual(len(breaks), 2)

        # E-textbox-inline-floating: two inline boxes in lines of text, and two floating ones
        # placed from the margin and from the page, not wrapped.
        _, _, body = load("E-textbox-inline-floating")
        self.assertEqual([size(d) for d in body.iter(f"{wp}inline")], [(72, 18), (72, 48)])
        anchors = list(body.iter(f"{wp}anchor"))
        placed = [(d.find(f"{wp}positionH").get("relativeFrom"),
                   int(d.find(f"{wp}positionH/{wp}posOffset").text) / emu,
                   d.find(f"{wp}positionV").get("relativeFrom"),
                   int(d.find(f"{wp}positionV/{wp}posOffset").text) / emu) for d in anchors]
        self.assertEqual(placed, [("margin", 144, "margin", 360), ("page", 300, "page", 600)])
        self.assertEqual([d.find(f"{wp}wrapNone") is not None for d in anchors], [True, True])
        inline_paragraphs = [p for p in body.findall(f"{W}p") if p.find(f".//{wp}inline")
                             is not None]
        for p in inline_paragraphs:
            self.assertTrue(texts(p).endswith(" after."), texts(p))

        # E-textbox-vml: four floating VML text boxes with the insets and anchors their
        # labels name, each in the paragraph of its anchor, and an inline one; every one
        # tall enough for its text inside the insets.
        _, _, body = load("E-textbox-vml")
        shapes = list(body.iter(f"{v}shape"))
        self.assertEqual([s.find(f"{v}textbox").get("inset") for s in shapes],
                         [None, "18pt,18pt,18pt,18pt", "0,0,0,0", "0,0,0,0", None])
        styles = [dict(item.split(":", 1) for item in s.get("style").split(";"))
                  for s in shapes]
        self.assertEqual([s.get("v-text-anchor") for s in styles],
                         [None, None, "middle", "bottom", None])
        self.assertEqual([s.get("position") for s in styles], ["absolute"] * 4 + [None])
        self.assertEqual({(s["width"], s["height"]) for s in styles}, {("216pt", "90pt")})
        for style in styles[:4]:
            self.assertEqual((style["margin-left"], style["margin-top"],
                              style["mso-position-horizontal-relative"]),
                             ("144pt", "12pt", "margin"))
        for n, shape in enumerate(shapes[:4], 1):
            holder = next(p for p in body.findall(f"{W}p") if shape in list(p.iter(f"{v}shape")))
            self.assertTrue(texts(holder).endswith(f"The anchor of case {n:02d}."), n)
        # Three lines of 13.43 pt fit inside the insets of 18 pt.
        self.assertLess(3 * 13.43 + 36, float(styles[1]["height"].removesuffix("pt")))

        # E-textbox-from-paragraph: one line in a box of 144 x 36 pt, top and bottom insets
        # of 0, anchored at the centre, top and bottom, placed at the top of a paragraph
        # with 4 pt before, and once with none.
        _, _, body = load("E-textbox-from-paragraph")
        anchors = list(body.iter(f"{wp}anchor"))
        self.assertEqual([boxes(d)[0].find(f"{wps}bodyPr").get("anchor") for d in anchors],
                         ["ctr", "t", "b", "ctr"])
        self.assertEqual({insets(boxes(d)[0]) for d in anchors},
                         {(str(emu * 72 // 10), "0", str(emu * 72 // 10), "0")})
        self.assertEqual({(d.find(f"{wp}positionV").get("relativeFrom"),
                           d.find(f"{wp}positionV/{wp}posOffset").text,
                           d.find(f"{wp}positionH").get("relativeFrom"),
                           d.find(f"{wp}positionH/{wp}posOffset").text) for d in anchors},
                         {("paragraph", "0", "margin", str(144 * emu))})
        self.assertEqual({size(d) for d in anchors}, {(144, 36)})
        self.assertEqual([len(box_paragraphs(boxes(d)[0])) for d in anchors], [1] * 4)
        children = body.findall(f"{W}p")
        holders = [p for p in children if p.find(f".//{wp}anchor") is not None]
        # The label and the empty paragraph stay on the page of the box (w:keepNext).
        for holder in holders:
            at = children.index(holder)
            for kept in children[at - 2:at]:
                self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepNext"))
        self.assertEqual([twips(p, f"{W}spacing", "before") for p in holders],
                         ["80", "80", "80", "0"])
        # Before each, an empty paragraph without space after, so that the space before
        # takes effect: Word lays out the larger of the two.
        for holder in holders:
            before = children[children.index(holder) - 1]
            self.assertEqual((texts(before), twips(before, f"{W}spacing", "after")), ("", None))
            self.assertTrue(texts(children[children.index(holder) - 2]).startswith("Case "))

        # E-textbox-bar-tab: the same paragraph with a bar tab at 72 pt and 12 pt before
        # and after, in a box 288 pt wide and in the body, 288 pt wide too.
        _, _, body = load("E-textbox-bar-tab")
        (box,) = boxes(body)
        (inside,) = box_paragraphs(box)
        outside = [p for p in body.findall(f"{W}p") if p.find(f"{W}pPr/{W}tabs") is not None]
        self.assertEqual(len(outside), 1)
        for p in (inside, outside[0]):
            stop = p.find(f"{W}pPr/{W}tabs/{W}tab")
            self.assertEqual((stop.get(f"{W}val"), stop.get(f"{W}pos")), ("bar", "1440"))
            self.assertEqual((twips(p, f"{W}spacing", "before"),
                              twips(p, f"{W}spacing", "after")), ("240", "240"))
        self.assertEqual(texts(inside), texts(outside[0]))
        self.assertEqual(rules.TEXT_W - int(twips(outside[0], f"{W}ind", "right")), 288 * 20)
        self.assertEqual(size(body.find(f".//{wp}inline"))[0], 288)

        # E-shape-colors: shapes without text; RGB and accent1 the same colour, shaded and
        # tinted 50 %, a fill from the theme through wps:style, and outlines of 6 pt.
        doc, parts, body = load("E-shape-colors")
        theme = ElementTree.fromstring(parts["word/theme/theme1.xml"])
        self.assertEqual(theme.find(f".//{a}accent1/{a}srgbClr").get("val"), "4F81BD")
        self.assertEqual(theme.find(f".//{a}accent2/{a}srgbClr").get("val"), "CC6633")
        first_fill = theme.find(f".//{a}fillStyleLst")[0]
        self.assertEqual(first_fill.find(f"{a}schemeClr").get("val"), "phClr")
        shapes = boxes(body)
        self.assertEqual([s.find(f"{wps}txbx") for s in shapes], [None] * 9)

        def colour(element):
            if element is None:
                return None
            (color,) = list(element)
            transforms = tuple((t.tag[len(a):], t.get("val")) for t in color)
            return color.tag[len(a):], color.get("val"), transforms

        shade, tint = (("shade", "50000"),), (("tint", "50000"),)
        rgb, accent = ("srgbClr", "4F81BD"), ("schemeClr", "accent1")
        self.assertEqual([colour(s.find(f"{wps}spPr/{a}solidFill")) for s in shapes], [
            (*rgb, ()), (*rgb, shade), (*accent, ()), (*accent, shade), (*rgb, tint),
            (*accent, tint), None, None, None])
        self.assertEqual(colour(shapes[6].find(f"{wps}style/{a}fillRef")), (*accent, shade))
        self.assertEqual(shapes[6].find(f"{wps}style/{a}fillRef").get("idx"), "1")
        self.assertIsNone(shapes[6].find(f"{wps}spPr/{a}noFill"))
        self.assertEqual([colour(s.find(f"{wps}spPr/{a}ln/{a}solidFill")) for s in shapes[7:]],
                         [(*rgb, shade), (*accent, shade)])
        self.assertEqual([s.find(f"{wps}spPr/{a}ln").get("w") for s in shapes[7:]],
                         ["76200"] * 2)
        for s in shapes[:7]:
            self.assertIsNotNone(s.find(f"{wps}spPr/{a}ln/{a}noFill"))
        self.assertEqual({size(d) for d in body.iter(f"{wp}inline")}, {(100, 40)})

        # E-paragraph-units-sizes: the sizes of the style, mark and text that each label
        # names, beside indents and spacing in units and in points.
        doc, parts, body = load("E-paragraph-units-sizes")
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        (size14,) = [s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Size14"]
        self.assertEqual(size14.find(f"{W}rPr/{W}sz").get(f"{W}val"), "28")
        cases = [p for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]

        def half(element):
            return None if element is None else int(element.get(f"{W}val")) / 2

        written = [(twips(p, f"{W}pStyle", "val"), half(p.find(f"{W}pPr/{W}rPr/{W}sz")),
                    {half(r.find(f"{W}rPr/{W}sz")) for r in p.findall(f"{W}r")}) for p in cases]
        self.assertEqual(written, [("Size14", 11, {10}), (None, 14, {10}), (None, 10, {14}),
                                   ("Size14", None, {None}), ("Size14", 11, {10}),
                                   (None, 14, {10})])
        for p in cases[:4]:
            self.assertEqual({k: twips(p, f"{W}ind", k) for k in
                              ("left", "leftChars", "hanging", "hangingChars")},
                             {"left": "1440", "leftChars": "300", "hanging": "360",
                              "hangingChars": "100"})
        for p in cases[4:]:
            self.assertEqual((twips(p, f"{W}spacing", "before"),
                              twips(p, f"{W}spacing", "beforeLines")), ("120", "100"))

        # E-paragraph-units-line-grid and -char-grid: the grid each names, in the section.
        for name, grid in (("E-paragraph-units-line-grid", {"type": "lines",
                                                            "linePitch": "480"}),
                           ("E-paragraph-units-char-grid", {"type": "linesAndChars",
                                                            "linePitch": "360",
                                                            "charSpace": "40960"})):
            _, _, body = load(name)
            (doc_grid,) = body.iter(f"{W}docGrid")
            self.assertEqual({k[len(W):]: val for k, val in doc_grid.attrib.items()}, grid)
        _, _, body = load("E-paragraph-units-line-grid")
        cases = [p for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]
        self.assertEqual([(twips(p, f"{W}spacing", "before"),
                           twips(p, f"{W}spacing", "beforeLines"),
                           twips(p, f"{W}spacing", "after"),
                           twips(p, f"{W}spacing", "afterLines")) for p in cases],
                         [("120", "100", None, None), ("120", "50", None, None),
                          ("120", None, None, None), (None, None, "120", "100")])
        _, _, body = load("E-paragraph-units-char-grid")
        cases = [p for p in body.findall(f"{W}p") if texts(p).startswith("Case ")]
        self.assertEqual([{k: twips(p, f"{W}ind", k) for k in
                           ("left", "leftChars", "hanging", "hangingChars")} for p in cases],
                         [{"left": "1440", "leftChars": "200", "hanging": None,
                           "hangingChars": None},
                          {"left": "1440", "leftChars": None, "hanging": "360",
                           "hangingChars": "100"},
                          {"left": "1440", "leftChars": None, "hanging": None,
                           "hangingChars": None}])

        # E-hidden-pictures: the pictures of cases 2 to 6 are in hidden runs, that of case 1
        # is not, and the paragraph of case 6 is hidden with its mark.
        _, parts, body = load("E-hidden-pictures")
        picture_runs = [r for r in body.iter(f"{W}r")
                        if r.find(f"{W}drawing") is not None or r.find(f"{W}pict") is not None]
        self.assertEqual([r.find(f"{W}rPr/{W}vanish") is not None for r in picture_runs],
                         [False, True, True, True, True, True])
        def floats(r):
            shape = r.find(f".//{v}shape")
            return (r.find(f".//{wp}anchor") is not None
                    or shape is not None and "position:absolute" in shape.get("style"))

        self.assertEqual([floats(r) for r in picture_runs],
                         [False, False, False, True, True, False])
        hidden_marks = [p for p in body.findall(f"{W}p")
                        if p.find(f"{W}pPr/{W}rPr/{W}vanish") is not None]
        self.assertEqual(len(hidden_marks), 1)
        self.assertIn(picture_runs[5], list(hidden_marks[0]))

        # E-table-row-exact-cut: row 2 of exact height, a cell with margins, a paragraph
        # indented past the cell, and a nested table with a picture taller than the row.
        _, _, body = load("E-table-row-exact-cut")
        tables = body.findall(f"{W}tbl")
        self.assertEqual(len(tables), 3)
        rows = [t.findall(f"{W}tr")[1] for t in tables]
        self.assertEqual([(r.find(f"{W}trPr/{W}trHeight").get(f"{W}val"),
                           r.find(f"{W}trPr/{W}trHeight").get(f"{W}hRule")) for r in rows],
                         [("800", "exact"), ("600", "exact"), ("800", "exact")])
        first = [r.find(f"{W}tc") for r in rows]
        margins = first[0].find(f"{W}tcPr/{W}tcMar")
        self.assertEqual([(m.tag[len(W):], m.get(f"{W}w")) for m in margins],
                         [("top", "200"), ("bottom", "200")])
        ind = first[1].find(f"{W}p/{W}pPr/{W}ind")
        self.assertEqual((ind.get(f"{W}left"), ind.get(f"{W}right")), ("-400", "-400"))
        (inner,) = first[2].findall(f"{W}tbl")
        (picture,) = inner.iter(f"{v}shape")
        self.assertIn("height:90pt", picture.get("style"))
        height = int(rows[2].find(f"{W}trPr/{W}trHeight").get(f"{W}val")) / 20
        self.assertGreater(90, height)

        # The row-break documents: each case on pages of its own, its label, 40 filler lines
        # of exact 12 pt and a table whose first row crosses into the next page.
        def crossing_cases(name):
            _, parts, body = load(name)
            children = list(body)
            tables = body.findall(f"{W}tbl")
            for case, table in enumerate(tables, 1):
                at = children.index(table)
                label, filler = children[at - 41], children[at - 40:at]
                self.assertTrue(texts(label).startswith(f"Case {case:02d}: "), name)
                self.assertEqual(label.find(f"{W}pPr/{W}pageBreakBefore") is not None,
                                 case > 1, name)
                self.assertEqual([texts(p) for p in filler],
                                 [f"Filler {k:02d}" for k in range(1, 41)], name)
                row = [tr for tr in table.findall(f"{W}tr")
                       if tr.find(f"{W}trPr/{W}tblHeader") is None][0]
                tallest = max(len(tc.findall(f"{W}p")) for tc in row.findall(f"{W}tc"))
                # 58 lines of 12 pt fill a page: the row starts on it and crosses it.
                self.assertLess(1 + 40 + 1, rules.LINES_PER_PAGE, name)
                self.assertGreater(1 + 40 + tallest, rules.LINES_PER_PAGE, name)
                for p in table.iter(f"{W}p"):
                    rule = p.find(f"{W}pPr/{W}spacing")
                    self.assertEqual((rule.get(f"{W}line"), rule.get(f"{W}lineRule")),
                                     ("240", "exact"), name)
            return parts, body, tables

        def starts(table):
            """The first paragraph of the crossing row's second cell and of the next row."""
            rows = table.findall(f"{W}tr")
            return rows[0].findall(f"{W}tc")[1].find(f"{W}p"), rows[1].find(f"{W}tc/{W}p")

        _, body, tables = crossing_cases("E-row-break-fields")
        self.assertEqual(len(tables), 4)
        for table, kind in zip(tables, ("IF", "FORMCHECKBOX", "FORMDROPDOWN", "FORMTEXT")):
            for p in starts(table):
                (first_run, second) = list(p.findall(f"{W}r"))[:2]
                self.assertEqual(first_run.find(f"{W}fldChar").get(f"{W}fldCharType"), "begin")
                self.assertEqual(second.find(f"{W}instrText").text.split()[0], kind)
                begins = [c for c in p.iter(f"{W}fldChar")
                          if c.get(f"{W}fldCharType") == "begin"]
                self.assertEqual(len(begins), 2 if kind == "IF" else 1)
                data = begins[0].find(f"{W}ffData")
                self.assertEqual(data is None, kind == "IF")
        _, body, tables = crossing_cases("E-row-break-hidden")
        self.assertEqual(len(tables), 3)
        hidden = [starts(t) for t in tables]
        for p in hidden[0]:
            self.assertEqual(p.find(f"{W}r/{W}rPr/{W}rStyle").get(f"{W}val"), "HiddenChar")
        for p in hidden[1]:
            self.assertEqual(p.find(f"{W}pPr/{W}pStyle").get(f"{W}val"), "HiddenPara")
        for p in hidden[2]:
            self.assertIsNotNone(p.find(f"{W}r/{W}rPr/{W}vanish"))
        _, body, tables = crossing_cases("E-row-break-revisions")
        self.assertEqual(len(tables), 3)
        for table, kind in zip(tables, ("del", "moveFromRangeStart", "ins")):
            for p in starts(table):
                content = [e for e in p if e.tag != f"{W}pPr"]
                self.assertEqual(content[0].tag, f"{W}{kind}")
        crossing = [p for p in body.findall(f"{W}p") if "Paragraph line 01" in texts(p)]
        (crossing,) = crossing
        order = [e.tag[len(W):] for e in crossing if e.tag != f"{W}pPr"]
        self.assertEqual(order[order.index("del"):order.index("del") + 4],
                         ["del", "moveFromRangeStart", "moveFrom", "moveFromRangeEnd"])
        self.assertEqual(texts(crossing).count("Paragraph line"), 30)
        authors = {e.get(f"{W}author") for e in body.iter() if e.get(f"{W}author")}
        self.assertEqual(authors, {"Officewright"})

        parts, body, tables = crossing_cases("E-row-break-numbers")
        self.assertEqual(len(tables), 3)
        settings = parts["word/settings.xml"].decode()
        self.assertLess(settings.index("<w:defaultTabStop"),
                        settings.index("<w:evenAndOddHeaders/>"))
        self.assertLess(settings.index("<w:evenAndOddHeaders/>"),
                        settings.index("<w:characterSpacingControl"))
        refs = {r.get(f"{W}type"): r for r in body.iter(f"{W}headerReference")}
        self.assertEqual(sorted(refs), ["default", "even"])
        even = ElementTree.fromstring(parts["word/header2.xml"])
        self.assertEqual(texts(even), "1")
        self.assertEqual([f.get(f"{W}instr") for f in even.iter(f"{W}fldSimple")], [" PAGE "])
        rows = [[tr for tr in t.findall(f"{W}tr") if tr.find(f"{W}trPr/{W}tblHeader") is None]
                for t in tables]
        self.assertEqual([texts(r[1].find(f"{W}tc")) for r in rows], ["2", "4", "6"])
        header_rows = [tr for tr in tables[1].findall(f"{W}tr")
                       if tr.find(f"{W}trPr/{W}tblHeader") is not None]
        self.assertEqual([[texts(tc) for tc in tr.findall(f"{W}tc")] for tr in header_rows],
                         [["#", "Item", "Note"]])
        self.assertEqual([len(tc.findall(f"{W}p")) for tc in rows[2][0].findall(f"{W}tc")],
                         [20, 1, 20])
        for name in ("E-row-break-fields", "E-row-break-hidden", "E-row-break-revisions"):
            self.assertNotIn("<w:evenAndOddHeaders/>",
                             dict(rules.parts(by_name[name]))["word/settings.xml"].decode())

    def test_emus_are_whole(self):
        self.assertEqual(rules.emu(0.5), 6350)
        with self.assertRaisesRegex(ValueError, "not a whole number of EMUs"):
            rules.emu(0.00001)

    def test_dmap_font_cases_have_the_markup_their_labels_name(self):
        doc = next(doc for doc in self.docs if doc.name == "E-dmap-font")
        parts = dict(rules.parts(doc))
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")

        def texts(element):
            return "".join(t.text or "" for t in element.iter(f"{W}t"))

        # Each label, then the paragraph of its sample: one run in one font in all four slots.
        paragraphs = body.findall(f"{W}p")
        cases = [(texts(p), paragraphs[k + 1]) for k, p in enumerate(paragraphs)
                 if texts(p).startswith("Case ")]
        self.assertEqual(len(cases), 3)
        # What a label says of its sample's characters, and the text that is.
        characters = {"A, B, U+E000 and Z": "AB\ue000Z", "the same characters": "AB\ue000Z",
                      "A and B alone": "AB"}
        written = []
        for label, sample in cases:
            (r,) = sample.findall(f"{W}r")
            fonts = r.find(f"{W}rPr/{W}rFonts")
            (font,) = {fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia", "cs")}
            size = int(r.find(f"{W}rPr/{W}sz").get(f"{W}val")) / 2
            self.assertIn(f" in {font}, ", label)
            self.assertIn(f", {size:g} pt", label)
            if font == rules.DMAP_FONT:
                self.assertIn("in all four slots", label)
            (claim,) = [k for k in characters if label.split(": ", 1)[1].startswith(k)]
            self.assertEqual(texts(r), characters[claim], label)
            written.append((font, size, texts(r)))
        self.assertEqual(written, [("Officewright Test DMAP", 24, "AB\ue000Z"),
                                   ("Noto Sans", 24, "AB\ue000Z"),
                                   ("Officewright Test DMAP", 24, "AB")])
        # The font table names both fonts, the DMAP font without a character set of its own.
        table = ElementTree.fromstring(parts["word/fontTable.xml"])
        entries = {f.get(f"{W}name"): f for f in table.iter(f"{W}font")}
        self.assertIn("Noto Sans", entries)
        self.assertEqual(list(entries["Officewright Test DMAP"]), [])

    def test_note_parts_are_typed_and_every_reference_resolves(self):
        # ECMA-376 §17.11: a document with notes has a footnotes and an endnotes part, each
        # with its separator and continuation separator, which the document-wide properties
        # of the settings name; Word matches each reference to its note by id (MS-OI29500
        # 2.1.304 a), and the notes start with their mark in the reference style.
        relationship = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/"
        content = "application/vnd.openxmlformats-officedocument.wordprocessingml."
        documents_with_notes = 0
        for doc in self.docs:
            listed = rules.parts(doc)
            parts = dict(listed)
            settings = ElementTree.fromstring(parts["word/settings.xml"])
            if not (doc.footnotes or doc.endnotes):
                self.assertEqual(note_parts(listed), [], doc.name)
                self.assertIsNone(settings.find(f"{W}footnotePr"), doc.name)
                self.assertIsNone(settings.find(f"{W}endnotePr"), doc.name)
                continue
            documents_with_notes += 1
            self.assertEqual(note_parts(listed), ["word/footnotes.xml", "word/endnotes.xml"])
            types = ElementTree.fromstring(parts["[Content_Types].xml"])
            overrides = {e.get("PartName"): e.get("ContentType")
                         for e in types.iter(f"{CT}Override")}
            rels = {r.get("Target"): r.get("Type") for r in
                    ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
                    .iter(f"{PR}Relationship")}
            body = ElementTree.fromstring(parts["word/document.xml"])
            # The stories that hold references: the body, the headers and the footers.
            stories = [body] + [ElementTree.fromstring(data) for name, data in listed
                                if name.startswith(("word/header", "word/footer"))]
            # The custom marks of the references (w:customMarkFollows): the text of the run
            # after the reference's run.
            custom = {}
            for p in (p for story in stories for p in story.iter(f"{W}p")):
                runs = p.findall(f"{W}r")
                for k, r in enumerate(runs):
                    for ref in r:
                        if ref.get(f"{W}customMarkFollows") == "1":
                            custom[(ref.tag, ref.get(f"{W}id"))] = runs[k + 1].find(f"{W}t").text
            for kind, notes in (("footnote", doc.footnotes), ("endnote", doc.endnotes)):
                name = f"word/{kind}s.xml"
                self.assertEqual(overrides[f"/{name}"], f"{content}{kind}s+xml", doc.name)
                self.assertEqual(rels[f"{kind}s.xml"], f"{relationship}{kind}s", doc.name)
                root = ElementTree.fromstring(parts[name])
                self.assertEqual(root.tag, f"{W}{kind}s", doc.name)
                entries = root.findall(f"{W}{kind}")
                by_id = {e.get(f"{W}id"): e for e in entries}
                self.assertEqual(len(by_id), len(entries), f"{doc.name}: ids repeat")
                special = {i: e.get(f"{W}type") for i, e in by_id.items() if e.get(f"{W}type")}
                expected = {"-1": "separator", "0": "continuationSeparator"}
                if (doc.continuation_notice if kind == "footnote"
                        else doc.endnote_continuation_notice):
                    expected[str(len(notes) + 1)] = "continuationNotice"
                self.assertEqual(special, expected, doc.name)
                for i, mark in (("-1", "separator"), ("0", "continuationSeparator")):
                    self.assertIsNotNone(by_id[i].find(f"{W}p/{W}r/{W}{mark}"), doc.name)
                # The settings name the special notes, and only them.
                named = [e.get(f"{W}id") for e in settings.find(f"{W}{kind}Pr")
                         if e.tag == f"{W}{kind}"]
                self.assertEqual(named, sorted(special, key=int), doc.name)
                # Each note is referenced once, from the body, a header or a footer, by a run
                # in the reference style.
                normal = [i for i in by_id if i not in special]
                self.assertEqual(normal, [str(n) for n in range(1, len(notes) + 1)], doc.name)
                references = [r.get(f"{W}id") for story in stories
                              for r in story.iter(f"{W}{kind}Reference")]
                self.assertEqual(sorted(references, key=int), normal, doc.name)
                style = f"{kind.capitalize()}Reference"
                for story in stories:
                    for r in story.iter(f"{W}r"):
                        if r.find(f"{W}{kind}Reference") is not None:
                            self.assertEqual(r.find(f"{W}rPr/{W}rStyle").get(f"{W}val"), style)
                    self.assertIsNone(story.find(f".//{W}{kind}Ref"), doc.name)
                for i in normal:
                    paragraphs = by_id[i].findall(f"{W}p")
                    for p in paragraphs:
                        self.assertEqual(p.find(f"{W}pPr/{W}pStyle").get(f"{W}val"),
                                         f"{kind.capitalize()}Text", doc.name)
                    first = paragraphs[0].find(f"{W}r")
                    self.assertEqual(first.find(f"{W}rPr/{W}rStyle").get(f"{W}val"), style)
                    mark = custom.get((f"{W}{kind}Reference", i))
                    if mark is None:
                        self.assertIsNotNone(first.find(f"{W}{kind}Ref"), f"{doc.name}: {i}")
                    else:
                        # A note with a custom mark shows that mark, not its number.
                        self.assertIsNone(by_id[i].find(f".//{W}{kind}Ref"), doc.name)
                        self.assertEqual(first.find(f"{W}t").text, mark, doc.name)
                    # One space follows the mark; no later line or paragraph of the note starts
                    # with one, since Word draws a space at the start of a line.
                    words = [t.text for t in by_id[i].iter(f"{W}t")][1 if mark else 0:]
                    self.assertRegex(words[0], r"^ \S", f"{doc.name}: {i}")
                    for word in words[1:]:
                        self.assertNotRegex(word, r"^\s", f"{doc.name}: {i}")
        self.assertEqual(documents_with_notes, 50)

    def test_settings_follow_the_schema_order(self):
        # CT_Settings 17.15.1.78 is a sequence (here the elements the script writes), and so
        # are the document-wide footnote and endnote properties (17.11.12 and 17.11.4): first
        # the properties a section can give its notes too, then the special notes.
        order = ["zoom", "embedTrueTypeFonts", "mirrorMargins", "defaultTabStop",
                 "evenAndOddHeaders", "characterSpacingControl", "footnotePr", "endnotePr",
                 "compat", "themeFontLang", "clrSchemeMapping", "decimalSymbol",
                 "listSeparator"]
        for doc in self.docs:
            settings = part(rules.parts(doc), "word/settings.xml")
            tags = [child.tag.replace(W, "") for child in settings]
            for tag in tags:
                self.assertIn(tag, order, doc.name)
            self.assertEqual([order.index(t) for t in tags],
                             sorted(order.index(t) for t in tags), f"{doc.name}: {tags}")
            self.assertEqual(len(tags), len(set(tags)), doc.name)
            for kind in ("footnote", "endnote"):
                props = settings.find(f"{W}{kind}Pr")
                if props is None:
                    continue
                note_order = ["pos", "numFmt", "numStart", "numRestart", kind]
                tags = [child.tag.replace(W, "") for child in props]
                self.assertEqual([note_order.index(t) for t in tags],
                                 sorted(note_order.index(t) for t in tags), f"{doc.name}: {tags}")
                # Three special notes at most: separator, continuation separator and notice.
                self.assertLessEqual(tags.count(kind), 3, doc.name)

    def test_refuses_note_properties_without_notes(self):
        doc = next(doc for doc in self.docs if doc.name == "E-line-exact")
        for field, value in (("footnote_props", rules.note_props(pos="beneathText")),
                             ("endnote_props", rules.note_props(pos="sectEnd")),
                             ("continuation_notice", rules.para(rules.run("notice")))):
            mistyped = dataclasses.replace(doc, **{field: value})
            with self.assertRaisesRegex(ValueError, "note properties without notes"):
                rules.settings_xml(mistyped)

    def test_note_documents_have_the_markup_their_labels_name(self):
        by_name = {doc.name: doc for doc in self.docs}
        exact_12 = "240"

        def load(name):
            doc = by_name[name]
            parts = dict(rules.parts(doc))
            body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
            settings = ElementTree.fromstring(parts["word/settings.xml"])
            notes = {kind: {e.get(f"{W}id"): e for e in
                            ElementTree.fromstring(parts[f"word/{kind}s.xml"]).findall(f"{W}{kind}")}
                     for kind in ("footnote", "endnote")}
            return body, settings, notes

        def texts(element):
            return "".join(t.text or "" for t in element.iter(f"{W}t"))

        def refs(element, kind="footnote"):
            return [r.get(f"{W}id") for r in element.iter(f"{W}{kind}Reference")]

        def note_lines(note):
            """The lines of a note of one paragraph: its line breaks and one."""
            (p,) = note.findall(f"{W}p")
            return len(p.findall(f".//{W}br")) + 1

        def props(element, kind="footnote"):
            """The note properties of a w:sectPr or the settings, as {name: value}."""
            found = element.find(f"{W}{kind}Pr")
            if found is None:
                return {}
            return {c.tag.replace(W, ""): c.get(f"{W}val") for c in found if c.tag != f"{W}{kind}"}

        def sections(body):
            """Each section's paragraphs and w:sectPr."""
            result, current = [], []
            for p in body.findall(f"{W}p"):
                current.append(p)
                sect = p.find(f"{W}pPr/{W}sectPr")
                if sect is not None:
                    result.append((current, sect))
                    current = []
            result.append((current, body.find(f"{W}sectPr")))
            return result

        def pages(paragraphs):
            """The paragraphs of each page, as w:pageBreakBefore starts them."""
            result = []
            for p in paragraphs:
                if not result or p.find(f"{W}pPr/{W}pageBreakBefore") is not None:
                    result.append([])
                result[-1].append(p)
            return result

        def line(p):
            spacing = p.find(f"{W}pPr/{W}spacing")
            return spacing.get(f"{W}lineRule"), int(spacing.get(f"{W}line"))

        def no_space(element, name):
            """The w:spacing of a paragraph, a style or w:pPrDefault adds no space before or
            after."""
            spacing = element.find(f"{W}pPr/{W}spacing")
            for attribute in ("before", "after", "beforeLines", "afterLines"):
                self.assertIn(spacing.get(f"{W}{attribute}"), (None, "0"), f"{name}: {attribute}")
            for attribute in ("beforeAutospacing", "afterAutospacing"):
                self.assertIn(spacing.get(f"{W}{attribute}"), (None, "0", "false", "off"), name)

        def note_heights(name):
            """The heights of the separator's line and of a line of the footnote text, from
            the document: the separator's paragraph and the FootnoteText style are single
            lines without space before or after, through Normal, which adds nothing to the
            defaults; the separator in the default size, the note in the style's size."""
            parts = dict(rules.parts(by_name[name]))
            styles = ElementTree.fromstring(parts["word/styles.xml"])
            single = ("auto", 240)
            by_id = {st.get(f"{W}styleId"): st for st in styles.iter(f"{W}style")}
            default = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}sz")
            self.assertIsNone(by_id["Normal"].find(f"{W}rPr"), name)
            self.assertIsNone(by_id["Normal"].find(f"{W}pPr"), name)
            defaults = styles.find(f"{W}docDefaults/{W}pPrDefault")
            self.assertEqual(line(defaults), single, name)
            no_space(defaults, name)
            text_style = by_id["FootnoteText"]
            self.assertEqual(text_style.find(f"{W}basedOn").get(f"{W}val"), "Normal")
            self.assertEqual(line(text_style), single, name)
            no_space(text_style, name)
            separator = ElementTree.fromstring(parts["word/footnotes.xml"]).find(
                f"{W}footnote[@{W}type='separator']/{W}p")
            # The separator's paragraph is in Normal: no style of its own, no run properties.
            self.assertIsNone(separator.find(f"{W}pPr/{W}pStyle"), name)
            self.assertEqual(line(separator), single, name)
            no_space(separator, name)
            self.assertIsNone(separator.find(f"{W}r/{W}rPr"), name)
            # Word's built-in note text is 10 pt (note_styles()), the rule documents' text 11 pt.
            size = int(text_style.find(f"{W}rPr/{W}sz").get(f"{W}val")) / 2
            self.assertEqual((int(default.get(f"{W}val")) / 2, size), (11, 10), name)
            return (carlito_line_height(int(default.get(f"{W}val")) / 2),
                    carlito_line_height(size))

        # E-footnote-separator: a note from line 2 of three, then one from Line 10 of a page of
        # 70 lines of 12 pt.
        body, settings, notes = load("E-footnote-separator")
        first, second = pages(body.findall(f"{W}p"))
        self.assertEqual([texts(p) for p in first[1:]], [
            "Body line 2 holds the reference.", "Body line 3, the last line of the text."])
        self.assertEqual([refs(p) for p in first], [[], ["1"], []])
        self.assertTrue(texts(second[0]).startswith("Case 02: "))
        lines_ = second[1:71]
        self.assertEqual([texts(p) for p in lines_],
                         [f"Line {k:02d}" + (" holds a reference" if k == 10 else "")
                          for k in range(1, 71)])
        self.assertEqual({line(p) for p in lines_}, {("exact", 240)})
        self.assertEqual([k for k, p in enumerate(lines_, 1) if refs(p)], [10])
        self.assertIn("Line 10", texts(second[0]))
        self.assertGreater(len(lines_), rules.LINES_PER_PAGE)
        self.assertEqual([note_lines(notes["footnote"][i]) for i in ("1", "2")], [1, 1])

        # E-footnote-two-notes: the references of each case, the three lines of note 1, the
        # spacing of notes 5 and 6, and the two paragraphs of note 7.
        body, settings, notes = load("E-footnote-two-notes")
        cases = pages(body.findall(f"{W}p"))
        self.assertEqual([[refs(p) for p in page[1:4]] for page in cases], [
            [["1"], [], ["2"]], [["3", "4"], [], []], [["5"], ["6"], []], [["7"], [], []]])
        self.assertIn("lines 1 and 3; the first note has three lines", texts(cases[0][0]))
        self.assertEqual(note_lines(notes["footnote"]["1"]), 3)
        self.assertIn("the same line", texts(cases[1][0]))
        self.assertIn("6 pt before and after", texts(cases[2][0]))
        for i in ("5", "6"):
            spacing = notes["footnote"][i].find(f"{W}p/{W}pPr/{W}spacing")
            self.assertEqual((spacing.get(f"{W}before"), spacing.get(f"{W}after")), ("120", "120"))
        self.assertIsNone(notes["footnote"]["4"].find(f"{W}p/{W}pPr/{W}spacing"))
        self.assertIn("two paragraphs", texts(cases[3][0]))
        self.assertEqual(len(notes["footnote"]["7"].findall(f"{W}p")), 2)

        # E-footnote-no-room: label, spacer, reference line and a line of 48 pt fill the body
        # but for the room the label names. Below the separator, that room holds as many lines
        # of the note as the cases say: a part of each note but the one-line note, which fits
        # whole, and nothing at 10 pt. Under widow control (on by default, ECMA-376 §17.3.1.44)
        # a three-line note cannot be cut, a four-line one can be cut after two lines.
        body, settings, notes = load("E-footnote-no-room")
        separator, note_line = note_heights("E-footnote-no-room")
        # Widow control is on for a note that does not set it: the defaults turn it on (no
        # w:val, or a true one), and neither Normal nor FootnoteText sets it.
        styles = ElementTree.fromstring(dict(rules.parts(by_name["E-footnote-no-room"]))[
            "word/styles.xml"])
        control = styles.find(f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}widowControl")
        self.assertIsNotNone(control)
        self.assertIn(control.get(f"{W}val"), (None, "1", "true", "on"))
        for st in styles.iter(f"{W}style"):
            if st.get(f"{W}styleId") in ("Normal", "FootnoteText"):
                self.assertIsNone(st.find(f"{W}pPr/{W}widowControl"), st.get(f"{W}styleId"))
        cases = pages(body.findall(f"{W}p"))
        self.assertEqual(len(cases), len(rules.NO_ROOM_CASES))
        found = []
        for n, case in enumerate(cases, 1):
            label, room, reference, after = case[:4]
            count, widow, left = re.match(
                r"Case \d+: a (\d)-line note, widow control (on|off), (\d+) pt left",
                texts(label)).groups()
            count, left = int(count), int(left)
            self.assertEqual([line(p) for p in (label, reference)], [("exact", 240)] * 2)
            self.assertEqual(texts(room), "")
            self.assertEqual(line(room)[0], "exact")
            self.assertEqual(240 + line(room)[1] + 240 + left * 20, rules.PAGE_H - 2 * rules.MARGIN)
            self.assertEqual(refs(reference), [str(n)])
            self.assertEqual(line(after), ("exact", 960))
            self.assertGreater(48, left)
            footnote = notes["footnote"][str(n)]
            self.assertEqual(note_lines(footnote), count)
            control = footnote.find(f"{W}p/{W}pPr/{W}widowControl")
            if widow == "on":
                self.assertIsNone(control, texts(label))
            else:
                self.assertEqual(control.get(f"{W}val"), "0", texts(label))
            # The lines of the note that fit below the separator.
            fitting = max(0, int((left - separator) // note_line))
            found.append((count, widow, min(fitting, count)))
        self.assertEqual(found, [(3, "off", 1), (3, "on", 1), (4, "on", 2), (3, "off", 0),
                                 (1, "on", 1)])

        # E-footnote-long and -notice: a note of 40 lines from Line 30 of 60, which cannot fit
        # below its reference, though the separator and a part of it can; the continuation
        # notice in the second only.
        for name, notice in (("E-footnote-long", False), ("E-footnote-long-notice", True)):
            body, settings, notes = load(name)
            separator, note_line = note_heights(name)
            paragraphs = body.findall(f"{W}p")
            self.assertEqual([texts(p)[:7] for p in paragraphs[:60]],
                             [f"Line {k:02d}" for k in range(1, 61)])
            self.assertEqual({line(p) for p in paragraphs}, {("exact", 240)})
            (at,) = [k for k, p in enumerate(paragraphs, 1) if refs(p)]
            room = rules.BODY_HEIGHT - 12 * at
            count = note_lines(notes["footnote"]["1"])
            self.assertGreater(separator + count * note_line, room, name)
            self.assertLessEqual(separator + note_line, room, name)
            self.assertIn(f"a {count}-line footnote from Line {at}", texts(paragraphs[0]))
            self.assertEqual("continuation notice" in texts(paragraphs[0]), notice)
            self.assertEqual("2" in notes["footnote"], notice, name)

        # E-footnote-beneath: each section's placement is the one its label names, and the
        # settings give none.
        body, settings, notes = load("E-footnote-beneath")
        self.assertEqual(props(settings), {})
        placed = []
        for paragraphs, sect in sections(body):
            label = texts(paragraphs[0])
            given = re.search(r"w:pos (\w+) in the section", label)
            self.assertEqual(props(sect), {"pos": given.group(1)} if given else {}, label)
            if not given:
                self.assertIn("no w:footnotePr", label)
                self.assertIsNone(sect.find(f"{W}footnotePr"))
            self.assertEqual(len(refs(body)), 4)
            self.assertEqual(sum(len(refs(p)) for p in paragraphs), 1, label)
            placed.append(props(sect).get("pos"))
        self.assertEqual(placed, ["beneathText", "sectEnd", "pageBottom", None])

        # E-footnote-beneath-settings: beneath the text in the settings, nothing in the section.
        body, settings, notes = load("E-footnote-beneath-settings")
        self.assertEqual(props(settings), {"pos": "beneathText"})
        ((paragraphs, sect),) = sections(body)
        self.assertIsNone(sect.find(f"{W}footnotePr"))
        self.assertIn("w:pos beneathText in the settings only", texts(paragraphs[0]))
        self.assertEqual(refs(body), ["1"])

        # E-footnote-numbering: each section's numbering as its label names it, the references
        # on each of its pages, and the custom mark between two numbered notes.
        body, settings, notes = load("E-footnote-numbering")
        self.assertEqual(props(settings), {})
        expected = [
            ({"numFmt": "upperRoman", "numStart": "5"}, [2, 1]),
            ({"numFmt": "decimal", "numRestart": "eachSect"}, [2]),
            ({"numRestart": "continuous"}, [1]),
            ({"numFmt": "chicago", "numRestart": "eachPage"}, [5, 2]),
            ({"numFmt": "decimal", "numRestart": "eachSect"}, [3]),
        ]
        found = sections(body)
        self.assertEqual(len(found), len(expected))
        for (paragraphs, sect), (numbering, counts) in zip(found, expected):
            label = texts(paragraphs[0])
            self.assertEqual(props(sect), numbering, label)
            self.assertEqual([sum(len(refs(p)) for p in page) for page in pages(paragraphs)],
                             counts, label)
            words = {"upperRoman": "upperRoman", "decimal": "decimal", "chicago": "chicago"}
            if "numFmt" in numbering:
                self.assertIn(words[numbering["numFmt"]], label)
            else:
                self.assertIn("no number format", label)
            if "numStart" in numbering:
                self.assertIn(f"from {numbering['numStart']}", label)
            restart = {"eachSect": "restart in each section", "eachPage": "restart on each page",
                       "continuous": "numbered on", None: "numbered on"}
            self.assertIn(restart[numbering.get("numRestart")], label)
        last = found[-1][0]
        marked = [r for p in last for r in p.iter(f"{W}footnoteReference")]
        self.assertEqual([r.get(f"{W}customMarkFollows") for r in marked], [None, "1", None])
        self.assertIn("a custom mark between notes", texts(last[0]))

        # E-footnote-numbering-settings: lower-case letters from 3, restarting on each page, in
        # the settings; section 1 has no w:footnotePr, section 2 upper-case letters only.
        body, settings, notes = load("E-footnote-numbering-settings")
        self.assertEqual(props(settings),
                         {"numFmt": "lowerLetter", "numStart": "3", "numRestart": "eachPage"})
        (first, first_sect), (second, second_sect) = sections(body)
        self.assertIsNone(first_sect.find(f"{W}footnotePr"))
        self.assertIn("no w:footnotePr in the section", texts(first[0]))
        self.assertEqual(props(second_sect), {"numFmt": "upperLetter"})
        self.assertIn("upperLetter in the section", texts(second[0]))
        self.assertEqual([[sum(len(refs(p)) for p in page) for page in pages(paragraphs)]
                          for paragraphs in (first, second)], [[2, 1], [1, 1]])

        # E-footnote-table: one reference in a table of one row, one in line 3 of a row that
        # starts after 41 lines, which fits on page 1 with its note, and one in line 18 of
        # such a row, past the 17 lines page 1 holds without a note.
        body, settings, notes = load("E-footnote-table")
        separator, note_line = note_heights("E-footnote-table")
        tables = body.findall(f"{W}tbl")
        self.assertEqual([refs(t) for t in tables], [["1"], ["2"], ["3"]])
        self.assertEqual(refs(body), ["1", "2", "3"])
        top = [p for p in body if p.tag == f"{W}p"]
        labels = [texts(p) for p in top if texts(p).startswith("Case ")]
        self.assertEqual(len(labels), 3)
        for table, label in zip(tables[1:], labels[1:]):
            first_cell = table.find(f"{W}tr/{W}tc")
            cell_lines = first_cell.findall(f"{W}p")
            self.assertEqual(len(cell_lines), 20)
            self.assertEqual({line(p) for p in cell_lines}, {("exact", 240)})
            (at,) = [k for k, p in enumerate(cell_lines, 1) if refs(p)]
            self.assertIn(f"in line {at:02d} of a row cut across pages", label)
            # The label and 40 filler lines of 12 pt right before the table, as crossing_case().
            elements = list(body)
            start = next(k for k, e in enumerate(elements) if texts(e) == label)
            between = elements[start + 1:elements.index(table)]
            self.assertEqual([texts(p) for p in between],
                             [f"Filler {k:02d}" for k in range(1, 41)])
            self.assertEqual({line(p) for p in [elements[start], *between]}, {("exact", 240)})
            before = (1 + len(between)) * 12
            if at == 3:
                self.assertLessEqual(before + at * 12 + separator + note_line, rules.BODY_HEIGHT)
            else:
                self.assertEqual(at, 18)
                self.assertLessEqual(before + (at - 1) * 12, rules.BODY_HEIGHT)
                self.assertGreater(before + at * 12, rules.BODY_HEIGHT)

        # E-endnote-doc-end: no placement anywhere (the end of the document), three endnotes,
        # the last of two lines, and no footnote.
        body, settings, notes = load("E-endnote-doc-end")
        self.assertEqual(props(settings, "endnote"), {})
        self.assertEqual([props(s, "endnote") for _, s in sections(body)], [{}, {}])
        self.assertEqual(refs(body, "endnote"), ["1", "2", "3"])
        self.assertEqual(refs(body), [])
        self.assertEqual([note_lines(notes["endnote"][i]) for i in "123"], [1, 1, 2])

        # E-endnote-doc-end-full: 58 lines of 12 pt fill the page, references in Line 01 and
        # Line 57.
        body, settings, notes = load("E-endnote-doc-end-full")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), rules.LINES_PER_PAGE)
        self.assertEqual({line(p) for p in paragraphs}, {("exact", 240)})
        self.assertLessEqual(rules.LINES_PER_PAGE * 12, rules.BODY_HEIGHT)
        self.assertGreater((rules.LINES_PER_PAGE + 1) * 12, rules.BODY_HEIGHT)
        self.assertEqual([texts(p) for p in paragraphs if refs(p, "endnote")],
                         ["Line 01 holds a reference", "Line 57 holds a reference"])
        self.assertIn("endnotes from lines 01 and 57", texts(paragraphs[0]))

        # E-endnote-section-end and -section: endnotes at the end of each section, by the
        # settings or by each section; section 2 is continuous, section 3 on the next page.
        for name, in_settings in (("E-endnote-section-end", True),
                                  ("E-endnote-section-end-section", False)):
            body, settings, notes = load(name)
            at_end = {"pos": "sectEnd"}
            self.assertEqual(props(settings, "endnote"), at_end if in_settings else {}, name)
            found = sections(body)
            self.assertEqual([props(s, "endnote") for _, s in found],
                             [{} if in_settings else at_end] * 3, name)
            kinds = [s.find(f"{W}type") for _, s in found]
            self.assertEqual([k.get(f"{W}val") if k is not None else None for k in kinds],
                             [None, "continuous", None])
            self.assertEqual([len(refs(p, "endnote")) for p in body.findall(f"{W}p")
                              if refs(p, "endnote")], [1, 1, 1, 1])
            where = "the settings" if in_settings else "each section"
            self.assertIn(f"w:pos sectEnd for endnotes in {where}", texts(found[0][0][0]))

        # E-footnote-header: note 1 from the header and note 2 from the footer, which the one
        # section shows on both its pages, and notes 3 and 4 from the body.
        body, settings, notes = load("E-footnote-header")
        parts = dict(rules.parts(by_name["E-footnote-header"]))
        header = ElementTree.fromstring(parts["word/header1.xml"])
        footer = ElementTree.fromstring(parts["word/footer1.xml"])
        self.assertEqual((header.tag, refs(header)), (f"{W}hdr", ["1"]))
        self.assertEqual((footer.tag, refs(footer)), (f"{W}ftr", ["2"]))
        ((paragraphs, sect),) = sections(body)
        self.assertEqual([[r for p in page for r in refs(p)] for page in pages(paragraphs)],
                         [["3"], ["4"]])
        self.assertEqual({(r.tag.replace(W, ""), r.get(f"{W}type")) for r in sect
                          if r.tag in (f"{W}headerReference", f"{W}footerReference")},
                         {("headerReference", "default"), ("footerReference", "default")})
        self.assertIn("the header (note 1), the footer (note 2) and the body", texts(paragraphs[0]))

        # E-footnote-hidden: the second of three references is hidden text, and only it.
        body, settings, notes = load("E-footnote-hidden")
        self.assertIn("the second of them hidden text (w:vanish)", texts(body.find(f"{W}p")))
        hidden = {}
        for r in body.iter(f"{W}r"):
            ref = r.find(f"{W}footnoteReference")
            if ref is not None:
                hidden[ref.get(f"{W}id")] = r.find(f"{W}rPr/{W}vanish") is not None
            else:
                self.assertIsNone(r.find(f"{W}rPr/{W}vanish"), texts(r))
        self.assertEqual(hidden, {"1": False, "2": True, "3": False})
        # Only the reference is hidden: no run of the notes themselves is.
        for note_id, element in notes["footnote"].items():
            self.assertIsNone(element.find(f".//{W}rPr/{W}vanish"), f"footnote {note_id}")

        # E-footnote-start-continuous: no notes and no w:footnotePr in section 1; a continuous
        # section 2 from 5 and a section 3 on the next page from 9, both numbered on.
        body, settings, notes = load("E-footnote-start-continuous")
        self.assertEqual(props(settings), {})
        found = sections(body)
        starts = [s.find(f"{W}type") for _, s in found]
        self.assertEqual([t.get(f"{W}val") if t is not None else None for t in starts],
                         [None, "continuous", None])
        self.assertEqual([props(s) for _, s in found], [{}, {"numStart": "5"}, {"numStart": "9"}])
        self.assertEqual([sum(len(refs(p)) for p in paragraphs) for paragraphs, _ in found],
                         [0, 2, 1])
        labels = [texts(paragraphs[0]) for paragraphs, _ in found]
        self.assertIn("no footnotes", labels[0])
        self.assertIn("a continuous section, w:numStart 5, numbered on", labels[1])
        self.assertIn("on the next page, w:numStart 9, numbered on", labels[2])

        # A later section starts where its w:type says (the next page by default, continuous
        # in E-endnote-section-end), never with a page break of its own; later pages of one
        # section start with w:pageBreakBefore.
        for name in by_name:
            if name.startswith(("E-footnote-", "E-endnote-")):
                body, _, _ = load(name)
                for paragraphs, _ in sections(body)[1:]:
                    self.assertIsNone(paragraphs[0].find(f"{W}pPr/{W}pageBreakBefore"),
                                      f"{name}: {texts(paragraphs[0])}")

        # Every line of these documents' bodies, a paragraph or a part of one between line
        # breaks, fits the width in Carlito, Calibri's twin, so that the lines they count are
        # the lines Word draws.
        # A cell is half the text's width, less its margins of 108 twips on either side.
        width = rules.TEXT_W / 20
        cell_width = (rules.TEXT_W // 2 - 2 * 108) / 20

        def body_lines(p):
            found = [""]
            for element in p.iter():
                if element.tag == f"{W}t":
                    found[-1] += element.text or ""
                elif element.tag == f"{W}br":
                    found.append("")
            return found

        for name in by_name:
            if not name.startswith(("E-footnote-", "E-endnote-")):
                continue
            body, _, _ = load(name)
            in_cells = {id(p) for tc in body.iter(f"{W}tc") for p in tc.iter(f"{W}p")}
            for p in body.iter(f"{W}p"):
                room = cell_width if id(p) in in_cells else width
                for value in body_lines(p):
                    self.assertLess(carlito_width(value) + 12, room, f"{name}: {value}")

    # Batch 13.

    def batch_13(self, name):
        """The parts of a batch 13 document, its body's children and its compatibility
        mode."""
        parts = self.doc_parts(name)
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        settings = ElementTree.fromstring(parts["word/settings.xml"])
        mode = [s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
                if s.get(f"{W}name") == "compatibilityMode"]
        return parts, body, mode

    @staticmethod
    def b13_texts(element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    @staticmethod
    def b13_lines(paragraph):
        """The parts of a paragraph between its line breaks."""
        found = [""]
        for element in paragraph.iter():
            if element.tag == f"{W}t":
                found[-1] += element.text or ""
            elif element.tag == f"{W}br":
                found.append("")
        return found

    def b13_sections(self, parts, body):
        """Each section's label, w:sectPr, and header and footer parts by their kind."""
        rels = ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
        targets = {r.get("Id"): r.get("Target") for r in rels}
        paragraphs = body.findall(f"{W}p")
        sects = [p.find(f"{W}pPr/{W}sectPr") for p in paragraphs]
        found, label = [], None
        for p, sect in zip(paragraphs, sects):
            if self.b13_texts(p).startswith("Case "):
                label = self.b13_texts(p)
            if sect is not None:
                found.append((label, sect))
        found.append((label, body.find(f"{W}sectPr")))
        out = []
        for label, sect in found:
            stories = {}
            for ref in sect:
                if ref.tag in (f"{W}headerReference", f"{W}footerReference"):
                    rid = ref.get("{http://schemas.openxmlformats.org/officeDocument/2006/"
                                  "relationships}id")
                    stories[ref.tag[len(W):-len("Reference")]] = ElementTree.fromstring(
                        parts[f"word/{targets[rid]}"])
            out.append((label, sect, stories))
        return out

    @staticmethod
    def b13_story_lines(story):
        """The lines of a header or footer: (height in points, count) of each paragraph of
        exact line spacing outside tables, in order."""
        found = []
        for p in story.findall(f"{W}p"):
            line = p.find(f"{W}pPr/{W}spacing")
            if line is not None and line.get(f"{W}lineRule") == "exact":
                count = len(p.findall(f".//{W}br")) + 1
                found.append((int(line.get(f"{W}line")) / 20, count))
        return found

    def test_header_cut_documents_have_the_markup_their_labels_name(self):
        def size(sect):
            pg = sect.find(f"{W}pgSz")
            return int(pg.get(f"{W}w")), int(pg.get(f"{W}h"))

        def margins(sect):
            mar = sect.find(f"{W}pgMar")
            return {k: int(mar.get(f"{W}{k}")) for k in ("top", "bottom", "header", "footer")}

        sizes = {"A4": (rules.PAGE_W, rules.PAGE_H), "A5": rules.A5, "Letter": rules.LETTER,
                 "A3": rules.A3}

        # Every section's body is one line: its label fits the section's width in Carlito,
        # Calibri's twin, so that the body asks for the room of one line only.
        for doc in self.docs:
            if not doc.name.startswith("E-header-cut-"):
                continue
            parts, body, _ = self.batch_13(doc.name)
            for label, sect, _ in self.b13_sections(parts, body):
                mar = sect.find(f"{W}pgMar")
                width = (size(sect)[0] - int(mar.get(f"{W}left")) - int(mar.get(f"{W}right"))) / 20
                self.assertLess(carlito_width(label) + 12, width, f"{doc.name}: {label}")

        # Threshold: headers of 24 to 40 lines on A5, no footers, the room each label names.
        for name, body_line in (("E-header-cut-threshold", 12), ("E-header-cut-threshold-24", 24)):
            parts, body, _ = self.batch_13(name)
            found = self.b13_sections(parts, body)
            self.assertEqual(len(found), 17, name)
            for count, (label, sect, stories) in zip(range(24, 41), found):
                self.assertEqual(size(sect), rules.A5, label)
                self.assertEqual(set(stories), {"header"}, label)
                self.assertEqual(self.b13_story_lines(stories["header"]), [(12, count)], label)
                m = margins(sect)
                room = (rules.A5[1] - m["bottom"] - m["header"]) / 20 - 12 * count
                self.assertIn(f"header of {count} lines, {room:.1f} pt left", label)
            for p in body.findall(f"{W}p"):
                line = p.find(f"{W}pPr/{W}spacing")
                self.assertEqual((line.get(f"{W}line"), line.get(f"{W}lineRule")),
                                 (str(body_line * 20), "exact"), name)

        # The others: the header, footer, distance and page each label names, and an uncut
        # header and footer that leave the body less room than a line.
        expected = {
            "E-header-cut-distance": [((12, 33),), ((12, 35),), ((12, 33),)],
            "E-header-cut-page-sizes": [((12, 40),), ((12, 50),)],
            "E-header-cut-line-heights": [((16, 30),), ((8, 60),), ((15, 32),)],
        }
        for name, headers in expected.items():
            parts, body, _ = self.batch_13(name)
            found = self.b13_sections(parts, body)
            self.assertEqual(len(found), len(headers), name)
            for header, (label, sect, stories) in zip(headers, found):
                lines = self.b13_story_lines(stories["header"])
                self.assertEqual(tuple(lines), header, label)
                (height, count), = lines
                self.assertIn(f"header of {count} lines" if "page-sizes" not in name
                              else f"header and footer of {count} lines each", label)
                if name == "E-header-cut-line-heights":
                    self.assertIn(f"of exact {height:g} pt", label)
                footer = self.b13_story_lines(stories["footer"])
                self.assertEqual(footer, [(12, count if "page-sizes" in name else 33)], label)
                m = margins(sect)
                self.assertIn(f"{m['header'] / 20:g} pt from the edge" if "distance" in name
                              else "", label)
                page = next(k for k, v in sizes.items() if v == size(sect))
                self.assertTrue(label.endswith(f"on {page}") if "page-sizes" in name
                                else page == "A4", label)
                header_end = m["header"] / 20 + height * count
                footer_start = (size(sect)[1] - m["footer"]) / 20 - 12 * footer[0][1]
                room = max(0.0, footer_start - header_end)
                if name == "E-header-cut-distance":
                    self.assertIn(f"{room:.1f} pt left", label)
                else:
                    self.assertEqual(room, 0, label)

        # The table: 10 lines, 30 rows of exact 12 pt, a line, over a footer of 33 lines.
        parts, body, _ = self.batch_13("E-header-cut-table")
        (label, _, stories), = self.b13_sections(parts, body)
        header = stories["header"]
        self.assertEqual([child.tag[len(W):] for child in header], ["p", "tbl", "p"])
        rows = header.find(f"{W}tbl").findall(f"{W}tr")
        self.assertEqual(len(rows), 30)
        self.assertEqual({(r.find(f"{W}trPr/{W}trHeight").get(f"{W}val"),
                           r.find(f"{W}trPr/{W}trHeight").get(f"{W}hRule")) for r in rows},
                         {("240", "exact")})
        self.assertEqual(self.b13_story_lines(header)[0], (12, 10))
        self.assertEqual(self.b13_story_lines(stories["footer"]), [(12, 33)])
        self.assertIn("header of 10 lines and 30 table rows of 12 pt", label)

        # The first line: a line, then a table row, of exact 400 pt in header and footer.
        parts, body, _ = self.batch_13("E-header-cut-first-line")
        (line_label, _, lines), (row_label, _, rows) = self.b13_sections(parts, body)
        self.assertIn("header and footer of a 400 pt line, then a 12 pt line", line_label)
        self.assertIn("header and footer of a table of a 400 pt row and a 12 pt row", row_label)
        for kind in ("header", "footer"):
            first, second = lines[kind].findall(f"{W}p")
            self.assertEqual(first.find(f"{W}pPr/{W}spacing").get(f"{W}line"), "8000")
            self.assertEqual(second.find(f"{W}pPr/{W}spacing").get(f"{W}line"), "240")
            table = rows[kind].find(f"{W}tbl")
            heights = [(r.find(f"{W}trPr/{W}trHeight").get(f"{W}val"),
                        r.find(f"{W}trPr/{W}trHeight").get(f"{W}hRule"))
                       for r in table.findall(f"{W}tr")]
            self.assertEqual(heights, [("8000", "exact"), ("240", "exact")])
            self.assertEqual(rows[kind][0].tag, f"{W}tbl", "the table comes first")

        # The margins: fixed (negative) margins of 420 and 415 pt, headers of 30 and 10 lines
        # ending above the body; 30 lines are taller than 0.4 of the page, 10 are not.
        parts, body, _ = self.batch_13("E-header-cut-margins")
        found = self.b13_sections(parts, body)
        for count, (label, sect, stories) in zip((30, 10), found):
            m = margins(sect)
            self.assertEqual((m["top"], m["bottom"]), (-8400, -8300), label)
            self.assertIn(f"fixed margins {-m['top'] / 20:g} and {-m['bottom'] / 20:g} pt", label)
            self.assertEqual(set(stories), {"header"}, label)
            self.assertEqual(self.b13_story_lines(stories["header"]), [(12, count)], label)
            self.assertIn(f"header of {count} lines", label)
            room = (rules.PAGE_H + m["top"] + m["bottom"]) / 20
            self.assertIn(f"({room:.1f} pt left)", label)
            self.assertLess(m["header"] / 20 + 12 * count, -m["top"] / 20, label)
            self.assertEqual(12 * count > 0.4 * rules.PAGE_H / 20, count == 30, label)

    def test_exact_row_margin_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.batch_13("E-table-row-exact-margins")
        labels = [self.b13_texts(p) for p in body.findall(f"{W}p")
                  if self.b13_texts(p).startswith("Case ")]
        tables = body.findall(f"{W}tbl")
        self.assertEqual(len(tables), len(labels))
        for label, table in zip(labels, tables):
            row = table.findall(f"{W}tr")[1]
            height = row.find(f"{W}trPr/{W}trHeight")
            self.assertEqual((height.get(f"{W}val"), height.get(f"{W}hRule")), ("800", "exact"))
            self.assertIn("row 2 is exactly 40 pt high", label)
            first = row.find(f"{W}tc")
            own = {side.tag[len(W):]: side.get(f"{W}w")
                   for side in first.findall(f"{W}tcPr/{W}tcMar/*")}
            table_mar = {side.tag[len(W):]: side.get(f"{W}w")
                         for side in table.findall(f"{W}tblPr/{W}tblCellMar/*")}
            vertical = {k: v for k, v in table_mar.items() if k in ("top", "bottom")}
            if "its first cell has top and bottom margins of 10 pt" in label:
                self.assertEqual(own, {"top": "200", "bottom": "200"})
            elif "a top margin of 10 pt" in label:
                self.assertEqual(own, {"top": "200"})
            elif "a bottom margin of 10 pt" in label:
                self.assertEqual(own, {"bottom": "200"})
            else:
                self.assertEqual(own, {}, label)
            self.assertEqual(vertical, {"top": "200", "bottom": "200"}
                             if "the table's cell margins are 10 pt" in label else {}, label)
            lines = len(first.findall(f"{W}p"))
            self.assertEqual(lines, 6 if "holds 6 lines" in label else 1, label)
        self.assertEqual(len(labels), 6)

    def test_sym_plain_font_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.batch_13("E-sym-plain-font")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 20)
        for label_p, case in zip(paragraphs[::2], paragraphs[1::2]):
            label = self.b13_texts(label_p)
            (symbol,) = case.iter(f"{W}sym")
            font, code = symbol.get(f"{W}font"), symbol.get(f"{W}char")
            self.assertIn(f"a w:sym of {font} {code}", label)
            self.assertIn(font, ("Noto Sans", "Liberation Sans"))
            runs = case.findall(f"{W}r")
            self.assertEqual([self.b13_texts(r) for r in runs],
                             ["Hamburgefontsiv", "", "Hamburgefontsiv"], label)
            self.assertIsNone(runs[0].find(f"{W}rPr"), "the halves are in the default, Calibri")
            indent = case.find(f"{W}pPr/{W}ind")
            narrow = "at the end of a line" in label
            self.assertEqual(indent is not None, narrow, label)
            if narrow:
                self.assertEqual(rules.TEXT_W - int(indent.get(f"{W}right")), 3000)
                self.assertIn("150 pt wide", label)

    def test_greek_caps_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.batch_13("E-greek-caps")
        paragraphs = body.findall(f"{W}p")
        texts = {"letters with tonos and dialytika": rules.GREEK_TONOS,
                 "combining U+0301": rules.GREEK_COMBINING,
                 "capitals typed with their tonos": rules.GREEK_CAPITALS,
                 "polytonic": rules.GREEK_POLYTONIC}
        cases = {}
        for label_p, case in zip(paragraphs[::2], paragraphs[1::2]):
            label = self.b13_texts(label_p)
            (r,) = case.findall(f"{W}r")
            fonts = r.find(f"{W}rPr/{W}rFonts")
            self.assertEqual(fonts.get(f"{W}ascii"), "Noto Sans", label)
            toggles = {e.tag[len(W):] for e in r.find(f"{W}rPr")} & {"caps", "smallCaps"}
            lang = r.find(f"{W}rPr/{W}lang")
            cases[label] = (self.b13_texts(r), toggles, None if lang is None
                            else lang.get(f"{W}val"))
        labels = list(cases)
        self.assertEqual(len(labels), 13)
        for n, label in enumerate(labels, 1):
            value, toggles, lang = cases[label]
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            if "the same in w:smallCaps" in label:
                before = cases[labels[n - 2]]
                self.assertEqual((value, toggles, lang), (before[0], {"smallCaps"}, before[2]))
                continue
            if "with w:lang" in label:
                k = int(label.split("case 0")[1][0])
                model = cases[labels[k - 1]]
                self.assertEqual((value, toggles), model[:2], label)
                self.assertIn(f"w:lang {lang}", label)
                continue
            self.assertIsNone(lang, label)
            self.assertEqual(toggles, {"caps"} if "w:caps" in label else {"smallCaps"}, label)
            (expected,) = [v for words, v in texts.items() if words in label]
            self.assertEqual(value, expected, label)
        self.assertIn("Μάιος", rules.GREEK_TONOS)

        def marks(text):
            """Each letter of text with the combining marks its canonical decomposition has."""
            letters = []
            for c in unicodedata.normalize("NFD", text):
                if unicodedata.combining(c):
                    letters[-1][1].add(c)
                elif not c.isspace():
                    letters.append((c, set()))
            return letters

        tonos, dialytika = "\u0301", "\u0308"
        precomposed = [c for c in rules.GREEK_TONOS if not c.isspace()]
        self.assertEqual(len(precomposed), len(marks(rules.GREEK_TONOS)), "precomposed only")
        with_tonos = [base for base, m in marks(rules.GREEK_TONOS) if tonos in m]
        self.assertGreaterEqual(len(with_tonos), 8)
        self.assertTrue(all(base.islower() for base in with_tonos))
        self.assertEqual(sum(dialytika in m for _, m in marks(rules.GREEK_TONOS)), 4)
        self.assertEqual(sum(m == {tonos, dialytika} for _, m in marks(rules.GREEK_TONOS)), 2)
        self.assertNotEqual(unicodedata.normalize("NFC", rules.GREEK_COMBINING),
                            rules.GREEK_COMBINING, "the accents are combining marks")
        self.assertEqual(rules.GREEK_COMBINING.count(tonos), 8)
        self.assertEqual(unicodedata.normalize("NFC", rules.GREEK_COMBINING),
                         "άέήίόύώ Μάιος", "the letters of the precomposed case")
        capitals = [base for base, m in marks(rules.GREEK_CAPITALS) if tonos in m]
        self.assertGreaterEqual(len(capitals), 7)
        self.assertTrue(all(base.isupper() for base in capitals))
        polytonic = set().union(*(m for _, m in marks(rules.GREEK_POLYTONIC)))
        self.assertTrue(polytonic & {"\u0313", "\u0314"}, "a breathing")
        self.assertIn("\u0342", polytonic, "a perispomeni")
        for name, text in (("capitals", rules.GREEK_CAPITALS),
                           ("polytonic", rules.GREEK_POLYTONIC)):
            letters = [c for c in text if not c.isspace()]
            self.assertEqual(len(letters), len(marks(text)), f"{name}: precomposed only")
        for text in (rules.GREEK_TONOS, rules.GREEK_CAPITALS):
            accented = [c for c in text if tonos in unicodedata.normalize("NFD", c)]
            self.assertTrue(all(0x0370 <= ord(c) <= 0x03FF for c in accented),
                            "letters with tonos of Greek and Coptic, not their oxia twins")

    def test_batch_13_cell_mark_cases_have_the_markup_their_labels_name(self):
        parts, body, _ = self.batch_13("E-cell-mark-height-picture")
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        self.assertEqual(defaults.find(f"{W}rFonts").get(f"{W}ascii"), "Liberation Sans")
        self.assertEqual(defaults.find(f"{W}sz").get(f"{W}val"), "22")

        def mark(p):
            size = p.find(f"{W}pPr/{W}rPr/{W}sz")
            return None if size is None else size.get(f"{W}val")

        (table,) = body.findall(f"{W}tbl")
        cells = table.findall(f"{W}tr/{W}tc")
        self.assertEqual([mark(c.find(f"{W}p")) for c in cells], ["18", "22", "40"])
        wp = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
        for c in cells:
            (p,) = c.findall(f"{W}p")
            self.assertEqual(self.b13_texts(p), "", "only the picture")
            (extent,) = p.iter(f"{wp}extent")
            self.assertEqual(int(extent.get("cy")), 20 * 12700)
        pictures = [p for p in body.findall(f"{W}p") if list(p.iter(f"{wp}inline"))]
        self.assertEqual([mark(p) for p in pictures], ["18", "22", "40"])
        ids = [d.get("id") for d in body.iter(f"{wp}docPr")]
        self.assertEqual(len(ids), len(set(ids)))

        parts, body, _ = self.batch_13("E-cell-mark-height-merged")
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        self.assertEqual(defaults.find(f"{W}sz").get(f"{W}val"), "18")
        labels = [self.b13_texts(p) for p in body.findall(f"{W}p")
                  if self.b13_texts(p).startswith("Case ")]
        self.assertEqual(len(labels), 2)
        self.assertIn("rows 2 and 3 hold 8 pt text with 9 pt paragraph marks (the document "
                      "default), their second and third cells merged vertically", labels[0])
        merged, plain = body.findall(f"{W}tbl")
        for table, is_merged in ((merged, True), (plain, False)):
            rows = table.findall(f"{W}tr")
            self.assertEqual(len(rows), 4)
            for r in (rows[0], rows[3]):
                runs = list(r.iter(f"{W}r"))
                self.assertTrue(runs)
                self.assertTrue(all(run.find(f"{W}rPr/{W}sz") is None for run in runs),
                                "rows 1 and 4 are in the 9 pt default")
            for r in rows[1:3]:
                for c in r.findall(f"{W}tc"):
                    merge = c.find(f"{W}tcPr/{W}vMerge")
                    continued = merge is not None and merge.get(f"{W}val") is None
                    sizes = {None if (s := run.find(f"{W}rPr/{W}sz")) is None else s.get(f"{W}val")
                             for run in c.iter(f"{W}r")}
                    self.assertEqual(sizes, set() if continued else {"16"}, "8 pt text")
                    self.assertIsNone(c.find(f"{W}p/{W}pPr"), "the mark takes the default")
            merges = [[None if (m := c.find(f"{W}tcPr/{W}vMerge")) is None
                       else m.get(f"{W}val", "continue") for c in r.findall(f"{W}tc")]
                      for r in rows]
            if is_merged:
                self.assertEqual(merges[1:3], [[None, "restart", "restart"],
                                               [None, "continue", "continue"]])
            else:
                self.assertEqual({m for row in merges for m in row}, {None})

    def test_batch_13_note_documents_have_the_markup_their_labels_name(self):
        body_height = (rules.PAGE_H - 2 * rules.MARGIN) / 20

        def load(name):
            parts, body, mode = self.batch_13(name)
            notes = {e.get(f"{W}id"): e for e in ElementTree.fromstring(
                parts["word/footnotes.xml"]).findall(f"{W}footnote")}
            return body, mode, notes

        def refs(element):
            return [r.get(f"{W}id") for r in element.iter(f"{W}footnoteReference")]

        def note_lines(note):
            return sum(len(self.b13_lines(p)) for p in note.findall(f"{W}p"))

        def height(p):
            line = p.find(f"{W}pPr/{W}spacing")
            return int(line.get(f"{W}line")) / 20

        def pages(body):
            """The body's paragraphs, a list per page started by w:pageBreakBefore or a
            section break."""
            found = [[]]
            for p in body.findall(f"{W}p"):
                if p.find(f"{W}pPr/{W}pageBreakBefore") is not None:
                    found.append([])
                found[-1].append(p)
                if p.find(f"{W}pPr/{W}sectPr") is not None:
                    found.append([])
            return [page for page in found if page]

        def left(page, reference_line):
            """The room below the line at reference_line of a page: the body's height less
            the lines above it and its own."""
            return body_height - sum(height(p) for p in page[:reference_line + 1])

        # The modes, and E-footnote-no-room-14 as E-footnote-no-room but for the mode.
        for name in ("E-footnote-no-room-14", "E-footnote-cut-lines-14"):
            self.assertEqual(self.batch_13(name)[2], ["14"], name)
        for name in ("E-footnote-no-room", "E-footnote-cut-lines"):
            self.assertEqual(self.batch_13(name)[2], ["15"], name)
        a = self.doc_parts("E-footnote-no-room")
        b = self.doc_parts("E-footnote-no-room-14")
        self.assertEqual(a["word/document.xml"], b["word/document.xml"])
        self.assertEqual(a["word/footnotes.xml"], b["word/footnotes.xml"])

        # Space after: 32 pt left in both cases, a note of one line with 12 pt after in
        # section 1, without in section 2.
        body, _, notes = load("E-footnote-space-after")
        found = pages(body)
        self.assertEqual(len(found), 2)
        for n, page in enumerate(found, 1):
            (at,) = [k for k, p in enumerate(page) if refs(p)]
            self.assertAlmostEqual(left(page, at), 32)
            self.assertIn("32 pt left" if n == 1 else "the same note", self.b13_texts(page[0]))
            (note_id,) = refs(page[at])
            spacing = notes[note_id].find(f"{W}p/{W}pPr/{W}spacing")
            self.assertEqual(None if spacing is None else spacing.get(f"{W}after"),
                             "240" if n == 1 else None)
            self.assertEqual(note_lines(notes[note_id]), 1)
        self.assertIsNotNone(found[0][-1].find(f"{W}pPr/{W}sectPr"), "a section of its own")

        # After a note: line 1 references a note of one line, then a 3-line note with
        # widow control (the default) and the room the label names.
        body, _, notes = load("E-footnote-no-room-after-note")
        for page, room in zip(pages(body), rules.AFTER_NOTE_CASES):
            first, second = refs(page[0]), [r for p in page[1:] for r in refs(p)]
            self.assertEqual((len(first), len(second)), (1, 1))
            self.assertEqual(note_lines(notes[first[0]]), 1)
            self.assertEqual(note_lines(notes[second[0]]), 3)
            self.assertIsNone(notes[second[0]].find(f".//{W}widowControl"))
            (at,) = [k for k, p in enumerate(page) if refs(p) and k > 0]
            self.assertAlmostEqual(left(page, at), room)
            self.assertIn(f"{room} pt left", self.b13_texts(page[0]))

        # The first case leaves room for one line of the second note under the separator
        # and the first note, the second for none.
        separator, note_line = 13.4, 12.2
        self.assertEqual([int((room - separator - note_line) // note_line)
                          for room in rules.AFTER_NOTE_CASES], [1, 0])

        # Longer than a page: 120 lines from the line after the label, 40 lines after it.
        body, _, notes = load("E-footnote-longer-than-page")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(refs(paragraphs[1]), ["1"])
        self.assertEqual(note_lines(notes["1"]), 120)
        self.assertEqual(len(paragraphs) - 3, 40)

        # Widow room: 55 pt below the reference line, a 4-line note, then a short line.
        body, _, notes = load("E-footnote-widow-room")
        page = body.findall(f"{W}p")
        (at,) = [k for k, p in enumerate(page) if refs(p)]
        self.assertAlmostEqual(left(page, at), 55)
        self.assertEqual(note_lines(notes["1"]), 4)
        self.assertEqual(self.b13_texts(page[at + 1]), "Case 01: a short line")
        # 55 pt hold the separator (13.4 pt) and three lines of 12.2 pt, not four.
        self.assertLess(13.4 + 3 * 12.2, 55)
        self.assertGreater(13.4 + 4 * 12.2, 55)

        # Cut lines: a paragraph of four lines without widow control, line 2 referencing a
        # note of 20 lines and line 3 one of one line, 100 pt below line 2.
        for name in ("E-footnote-cut-lines", "E-footnote-cut-lines-14"):
            body, _, notes = load(name)
            page = body.findall(f"{W}p")
            (at,) = [k for k, p in enumerate(page) if refs(p)]
            four = page[at]
            self.assertEqual(four.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
            values = self.b13_lines(four)
            self.assertEqual(len(values), 4)
            per_line, line = [[]], 0
            for element in four.iter():
                if element.tag == f"{W}br":
                    per_line.append([])
                elif element.tag == f"{W}footnoteReference":
                    per_line[-1].append(element.get(f"{W}id"))
            self.assertEqual(per_line, [[], ["1"], ["2"], []])
            self.assertEqual((note_lines(notes["1"]), note_lines(notes["2"])), (20, 1))
            above = sum(height(p) for p in page[:at])
            self.assertAlmostEqual(body_height - above - 24, 100)

        # Rest beside text: 60 pt below each reference line, a 50-line note, then 12 lines
        # kept together, or 6 kept with the next 6.
        body, _, notes = load("E-footnote-rest-beside-text")
        found = pages(body)
        for n, page in enumerate(found[:2], 1):
            (at,) = [k for k, p in enumerate(page) if refs(p)]
            self.assertAlmostEqual(left(page, at), 60)
            self.assertEqual(note_lines(notes[str(n)]), 50)
            after = [p for p in page[at + 1:]
                     if not self.b13_texts(p).startswith((f"Case {n:02d}: ", "End of"))]
            self.assertEqual(self.b13_texts(page[at + len(after) + 1]),
                             f"Case {n:02d}: the line after")
            if n == 1:
                (kept,) = after
                self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepLines"))
                self.assertEqual(len(self.b13_lines(kept)), 12)
                self.assertIn("12 lines kept together", self.b13_texts(page[0]))
            else:
                first, second = after
                self.assertIsNotNone(first.find(f"{W}pPr/{W}keepNext"))
                self.assertIsNone(second.find(f"{W}pPr/{W}keepNext"))
                self.assertEqual([len(self.b13_lines(p)) for p in after], [6, 6])
                self.assertIn("6 lines kept with the next 6", self.b13_texts(page[0]))

    def test_link_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.batch_13("E-link-boxes")
        links = list(body.iter(f"{W}hyperlink"))
        starts = {b.get(f"{W}name"): b for b in body.iter(f"{W}bookmarkStart")}
        ends = {b.get(f"{W}id") for b in body.iter(f"{W}bookmarkEnd")}
        # Every link goes to a bookmark of the document, each bookmark is closed, and each
        # link's text is coloured and underlined.
        self.assertEqual([a.get(f"{W}anchor") for a in links],
                         [f"Target_{c}" for c in "ABCDE"])
        self.assertEqual(set(starts), {f"Target_{c}" for c in "ABCDE"})
        self.assertEqual({b.get(f"{W}id") for b in starts.values()}, ends)
        for a in links:
            (r,) = a.findall(f"{W}r")
            self.assertEqual(r.find(f"{W}rPr/{W}color").get(f"{W}val"), "0563C1")
            self.assertEqual(r.find(f"{W}rPr/{W}u").get(f"{W}val"), "single")
        paragraphs = {self.b13_texts(p)[:7]: p for p in body.findall(f"{W}p")}
        for case, line in (("Case 01", None), ("Case 02", ("360", "auto")),
                           ("Case 03", ("600", "exact")), ("Case 04", None)):
            spacing = paragraphs[case].find(f"{W}pPr/{W}spacing")
            self.assertEqual(None if spacing is None else (spacing.get(f"{W}line"),
                                                           spacing.get(f"{W}lineRule")), line)
        # Case 04's link is longer than a line of the text's width in Calibri's twin.
        (long_link,) = paragraphs["Case 04"].iter(f"{W}hyperlink")
        self.assertGreater(carlito_width(self.b13_texts(long_link)), rules.TEXT_W / 20)
        self.assertLess(carlito_width(self.b13_texts(long_link)), 2 * rules.TEXT_W / 20 - 100)
        # Case 05's link is in a table cell.
        (cell_link,) = [a for tc in body.iter(f"{W}tc") for a in tc.iter(f"{W}hyperlink")]
        self.assertEqual(cell_link.get(f"{W}anchor"), "Target_E")
        # The targets: no length at a paragraph's start (A) and in mid-line (C), around words
        # in mid-line (B, E) and around a whole paragraph's words (D), on a page of their own.
        targets = {self.b13_texts(p)[:8]: p for p in body.findall(f"{W}p")
                   if self.b13_texts(p).startswith("Target ")}
        self.assertIsNotNone(targets["Target A"].find(f"{W}pPr/{W}pageBreakBefore"))

        def around(p):
            """The text before, inside and after the paragraph's bookmark."""
            parts, where = ["", "", ""], 0
            for element in p:
                if element.tag == f"{W}bookmarkStart":
                    where = 1
                elif element.tag == f"{W}bookmarkEnd":
                    where = 2
                else:
                    parts[where] += self.b13_texts(element)
            return [bool(value) for value in parts]

        self.assertEqual(around(targets["Target A"]), [False, False, True])
        self.assertEqual(around(targets["Target B"]), [True, True, True])
        self.assertEqual(around(targets["Target C"]), [True, False, True])
        self.assertEqual(around(targets["Target D"]), [False, True, False])
        self.assertEqual(around(targets["Target E"]), [True, True, True])

    def test_pictures_are_typed_png_parts_that_resolve(self):
        # Every VML picture of every document is Word's picture frame, and every VML text box
        # Word's text box shape type (each shape type defined once, before its first use),
        # but for the picture of E-vml-px-effects that has no type; every VML and DrawingML
        # picture of the body, a header, a footer or a note names a picture relationship of
        # its own part to a part of the package, and that part is a well-formed PNG whose rows
        # all use filter 0.
        v = "{urn:schemas-microsoft-com:vml}"
        a = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
        r_ns = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
        kinds = {"_x0000_t75": (f"{v}imagedata", rules.PICTURE_FRAME),
                 "_x0000_t202": (f"{v}textbox", rules.TEXT_BOX_TYPE)}
        seen = drawn = 0
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            document = ElementTree.fromstring(parts["word/document.xml"])
            shapes = list(document.iter(f"{v}shape"))
            blips = list(document.iter(f"{a}blip"))
            types = list(document.iter(f"{v}shapetype"))
            order = list(document.iter())
            for shape_type in types:
                child, markup = kinds[shape_type.get("id")]
                users = [s for s in shapes if s.get("type") == f"#{shape_type.get('id')}"]
                self.assertTrue(users, doc.name)
                self.assertLess(order.index(shape_type), order.index(users[0]), doc.name)
                self.assertIn(markup.encode(), parts["word/document.xml"], doc.name)
                for shape in users:
                    self.assertIsNotNone(shape.find(child), doc.name)
            self.assertEqual(len(types), len({t.get("id") for t in types}), doc.name)
            untyped = [s for s in shapes if s.get("type") is None]
            self.assertEqual({s.get("type") for s in shapes if s not in untyped},
                             {f"#{t.get('id')}" for t in types}, doc.name)
            if untyped:
                self.assertEqual(doc.name, "E-vml-px-effects")
                self.assertTrue(all(s.find(f"{v}imagedata") is not None for s in untyped))
            drawn += bool(blips)
            pictures = []
            for name in parts:
                if not re.fullmatch(r"word/(document|header\d+|footer\d+|footnotes|endnotes)"
                                    r"\.xml", name):
                    continue
                story = ElementTree.fromstring(parts[name])
                named = [s.find(f"{v}imagedata").get(f"{r_ns}id") for s in story.iter(f"{v}shape")
                         if s.find(f"{v}imagedata") is not None]
                named += [blip.get(f"{r_ns}embed") for blip in story.iter(f"{a}blip")]
                pictures += [(name, picture) for picture in named]
            if not pictures:
                self.assertEqual(doc.media, (), doc.name)
                continue
            seen += 1
            for name, picture in pictures:
                rels = {rel.get("Id"): rel for rel in ElementTree.fromstring(
                    parts[f"word/_rels/{name.removeprefix('word/')}.rels"])}
                rel = rels[picture]
                self.assertEqual(rel.get("Type"), f"{rules.REL}/image", doc.name)
                png = parts[f"word/{rel.get('Target')}"]
                # EMF and WMF pictures (E-barcode-pictures) by their signatures: an EMF header
                # record ([MS-EMF] 2.3.4.2), a placeable WMF's key ([MS-WMF] 2.3.2.3).
                if rel.get("Target").endswith(".emf"):
                    self.assertEqual((png[:4], png[40:44]), (b"\x01\x00\x00\x00", b" EMF"))
                    continue
                if rel.get("Target").endswith(".wmf"):
                    self.assertEqual(png[:4], struct.pack("<I", 0x9AC6CDD7))
                    continue
                self.assertTrue(png.startswith(b"\x89PNG\r\n\x1a\n"), doc.name)
                at, idat, width = 8, b"", None
                while at < len(png):
                    (size,) = struct.unpack(">I", png[at:at + 4])
                    kind, data = png[at + 4:at + 8], png[at + 8:at + 8 + size]
                    (crc,) = struct.unpack(">I", png[at + 8 + size:at + 12 + size])
                    self.assertEqual(crc, zlib.crc32(kind + data) & 0xFFFFFFFF, doc.name)
                    if kind == b"IHDR":
                        width, height = struct.unpack(">II", data[:8])
                    elif kind == b"IDAT":
                        idat += data
                    at += 12 + size
                # One stored deflate block (RFC 1951, §3.2.4), not compressed data.
                self.assertEqual(idat[:3], b"\x78\x01\x01", doc.name)
                pixels = zlib.decompress(idat)
                self.assertEqual(len(pixels), (width + 1) * height, doc.name)
                self.assertEqual(set(pixels[::width + 1]), {0}, doc.name)
        self.assertGreaterEqual(seen, 7)
        self.assertGreaterEqual(drawn, 1)
        # The shape types are Word's picture frame and text box, as copies Word re-saved
        # write them.
        for folder, name, kind, markup in (
            ("business", "contract-ec-data-processing-clauses-bg", "_x0000_t75",
             rules.PICTURE_FRAME),
            ("business", "letter-cfpb-validation-notice", "_x0000_t202", rules.TEXT_BOX_TYPE),
        ):
            resaved = SCRIPTS.parent / f"tests/corpus/resaved/{folder}/{name}.docx"
            with zipfile.ZipFile(resaved) as archive:
                written = archive.read("word/document.xml").decode()
            found = re.search(rf'<v:shapetype [^>]*id="{kind}".*?</v:shapetype>', written, re.S)
            # Word adds a w14:anchorId to the shape type of a shape it also wrote in DrawingML.
            self.assertEqual(markup, re.sub(r' w14:anchorId="[^"]*"', "", found.group(0)))
        # The pixels are stored, not compressed, so the bytes are the same on every zlib.
        self.assertEqual(rules.stored_zlib(b"abc"), b"\x78\x01\x01\x03\x00\xfc\xffabc"
                         + struct.pack(">I", zlib.adler32(b"abc")))
        self.assertEqual(zlib.decompress(rules.stored_zlib(bytes(70000))), bytes(70000))

    def test_refuses_a_setting_word_does_not_write_in_the_mode(self):
        doc = next(doc for doc in self.docs if doc.name == "E-opentype-on")
        # A document that says it writes settings in any mode writes only the values given.
        written = rules.settings_xml(dataclasses.replace(
            doc, mode=14, compat_values=(("enableOpenTypeFeatures", 0),),
            settings_in_any_mode=True))
        self.assertEqual(re.findall(r'w:name="(\w+)"[^>]*w:val="(\d+)"', written),
                         [("compatibilityMode", "14"), ("enableOpenTypeFeatures", "0")])
        with self.assertRaisesRegex(ValueError, "not a setting Word writes in this mode"):
            rules.settings_xml(dataclasses.replace(doc, mode=14, compat_values=(
                ("enableOpenTypeFeature", 0),), settings_in_any_mode=True))
        for mode, values in ((15, (("enableOpenTypeFeature", 0),)),
                             (12, (("enableOpenTypeFeatures", 0),))):
            mistyped = dataclasses.replace(doc, mode=mode, compat_values=values)
            with self.assertRaisesRegex(ValueError, "not a setting Word writes in this mode"):
                rules.settings_xml(mistyped)

    def test_refuses_a_colour_mapping_attribute_that_does_not_exist(self):
        doc = next(doc for doc in self.docs if doc.color_mapping)
        mistyped = dataclasses.replace(doc, color_mapping=(("t3", "accent3"),))
        with self.assertRaisesRegex(ValueError, "no attribute t3"):
            rules.settings_xml(mistyped)

    def test_refuses_a_grid_that_does_not_fit_the_cells(self):
        # zip() would drop the cells the grid has no column for.
        for widths, grid in (([1000] * 4, None), (None, [1000] * 2)):
            with self.assertRaisesRegex(ValueError, "a column for every cell"):
                rules.styled_table("Grid", rules.named_cells(2, 3), widths=widths, grid=grid)



def font_tables(font):
    """The tables of a TrueType font file, by tag."""
    data = font.read_bytes()
    (count,) = struct.unpack(">H", data[4:6])
    tables = {}
    for i in range(count):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        tables[tag] = data[offset : offset + length]
    return tables


def win_metrics(font, size):
    """The OS/2 Windows ascent and descent of a font at size points: the single line Word
    sets is their sum."""
    tables = font_tables(font)
    (units,) = struct.unpack(">H", tables[b"head"][18:20])
    ascent, descent = struct.unpack(">HH", tables[b"OS/2"][74:78])
    return ascent * size / units, descent * size / units


def has_glyph(font, character):
    """Whether the (3, 1) cmap of format 4 maps the character to a glyph other than 0."""
    cmap = font_tables(font)[b"cmap"]
    (subtables,) = struct.unpack(">H", cmap[2:4])
    for i in range(subtables):
        platform, encoding, offset = struct.unpack(">HHI", cmap[4 + 8 * i : 12 + 8 * i])
        if (platform, encoding) == (3, 1):
            sub = cmap[offset:]
    segments = struct.unpack(">H", sub[6:8])[0] // 2
    ends = struct.unpack(f">{segments}H", sub[14 : 14 + 2 * segments])
    at = 16 + 2 * segments
    starts = struct.unpack(f">{segments}H", sub[at : at + 2 * segments])
    deltas = struct.unpack(f">{segments}h", sub[at + 2 * segments : at + 4 * segments])
    ranges_at = at + 4 * segments
    ranges = struct.unpack(f">{segments}H", sub[ranges_at : ranges_at + 2 * segments])
    code = ord(character)
    for k in range(segments):
        if starts[k] <= code <= ends[k]:
            if ranges[k] == 0:
                return (code + deltas[k]) & 0xFFFF != 0
            place = ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k])
            (found,) = struct.unpack(">H", sub[place : place + 2])
            return found != 0 and (found + deltas[k]) & 0xFFFF != 0
    return False


class Batch14A(unittest.TestCase):
    """The documents of batch 14, part A (#586, #601, #587, #582, #497, #604, #546, #346):
    every claim of a label is checked against the markup, and the arithmetic of the cases
    against the fonts' metrics."""

    FONTS = CARLITO.parents[2] / "fonts-word"
    LIBERATION = CARLITO.parents[1] / "liberation" / "LiberationSans-Regular.ttf"
    NOTO = FONTS / "noto-truetype" / "NotoSans-Regular.ttf"
    BARCODE = FONTS / "libre-barcode-128" / "LibreBarcode128-Regular.ttf"
    # An A4 page with margins of 1 inch: the body's height and the text's width in points.
    BODY = (16838 - 2 * 1440) / 20
    TEXT = (11906 - 2 * 1440) / 20

    @classmethod
    def setUpClass(cls):
        cls.docs = {doc.name: doc for doc in DOCUMENTS}

    def load(self, name):
        """A document's parts, its body and its compatibility mode."""
        parts = dict(rules.parts(self.docs[name]))
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        settings = ElementTree.fromstring(parts["word/settings.xml"])
        mode = [s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
                if s.get(f"{W}name") == "compatibilityMode"]
        return parts, body, mode

    @staticmethod
    def texts(element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    @staticmethod
    def segments(paragraph):
        """The lines of a paragraph on each page its page breaks start: [1, 56] for a line,
        a page break and 56 lines."""
        found = [1]
        for br in paragraph.iter(f"{W}br"):
            if br.get(f"{W}type") == "page":
                found.append(1)
            else:
                found[-1] += 1
        return found

    @staticmethod
    def first_line(paragraph):
        found = ""
        for element in paragraph.iter():
            if element.tag == f"{W}br":
                break
            if element.tag == f"{W}t":
                found += element.text or ""
        return found

    @staticmethod
    def has(paragraph, path):
        return paragraph.find(path) is not None

    @staticmethod
    def widow(paragraph):
        """The paragraph's own widow control: True, False, or None when it sets none."""
        element = paragraph.find(f"{W}pPr/{W}widowControl")
        return None if element is None else element.get(f"{W}val") != "0"

    @staticmethod
    def line_rule(paragraph):
        element = paragraph.find(f"{W}pPr/{W}spacing")
        if element is None or element.get(f"{W}line") is None:
            return None
        return element.get(f"{W}lineRule"), int(element.get(f"{W}line"))

    def assert_one_line(self, label, size=11, font=CARLITO):
        self.assertLess(carlito_width(label, size, font) + 12, self.TEXT, label)

    def assert_twins(self, names):
        """Documents that differ in their compatibility mode alone: every part is the same
        bytes but the settings, whose w:compat carries the mode, and the core properties,
        which carry the purpose."""
        compat = re.compile(rb"<w:compat>.*?</w:compat>")
        first = dict(rules.parts(self.docs[names[0]]))
        for name in names[1:]:
            parts = dict(rules.parts(self.docs[name]))
            self.assertEqual(sorted(parts), sorted(first), name)
            for part_name, data in parts.items():
                if part_name == "docProps/core.xml":
                    continue
                if part_name == "word/settings.xml":
                    data = compat.sub(b"", data)
                    expected = compat.sub(b"", first[part_name])
                else:
                    expected = first[part_name]
                self.assertTrue(data == expected, f"{name}: {part_name}")

    def test_subscript_drop_has_every_size_in_every_font(self):
        _, body, mode = self.load("E-subscript-drop")
        self.assertEqual(mode, ["15"])
        # #586: 12, 24, 36, 48 and 72 pt, and every point from 20 to 48 pt.
        sizes = [12] + list(range(20, 49)) + [72]
        fonts = {"Calibri": CARLITO, "Liberation Sans": self.LIBERATION,
                 "Noto Sans": self.NOTO, "Libre Barcode 128": self.BARCODE}
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), len(fonts) * len(sizes))
        cases = [(font, size) for font in fonts for size in sizes]
        for n, (p, (font, size)) in enumerate(zip(paragraphs, cases), 1):
            label, base, script = p.findall(f"{W}r")
            self.assertEqual(self.texts(label), f"Case {n:02d}: {font} {size} pt, subscript: ")
            self.assertIsNone(label.find(f"{W}rPr"))
            for r, value in ((base, "Base"), (script, "123")):
                self.assertEqual(self.texts(r), value)
                slots = r.find(f"{W}rPr/{W}rFonts").attrib
                self.assertEqual(
                    {slots[f"{W}{s}"] for s in ("ascii", "hAnsi", "eastAsia", "cs")}, {font})
                for tag in ("sz", "szCs"):
                    self.assertEqual(r.find(f"{W}rPr/{W}{tag}").get(f"{W}val"), str(2 * size))
            self.assertIsNone(base.find(f"{W}rPr/{W}vertAlign"))
            self.assertEqual(script.find(f"{W}rPr/{W}vertAlign").get(f"{W}val"), "subscript")
            # Each font starts a page.
            self.assertEqual(self.has(p, f"{W}pPr/{W}pageBreakBefore"),
                             font != "Calibri" and size == 12, n)
            # One line: the label in Calibri 11 pt, "Base", and the subscript at 65 % of the
            # size.
            width = (carlito_width(self.texts(label)) + carlito_width("Base", size, fonts[font])
                     + carlito_width("123", 0.65 * size, fonts[font]))
            self.assertLess(width, self.TEXT, n)

    # Keep with next (#586 item 2): lines of exact 12 pt, 58 to a page.

    def describe(self, p):
        return (self.segments(p), self.has(p, f"{W}pPr/{W}keepNext"),
                self.has(p, f"{W}pPr/{W}keepLines"), self.has(p, f"{W}pPr/{W}pageBreakBefore"))

    def test_keepnext_last_lines_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.load("E-keepnext-last-lines")
        per_page = int(self.BODY // 12)
        self.assertEqual(per_page, 58)
        for p in body.iter(f"{W}p"):
            self.assertEqual(self.line_rule(p), ("exact", 240))
        cases, end = {}, None
        for element in body:
            if element.tag == f"{W}sectPr":
                continue
            label = self.first_line(element) if element.tag == f"{W}p" else ""
            if label.startswith("End of"):
                end = element
                continue
            if label.startswith("Case "):
                n = int(label[5:7])
                cases.setdefault(n, (label, []))
            cases[n][1].append(element)
        self.assertIsNotNone(end)
        no, yes = False, True
        expected = {
            # (widow control, the paragraphs as (lines per page, keep with next, keep lines,
            # page break before), and the words of the label)
            1: (yes, [([20], no, no, no), ([1, 56], yes, no, no), ([3], no, yes, no)],
                ["20 lines", "a page break and 56 lines"]),
            2: (no, [([51], no, no, yes), ([6], yes, no, no), ([3], no, yes, no)],
                ["51 lines", "6 lines", "3 lines kept together"]),
            3: (yes, [([51], no, no, yes), ([6], yes, no, no), ([3], no, yes, no)],
                ["51 lines", "6 lines", "3 lines kept together"]),
            4: (no, [([56], yes, no, yes), ([3], no, yes, no)],
                ["56 lines from page break before", "3 lines kept together"]),
            5: (no, [([20], no, no, yes), ([1, 56], yes, no, no), ([58], no, yes, no)],
                ["20 lines", "a page break and 56 lines", "58 kept together"]),
            6: (no, [([56], yes, no, yes), "table", ([1], no, no, no)],
                ["56 lines from page break before", "row 1 may not split"]),
            7: (no, [([10], yes, no, yes)] + [([1], yes, no, no)] * 54 + [([1], no, no, no)],
                ["kept 10 lines", "55 one-line paragraphs, 54 kept"]),
        }
        self.assertEqual(sorted(cases), sorted(expected))
        for n, (widow, shapes, words) in expected.items():
            label, elements = cases[n]
            self.assert_one_line(label)
            state = "on" if widow else "off"
            self.assertTrue(label.endswith((f"widow control {state}", f"widow {state}")), label)
            for word in words:
                self.assertIn(word, label)
            found = ["table" if e.tag == f"{W}tbl" else self.describe(e) for e in elements]
            self.assertEqual(found, shapes, n)
            for e in elements:
                for p in ([e] if e.tag == f"{W}p" else e.iter(f"{W}p")):
                    self.assertIs(self.widow(p), widow, n)
        lines = {n: [s[0] for s in shapes if s != "table"] for n, (_, shapes, _) in
                 expected.items()}
        # Case 01 and 05: the lines after the break fit a page, the lines kept together after
        # them do not; 58 lines fit a page alone, but not after the kept paragraph's last.
        for n in (1, 5):
            after, kept = lines[n][1][1], lines[n][2][0]
            self.assertLessEqual(after, per_page)
            self.assertGreater(after + kept, per_page)
        self.assertLessEqual(lines[5][2][0], per_page)
        self.assertGreater(1 + lines[5][2][0], per_page)
        # Cases 02 and 03: the 6 lines fit below the 51, the 3 kept together do not.
        for n in (2, 3):
            before, kept, together = (s[0] for s in lines[n])
            self.assertLessEqual(before + kept, per_page)
            self.assertGreater(before + kept + together, per_page)
        # Case 04: 56 and 3 lines are more than a page; case 07's chain is longer than one.
        self.assertGreater(sum(s[0] for s in lines[4]), per_page)
        self.assertGreater(sum(s[0] for s in lines[7]), per_page)
        # Case 06: the table's first row of 3 lines may not split and does not fit below the
        # 56 lines; its second row has 1 line.
        table = next(e for e in cases[6][1] if e.tag == f"{W}tbl")
        first, second = table.findall(f"{W}tr")
        self.assertTrue(self.has(first, f"{W}trPr/{W}cantSplit"))
        self.assertFalse(self.has(second, f"{W}trPr/{W}cantSplit"))
        self.assertEqual([self.segments(p) for p in first.iter(f"{W}p")], [[3], [1]])
        self.assertEqual([self.segments(p) for p in second.iter(f"{W}p")], [[1], [1]])
        self.assertGreater(12 * (lines[6][0][0] + 3), self.BODY)

    def test_keepnext_last_lines_section_cases_start_sections(self):
        _, body, _ = self.load("E-keepnext-last-lines-section")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 5)
        sects = [p.find(f"{W}pPr/{W}sectPr") for p in paragraphs]
        self.assertEqual([s is not None for s in sects], [True, False, True, False, False])
        # Sections 2 and 3 start on a new page: no w:type, which means nextPage.
        for sect in (sects[0], sects[2], body.find(f"{W}sectPr")):
            self.assertIsNone(sect.find(f"{W}type"))
        for n, (kept, together, widow) in enumerate(
                ((paragraphs[1], paragraphs[2], False), (paragraphs[3], paragraphs[4], True)), 1):
            label = self.first_line(kept)
            self.assertTrue(label.startswith(f"Case {n:02d}: a section starts with a kept "
                                             "paragraph of 56 lines; 3 lines kept together"))
            self.assertTrue(label.endswith(f"widow {'on' if widow else 'off'}"), label)
            self.assert_one_line(label)
            self.assertEqual(self.describe(kept), ([56], True, False, False))
            self.assertEqual(self.describe(together), ([3], False, True, False))
            for p in (kept, together):
                self.assertIs(self.widow(p), widow)
                self.assertEqual(self.line_rule(p), ("exact", 240))
            self.assertGreater(56 + 3, int(self.BODY // 12))

    # Multiple line spacing at the foot of a page (#586 item 3).

    def test_line_multiple_foot_cases_end_their_text_where_their_labels_say(self):
        line_11 = carlito_line_height(11)
        line_10 = carlito_line_height(10)
        descent_11 = win_metrics(CARLITO, 11)[1]
        documents = {"E-line-multiple-foot": ["15"], "E-line-multiple-foot-14": ["14"],
                     "E-line-multiple-foot-12": [], "E-line-multiple-foot-11": ["11"]}
        first = self.load("E-line-multiple-foot")[0]
        for name, mode in documents.items():
            self.assertEqual(self.load(name)[2], mode, name)
        self.assert_twins(list(documents))
        parts, body, _ = self.load("E-line-multiple-foot")
        notes = {e.get(f"{W}id"): e for e in ElementTree.fromstring(
            parts["word/footnotes.xml"]).findall(f"{W}footnote")}
        # Widow control is off in every paragraph of the body.
        for p in body.iter(f"{W}p"):
            self.assertIs(self.widow(p), False)
        spacings = {("auto", 720): "spaced 3 lines (w:line 720)",
                    ("auto", 276): "spaced 1.15 lines (w:line 276)",
                    ("atLeast", 800): "at least 40 pt", ("exact", 800): "exactly 40 pt"}
        pages = []
        for element in body:
            if element.tag == f"{W}sectPr":
                continue
            if not pages or self.has(element, f"{W}pPr/{W}pageBreakBefore"):
                pages.append([])
            pages[-1].append(element)
        found = []
        for page in pages[:-1] + [pages[-1][:-1]]:
            title = page[0]
            label = self.texts(title) if title.find(f".//{W}br") is None else self.first_line(title)
            self.assert_one_line(label)
            n = int(label[5:7])
            tables = [e for e in page if e.tag == f"{W}tbl"]
            if tables:
                (table,) = tables
                top = table.find(f"{W}tblPr/{W}tblBorders/{W}top")
                self.assertEqual(self.line_rule(title), ("exact", 400))
                start = 20 + int(top.get(f"{W}sz")) / 8
                cells = table.find(f"{W}tr").findall(f"{W}tc")
                sequence = cells[0].findall(f"{W}p")
            else:
                start, sequence = 0, [e for e in page if e.tag == f"{W}p"]
            y = start
            for k, p in enumerate(sequence):
                rule, line = self.line_rule(p)
                if not self.texts(p):
                    # The empty paragraph of exact height.
                    self.assertEqual(rule, "exact")
                    y += line / 20
                elif (rule, line) == ("exact", 400):
                    y += 20 * self.segments(p)[0]
                else:
                    break
            case = sequence[k]
            self.assertEqual(self.segments(case), [2], label)
            if rule == "auto":
                height, text_end = line / 240 * line_11, line_11
            elif rule == "atLeast":
                height = max(line / 20, line_11)
                text_end = height
            else:
                # A line of exact height has its baseline at 0.8 of it (lines.rs, from Word's
                # render of E-line-exact).
                height, text_end = line / 20, 0.8 * line / 20 + descent_11
            end = y + height + text_end
            refs = [r.get(f"{W}id") for r in title.iter(f"{W}footnoteReference")]
            limit = self.BODY
            if refs:
                (ref,) = refs
                note_lines = sum(len(self.segments(p)) * self.segments(p)[0]
                                 for p in notes[ref].findall(f"{W}p"))
                self.assertEqual(note_lines, 1)
                # The separator is a line of the 11 pt default text, the note 10 pt.
                limit -= line_11 + note_lines * line_10
            side = -1 if " 1 pt above " in label else 1
            self.assertIn(" 1 pt above " if side < 0 else " 1 pt below ", label)
            self.assertAlmostEqual(end - limit, side, delta=0.05, msg=label)
            self.assertIn(spacings[(rule, line)], label)
            self.assertEqual(" in a cell;" in label, bool(tables), label)
            self.assertTrue(label.endswith("the footnotes" if refs else "the bottom margin"))
            if tables:
                # The cell goes on below the case's lines, so its row is cut over pages.
                rest = sequence[k + 1:]
                self.assertEqual([self.line_rule(p) for p in rest], [("exact", 400)])
                self.assertGreater(end + 20 * self.segments(rest[0])[0], limit)
            if (rule, side) == ("exact", -1):
                # The exact line's box reaches past the margin, its text does not.
                self.assertAlmostEqual(end - text_end + height - limit, 4.05, delta=0.05)
            self.assertEqual(self.texts(page[-1]), f"Case {n:02d}: the paragraph after")
            found.append(("cell" if tables else "note" if refs else "body", rule, line, side))
        self.assertEqual(len(found), 16)
        both = [(-1,), (1,)]
        self.assertEqual(sorted(found), sorted(
            (where, *spacing, *side) for where, kinds in (
                ("body", [("auto", 720), ("auto", 276), ("atLeast", 800), ("exact", 800)]),
                ("note", [("auto", 720), ("auto", 276)]),
                ("cell", [("auto", 720), ("auto", 276)]))
            for spacing in kinds for side in both))
        self.assertEqual(len(notes) - 2, 4)

    def test_table_header_repeat_off_cases_have_the_markup_their_labels_name(self):
        _, body, _ = self.load("E-table-header-repeat-off")
        children = [e for e in body if e.tag != f"{W}sectPr"]
        # The labels are the paragraphs right before a table.
        labels = [k for k, e in enumerate(children[:-1])
                  if e.tag == f"{W}p" and children[k + 1].tag == f"{W}tbl"]
        self.assertEqual(len(labels), 5)
        line = carlito_line_height(11)

        def rows(table):
            """Per row: header row or not, may split or not, and its first cell's lines."""
            return [(self.has(tr, f"{W}trPr/{W}tblHeader"), self.has(tr, f"{W}trPr/{W}cantSplit"),
                     len(tr.find(f"{W}tc").findall(f"{W}p"))) for tr in table.findall(f"{W}tr")]

        def borders(table):
            return {int(e.get(f"{W}sz")) for e in table.find(f"{W}tblPr/{W}tblBorders")}

        for n, at in enumerate(labels, 1):
            label = self.texts(children[at])
            self.assert_one_line(label)
            self.assertEqual(self.has(children[at], f"{W}pPr/{W}pageBreakBefore"), n > 1)
        # Case 01: a header row of 60 lines, 50 body rows, a paragraph.
        label, table, after = children[labels[0]:labels[0] + 3]
        self.assertEqual(rows(table), [(True, False, 60)] + [(False, False, 1)] * 50)
        self.assertIn("a header row of 60 lines; 50 body rows follow, then a paragraph",
                      self.texts(label))
        self.assertEqual(self.texts(after), "Case 01: the paragraph after the table")
        self.assertEqual(borders(table), {48})
        # Case 02: two header rows of 22 lines, a body row of 1 line and one of 10 that may not
        # split. With 6 pt borders the header rows take just under a page and leave room for
        # the short row below them on the first page, not for the tall one there or below
        # them on the next.
        label, table, after = children[labels[1]:labels[1] + 3]
        self.assertEqual(rows(table), [(True, False, 22), (True, False, 22), (False, False, 1),
                                       (False, True, 10)])
        self.assertIn("header rows 1 and 2 of 22 lines each, a body row of 1 line, one of 10 "
                      "that may not split", self.texts(label))
        self.assertEqual(borders(table), {48})
        heads = 44 * line + 3 * 6
        self.assertLess(heads, self.BODY)
        self.assertGreaterEqual(self.BODY - line - heads, line + 6)
        self.assertLess(self.BODY - line - heads - (line + 6), 10 * line + 6)
        self.assertLess(self.BODY - heads, 10 * line + 6)
        self.assertEqual(self.texts(after), "Case 02: the paragraph after the table")
        tall = [(True, False, 35), (True, False, 35)] + [(False, False, 1)] * 30
        # Case 03: two header rows of 35 lines, 30 body rows, at once a table of 2 columns.
        label, table, second, after = children[labels[2]:labels[2] + 4]
        self.assertEqual(rows(table), tall)
        self.assertEqual(second.tag, f"{W}tbl")
        self.assertEqual([len(tr.findall(f"{W}tc")) for tr in second.findall(f"{W}tr")], [2] * 3)
        self.assertIn("2 header rows of 35 lines, 30 body rows, then at once a second table of 2 "
                      "columns", self.texts(label))
        self.assertEqual(self.texts(after), "Case 03: the paragraph after the second table")
        # Case 04: the same table, then an empty paragraph that ends the section; the next
        # section is continuous.
        label, table, empty, after = children[labels[3]:labels[3] + 4]
        self.assertEqual(rows(table), tall)
        self.assertEqual(self.texts(empty), "")
        self.assertIsNotNone(empty.find(f"{W}pPr/{W}sectPr"))
        self.assertEqual(body.find(f"{W}sectPr/{W}type").get(f"{W}val"), "continuous")
        self.assertEqual([e for e in children if e.find(f"{W}pPr/{W}sectPr") is not None],
                         [empty])
        self.assertIn("then a continuous section break", self.texts(label))
        self.assertEqual(self.texts(after), "Case 04: the first paragraph of the continuous "
                         "section")
        # Case 05: the same table, then a paragraph with 24 pt before.
        label, table, after = children[labels[4]:labels[4] + 3]
        self.assertEqual(rows(table), tall)
        self.assertEqual(after.find(f"{W}pPr/{W}spacing").get(f"{W}before"), "480")
        self.assertIn("then a paragraph with 24 pt before", self.texts(label))
        for at in labels[2:]:
            self.assertEqual(borders(children[at + 1]), {48})
        self.assertEqual(self.texts(children[-1]), "End of the document.")

    # Justified lines (#601, #497), in Liberation Sans 11 pt.

    def justified(self, name):
        """The (label, case paragraph) pairs of a document of justified cases."""
        _, body, _ = self.load(name)
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs) % 2, 0, name)
        pairs = list(zip(paragraphs[::2], paragraphs[1::2]))
        for label, case in pairs:
            self.assert_one_line(self.texts(label))
            self.assertEqual(case.find(f"{W}pPr/{W}jc").get(f"{W}val"), "both")
            self.assertIsNone(label.find(f"{W}pPr/{W}jc"))
            for r in case.findall(f"{W}r"):
                fonts = r.find(f"{W}rPr/{W}rFonts").attrib
                self.assertEqual({fonts[f"{W}{s}"] for s in ("ascii", "hAnsi", "eastAsia", "cs")},
                                 {"Liberation Sans"})
                self.assertEqual(r.find(f"{W}rPr/{W}sz").get(f"{W}val"), "22")
        return [(self.texts(label), case) for label, case in pairs]

    def test_justify_nbsp_cases_have_the_spaces_their_labels_name(self):
        space = carlito_width(" ", font=self.LIBERATION)
        documents = {"E-justify-nbsp-14": ["14"], "E-justify-nbsp-15": ["15"]}
        for name, mode in documents.items():
            self.assertEqual(self.load(name)[2], mode)
        self.assert_twins(list(documents))
        cases = self.justified("E-justify-nbsp-15")
        self.assertEqual(len(cases), 9)
        seen = []
        for n, (label, case) in enumerate(cases, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: "))
            # The space the label names, by its code point and its Unicode name.
            (code,) = re.findall(r"U\+([0-9A-F]{4})", label)
            special = chr(int(code, 16))
            self.assertIn(f"{unicodedata.name(special).lower()} U+{code}", label)
            self.assertTrue(has_glyph(self.LIBERATION, special), label)
            # The paragraph's text, with each w:noBreakHyphen as U+2011.
            value = ""
            for element in case.iter():
                if element.tag == f"{W}t":
                    value += element.text
                elif element.tag == f"{W}noBreakHyphen":
                    value += "\u2011"
            first, rest = value.rsplit(" information ", 1)
            self.assertEqual(rest, "ends the case.")
            others = set(first) & {"\u00a0", "\u202f", "\u2007"}
            self.assertEqual(others, {special}, label)
            words = re.split(f"[ {special}\u2011]+", first)
            if "only " in label:
                # Line 1 has no other gaps than the special space.
                self.assertNotIn(" ", first)
                self.assertNotIn("\u2011", first)
                self.assertEqual(first.count(special), len(words) - 1)
                self.assertIn(f"between the {len(words)} words of line 1", label)
            elif "three " in label:
                (before,) = re.findall(r'three [^"]* after "(\w+)"', label)
                self.assertEqual(first.count(special * 3), 1)
                self.assertIn(f"{before}{special * 3}", first)
                self.assertNotIn(f"{before}{special * 4}", first)
                self.assertEqual(first.count("\u2011"), 1)
                self.assertIn(f"\u2011{special}", first)
                self.assertEqual(first.count(special), 4)
                self.assertIn("one after a non-breaking hyphen", label)
            else:
                (before,) = re.findall(r'one [^"]* after "(\w+)"', label)
                self.assertEqual(first.count(special), 1)
                self.assertIn(f"{before}{special}", first)
                self.assertNotIn("\u2011", first)
            seen.append((special, "only" if "only " in label else
                         "three" if "three " in label else "one"))
            self.assertEqual(len(words), 14, label)
            # Line 1 is about 30 pt narrower than the text, so it is widened; "information"
            # does not fit even with the line's spaces narrowed by a fifth.
            width = carlito_width(first.replace("\u2011", "-"), font=self.LIBERATION)
            self.assertAlmostEqual(self.TEXT - width, 30, delta=0.5, msg=label)
            over = width + space + carlito_width("information", font=self.LIBERATION) - self.TEXT
            self.assertGreater(over, (first.count(" ") + 1) * space / 5, label)
        self.assertEqual(sorted(seen), sorted((s, k) for s in ("\u00a0", "\u202f", "\u2007")
                                              for k in ("one", "three", "only")))

    def test_justify_narrow_cases_need_the_narrowing_their_labels_name(self):
        space = carlito_width(" ", font=self.LIBERATION)
        # #497: the same lines in every compatibility mode, 11 to 15.
        twins = {"E-justify-narrow": ["15"], "E-justify-narrow-14": ["14"],
                 "E-justify-narrow-12": [], "E-justify-narrow-11": ["11"]}
        for name, mode in twins.items():
            self.assertEqual(self.load(name)[2], mode)
        self.assert_twins(list(twins))
        cases = self.justified("E-justify-narrow")
        self.assertEqual(len(cases), 21)
        found = []
        pattern = (r'Case (\d\d): (\d+) spaces narrowed (\d+\.\d) % hold "(\w+)", '
                   r"(\d+\.\d) % of it past the margin")
        for n, (label, case) in enumerate(cases, 1):
            (number, count, share, word, past), = re.findall(pattern, label)
            self.assertEqual(int(number), n)
            value = self.texts(case)
            tail = f" {word} and the second line ends the case."
            self.assertTrue(value.endswith(tail), label)
            first = value[:-len(tail)]
            words = first.split(" ")
            self.assertEqual(len(words), int(count), label)
            self.assertNotIn(word, words)
            width = carlito_width(first, font=self.LIBERATION)
            word_width = carlito_width(word, font=self.LIBERATION)
            # The line fits; with the word, at the spaces' natural width, it is too wide by
            # the share of its spaces (the one before the word too) and of the word the
            # label names.
            self.assertLess(width, self.TEXT)
            over = width + space + word_width - self.TEXT
            self.assertGreater(over, 0)
            self.assertAlmostEqual(100 * over / (int(count) * space), float(share), delta=0.051,
                                   msg=label)
            self.assertAlmostEqual(100 * over / word_width, float(past), delta=0.051, msg=label)
            found.append((int(count), float(share), word, float(past)))
        # Cases 01 to 05: about 5, 10, 20, 25 and 30 % of 14 spaces, "information" less than
        # a quarter past the margin.
        for (count, share, word, past), target in zip(found[:5], (5, 10, 20, 25, 30)):
            self.assertEqual((count, word), (14, "information"))
            self.assertAlmostEqual(share, target, delta=0.75)
            self.assertLess(past, 25)
        # Cases 06 to 14: about 10 and 20 % of 14 spaces, words from a quarter to seven tenths
        # past the margin, wider words less far.
        for group, target in ((found[5:10], 10), (found[10:14], 20)):
            self.assertEqual({count for count, *_ in group}, {14})
            for _, share, _, _ in group:
                self.assertAlmostEqual(share, target, delta=0.5)
            pasts = [past for *_, past in group]
            self.assertEqual(pasts, sorted(pasts))
            self.assertLess(pasts[0], 30)
            self.assertGreater(pasts[-1], 65)
        # Cases 15 to 21: "time" about 30 % and "the" about half past the margin, with fewer
        # and fewer spaces.
        for group, word, target, counts in ((found[14:18], "time", 29.5, [20, 10, 7, 5]),
                                            (found[18:], "the", 50, [25, 12, 8])):
            self.assertEqual([count for count, *_ in group], counts)
            self.assertEqual({w for _, _, w, _ in group}, {word})
            for *_, past in group:
                self.assertAlmostEqual(past, target, delta=2.5)
            shares = [share for _, share, _, _ in group]
            self.assertEqual(shares, sorted(shares))
        self.assertLess(found[14][1], 11)
        self.assertGreater(found[17][1], 35)

    def test_endnote_numbering_settings_has_the_markup_its_labels_name(self):
        parts, body, _ = self.load("E-endnote-numbering-settings")
        settings = ElementTree.fromstring(parts["word/settings.xml"])
        props = [(e.tag[len(W):], e.get(f"{W}val")) for e in settings.find(f"{W}endnotePr")
                 if e.tag != f"{W}endnote"]
        # #587: upper Roman from 3, restarting in each section, at the end of the document.
        self.assertEqual(props, [("pos", "docEnd"), ("numFmt", "upperRoman"), ("numStart", "3"),
                                 ("numRestart", "eachSect")])
        self.assertEqual(list(settings.find(f"{W}footnotePr")),
                         [e for e in settings.find(f"{W}footnotePr") if e.tag == f"{W}footnote"])
        paragraphs = body.findall(f"{W}p")
        sects = [p.find(f"{W}pPr/{W}sectPr") for p in paragraphs]
        self.assertEqual([s is not None for s in sects], [False, False, True, False, False, False])
        first, last = sects[2], body.find(f"{W}sectPr")
        self.assertIsNone(first.find(f"{W}endnotePr"))
        self.assertEqual([(e.tag[len(W):], e.get(f"{W}val")) for e in last.find(f"{W}endnotePr")],
                         [("numFmt", "lowerLetter")])
        self.assertEqual(self.texts(paragraphs[0]), "Section 1: no w:endnotePr in the section")
        self.assertEqual(self.texts(paragraphs[3]),
                         "Section 2: lowerLetter in the section's w:endnotePr")
        refs = [[r.get(f"{W}id") for r in p.iter(f"{W}endnoteReference")] for p in paragraphs]
        self.assertEqual(refs, [[], ["1"], ["2"], [], ["3"], ["4"]])
        self.assertEqual(list(body.iter(f"{W}footnoteReference")), [])

    def test_table_vmerge_heights_cases_have_the_merges_their_labels_name(self):
        for name, mode in (("E-table-vmerge-heights", ["15"]),
                           ("E-table-vmerge-heights-14", ["14"])):
            parts, _, found = self.load(name)
            self.assertEqual(found, mode)
            styles = ElementTree.fromstring(parts["word/styles.xml"])
            fonts = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}rFonts").attrib
            self.assertEqual(set(fonts.values()), {"Liberation Sans"})
        self.assert_twins(["E-table-vmerge-heights", "E-table-vmerge-heights-14"])
        _, body, _ = self.load("E-table-vmerge-heights")
        children = [e for e in body if e.tag != f"{W}sectPr"]
        self.assertEqual(self.texts(children[-1]), "End of the document.")
        pairs = list(zip(children[:-1:2], children[1:-1:2]))
        self.assertEqual(len(pairs), 15)

        def merge(tc):
            element = tc.find(f"{W}tcPr/{W}vMerge")
            if element is None:
                return "own"
            return "restart" if element.get(f"{W}val") == "restart" else "on"

        def lines(tc):
            return sum(self.segments(p)[0] for p in tc.findall(f"{W}p") if self.texts(p))

        def grid(table):
            return [[(merge(tc), lines(tc)) for tc in tr.findall(f"{W}tc")]
                    for tr in table.findall(f"{W}tr")]

        def heights(table):
            return [(h.get(f"{W}val"), h.get(f"{W}hRule")) if h is not None else None
                    for h in (tr.find(f"{W}trPr/{W}trHeight") for tr in table.findall(f"{W}tr"))]

        def merged_only(m, own):
            return [[("restart", 1), ("own", 1), ("own", 1)],
                    [("on", 0), ("restart", m), ("restart", 1)],
                    [("own", own), ("on", 0), ("on", 0)],
                    [("own", 1)] * 3]

        tall = [[("own", 1)] * 3, [("restart", 5), ("own", 1), ("own", 1)],
                [("on", 0), ("own", 1), ("own", 1)], [("own", 1)] * 3]
        at_least, exact = ("400", "atLeast"), ("400", "exact")
        expected = [
            *((f"row 2 holds only merged cells, its merge {m} line{'s' * (m > 1)}; row 3's own "
               f"cell {own} line{'s' * (own > 1)}", merged_only(m, own), [None] * 4)
              for own in (1, 3) for m in (1, 2, 3)),
            ("as case 02, the merge's cell with 4 pt top and bottom margins (w:tcMar)",
             merged_only(2, 1), [None] * 4),
            ("as case 02, the merge's text with 6 pt space before", merged_only(2, 1), [None] * 4),
            ("a merge of 5 lines over rows 2 and 3, which have cells of 1 line of their own",
             tall, [None] * 4),
            ("row 2 holds only the rest of three merges of 1 line from row 1",
             [[("restart", 1)] * 3, [("on", 0)] * 3, [("own", 1)] * 3], [None] * 3),
            ("row 2 holds only the rest of three merges from row 1, the first of 3 lines",
             [[("restart", 3), ("restart", 1), ("restart", 1)], [("on", 0)] * 3,
              [("own", 1)] * 3], [None] * 3),
            ("as case 03, row 2 at least 20 pt (w:trHeight)", merged_only(3, 1),
             [None, at_least, None, None]),
            ("as case 03, row 2 exactly 20 pt (w:trHeight)", merged_only(3, 1),
             [None, exact, None, None]),
            ("as case 09, rows 2 and 3 at least 20 pt (w:trHeight)", tall,
             [None, at_least, at_least, None]),
            ("as case 09, rows 2 and 3 exactly 20 pt (w:trHeight)", tall,
             [None, exact, exact, None]),
        ]
        for n, ((label, table), (words, shape, rows)) in enumerate(zip(pairs, expected), 1):
            self.assertEqual(self.texts(label), f"Case {n:02d}: {words}")
            self.assert_one_line(self.texts(label), font=self.LIBERATION)
            self.assertEqual(grid(table), shape, n)
            self.assertEqual(heights(table), rows, n)
            # Every continuation has a merge above it in its column.
            columns = list(zip(*shape))
            for column in columns:
                for above, below in zip(column, column[1:]):
                    if below[0] == "on":
                        self.assertIn(above[0], ("restart", "on"), n)
            margins = [tc.find(f"{W}tcPr/{W}tcMar") for tc in table.iter(f"{W}tc")]
            before = [p.find(f"{W}pPr/{W}spacing") for p in table.iter(f"{W}p")]
            second = table.findall(f"{W}tr")[1].findall(f"{W}tc")[1]
            if n == 7:
                (mar,) = [m for m in margins if m is not None]
                self.assertIs(mar, second.find(f"{W}tcPr/{W}tcMar"))
                self.assertEqual([(e.tag[len(W):], e.get(f"{W}w"), e.get(f"{W}type"))
                                  for e in mar], [("top", "80", "dxa"), ("bottom", "80", "dxa")])
            else:
                self.assertEqual([m for m in margins if m is not None], [], n)
            if n == 8:
                (space,) = [s for s in before if s is not None]
                self.assertIs(space, second.find(f"{W}p/{W}pPr/{W}spacing"))
                self.assertEqual(space.get(f"{W}before"), "120")
            else:
                self.assertEqual([s for s in before if s is not None], [], n)
        # Cases 07 and 12 start a page; no page holds more than its body, even if every row
        # starting a merge were as tall as the merge and every other row at least a line.
        starts = [k for k, (label, _) in enumerate(pairs, 1)
                  if self.has(label, f"{W}pPr/{W}pageBreakBefore")]
        self.assertEqual(starts, [7, 12])
        ascent, descent = win_metrics(self.LIBERATION, 11)
        line = ascent + descent
        for first, last in ((1, 6), (7, 11), (12, 15)):
            height = 0
            for label, table in pairs[first - 1:last]:
                height += 12 + line
                for tr in table.findall(f"{W}tr"):
                    tallest = line
                    for tc in tr.findall(f"{W}tc"):
                        extra = 8 if tc.find(f"{W}tcPr/{W}tcMar") is not None else 0
                        if tc.find(f"{W}p/{W}pPr/{W}spacing") is not None:
                            extra += 6
                        tallest = max(tallest, lines(tc) * line + extra)
                    rule = tr.find(f"{W}trPr/{W}trHeight")
                    if rule is not None:
                        least = int(rule.get(f"{W}val")) / 20
                        exact = rule.get(f"{W}hRule") == "exact"
                        tallest = least if exact else max(tallest, least)
                    height += tallest + 0.5
                height += 0.5
            self.assertLess(height, self.BODY, (first, last))

    def test_footnote_pages_section_runs_its_note_two_pages_past_the_text(self):
        parts, body, _ = self.load("E-footnote-pages-section")
        rels = {r.get("Id"): r.get("Target") for r in
                ElementTree.fromstring(parts["word/_rels/document.xml.rels"])}
        R = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"

        def stories(sect):
            return {(ref.tag[len(W):], ref.get(f"{W}type")):
                    self.texts(ElementTree.fromstring(parts["word/" + rels[ref.get(f"{R}id")]]))
                    for ref in sect if ref.tag in (f"{W}headerReference", f"{W}footerReference")}

        first, second = body.findall(f"{W}p")
        self.assertEqual(self.texts(first), "Section 1: one line")
        section_1 = first.find(f"{W}pPr/{W}sectPr")
        section_2 = body.find(f"{W}sectPr")
        self.assertEqual(stories(section_1), {
            ("headerReference", "default"): "Header of section 1, default",
            ("footerReference", "default"): "Footer of section 1, default: page 1 of 1, 1 in "
                                            "this section"})
        self.assertEqual(stories(section_2), {
            ("headerReference", "default"): "Header of section 2, default",
            ("headerReference", "first"): "Header of section 2, first page",
            ("footerReference", "default"): "Footer of section 2, default: page 1 of 1, 1 in "
                                            "this section",
            ("footerReference", "first"): "Footer of section 2, first page: page 1 of 1, 1 in "
                                          "this section"})
        for name, data in parts.items():
            if name.startswith("word/footer"):
                instructions = [f.get(f"{W}instr").strip() for f in
                                ElementTree.fromstring(data).iter(f"{W}fldSimple")]
                self.assertEqual(instructions, ["PAGE", "NUMPAGES", "SECTIONPAGES"])
        self.assertEqual(section_2.find(f"{W}type").get(f"{W}val"), "continuous")
        self.assertIsNotNone(section_2.find(f"{W}titlePg"))
        self.assertIsNone(section_1.find(f"{W}titlePg"))
        label = self.texts(second)
        self.assertEqual(label, "Section 2: continuous, a title page; this line references a "
                         "note of 12 lines of 120 pt")
        self.assert_one_line(label)
        (ref,) = [r.get(f"{W}id") for r in second.iter(f"{W}footnoteReference")]
        notes = {e.get(f"{W}id"): e for e in ElementTree.fromstring(
            parts["word/footnotes.xml"]).findall(f"{W}footnote")}
        (p,) = notes[ref].findall(f"{W}p")
        self.assertEqual(self.segments(p), [12])
        self.assertEqual(self.line_rule(p), ("exact", 2400))
        # Below the two lines and the separator page 1 holds five lines of the note, each
        # later page five below the continuation separator: the last two are on page 3.
        line = carlito_line_height(11)
        on_first = int((self.BODY - 3 * line) // 120)
        on_later = int((self.BODY - line) // 120)
        self.assertEqual((on_first, on_later), (5, 5))
        self.assertEqual(12 - on_first - on_later, 2)

    # Number formats (#546).

    def number_sections(self, name):
        """Per section: its label, w:pgNumType start and format, and its fields as (the label
        before the field, the field's instruction, the field's languages)."""
        _, body, _ = self.load(name)
        found, current = [], None
        for p in body.findall(f"{W}p"):
            if current is None:
                current = [self.texts(p), []]
            else:
                runs = list(p)
                label = self.texts(runs[1])
                simple = p.find(f"{W}fldSimple")
                if simple is not None:
                    instr, langs = simple.get(f"{W}instr").strip(), set()
                else:
                    instr = self.texts_of(p, "instrText").strip()
                    langs = {r.find(f"{W}rPr/{W}lang").get(f"{W}val")
                             for r in p.findall(f"{W}r")[1:]}
                current[1].append((label, instr, langs))
            sect = p.find(f"{W}pPr/{W}sectPr")
            if sect is not None or p is body.findall(f"{W}p")[-1]:
                sect = sect if sect is not None else body.find(f"{W}sectPr")
                numbers = sect.find(f"{W}pgNumType")
                found.append((current[0], numbers.get(f"{W}start"), numbers.get(f"{W}fmt"),
                              current[1]))
                current = None
        return found

    @staticmethod
    def texts_of(element, tag):
        return "".join(t.text or "" for t in element.iter(f"{W}{tag}"))

    def test_number_formats_limits_cases_have_the_fields_their_labels_name(self):
        sections = self.number_sections("E-number-formats-limits")
        words = ["CardText", "OrdText", "DollarText", "Arabic"]
        expected = ([(999999, None, words), (1000000, None, words)]
                    + [(s, None, ["Hex", "Arabic"]) for s in (32767, 32768, 65536)]
                    + [(s, "chicago", [None, "Arabic"])
                       for s in (118, 120, 121, 200, 256, 257, 1000)]
                    + [(s, None, ["ROMAN", "Arabic"]) for s in (64999, 65000, 100000)]
                    + [(27, None, ["CardText \\* Caps", "OrdText \\* Upper", "Arabic"])])
        self.assertEqual(len(sections), len(expected))
        for n, ((label, start, fmt, fields), (number, page_format, switches)) in enumerate(
                zip(sections, expected), 1):
            what = "Chicago page numbers" if page_format else "page numbers"
            self.assertEqual(label, f"Case {n:02d}: {what} restarted at {number}")
            self.assertEqual((start, fmt), (str(number), page_format))
            instrs = ["PAGE" if s is None else f"PAGE \\* {s}" for s in switches]
            self.assertEqual([(lbl, i) for lbl, i, _ in fields], [(f"{i}: ", i) for i in instrs])

    def test_number_formats_languages_cases_have_the_languages_their_labels_name(self):
        sections = self.number_sections("E-number-formats-languages")
        starts = [0, 1, 3, 7, 8, 16, 17, 21, 100, 101, 1000, 1001, 1665, 999999]
        self.assertEqual(len(sections), len(starts) + 1)
        for n, ((label, start, fmt, fields), number) in enumerate(zip(sections, starts), 1):
            self.assertEqual(label, f"Case {n:02d}: page numbers restarted at {number}")
            self.assertEqual((start, fmt), (str(number), None))
            self.assertEqual(fields, [
                (f"PAGE \\* {s} in German: ", f"PAGE \\* {s}", {"de-DE"})
                for s in ("CardText", "OrdText", "Ordinal")] + [
                ("PAGE \\* Arabic: ", "PAGE \\* Arabic", set())])
        label, start, fmt, fields = sections[-1]
        self.assertEqual(label, f"Case {len(starts) + 1:02d}: page numbers restarted at 27")
        self.assertEqual((start, fmt), ("27", None))
        expected = [("German", "de-DE", "DollarText")] + [
            (name, lang, s) for name, lang in (("French", "fr-FR"), ("Spanish", "es-ES"),
                                               ("Russian", "ru-RU"))
            for s in ("CardText", "Ordinal")]
        self.assertEqual(fields, [(f"PAGE \\* {s} in {name}: ", f"PAGE \\* {s}", {lang})
                                  for name, lang, s in expected])

    def test_number_formats_labels_cases_have_the_numbering_their_labels_name(self):
        parts, body, _ = self.load("E-number-formats-labels")
        numbering = ElementTree.fromstring(parts["word/numbering.xml"])
        abstracts = {a.get(f"{W}abstractNumId"): a for a in numbering.findall(f"{W}abstractNum")}
        nums = {n.get(f"{W}numId"): abstracts[n.find(f"{W}abstractNumId").get(f"{W}val")]
                for n in numbering.findall(f"{W}num")}
        lists = [
            # (format, start, items, the language of the runs, of the mark)
            ("lowerLetter", 0, 3, None, None), ("lowerLetter", 781, 3, None, None),
            ("upperRoman", 0, 3, None, None), ("upperRoman", 781, 3, None, None),
            ("cardinalText", 0, 3, None, None), ("cardinalText", 781, 3, None, None),
            ("chicago", 116, 3, None, None),
            ("ordinal", 27, 2, "de-DE", "de-DE"), ("ordinal", 27, 2, "de-DE", "en-US"),
            ("cardinalText", 27, 2, "de-DE", "de-DE"), ("cardinalText", 27, 2, "de-DE", "en-US"),
            ("ordinalText", 27, 2, "de-DE", "de-DE"), ("ordinalText", 27, 2, "de-DE", "en-US"),
        ]
        paragraphs = body.findall(f"{W}p")
        at = 0
        for n, (fmt, start, items, lang, mark) in enumerate(lists, 1):
            label = self.texts(paragraphs[at])
            where = f", its runs in {lang} and its mark in {mark}" if lang else ""
            self.assertEqual(label, f"Case {n:02d}: a list in {fmt} from w:start {start}, "
                             f"{items} items{where}")
            self.assert_one_line(label)
            self.assertIsNone(paragraphs[at].find(f"{W}pPr/{W}numPr"))
            ids = set()
            for p in paragraphs[at + 1:at + 1 + items]:
                ids.add(p.find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val"))
                self.assertEqual(p.find(f"{W}pPr/{W}numPr/{W}ilvl").get(f"{W}val"), "0")
                langs = {r.find(f"{W}rPr/{W}lang").get(f"{W}val") if r.find(f"{W}rPr/{W}lang")
                         is not None else None for r in p.findall(f"{W}r")}
                self.assertEqual(langs, {lang})
                found = p.find(f"{W}pPr/{W}rPr/{W}lang")
                self.assertEqual(None if found is None else found.get(f"{W}val"), mark)
            (num_id,) = ids
            (lvl,) = nums[num_id].findall(f"{W}lvl")
            self.assertEqual((lvl.find(f"{W}numFmt").get(f"{W}val"),
                              lvl.find(f"{W}start").get(f"{W}val"),
                              lvl.find(f"{W}lvlText").get(f"{W}val")), (fmt, str(start), "%1."))
            at += 1 + items
        # Then the footnote sections, each numbered by its own w:footnotePr.
        self.assertEqual(self.texts(paragraphs[at]), "End of the lists")
        self.assertIsNotNone(paragraphs[at].find(f"{W}pPr/{W}sectPr"))
        notes = [("lowerLetter", 781, 3, None), ("lowerLetter", 0, 2, None),
                 ("upperRoman", 0, 2, None), ("chicago", 116, 3, None),
                 ("cardinalText", 27, 2, "de-DE")]
        rest = paragraphs[at + 1:]
        sects = [p.find(f"{W}pPr/{W}sectPr") for p in rest][:-1] + [body.find(f"{W}sectPr")]
        k, first = 0, 1
        for n, (fmt, start, count, lang) in enumerate(notes, len(lists) + 1):
            where = f", the references in {lang}" if lang else ""
            self.assertEqual(self.texts(rest[k]),
                             f"Case {n:02d}: footnotes in {fmt} from w:numStart {start}{where}")
            refs = rest[k + 1:k + 1 + count]
            self.assertEqual([[r.get(f"{W}id") for r in p.iter(f"{W}footnoteReference")]
                              for p in refs], [[str(first + j)] for j in range(count)])
            for p in refs:
                run = next(r for r in p.findall(f"{W}r") if r.find(f"{W}footnoteReference")
                           is not None)
                found = run.find(f"{W}rPr/{W}lang")
                self.assertEqual(None if found is None else found.get(f"{W}val"), lang)
            sect = sects[k + count]
            self.assertEqual(all(s is None for s in sects[k:k + count]), True)
            props = [(e.tag[len(W):], e.get(f"{W}val")) for e in sect.find(f"{W}footnotePr")]
            self.assertEqual(props, [("numFmt", fmt), ("numStart", str(start)),
                                     ("numRestart", "eachSect")])
            k += 1 + count
            first += count
        self.assertEqual(k, len(rest))

    def test_highlight_spacing_cases_have_the_marks_their_labels_name(self):
        parts, body, _ = self.load("E-highlight-spacing")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 26)
        # #346: Calibri 11 pt unless the label names a font or a size, which the document
        # defaults give and no style changes.
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        self.assertEqual({k[len(W):]: v for k, v in defaults.find(f"{W}rFonts").attrib.items()},
                         dict.fromkeys(("ascii", "hAnsi", "eastAsia", "cs"), "Calibri"))
        self.assertEqual([defaults.find(f"{W}{tag}").get(f"{W}val") for tag in ("sz", "szCs")],
                         ["22", "22"])
        for style in styles.findall(f"{W}style"):
            self.assertIsNone(style.find(f"{W}rPr"), style.get(f"{W}styleId"))
        marks = {"highlight yellow": ("highlight", "yellow"), "run shading D9D9D9": ("shd", "D9D9D9")}

        def mark_of(r):
            highlight = r.find(f"{W}rPr/{W}highlight")
            shading = r.find(f"{W}rPr/{W}shd")
            if highlight is not None:
                self.assertIsNone(shading)
                return "highlight", highlight.get(f"{W}val")
            if shading is not None:
                return "shd", shading.get(f"{W}fill")
            return None

        def value(r, tag, attribute="val"):
            element = r.find(f"{W}rPr/{W}{tag}")
            return None if element is None else element.get(f"{W}{attribute}")

        kinds, whats = [], []
        for n, p in enumerate(paragraphs, 1):
            label_run, *samples = p.findall(f"{W}r")
            label = self.texts(label_run)
            self.assertIsNone(mark_of(label_run))
            kind = next(k for k in marks if label.startswith(f"Case {n:02d}: {k}, "))
            kinds.append(kind)
            mark = marks[kind]
            what = label[len(f"Case {n:02d}: {kind}, "):-2]
            whats.append(what)
            found = [(mark_of(r) == mark, mark_of(r) is None) for r in samples]
            for marked, plain in found:
                self.assertTrue(marked or plain, label)
            marked = [r for r in samples if mark_of(r) == mark]
            plain = [r for r in samples if mark_of(r) is None]
            line = p.find(f"{W}pPr/{W}spacing")
            rule = None if line is None else (line.get(f"{W}lineRule"), line.get(f"{W}line"))
            if what.startswith("two lines spaced "):
                factor = what[len("two lines spaced "):-len(" lines")]
                (r,) = samples
                self.assertEqual(r, marked[0])
                self.assertEqual(len(r.findall(f"{W}br")), 1)
                self.assertEqual(rule, ("auto", str(round(float(factor) * 240))))
            elif what == "at least 24 pt spacing":
                self.assertEqual(rule, ("atLeast", "480"))
                self.assertEqual(len(marked), 1)
            elif what == "a 6 pt run between plain 11 pt runs":
                self.assertEqual([mark_of(r) is None for r in samples], [True, False, True])
                self.assertEqual([value(r, "sz") for r in samples], [None, "12", None])
            elif what == "an 11 pt run beside a plain 20 pt run":
                self.assertEqual([value(r, "sz") for r in marked + plain], [None, "40"])
            elif what == "an 11 pt run, the paragraph mark 20 pt":
                self.assertEqual(p.find(f"{W}pPr/{W}rPr/{W}sz").get(f"{W}val"), "40")
                self.assertEqual([value(r, "sz") for r in samples], [None])
            elif what.endswith(" 12 pt"):
                (r,) = marked
                self.assertEqual(value(r, "rFonts", "ascii"), what[:-len(" 12 pt")])
                self.assertEqual(value(r, "sz"), "24")
            elif what == "lowered 6 pt (w:position -12)":
                self.assertEqual([value(r, "position") for r in marked], ["-12"])
                self.assertEqual([value(r, "position") for r in plain], [None])
            elif what == "beside a plain run raised 6 pt (w:position 12)":
                self.assertEqual([value(r, "position") for r in marked], [None])
                self.assertEqual([value(r, "position") for r in plain], ["12"])
            elif what == "a tab raised 6 pt (w:position 12)":
                self.assertEqual(plain, [])
                tabs = [r for r in samples if r.find(f"{W}tab") is not None]
                self.assertEqual(samples.index(tabs[0]), 1)
                self.assertEqual([value(r, "position") for r in samples], [None, "12", None])
            else:
                self.fail(f"no check for {label}")
            if not what.startswith(("two lines", "at least")):
                self.assertIsNone(rule, label)
            if what != "an 11 pt run, the paragraph mark 20 pt":
                self.assertIsNone(p.find(f"{W}pPr/{W}rPr"), label)
            self.assertEqual(len(marked) >= 1, True, label)
            # Only the font cases name a font, and only they and the 6 pt and 20 pt runs a
            # size; every other run takes the defaults' Calibri 11 pt.
            fonts = what.endswith(" 12 pt")
            for r in samples:
                self.assertEqual(r.find(f"{W}rPr/{W}rFonts") is not None, fonts, label)
                self.assertEqual(value(r, "sz"), value(r, "szCs"), label)
            sizes = [value(r, "sz") for r in samples]
            named = {"a 6 pt run between plain 11 pt runs": [None, "12", None],
                     "an 11 pt run beside a plain 20 pt run": [None, "40"]}
            self.assertEqual(sizes, ["24"] if fonts else named.get(what, [None] * len(samples)),
                             label)
            # The first line, with room for the tab.
            self.assert_one_line(self.first_line(p) + " " * 12)
        # Each case once with each mark, the highlight first.
        self.assertEqual(kinds, ["highlight yellow", "run shading D9D9D9"] * 13)
        # The cases #346 asks for: its cases 1 to 6 and those of its comment of 2026-10-19.
        expected = [
            "two lines spaced 1.15 lines", "two lines spaced 1.5 lines",
            "two lines spaced 2 lines", "at least 24 pt spacing",
            "a 6 pt run between plain 11 pt runs", "an 11 pt run beside a plain 20 pt run",
            "an 11 pt run, the paragraph mark 20 pt", "Times New Roman 12 pt", "Arial 12 pt",
            "Cambria 12 pt", "lowered 6 pt (w:position -12)",
            "beside a plain run raised 6 pt (w:position 12)", "a tab raised 6 pt (w:position 12)",
        ]
        self.assertEqual(whats[::2], expected)
        self.assertEqual(whats[1::2], expected)


# Batch 14, part B: the relationships of headers, footers and notes, and the documents of
# floating and VML objects.

WP = "{http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing}"
DML = "{http://schemas.openxmlformats.org/drawingml/2006/main}"
PIC = "{http://schemas.openxmlformats.org/drawingml/2006/picture}"
WPS = "{http://schemas.microsoft.com/office/word/2010/wordprocessingShape}"
VML = "{urn:schemas-microsoft-com:vml}"
W10 = "{urn:schemas-microsoft-com:office:word}"
REL_ID = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}"
IMAGE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image"
STORY = re.compile(r"word/(document|header\d+|footer\d+|footnotes|endnotes)\.xml")
EMU_PT = 12700
LIBERATION_SERIF = CARLITO.parents[1] / "liberation/LiberationSerif-Regular.ttf"
NOTO_TRUETYPE = CARLITO.parents[2] / "fonts-word/noto-truetype/NotoSans-Regular.ttf"
B14B = ("E-header-cut-first-picture", "E-anchor-page", "E-anchor-margin",
        "E-anchor-column-character", "E-anchor-paragraph-line", "E-anchor-inside-outside",
        "E-anchor-inside-outside-mirror", "E-anchor-stack", "E-anchor-in-cell",
        "E-anchor-effects", "E-anchor-header", "E-anchor-paragraph-spacing",
        "E-anchor-paragraph-header-note", "E-vml-anchor-relative", "E-vml-anchor-align",
        "E-vml-stack", "E-vml-crop-rotate", "E-vml-px-effects", "E-textbox-vml-inline-shapes",
        "E-hidden-drawings")


def b14_boxed(element):
    """The elements inside the text boxes (w:txbxContent) an element holds."""
    return {id(e) for box in element.iter(f"{W}txbxContent") for e in box.iter()}


def b14_text(element):
    """The text of an element, without that of the text boxes it holds."""
    boxed = b14_boxed(element)
    return "".join(t.text or "" for t in element.iter(f"{W}t") if id(t) not in boxed)


def b14_lines(paragraph):
    """The texts of a paragraph between its line breaks, and the drawings (wp:anchor,
    wp:inline, v:shape) of each line; the text boxes' own text and breaks left out."""
    found = [["", []]]
    boxed = b14_boxed(paragraph)
    for element in paragraph.iter():
        if id(element) in boxed:
            continue
        if element.tag == f"{W}t":
            found[-1][0] += element.text or ""
        elif element.tag == f"{W}br":
            found.append(["", []])
        elif element.tag in (f"{WP}anchor", f"{WP}inline", f"{VML}shape"):
            found[-1][1].append(element)
    return found


def b14_anchor(anchor):
    """What the markup of a wp:anchor says: its positions across and down as (relativeFrom,
    offset in points or the wp:align value), its size and effect extent in points, its layer,
    relativeHeight, layoutInCell, wrapping, whether its docPr is hidden and its picture."""
    def place(tag):
        position = anchor.find(f"{WP}{tag}")
        offset = position.find(f"{WP}posOffset")
        value = (int(offset.text) / EMU_PT if offset is not None
                 else position.find(f"{WP}align").text)
        return position.get("relativeFrom"), value

    extent, effects = anchor.find(f"{WP}extent"), anchor.find(f"{WP}effectExtent")
    blip = anchor.find(f".//{DML}blip")
    return {
        "across": place("positionH"), "down": place("positionV"),
        "size": (int(extent.get("cx")) / EMU_PT, int(extent.get("cy")) / EMU_PT),
        "effects": tuple(int(effects.get(side)) / EMU_PT for side in "ltrb"),
        "behind": anchor.get("behindDoc") == "1",
        "height": int(anchor.get("relativeHeight")),
        "in_cell": anchor.get("layoutInCell"),
        "wrap": next(c.tag[len(WP):] for c in anchor if c.tag[len(WP):].startswith("wrap")),
        "hidden": anchor.find(f"{WP}docPr").get("hidden") == "1",
        "picture": None if blip is None else blip.get(f"{REL_ID}embed"),
    }


def b14_css(shape):
    """The CSS properties of a VML shape's style."""
    return dict(item.split(":", 1) for item in shape.get("style").split(";"))


def b14_pages(body):
    """The body's paragraphs with the number of the page each starts on: a page break before
    a paragraph (w:pageBreakBefore), a w:br of type page in the paragraph before or a section
    break ending it starts a new page."""
    page, pending, out = 1, False, []
    for p in body.findall(f"{W}p"):
        if out and (pending or p.find(f"{W}pPr/{W}pageBreakBefore") is not None):
            page += 1
        out.append((page, p))
        pending = (any(br.get(f"{W}type") == "page" for br in p.iter(f"{W}br"))
                   or p.find(f"{W}pPr/{W}sectPr") is not None)
    return out


def b14_geometry(sect):
    """The page width and height and the margins left, right, top and bottom of a w:sectPr,
    in points, the gutter added to the left margin."""
    size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
    left = int(mar.get(f"{W}left")) + int(mar.get(f"{W}gutter"))
    return (int(size.get(f"{W}w")) / 20, int(size.get(f"{W}h")) / 20, left / 20,
            int(mar.get(f"{W}right")) / 20, int(mar.get(f"{W}top")) / 20,
            int(mar.get(f"{W}bottom")) / 20)


def b14_frame(facts, sect):
    """Where ECMA-376 places a picture positioned against the page, the margins or a margin
    area (§20.4.3.4 and §20.4.3.5): its left and top edges, in points from the page's."""
    width, height, left, right, top, bottom = b14_geometry(sect)
    areas = {"page": ((0, width), (0, height)), "margin": ((left, width - right),
                                                            (top, height - bottom)),
             "leftMargin": ((0, left), None), "rightMargin": ((width - right, width), None),
             "topMargin": (None, (0, top)), "bottomMargin": (None, (height - bottom, height))}
    edges = []
    for axis, (relative, value) in enumerate((facts["across"], facts["down"])):
        low, high = areas[relative][axis]
        size = facts["size"][axis]
        if not isinstance(value, str):
            edges.append(low + value)
        elif value in ("left", "top"):
            edges.append(low)
        elif value == "center":
            edges.append(low + (high - low - size) / 2)
        else:
            edges.append(high - size)
    return tuple(edges)


class PartRelationships(unittest.TestCase):
    """The image relationships of the body, the headers, the footers and the notes: each
    part's own relationships part (ECMA-376 Part 2, §9.3), one image relationship for each
    picture its markup names."""

    def setUp(self):
        self.docs = DOCUMENTS

    def test_every_story_has_a_relationship_for_each_picture_and_no_other(self):
        seen = set()
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            types = ElementTree.fromstring(parts["[Content_Types].xml"])
            defaults = {e.get("Extension"): e.get("ContentType")
                        for e in types.iter(f"{CT}Default")}
            media = {f"rId{name.rsplit('.', 1)[0]}": name for name, _ in doc.media}
            for name in parts:
                if not STORY.fullmatch(name):
                    continue
                story = parts[name].decode()
                named = set(re.findall(r'<a:blip r:embed="([^"]+)"', story))
                named |= set(re.findall(r'<v:imagedata r:id="([^"]+)"', story))
                rels_name = f"word/_rels/{name.removeprefix('word/')}.rels"
                if rels_name not in parts:
                    # Only the body always has relationships; a story without pictures has none.
                    self.assertEqual(named, set(), f"{doc.name}: {name}")
                    continue
                rels = list(ElementTree.fromstring(parts[rels_name]).iter(f"{PR}Relationship"))
                ids = [rel.get("Id") for rel in rels]
                self.assertEqual(len(ids), len(set(ids)), f"{doc.name}: {rels_name}")
                images = {rel.get("Id"): rel.get("Target") for rel in rels
                          if rel.get("Type") == IMAGE}
                # Exactly the pictures the story names, each to its media part, whose
                # extension has a content type of an image.
                self.assertEqual(set(images), named, f"{doc.name}: {name}")
                for rel_id, target in images.items():
                    self.assertEqual(target, f"media/{media[rel_id]}", f"{doc.name}: {name}")
                    self.assertIn(f"word/{target}", parts, f"{doc.name}: {name}")
                    self.assertTrue(defaults[target.rsplit(".", 1)[1]].startswith("image/"))
                if name != "word/document.xml":
                    self.assertEqual(len(images), len(rels), f"{doc.name}: {rels_name}")
                    self.assertTrue(images, f"{doc.name}: {rels_name} is empty")
                    seen.add((doc.name, name))
            # Every relationships part of a story belongs to a part of the package.
            for name in parts:
                if name.startswith("word/_rels/"):
                    source = "word/" + name.removeprefix("word/_rels/").removesuffix(".rels")
                    self.assertIn(source, parts, f"{doc.name}: {name}")
        self.assertTrue({("E-header-cut-first-picture", "word/header1.xml"),
                         ("E-header-cut-first-picture", "word/footer1.xml"),
                         ("E-anchor-header", "word/header1.xml"),
                         ("E-anchor-paragraph-header-note", "word/header1.xml"),
                         ("E-anchor-paragraph-header-note", "word/footnotes.xml")} <= seen, seen)

    def test_pictures_are_read_whatever_the_order_of_their_attributes(self):
        markup = ('<a:blip r:embed="rIdimage2"/><v:imagedata o:title="" r:id="rIdimage1"/>'
                  '<a:blip r:embed="rIdimage2"/><v:imagedata r:id="rIdimage3"/>')
        self.assertEqual(rules.picture_ids(markup), ["rIdimage2", "rIdimage1", "rIdimage3"])
        self.assertEqual(rules.picture_ids('<a:blipFill r:embed="rIdimage1"/>'), [])

    def test_refuses_a_picture_the_document_does_not_have(self):
        doc = next(doc for doc in self.docs if doc.name == "E-anchor-header")
        stray = dataclasses.replace(doc, headers=tuple(
            (name, root.replace('r:embed="rIdimage1"', 'r:embed="rIdimage9"', 1))
            for name, root in doc.headers))
        with self.assertRaisesRegex(ValueError, "names a picture rIdimage9 the document"):
            rules.parts(stray)

    def test_drawing_ids_are_unique_in_every_story_and_note(self):
        # Word refuses drawings that share a docPr id, in any part; and VML shapes that share
        # an id in one document.
        for doc in self.docs:
            parts = dict(rules.parts(doc))
            roots = [ElementTree.fromstring(data) for name, data in parts.items()
                     if STORY.fullmatch(name)]
            drawings = [e.get("id") for root in roots for e in root.iter(f"{WP}docPr")]
            self.assertEqual(len(drawings), len(set(drawings)), doc.name)
            shapes = [e.get("id") for root in roots for tag in ("shape", "rect", "roundrect")
                      for e in root.iter(f"{VML}{tag}")]
            self.assertEqual(len(shapes), len(set(shapes)), doc.name)


class FloatingObjectDocuments(unittest.TestCase):
    """The documents of batch 14 part B: every claim of a label or comment against the markup."""

    def setUp(self):
        self.docs = {doc.name: doc for doc in DOCUMENTS}
        self.bodies = {}

    def parts(self, name):
        return dict(rules.parts(self.docs[name]))

    def body(self, name):
        """The document's w:body, parsed once, so that its elements can be found again."""
        if name not in self.bodies:
            self.bodies[name] = ElementTree.fromstring(
                self.parts(name)["word/document.xml"]).find(f"{W}body")
        return self.bodies[name]

    def cases(self, name):
        """The body's case labels (paragraphs starting "Case NN"), by number, with the page
        each starts on and the paragraph."""
        found = {}
        for page, p in b14_pages(self.body(name)):
            match = re.match(r"Case (\d\d)[:,]", b14_text(p))
            if match:
                found[int(match.group(1))] = (page, p)
        self.assertEqual(sorted(found), list(range(1, len(found) + 1)), name)
        return found

    def test_labels_are_one_line(self):
        # Every case label, and every line of text beside a picture, fits on one line of its
        # section in Carlito, Calibri's twin, with 12 pt to spare.
        for name in B14B:
            body = self.body(name)
            sections = [p.find(f"{W}pPr/{W}sectPr") for p in body.findall(f"{W}p")]
            sections = [s for s in sections if s is not None] + [body.find(f"{W}sectPr")]
            widths = [b14_geometry(s) for s in sections]
            section = 0
            for p in body.findall(f"{W}p"):
                width, _, left, right, _, _ = widths[section]
                if p.find(f"{W}pPr/{W}ind") is not None:
                    left += int(p.find(f"{W}pPr/{W}ind").get(f"{W}left")) / 20
                sizes = {r.get(f"{W}val") for r in p.iter(f"{W}sz")}
                if b14_text(p).startswith("Case ") and sizes <= {"22"}:
                    for line, _ in b14_lines(p):
                        self.assertLess(carlito_width(line) + 12, width - left - right,
                                        f"{name}: {line}")
                if p.find(f"{W}pPr/{W}sectPr") is not None:
                    section += 1

    def test_header_cut_first_picture(self):
        name = "E-header-cut-first-picture"
        parts, body = self.parts(name), self.body(name)
        (label,) = [b14_text(p) for p in body.findall(f"{W}p")]
        sect = body.find(f"{W}sectPr")
        width, height, left, right, _, _ = b14_geometry(sect)
        self.assertLess(carlito_width(label) + 12, width - left - right, "one body line")
        tall = int(re.search(r"inline picture (\d+) pt tall", label).group(1))
        self.assertIn("then a 12 pt line", label)
        rels = {r.get("Id"): r.get("Target")
                for r in ElementTree.fromstring(parts["word/_rels/document.xml.rels"])}
        mar = sect.find(f"{W}pgMar")
        for kind in ("header", "footer"):
            (ref,) = [r for r in sect if r.tag == f"{W}{kind}Reference"]
            story = ElementTree.fromstring(parts["word/" + rels[ref.get(f"{REL_ID}id")]])
            first, second = story.findall(f"{W}p")
            (inline,) = first.iter(f"{WP}inline")
            self.assertEqual(b14_text(first), "", "the picture alone")
            self.assertIsNone(first.find(f"{W}pPr/{W}spacing"), "single spacing")
            extent = inline.find(f"{WP}extent")
            self.assertEqual(int(extent.get("cy")) / EMU_PT, tall)
            self.assertGreater(tall, 0.4 * height)
            spacing = second.find(f"{W}pPr/{W}spacing")
            self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                             ("240", "exact"))
            self.assertEqual(b14_text(second), f"{kind} line 2")
        # The comment's arithmetic: header and footer, each at least the picture's line and
        # 12 pt, overlap, so they leave the body no room.
        header_end = int(mar.get(f"{W}header")) / 20 + tall + 12
        footer_start = height - int(mar.get(f"{W}footer")) / 20 - tall - 12
        self.assertAlmostEqual(header_end, 447.4)
        self.assertAlmostEqual(footer_start, 394.5)
        self.assertGreater(header_end, footer_start)
        self.assertAlmostEqual(0.4 * height, 336.76)

    def check_paged(self, name, expected_pages=None):
        """The cases of a document of one case to a page: each label's paragraph holds its
        floating objects after an empty line of exact 100 pt; returns the cases' objects and
        the section of each."""
        body = self.body(name)
        paragraphs = body.findall(f"{W}p")
        sections = [p.find(f"{W}pPr/{W}sectPr") for p in paragraphs]
        ends = [i for i, s in enumerate(sections) if s is not None]
        out = {}
        for n, (page, p) in self.cases(name).items():
            index = paragraphs.index(p)
            section = next((sections[i] for i in ends if i >= index), body.find(f"{W}sectPr"))
            spacer = paragraphs[index - 1]
            line = spacer.find(f"{W}pPr/{W}spacing")
            self.assertEqual((b14_text(spacer), line.get(f"{W}line"), line.get(f"{W}lineRule")),
                             ("", "2000", "exact"), f"{name}: case {n}")
            out[n] = (page, p, section)
        if expected_pages is not None:
            self.assertEqual([out[n][0] for n in sorted(out)], expected_pages, name)
        return out

    def assert_wide_margins(self, name, sect):
        # A4 with margins of 72 pt on the left and at the top and of 144 pt on the right and at
        # the bottom, without a gutter: the centre of the margins is not the page's, and the
        # right and bottom margin areas are twice as wide as the left and top ones.
        width, height, left, right, top, bottom = b14_geometry(sect)
        self.assertEqual((width, height), (595.3, 841.9), name)
        self.assertEqual((left, right, top, bottom), (72, 144, 72, 144), name)
        self.assertEqual(sect.find(f"{W}pgMar").get(f"{W}gutter"), "0", name)

    def assert_label_clear(self, name, facts, sect, case):
        # No picture covers the label's line: the label lies 100 pt below the top margin, a
        # line of Calibri 11 pt tall.
        _, _, _, _, top, _ = b14_geometry(sect)
        label_top, label_bottom = top + 100, top + 100 + carlito_line_height(11)
        _, y = b14_frame(facts, sect)
        self.assertTrue(y + facts["size"][1] <= label_top or y >= label_bottom,
                        f"{name}: case {case} covers its label")

    def test_anchor_page(self):
        name = "E-anchor-page"
        cases = self.check_paged(name, [1, 2, 3, 4])
        expected = {1: (300, 400), 2: ("left", "top"), 3: ("center", "center"),
                    4: ("right", "bottom")}
        words = {1: "300 pt from the page's left edge and 400 pt below its top",
                 2: "aligned left and top", 3: "centred across and down",
                 4: "aligned right and bottom"}
        for n, (page, p, sect) in cases.items():
            (anchor,) = p.iter(f"{WP}anchor")
            facts = b14_anchor(anchor)
            self.assertEqual((facts["across"], facts["down"]),
                             (("page", expected[n][0]), ("page", expected[n][1])))
            self.assertIn(words[n], b14_text(p))
            self.assertEqual((facts["size"], facts["wrap"], facts["behind"]),
                             ((96, 48), "wrapNone", False))
            self.assert_label_clear(name, facts, sect, n)
        # The margins of 72 and 144 pt put the centre of the margins off the page's, as the
        # comment's numbers say.
        width, height, left, right, top, bottom = b14_geometry(cases[1][2])
        self.assertEqual((left, top, right, bottom), (72, 72, 144, 144))
        self.assertAlmostEqual(left + (width - left - right - 96) / 2, 213.65)
        self.assertAlmostEqual((width - 96) / 2, 249.65)
        self.assertAlmostEqual(top + (height - top - bottom - 48) / 2, 360.95)
        self.assertAlmostEqual((height - 48) / 2, 396.95)
        self.assertAlmostEqual(width - left - right, 379.3)
        self.assertAlmostEqual(height - top - bottom, 625.9)

    def test_anchor_margin(self):
        name = "E-anchor-margin"
        cases = self.check_paged(name, list(range(1, 13)))
        for n, (page, p, sect) in cases.items():
            self.assert_wide_margins(name, sect)
            label = b14_text(p)
            (anchor,) = p.iter(f"{WP}anchor")
            facts = b14_anchor(anchor)
            (across, x), (down, y) = facts["across"], facts["down"]
            size = re.search(r": (\d+) x (\d+) pt,", label)
            self.assertEqual(facts["size"], (int(size.group(1)), int(size.group(2))), label)
            if n <= 4:
                self.assertEqual((across, down), ("margin", "margin"), label)
                self.assertEqual(facts["size"], (96, 48))
            else:
                self.assertEqual((across, down), ("leftMargin", "topMargin") if n <= 8
                                 else ("rightMargin", "bottomMargin"), label)
                self.assertEqual(facts["size"], (48, 24))
                # A picture of 48 x 24 pt fits the narrower margin of 72 pt, every way it is
                # placed.
                frame = b14_frame(facts, sect)
                width, height, left, right, top, bottom = b14_geometry(sect)
                low = (0, 0) if n <= 8 else (width - right, height - bottom)
                high = (left, top) if n <= 8 else (width, height)
                for axis in (0, 1):
                    self.assertGreaterEqual(frame[axis], low[axis], label)
                    self.assertLessEqual(frame[axis] + facts["size"][axis], high[axis], label)
            if isinstance(x, str):
                if x == "center":
                    self.assertIn("centred", label)
                    self.assertEqual(y, "center", label)
                else:
                    self.assertRegex(label, rf"aligned {x}\b")
                    self.assertRegex(label, rf"\b{y}\b")
            else:
                self.assertRegex(label, rf"\b{x:g} pt across\b.* {y:g} pt down\b")
            if n > 4:
                self.assertIn(f" in {across}", label)
                self.assertIn(f" in {down}", label)
            self.assert_label_clear(name, facts, sect, n)

    def test_anchor_column_character(self):
        name = "E-anchor-column-character"
        line = carlito_line_height(11)
        indents = {}
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            self.assertIsNotNone(label_p.find(f"{W}pPr/{W}keepNext"))
            paragraphs = self.body(name).findall(f"{W}p")
            p = next(q for q in paragraphs[paragraphs.index(label_p) + 1:]
                     if list(q.iter(f"{WP}anchor")))
            (anchor,) = p.iter(f"{WP}anchor")
            facts = b14_anchor(anchor)
            relative, value = facts["across"]
            if isinstance(value, str):
                words = {"left": "aligned left against", "center": "centred on",
                         "right": "aligned right against"}[value]
                self.assertIn(f"{words} the {relative}", label)
            else:
                self.assertIn(f"{value:g} pt from the {relative}", label)
            # The anchor's run in the middle of the line: words before and after it.
            runs = p.findall(f"{W}r")
            at = next(k for k, r in enumerate(runs) if r.find(f".//{WP}anchor") is not None)
            self.assertTrue(0 < at < len(runs) - 1, label)
            self.assertTrue(b14_text(runs[at - 1]).strip() and b14_text(runs[at + 1]).strip())
            indent = p.find(f"{W}pPr/{W}ind")
            room = rules.TEXT_W / 20 - (0 if indent is None else int(indent.get(f"{W}left")) / 20)
            self.assertLess(carlito_width(b14_text(p)) + 12, room)
            self.assertEqual(indent is not None and indent.get(f"{W}left") == "1440",
                             "indented 72 pt" in label or "indented like case 06's" in label,
                             label)
            indents[n] = None if indent is None else dict(indent.attrib)
            # 18 pt below the paragraph's top: below its one line, within its 60 pt after.
            self.assertEqual(facts["down"], ("paragraph", 18))
            after = int(p.find(f"{W}pPr/{W}spacing").get(f"{W}after")) / 20
            self.assertEqual(after, 60)
            self.assertGreater(18, line)
            self.assertLessEqual(18 + facts["size"][1], line + after)
        self.assertEqual(len(self.cases(name)), 7)
        self.assertEqual(indents[7], indents[6])
        self.assertIsNotNone(indents[6])

    def test_anchor_paragraph_line(self):
        name = "E-anchor-paragraph-line"
        body = self.body(name)
        paragraphs = body.findall(f"{W}p")
        h = carlito_line_height(11)
        cases = self.cases(name)
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            at = paragraphs.index(label_p)
            if n == 10:
                continue
            spacer, p = paragraphs[at + 1], paragraphs[at + 2]
            self.assertEqual(spacer.find(f"{W}pPr/{W}spacing").get(f"{W}line"), "720")
            for kept in (label_p, spacer):
                self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepNext"))
            self.assertIsNotNone(p.find(f"{W}pPr/{W}keepLines"))
            found = b14_lines(p)
            self.assertEqual(len(found), 5, label)
            (line_no,) = [k for k, (_, drawings) in enumerate(found, 1) if drawings]
            self.assertIn("holds the anchor", found[line_no - 1][0])
            anchors = [b14_anchor(a) for a in found[line_no - 1][1]]
            # A label that names a line names the anchor's, and one of a picture placed from
            # the line names it.
            for named in re.findall(r"line (\d)", label):
                self.assertEqual(int(named), line_no, label)
            if any(a["down"][0] == "line" for a in anchors):
                self.assertIn(f"line {line_no}", label)
            before = p.find(f"{W}pPr/{W}spacing").get(f"{W}before")
            self.assertEqual(before, "480" if n == 9 else None, label)
            # The pictures lie to the right of the lines, side by side.
            for text_line, _ in found:
                self.assertLess(carlito_width(text_line), anchors[0]["across"][1])
            first = anchors[0]
            relative, value = first["down"]
            if n == 9:
                self.assertEqual([a["down"] for a in anchors], [("paragraph", 0), ("line", 0)])
                self.assertIn("paragraph with 24 pt before", label)
                self.assertLessEqual(anchors[0]["across"][1] + 96, anchors[1]["across"][1])
            elif isinstance(value, str):
                words = {"top": "aligned top against", "center": "centred on",
                         "bottom": "aligned bottom against"}[value]
                self.assertIn(words + (" its paragraph" if relative == "paragraph"
                                       else " line 3"), label)
            else:
                self.assertIn(f"{value:g} pt below the top of "
                              + ("its paragraph" if relative == "paragraph" else "line 3"),
                              label)
            # No picture reaches the label: the highest one starts at most 36 pt, the empty
            # line, above its paragraph's top (24 pt above it if measured from above the space
            # before), its paragraph's lines h tall.
            space = 24 if n == 9 else 0
            for a in anchors:
                relative, value = a["down"]
                base = 0 if relative == "paragraph" else (line_no - 1) * h
                span = 5 * h if relative == "paragraph" else h
                offset = {"top": 0, "center": (span - 48) / 2, "bottom": span - 48}.get(
                    value, value) if isinstance(value, str) else value
                self.assertGreaterEqual(base + offset - space, -36, label)
        # Case 10: 58 lines of exact 12 pt to a page; the label and 49 filler lines before the
        # paragraph of 20, without widow control, leave 8 of its lines on the page; line 14,
        # the sixth on the next page, holds the anchors.
        page, label_p = cases[10]
        at = paragraphs.index(label_p)
        self.assertIsNotNone(label_p.find(f"{W}pPr/{W}pageBreakBefore"))
        filler, split = paragraphs[at + 1], paragraphs[at + 2]
        for p in (label_p, filler, split):
            spacing = p.find(f"{W}pPr/{W}spacing")
            self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                             ("240", "exact"))
        self.assertEqual(split.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
        before = 1 + len(b14_lines(filler))
        self.assertEqual(before, 50)
        lines = b14_lines(split)
        self.assertEqual(len(lines), 20)
        (holder,) = [k for k, (_, drawings) in enumerate(lines, 1) if drawings]
        per_page = int((rules.PAGE_H - 2 * rules.MARGIN) / 20 // 12)
        self.assertEqual(per_page, 58)
        self.assertEqual(holder, 14)
        self.assertEqual(holder - (per_page - before), 6)
        self.assertEqual([b14_anchor(a)["down"] for a in lines[holder - 1][1]],
                         [("paragraph", 0), ("line", 0)])
        self.assertIn("20 lines over two pages", b14_text(label_p))
        self.assertIn(f"B 0 pt below line {holder}", b14_text(label_p))

    def test_anchor_inside_outside(self):
        documents = {}
        for name, mirrored in (("E-anchor-inside-outside", False),
                               ("E-anchor-inside-outside-mirror", True)):
            parts = self.parts(name)
            settings = ElementTree.fromstring(parts["word/settings.xml"])
            self.assertEqual(settings.find(f"{W}mirrorMargins") is not None, mirrored)
            documents[name] = parts["word/document.xml"]
            cases = self.check_paged(name, list(range(1, 17)))
            for n, (page, p, sect) in cases.items():
                label = b14_text(p)
                parity = "odd" if page % 2 else "even"
                self.assertIn(f"; page {page}, {parity}", label)
                gutter = int(sect.find(f"{W}pgMar").get(f"{W}gutter"))
                self.assertEqual(gutter, 720 if n > 8 else 0, label)
                self.assertEqual(label.endswith(", gutter"), gutter > 0, label)
                (anchor,) = p.iter(f"{WP}anchor")
                facts = b14_anchor(anchor)
                self.assertEqual(facts["size"], (48, 24))
                (across, x), (down, y) = facts["across"], facts["down"]
                if "from insideMargin both ways" in label or "from outsideMargin" in label:
                    kind = "insideMargin" if "insideMargin" in label else "outsideMargin"
                    self.assertEqual((across, x, down, y), (kind, 12, kind, 12), label)
                    self.assertIn("12 pt from", label)
                else:
                    kind = "inside" if "aligned inside" in label else "outside"
                    self.assertEqual((across, x, down, y), ("margin", kind, "margin", kind))
                self.assertEqual(b14_geometry(sect)[2:4], (72 + gutter / 20, 144))
            # Each placement on an odd page and the even page after it, in each section.
            placements = [(b14_anchor(next(p.iter(f"{WP}anchor")))["across"], page % 2,
                           n > 8) for n, (page, p, _) in cases.items()]
            for k in range(0, 16, 2):
                self.assertEqual(placements[k][0], placements[k + 1][0])
                self.assertEqual((placements[k][1], placements[k + 1][1]), (1, 0))
        # The two documents differ only in their settings.
        self.assertEqual(*documents.values())

    def test_anchor_stack(self):
        name = "E-anchor-stack"
        parts = self.parts(name)
        rels = {r.get("Id"): r.get("Target")
                for r in ElementTree.fromstring(parts["word/_rels/document.xml.rels"])}

        def level(rel_id):
            png = parts["word/" + rels[rel_id]]
            at = png.index(b"IDAT")
            (size,) = struct.unpack(">I", png[at - 4:at])
            pixels = zlib.decompress(png[at + 4:at + 4 + size])
            return pixels[1]

        paragraphs = self.body(name).findall(f"{W}p")
        cases = self.cases(name)
        self.assertEqual([page for page, _ in cases.values()], [1, 2, 3, 4, 5, 6])
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            p = paragraphs[paragraphs.index(label_p) + 1]
            facts = [b14_anchor(a) for a in p.iter(f"{WP}anchor")]
            levels = [level(f["picture"]) for f in facts]
            dark = levels.index(min(levels))
            if len(facts) == 2:
                light = 1 - dark
                self.assertLess(levels[dark], levels[light])
                if "written" in label:
                    self.assertIn("written first" if dark == 0 else "written second", label)
                self.assertEqual(facts[dark]["height"] > facts[light]["height"],
                                 "higher relativeHeight" in label, label)
                # The two overlap: the light one 48 pt right of and 24 pt below the dark one.
                (_, xd), (_, yd) = facts[dark]["across"], facts[dark]["down"]
                (_, xl), (_, yl) = facts[light]["across"], facts[light]["down"]
                self.assertEqual((xl - xd, yl - yd), (48, 24))
                self.assertTrue(xl - xd < 96 and yl - yd < 48)
                light_words = "light in front" if not facts[light]["behind"] else "both behind"
                self.assertIn(light_words, label)
            if "both behind" not in label:
                layer = re.search(r"\bdark (behind|in front)", label).group(1)
                self.assertEqual(layer == "behind", facts[dark]["behind"], label)
            else:
                self.assertTrue(all(f["behind"] for f in facts), label)
            shading = p.find(f"{W}pPr/{W}shd")
            self.assertEqual(None if shading is None else shading.get(f"{W}fill"),
                             "D9D9D9" if "shaded D9D9D9" in label else None, label)
            self.assertEqual(len(b14_lines(p)), 5)
            for f in facts:
                self.assertEqual((f["size"], f["wrap"]), ((96, 48), "wrapNone"))

    def test_anchor_in_cell(self):
        name = "E-anchor-in-cell"
        body = self.body(name)
        tables = body.findall(f"{W}tbl")
        cases = self.cases(name)
        self.assertEqual([page for page, _ in cases.values()], [1, 2])
        for (n, (page, label_p)), table in zip(cases.items(), tables):
            label = b14_text(label_p)
            first, second = table.findall(f"{W}tr/{W}tc")
            paragraphs = second.findall(f"{W}p")
            holders = [k for k, p in enumerate(paragraphs) if list(p.iter(f"{WP}anchor"))]
            self.assertEqual(holders, [1], "the second paragraph of cell 2")
            facts = b14_anchor(next(paragraphs[1].iter(f"{WP}anchor")))
            self.assertIn(f"layoutInCell {facts['in_cell']};", label)
            self.assertEqual(facts["in_cell"], "1" if n == 1 else "0")
            self.assertEqual((facts["across"], facts["down"]), (("column", 36), ("paragraph", 12)))
            self.assertIn("36 pt from the column, 12 pt below the paragraph", label)
            self.assertEqual(list(first.iter(f"{WP}anchor")), [])

    def test_anchor_effects(self):
        import math

        name = "E-anchor-effects"
        cases = self.check_paged(name, [1, 2, 3])
        for n, (page, p, sect) in cases.items():
            label = b14_text(p)
            (anchor,) = p.iter(f"{WP}anchor")
            facts = b14_anchor(anchor)
            shadow = anchor.find(f".//{PIC}spPr/{DML}effectLst/{DML}outerShdw")
            if "no shadow" in label:
                self.assertIsNone(anchor.find(f".//{DML}effectLst"))
                self.assertEqual(facts["effects"], (0, 0, 0, 0))
            else:
                # The extent the shadow reaches past the picture: its blur on every side, moved
                # by its distance in its direction (dir in units of 1/60000 degree, clockwise).
                blur = int(shadow.get("blurRad")) / EMU_PT
                dist = int(shadow.get("dist")) / EMU_PT
                angle = math.radians(int(shadow.get("dir")) / 60000)
                dx, dy = dist * math.cos(angle), dist * math.sin(angle)
                reach = (blur - dx, blur - dy, blur + dx, blur + dy)
                for got, want in zip(facts["effects"], reach):
                    self.assertAlmostEqual(got, want)
                self.assertEqual(facts["effects"], (12, 6, 12, 18))
                self.assertIn("effect extent 12, 6, 12 and 18 pt" if n == 1
                              else "the shadow and effect extent of case 01", label)
            if "aligned left and top" in label:
                self.assertEqual((facts["across"], facts["down"]),
                                 (("margin", "left"), ("margin", "top")))
            else:
                self.assertIn("144 pt across and down from the margins", label)
                self.assertEqual((facts["across"], facts["down"]),
                                 (("margin", 144), ("margin", 144)))
            self.assertEqual(facts["size"], (96, 48))
            # The shadow too stays clear of the label, which lies 100 pt below the top margin.
            _, y = b14_frame(facts, sect)
            top, bottom = y - facts["effects"][1], y + 48 + facts["effects"][3]
            label_top = b14_geometry(sect)[4] + 100
            self.assertTrue(bottom <= label_top or top >= label_top + carlito_line_height(11))

    def test_anchor_header(self):
        name = "E-anchor-header"
        parts, body = self.parts(name), self.body(name)
        header = ElementTree.fromstring(parts["word/header1.xml"])
        first, *rest = header
        self.assertEqual([e.tag for e in rest], [f"{W}tbl", f"{W}p"])
        corner, over = [b14_anchor(a) for a in first.iter(f"{WP}anchor")]
        under = b14_anchor(next(body.iter(f"{WP}anchor")))
        labels = {n: b14_text(p) for n, (_, p) in self.cases(name).items()}
        self.assertEqual((corner["across"], corner["down"], corner["size"], corner["behind"]),
                         (("page", 12), ("page", 12), (48, 24), False))
        self.assertIn("12 pt across and down from the page's corner, on 3 pages", labels[1])
        self.assertEqual((over["across"], over["down"], over["size"], over["behind"]),
                         (("page", 300), ("page", 80), (96, 48), False))
        self.assertIn("a header picture in front of the text, at 300 and 80 pt", labels[2])
        self.assertEqual((under["across"], under["down"], under["size"], under["behind"]),
                         (("page", 120), ("page", 24), (96, 48), True))
        self.assertIn("a body picture behind the text, at 120 and 24 pt", labels[3])
        pages = b14_pages(body)
        self.assertEqual(pages[-1][0], 3)
        # Over the body's text: below the top margin, and every body line of each page runs on
        # past the picture's right edge.
        top = b14_geometry(body.find(f"{W}sectPr"))[4]
        self.assertGreaterEqual(80, top)
        lines = [b14_text(p) for _, p in pages if b14_text(p).startswith("Body text")]
        self.assertEqual(len(lines), 18)
        for line in lines:
            self.assertGreater(carlito_width(line), 300 + 96 - 72)
            self.assertLess(carlito_width(line) + 12, rules.TEXT_W / 20)
        for page in (1, 2, 3):
            texts = [b14_text(p) for k, p in pages if k == page]
            self.assertTrue(texts[0].startswith(f"Body text of page {page}, line 1"), page)
        # Under the header's text and its shaded table: the body's picture spans 24 to 72 pt
        # down and 120 to 216 pt across; the header's line, from 35.4 pt down, runs past
        # 216 pt; the table's cells are shaded; and the header (a line, a row of a line and
        # its borders, and 2 pt) ends above the picture's bottom and the body's top margin.
        self.assertGreater(carlito_width(b14_text(first)), 120 + 96 - 72)
        cells = header.findall(f".//{W}tc")
        self.assertEqual({c.find(f"{W}tcPr/{W}shd").get(f"{W}fill") for c in cells}, {"D9D9D9"})
        distance = int(body.find(f"{W}sectPr/{W}pgMar").get(f"{W}header")) / 20
        h = carlito_line_height(11)
        self.assertLess(24, distance)
        header_end = distance + 2 * h + 1 + 2
        self.assertLess(header_end, 24 + 48)
        self.assertLess(header_end, top)
        self.assertLessEqual(24 + 48, top)

    def check_side_by_side(self, where, holder, from_box=False):
        """Picture A (or a box) 0 pt down from the holder's paragraph, B 0 pt down from its
        line, 72 x 36 pt, A at 216 and B at 324 pt from the margin, the holder's text left of
        them."""
        facts = [b14_anchor(a) for a in holder.iter(f"{WP}anchor")]
        downs = [f["down"] for f in facts]
        self.assertEqual(downs, [("paragraph", 0), ("line", 0)], where)
        if from_box:
            self.assertIsNotNone(holder.find(f".//{WPS}txbx"))
            self.assertEqual((facts[0]["across"], facts[0]["size"]), (("margin", 144), (144, 36)))
        else:
            self.assertEqual((facts[0]["across"], facts[0]["size"]), (("margin", 216), (72, 36)))
        self.assertEqual((facts[1]["across"], facts[1]["size"]), (("margin", 324), (72, 36)))
        self.assertLess(carlito_width(b14_text(holder), 10 if "note" in where else 11) + 6,
                        facts[0]["across"][1])

    def test_anchor_paragraph_spacing(self):
        name = "E-anchor-paragraph-spacing"
        parts, body = self.parts(name), self.body(name)
        paragraphs = body.findall(f"{W}p")
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        (spaced,) = [s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Spaced"]
        self.assertEqual(spaced.find(f"{W}pPr/{W}spacing").get(f"{W}before"), "240")
        self.assertIsNotNone(spaced.find(f"{W}pPr/{W}contextualSpacing"))

        def spacing(p):
            s = p.find(f"{W}pPr/{W}spacing")
            return {} if s is None else {k[len(W):]: v for k, v in s.attrib.items()}

        cases = self.cases(name)
        holders = {}
        for n, (page, label_p) in cases.items():
            at = paragraphs.index(label_p)
            holder = next(p for p in paragraphs[at + 1:] if list(p.iter(f"{WP}anchor")))
            above = paragraphs[paragraphs.index(holder) - 1]
            holders[n] = (page, label_p, above, holder)
            self.assertEqual(b14_text(holder), f"The anchor of case {n:02d}.")
            self.check_side_by_side(f"case {n}", holder, from_box=n >= 4)
        # Case 01: after a paragraph that holds only a page break, at the top of page 2, 12 pt
        # before.
        page, label_p, above, holder = holders[1]
        self.assertEqual((page, b14_pages(body)[paragraphs.index(holder)][0]), (1, 2))
        self.assertEqual([br.get(f"{W}type") for br in above.iter(f"{W}br")], ["page"])
        self.assertEqual(b14_text(above), "")
        self.assertEqual(spacing(holder).get("before"), "240")
        self.assertIn("12 pt before, at the top after a page break", b14_text(label_p))
        # Case 02: two paragraphs of the style, the second holding A and B.
        _, label_p, above, holder = holders[2]
        for p in (above, holder):
            self.assertEqual(p.find(f"{W}pPr/{W}pStyle").get(f"{W}val"), "Spaced")
            self.assertNotIn("before", spacing(p))
        self.assertIn("two paragraphs of a style, 12 pt before, contextual spacing",
                      b14_text(label_p))
        # Cases 03 to 06: the paragraph above, as its text and the label say.
        expected = {3: ({"after": "480"}, {"before": "120", "after": "960"},
                        "24 pt after", "with 6 pt before"),
                    4: ({"after": "40"}, {"after": "960"}, "2 pt after", "after 2 pt after"),
                    5: ({"line": "240", "lineRule": "exact"},
                        {"after": "960", "line": "240", "lineRule": "exact"},
                        "exact 12 pt", "exact 12 pt lines, after such a line"),
                    6: ({"after": "40", "line": "240", "lineRule": "exact"},
                        {"after": "960", "line": "240", "lineRule": "exact"},
                        "exact 12 pt, 2 pt after", "after one with 2 pt after")}
        for n, (above_spacing, holder_spacing, above_words, label_words) in expected.items():
            _, label_p, above, holder = holders[n]
            self.assertEqual(spacing(above), above_spacing, n)
            self.assertEqual(spacing(holder), holder_spacing, n)
            self.assertEqual(b14_text(above), f"Above case {n:02d}: {above_words}.")
            self.assertIn(label_words, b14_text(label_p))
            self.assertLess(carlito_width(b14_text(above)) + 6, 216)
        # The boxes: E-textbox-from-paragraph's, one line centred down, insets 7.2 pt across
        # and 0 down.
        for n in (4, 5, 6):
            body_pr = holders[n][3].find(f".//{WPS}bodyPr")
            self.assertEqual({k: body_pr.get(k) for k in ("anchor", "lIns", "tIns", "rIns",
                                                          "bIns")},
                             {"anchor": "ctr", "lIns": "91440", "tIns": "0", "rIns": "91440",
                              "bIns": "0"})
        self.assertIn("box centred down, 0 pt below its paragraph", b14_text(holders[4][1]))

    def test_anchor_paragraph_header_note(self):
        name = "E-anchor-paragraph-header-note"
        parts, body = self.parts(name), self.body(name)
        header = ElementTree.fromstring(parts["word/header1.xml"])
        first, second = header.findall(f"{W}p")
        self.assertEqual(list(first.iter(f"{WP}anchor")), [])
        self.assertEqual(second.find(f"{W}pPr/{W}spacing").get(f"{W}before"), "240")
        self.check_side_by_side("header", second)
        notes = {n.get(f"{W}id"): n.findall(f"{W}p") for n in ElementTree.fromstring(
            parts["word/footnotes.xml"]).findall(f"{W}footnote")}
        note_1, note_2 = notes["1"], notes["2"]
        self.assertEqual(len(note_1), 2)
        self.assertEqual(list(note_1[0].iter(f"{WP}anchor")), [])
        self.assertEqual(note_1[1].find(f"{W}pPr/{W}spacing").get(f"{W}before"), "240")
        self.check_side_by_side("note 1", note_1[1])
        self.assertEqual(len(note_2), 1)
        self.assertEqual(note_2[0].find(f"{W}pPr/{W}spacing").get(f"{W}before"), "240")
        self.check_side_by_side("note 2", note_2[0])
        labels = self.cases(name)
        refs = {n: [r.get(f"{W}id") for r in p.iter(f"{W}footnoteReference")]
                for n, (_, p) in labels.items()}
        self.assertEqual(refs, {1: [], 2: ["1"], 3: ["2"]})
        self.assertEqual([page for page, _ in labels.values()], [1, 1, 2])
        self.assertIn("the header's second paragraph, 12 pt before", b14_text(labels[1][1]))
        self.assertIn("footnote 1's second paragraph, 12 pt before", b14_text(labels[2][1]))
        self.assertIn("footnote 2's first paragraph, 12 pt before", b14_text(labels[3][1]))
        # The empty line of 48 pt at the top of each page ends below the header's pictures:
        # at most 36 pt down from the line of the header's second paragraph.
        sect = body.find(f"{W}sectPr")
        distance = int(sect.find(f"{W}pgMar").get(f"{W}header")) / 20
        h = carlito_line_height(11)
        pictures_end = distance + h + 12 + 36
        body_top = max(b14_geometry(sect)[4], distance + 2 * h + 12)
        for k, (page, p) in enumerate(b14_pages(body)):
            if k == 0 or p.find(f"{W}pPr/{W}pageBreakBefore") is not None:
                self.assertEqual(p.find(f"{W}pPr/{W}spacing").get(f"{W}line"), "960")
                self.assertEqual(b14_text(p), "")
        self.assertLess(pictures_end, body_top + 48)

    def test_vml_anchor_relative(self):
        name = "E-vml-anchor-relative"
        body = self.body(name)
        self.assertEqual([p for p in body.iter(f"{W}sectPr")], [body.find(f"{W}sectPr")])
        self.assert_wide_margins(name, body.find(f"{W}sectPr"))
        paragraphs = body.findall(f"{W}p")
        cases = self.cases(name)
        self.assertEqual([page for page, _ in cases.values()], [1, 1, 2, 3, 4, 5, 6, 7])
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            holder = label_p if n > 2 else paragraphs[paragraphs.index(label_p) + 1]
            (shape,) = holder.iter(f"{VML}shape")
            css = b14_css(shape)
            self.assertEqual((css["width"], css["height"], css["position"]),
                             ("48pt", "24pt", "absolute"))
            self.assertEqual(shape.find(f"{W10}wrap").get("type"), "none")
            across, down = (css["mso-position-horizontal-relative"],
                            css["mso-position-vertical-relative"])
            x, y = css["margin-left"], css["margin-top"]
            if n == 1:
                self.assertEqual((across, x, down, y), ("text", "36pt", "text", "18pt"))
                self.assertEqual(holder.find(f"{W}pPr/{W}ind").get(f"{W}left"), "1440")
                self.assertIn("36 pt from text across, 18 pt from text down, indented 72 pt",
                              label)
            elif n == 2:
                self.assertEqual((across, x, down, y), ("char", "12pt", "line", "18pt"))
                lines = b14_lines(holder)
                self.assertEqual(len(lines), 5)
                self.assertEqual([k for k, (_, d) in enumerate(lines, 1) if d], [3])
                self.assertIn("12 pt from char across, 18 pt from line down, line 3 of five",
                              label)
            else:
                self.assertEqual((x, y), ("12pt", "12pt"))
                areas = (f"{across} both ways" if across == down else f"{across} and {down}")
                parity = "odd" if page % 2 else "even"
                self.assertIn(f"12 pt from {areas}; page {page}, {parity}", label)
        # Every margin area of #400's item 1, across and down, in the order of the cases.
        areas = [(b14_css(next(p.iter(f"{VML}shape")))["mso-position-horizontal-relative"],
                  b14_css(next(p.iter(f"{VML}shape")))["mso-position-vertical-relative"])
                 for n, (page, p) in cases.items() if n > 2]
        self.assertEqual(areas, [("left-margin-area", "top-margin-area"),
                                 ("right-margin-area", "bottom-margin-area"),
                                 ("inner-margin-area", "inner-margin-area"),
                                 ("inner-margin-area", "inner-margin-area"),
                                 ("outer-margin-area", "outer-margin-area"),
                                 ("outer-margin-area", "outer-margin-area")])
        found = {(b14_css(next(p.iter(f"{VML}shape")))["mso-position-horizontal-relative"],
                  page % 2) for n, (page, p) in cases.items() if n > 2}
        for area in ("inner-margin-area", "outer-margin-area"):
            self.assertTrue({(area, 0), (area, 1)} <= found, area)
        self.assertTrue({"left-margin-area", "right-margin-area"} <= {a for a, _ in found})

    def test_vml_anchor_align(self):
        name = "E-vml-anchor-align"
        cases = self.check_paged(name, list(range(1, 9)))
        for n, (page, p, sect) in cases.items():
            self.assert_wide_margins(name, sect)
            label = b14_text(p)
            (shape,) = p.iter(f"{VML}shape")
            css = b14_css(shape)
            self.assertEqual((css["width"], css["height"]), ("96pt", "48pt"))
            self.assertEqual((css["mso-position-horizontal-relative"],
                              css["mso-position-vertical-relative"]), ("margin", "margin"))
            self.assertEqual((css["margin-left"], css["margin-top"]), ("36pt", "36pt"))
            across = css.get("mso-position-horizontal")
            down = css.get("mso-position-vertical")
            if n == 8:
                self.assertEqual((across, down, css["left"]), (None, None, "36pt"))
                self.assertIn("left and margin-left of 36 pt each, margin-top of 36 pt", label)
                continue
            self.assertNotIn("left", css)
            if across == "center":
                self.assertEqual(down, "center")
                self.assertIn("centred across and down", label)
            elif across in ("inside", "outside"):
                self.assertEqual(down, across)
                parity = "odd" if page % 2 else "even"
                self.assertIn(f"aligned {across} across and down against the margins; page "
                              f"{page}, {parity}", label)
            else:
                self.assertIn(f"aligned {across} and {down} against the margins", label)
        kinds = {(b14_css(next(p.iter(f"{VML}shape"))).get("mso-position-horizontal"),
                  page % 2) for page, p, _ in cases.values()}
        self.assertTrue({("inside", 0), ("inside", 1), ("outside", 0), ("outside", 1)} <= kinds)

    def test_vml_stack(self):
        name = "E-vml-stack"
        parts = self.parts(name)
        paragraphs = self.body(name).findall(f"{W}p")
        targets = {r.get("Id"): r.get("Target")
                   for r in ElementTree.fromstring(parts["word/_rels/document.xml.rels"])
                   if r.get("Type") == IMAGE}
        levels = {}
        for rel_id, target in targets.items():
            png = parts["word/" + target]
            at = png.index(b"IDAT")
            (size,) = struct.unpack(">I", png[at - 4:at])
            levels[rel_id] = zlib.decompress(png[at + 4:at + 4 + size])[1]
        cases = self.cases(name)
        self.assertEqual([page for page, _ in cases.values()], [1, 2, 3])
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            holder = paragraphs[paragraphs.index(label_p) + 1]
            shapes = list(holder.iter(f"{VML}shape"))
            self.assertEqual(len(shapes), 2)
            zs = [int(b14_css(s)["z-index"]) for s in shapes]
            shade = [levels[s.find(f"{VML}imagedata").get(f"{REL_ID}id")] for s in shapes]
            dark = shade.index(min(shade))
            self.assertLess(shade[dark], shade[1 - dark])
            if n == 2:
                self.assertEqual(dark, 1, "written second")
                self.assertEqual(sorted(zs), sorted(int(z) for z in re.findall(
                    r"-?\d{9}", b14_text(cases[1][1]))))
                self.assertIn("the same z-index values, the dark picture written second", label)
            else:
                self.assertEqual(dark, 0, "written first")
                self.assertIn(f"dark of z-index {zs[0]} written first", label)
                self.assertIn(f"light of {zs[1]}", label)
            self.assertEqual(all(z < 0 for z in zs), "behind the text" in label or n == 2)
            self.assertTrue(all(z > 0 for z in zs) or all(z < 0 for z in zs))
            # They overlap: the second's offsets 48 and 24 pt past the first's.
            offsets = sorted((float(b14_css(s)["margin-left"][:-2]),
                              float(b14_css(s)["margin-top"][:-2])) for s in shapes)
            self.assertEqual((offsets[1][0] - offsets[0][0], offsets[1][1] - offsets[0][1]),
                             (48, 24))
            self.assertEqual(len(b14_lines(holder)), 5)

    def test_vml_crop_rotate_and_its_picture(self):
        name = "E-vml-crop-rotate"
        parts, body = self.parts(name), self.body(name)
        paragraphs = body.findall(f"{W}p")
        crops = ("cropleft", "croptop", "cropright", "cropbottom")
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            spacer = paragraphs[paragraphs.index(label_p) + 1]
            holder = paragraphs[paragraphs.index(label_p) + 2]
            (shape,) = holder.iter(f"{VML}shape")
            css = b14_css(shape)
            data = shape.find(f"{VML}imagedata")
            written = {k: data.get(k) for k in crops if data.get(k) is not None}
            turned = {k: v for k, v in css.items() if k in ("rotation", "flip")}
            if n == 1:
                self.assertEqual((written, turned), ({}, {}))
            elif written:
                ((side, value),) = written.items()
                self.assertEqual(turned, {})
                self.assertIn(f'{side} "{value}"', label)
                fraction = int(value[:-1]) / 65536 if value.endswith("f") else float(value)
                self.assertAlmostEqual(abs(fraction), 0.1, places=4)
                self.assertEqual(fraction < 0, "negative" in label)
            else:
                ((key, value),) = turned.items()
                self.assertRegex(label.split(": ", 1)[1], rf"^{key}:{re.escape(value)}(,|$)")
                if key == "rotation":
                    degrees = (int(value[:-2]) / 65536 if value.endswith("fd") else int(value))
                    self.assertEqual(degrees, 90)
            # A picture turned by 90 degrees reaches (144 - 72) / 2 = 36 pt above and below
            # its frame: the empty line above and the space after leave room for it.
            width, height = float(css["width"][:-2]), float(css["height"][:-2])
            reach = (width - height) / 2
            self.assertEqual(reach, 36)
            self.assertLessEqual(reach, int(spacer.find(f"{W}pPr/{W}spacing").get(f"{W}line")) / 20)
            after = int(holder.find(f"{W}pPr/{W}spacing").get(f"{W}after")) / 20
            self.assertLessEqual(height + reach, carlito_line_height(11) + after)
            self.assertEqual((css["margin-left"], css["margin-top"]), ("144pt", "0pt"))
        # The picture: 200 x 100 px of 10 x 10 cells of 20 x 10 px, a chequerboard but for the
        # 2 x 2 cells of the top left corner, all dark: a tenth of the picture is one column or
        # row of cells.
        png = parts["word/media/image1.png"]
        width, height = struct.unpack(">II", png[16:24])
        self.assertEqual((width, height), (200, 100))
        at = png.index(b"IDAT")
        (size,) = struct.unpack(">I", png[at - 4:at])
        pixels = zlib.decompress(png[at + 4:at + 4 + size])
        rows = [pixels[r * (width + 1) + 1:(r + 1) * (width + 1)] for r in range(height)]
        for row in range(10):
            for column in range(10):
                block = {rows[row * 10 + y][column * 20 + x] for y in range(10) for x in range(20)}
                dark = (row < 2 and column < 2) or (row + column) % 2 == 0
                self.assertEqual(block, {0} if dark else {255}, (row, column))
        self.assertEqual(width / 10, 20)

    def test_vml_px_effects(self):
        name = "E-vml-px-effects"
        paragraphs = self.body(name).findall(f"{W}p")
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            holder = paragraphs[paragraphs.index(label_p) + 1]
            (shape,) = holder.iter(f"{VML}shape")
            css = b14_css(shape)
            self.assertNotIn("position", css, "inline")
            data = shape.find(f"{VML}imagedata")
            if n == 1:
                self.assertEqual((css["width"], css["height"]), ("96px", "48px"))
                # At 96 pixels to the inch, the size of case 02.
                self.assertEqual((96 * 72 / 96, 48 * 72 / 96), (72, 36))
            elif n == 2:
                self.assertEqual((css["width"], css["height"]), ("72pt", "36pt"))
            else:
                self.assertEqual((css["width"], css["height"]), ("144pt", "72pt"))
            washed = (data.get("gain"), data.get("blacklevel"))
            if "washed out" in label:
                self.assertEqual(washed, ("19661f", "22938f"))
                self.assertAlmostEqual(19661 / 65536, 0.3, places=4)
                self.assertAlmostEqual(22938 / 65536, 0.35, places=4)
            else:
                self.assertEqual(washed, (None, None))
            stroke = shape.find(f"{VML}stroke")
            if "an outline" in label:
                self.assertEqual(shape.get("stroked"), "t")
                self.assertEqual((stroke.get("weight"), stroke.get("color")), ("3pt", "black"))
            else:
                self.assertIsNone(stroke)
                self.assertIsNone(shape.get("stroked"))
            self.assertEqual(shape.get("type") is None, "without a type" in label, label)

    def test_textbox_vml_inline_shapes(self):
        name = "E-textbox-vml-inline-shapes"
        paragraphs = self.body(name).findall(f"{W}p")
        fonts = {"Calibri": CARLITO, "Times New Roman": LIBERATION_SERIF,
                 "Noto Sans": NOTO_TRUETYPE}
        kinds = []
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            holder = paragraphs[paragraphs.index(label_p) + 1]
            after = paragraphs[paragraphs.index(label_p) + 2]
            self.assertTrue(b14_text(after).startswith("The paragraph after"))
            self.assertIsNone(holder.find(f"{W}pPr/{W}spacing"), "0 pt before")
            (pict,) = holder.iter(f"{W}pict")
            (box,) = [e for e in pict if e.tag != f"{VML}shapetype"]
            # A label naming a v:rect or a v:roundrect holds that element; every other one a
            # v:shape of the text box type.
            kind = box.tag[len(VML):]
            named = re.findall(r"\ba (v:rect|v:roundrect)\b", label)
            self.assertEqual(kind, named[0][len("v:"):] if named else "shape", label)
            self.assertEqual(box.get("type"), "#_x0000_t202" if kind == "shape" else None, label)
            kinds.append(kind)
            css = b14_css(box)
            size = re.search(r"(\d+) x (\d+) pt", label)
            if size:
                self.assertEqual((css["width"], css["height"]),
                                 (f"{size.group(1)}pt", f"{size.group(2)}pt"), label)
            else:
                self.assertEqual((css["width"], css["height"]), ("216pt", "90pt"), label)
            self.assertEqual(box.get("strokeweight"), ".5pt")
            textbox = box.find(f"{VML}textbox")
            content = textbox.findall(f"{W}txbxContent/{W}p")
            if "mso-fit-shape-to-text" in label:
                self.assertEqual(textbox.get("style"), "mso-fit-shape-to-text:t")
                self.assertEqual(len(content), 3)
                self.assertIn("for three lines", label)
            else:
                self.assertIsNone(textbox.get("style"))
                self.assertEqual(len(content), 1)
            # The runs of the line, the box's run and the paragraph mark: the case's font and
            # size, as the label says.
            # Calibri 11 pt where the label names none, as the document's purpose says.
            match = re.search(r"the line in (Calibri|Times New Roman|Noto Sans) (\d+) pt", label)
            font, points = (match.group(1), int(match.group(2))) if match else ("Calibri", 11)
            self.assertEqual(match is None, n >= 7, label)
            properties = [r.find(f"{W}rPr") for r in holder.findall(f"{W}r")]
            properties.append(holder.find(f"{W}pPr/{W}rPr"))
            self.assertEqual(len(properties), 4)
            for r_pr in properties:
                self.assertEqual(r_pr.find(f"{W}sz").get(f"{W}val"), str(2 * points), label)
                named = r_pr.find(f"{W}rFonts")
                self.assertEqual(font, "Calibri" if named is None else named.get(f"{W}ascii"))
            # The text before and after the box shares its line.
            line = b14_text(holder)
            self.assertEqual(line, f"Case {n:02d}  after the box.")
            self.assertLess(carlito_width(line, points, fonts[font]) + float(css["width"][:-2])
                            + 12, rules.TEXT_W / 20, label)
        self.assertEqual(len(self.cases(name)), 9)
        self.assertEqual(kinds, ["shape"] * 7 + ["rect", "roundrect"])

    def test_hidden_drawings(self):
        name = "E-hidden-drawings"
        paragraphs = self.body(name).findall(f"{W}p")
        cases = self.cases(name)
        self.assertEqual(len(cases), 13)
        pages = []
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            holder = paragraphs[paragraphs.index(label_p) + 1]
            pages.append(page)
            if "VML" in label:
                (shape,) = holder.iter(f"{VML}shape")
                self.assertEqual(b14_css(shape)["visibility"], "hidden")
                self.assertEqual(shape.find(f"{W10}wrap").get("type"), "square")
                self.assertIn("visibility:hidden, wrapped square", label)
                continue
            inline = list(holder.iter(f"{WP}inline"))
            floating = list(holder.iter(f"{WP}anchor"))
            (drawing,) = inline + floating
            self.assertEqual(bool(inline), "inline" in label, label)
            self.assertEqual(bool(floating), "floating" in label, label)
            hidden = drawing.find(f"{WP}docPr").get("hidden")
            self.assertEqual(hidden, "1" if "docPr hidden" in label else None, label)
            # wp:anchor's own hidden attribute, which MS-OI29500 2.1.1350 a says Word does not
            # support, only in the case that says so, and never with docPr's.
            anchor_hidden = drawing.get("hidden") if floating else None
            self.assertEqual(anchor_hidden, "1" if "hidden on wp:anchor" in label else None,
                             label)
            self.assertFalse(hidden and anchor_hidden, label)
            self.assertEqual("visible" in label, hidden is None and anchor_hidden is None, label)
            text_box = drawing.find(f".//{WPS}txbx") is not None
            shape = drawing.find(f".//{WPS}wsp") is not None
            picture = drawing.find(f".//{PIC}pic") is not None
            self.assertEqual((picture, text_box, shape and not text_box),
                             ("picture" in label, "text box" in label,
                              "shape without text" in label), label)
            if floating:
                facts = b14_anchor(drawing)
                self.assertEqual(facts["wrap"], "wrapSquare" if "wrapped square" in label
                                 else "wrapNone", label)
                self.assertTrue("wrapped square" in label or "not wrapped" in label, label)
                self.assertEqual((facts["across"], facts["down"], facts["size"]),
                                 (("margin", 0), ("paragraph", 0), (144, 72)))
                self.assertGreater(carlito_width(b14_text(holder)), 4 * rules.TEXT_W / 20,
                                   "text to wrap")
            else:
                self.assertEqual(int(drawing.find(f"{WP}extent").get("cx")) / EMU_PT, 72)
                self.assertTrue(b14_text(holder).endswith(" after it."))
        # The inline cases on page 1, then two floating cases to a page.
        self.assertEqual(pages, [1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6])


ROOT = Path(__file__).resolve().parents[2]
LIBERATION_MONO = ROOT / "tests/fonts/liberation/LiberationMono-Regular.ttf"
REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/"
R_ID = "{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id"
A = "{http://schemas.openxmlformats.org/drawingml/2006/main}"


def sfnt_tables(data):
    """The tables of a TrueType font by tag."""
    (count,) = struct.unpack(">H", data[4:6])
    tables = {}
    for i in range(count):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        tables[tag] = data[offset : offset + length]
    return tables


def font_glyphs(data, text):
    """The glyph of each character of text in the font's (3, 1) cmap of format 4, 0 for a
    character it does not map."""
    cmap = sfnt_tables(data)[b"cmap"]
    (subtables,) = struct.unpack(">H", cmap[2:4])
    for i in range(subtables):
        platform, encoding, offset = struct.unpack(">HHI", cmap[4 + 8 * i : 12 + 8 * i])
        if (platform, encoding) == (3, 1):
            sub = cmap[offset:]
    assert struct.unpack(">H", sub[0:2]) == (4,)
    segments = struct.unpack(">H", sub[6:8])[0] // 2
    ends = struct.unpack(f">{segments}H", sub[14 : 14 + 2 * segments])
    at = 16 + 2 * segments
    starts = struct.unpack(f">{segments}H", sub[at : at + 2 * segments])
    deltas = struct.unpack(f">{segments}h", sub[at + 2 * segments : at + 4 * segments])
    ranges_at = at + 4 * segments
    ranges = struct.unpack(f">{segments}H", sub[ranges_at : ranges_at + 2 * segments])
    glyphs = []
    for character in text:
        code, glyph = ord(character), 0
        for k in range(segments):
            if starts[k] <= code <= ends[k]:
                if ranges[k] == 0:
                    glyph = (code + deltas[k]) & 0xFFFF
                else:
                    place = ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k])
                    (found,) = struct.unpack(">H", sub[place : place + 2])
                    glyph = (found + deltas[k]) & 0xFFFF if found else 0
                break
        glyphs.append(glyph)
    return glyphs


class EmbeddedFontDocument(unittest.TestCase):
    """E-embedded-font (#145): text in a font the document embeds, as ECMA-376 Part 1, §17.8
    has a document embed one; the font is an OFL test font of tests/fonts, named with its
    SHA-256 in THIRD-PARTY-NOTICES.md."""

    SHA256 = "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1"
    FONT = "Liberation Mono"

    def setUp(self):
        self.doc = next(doc for doc in DOCUMENTS if doc.name == "E-embedded-font")
        self.parts = dict(rules.parts(self.doc))
        self.font = LIBERATION_MONO.read_bytes()

    def texts(self, element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    def test_the_font_part_is_the_test_font_obfuscated_with_its_key(self):
        (entry,) = ElementTree.fromstring(self.parts["word/fontTable.xml"])
        self.assertEqual(entry.get(f"{W}name"), self.FONT)
        (embed,) = entry
        self.assertEqual(embed.tag, f"{W}embedRegular")
        key = embed.get(f"{W}fontKey")
        # ST_Guid: upper-case hexadecimal digits in braces.
        self.assertRegex(key, r"^\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}$")
        # §17.8.1: the key is the GUID's bytes with its pairs of digits in reverse order, and
        # the first 32 bytes of the font are XORed with it twice over.
        k = uuid.UUID(key).bytes[::-1]
        data = self.parts["word/fonts/font1.odttf"]
        plain = bytes(b ^ k[i % 16] for i, b in enumerate(data[:32])) + data[32:]
        self.assertEqual(plain, self.font)
        self.assertEqual(hashlib.sha256(plain).hexdigest(), self.SHA256)
        self.assertTrue(all(a != b for a, b in zip(data[:32], self.font[:32])))
        self.assertEqual(data[32:], self.font[32:])
        # The committed document holds these bytes.
        committed = dict(rules.stored_parts(rules.OUT_DIR / "E-embedded-font.docx"))
        self.assertEqual(committed["word/fonts/font1.odttf"], data)

    def test_the_font_is_a_truetype_face_of_that_name_that_may_be_embedded(self):
        self.assertEqual(self.font[:4], b"\x00\x01\x00\x00")
        tables = sfnt_tables(self.font)
        # OS/2 fsType 0: installable embedding, so Word may load the font and embed it again.
        self.assertEqual(struct.unpack(">H", tables[b"OS/2"][8:10]), (0,))
        name = tables[b"name"]
        count, start = struct.unpack(">HH", name[2:6])
        names = {}
        for i in range(count):
            platform, encoding, language, nid, length, offset = struct.unpack(
                ">HHHHHH", name[6 + 12 * i : 18 + 12 * i])
            if (platform, encoding, language) == (3, 1, 0x409):
                names[nid] = name[start + offset : start + offset + length].decode("utf-16-be")
        # The family the text names, and the Regular face embedRegular says it is.
        self.assertEqual((names[1], names[2]), (self.FONT, "Regular"))

    def test_the_notices_and_sources_name_the_font_its_hash_and_its_license(self):
        notices = re.sub(r"\s+", " ", (ROOT / "THIRD-PARTY-NOTICES.md").read_text("utf-8"))
        start = notices.index("### Liberation Sans, Serif and Mono")
        section = notices[start : notices.index(" ### ", start)]
        self.assertIn(f"`tests/fonts/liberation/LiberationMono-Regular.ttf` (SHA-256 "
                      f"`{self.SHA256}`)", section)
        self.assertIn("License: SIL Open Font License 1.1", section)
        committed = next(line for line in rules.SOURCES.read_text("utf-8").splitlines()
                         if line.startswith("| word-rules/E-embedded-font.docx |"))
        for row in (committed, rules.sources_row(self.doc)):
            self.assertEqual(
                row.split(" | ")[2],
                "BUSL-1.1 (this repository), but the font it embeds, Liberation Mono Regular "
                f"(tests/fonts/liberation/LiberationMono-Regular.ttf, SHA-256 {self.SHA256}): "
                "SIL Open Font License 1.1")

    def test_parts_relationships_and_content_types_hold_together(self):
        types = ElementTree.fromstring(self.parts["[Content_Types].xml"])
        defaults = {e.get("Extension"): e.get("ContentType") for e in types.iter(f"{CT}Default")}
        overrides = {e.get("PartName") for e in types.iter(f"{CT}Override")}
        self.assertEqual(defaults["odttf"],
                         "application/vnd.openxmlformats-officedocument.obfuscatedFont")
        self.assertNotIn("/word/fonts/font1.odttf", overrides)
        document_rels = ElementTree.fromstring(self.parts["word/_rels/document.xml.rels"])
        (table,) = [r for r in document_rels if r.get("Type") == REL + "fontTable"]
        self.assertEqual(table.get("Target"), "fontTable.xml")
        (font_rel,) = ElementTree.fromstring(self.parts["word/_rels/fontTable.xml.rels"])
        self.assertEqual(font_rel.get("Type"), REL + "font")
        self.assertEqual(font_rel.get("Target"), "fonts/font1.odttf")
        self.assertNotIn("TargetMode", font_rel.attrib)
        (entry,) = ElementTree.fromstring(self.parts["word/fontTable.xml"])
        self.assertEqual(entry[0].get(R_ID), font_rel.get("Id"))
        # The one font part, which nothing but the font table names.
        self.assertEqual([n for n in self.parts if n.startswith("word/fonts/")],
                         ["word/fonts/font1.odttf"])
        for name, data in self.parts.items():
            if name.endswith(".rels") and name != "word/_rels/fontTable.xml.rels":
                self.assertNotIn(b"/font\"", data, name)
        # No other document embeds a font.
        for doc in DOCUMENTS:
            if doc.name != self.doc.name:
                names = [n for n, _ in rules.parts(doc)]
                self.assertFalse([n for n in names if "fonts/" in n or n.endswith(".odttf")],
                                 doc.name)

    def test_settings_embed_the_whole_font(self):
        settings = ElementTree.fromstring(self.parts["word/settings.xml"])
        tags = [child.tag.replace(W, "") for child in settings]
        self.assertIn("embedTrueTypeFonts", tags)
        self.assertEqual(settings.find(f"{W}embedTrueTypeFonts").attrib, {})
        # Without w:saveSubsetFonts Word embeds each font whole when it saves the document
        # again; without w:embedSystemFonts it leaves the fonts of Windows out.
        self.assertNotIn("saveSubsetFonts", tags)
        self.assertNotIn("embedSystemFonts", tags)
        mode = settings.find(f"{W}compat/{W}compatSetting[@{W}name='compatibilityMode']")
        self.assertEqual(mode.get(f"{W}val"), "15")

    def test_every_font_of_the_document_is_the_embedded_one(self):
        # Every run, the defaults, styles and theme in the one font, so that Word has no
        # other font to embed when it saves its copy.
        slots = {f"{W}{slot}" for slot in ("ascii", "hAnsi", "eastAsia", "cs")}
        for name in ("word/document.xml", "word/styles.xml"):
            root = ElementTree.fromstring(self.parts[name])
            for fonts in root.iter(f"{W}rFonts"):
                self.assertEqual(fonts.attrib, {slot: self.FONT for slot in slots}, name)
        body = ElementTree.fromstring(self.parts["word/document.xml"]).find(f"{W}body")
        for r in body.iter(f"{W}r"):
            self.assertIsNotNone(r.find(f"{W}rPr/{W}rFonts"), self.texts(r))
        defaults = ElementTree.fromstring(self.parts["word/styles.xml"]).find(
            f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}rFonts")
        self.assertEqual(defaults.get(f"{W}ascii"), self.FONT)
        theme = ElementTree.fromstring(self.parts["word/theme/theme1.xml"])
        for kind in ("major", "minor"):
            collection = theme.find(f"{A}themeElements/{A}fontScheme/{A}{kind}Font")
            self.assertEqual([(e.tag.replace(A, ""), e.get("typeface")) for e in collection],
                             [("latin", self.FONT), ("ea", ""), ("cs", self.FONT)])
        self.assertEqual([e.get(f"{W}name") for e in
                          ElementTree.fromstring(self.parts["word/fontTable.xml"])], [self.FONT])

    def test_cases_have_the_markup_their_labels_name(self):
        body = ElementTree.fromstring(self.parts["word/document.xml"]).find(f"{W}body")
        paragraphs = body.findall(f"{W}p")
        texts = [self.texts(p) for p in paragraphs]
        labels = [n for n, value in enumerate(texts) if value.startswith("Case ")]
        self.assertEqual([texts[n][:8] for n in labels],
                         ["Case 01:", "Case 02:", "Case 03:", "Case 04:"])
        self.assertEqual(texts[-1], "End of the document.")
        # The font's advance is the same for every character used, 1229 of 2048 units, as
        # the wrapping paragraph says.
        tables = sfnt_tables(self.font)
        self.assertEqual(struct.unpack(">H", tables[b"head"][18:20]), (2048,))
        every = "".join(texts)
        glyphs = font_glyphs(self.font, every)
        unmapped = sorted({c for c, g in zip(every, glyphs) if g == 0})
        self.assertEqual(unmapped, [])
        advance = {struct.unpack(">H", tables[b"hmtx"][4 * g : 4 * g + 2])[0]
                   for g in set(glyphs)}
        self.assertEqual(advance, {1229})
        width = rules.TEXT_W / 20

        def size(run):
            return int(run.find(f"{W}rPr/{W}sz").get(f"{W}val")) / 2

        for n in labels:
            label = paragraphs[n]
            self.assertIsNotNone(label.find(f"{W}pPr/{W}keepNext"), texts[n])
            (r,) = label.findall(f"{W}r")
            # One line: its characters, each 1229/2048 of 11 pt, fit the text's width.
            self.assertEqual(size(r), 11)
            self.assertLess(len(texts[n]) * 1229 / 2048 * 11, width - 6, texts[n])

        def sample(n):
            (r,) = paragraphs[n + 1].findall(f"{W}r")
            values = [t.text for t in r.findall(f"{W}t")]
            return paragraphs[n + 1], r, values

        for n, (pt, fill) in zip(labels[:2], ((11, "D9D9D9"), (12, "BFBFBF"))):
            self.assertIn(f"{pt} pt, single spacing, ten lines, shaded", texts[n])
            p, r, values = sample(n)
            self.assertEqual(size(r), pt)
            self.assertEqual(len(r.findall(f"{W}br")), 9)
            self.assertEqual(values, [f"{self.FONT} {pt} pt, line {k:02d}: Hamburgefonts gjpqy"
                                      for k in range(1, 11)])
            self.assertEqual(p.find(f"{W}pPr/{W}shd").get(f"{W}fill"), fill)
            self.assertIsNone(p.find(f"{W}pPr/{W}spacing"))
            for value in values:
                self.assertLess(len(value) * 1229 / 2048 * pt, width, value)
        n = labels[2]
        self.assertIn("11 pt, a paragraph that wraps", texts[n])
        p, r, values = sample(n)
        self.assertEqual(size(r), 11)
        self.assertEqual(r.findall(f"{W}br"), [])
        # Longer than two lines of the text's width.
        self.assertGreater(len(values[0]) * 1229 / 2048 * 11, 2 * width)
        n = labels[3]
        self.assertIn("11 pt, a Cyrillic line and a Greek line", texts[n])
        p, r, values = sample(n)
        self.assertEqual(size(r), 11)
        self.assertEqual(len(values), 2)
        for value, script in zip(values, ("CYRILLIC", "GREEK")):
            letters = [c for c in value if unicodedata.category(c).startswith("L")]
            self.assertGreater(len(letters), 20)
            self.assertTrue(all(unicodedata.name(c).startswith(script) for c in letters), value)
            self.assertLess(len(value) * 1229 / 2048 * 11, width, value)
        # Nothing breaks the page: the cases share the first page.
        self.assertEqual([b for b in body.iter(f"{W}br") if b.get(f"{W}type")], [])
        self.assertEqual(list(body.iter(f"{W}pageBreakBefore")), [])


class BatchFourteen(unittest.TestCase):
    """Helpers of the batch 14 tests of part C: lists, styles and unusual values."""

    @classmethod
    def setUpClass(cls):
        cls.docs = {doc.name: doc for doc in DOCUMENTS}

    def parts(self, name):
        return dict(rules.parts(self.docs[name]))

    def xml(self, name, part_name):
        return ElementTree.fromstring(self.parts(name)[part_name])

    def body(self, name):
        return self.xml(name, "word/document.xml").find(f"{W}body")

    @staticmethod
    def texts(element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    @staticmethod
    def val(element, path):
        found = element.find(path)
        return None if found is None else found.get(f"{W}val")

    def styles(self, name):
        """Every w:style of the document, in order."""
        return list(self.xml(name, "word/styles.xml").iter(f"{W}style"))

    def style(self, name, style_id):
        (found,) = [s for s in self.styles(name) if s.get(f"{W}styleId") == style_id]
        return found

    def numbering(self, name):
        """{numId: {ilvl: w:lvl}} of the document's list instances."""
        root = self.xml(name, "word/numbering.xml")
        abstracts = {a.get(f"{W}abstractNumId"): {int(lvl.get(f"{W}ilvl")): lvl
                                                  for lvl in a.iter(f"{W}lvl")}
                     for a in root.iter(f"{W}abstractNum")}
        return {int(n.get(f"{W}numId")): abstracts[self.val(n, f"{W}abstractNumId")]
                for n in root.iter(f"{W}num")}

    def items(self, name, root=None):
        """(text, numId, ilvl, w:p) of every paragraph with a list of its own."""
        root = self.body(name) if root is None else root
        found = []
        for p in root.iter(f"{W}p"):
            num_pr = p.find(f"{W}pPr/{W}numPr")
            if num_pr is not None:
                found.append((self.texts(p), int(self.val(num_pr, f"{W}numId")),
                              int(self.val(num_pr, f"{W}ilvl")), p))
        return found

    def settings(self, name):
        return self.xml(name, "word/settings.xml")

    def compat_values(self, name):
        return {s.get(f"{W}name"): s.get(f"{W}val")
                for s in self.settings(name).iter(f"{W}compatSetting")}

    @staticmethod
    def wrapped_lines(text_, width, size=11):
        """The lines of text_ broken first fit at its spaces in Carlito at size points, in a
        column width points wide: a lower bound on Word's count, which keeps a space at a
        line's end out of its width."""
        lines_, line = [], ""
        for word in text_.split(" "):
            trial = f"{line} {word}" if line else word
            if line and carlito_width(trial, size) > width:
                lines_.append(line)
                line = word
            else:
                line = trial
        return lines_ + [line]


class BatchFourteenLists(BatchFourteen):
    def test_list_header_numbers_one_instance_in_the_header_and_the_body(self):
        name = "E-list-header"
        instances = self.numbering(name)
        self.assertEqual(list(instances), [1])
        self.assertEqual((self.val(instances[1][0], f"{W}numFmt"),
                          self.val(instances[1][0], f"{W}lvlText")), ("decimal", "%1."))
        body = self.body(name)
        (reference,) = body.iter(f"{W}headerReference")
        self.assertEqual(reference.get(f"{W}type"), "default")
        self.assertEqual(len(list(body.iter(f"{W}sectPr"))), 1, "one section for both pages")
        rels = self.xml(name, "word/_rels/document.xml.rels")
        target = {r.get("Id"): r.get("Target") for r in rels}[reference.get(R_ID)]
        header = self.xml(name, f"word/{target}")
        header_items = self.items(name, header)
        self.assertEqual(len(header_items), 2)
        self.assertEqual(len(header.findall(f"{W}p")), 2, "nothing else in the header")
        for (text, num_id, ilvl, _), which in zip(header_items, ("first", "second")):
            self.assertEqual((num_id, ilvl), (1, 0))
            self.assertIn(f"the {which} of two (num 1, level 0)", text)
        body_items = self.items(name)
        self.assertEqual(len(body_items), 3)
        label = self.texts(body.find(f"{W}p"))
        self.assertIn("three items of num 1", label)
        self.assertIn("two on page 1 and one on page 2", label)
        self.assertIn("two items of the same num 1", label)
        for (text, num_id, ilvl, p), (which, page) in zip(
                body_items, (("first", 1), ("second", 1), ("third", 2))):
            self.assertEqual((num_id, ilvl), (1, 0))
            self.assertIn(f"the {which} of three, on page {page}", text)
            self.assertEqual(p.find(f"{W}pPr/{W}pageBreakBefore") is not None, page == 2, text)
        self.assertEqual(len(list(body.iter(f"{W}br"))), 0, "the only page break is case 3's")

    def check_sequence(self, label, earlier):
        """The claims a label makes about the items of its list before it, (ilvl, ...)."""
        if "its first item" in label:
            self.assertEqual(earlier, [], label)
        match = re.search(r"none at levels? ([\d and]+)", label)
        if match:
            for ilvl in map(int, re.findall(r"\d", match.group(1))):
                self.assertNotIn(ilvl, earlier, label)
        match = re.search(r"after (?:the item|items) at levels? ([\d and]+)", label)
        if match:
            levels = list(map(int, re.findall(r"\d", match.group(1))))
            self.assertEqual(earlier[-len(levels):], levels, label)

    def test_list_own_level_items_are_where_their_labels_say(self):
        name = "E-list-own-level"
        instances = self.numbering(name)
        self.assertEqual(sorted(instances), [1, 2])
        self.assertIsNot(instances[1], instances[2], "two definitions")
        shown = {0: ("decimal", "%1.", "1."), 1: ("upperLetter", "%2.", "A."),
                 2: ("lowerLetter", "%3)", "a)")}
        for levels in instances.values():
            for ilvl, (fmt, template, _) in shown.items():
                lvl = levels[ilvl]
                self.assertEqual((self.val(lvl, f"{W}numFmt"), self.val(lvl, f"{W}lvlText")),
                                 (fmt, template))
                # Each level shows only its own number.
                self.assertEqual(re.findall(r"%(\d)", template), [str(ilvl + 1)])
        items = self.items(name)
        self.assertEqual(len(items), 7)
        before = {1: [], 2: []}
        for n, (label, num_id, ilvl, _) in enumerate(items, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: list {'AB'[num_id - 1]}, "
                                             f"level {ilvl}, "), label)
            self.check_sequence(label, before[num_id])
            before[num_id].append(ilvl)
        self.assertEqual(before, {1: [2, 1, 0, 1], 2: [2, 0, 1]})
        self.assertIn("(1., A. and a))", self.docs[name].purpose)

    def test_long_templates_have_the_length_their_labels_name(self):
        for name, length in (("E-list-long-template", 300), ("E-list-long-template-600", 600)):
            (levels,) = self.numbering(name).values()
            template = self.val(levels[0], f"{W}lvlText")
            self.assertEqual(len(template), length, name)
            self.assertGreater(length, 256, "longer than the layout's cut")
            self.assertTrue(template.startswith("%1. "), name)
            self.assertEqual(template.count("%"), 1, "no other placeholder")
            # Every block of ten ends in the count of characters up to its end.
            for end in range(10, length + 1, 10):
                self.assertEqual(template[end - 4:end], f"{end:04d}", f"{name} at {end}")
            self.assertIn(f"w:lvlText has {length} characters", self.items(name)[0][0])
            self.assertIn(f"w:lvlText has {length} characters", self.docs[name].purpose)

    def test_template_controls_hold_the_characters_their_labels_name(self):
        name = "E-list-template-controls"
        instances = self.numbering(name)
        items = self.items(name)
        self.assertEqual(len(items), 7)
        self.assertEqual(len({id(levels) for levels in instances.values()}), 7, "a list each")
        raw = self.parts(name)["word/numbering.xml"].decode()
        for text_ in re.findall(r'<w:lvlText w:val="([^"]*)"', raw):
            # A literal tab or line feed would be read as a space (XML 1.0 §3.3.3).
            self.assertNotRegex(text_, "[\t\n\r]")
        names = {"U+0009, a tab": None, "U+000A, a line feed": None,
                 "U+2028, the line separator": "LINE SEPARATOR",
                 "U+2029, the paragraph separator": "PARAGRAPH SEPARATOR"}
        seen = []
        for n, (label, num_id, ilvl, _) in enumerate(items, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: the label [%1] with "), label)
            template = self.val(instances[num_id][0], f"{W}lvlText")
            self.assertTrue(template.startswith("[%1") and template.endswith("]"), template)
            middle = template[3:-1]
            said = next((k for k in names if k in label), None)
            if said is not None:
                (character,) = middle
                code = int(said[2:6], 16)
                self.assertEqual(ord(character), code, label)
                if names[said] is None:
                    self.assertEqual(unicodedata.category(character), "Cc", label)
                else:
                    self.assertEqual(unicodedata.name(character), names[said], label)
                seen.append(code)
            elif "U+000B" in label:
                self.assertIn("_x000B_", label)
                self.assertEqual(middle, "_x000B_")
                self.assertEqual(int(middle[2:6], 16), 0x0B)
                seen.append(0x0B)
            elif "U+007F" in label:
                self.assertEqual(middle, "\x7f")
                self.assertEqual(unicodedata.category(middle), "Cc")
                seen.append(0x7F)
            else:
                self.assertIn("no other character", label)
                self.assertEqual(middle, "")
        self.assertEqual(seen, [0x09, 0x0A, 0x0B, 0x2028, 0x2029, 0x7F])
        purpose = self.docs[name].purpose
        for said in ("a tab", "a line feed", "U+000B (as _x000B_)", "U+2028", "U+2029",
                     "U+007F"):
            self.assertIn(said, purpose)

    def test_deeper_template_items_are_where_their_labels_say(self):
        name = "E-list-template-deeper"
        instances = self.numbering(name)
        items = self.items(name)
        self.assertEqual(len(items), 5)
        before = {1: [], 2: []}
        for n, (label, num_id, ilvl, _) in enumerate(items, 1):
            template = self.val(instances[num_id][ilvl], f"{W}lvlText")
            self.assertTrue(label.startswith(f"Case {n:02d}: list {'AB'[num_id - 1]}, level "
                                             f"{ilvl} ({template})"), label)
            if "with no item at level 0 before it" in label:
                self.assertNotIn(0, before[num_id], label)
            if label.endswith("after it"):
                self.assertEqual(len(before[num_id]), 1, label)
            if "after the item at level 0" in label:
                self.assertEqual(before[num_id][-1], 0, label)
            before[num_id].append(ilvl)
        # List A's level 1 shows level 0 and the deeper level 2; list B's only 0 and 1.
        shown = {num_id: [int(d) for d in re.findall(r"%(\d)", self.val(
            levels[1], f"{W}lvlText"))] for num_id, levels in instances.items()}
        self.assertEqual(shown, {1: [1, 3], 2: [1, 2]})
        self.assertIn(2, instances[1], "list A has the level its template shows")
        formats = [self.val(instances[1][k], f"{W}numFmt") for k in range(3)]
        self.assertEqual(len(set(formats)), 3, "each level counts in a format of its own")

    def test_label_mark_style_cases_have_the_style_their_labels_name(self):
        name = "E-list-label-mark-style"
        instances = self.numbering(name)
        properties = {
            "colour FF0000": [("color", {f"{W}val": "FF0000"})],
            "bold": [("b", {}), ("bCs", {})], "italic": [("i", {}), ("iCs", {})],
            "capitals": [("caps", {})], "struck through": [("strike", {})],
            "w:rFonts w:ascii Times New Roman": [("rFonts", {f"{W}ascii": "Times New Roman"})],
            "single underline": [("u", {f"{W}val": "single"})],
        }
        items = self.items(name)
        self.assertEqual(len(items), 9)
        self.assertEqual(len({num_id for _, num_id, _, _ in items}), 9, "a list each")
        for n, (label, num_id, ilvl, p) in enumerate(items, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            mark = p.find(f"{W}pPr/{W}rPr")
            mark_style = self.val(p, f"{W}pPr/{W}rPr/{W}rStyle")
            match = re.search(r"mark style (\w+)(?: \(([^)]+)\))?", label)
            if match:
                self.assertEqual(mark_style, match.group(1), label)
                style_ = self.style(name, mark_style)
                self.assertEqual(style_.get(f"{W}type"), "character")
                said = match.group(2) or "colour FF0000"
                self.assertEqual(said == "colour FF0000", mark_style == "MarkRed", label)
                self.assertEqual([(c.tag, dict(c.attrib)) for c in style_.find(f"{W}rPr")],
                                 [(f"{W}{tag}", attributes) for tag, attributes in
                                  properties[said]], label)
            else:
                self.assertIn("no mark style", label)
                self.assertIsNone(mark_style, label)
            fmt = self.val(instances[num_id][0], f"{W}numFmt")
            self.assertEqual(fmt, "lowerLetter" if "capitals" in label else "decimal", label)
            direct = [c for c in (mark if mark is not None else []) if c.tag != f"{W}rStyle"]
            if "a double underline on the mark" in label:
                self.assertEqual([(c.tag, c.get(f"{W}val")) for c in direct],
                                 [(f"{W}u", "double")])
            else:
                self.assertEqual(direct, [], label)
            p_style = self.val(p, f"{W}pPr/{W}pStyle")
            if "paragraph style ParaUnderline (single underline)" in label:
                self.assertEqual(p_style, "ParaUnderline")
                style_ = self.style(name, "ParaUnderline")
                self.assertEqual(self.val(style_, f"{W}basedOn"), "Normal")
                (only,) = style_.find(f"{W}rPr")
                self.assertEqual((only.tag, only.get(f"{W}val")), (f"{W}u", "single"))
            else:
                self.assertIsNone(p_style, label)
        self.assertNotIn(b"highlight", self.parts(name)["word/styles.xml"])

    def test_label_mark_highlight_cases_have_the_highlight_their_labels_name(self):
        name = "E-list-label-mark-highlight"
        style_ = self.style(name, "MarkHighlight")
        self.assertEqual(style_.get(f"{W}type"), "character")
        (only,) = style_.find(f"{W}rPr")
        self.assertEqual((only.tag, only.get(f"{W}val")), (f"{W}highlight", "yellow"))
        items = self.items(name)
        self.assertEqual(len(items), 2)
        (first,) = items[0][3].find(f"{W}pPr/{W}rPr")
        self.assertIn("mark style MarkHighlight (highlight yellow)", items[0][0])
        self.assertEqual((first.tag, first.get(f"{W}val")), (f"{W}rStyle", "MarkHighlight"))
        (second,) = items[1][3].find(f"{W}pPr/{W}rPr")
        self.assertIn("a highlight yellow on the mark itself", items[1][0])
        self.assertEqual((second.tag, second.get(f"{W}val")), (f"{W}highlight", "yellow"))

    def test_high_levels_are_the_ones_their_labels_name(self):
        name = "E-value-ilvl-high"
        (levels,) = self.numbering(name).values()
        self.assertEqual(sorted(levels), list(range(9)), "nine levels")
        for ilvl, lvl in levels.items():
            # Each label names its level: L<level>-<number>.
            self.assertEqual(self.val(lvl, f"{W}lvlText"), f"L{ilvl}-%{ilvl + 1}")
        items = self.items(name)
        self.assertEqual([ilvl for _, _, ilvl, _ in items], [0, 9, 12, 8, 0])
        for n, (label, _, ilvl, _) in enumerate(items, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            if "w:ilvl of" in label:
                self.assertIn(f"a direct w:ilvl of {ilvl}", label)
                self.assertGreater(ilvl, max(levels))
            else:
                self.assertIn(f"level {ilvl}", label)
                self.assertIn(ilvl, levels)
        self.assertIn("past the last of the nine levels", items[1][0])


class BatchFourteenParagraphs(BatchFourteen):
    def case_paragraphs(self, name):
        return [p for p in self.body(name).findall(f"{W}p")
                if self.texts(p).startswith("Case ")]

    def test_paragraph_units_normal_cases_have_the_sizes_their_labels_name(self):
        name = "E-paragraph-units-normal"
        styles = self.xml(name, "word/styles.xml")
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        self.assertEqual(self.val(defaults, f"{W}sz"), "22", "document defaults of 11 pt")
        normal = self.style(name, "Normal")
        self.assertEqual([c.tag for c in normal.find(f"{W}rPr")], [f"{W}sz", f"{W}szCs"])
        self.assertEqual(self.val(normal, f"{W}rPr/{W}sz"), "32", "Normal 16 pt")
        self.assertIsNone(normal.find(f"{W}pPr"))
        paragraphs = self.body(name).findall(f"{W}p")
        self.assertEqual(len(paragraphs), 10)
        previous = None
        for n, (label_p, p) in enumerate(zip(paragraphs[::2], paragraphs[1::2]), 1):
            # The label is a paragraph of its own, in Normal, above the case.
            label = self.texts(label_p)
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            self.assertIsNone(label_p.find(f"{W}pPr"), label)
            self.assertIsNone(label_p.find(f"{W}r/{W}rPr"), label)
            ind = p.find(f"{W}pPr/{W}ind")
            self.assertEqual(dict(ind.attrib), {f"{W}leftChars": "200"}, label)
            self.assertIn("leftChars 200", label)
            self.assertEqual(p.find(f"{W}pPr/{W}shd").get(f"{W}fill"), rules.GREY)
            (sample_run,) = p.findall(f"{W}r")
            sample = self.texts(sample_run)
            sizes = []
            for props in (sample_run.find(f"{W}rPr"), p.find(f"{W}pPr/{W}rPr")):
                sized = props is not None and props.find(f"{W}sz") is not None
                sizes.append((int(self.val(props, f"{W}sz")) / 2,
                              int(self.val(props, f"{W}szCs")) / 2) if sized else None)
            self.assertEqual(len(set(sizes)), 1, "run and mark alike")
            fonts = sample_run.find(f"{W}rPr/{W}rFonts")
            match = re.search(r"w:sz (\d+) pt and w:szCs (\d+) pt", label)
            if "no other size" in label:
                self.assertEqual(sizes[0], None)
            elif "the same sizes" in label:
                self.assertEqual(sizes[0], previous, label)
            else:
                self.assertEqual(sizes[0], (float(match.group(1)), float(match.group(2))))
                self.assertNotEqual(*sizes[0])
            if "East Asian text" in label:
                self.assertTrue(all(unicodedata.east_asian_width(c) in "WF" for c in sample),
                                sample)
                self.assertTrue(any(unicodedata.name(c).startswith("CJK UNIFIED") for c in sample))
                self.assertIn("East Asian text in SimSun", label)
                self.assertEqual(dict(fonts.attrib), {f"{W}eastAsia": "SimSun"})
            else:
                self.assertTrue(sample.isascii(), label)
                self.assertIsNone(fonts, label)
            previous = sizes[0]

    def test_paragraph_units_grids_have_the_grids_their_labels_name(self):
        name = "E-paragraph-units-grids"
        body = self.body(name)
        sections, current = [], []
        for p in body.findall(f"{W}p"):
            if self.texts(p).startswith("Case "):
                current.append(p)
            sect = p.find(f"{W}pPr/{W}sectPr")
            if sect is not None:
                sections.append((sect, current))
                current = []
        sections.append((body.find(f"{W}sectPr"), current))
        self.assertEqual(len(sections), 4)
        types = []
        n = 0
        for sect, cases in sections:
            grid = sect.find(f"{W}docGrid")
            self.assertIn(self.val(sect, f"{W}type"), (None, "nextPage"), "a page each")
            self.assertEqual(int(grid.get(f"{W}linePitch")) / 20, 18)
            types.append(grid.get(f"{W}type"))
            self.assertEqual(len(cases), 2)
            for p in cases:
                n += 1
                label = self.texts(p)
                self.assertTrue(label.startswith(f"Case {n:02d}: grid {types[-1]}, pitch 18 pt; "),
                                label)
                space = {k.replace(W, ""): v for k, v in p.find(f"{W}pPr/{W}spacing").attrib.items()}
                if "beforeLines 100 beside 6 pt before" in label:
                    self.assertEqual(space, {"before": "120", "beforeLines": "100"})
                else:
                    self.assertIn("6 pt before only", label)
                    self.assertEqual(space, {"before": "120"})
        self.assertEqual(types, ["lines", "linesAndChars", "snapToChars", "default"])

    def test_negative_line_cases_have_the_spacing_their_labels_name(self):
        name = "E-value-line-negative"
        cases = self.case_paragraphs(name)
        found = []
        for n, p in enumerate(cases, 1):
            label = self.texts(p)
            space = p.find(f"{W}pPr/{W}spacing")
            value, rule = int(space.get(f"{W}line")), space.get(f"{W}lineRule")
            self.assertTrue(label.startswith(f"Case {n:02d}: w:spacing w:line {value} "
                                             f"w:lineRule {rule}: "), label)
            self.assertLess(value, 0)
            self.assertEqual(len(space.attrib), 2)
            # "a third line": the text takes three lines of Calibri 11 pt at least.
            self.assertGreaterEqual(len(self.wrapped_lines(label, rules.TEXT_W / 20)), 3,
                                    label)
            found.append((value, rule))
        self.assertEqual(found, [(-240, "auto"), (-480, "auto"), (-480, "exact"),
                                 (-480, "atLeast")])

    def test_negative_hanging_cases_have_the_indents_their_labels_name(self):
        name = "E-value-hanging-negative"
        expected = {"left 72 pt, w:hanging -18 pt": {"left": "1440", "hanging": "-360"},
                    "left 72 pt, w:hanging 18 pt": {"left": "1440", "hanging": "360"},
                    "left 72 pt, w:firstLine 18 pt": {"left": "1440", "firstLine": "360"}}
        cases = self.case_paragraphs(name)
        self.assertEqual(len(cases), 3)
        for n, (p, (said, ind)) in enumerate(zip(cases, expected.items()), 1):
            label = self.texts(p)
            self.assertTrue(label.startswith(f"Case {n:02d}: {said}"), label)
            found = {k.replace(W, ""): v for k, v in p.find(f"{W}pPr/{W}ind").attrib.items()}
            self.assertEqual(found, ind)
            # Two lines at least, at the 72 pt indent (54 pt for the first line of case 01, 90
            # pt for case 03's), so that the hanging indent shows.
            self.assertGreaterEqual(len(self.wrapped_lines(label, rules.TEXT_W / 20 - 54)), 2,
                                    label)

    def test_spacing_minus_one_cases_have_the_spacing_their_labels_name(self):
        name = "E-value-spacing-minus-one"
        spaced = self.style(name, "Spaced")
        self.assertEqual(self.val(spaced, f"{W}basedOn"), "Normal")
        space = spaced.find(f"{W}pPr/{W}spacing")
        self.assertEqual((int(space.get(f"{W}before")) / 20, int(space.get(f"{W}after")) / 20),
                         (24, 24))
        paragraphs = self.body(name).findall(f"{W}p")
        expected = [{"before": "-1"}, {"after": "-1"}, {"before": "-1", "after": "-1"},
                    {"before": "0", "after": "0"}, None]
        cases = [(k, p) for k, p in enumerate(paragraphs) if self.texts(p).startswith("Case ")]
        self.assertEqual(len(cases), 5)
        for n, ((k, p), spacing_) in enumerate(zip(cases, expected), 1):
            label = self.texts(p)
            self.assertTrue(label.startswith(f"Case {n:02d}: style Spaced (24 pt before and "
                                             "after); "), label)
            self.assertEqual(self.val(p, f"{W}pPr/{W}pStyle"), "Spaced")
            found = p.find(f"{W}pPr/{W}spacing")
            if spacing_ is None:
                self.assertIsNone(found)
                self.assertIn("no spacing of its own", label)
                continue
            attributes = {a.replace(W, ""): v for a, v in found.attrib.items()}
            self.assertEqual(attributes, spacing_)
            said = " and ".join(f"w:{a} {v}" for a, v in spacing_.items())
            self.assertIn(said, label)
            # Its neighbours are in Normal with no spacing of their own.
            for neighbour in (paragraphs[k - 1], paragraphs[k + 1]):
                self.assertIsNone(neighbour.find(f"{W}pPr"), self.texts(neighbour))

    def test_short_theme_tint_cases_have_the_values_their_labels_name(self):
        name = "E-value-theme-tint-short"
        theme = self.xml(name, "word/theme/theme1.xml")
        accent1 = theme.find(f".//{A}accent1/{A}srgbClr").get("val")
        self.assertEqual(accent1, "336699")
        cases = self.case_paragraphs(name)
        self.assertEqual(len(cases), 6)
        digits = []
        for n, p in enumerate(cases, 1):
            label = self.texts(p)
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            (props,) = p.findall(f"{W}r")[1].find(f"{W}rPr")
            attribute, value = re.search(r'w:(\w+) "(\w+)"', label).groups()
            if label.startswith(f"Case {n:02d}: text in accent1"):
                self.assertEqual(props.tag, f"{W}color")
                self.assertEqual((props.get(f"{W}themeColor"), props.get(f"{W}val")),
                                 ("accent1", "000000"))
            else:
                self.assertIn("run shading in accent1", label)
                self.assertEqual(props.tag, f"{W}shd")
                self.assertEqual((props.get(f"{W}themeFill"), props.get(f"{W}fill")),
                                 ("accent1", "000000"))
            self.assertEqual(props.get(f"{W}{attribute}"), value, label)
            themed = {a for a in props.attrib if "Tint" in a or "Shade" in a}
            self.assertEqual(themed, {f"{W}{attribute}"}, label)
            self.assertEqual(len(value) == 2, "(to compare)" in label, label)
            digits.append(len(value))
        self.assertEqual(digits, [1, 2, 1, 2, 1, 2])

    def test_char_scale_cases_have_the_scales_their_labels_name(self):
        name = "E-char-scale-zero"
        cases = self.case_paragraphs(name)
        scales = []
        for n, p in enumerate(cases, 1):
            label, sample, after = [self.texts(r) for r in p.findall(f"{W}r")]
            scale = int(self.val(p.findall(f"{W}r")[1], f"{W}rPr/{W}w"))
            self.assertEqual(label, f"Case {n:02d}: w:w {scale}, between the bars: |")
            self.assertEqual((sample, after), ("Hamburgefontsiv Hamburgefontsiv", "|"))
            self.assertIsNone(p.findall(f"{W}r")[0].find(f"{W}rPr"))
            self.assertIsNone(p.findall(f"{W}r")[2].find(f"{W}rPr"))
            # One line even at 100 %.
            self.assertLess(carlito_width(label + sample + after), rules.TEXT_W / 20)
            scales.append(scale)
        self.assertEqual(scales, [0, 100, 1])

    def test_hash_colour_cases_have_the_values_their_labels_name(self):
        name = "E-color-hash"
        cases = self.case_paragraphs(name)
        self.assertEqual(len(cases), 5)
        for n, p in enumerate(cases, 1):
            label = self.texts(p.findall(f"{W}r")[0])
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            (value,) = re.findall(r'"(#?[0-9A-F]{6})"', label)
            sample = p.findall(f"{W}r")[1]
            if "paragraph shading" in label:
                element, attribute = p.find(f"{W}pPr/{W}shd"), "fill"
                self.assertIsNone(sample.find(f"{W}rPr"))
            elif "run shading" in label:
                element, attribute = sample.find(f"{W}rPr/{W}shd"), "fill"
            elif label.startswith(f"Case {n:02d}: w:u"):
                element, attribute = sample.find(f"{W}rPr/{W}u"), "color"
                self.assertIn("on black text", label)
                self.assertIsNone(sample.find(f"{W}rPr/{W}color"))
            else:
                element, attribute = sample.find(f"{W}rPr/{W}color"), "val"
            self.assertEqual(element.get(f"{W}{attribute}"), value, label)
            self.assertEqual(value.startswith("#"), "(to compare)" not in label, label)

    def leader_font_codes(self, path, platform, encoding):
        """The characters a cmap subtable of format 4 maps to a glyph, or None without it."""
        data = path.read_bytes()
        (count,) = struct.unpack(">H", data[4:6])
        tables = {}
        for i in range(count):
            tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i: 28 + 16 * i])
            tables[tag] = data[offset: offset + length]
        cmap = tables[b"cmap"]
        (subtables,) = struct.unpack(">H", cmap[2:4])
        for i in range(subtables):
            found = struct.unpack(">HHI", cmap[4 + 8 * i: 12 + 8 * i])
            if found[:2] == (platform, encoding):
                sub = cmap[found[2]:]
                break
        else:
            return None
        self.assertEqual(struct.unpack(">H", sub[0:2]), (4,))
        segments = struct.unpack(">H", sub[6:8])[0] // 2
        ends = struct.unpack(f">{segments}H", sub[14: 14 + 2 * segments])
        at = 16 + 2 * segments
        starts = struct.unpack(f">{segments}H", sub[at: at + 2 * segments])
        deltas = struct.unpack(f">{segments}h", sub[at + 2 * segments: at + 4 * segments])
        ranges_at = at + 4 * segments
        ranges = struct.unpack(f">{segments}H", sub[ranges_at: ranges_at + 2 * segments])
        codes = set()
        for k in range(segments):
            for code in range(starts[k], ends[k] + 1):
                if ranges[k] == 0:
                    glyph = (code + deltas[k]) & 0xFFFF
                else:
                    place = ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k])
                    (glyph,) = struct.unpack(">H", sub[place: place + 2])
                if glyph and code != 0xFFFF:
                    codes.add(code)
        return codes

    def test_leader_cases_have_the_fonts_and_leaders_their_labels_name(self):
        name = "E-tab-leader-no-underscore"
        font = Path(__file__).resolve().parents[2] / (
            "tests/fonts-word/test-symbol/OfficewrightTestSymbol-Regular.ttf")
        symbol = self.leader_font_codes(font, 3, 0)
        self.assertIsNone(self.leader_font_codes(font, 3, 1), "no Unicode character map")
        self.assertNotIn(ord("_"), symbol)
        self.assertIn(0xF000 + ord("_"), symbol, "the symbol code F05F")
        for leader in ".-·":
            self.assertNotIn(ord(leader), symbol)
            self.assertIn(0xF000 + ord(leader), symbol)
        self.assertIn("(only the symbol code F05F)", self.docs[name].purpose)
        self.assertIn("dot, hyphen and middle dot leaders in it, and underscore and heavy "
                      "leaders in Calibri", self.docs[name].purpose)
        paragraphs = self.body(name).findall(f"{W}p")
        self.assertEqual(len(paragraphs), 14)
        found = []
        for n, (label_p, case) in enumerate(zip(paragraphs[::2], paragraphs[1::2]), 1):
            label = self.texts(label_p)
            match = re.fullmatch(rf"Case {n:02d}: (\w+) leader to a left stop at 216 pt, the tab "
                                 r"in (.+?)( \(to compare\))?:", label)
            self.assertIsNotNone(match, label)
            leader, family = match.group(1), match.group(2)
            (stop,) = case.find(f"{W}pPr/{W}tabs")
            self.assertEqual((stop.get(f"{W}val"), int(stop.get(f"{W}pos")) / 20,
                              stop.get(f"{W}leader")), ("left", 216, leader))
            tab_run_, after = case.findall(f"{W}r")
            self.assertIsNotNone(tab_run_.find(f"{W}tab"))
            fonts = tab_run_.find(f"{W}rPr/{W}rFonts")
            self.assertEqual({fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia",
                                                                   "cs")}, {family})
            self.assertEqual(self.texts(after), "x")
            self.assertEqual(match.group(3) is None,
                             leader in ("underscore", "heavy") and family == rules.SYMBOL_FONT)
            found.append((leader, family))
        self.assertEqual(found, [("underscore", "Officewright Test Symbol"),
                                 ("heavy", "Officewright Test Symbol"),
                                 ("dot", "Officewright Test Symbol"),
                                 ("hyphen", "Officewright Test Symbol"),
                                 ("middleDot", "Officewright Test Symbol"),
                                 ("underscore", "Calibri"), ("heavy", "Calibri")])


class BatchFourteenTableStyles(BatchFourteen):
    def big(self, name):
        big = self.style(name, "Big")
        self.assertEqual(big.get(f"{W}type"), "table")
        self.assertEqual(self.val(big, f"{W}pPr/{W}jc"), "center")
        self.assertEqual(int(self.val(big, f"{W}rPr/{W}sz")) / 2, 14)

    def cells(self, name):
        (table,) = self.body(name).iter(f"{W}tbl")
        self.assertEqual(self.val(table, f"{W}tblPr/{W}tblStyle"), "Big")
        return [p for tc in table.iter(f"{W}tc") for p in tc.findall(f"{W}p")]

    def test_based_on_normal_cases_have_the_styles_their_labels_name(self):
        name = "E-table-style-based-on-normal-14"
        self.big(name)
        self.assertEqual(self.compat_values(name), {"compatibilityMode": "14"})
        normal = self.style(name, "Normal")
        self.assertEqual((self.val(normal, f"{W}pPr/{W}jc"),
                          int(self.val(normal, f"{W}rPr/{W}sz")) / 2), ("left", 12))
        inherit, own = self.style(name, "BasedInherit"), self.style(name, "BasedOwn")
        for based in (inherit, own):
            self.assertEqual(self.val(based, f"{W}basedOn"), "Normal")
            self.assertIsNone(based.find(f"{W}pPr"))
        self.assertIsNone(inherit.find(f"{W}rPr"), "inherits the 12 pt")
        self.assertEqual([(c.tag, c.get(f"{W}val")) for c in own.find(f"{W}rPr")],
                         [(f"{W}sz", "24"), (f"{W}szCs", "24")])
        for p in self.cells(name):
            said = self.texts(p).split(": ")[1]
            self.assertEqual(self.val(p, f"{W}pPr/{W}pStyle"),
                             None if said == "Normal" else said)
        label = self.texts(self.body(name).find(f"{W}p"))
        self.assertIn("Normal 12 pt, left", label)
        self.assertIn("(14 pt, centred)", label)

    def test_no_defaults_case_has_no_run_defaults(self):
        name = "E-table-style-no-defaults"
        self.big(name)
        styles = self.xml(name, "word/styles.xml")
        self.assertIsNone(styles.find(f"{W}docDefaults/{W}rPrDefault"))
        normal = self.style(name, "Normal")
        self.assertEqual([(c.tag, c.get(f"{W}val")) for c in normal.find(f"{W}rPr")],
                         [(f"{W}sz", "22"), (f"{W}szCs", "22")])
        self.assertIsNone(normal.find(f"{W}pPr"))
        # Normal's size is the one Word gives text when the document defaults give none:
        # case 01 of E-defaults-empty's reference, which has no w:rPrDefault either.
        reference = json.loads((Path(__file__).resolve().parents[1] / "corpus/reference/"
                                "word-rules/E-defaults-empty/formatting.json").read_text())
        (story,) = [s for s in reference["stories"] if s["story"] == "main"]
        first = story["paragraphs"][0]
        self.assertTrue(first["text"].startswith("Case 01: no font or size anywhere"))
        self.assertEqual(int(self.val(normal, f"{W}rPr/{W}sz")) / 2,
                         reference["fonts"][first["font"]]["size"])
        empty = self.xml("E-defaults-empty", "word/styles.xml")
        self.assertIsNone(empty.find(f"{W}docDefaults/{W}rPrDefault"))
        self.assertIn("w:sz 22 (11 pt, the size Word gives text without them)",
                      self.texts(self.body(name).find(f"{W}p")))
        self.assertEqual(self.compat_values(name)["overrideTableStyleFontSizeAndJustification"],
                         "1")
        self.assertEqual(len(self.cells(name)), 4)

    def test_normal_both_cases_wrap_and_have_the_justification_their_labels_name(self):
        name = "E-table-style-normal-both"
        self.big(name)
        styles = self.xml(name, "word/styles.xml")
        self.assertEqual(self.val(styles, f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}sz"), "24")
        self.assertIsNone(styles.find(f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}jc"))
        normal = self.style(name, "Normal")
        self.assertEqual((self.val(normal, f"{W}pPr/{W}jc"),
                          int(self.val(normal, f"{W}rPr/{W}sz")) / 2), ("both", 11))
        self.assertEqual(self.compat_values(name)["overrideTableStyleFontSizeAndJustification"],
                         "1")
        # Every cell's text runs over a line at 11 pt, so that justification shows.
        cell_width = (rules.TEXT_W // 2 - 2 * 108) / 20
        cells = self.cells(name)
        self.assertEqual(len(cells), 4)
        for p in cells:
            self.assertGreaterEqual(len(self.wrapped_lines(self.texts(p), cell_width)), 2)
        after = self.body(name).findall(f"{W}p")[-1]
        self.assertGreaterEqual(len(self.wrapped_lines(self.texts(after), rules.TEXT_W / 20)),
                                2)


class BatchFourteenStyles(BatchFourteen):
    def case_paragraphs(self, name):
        return [p for p in self.body(name).findall(f"{W}p")
                if self.texts(p).startswith("Case ")]

    def assert_centred_bold(self, style_):
        self.assertEqual(self.val(style_, f"{W}pPr/{W}jc"), "center")
        self.assertEqual([c.tag for c in style_.find(f"{W}rPr")], [f"{W}b", f"{W}bCs"])

    def test_style_id_case_cases_name_ids_in_the_cases_their_labels_say(self):
        name = "E-style-id-case"
        ids = {s.get(f"{W}styleId"): s for s in self.styles(name)}
        self.assert_centred_bold(ids["MixedCase"])
        self.assertEqual([c.tag for c in ids["BasedOnLower"].find(f"{W}rPr")],
                         [f"{W}i", f"{W}iCs"])
        self.assertEqual(self.val(ids["LinkedPara"], f"{W}pPr/{W}jc"), "right")
        self.assertEqual(self.val(ids["LinkedChar"], f"{W}rPr/{W}u"), "single")
        self.assertEqual(ids["LinkedChar"].get(f"{W}type"), "character")
        named = set()
        for n, p in enumerate(self.case_paragraphs(name), 1):
            label = self.texts(p)
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            (value,) = re.findall(r'(?:w:pStyle|w:rStyle) "(\w+)"', label)
            kind = "rStyle" if "w:rStyle" in label else "pStyle"
            found = p.find(f".//{W}{kind}")
            self.assertEqual(found.get(f"{W}val"), value, label)
            named.add(value)
            if "as written" in label:
                self.assertIn(value, ids)
            target = re.search(r"the id ([A-Z]\w*)", label)
            if target:
                target = target.group(1)
                if "in lower case" in label:
                    self.assertEqual(value, target.lower())
                elif "in capitals" in label:
                    self.assertEqual(value, target.upper())
                self.assertEqual(value == target, "as written" in label, label)
                self.assertIn(target, ids)
        self.assertEqual(self.val(ids["BasedOnLower"], f"{W}basedOn"), "mixedcase")
        self.assertEqual(self.val(ids["LinkedPara"], f"{W}link"), "linkedchar")
        self.assertEqual(self.val(ids["LinkedChar"], f"{W}link"), "linkedpara")
        named |= {"mixedcase", "linkedchar", "linkedpara"}
        # The values in another case match an id only without regard to case, and no name.
        for value in named:
            matches = [i for i in ids if i.lower() == value.lower()]
            self.assertEqual(len(matches), 1, value)
            for style_ in ids.values():
                style_name = self.val(style_, f"{W}name")
                self.assertNotEqual(style_name.replace(" ", "").lower(), value.lower())
        self.assertEqual({v for v in named if v not in ids},
                         {"mixedcase", "MIXEDCASE", "linkedchar", "linkedpara"})

    def test_repeated_ids_are_the_styles_the_labels_name(self):
        name = "E-style-id-repeated"
        by_id = {}
        for style_ in self.styles(name):
            by_id.setdefault(style_.get(f"{W}styleId"), []).append(style_)
        first, second = by_id["Twice"]
        self.assertEqual([self.val(s, f"{W}name") for s in (first, second)],
                         ["Twice first", "Twice second"])
        self.assert_centred_bold(first)
        self.assertEqual(self.val(second, f"{W}pPr/{W}jc"), "right")
        self.assertEqual([c.tag for c in second.find(f"{W}rPr")], [f"{W}i", f"{W}iCs"])
        first, second = by_id[""]
        self.assertEqual([self.val(s, f"{W}name") for s in (first, second)],
                         ["Empty id first", "Empty id second"])
        self.assertEqual([int(s.find(f"{W}pPr/{W}spacing").get(f"{W}before")) / 20
                          for s in (first, second)], [12, 24])
        self.assertEqual((self.val(first, f"{W}rPr/{W}u"), first.find(f"{W}rPr/{W}strike")),
                         ("single", None))
        self.assertEqual([c.tag for c in second.find(f"{W}rPr")], [f"{W}strike"])
        cases = self.case_paragraphs(name)
        self.assertEqual([self.val(p, f"{W}pPr/{W}pStyle") for p in cases], ["Twice", "", None])
        self.assertIn('w:pStyle "Twice"', self.texts(cases[0]))
        self.assertIn('w:pStyle ""', self.texts(cases[1]))

    def test_missing_id_cases_name_the_style_by_its_name(self):
        name = "E-style-id-missing"
        without = [s for s in self.styles(name) if s.get(f"{W}styleId") is None]
        (style_,) = without
        self.assertEqual(self.val(style_, f"{W}name"), "No Id Style")
        self.assert_centred_bold(style_)
        ids = {s.get(f"{W}styleId") for s in self.styles(name)}
        cases = self.case_paragraphs(name)
        values = [self.val(p, f"{W}pPr/{W}pStyle") for p in cases]
        self.assertEqual(values, ["NoIdStyle", "No Id Style", None])
        self.assertEqual(values[0], "No Id Style".replace(" ", ""))
        for value, p in zip(values[:2], cases):
            self.assertIn(f'w:pStyle "{value}"', self.texts(p))
            self.assertNotIn(value, ids)

    def test_unknown_type_cases_name_the_style_of_no_type(self):
        name = "E-style-type-unknown"
        style_ = self.style(name, "UnknownType")
        self.assertEqual(style_.get(f"{W}type"), "unknown")
        self.assertNotIn("unknown", ("paragraph", "character", "table", "numbering"))
        self.assert_centred_bold(style_)
        cases = self.case_paragraphs(name)
        self.assertEqual([(self.val(p, f"{W}pPr/{W}pStyle"), self.val(p, f".//{W}rStyle"))
                          for p in cases],
                         [("UnknownType", None), (None, "UnknownType"), (None, None)])
        self.assertIn('w:type "unknown"', self.texts(cases[0]))


class BatchFourteenWhitespace(BatchFourteen):
    def test_compat_values_have_a_space_around_them(self):
        name = "E-whitespace-compat"
        values = self.compat_values(name)
        self.assertEqual(values, {
            "compatibilityMode": " 15 ", "overrideTableStyleFontSizeAndJustification": " 1 ",
            "enableOpenTypeFeatures": " 1 ", "doNotFlipMirrorIndents": " 1 ",
            "differentiateMultirowTableHeaders": " 1 "})
        compat = self.settings(name).find(f"{W}compat")
        self.assertEqual([c.tag for c in compat if c.tag != f"{W}compatSetting"],
                         [f"{W}doNotUseIndentAsNumberingTabStop"])
        (item,) = self.items(name)
        lvl = self.numbering(name)[item[1]][item[2]]
        ind = lvl.find(f"{W}pPr/{W}ind")
        self.assertEqual((int(ind.get(f"{W}left")) / 20, int(ind.get(f"{W}hanging")) / 20,
                          self.val(lvl, f"{W}suff")), (50, 50, "tab"))
        self.assertIn("level indent left 50 pt, hanging 50 pt", item[0])
        paragraphs = self.body(name).findall(f"{W}p")
        (ligatures,) = [p for p in paragraphs if p.find(f".//{W14}ligatures") is not None]
        self.assertEqual(ligatures.find(f".//{W14}ligatures").get(f"{W14}val"), "standard")
        styles = self.xml(name, "word/styles.xml")
        defaults = styles.find(f"{W}docDefaults")
        self.assertEqual((self.val(defaults, f"{W}rPrDefault/{W}rPr/{W}sz"),
                          self.val(defaults, f"{W}pPrDefault/{W}pPr/{W}jc")), ("24", "right"))
        normal = self.style(name, "Normal")
        self.assertEqual((self.val(normal, f"{W}pPr/{W}jc"), self.val(normal, f"{W}rPr/{W}sz")),
                         ("left", "22"))
        self.assertEqual(defaults.find(f"{W}rPrDefault/{W}rPr/{W}rFonts").get(f"{W}ascii"),
                         "Calibri")
        self.assertIsNone(ligatures.find(f".//{W}sz"), "Normal's 11 pt")
        big = self.style(name, "Big")
        self.assertEqual((self.val(big, f"{W}pPr/{W}jc"), self.val(big, f"{W}rPr/{W}sz")),
                         ("center", "28"))


class BatchFourteenThemeFonts(BatchFourteen):
    SCRIPTS = {"my-MM": "Mymr", "jv-ID": "Java", "nqo": "Nkoo", "sat": "Olck",
               "zgh-Tfng": "Tfng"}

    def test_theme_font_languages_select_a_script_the_theme_gives_a_font(self):
        names = sorted(n for n in self.docs if n.startswith("E-theme-font-lang-"))
        self.assertEqual(len(names), 5)
        tags = []
        for name in names:
            settings = self.settings(name)
            lang = settings.find(f"{W}themeFontLang")
            values = {lang.get(f"{W}{k}") for k in ("val", "eastAsia", "bidi")}
            (tag,) = values
            tags.append(tag)
            self.assertIn(f"gives {tag} (", self.docs[name].purpose)
            self.assertTrue(name.endswith("-" + tag.split("-")[0]), name)
            theme = self.xml(name, "word/theme/theme1.xml")
            typefaces = set()
            for kind in ("major", "minor"):
                collection = theme.find(f".//{A}{kind}Font")
                if kind == "minor":
                    self.assertEqual([collection.find(f"{A}{slot}").get("typeface")
                                      for slot in ("latin", "ea", "cs")],
                                     ["Verdana", "", "Tahoma"])
                scripts = {f.get("script"): f.get("typeface") for f in collection.iter(f"{A}font")}
                self.assertEqual(scripts, {"Mymr": "Constantia", "Java": "Cambria",
                                           "Nkoo": "Consolas", "Olck": "Trebuchet MS",
                                           "Tfng": "Noto Sans"})
                typefaces |= set(scripts.values())
                self.assertIn(self.SCRIPTS[tag], scripts)
            # Each script's font differs from the others, from the theme's own and the
            # labels' fonts, and from the fonts Word commonly falls back to for an empty slot,
            # so the font of a case names the script.
            self.assertEqual(len(typefaces), 5)
            self.assertFalse(typefaces & {"Verdana", "Tahoma", "Georgia", "Calibri",
                                          "Times New Roman", "Arial", "Courier New",
                                          "Segoe UI", "MS Mincho", "SimSun", "MS Gothic",
                                          "Yu Mincho", "Yu Gothic"})
            self.assertIn("in the theme's Latin, East Asian and complex script slots",
                          self.docs[name].purpose)
            fonts = ", ".join(f"{s} {t}" for s, t in scripts.items())
            self.assertIn(fonts, self.docs[name].purpose)
            self.check_cases(name, tag)
        self.assertEqual(sorted(tags), sorted(self.SCRIPTS))

    def check_cases(self, name, tag):
        paragraphs = self.body(name).findall(f"{W}p")
        self.assertEqual(len(paragraphs), 12)
        slots, runs = [], []
        for n, (label_p, case) in enumerate(zip(paragraphs[::2], paragraphs[1::2]), 1):
            label = self.texts(label_p)
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            (r,) = case.findall(f"{W}r")
            props = r.find(f"{W}rPr")
            lang = props.find(f"{W}lang")
            if n > 3:
                # The text of case n - 3, in the language of w:themeFontLang.
                self.assertEqual(label, f"Case {n:02d}: case 0{n - 3}'s text with w:lang {tag} "
                                        "on the run:")
                self.assertEqual({lang.get(f"{W}{k}") for k in ("val", "eastAsia", "bidi")},
                                 {tag})
                props.remove(lang)
                self.assertEqual(ElementTree.tostring(r), runs[n - 4])
                continue
            self.assertIsNone(lang)
            runs.append(ElementTree.tostring(r))
            fonts = {k.replace(W, ""): v for k, v in props.find(f"{W}rFonts").attrib.items()}
            sample = self.texts(r)
            toggles = [c.tag for c in props if c.tag != f"{W}rFonts"]
            if "minorEastAsia" in label:
                self.assertEqual(fonts, {"eastAsiaTheme": "minorEastAsia", "hint": "eastAsia"})
                self.assertIn("w:hint eastAsia", label)
                letters = [c for c in sample if not c.isspace()]
                self.assertTrue(all(unicodedata.name(c).split()[0] in ("GREEK", "CYRILLIC")
                                    for c in letters), sample)
                self.assertEqual({unicodedata.name(c).split()[0] for c in letters},
                                 {"GREEK", "CYRILLIC"})
                self.assertEqual(toggles, [])
                slots.append("ea")
            elif "minorBidi" in label:
                self.assertEqual(fonts, {"cstheme": "minorBidi"})
                self.assertEqual(toggles, [f"{W}cs"])
                self.assertIn("with w:cs", label)
                self.assertTrue(sample.isascii() and sample.isalpha())
                slots.append("cs")
            else:
                self.assertIn("minorHAnsi", label)
                self.assertEqual(fonts, {"asciiTheme": "minorHAnsi", "hAnsiTheme": "minorHAnsi"})
                self.assertEqual(toggles, [])
                self.assertTrue(sample.isascii() and sample.isalpha())
                slots.append("latin")
        self.assertEqual(slots, ["latin", "ea", "cs"])


class BatchFourteenIsolation(BatchFourteen):
    """Markup Word may refuse stays in the document about it (the brief's group run last)."""

    def odd_markup(self, name):
        parts = self.parts(name)
        found = set()
        stories = [n for n in parts if n.startswith("word/") and n.endswith(".xml")
                   and n.split("/")[1].startswith(("document", "header", "footer", "footnotes",
                                                   "endnotes", "styles", "numbering"))]
        for part_name in stories:
            root = ElementTree.fromstring(parts[part_name])
            for element in root.iter():
                tag = element.tag
                for attribute, value in element.attrib.items():
                    local = attribute.replace(W, "")
                    # w:color's w:val, w:u's w:color, w:shd's w:color and w:fill (VML's
                    # colours are #RRGGBB by its own schema).
                    colour = local in ("color", "fill") or (tag == f"{W}color" and local == "val")
                    if tag.startswith(W) and colour and value.startswith("#"):
                        found.add("hash colour")
                    if tag.startswith(W) and local in ("themeTint", "themeShade",
                                                       "themeFillTint", "themeFillShade") \
                            and len(value) != 2:
                        found.add("short tint")
                if tag == f"{W}w" and int(element.get(f"{W}val")) < 1:
                    found.add("scale below 1")
                if tag == f"{W}ind" and int(element.get(f"{W}hanging", "0")) < 0:
                    found.add("negative hanging")
                if tag == f"{W}spacing":
                    for side in ("before", "after"):
                        if int(element.get(f"{W}{side}", "0")) < 0:
                            found.add("negative spacing")
                    if int(element.get(f"{W}line", "0")) < 0:
                        found.add("negative line")
                if tag == f"{W}outlineLvl" and not 0 <= int(element.get(f"{W}val")) <= 9:
                    found.add("outline level")
                if (tag == f"{W}ilvl" and part_name == "word/document.xml"
                        and int(element.get(f"{W}val")) > 8):
                    found.add("high level")
                if tag == f"{W}lvlText":
                    value = element.get(f"{W}val")
                    if len(value) > 255:
                        found.add("long template")
                    if any(unicodedata.category(c) in ("Cc", "Zl", "Zp") for c in value) \
                            or "_x" in value:
                        found.add("template control")
                if tag in (f"{WP}posOffset", f"{WP}align") and element.text != \
                        element.text.strip():
                    found.add(f"whitespace {tag.replace(WP, '')}")
            for tc in root.iter(f"{W}tc"):
                if tc.find(f".//{W}sectPr") is not None:
                    found.add("section in a cell")
            if part_name == "word/styles.xml":
                styles = list(root.iter(f"{W}style"))
                ids = [s.get(f"{W}styleId") for s in styles]
                if None in ids:
                    found.add("style without id")
                if len([i for i in ids if i is not None]) != len({i for i in ids if i is not None}):
                    found.add("repeated style id")
                if any(s.get(f"{W}type") not in ("paragraph", "character", "table", "numbering")
                       for s in styles):
                    found.add("unknown style type")
                if any(s.find(f"{W}rPr/{W}highlight") is not None for s in styles):
                    found.add("highlight in a style")
        settings = ElementTree.fromstring(parts["word/settings.xml"])
        for setting in settings.iter(f"{W}compatSetting"):
            if setting.get(f"{W}val") != setting.get(f"{W}val").strip():
                found.add("whitespace compatSetting")
        return found

    def test_markup_word_may_refuse_stays_in_its_own_document(self):
        # Word does not open a document with a section break in a table cell (#33), with
        # outline levels of -3, -2 and 25 (#41) or with line feeds around the text of
        # wp:posOffset or wp:align (#243), so no document has any of these.
        expected = {
            "E-color-hash": {"hash colour"},
            "E-value-theme-tint-short": {"short tint"},
            "E-char-scale-zero": {"scale below 1"},
            "E-value-hanging-negative": {"negative hanging"},
            "E-value-spacing-minus-one": {"negative spacing"},
            "E-value-line-negative": {"negative line"},
            "E-value-ilvl-high": {"high level"},
            "E-list-long-template": {"long template"},
            "E-list-long-template-600": {"long template"},
            "E-list-template-controls": {"template control"},
            "E-whitespace-compat": {"whitespace compatSetting"},
            "E-style-id-missing": {"style without id"},
            "E-style-id-repeated": {"repeated style id"},
            "E-style-type-unknown": {"unknown style type"},
            "E-list-label-mark-highlight": {"highlight in a style"},
        }
        for name in self.docs:
            self.assertEqual(self.odd_markup(name), expected.get(name, set()), name)

    def test_markup_no_document_may_have_is_found(self):
        # No document has any of it left to show that odd_markup still sees it.
        settings = f'<w:settings xmlns:w="{W[1:-1]}"/>'
        for body, kind in (
            ('<w:tbl><w:tr><w:tc><w:p><w:pPr><w:sectPr/></w:pPr></w:p></w:tc></w:tr></w:tbl>',
             "section in a cell"),
            ('<w:p><w:pPr><w:outlineLvl w:val="-1"/></w:pPr></w:p>', "outline level"),
            ('<w:p><w:pPr><w:outlineLvl w:val="10"/></w:pPr></w:p>', "outline level"),
            ("<w:p><wp:posOffset>\n914400\n</wp:posOffset></w:p>", "whitespace posOffset"),
            ("<w:p><wp:align>\ncenter\n</wp:align></w:p>", "whitespace align"),
        ):
            document = (f'<w:document xmlns:w="{W[1:-1]}" xmlns:wp="{WP[1:-1]}"><w:body>{body}'
                        "</w:body></w:document>")
            parts = {"word/document.xml": document, "word/settings.xml": settings}
            with self.subTest(body), mock.patch.object(self, "parts", return_value=parts):
                self.assertEqual(self.odd_markup("made here"), {kind})


FONTS_WORD = SCRIPTS.parent / "tests/fonts-word"


def family_name(path):
    """The family name (name ID 1) of a font's Windows Unicode English record."""
    data = path.read_bytes()
    (count,) = struct.unpack(">H", data[4:6])
    for i in range(count):
        tag, _, offset, length = struct.unpack(">4sIII", data[12 + 16 * i : 28 + 16 * i])
        if tag == b"name":
            table = data[offset : offset + length]
    _, records, strings = struct.unpack(">HHH", table[:6])
    for i in range(records):
        platform, encoding, language, name_id, length, offset = struct.unpack(
            ">HHHHHH", table[6 + 12 * i : 18 + 12 * i])
        if (platform, encoding, language, name_id) == (3, 1, 0x409, 1):
            return table[strings + offset : strings + offset + length].decode("utf-16-be")
    return None


class SubscriptDropDerived(unittest.TestCase):
    """E-subscript-drop-derived (#586 item 1): subscripts in the two subscript fonts and in
    the TrueType Noto Sans they are made from."""

    # The font files of the families the document names.
    FILES = {
        "Noto Sans": FONTS_WORD / "noto-truetype/NotoSans-Regular.ttf",
        "Officewright Test Descent":
            FONTS_WORD / "test-descent/OfficewrightTestDescent-Regular.ttf",
        "Officewright Test Subscript":
            FONTS_WORD / "test-subscript/OfficewrightTestSubscript-Regular.ttf",
    }

    def setUp(self):
        self.doc = next(doc for doc in DOCUMENTS
                        if doc.name == "E-subscript-drop-derived")
        self.parts = dict(rules.parts(self.doc))
        self.paragraphs = ElementTree.fromstring(self.parts["word/document.xml"]).findall(
            f"{W}body/{W}p")

    @staticmethod
    def texts(element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    def cases(self):
        """(number, font, size, label run, Base run, subscript run) of each case."""
        found = []
        for p in self.paragraphs:
            if not self.texts(p).startswith("Case "):
                continue
            label, base, sub = p.findall(f"{W}r")
            match = re.fullmatch(r"Case (\d\d): (.+) (\d+) pt: ", self.texts(label))
            self.assertIsNotNone(match, self.texts(label))
            found.append((int(match[1]), match[2], int(match[3]), label, base, sub))
        return found

    def test_the_cases_are_every_size_of_the_issue_in_the_three_fonts(self):
        cases = self.cases()
        self.assertEqual([n for n, *_ in cases], list(range(1, 94)))
        # 12, 24, 36, 48 and 72 pt, and every point from 20 to 48 pt (#586 item 1).
        sizes = {12, 24, 36, 48, 72} | set(range(20, 49))
        fonts = {"Noto Sans", "Officewright Test Descent", "Officewright Test Subscript"}
        self.assertEqual(sorted((font, size) for _, font, size, *_ in cases),
                         sorted((font, size) for font in fonts for size in sizes))
        # The intro, every case, and the closing paragraph.
        self.assertEqual(len(self.paragraphs), 95)
        self.assertEqual(self.texts(self.paragraphs[0]),
                         "In each case, Base at the size its label names and 456 as a "
                         "subscript, both in the font its label names in all four slots.")
        self.assertEqual(self.texts(self.paragraphs[-1]), "End of the document.")
        # The purpose names the same sizes.
        self.assertTrue(self.doc.purpose.endswith(
            "at 12 pt, every point from 20 to 48 pt and 72 pt"))

    def test_each_case_has_the_markup_its_label_names(self):
        for n, font, size, label, base, sub in self.cases():
            with self.subTest(n):
                # The label in the document defaults' Calibri 11 pt.
                self.assertIsNone(label.find(f"{W}rPr"))
                self.assertEqual((self.texts(base), self.texts(sub)), ("Base", "456"))
                for r in (base, sub):
                    fonts = r.find(f"{W}rPr/{W}rFonts")
                    self.assertEqual([fonts.get(f"{W}{slot}") for slot in
                                      ("ascii", "hAnsi", "eastAsia", "cs")], [font] * 4)
                    for tag in ("sz", "szCs"):
                        self.assertEqual(r.find(f"{W}rPr/{W}{tag}").get(f"{W}val"),
                                         str(2 * size))
                self.assertIsNone(base.find(f"{W}rPr/{W}vertAlign"))
                self.assertEqual(sub.find(f"{W}rPr/{W}vertAlign").get(f"{W}val"), "subscript")
                self.assertIsNone(self.paragraphs[n].find(f"{W}pPr"))
        styles = self.parts["word/styles.xml"].decode()
        self.assertIn('<w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" '
                      'w:cs="Calibri"/><w:sz w:val="22"/>', styles)
        table = ElementTree.fromstring(self.parts["word/fontTable.xml"])
        self.assertEqual({f.get(f"{W}name") for f in table.iter(f"{W}font")},
                         {"Calibri", "Noto Sans", "Officewright Test Descent",
                          "Officewright Test Subscript"})

    def test_the_fonts_are_the_committed_ones(self):
        # Each family the document names is that of a font Word gets installed, and the
        # purpose's 0.3 em are what the subscript fonts change.
        for family, path in self.FILES.items():
            self.assertEqual(family_name(path), family)
        from test_subscript_fonts import metrics
        from test_symbol_font import tables
        noto, descent, subscript = (metrics(tables(path.read_bytes()))
                                    for path in self.FILES.values())
        self.assertEqual(noto["units"], 1000)
        for field in ("hhea", "typo"):
            self.assertEqual(noto[field] - descent[field], 300)
        self.assertEqual(descent["win"] - noto["win"], 300)
        self.assertEqual(subscript["subscript"], 300)
        self.assertIn("with a descent 0.3 em deeper", self.doc.purpose)
        self.assertIn("ySubscriptYOffset of 0.3 em", self.doc.purpose)

    def test_each_case_is_one_line(self):
        # The label in Carlito 11 pt, Base at the size and the subscript at 65 % of it,
        # rounded up to a half point, in its font, within the text width.
        for n, font, size, label, *_ in self.cases():
            with self.subTest(n):
                sub_size = -(-size * 0.65 * 2 // 1) / 2
                width = (carlito_width(self.texts(label))
                         + carlito_width("Base", size, self.FILES[font])
                         + carlito_width("456", sub_size, self.FILES[font]))
                self.assertLess(width, rules.TEXT_W / 20)


class InlineVmlBoxPlaces(unittest.TestCase):
    """Batch 14, part F (#521): an inline VML text box not on its paragraph's first line, and
    one in a paragraph that starts a page, each of 216 x 54 pt in a paragraph with 12 pt
    space before unless its label says otherwise."""

    BEFORE = re.compile(r"(\d+) pt space before")

    def body(self, name):
        doc = next(doc for doc in DOCUMENTS if doc.name == name)
        self.assertEqual(doc.mode, 15)
        return ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"]).find(
            f"{W}body")

    def box(self, element, label):
        """The one box an element holds, checked to be what the label names, 216 x 54 pt."""
        shapes = list(element.iter(f"{VML}shape"))
        inlines = list(element.iter(f"{WP}inline"))
        self.assertEqual(len(shapes) + len(inlines), 1, label)
        if "DrawingML" in label:
            (inline,) = inlines
            extent = inline.find(f"{WP}extent")
            self.assertEqual((int(extent.get("cx")), int(extent.get("cy"))),
                             (216 * EMU_PT, 54 * EMU_PT), label)
            self.assertIn("216 x 54 pt", label)
            self.assertIsNotNone(inline.find(f".//{W}txbxContent"), label)
            return inline
        self.assertIn("VML text box", label)
        (shape,) = shapes
        self.assertEqual(shape.get("type"), "#_x0000_t202", label)
        css = b14_css(shape)
        self.assertEqual((css["width"], css["height"]), ("216pt", "54pt"), label)
        self.assertNotIn("position", css, "inline")
        self.assertIsNotNone(shape.find(f"{VML}textbox/{W}txbxContent"), label)
        return shape

    def order(self, p):
        """The paragraph's runs in order: their text, a newline for a line break, and "BOX" for
        a run that holds a drawing or a VML picture, at any depth (mc:AlternateContent), whose
        own text is left out."""
        out = []
        for r in p.findall(f"{W}r"):
            if any(e.tag in (f"{W}drawing", f"{W}pict") for e in r.iter()):
                out.append("BOX")
                continue
            for child in r:
                if child.tag == f"{W}t":
                    out.append(child.text or "")
                elif child.tag == f"{W}br":
                    out.append("\n")
        return out

    def spacing(self, p):
        spacing = p.find(f"{W}pPr/{W}spacing")
        return {} if spacing is None else {k[len(W):]: v for k, v in spacing.attrib.items()}

    def test_second_line(self):
        paragraphs = self.body("E-textbox-vml-inline-second-line").findall(f"{W}p")
        labels = [p for p in paragraphs if b14_text(p).startswith("Case ")
                  and ":" in b14_text(p)[:9]]
        self.assertEqual([b14_text(p)[:8] for p in labels],
                         [f"Case {n:02d}:" for n in range(1, 5)])
        widths = rules.TEXT_W / 20
        for n, label_p in enumerate(labels, 1):
            label = b14_text(label_p)
            holder = paragraphs[paragraphs.index(label_p) + 1]
            after = paragraphs[paragraphs.index(label_p) + 2]
            self.assertIsNotNone(label_p.find(f"{W}pPr/{W}keepNext"), label)
            # The case stays on one page with the paragraph after it.
            for tag in ("keepLines", "keepNext"):
                self.assertIsNotNone(holder.find(f"{W}pPr/{W}{tag}"), label)
            self.assertEqual(b14_text(after), f"The paragraph after case {n:02d}.")
            self.assertEqual(self.spacing(after), {"after": "240"})
            (before,) = self.BEFORE.findall(label)
            self.assertEqual(self.spacing(holder), {"before": str(int(before) * 20)}, label)
            box = self.box(holder, label)
            found = b14_lines(holder)
            if "after a line break" in label:
                # The box on the second line, words before and after it there.
                self.assertEqual([(text, len(drawings)) for text, drawings in found],
                                 [(f"Case {n:02d}, the first line.", 0),
                                  (f"Case {n:02d}  after the box.", 1)], label)
                self.assertIs(found[1][1][0], box)
                # The box between the words of the second line.
                self.assertEqual(self.order(holder), [
                    f"Case {n:02d}, the first line.", "\n", f"Case {n:02d} ", "BOX",
                    " after the box."], label)
            else:
                self.assertIn("after words that fill the first line", label)
                ((text, drawings),) = found
                self.assertEqual(drawings, [box])
                before_box, after_box = text.split("  ")
                self.assertEqual(after_box, "after the box.")
                # The box after all the words, between them and the text after it.
                self.assertEqual(self.order(holder), [before_box + " ", "BOX", " after the box."],
                                 label)
                # First fit in Calibri 11 pt (Carlito's advances): the words before the box
                # do not fit on one line, and the ones the first line leaves fit on the
                # second with the box and the text after it.
                first, rest = [], []
                for word in before_box.split(" "):
                    if not rest and carlito_width(" ".join(first + [word])) <= widths:
                        first.append(word)
                    else:
                        rest.append(word)
                self.assertTrue(rest, label)
                self.assertLess(carlito_width(" ".join(rest) + " ") + 216
                                + carlito_width(" after the box."), widths, label)

    def test_page_top(self):
        body = self.body("E-textbox-vml-inline-page-top")
        paragraphs = body.findall(f"{W}p")
        holders = [p for p in paragraphs if re.fullmatch(r"Case \d\d  after the box\.",
                                                         b14_text(p))]
        self.assertEqual(len(holders), 6)
        # The pages the markup starts (case 04 flows on to the next page, below).
        pages = [page for page, p in b14_pages(body) if any(p is h for h in holders)]
        self.assertEqual(pages, [1, 2, 3, 4, 5, 6])
        body_height = (rules.PAGE_H - 2 * rules.MARGIN) / 20
        for n, holder in enumerate(holders, 1):
            index = paragraphs.index(holder)
            after = paragraphs[index + 1]
            prefix = f"The paragraph after case {n:02d}: "
            self.assertTrue(b14_text(after).startswith(prefix), n)
            label = b14_text(after)[len(prefix):]
            self.assertEqual(self.spacing(after), {"after": "240"})
            # The box on the paragraph's first line, with 12 pt before.
            ((text, drawings),) = b14_lines(holder)
            self.assertEqual(drawings, [self.box(holder, label)])
            self.assertEqual(self.order(holder), [f"Case {n:02d} ", "BOX", " after the box."])
            self.assertEqual(self.spacing(holder), {"before": "240"})
            for tag in ("keepLines", "keepNext"):
                self.assertIsNotNone(holder.find(f"{W}pPr/{W}{tag}"), label)
            previous = paragraphs[index - 1] if index else None
            only_break = (previous is not None and b14_text(previous) == ""
                          and [br.get(f"{W}type") for br in previous.iter(f"{W}br")] == ["page"])
            self.assertEqual("after a paragraph that holds only a page break" in label,
                             only_break, label)
            self.assertEqual("page break before" in label,
                             holder.find(f"{W}pPr/{W}pageBreakBefore") is not None, label)
            if "the first paragraph of the document" in label:
                self.assertEqual(index, 0)
            if "flowed to a new page" in label:
                # 33 lines of exactly 20 pt from the top of a page leave less room than the
                # box's line takes.
                filler = previous
                self.assertTrue(paragraphs[index - 2].find(f".//{W}br") is not None)
                self.assertEqual(self.spacing(filler), {"line": "400", "lineRule": "exact"})
                self.assertEqual(filler.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
                # Nothing keeps the filler with the case, which flows on its own.
                for tag in ("keepNext", "keepLines"):
                    self.assertIsNone(filler.find(f"{W}pPr/{W}{tag}"))
                count = len(b14_lines(filler))
                self.assertIn(f"under {count} lines of 20 pt", label)
                self.assertLessEqual(count * 20, body_height)
                self.assertLess(body_height - count * 20, 54)
            ends_section = after.find(f"{W}pPr/{W}sectPr") is not None
            self.assertEqual("the last paragraph of section 1" in label, ends_section, label)
            if ends_section:
                self.assertIsNone(after.find(f"{W}pPr/{W}sectPr/{W}type"), "a new page")
            starts_section = (previous is not None
                              and previous.find(f"{W}pPr/{W}sectPr") is not None)
            self.assertEqual("the first paragraph of section 2" in label, starts_section, label)
            # Every way of starting a page that the label names is the only one.
            self.assertEqual(sum(map(bool, (index == 0, only_break, starts_section,
                                            "pageBreakBefore" in label,
                                            "flowed" in label))), 1, label)


class InlineVmlBoxContexts(unittest.TestCase):
    """Batch 15 (#650): an inline VML text box in a paragraph with space before, in a table
    cell and inside a link; each case's label read against its markup."""

    BEFORE = re.compile(r"(\d+) pt space before")

    def body(self, name):
        doc = next(doc for doc in DOCUMENTS if doc.name == name)
        self.assertEqual(doc.mode, 15)
        return ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"]).find(
            f"{W}body")

    def order(self, element):
        """The runs directly under element, and under a w:hyperlink there, in order: their
        text, or "BOX" for a run that holds a drawing or a VML picture at any depth."""
        out = []
        for r in element:
            if r.tag == f"{W}hyperlink":
                out += ["LINK", *self.order(r), "END"]
            elif r.tag == f"{W}r":
                if any(e.tag in (f"{W}drawing", f"{W}pict") for e in r.iter()):
                    out.append("BOX")
                else:
                    out += [t.text or "" for t in r.iter(f"{W}t")]
        return out

    def box(self, element, label, size):
        """The one box element holds, of the kind the label names, size (width, height) pt."""
        shapes = [s for s in element.iter(f"{VML}shape")]
        inlines = [i for i in element.iter(f"{WP}inline")]
        if "DrawingML" in label:
            self.assertEqual(len(shapes), 0, label)
            (inline,) = inlines
            extent = inline.find(f"{WP}extent")
            self.assertEqual((int(extent.get("cx")), int(extent.get("cy"))),
                             (size[0] * EMU_PT, size[1] * EMU_PT), label)
            self.assertIn("DrawingML text box", label)
            self.assertIsNotNone(inline.find(f".//{W}txbxContent"), label)
            return inline
        self.assertIn("VML text box", label)
        (shape,) = shapes
        self.assertEqual(shape.get("type"), "#_x0000_t202", label)
        css = b14_css(shape)
        self.assertEqual((css["width"], css["height"]), (f"{size[0]}pt", f"{size[1]}pt"), label)
        self.assertNotIn("position", css, "inline")
        return shape

    def shapetype_first(self, body):
        """The text box shapetype comes before the first VML shape that uses it."""
        elements = [e for e in body.iter() if e.tag in (f"{VML}shapetype", f"{VML}shape")]
        self.assertEqual(elements[0].tag, f"{VML}shapetype")
        self.assertEqual(elements[0].get("id"), "_x0000_t202")
        self.assertEqual(elements[1].get("type"), "#_x0000_t202")

    def before(self, p):
        spacing = p.find(f"{W}pPr/{W}spacing")
        return None if spacing is None else spacing.get(f"{W}before")

    def test_contexts(self):
        body = self.body("E-textbox-vml-inline-contexts")
        children = list(body)
        labels = [e for e in children if e.tag == f"{W}p"
                  and re.match(r"Case \d\d: ", b14_text(e))]
        self.assertEqual([b14_text(p)[:8] for p in labels],
                         [f"Case {n:02d}:" for n in range(1, 6)])
        anchors = {}
        for n, label_p in enumerate(labels, 1):
            label = b14_text(label_p)
            self.assertIsNotNone(label_p.find(f"{W}pPr/{W}keepNext"), label)
            following = children[children.index(label_p) + 1]
            in_table = "one-cell table" in label
            if in_table:
                self.assertEqual(following.tag, f"{W}tbl", label)
                (tc,) = following.iter(f"{W}tc")
                (holder,) = tc.findall(f"{W}p")
            else:
                holder = following
                self.assertEqual(holder.tag, f"{W}p", label)
            after = children[children.index(following) + 1]
            self.assertEqual(b14_text(after), f"The paragraph after case {n:02d}.")
            (points,) = self.BEFORE.findall(label)
            self.assertEqual(self.before(holder), str(int(points) * 20), label)
            self.assertIsNotNone(holder.find(f"{W}pPr/{W}keepLines"), label)
            box = self.box(holder, label, (216, 54))
            words = [f"Case {n:02d} ", "BOX", " after the box."]
            links = holder.findall(f"{W}hyperlink")
            if "inside a link" in label:
                (link,) = links
                anchors[link.get(f"{W}anchor")] = n
                self.assertEqual(self.order(holder), ["LINK", *words, "END"], label)
                self.assertIn(box, list(link.iter()))
            else:
                self.assertEqual(links, [], label)
                self.assertEqual(self.order(holder), words, label)
        # Each link goes to a bookmark of its own on the last page.
        self.assertEqual(anchors, {"Target_04": 4, "Target_05": 5})
        marks = {b.get(f"{W}name"): p for p in body.findall(f"{W}p")
                 for b in p.findall(f"{W}bookmarkStart")}
        self.assertEqual(set(marks), set(anchors))
        paragraphs = body.findall(f"{W}p")
        (last_page,) = [i for i, p in enumerate(paragraphs)
                        if p.find(f"{W}pPr/{W}pageBreakBefore") is not None]
        self.assertEqual(paragraphs[last_page], marks["Target_04"])
        for name, p in marks.items():
            self.assertGreaterEqual(paragraphs.index(p), last_page, name)
        self.assertEqual(b14_text(marks["Target_05"]), "Target of case 05's link.")
        self.shapetype_first(body)


class WrapPastPage(unittest.TestCase):
    """#659: a paragraph whose first line would go below a floating picture reaching past the
    page's bottom, each case on a page of its own of a Letter page; every label read against
    its markup and the page's geometry."""

    def setUp(self):
        doc = next(doc for doc in DOCUMENTS if doc.name == "E-wrap-past-page")
        self.assertEqual(doc.mode, 15)
        self.body = ElementTree.fromstring(dict(rules.parts(doc))["word/document.xml"]).find(
            f"{W}body")
        self.geometry = b14_geometry(self.body.find(f"{W}sectPr"))

    def test_page_is_letter_with_one_inch_margins(self):
        self.assertEqual(self.geometry, (612, 792, 72, 72, 72, 72))
        self.assertEqual(len(self.body.findall(f".//{W}sectPr")), 1)

    def cases(self):
        """Each case's paragraph by number, with its page and the paragraphs before it on that
        page."""
        pages = b14_pages(self.body)
        found = {}
        for index, (page, p) in enumerate(pages):
            match = re.match(r"Case (\d\d): ", b14_text(p))
            if match:
                before = [q for number, q in pages[:index] if number == page]
                found[int(match[1])] = (page, p, before)
        return found

    def test_cases_have_the_markup_their_labels_name(self):
        width, height, left, right, top, bottom = self.geometry
        column, body_height = width - left - right, height - top - bottom
        line = carlito_line_height(11)
        cases = self.cases()
        self.assertEqual(sorted(cases), [1, 2, 3, 4, 5])
        for n, (page, p, before) in cases.items():
            text = b14_text(p)
            label = text.split(". Text 01 ")[0]
            with self.subTest(case=n, label=label):
                # Each case on a page of its own.
                self.assertEqual(page, n)
                # The picture anchored at the paragraph's start, before the label.
                runs = p.findall(f"{W}r")
                self.assertIsNotNone(runs[0].find(f".//{WP}anchor"))
                self.assertEqual(b14_text(runs[0]), "")
                (anchor,) = p.iter(f"{WP}anchor")
                facts = b14_anchor(anchor)
                # No distances in any case.
                self.assertEqual(tuple(int(anchor.get(f"dist{side}")) for side in "TBLR"),
                                 (0, 0, 0, 0))
                self.assertFalse(facts["behind"])
                # At the left margin.
                self.assertEqual(facts["across"], ("margin", 0.0))
                # The size the label names.
                (size,) = re.findall(r"(\d+(?:\.\d+)?) x (\d+(?:\.\d+)?) pt", label)
                self.assertEqual(facts["size"], tuple(float(v) for v in size))
                # The wrapping the label names.
                wrap = anchor.find(f"{WP}{facts['wrap']}")
                if "wrapped square on both sides" in label:
                    self.assertEqual((facts["wrap"], wrap.get("wrapText")),
                                     ("wrapSquare", "bothSides"))
                else:
                    self.assertIn("wrapped top and bottom", label)
                    self.assertEqual(facts["wrap"], "wrapTopAndBottom")
                # Where the picture's top is: below the paragraph's top, which is at the top
                # margin or lower, or on the page's top edge.
                if "from page, offset 0" in label:
                    self.assertEqual(facts["down"], ("page", 0.0))
                    lowest_top = 0
                else:
                    self.assertIn("10 pt below the top of its paragraph", label)
                    self.assertEqual(facts["down"], ("paragraph", 10.0))
                    # No space before: a paragraph first on its page starts at the top margin.
                    self.assertIsNone(p.find(f"{W}pPr/{W}spacing"))
                    lowest_top = top + 10
                picture_bottom = lowest_top + facts["size"][1]
                # The paragraph first on its page, or second after a paragraph of one line.
                if "after a paragraph of one line" in label:
                    (previous,) = before
                    self.assertEqual(b14_text(previous),
                                     f"The paragraph before case {n:02d}, one line.")
                    self.assertLessEqual(carlito_width(b14_text(previous)), column)
                    self.assertEqual(previous.find(f"{W}pPr/{W}pageBreakBefore") is not None,
                                     n > 1)
                    self.assertIsNone(p.find(f"{W}pPr/{W}pageBreakBefore"))
                    self.assertTrue("second on its page" in label or "on the same page" in label)
                else:
                    self.assertEqual(before, [])
                    self.assertIn("first on its page", label)
                # The numbers each label gives.
                if "reaching past the page's bottom" in label:
                    self.assertGreater(picture_bottom, height)
                if "reaching 8 pt past the page's bottom" in label:
                    self.assertEqual(picture_bottom - height, 8)
                if "as wide as the column" in label:
                    self.assertEqual(facts["size"][0], column)
                    self.assertGreater(picture_bottom, height)
                if "the body's height and 10 pt" in label:
                    self.assertEqual(facts["size"][1], body_height + 10)
                if "ending 20 pt into the bottom margin" in label:
                    self.assertEqual(picture_bottom - (height - bottom), 20)
                    # A line of Calibri 11 pt below the picture would end inside the page.
                    self.assertLessEqual(picture_bottom + line, height)
                    self.assertIn("first line would go below it into the margin", label)
                else:
                    # Every other picture reaches past the page's bottom, wherever its
                    # paragraph starts.
                    self.assertGreater(picture_bottom, height)
                # The issue's picture is 108 pt wide and taller than the body, unless the case
                # says otherwise.
                self.assertGreater(facts["size"][1], body_height)
                if "as wide as the column" not in label:
                    self.assertEqual(facts["size"][0], 108)
                # 20 sentences after the label.
                self.assertTrue(text.startswith(f"Case {n:02d}: "))
                self.assertIn(f" Text 20 of case {n:02d} ", text + " ")
                self.assertNotIn(f"Text 21 of case {n:02d}", text)
        self.assertIn("End of the document.", [b14_text(p) for p in self.body.findall(f"{W}p")])


def fill_parts(words, parts, sizes=None):
    """First fit of the words into lines cut into parts of these widths, in Calibri (Carlito's
    advances) at the size of each word (11 pt unless sizes gives one per word): each line's
    words in each part, the left part first."""
    sizes = sizes or [11] * len(words)

    def width(chosen):
        return (sum(carlito_width(words[k], sizes[k]) for k in chosen)
                + sum(carlito_width(" ", sizes[k]) for k in chosen[1:]))

    lines, at = [], 0
    while at < len(words):
        line = []
        for part in parts:
            chosen = []
            while at < len(words) and width(chosen + [at]) <= part:
                chosen.append(at)
                at += 1
            line.append([words[k] for k in chosen])
        if not any(line):
            raise ValueError(f"{words[at]} fits in no part")
        lines.append(line)
    return lines


class WrapParts(unittest.TestCase):
    """#662: the parts of lines beside floating pictures wrapped square on both sides, in
    E-wrap-parts and the tab cases of E-wrap-parts-tab (mode 15) and -12; every label read
    against its markup, and the numbers it gives checked by Calibri's advances (Carlito)."""

    COLUMN = rules.TEXT_W / 20
    SIZE = (60.0, 160.0)

    def doc(self, name):
        return next(doc for doc in DOCUMENTS if doc.name == name)

    def cases(self, name):
        """Each case by number: its label and the paragraphs after it up to the next label
        or the end of the document."""
        parts = dict(rules.parts(self.doc(name)))
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        found, current = {}, None
        for p in body.findall(f"{W}p"):
            text = b14_text(p)
            match = re.match(r"Case (\d\d): (.*)", text)
            if match and p.find(f".//{WP}anchor") is None:
                current = int(match[1])
                self.assertIsNotNone(p.find(f"{W}pPr/{W}keepNext"), text)
                found[current] = (match[2], p, [])
            elif text == "End of the document.":
                current = None
            elif current is not None:
                found[current][2].append(p)
        return found

    def pictures(self, paragraphs):
        """The floating pictures of the case: each checked to be 60 x 160 pt, wrapped square
        on both sides with no distances, placed from the paragraph's top and the margin; their
        places across."""
        places = []
        for anchor in (a for p in paragraphs for a in p.iter(f"{WP}anchor")):
            facts = b14_anchor(anchor)
            self.assertEqual(facts["size"], self.SIZE)
            self.assertEqual(facts["wrap"], "wrapSquare")
            self.assertEqual(anchor.find(f"{WP}wrapSquare").get("wrapText"), "bothSides")
            self.assertEqual(tuple(int(anchor.get(f"dist{side}")) for side in "TBLR"),
                             (0, 0, 0, 0))
            self.assertEqual(facts["down"], ("paragraph", 0.0))
            self.assertEqual(facts["across"][0], "margin")
            self.assertFalse(facts["behind"])
            self.assertEqual(facts["picture"], "rIdimage1")
            places.append(facts["across"][1])
        # Each anchored at the start of the first paragraph, before any text.
        first = paragraphs[0].findall(f"{W}r")
        self.assertEqual([r.find(f".//{WP}anchor") is not None for r in first[:len(places)]],
                         [True] * len(places))
        self.assertTrue(all(b14_text(r) == "" for r in first[:len(places)]))
        return places

    def parts_of(self, places):
        """The widths of the parts of a line beside pictures at these offsets."""
        edges = [0.0]
        for x in sorted(places):
            edges += [x, x + self.SIZE[0]]
        edges.append(self.COLUMN)
        return [round(edges[k + 1] - edges[k], 2) for k in range(0, len(edges), 2)]

    def runs_below(self, paragraphs, parts, sizes=(11,)):
        """The text cannot all fit beside the pictures: wider than as many lines of the parts
        as the smallest line height lets beside them."""
        text = " ".join(b14_text(p) for p in paragraphs)
        size = min(sizes)
        beside = -(-self.SIZE[1] // carlito_line_height(size))
        self.assertGreater(carlito_width(text, size), beside * sum(parts))

    def order(self, p):
        """The paragraph's runs: their text, "TAB" for a tab, "INLINE" for an inline picture
        and "ANCHOR" for a floating one."""
        out = []
        for r in p.findall(f"{W}r"):
            if r.find(f".//{WP}anchor") is not None:
                out.append("ANCHOR")
            elif r.find(f".//{WP}inline") is not None:
                out.append("INLINE")
            elif r.find(f"{W}tab") is not None:
                out.append("TAB")
            else:
                out.append(b14_text(r))
        return out

    def run_size(self, r):
        size = r.find(f"{W}rPr/{W}sz")
        return 11 if size is None else int(size.get(f"{W}val")) / 2

    def test_parts_cases(self):
        doc = self.doc("E-wrap-parts")
        self.assertEqual(doc.mode, 15)
        parts = dict(rules.parts(doc))
        numbering = ElementTree.fromstring(parts["word/numbering.xml"])
        abstract_of = {n.get(f"{W}numId"): n.find(f"{W}abstractNumId").get(f"{W}val")
                       for n in numbering.iter(f"{W}num")}
        levels = {a.get(f"{W}abstractNumId"): a.find(f"{W}lvl")
                  for a in numbering.iter(f"{W}abstractNum")}
        cases = self.cases("E-wrap-parts")
        self.assertEqual(sorted(cases), list(range(1, 13)))
        lists = []
        for n, (label, label_p, paragraphs) in cases.items():
            with self.subTest(case=n, label=label):
                holder = paragraphs[0]
                places = self.pictures(paragraphs)
                parts_found = self.parts_of(places)
                text = b14_text(holder)
                # Two cases to a page.
                self.assertEqual(label_p.find(f"{W}pPr/{W}pageBreakBefore") is not None,
                                 n > 1 and n % 2 == 1)
                single = re.search(r"the picture (\d+) pt from the left margin", label)
                if single:
                    self.assertEqual(places, [float(single[1])])
                side = re.search(r"so that the left side is (\d+) pt", label)
                if side:
                    self.assertEqual(parts_found[0], float(side[1]))
                pair = re.search(r"two pictures, (\d+) and (\d+) pt from the left margin, "
                                 r"(\d+) pt apart, so that a line has three parts, of "
                                 r"([\d.]+), ([\d.]+) and ([\d.]+) pt", label)
                if pair:
                    self.assertEqual(places, [float(pair[1]), float(pair[2])])
                    self.assertEqual(places[1] - places[0] - self.SIZE[0], float(pair[3]))
                    self.assertEqual(parts_found, [float(v) for v in pair.groups()[3:]])
                self.assertEqual(len(places), 2 if pair else 1)
                two = re.search(r"parts of ([\d.]+) and ([\d.]+) pt", label)
                if two:
                    self.assertEqual(parts_found, [float(two[1]), float(two[2])])
                starts = re.search(r'starts with the word "(\w+)" \(([\d.]+) pt\)', label)
                if starts:
                    word, width = starts[1], float(starts[2])
                    self.assertEqual(round(carlito_width(word), 1), width)
                    self.assertTrue(text.startswith(word + " "))
                if "then an inline picture of 50 x 10 pt, then text" in label:
                    # The word, the inline picture, then the sentences, spaces between.
                    self.assertEqual(self.order(holder),
                                     ["ANCHOR", f"{word} ", "INLINE",
                                      " " + rules.part_text(n)])
                    (inline,) = holder.iter(f"{WP}inline")
                    extent = inline.find(f"{WP}extent")
                    self.assertEqual((int(extent.get("cx")), int(extent.get("cy"))),
                                     (50 * EMU_PT, 10 * EMU_PT))
                    self.assertEqual(inline.find(f".//{DML}blip").get(f"{REL_ID}embed"),
                                     "rIdimage2")
                    # The question: "about 24 pt", wider than the narrowest side and narrower
                    # than the others.
                    self.assertTrue(20 < carlito_width(word) < 30)
                else:
                    self.assertEqual(list(holder.iter(f"{WP}inline")), [])
                # Alignment, and the paragraph that ends beside the picture.
                jc = {"justified (w:jc both)": "both", "centred (w:jc center)": "center"}
                named = [value for key, value in jc.items() if label.startswith(key)]
                for p in paragraphs:
                    found = p.find(f"{W}pPr/{W}jc")
                    self.assertEqual(None if found is None else found.get(f"{W}val"),
                                     named[0] if named else None)
                ends = re.search(r"the paragraph's (\d+) sentences end on a line beside the "
                                 r"picture with words in both of its parts", label)
                self.assertEqual(bool(ends), bool(named))
                if ends:
                    count = int(ends[1])
                    self.assertEqual(text, rules.part_text(n, 1, count))
                    lines = fill_parts(text.split(" "), parts_found)
                    # Every line, the last too, wholly beside the picture.
                    self.assertLessEqual(len(lines) * carlito_line_height(11), self.SIZE[1])
                    self.assertTrue(all(lines[-1]))
                    # The next paragraph goes on with the sentences and runs on below.
                    self.assertIn("the next paragraph, aligned the same, runs on beside the "
                                  "picture and below it", label)
                    self.assertEqual(len(paragraphs), 2)
                    self.assertTrue(b14_text(paragraphs[1]).startswith(
                        f"Text {count + 1:02d} of case {n:02d} "))
                else:
                    self.assertEqual(len(paragraphs), 1)
                # Sizes: 11 pt but for the case of a run of 20 pt among text of 10 pt.
                sizes = [self.run_size(r) for r in holder.findall(f"{W}r")
                         if b14_text(r)]
                if "text of 10 pt with a run of 20 pt in the left part of its first line" in label:
                    self.assertEqual(sorted(set(sizes)), [10, 20])
                    self.assertEqual(sizes.count(20), 1)
                    runs = [r for r in holder.findall(f"{W}r") if b14_text(r)]
                    big = sizes.index(20)
                    # The text before the run of 20 pt, and the run, fit in the left part.
                    before = "".join(b14_text(r) for r in runs[:big])
                    self.assertLessEqual(carlito_width(before, 10)
                                         + carlito_width(b14_text(runs[big]), 20),
                                         parts_found[0])
                    self.assertEqual(holder.find(f"{W}pPr/{W}rPr/{W}sz").get(f"{W}val"), "20")
                    self.runs_below(paragraphs, parts_found, sizes=(10, 20))
                else:
                    self.assertEqual(set(sizes), {11})
                    self.runs_below(paragraphs, parts_found)
                # Indents and list labels.
                ind = holder.find(f"{W}pPr/{W}ind")
                indent = re.search(r"a first-line indent of (\d+) pt, .* the first line's "
                                   r"first part from (\d+) to (\d+) pt", label)
                if indent:
                    self.assertEqual(ind.attrib, {f"{W}firstLine": str(int(indent[1]) * 20)})
                    self.assertEqual((float(indent[2]), float(indent[3])),
                                     (float(indent[1]), places[0]))
                else:
                    self.assertIsNone(ind)
                num_pr = holder.find(f"{W}pPr/{W}numPr")
                listed = re.search(r"a numbered list paragraph, its label (at the margin|"
                                   r"(\d+) pt) and its text (\d+) pt from (the margin|it) "
                                   r"\(w:ind left (\d+), hanging (\d+)", label)
                self.assertEqual(num_pr is not None, bool(listed))
                if listed:
                    num_id = num_pr.find(f"{W}numId").get(f"{W}val")
                    lists.append(abstract_of[num_id])
                    lvl = levels[abstract_of[num_id]]
                    self.assertEqual(num_pr.find(f"{W}ilvl").get(f"{W}val"), "0")
                    self.assertEqual((lvl.find(f"{W}numFmt").get(f"{W}val"),
                                      lvl.find(f"{W}lvlText").get(f"{W}val"),
                                      lvl.find(f"{W}start").get(f"{W}val")),
                                     ("decimal", "%1.", "1"))
                    # A tab after the label: no w:suff.
                    self.assertIsNone(lvl.find(f"{W}suff"))
                    lvl_ind = lvl.find(f"{W}pPr/{W}ind")
                    left, hanging = int(listed[5]), int(listed[6])
                    self.assertEqual((int(lvl_ind.get(f"{W}left")),
                                      int(lvl_ind.get(f"{W}hanging"))), (left, hanging))
                    label_at = 0 if listed[1] == "at the margin" else float(listed[2])
                    self.assertEqual(label_at, (left - hanging) / 20)
                    self.assertEqual(float(listed[3]), left / 20)
                    first_part = re.search(r"a first part of (\d+) pt", label)
                    if first_part:
                        self.assertEqual(parts_found[0], float(first_part[1]))
                        room = parts_found[0] - left / 20
                        # The label "1." and its tab, which ends at the text's indent, fit.
                        self.assertLessEqual(carlito_width("1."), left / 20)
                        self.assertLessEqual(left / 20, parts_found[0])
                        if "room for the label and its tab but no word" in label:
                            self.assertLess(room, min(carlito_width(w)
                                                      for w in text.split(" ")))
                        past = re.search(r'of which the (\d+) pt past the text\'s indent are '
                                         r'less than "(\w+)"', label)
                        if past:
                            self.assertEqual(room, float(past[1]))
                            self.assertLess(room, carlito_width(past[2]))
                        self.assertTrue(text.startswith(f"{rules.PART_LIST_WORD} "))
        # The issue's narrow sides, its two pictures 80 pt apart, and the list cases' first
        # parts.
        sides = [float(re.search(r"the left side is (\d+) pt", label)[1])
                 for label, _, _ in cases.values() if "the left side is" in label]
        self.assertEqual(sides, [20, 30, 40, 60])
        self.assertIn("80 pt apart", cases[5][0])
        self.assertEqual([re.search(r"a first part of (\d+) pt", cases[n][0])[1]
                          for n in (11, 12)], ["20", "40"])
        # Each list case has a list of its own, so that every label reads "1.".
        self.assertEqual(len(lists), 3)
        self.assertEqual(len(set(lists)), 3)
        # Every drawing has an id of its own.
        ids = [d.get("id") for d in ElementTree.fromstring(parts["word/document.xml"]).iter(
            f"{WP}docPr")]
        self.assertEqual(len(ids), len(set(ids)))
        self.assertEqual(struct.unpack(">II", parts["word/media/image2.png"][16:24]), (100, 20))

    def test_tab_cases(self):
        bodies = {}
        for name, mode in (("E-wrap-parts-tab", 15), ("E-wrap-parts-tab-12", 12)):
            doc = self.doc(name)
            self.assertEqual(doc.mode, mode)
            self.assertTrue(doc.purpose.endswith(f"in compatibility mode {mode}"))
            parts = dict(rules.parts(doc))
            settings = ElementTree.fromstring(parts["word/settings.xml"])
            # Mode 12 is a document without the setting.
            self.assertEqual([s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
                              if s.get(f"{W}name") == "compatibilityMode"],
                             ["15"] if mode == 15 else [])
            self.assertEqual(settings.find(f"{W}defaultTabStop").get(f"{W}val"), "720")
            bodies[name] = parts["word/document.xml"]
            cases = self.cases(name)
            self.assertEqual(sorted(cases), [1, 2, 3])
            for n, (label, label_p, paragraphs) in cases.items():
                with self.subTest(name=name, case=n, label=label):
                    (holder,) = paragraphs
                    self.assertEqual(self.pictures(paragraphs), ["center"])
                    side = (self.COLUMN - self.SIZE[0]) / 2
                    self.assertIn("the picture centred between the margins", label)
                    if "parts of 195.65 pt on each side" in label:
                        self.assertEqual(side, 195.65)
                    tabs = holder.find(f"{W}pPr/{W}tabs")
                    if label.startswith("a tab stop at 120 pt"):
                        self.assertEqual([(t.get(f"{W}val"), t.get(f"{W}pos"))
                                          for t in tabs], [("left", "2400")])
                        stop = 120
                    else:
                        self.assertTrue(label.startswith("no tab stop of the paragraph's own, "
                                                         "default stops every 36 pt"))
                        self.assertIsNone(tabs)
                        stop = None
                    order = self.order(holder)
                    self.assertEqual(order[0], "ANCHOR")
                    self.assertEqual(order.count("TAB"), 1)
                    before = order[1:order.index("TAB")]
                    after = order[order.index("TAB") + 1:]
                    self.assertEqual(after, ["after the tab " + rules.part_text(n)])
                    (before,) = before
                    self.runs_below(paragraphs, [side, side])
                    if "the tab in the first line's left part" in label:
                        self.assertIn(f'after "{before}"', label)
                        # The tab's text ends before the stop, which is in the left part.
                        self.assertLess(carlito_width(before), stop)
                        self.assertLess(stop, side)
                    else:
                        self.assertIn("the tab in the first line's right part", label)
                        words = before.split(" ")
                        filled = re.search(r"after (\d+) words that fill the left part and "
                                           r"one word in the right part", label)
                        count = int(filled[1])
                        self.assertEqual(len(words), count + 1)
                        self.assertLessEqual(carlito_width(" ".join(words[:count])), side)
                        self.assertGreater(carlito_width(" ".join(words[:count + 1])), side)
                        self.assertLessEqual(carlito_width(words[count]), side)
                        right = re.search(r"which starts at ([\d.]+) pt, past the stop", label)
                        if stop is not None:
                            self.assertEqual(float(right[1]), side + self.SIZE[0])
                            self.assertGreater(float(right[1]), stop)
        # The same body in both modes.
        self.assertEqual(bodies["E-wrap-parts-tab"], bodies["E-wrap-parts-tab-12"])


def compat_mode(parts):
    """The compatibilityMode a document's settings give, None without one (mode 12)."""
    settings = ElementTree.fromstring(parts["word/settings.xml"])
    modes = [s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
             if s.get(f"{W}name") == "compatibilityMode"]
    return int(modes[0]) if modes else None


class SolidusBreak(unittest.TestCase):
    """#616, item 1 and its comments: lines that hold the text up to and including a solidus
    and not the rest of the word, in modes 15 and 14; every label read against its markup and
    its numbers checked by the fonts' advances."""

    LABEL = re.compile(r'Case (\d\d): (.*), "(.*)", (.*); a line of ([\d.]+) pt holds "(.*)" '
                       r'but not the (.*)')
    FONTS = {
        "in Calibri 11 pt": (None, None),
        "in Noto Sans 11 pt": ("Noto Sans", None),
        "the Chinese in SimSun (w:eastAsia, language zh-CN), 1 em wide, the solidus in "
        "Calibri, 11 pt": ("SimSun", "zh-CN"),
        "the Hangul in Malgun Gothic (w:eastAsia, language ko-KR), the solidus in Calibri, "
        "11 pt, placed for any Hangul advance from 0.8 to 1 em": ("Malgun Gothic", "ko-KR"),
    }

    def width(self, value, font, hangul_em):
        """The width in points of the text at 11 pt: ASCII and other Latin, Greek and
        Cyrillic text in Calibri (Carlito's advances) or Noto Sans; Chinese characters and
        fullwidth forms in SimSun 1 em; Hangul syllables hangul_em; a tab nothing; "PICTURE"
        the inline picture, 12 pt."""
        total = 0
        for piece in re.split(r"(PICTURE)", value):
            if piece == "PICTURE":
                total += 12
                continue
            for character in piece:
                name = unicodedata.name(character, "")
                if character == "\t":
                    continue
                if name.startswith("HANGUL SYLLABLE"):
                    total += 11 * hangul_em
                elif (name.startswith(("CJK UNIFIED", "FULLWIDTH"))
                      or "CORNER BRACKET" in name):
                    total += 11
                else:
                    total += carlito_width(character,
                                           font=NOTO_TRUETYPE if font == "Noto Sans"
                                           else CARLITO)
        return total

    def content(self, p):
        """The paragraph's text, "\\t" for a tab and "PICTURE" for an inline picture."""
        out = ""
        for r in p.findall(f"{W}r"):
            if r.find(f".//{WP}inline") is not None:
                (inline,) = r.iter(f"{WP}inline")
                extent = inline.find(f"{WP}extent")
                self.assertEqual((int(extent.get("cx")), int(extent.get("cy"))),
                                 (12 * EMU_PT, 8 * EMU_PT))
                out += "PICTURE"
            for child in r:
                if child.tag == f"{W}t":
                    out += child.text or ""
                elif child.tag == f"{W}tab":
                    out += "\t"
        return out

    def test_simsun_is_one_em_wide_in_words_reference(self):
        # The Word reference of contract-zh: SimSun 12 pt, its characters, fullwidth colon and
        # parentheses 12 pt wide each on lines that are not justified.
        folder = Path(rules.ROOT) / "tests/corpus/reference/generated/contract-zh"
        formatting = json.loads((folder / "formatting.json").read_text(encoding="utf-8"))
        fonts = formatting["fonts"]
        paragraphs = formatting["stories"][0]["paragraphs"]
        lines = [line for page in json.loads((folder / "geometry.json").read_text(
            encoding="utf-8"))["pages"] for line in page["lines"]]
        for index, text in ((2, "甲方（委托方）：星河软件有限公司"),
                            (4, "提供技术服务事宜达成如下协议：")):
            paragraph = paragraphs[index]
            self.assertTrue(paragraph["text"].endswith(text))
            for count, font in paragraph["runs"][:-1]:
                self.assertEqual((fonts[font]["name"], fonts[font]["size"]), ("SimSun", 12))
            (line,) = [line for line in lines if line["text"] == text]
            left, _, right, _ = line["box"]
            self.assertAlmostEqual(right - left, 12 * len(text), places=3)

    def test_cases(self):
        bodies = {}
        for name, mode in (("E-solidus-break", 15), ("E-solidus-break-14", 14)):
            doc = next(doc for doc in DOCUMENTS if doc.name == name)
            parts = dict(rules.parts(doc))
            self.assertEqual((doc.mode, compat_mode(parts)), (mode, mode))
            self.assertTrue(doc.purpose.endswith(f"in compatibility mode {mode}"))
            bodies[name] = parts["word/document.xml"]
        self.assertEqual(bodies["E-solidus-break"], bodies["E-solidus-break-14"])
        body = ElementTree.fromstring(bodies["E-solidus-break"]).find(f"{W}body")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(b14_text(paragraphs[-1]), "End of the document.")
        pairs = list(zip(paragraphs[:-1:2], paragraphs[1:-1:2]))
        self.assertEqual(len(pairs) * 2 + 1, len(paragraphs))
        whats, words, scripts = [], [], []
        for n, (label_p, case_p) in enumerate(pairs, 1):
            label = b14_text(label_p)
            with self.subTest(label=label):
                self.assertIsNotNone(label_p.find(f"{W}pPr/{W}keepNext"))
                match = self.LABEL.fullmatch(label)
                number, what, word, fonts, width, held, after = match.groups()
                self.assertEqual(int(number), n)
                whats.append(what)
                words.append(word)
                font, lang = self.FONTS[fonts]
                # Each script in its own font: Hangul in Malgun Gothic, Chinese in SimSun.
                if any("\uac00" <= c <= "\ud7a3" for c in word):
                    self.assertEqual((font, lang), ("Malgun Gothic", "ko-KR"))
                    scripts.append("Hangul")
                elif any("\u4e00" <= c <= "\u9fff" for c in word):
                    self.assertEqual((font, lang), ("SimSun", "zh-CN"))
                    scripts.append("Chinese")
                # The run properties of every run of the case and of its label.
                for r in [*label_p.findall(f"{W}r"), *case_p.findall(f"{W}r")]:
                    if r.find(f".//{WP}inline") is not None:
                        continue
                    r_fonts = r.find(f"{W}rPr/{W}rFonts")
                    r_lang = r.find(f"{W}rPr/{W}lang")
                    if font is None:
                        self.assertIsNone(r.find(f"{W}rPr"))
                    elif lang is None:
                        self.assertEqual(dict(r_fonts.attrib), {f"{W}{slot}": font for slot in
                                                                ("ascii", "hAnsi", "eastAsia",
                                                                 "cs")})
                        self.assertIsNone(r_lang)
                    else:
                        # Only the East Asian font: the solidus takes Calibri, the w:ascii font
                        # of the document defaults.
                        self.assertEqual(dict(r_fonts.attrib), {f"{W}eastAsia": font})
                        self.assertEqual(dict(r_lang.attrib), {f"{W}eastAsia": lang})
                # The paragraph holds the case's number and its word, the line as wide as the
                # label says.
                content = self.content(case_p)
                shown = word.replace("[tab]", "\t")
                if after == "inline picture after it":
                    shown += "PICTURE"
                self.assertEqual(content, f"Case {n:02d} {shown}")
                ind = case_p.find(f"{W}pPr/{W}ind")
                self.assertEqual(list(ind.attrib), [f"{W}right"])
                line = (rules.TEXT_W - int(ind.get(f"{W}right"))) / 20
                self.assertEqual(line, float(width))
                # What the line holds, up to and including the solidus, and what follows.
                self.assertTrue(content.startswith(held))
                self.assertTrue(held.endswith("/"))
                rest = content[len(held):]
                visible = rest.lstrip(" \t")
                gap = rest[:len(rest) - len(visible)]
                expected = {"": "it", " ": "the space", "\t": "the tab"}[gap]
                if visible.startswith("PICTURE"):
                    self.assertEqual(after, "inline picture after it")
                    nxt = "PICTURE"
                else:
                    self.assertEqual(after, f'"{visible[0]}" after {expected}')
                    nxt = visible[0]
                for em in ((0.8, 1.0) if lang == "ko-KR" else (1.0,)):
                    # At least 1 pt to spare on either side.
                    self.assertLessEqual(self.width(held, font, em) + 1, line, em)
                    self.assertGreaterEqual(self.width(held + gap + nxt, font, em), line + 1, em)
                # The characters on either side of the solidus.
                at = word.rindex("/", 0, len(held) - len(f"Case {n:02d} "))
                before_slash, after_slash = word[at - 1], word[at + 1:at + 2] or "PICTURE"
                if what.startswith(("Latin words", "Greek words", "Cyrillic words",
                                    "Chinese characters", "Hangul words")):
                    script = {"Latin": "LATIN", "Greek": "GREEK", "Cyrillic": "CYRILLIC",
                              "Chinese": "CJK UNIFIED", "Hangul": "HANGUL SYLLABLE"}[
                        what.split(" ")[0]]
                    for character in (before_slash, after_slash):
                        self.assertTrue(unicodedata.name(character).startswith(script))
                if what == "digits on both sides of a solidus":
                    self.assertTrue(before_slash.isdigit() and after_slash.isdigit())
                if what == "a digit before a solidus and letters after it":
                    self.assertTrue(before_slash.isdigit())
                    self.assertTrue(word[at + 1:].isalpha())
                followers = {"a solidus before a hyphen": "HYPHEN-MINUS",
                             "a solidus before a space": "SPACE",
                             "a solidus before a closing parenthesis": "RIGHT PARENTHESIS",
                             "a solidus before an em dash": "EM DASH",
                             "a solidus before a corner bracket": "LEFT CORNER BRACKET",
                             "a solidus before a fullwidth parenthesis":
                                 "FULLWIDTH LEFT PARENTHESIS",
                             "a solidus before a fullwidth Latin letter":
                                 "FULLWIDTH LATIN CAPITAL LETTER A"}
                if what in followers:
                    self.assertEqual(unicodedata.name(rest[0]), followers[what])
                if what == "a solidus before a tab":
                    self.assertEqual(rest[0], "\t")
                if what.startswith("a solidus before an inline picture"):
                    self.assertTrue(rest.startswith("PICTURE"))
                if what == "a URL":
                    self.assertTrue(word.startswith("https://"))
                if what == "a path":
                    self.assertEqual(word.count("/"), 2)
                    self.assertNotIn(":", word)
                if what == "a word with a solidus wider than the line":
                    self.assertNotIn(" ", word)
                    self.assertGreater(self.width(word, font, 1.0), line)
                # w:wordWrap off only where the label says so.
                wrap = case_p.find(f"{W}pPr/{W}wordWrap")
                if "w:wordWrap off" in what:
                    self.assertEqual(dict(wrap.attrib), {f"{W}val": "0"})
                else:
                    self.assertIsNone(wrap)
        # Every group of the issue and its comments.
        self.assertTrue({"and/or", "της/των", "и/или", "https://example.com/a/b", "2016/679",
                         "679/EU", "東/京", "和/或", "東/「京」", "東/（京）", "東/Ａ",
                         "한국/조선"} <= set(words))
        self.assertTrue(any("/-ών" in word for word in words))
        for what in ("a path", "a word with a solidus wider than the line",
                     "a solidus before a space", "a solidus before a tab",
                     "a solidus before a closing parenthesis",
                     "a solidus before an inline picture of 12 x 8 pt",
                     "a solidus before an em dash",
                     "Latin words joined by a solidus in a paragraph with w:wordWrap off"):
            self.assertIn(what, whats)
        self.assertEqual(scripts, ["Chinese"] * 5 + ["Hangul"])


class SpaceBeforeTopTwins(unittest.TestCase):
    """#616, item 2: E-space-before-top in modes 14, 12 and 11, with the mode-15 document's
    cases and, after them, sections that start on an odd and on an even page."""

    NOTE = " (in this mode the paragraph mark after the break may start this page)"

    def body(self, name):
        doc = next(doc for doc in DOCUMENTS if doc.name == name)
        parts = dict(rules.parts(doc))
        return doc, parts, ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")

    def label(self, element):
        return "".join(t.text or "" for t in element.iter(f"{W}t"))

    def test_twins(self):
        doc15, parts15, body15 = self.body("E-space-before-top")
        self.assertEqual(compat_mode(parts15), 15)
        self.assertNotIn(self.NOTE, self.label(body15))
        children15 = list(body15)
        # The mode-15 document ends with its last case's table, then the end and the section.
        self.assertEqual(self.label(children15[-2]), "End of the document.")
        for mode in (14, 12, 11):
            name = f"E-space-before-top-{mode}"
            with self.subTest(name=name):
                doc, parts, body = self.body(name)
                self.assertEqual(doc.mode, mode)
                self.assertEqual(compat_mode(parts), None if mode == 12 else mode)
                self.assertTrue(doc.purpose.startswith(doc15.purpose + "; "))
                self.assertTrue(doc.purpose.endswith(
                    "; sections that start on an odd and on an even page; in compatibility "
                    f"mode {mode}"))
                children = list(body)
                # The mode-15 document's cases, the note added to the labels it names.
                noted = []
                for k, (element, original) in enumerate(zip(children, children15[:-2])):
                    texts = list(element.iter(f"{W}t"))
                    for t in texts:
                        if (t.text or "").endswith(self.NOTE):
                            noted.append((k, t.text))
                            t.text = t.text[:-len(self.NOTE)]
                    self.assertEqual(ElementTree.tostring(element),
                                     ElementTree.tostring(original))
                # The notes are on the labels of the cases after a paragraph that ends in a
                # page break, and only there.
                breaks = [k for k in range(1, len(children15) - 2)
                          if children15[k].tag in (f"{W}p", f"{W}tbl")
                          and self.label(children15[k]).startswith("Case")
                          and children15[k - 1].tag == f"{W}p"
                          and [br.get(f"{W}type") for br in children15[k - 1].iter(f"{W}br")][-1:]
                          == ["page"]]
                self.assertEqual([k for k, _ in noted], breaks)
                self.assertEqual([text.split(":")[0] for _, text in noted],
                                 ["Case 2", "Case 6", "Case 7"])
                # Then section 2 ends, and sections 3 and 4 start with cases 9 and 10.
                extra = children[len(children15) - 2:]
                self.assertEqual([self.label(e) for e in extra[:-1]], [
                    "The last paragraph of section 2.",
                    "Case 9: first paragraph of section 3, which starts on an odd page "
                    "(w:type oddPage)",
                    "The last paragraph of section 3.",
                    "Case 10: first paragraph of section 4, which starts on an even page "
                    "(w:type evenPage)",
                    "End of the document.",
                ])
                sections = [e.find(f"{W}pPr/{W}sectPr") for e in extra[:-1]]
                self.assertEqual([s is not None for s in sections],
                                 [True, False, True, False, False])
                self.assertEqual(extra[-1].tag, f"{W}sectPr")
                kinds = [None if s.find(f"{W}type") is None else s.find(f"{W}type").get(
                    f"{W}val") for s in (sections[0], sections[2], extra[-1])]
                self.assertEqual(kinds, [None, "oddPage", "evenPage"])
                # Sections are counted: the one each case starts is the one after the sections
                # before it.
                all_sections = list(body.iter(f"{W}sectPr"))
                for k, number in ((1, 3), (3, 4)):
                    before = sum(1 for e in children[:len(children15) - 2 + k]
                                 for _ in e.iter(f"{W}sectPr"))
                    self.assertEqual(before + 1, number)
                self.assertEqual(len(all_sections), 4)
                # Cases 9 and 10 are formatted as the other cases: shaded, exact 20 pt lines,
                # 24 pt before.
                for case in (extra[1], extra[3]):
                    self.assertEqual(ElementTree.tostring(case.find(f"{W}pPr/{W}shd")),
                                     ElementTree.tostring(children15[0].find(f"{W}pPr/{W}shd")))
                    self.assertEqual(case.find(f"{W}pPr/{W}spacing").attrib,
                                     children15[0].find(f"{W}pPr/{W}spacing").attrib)


class VmlRelativeValues(unittest.TestCase):
    """Every VML shape positions itself from a value Word takes (#433): [MS-OI29500] lists
    them for Part 4, 19.1.2.1: (j) across and (m) down. Word drops any other value from its
    re-saved copy, as it dropped "paragraph" from every rule document that wrote it."""

    TAKEN = {
        "horizontal": {"margin", "page", "text", "char", "left-margin-area",
                       "right-margin-area", "inner-margin-area", "outer-margin-area"},
        "vertical": {"margin", "page", "text", "line", "top-margin-area",
                     "bottom-margin-area", "inner-margin-area", "outer-margin-area"},
    }

    def test_every_relative_position_is_one_word_takes(self):
        written = {"horizontal": set(), "vertical": set()}
        declaration = re.compile(rb"mso-position-(horizontal|vertical)-relative\s*:\s*([^;\"]*)")
        for doc in DOCUMENTS:
            for name, data in rules.parts(doc):
                for axis, value in declaration.findall(data):
                    axis, value = axis.decode(), value.decode()
                    with self.subTest(doc=doc.name, part=name, axis=axis):
                        self.assertIn(value, self.TAKEN[axis])
                    written[axis].add(value)
        # Every value Word takes is written somewhere, so the scan reads what is written.
        self.assertEqual(written, self.TAKEN)


OFFICE = "{urn:schemas-microsoft-com:office:office}"


def doc_named(name):
    return next(doc for doc in DOCUMENTS if doc.name == name)


def doc_part(doc, name):
    return ElementTree.fromstring(dict(rules.parts(doc))[name])


def run_defaults(doc):
    """The fonts and size in points of a document's default run properties."""
    r_pr = doc_part(doc, "word/styles.xml").find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
    fonts = r_pr.find(f"{W}rFonts")
    return ({fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia", "cs")},
            int(r_pr.find(f"{W}sz").get(f"{W}val")) / 2)


def compat(doc):
    """The legacy w:compat options of a document's settings and its compatibility mode."""
    element = doc_part(doc, "word/settings.xml").find(f"{W}compat")
    flags = [child.tag[len(W):] for child in element if child.tag != f"{W}compatSetting"]
    (mode,) = [s.get(f"{W}val") for s in element.findall(f"{W}compatSetting")
               if s.get(f"{W}name") == "compatibilityMode"]
    return flags, int(mode)


class RuleHMerge(unittest.TestCase):
    """#683: a horizontal rule in a table cell merged by w:hMerge over two and three grid
    columns, beside the same merge written with w:gridSpan; each label read against its
    table."""

    MERGE = re.compile(
        r"row 1 merges grid columns (\d) (and|to) (\d) \(([\d pt,]+); (\d+) pt together\) "
        r"with w:(hMerge|gridSpan)(.*?); row 2 has a cell in each column$")
    OWN = re.compile(r"; its column (\d) \((\d+) pt\) is a cell of its own")
    SINGLE = re.compile(r"a table of one column of (\d+) pt, as wide as grid columns (\d) "
                        r"(and|to) (\d) together, its one cell unmerged \(to compare\)$")

    def setUp(self):
        self.doc = doc_named("E-rule-hmerge")
        self.body = doc_part(self.doc, "word/document.xml").find(f"{W}body")

    def cases(self):
        """Each case's label, its table and whether its label starts a page."""
        children = list(self.body)
        out = []
        for i, child in enumerate(children):
            if child.tag == f"{W}p" and b14_text(child).startswith("Case "):
                n = len(out) + 1
                label = b14_text(child)
                self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
                self.assertIsNotNone(child.find(f"{W}pPr/{W}keepNext"), label)
                self.assertEqual(children[i + 1].tag, f"{W}tbl", label)
                self.assertEqual(b14_text(children[i + 2]), f"The paragraph after case {n:02d}.")
                # 12 pt after the case, so that the next label does not touch its table.
                self.assertEqual(children[i + 2].find(f"{W}pPr/{W}spacing").get(f"{W}after"),
                                 "240")
                page = child.find(f"{W}pPr/{W}pageBreakBefore") is not None
                out.append((label[len(f"Case {n:02d}: "):], children[i + 1], page))
        paragraphs = [child for child in children if child.tag == f"{W}p"]
        self.assertEqual(b14_text(paragraphs[-1]), "End of the document.")
        return out

    def rule(self, p, pct):
        """p holds only a rule as Word inserts it, with o:hrpct pct (None for none)."""
        self.assertEqual(b14_text(p), "")
        (rect,) = p.iter(f"{VML}rect")
        self.assertEqual([e.tag for e in p.iter() if e.tag in (f"{W}r", f"{VML}rect")],
                         [f"{W}r", f"{VML}rect"])
        self.assertEqual(b14_css(rect), {"width": "0", "height": "1.5pt"})
        self.assertEqual(rect.get(f"{OFFICE}hr"), "t")
        self.assertEqual(rect.get(f"{OFFICE}hrstd"), "t")
        self.assertEqual(rect.get(f"{OFFICE}hralign"), "center")
        self.assertEqual(rect.get(f"{OFFICE}hrpct"), pct)
        return rect.get("id")

    def holds(self, tc, text):
        """tc holds the two rules, at 100 % and as Word inserts them, then text."""
        paragraphs = tc.findall(f"{W}p")
        self.assertEqual(len(paragraphs), 3, text)
        ids = [self.rule(paragraphs[0], "1000"), self.rule(paragraphs[1], None)]
        self.assertEqual(b14_text(paragraphs[2]), text)
        return ids

    def grid(self, tbl):
        widths = [int(c.get(f"{W}w")) for c in tbl.findall(f"{W}tblGrid/{W}gridCol")]
        self.assertEqual(tbl.find(f"{W}tblPr/{W}tblLayout").get(f"{W}type"), "fixed")
        tbl_w = tbl.find(f"{W}tblPr/{W}tblW")
        self.assertEqual((tbl_w.get(f"{W}w"), tbl_w.get(f"{W}type")),
                         (str(sum(widths)), "dxa"))
        return widths

    def cells(self, tr):
        """Each cell of a row: (first column, columns spanned, w:tcW, w:hMerge value or None
        when not written, the cell)."""
        out, column = [], 1
        for tc in tr.findall(f"{W}tc"):
            span = tc.find(f"{W}tcPr/{W}gridSpan")
            span = 1 if span is None else int(span.get(f"{W}val"))
            tc_w = tc.find(f"{W}tcPr/{W}tcW")
            self.assertEqual(tc_w.get(f"{W}type"), "dxa")
            merge = tc.find(f"{W}tcPr/{W}hMerge")
            value = None if merge is None else merge.get(f"{W}val", "continue")
            out.append((column, span, int(tc_w.get(f"{W}w")), value, tc))
            column += span
        return out

    def own_cell(self, cell, grid):
        column, span, tc_w, merge, tc = cell
        self.assertEqual((span, merge, tc_w), (1, None, grid[column - 1]))
        return self.holds(tc, f"Column {column}, {grid[column - 1] / 20:g} pt")

    def test_cases(self):
        cases = self.cases()
        self.assertEqual(len(cases), 9)
        self.assertEqual([n for n, (_, _, page) in enumerate(cases, 1) if page], [3, 5, 7])
        ids, merges, grids = [], [], []
        for label, tbl, _ in cases[:6]:
            grid = self.grid(tbl)
            grids.append(grid)
            match = self.MERGE.fullmatch(label)
            self.assertIsNotNone(match, label)
            first, joined, last = int(match[1]), match[2], int(match[3])
            self.assertEqual(joined, "and" if last == first + 1 else "to", label)
            merged = grid[first - 1:last]
            self.assertEqual(match[4], ", ".join(f"{w / 20:g} pt" for w in merged), label)
            self.assertEqual(int(match[5]) * 20, sum(merged), label)
            kind, rest = match[6], match[7]
            own = [(int(k), int(w)) for k, w in self.OWN.findall(rest)]
            self.assertEqual(own, [(k, grid[k - 1] // 20) for k in range(1, len(grid) + 1)
                                   if not first <= k <= last], label)
            self.assertEqual(self.OWN.sub("", rest), {
                "hMerge": ", one cell that restarts the merge and "
                + {1: "one cell that continues it", 2: "two cells that continue it"}[
                    last - first],
                "gridSpan": f" {last - first + 1} in one cell (to compare)"}[kind], label)
            rows = tbl.findall(f"{W}tr")
            self.assertEqual(len(rows), 2, label)
            row = self.cells(rows[0])
            for cell in row:
                column, span, tc_w, merge, tc = cell
                if column == first:
                    # The merged cell: rules and the text that wraps.
                    ids += self.holds(tc, rules.MERGE_TEXT)
                    if kind == "hMerge":
                        self.assertEqual((span, merge, tc_w), (1, "restart", grid[column - 1]))
                    else:
                        self.assertEqual((span, merge, tc_w), (last - first + 1, None,
                                                               sum(merged)), label)
                elif first < column <= last:
                    # A cell that continues the merge: one empty paragraph.
                    self.assertEqual(kind, "hMerge", label)
                    self.assertEqual((span, merge, tc_w), (1, "continue", grid[column - 1]))
                    (p,) = tc.findall(f"{W}p")
                    self.assertEqual(list(p), [], label)
                else:
                    ids += self.own_cell(cell, grid)
            # The row covers the grid: the merged columns once, every other column once.
            self.assertEqual([c[0] for c in row if not first < c[0] <= last],
                             [k for k in range(1, len(grid) + 1) if not first < k <= last])
            self.assertEqual(sum(c[1] for c in row), len(grid), label)
            second = self.cells(rows[1])
            self.assertEqual([c[0] for c in second], list(range(1, len(grid) + 1)), label)
            for cell in second:
                ids += self.own_cell(cell, grid)
            merges.append((first, last, kind))
        # Each merge in both ways, the hMerge case first.
        self.assertEqual(merges, [(1, 2, "hMerge"), (1, 2, "gridSpan"), (2, 3, "hMerge"),
                                  (2, 3, "gridSpan"), (1, 3, "hMerge"), (1, 3, "gridSpan")])
        self.assertEqual(grids, [rules.MERGE_GRID] * 6)
        singles = []
        for label, tbl, _ in cases[6:]:
            match = self.SINGLE.fullmatch(label)
            self.assertIsNotNone(match, label)
            first, joined, last = int(match[2]), match[3], int(match[4])
            self.assertEqual(joined, "and" if last == first + 1 else "to", label)
            grid = self.grid(tbl)
            self.assertEqual(grid, [int(match[1]) * 20], label)
            self.assertEqual(grid, [sum(rules.MERGE_GRID[first - 1:last])], label)
            (row,) = tbl.findall(f"{W}tr")
            ((column, span, tc_w, merge, tc),) = self.cells(row)
            self.assertEqual((column, span, tc_w, merge), (1, 1, grid[0], None), label)
            ids += self.holds(tc, rules.MERGE_TEXT)
            singles.append((first, last))
        # A one-column table as wide as each merged cell.
        self.assertEqual(singles, [m[:2] for m in merges[::2]])
        self.assertEqual(len(ids), len(set(ids)))

    def test_purpose_and_settings(self):
        purpose = self.doc.purpose
        self.assertIn("columns of " + ", ".join(f"{w / 20:g}" for w in rules.MERGE_GRID[:-1])
                      + f" and {rules.MERGE_GRID[-1] / 20:g} pt", purpose)
        self.assertIn("1.5 pt tall, at 100 % with o:hrpct 1000", purpose)
        self.assertIn("merged across two and three grid columns", purpose)
        self.assertEqual(run_defaults(self.doc), ({"Liberation Sans"}, 11))
        self.assertTrue(purpose.endswith("Liberation Sans"))
        self.assertEqual(compat(self.doc), ([], 15))
        # No run or paragraph mark sets a font or size of its own.
        self.assertEqual([e for e in self.body.iter() if e.tag in (f"{W}rPr", f"{W}sz")], [])

    def test_refuses_another_merge(self):
        with self.assertRaisesRegex(ValueError, "vMerge is not a way to merge cells"):
            rules.merge_table(1, (1, 2), "vMerge", rules.MERGE_GRID)


class ObjectLineHeight(unittest.TestCase):
    """#684: inline pictures 1 to 20 pt tall alone in a paragraph, with and without the
    compat option noLeading, in modes 15 and 14; each label read against its markup."""

    NAMES = {("E-object-line-height", 15, False), ("E-object-line-height-noleading", 15, True),
             ("E-object-line-height-14", 14, False),
             ("E-object-line-height-noleading-14", 14, True)}
    PICTURE = re.compile(r"the next paragraph holds only an inline picture (\d+) pt wide and "
                         r"([\d.]+) pt tall")
    EMPTY = "the next paragraph is empty (to compare)"
    LIBERATION = CARLITO.parents[1] / "liberation" / "LiberationSans-Regular.ttf"

    def docs(self):
        found = [doc for doc in DOCUMENTS if doc.name.startswith("E-object-line-")]
        self.assertEqual({(doc.name, doc.mode, "noLeading" in doc.compat_flags)
                          for doc in found}, self.NAMES)
        return found

    def metrics(self):
        """Liberation Sans 11 pt: its ascent, its line without the line gap, the gap."""
        ascent, descent = win_metrics(self.LIBERATION, 11)
        tables = font_tables(self.LIBERATION)
        (units,) = struct.unpack(">H", tables[b"head"][18:20])
        hhea_ascent, hhea_descent, gap = struct.unpack(">hhh", tables[b"hhea"][4:10])
        # The hhea line is the Windows one and the gap: the gap is all Word's leading.
        self.assertEqual((hhea_ascent * 11 / units, -hhea_descent * 11 / units),
                         (ascent, descent))
        return ascent, ascent + descent, gap * 11 / units

    def cases(self, doc):
        """Each case of a document: its label and the paragraph between the label and the
        paragraph after it."""
        body = doc_part(doc, "word/document.xml").find(f"{W}body")
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(len(paragraphs) % 3, 1)
        self.assertEqual(b14_text(paragraphs[-1]), "End of the document.")
        self.assertEqual([e.tag for e in body][-1], f"{W}sectPr")
        self.assertEqual(len(list(body)), len(paragraphs) + 1)
        out = []
        for n, k in enumerate(range(0, len(paragraphs) - 1, 3), 1):
            label, middle, after = paragraphs[k:k + 3]
            self.assertTrue(b14_text(label).startswith(f"Case {n:02d}: "))
            self.assertEqual(b14_text(after), f"The paragraph after case {n:02d}.")
            for p in (label, middle):
                self.assertEqual([e.tag for e in p.find(f"{W}pPr")], [f"{W}keepNext"])
            self.assertIsNone(after.find(f"{W}pPr"))
            out.append((b14_text(label)[len(f"Case {n:02d}: "):], middle))
        return out

    def test_cases(self):
        for doc in self.docs():
            sizes, ids = [], []
            cases = self.cases(doc)
            embeds = {rel.get("Id"): rel.get("Target") for rel in doc_part(
                doc, "word/_rels/document.xml.rels")}
            for label, middle in cases:
                if label == self.EMPTY:
                    self.assertEqual(list(middle)[1:], [], doc.name)
                    sizes.append(None)
                    continue
                match = self.PICTURE.fullmatch(label)
                self.assertIsNotNone(match, label)
                runs = middle.findall(f"{W}r")
                self.assertEqual(len(runs), 1, label)
                self.assertEqual([e.tag for e in runs[0]], [f"{W}drawing"], label)
                self.assertEqual(b14_text(middle), "", label)
                (inline,) = middle.iter(f"{WP}inline")
                size = (int(match[1]) * EMU_PT, round(float(match[2]) * EMU_PT))
                extent = inline.find(f"{WP}extent")
                self.assertEqual((int(extent.get("cx")), int(extent.get("cy"))), size, label)
                ext = inline.find(f".//{PIC}spPr/{DML}xfrm/{DML}ext")
                self.assertEqual((int(ext.get("cx")), int(ext.get("cy"))), size, label)
                for side in "TBLR":
                    self.assertEqual(inline.get(f"dist{side}"), "0", label)
                blip = inline.find(f".//{DML}blip")
                self.assertEqual(embeds[blip.get(f"{REL_ID}embed")], "media/image1.png")
                ids.append(inline.find(f"{WP}docPr").get("id"))
                sizes.append(float(match[2]))
            # Empty paragraphs first and last, the pictures between them in growing order.
            self.assertEqual(sizes, [None, *rules.OBJECT_LINE_SIZES, None], doc.name)
            self.assertEqual(len(ids), len(set(ids)))
            self.assertEqual([name for name, _ in doc.media], ["image1.png"])

    def test_lines_meet(self):
        # The document defaults give single lines with no space between paragraphs, and no
        # paragraph or run sets its own font, size or spacing.
        for doc in self.docs():
            default = doc_part(doc, "word/styles.xml").find(
                f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}spacing")
            self.assertEqual({k[len(W):]: v for k, v in default.attrib.items()},
                             {"after": "0", "line": "240", "lineRule": "auto"})
            body = doc_part(doc, "word/document.xml").find(f"{W}body")
            self.assertEqual([e.tag for e in body.iter() if e.tag in (
                f"{W}rPr", f"{W}spacing", f"{W}pStyle", f"{W}rStyle")], [], doc.name)
            self.assertEqual(run_defaults(doc), ({"Liberation Sans"}, 11))

    def test_settings_and_purpose(self):
        ascent, line, gap = self.metrics()
        for doc in self.docs():
            flags, mode = compat(doc)
            no_leading = "-noleading" in doc.name
            self.assertEqual(flags, ["noLeading"] if no_leading else [], doc.name)
            self.assertEqual(mode, 14 if doc.name.endswith("-14") else 15, doc.name)
            purpose = doc.purpose
            self.assertIn(f"Liberation Sans 11 pt, its ascent {ascent:.2f} pt and its line "
                          f"{line + gap:.2f} pt with its line gap of {gap:.2f} pt, "
                          f"{line:.2f} pt without", purpose)
            listed = ", ".join(f"{s:g}" for s in rules.OBJECT_LINE_SIZES[:-1])
            self.assertIn(f"72 pt wide and {listed} or {rules.OBJECT_LINE_SIZES[-1]:g} pt tall",
                          purpose)
            self.assertEqual("noLeading" in purpose, no_leading, doc.name)
            self.assertEqual(f"compatibility mode {mode}" in purpose, mode != 15, doc.name)
            self.assertEqual("re-saved copy shows whether Word keeps the option" in purpose,
                             no_leading and mode == 15, doc.name)

    def test_sizes_lie_around_the_marks_line(self):
        # Below the mark's ascent, between it and its line without the gap, between that and
        # the line with it, and above.
        ascent, line, gap = self.metrics()
        sizes = rules.OBJECT_LINE_SIZES
        self.assertEqual(sorted(sizes), list(sizes))
        for low, high in ((0, ascent), (ascent, line), (line, line + gap),
                          (line + gap, float("inf"))):
            self.assertGreaterEqual(len([s for s in sizes if low < s < high]), 2, (low, high))

    def test_mode_14_keeps_the_option_word_drops_in_mode_15(self):
        # What the mode 14 document's purpose says, from Word's re-saved copies.
        def flags(name):
            path = SCRIPTS.parent / f"tests/corpus/resaved/word-rules/{name}.docx"
            with zipfile.ZipFile(path) as archive:
                settings = ElementTree.fromstring(archive.read("word/settings.xml"))
            return [c.tag[len(W):] for c in settings.find(f"{W}compat")
                    if c.tag != f"{W}compatSetting"]

        self.assertEqual(flags("E-tab-hanging-noindenttab-14"),
                         ["doNotUseIndentAsNumberingTabStop"])
        self.assertEqual(flags("E-tab-hanging-noindenttab"), [])
        doc = doc_named("E-object-line-height-noleading-14")
        self.assertIn("such as doNotUseIndentAsNumberingTabStop", doc.purpose)



def cmap_codes(path, platform, encoding):
    """The characters a font's cmap subtable of format 4 or 12 maps to a glyph other than 0,
    or None when the font has no such subtable."""
    cmap = font_tables(path)[b"cmap"]
    (subtables,) = struct.unpack(">H", cmap[2:4])
    for i in range(subtables):
        found = struct.unpack(">HHI", cmap[4 + 8 * i: 12 + 8 * i])
        if found[:2] == (platform, encoding):
            sub = cmap[found[2]:]
            break
    else:
        return None
    (fmt,) = struct.unpack(">H", sub[0:2])
    codes = set()
    if fmt == 12:
        (groups,) = struct.unpack(">I", sub[12:16])
        for g in range(groups):
            first, last, glyph = struct.unpack(">III", sub[16 + 12 * g: 28 + 12 * g])
            codes.update(code for code in range(first, last + 1) if glyph + code - first)
        return codes
    if fmt != 4:
        raise AssertionError(f"cmap subtable of format {fmt}")
    segments = struct.unpack(">H", sub[6:8])[0] // 2
    ends = struct.unpack(f">{segments}H", sub[14: 14 + 2 * segments])
    at = 16 + 2 * segments
    starts = struct.unpack(f">{segments}H", sub[at: at + 2 * segments])
    deltas = struct.unpack(f">{segments}h", sub[at + 2 * segments: at + 4 * segments])
    ranges_at = at + 4 * segments
    ranges = struct.unpack(f">{segments}H", sub[ranges_at: ranges_at + 2 * segments])
    for k in range(segments):
        for code in range(starts[k], ends[k] + 1):
            if ranges[k] == 0:
                glyph = (code + deltas[k]) & 0xFFFF
            else:
                place = ranges_at + 2 * k + ranges[k] + 2 * (code - starts[k])
                (glyph,) = struct.unpack(">H", sub[place: place + 2])
                glyph = (glyph + deltas[k]) & 0xFFFF if glyph else 0
            if glyph and code != 0xFFFF:
                codes.add(code)
    return codes


def cmap_subtables(path):
    """The (platform, encoding) of every cmap subtable of a font."""
    cmap = font_tables(path)[b"cmap"]
    (subtables,) = struct.unpack(">H", cmap[2:4])
    return [struct.unpack(">HH", cmap[4 + 8 * i: 8 + 8 * i]) for i in range(subtables)]


def paragraph_runs(p):
    """Each run of a paragraph: its w:rPr's fonts of the four slots and size in points (None
    for a run without w:rPr), its text and whether it holds a w:tab."""
    found = []
    for r in p.findall(f"{W}r"):
        r_pr = r.find(f"{W}rPr")
        props = None
        if r_pr is not None:
            fonts = r_pr.find(f"{W}rFonts")
            sizes = {r_pr.find(f"{W}{tag}").get(f"{W}val") for tag in ("sz", "szCs")}
            (size,) = sizes
            props = ({fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia", "cs")},
                     int(size) / 2)
        found.append((props, "".join(t.text or "" for t in r.iter(f"{W}t")),
                      r.find(f"{W}tab") is not None))
    return found


class TabLineHeight(unittest.TestCase):
    """#687: tabs in Officewright Test Symbol, Noto Sans and Calibri at 11 and 20 pt in lines
    of Calibri 11 pt text, alone on their lines, and an x in each font and size in place of
    the tab; each label read against its markup and the fonts' character maps."""

    TAB = re.compile(r"tab in (.+) (\d+) pt, (no|dot) leader( \(to compare\))?")
    ALONE = re.compile(r"only a tab in (.+) (\d+) pt, no leader")
    X = re.compile(r"an x in (.+) (\d+) pt(, the symbol code F078)? \(to compare\)")
    SYMBOL = CARLITO.parents[2] / "fonts-word/test-symbol/OfficewrightTestSymbol-Regular.ttf"

    def setUp(self):
        self.doc = doc_named("E-tab-line-height")
        self.body = doc_part(self.doc, "word/document.xml").find(f"{W}body")

    def cases(self):
        """Each case's label without its number, its line's paragraph and whether its label
        starts a page."""
        paragraphs = self.body.findall(f"{W}p")
        self.assertEqual(b14_text(paragraphs[-1]), "End of the document.")
        self.assertEqual(len(paragraphs) % 2, 1)
        out = []
        for n, k in enumerate(range(0, len(paragraphs) - 1, 2), 1):
            label, line = paragraphs[k:k + 2]
            text_ = b14_text(label)
            self.assertTrue(text_.startswith(f"Case {n:02d}: "), text_)
            self.assertEqual([r[0] for r in paragraph_runs(label)], [None], text_)
            page = label.find(f"{W}pPr/{W}pageBreakBefore") is not None
            out.append((text_[len(f"Case {n:02d}: "):], line, page))
        return out

    def stop(self, line):
        (stop,) = line.find(f"{W}pPr/{W}tabs")
        self.assertEqual((stop.get(f"{W}val"), stop.get(f"{W}pos")), ("left", "4320"))
        return stop.get(f"{W}leader")

    def test_cases(self):
        found = []
        for label, line, page in self.cases():
            runs = paragraph_runs(line)
            leader = self.stop(line)
            if match := self.TAB.fullmatch(label):
                font, size = match[1], int(match[2])
                self.assertEqual(leader, None if match[3] == "no" else "dot", label)
                self.assertEqual(runs, [(None, "Text before the tab", False),
                                        (({font}, size), "", True),
                                        (None, "text after the tab", False)], label)
                self.assertEqual(match[4] is not None, (font, size) == ("Calibri", 11), label)
                found.append(("tab", font, size, leader))
            elif match := self.ALONE.fullmatch(label):
                font, size = match[1], int(match[2])
                self.assertIsNone(leader, label)
                self.assertEqual(runs, [(({font}, size), "", True)], label)
                found.append(("alone", font, size, leader))
            else:
                match = self.X.fullmatch(label)
                self.assertIsNotNone(match, label)
                font, size = match[1], int(match[2])
                self.assertIsNone(leader, label)
                symbol = font == rules.SYMBOL_FONT
                self.assertEqual(match[3] is not None, symbol, label)
                self.assertEqual(runs, [(None, "Text before the x ", False),
                                        (({font}, size), "" if symbol else "x", False),
                                        (None, " text after", False)], label)
                found.append(("x", font, size, leader))
            self.assertEqual(page, found[-1][0] != "tab" and found[-2][0] == "tab", label)
        fonts = ("Officewright Test Symbol", "Noto Sans", "Calibri")
        self.assertEqual(found, [("tab", f, s, leader) for f in fonts for s in (11, 20)
                                 for leader in (None, "dot")]
                         + [("alone", f, 20, None) for f in fonts]
                         + [("x", f, s, None) for f in fonts for s in (11, 20)
                            if (f, s) != ("Calibri", 11)])

    def test_fonts_have_no_tab_character(self):
        # Test Symbol: one character map, a symbol one, without U+0009 or the code F009, but
        # with F078 for its x.
        self.assertEqual(cmap_subtables(self.SYMBOL), [(3, 0)])
        symbol = cmap_codes(self.SYMBOL, 3, 0)
        self.assertTrue({9, 0xF009}.isdisjoint(symbol))
        self.assertIn(0xF078, symbol)
        # Noto Sans, the TrueType build Word has: Unicode character maps without U+0009.
        for encoding in (1, 10):
            codes = cmap_codes(NOTO_TRUETYPE, 3, encoding)
            self.assertIn(ord("x"), codes)
            self.assertNotIn(9, codes)
        # No Windows character map of a test font maps U+0009.
        root = CARLITO.parents[2]
        fonts = sorted([*root.glob("fonts/*/*.ttf"), *root.glob("fonts/*/*.otf"),
                        *root.glob("fonts-word/*/*.ttf")])
        self.assertGreater(len(fonts), 20)
        for path in fonts:
            for platform, encoding in cmap_subtables(path):
                if platform == 3:
                    self.assertNotIn(9, cmap_codes(path, platform, encoding), path.name)

    def test_noto_sans_is_taller_than_calibri(self):
        # The comment's claim: a line of Noto Sans, and of Test Symbol, made from it, is
        # taller than one of Calibri (Carlito, its twin) at the same size.
        for font in (NOTO_TRUETYPE, self.SYMBOL):
            for size in (11, 20):
                self.assertGreater(sum(win_metrics(font, size)), carlito_line_height(size))

    def test_pages_hold_their_cases(self):
        # Every case on the page it starts on, even if Word gives each case's line the height
        # of the tallest font on it; the label lines and the last one in Calibri 11 pt.
        def line(font, size):
            path = {"Calibri": CARLITO, "Noto Sans": NOTO_TRUETYPE,
                    rules.SYMBOL_FONT: self.SYMBOL}[font]
            return max(carlito_line_height(11), sum(win_metrics(path, size)))

        pages = [[], []]
        for label, line_p, page in self.cases():
            pages[pages[1] != [] or page].append(label)
        heights = []
        for labels in pages:
            total = 0
            for label in labels:
                match = (self.TAB.fullmatch(label) or self.ALONE.fullmatch(label)
                         or self.X.fullmatch(label))
                total += carlito_line_height(11) + line(match[1], int(match[2]))
            heights.append(total)
        heights[1] += carlito_line_height(11)
        self.assertEqual([len(labels) for labels in pages], [12, 8])
        for total in heights:
            self.assertLess(total, (rules.PAGE_H - 2 * rules.MARGIN) / 20)

    def test_purpose_and_settings(self):
        self.assertEqual(run_defaults(self.doc), ({"Calibri"}, 11))
        self.assertEqual(compat(self.doc), ([], 15))
        purpose = self.doc.purpose
        for claim in ("a tab in Officewright Test Symbol, whose only character map is a "
                      "symbol one", "in Noto Sans, whose Unicode character maps have no "
                      "U+0009 either", "at 11 and 20 pt, without and with a dot leader to a "
                      "left stop at 216 pt", "lines holding only such a tab at 20 pt",
                      "from a new page", "which has the stop too"):
            self.assertIn(claim, purpose)
        for label, _, _ in self.cases():
            self.assertLess(carlito_width(f"Case 00: {label}") + 12, rules.TEXT_W / 20, label)



class HeaderCutRoom(unittest.TestCase):
    """#548: headers that leave the body 15 to 19 pt, on A4, A5 and A3, with and without a
    footer, under a document grid of 18 pt and of 24 pt; each label read against its
    section, header and footer."""

    LABEL = re.compile(r"Case (\d\d): (A[345]), header (\d+) at ([\d.]+) pt, "
                       r"(?:footer (\d+)|no footer), (?:grid (\d+) pt, )?(\d+) pt left")
    # ISO 216 sizes in millimetres, in twips as Word writes them.
    MM = {"A3": (297, 420), "A4": (210, 297), "A5": (148, 210)}

    def setUp(self):
        self.doc = doc_named("E-header-cut-room")
        self.parts = dict(rules.parts(self.doc))
        self.body = ElementTree.fromstring(self.parts["word/document.xml"]).find(f"{W}body")

    def sections(self):
        """Each section's label, w:sectPr and header and footer parts by kind."""
        targets = {r.get("Id"): r.get("Target") for r in ElementTree.fromstring(
            self.parts["word/_rels/document.xml.rels"])}
        paragraphs = self.body.findall(f"{W}p")
        found = []
        for k, p in enumerate(paragraphs):
            sect = p.find(f"{W}pPr/{W}sectPr")
            if k == len(paragraphs) - 1:
                self.assertIsNone(sect)
                sect = self.body.find(f"{W}sectPr")
            # One paragraph to a section: its label, one line of exact 12 pt.
            self.assertIsNotNone(sect, b14_text(p))
            spacing = p.find(f"{W}pPr/{W}spacing")
            self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                             ("240", "exact"))
            stories = {}
            for ref in sect:
                if ref.tag in (f"{W}headerReference", f"{W}footerReference"):
                    self.assertEqual(ref.get(f"{W}type"), "default")
                    stories[ref.tag[len(W):-len("Reference")]] = ElementTree.fromstring(
                        self.parts["word/" + targets[ref.get(f"{REL_ID}id")]])
            found.append((b14_text(p), sect, stories))
        return found

    def lines(self, story, kind):
        """The number of lines of a header or footer: one paragraph of exact 12 pt lines,
        <kind> line 1 to n."""
        (p,) = list(story)
        self.assertEqual(p.tag, f"{W}p")
        spacing = p.find(f"{W}pPr/{W}spacing")
        self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                         ("240", "exact"))
        found = b14_lines(p)
        self.assertEqual([t for t, _ in found],
                         [f"{kind} line {k}" for k in range(1, len(found) + 1)])
        return len(found)

    def test_sections(self):
        groups = []
        for n, (label, sect, stories) in enumerate(self.sections(), 1):
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            self.assertEqual(int(match[1]), n)
            page, count, distance = match[2], int(match[3]), float(match[4])
            footer, room = int(match[5] or 0), int(match[7])
            # The grid's pitch: 18 pt, which Word writes and the label leaves unsaid, or the
            # label's.
            (grid,) = sect.findall(f"{W}docGrid")
            self.assertEqual(grid.attrib, {f"{W}linePitch": str(int(match[6] or 18) * 20)},
                             label)
            pitch = int(grid.get(f"{W}linePitch"))
            size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
            width, height = int(size.get(f"{W}w")), int(size.get(f"{W}h"))
            self.assertEqual((width, height),
                             tuple(round(mm * 1440 / 25.4) for mm in self.MM[page]), label)
            top, bottom = int(mar.get(f"{W}top")), int(mar.get(f"{W}bottom"))
            self.assertEqual((top, bottom), (1440, 1440), label)
            self.assertEqual(int(mar.get(f"{W}header")), round(distance * 20), label)
            # Every header 30 to 41 pt from the top edge, whatever its group.
            self.assertTrue(30 <= distance <= 41, label)
            self.assertEqual(int(mar.get(f"{W}footer")), 708, label)
            # The label one line of its section, with 12 pt to spare.
            sides = int(mar.get(f"{W}left")) + int(mar.get(f"{W}right"))
            self.assertLess(carlito_width(label) + 12, (width - sides) / 20, label)
            # Every section has a footer of its own: one without a footer an empty one, so
            # that it does not show the previous section's (#763).
            self.assertEqual(set(stories), {"header", "footer"}, label)
            self.assertEqual(self.lines(stories["header"], "header"), count, label)
            if footer:
                self.assertEqual(self.lines(stories["footer"], "footer"), footer, label)
            else:
                # The empty footer: one paragraph and nothing else, of one exact 12 pt line
                # with no space or border around it, so that it ends within the bottom
                # margin and leaves the body's room as the label gives it.
                (empty,) = list(stories["footer"])
                self.assertEqual(empty.tag, f"{W}p", label)
                self.assertEqual(b14_text(empty), "", label)
                self.assertEqual([e.tag for e in empty.iter()
                                  if e.tag in (f"{W}r", f"{W}drawing", f"{W}pict")], [], label)
                spacing = empty.find(f"{W}pPr/{W}spacing")
                self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                                 ("240", "exact"), label)
                self.assertEqual({spacing.get(f"{W}before"), spacing.get(f"{W}after")} - {"0"},
                                 {None}, label)
                self.assertIsNone(empty.find(f"{W}pPr/{W}pBdr"), label)
                self.assertLessEqual(708 + 240, bottom, label)
            # The room: from the header's end to the footer's top, or to the bottom margin.
            body_end = height - (708 + 240 * footer if footer else bottom)
            self.assertEqual(body_end - round(distance * 20) - 240 * count, room * 20, label)
            # A footer reaches above the bottom margin; every header and footer is taller
            # than 0.4 of its page.
            if footer:
                self.assertLess(body_end, height - bottom, label)
            for lines_ in (count, footer) if footer else (count,):
                self.assertGreater(240 * lines_, 0.4 * height, label)
            groups.append(((page, count, footer, pitch), room))
        rooms = [15, 16, 17, 18, 19]
        self.assertEqual(groups, [(group, room) for group in [
            ("A4", 30, 33, 360), ("A4", 60, 0, 360), ("A5", 39, 0, 360), ("A5", 22, 20, 360),
            ("A3", 89, 0, 360), ("A4", 60, 0, 480)] for room in rooms])
        # A grid line of 18 pt lies among the rooms, one of 24 pt above them all, so that
        # under it one grid line and a fixed amount give different switches.
        self.assertTrue(20 * min(rooms) <= 360 <= 20 * max(rooms))
        self.assertGreater(480, 20 * max(rooms))

    def test_purpose(self):
        purpose = self.doc.purpose
        for claim in ("15, 16, 17, 18 and 19 pt, set by the header's distance from the top "
                      "edge, 30 to 41 pt", "on A4 under a footer of 33 lines and without a "
                      "footer", "on A5 without a footer and under a footer of 20 lines",
                      "on A3 without a footer, under a document grid of 18 pt (w:linePitch "
                      "360)", "on A4 without a footer under a grid of 24 pt (w:linePitch 480)",
                      "exact 12 pt lines", "a grid other than 18 pt",
                      "a section without a footer has an empty one of its own"):
            self.assertIn(claim, purpose)
        self.assertEqual(compat(self.doc), ([], 15))



def reference_lines(name):
    """The text of every line of a word-rules document's Word reference, page by page."""
    path = SCRIPTS.parent / f"tests/corpus/reference/word-rules/{name}/geometry.json"
    pages = json.loads(path.read_text(encoding="utf-8"))["pages"]
    return [" ".join(w["text"] for w in line["words"]) for page in pages
            for line in page.get("lines", [])]


def roman_numeral(number):
    """Word's Roman numeral of a number: an M for every thousand, then subtractive pairs."""
    out = "M" * (number // 1000)
    number %= 1000
    for value, letters in ((900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"),
                           (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"),
                           (1, "I")):
        while number >= value:
            out += letters
            number -= value
    return out


class NumberFormatsRoman(unittest.TestCase):
    """#546: page numbers in ROMAN, roman and Arabic from 10001 to 64000; each label read
    against its section and fields, and the comment's bounds against Word's references."""

    LABEL = re.compile(r"Case (\d\d): page numbers restarted at (\d+), a numeral of (\d+) "
                       r"letters")
    SWITCHES = ("ROMAN", "roman", "Arabic")

    def setUp(self):
        self.doc = doc_named("E-number-formats-roman")
        self.body = doc_part(self.doc, "word/document.xml").find(f"{W}body")

    def sections(self):
        """Each section's paragraphs and its w:sectPr."""
        found, current = [], []
        paragraphs = self.body.findall(f"{W}p")
        for k, p in enumerate(paragraphs):
            current.append(p)
            sect = p.find(f"{W}pPr/{W}sectPr")
            if k == len(paragraphs) - 1:
                self.assertIsNone(sect)
                sect = self.body.find(f"{W}sectPr")
            if sect is not None:
                found.append((current, sect))
                current = []
        return found

    def test_sections(self):
        starts, widths = [], []
        for n, (paragraphs, sect) in enumerate(self.sections(), 1):
            label, *fields = paragraphs
            match = self.LABEL.fullmatch(b14_text(label))
            self.assertIsNotNone(match, b14_text(label))
            self.assertEqual(int(match[1]), n)
            start, letters = int(match[2]), int(match[3])
            self.assertEqual(len(roman_numeral(start)), letters, b14_text(label))
            numbers = sect.find(f"{W}pgNumType")
            self.assertEqual(numbers.attrib, {f"{W}start": str(start)})
            # A3 in landscape, its text column 1046.6 pt wide.
            width, height, left, right, _, _ = b14_geometry(sect)
            self.assertEqual((width, height), (1190.55, 841.9))
            column = width - left - right
            self.assertAlmostEqual(column, 1046.55)
            self.assertEqual(len(fields), len(self.SWITCHES))
            results = {"ROMAN": roman_numeral(start), "roman": roman_numeral(start).lower(),
                       "Arabic": str(start)}
            lines_ = [b14_text(label)]
            for p, switch in zip(fields, self.SWITCHES):
                instr = f"PAGE \\* {switch}"
                (simple,) = p.findall(f"{W}fldSimple")
                self.assertEqual(simple.get(f"{W}instr"), f" {instr} ")
                (before,) = p.findall(f"{W}r")
                self.assertEqual(b14_text(before), f"{instr}: ")
                lines_.append(f"{instr}: {results[switch]}")
            # Every line, the numeral the field shows included, fits the column in Carlito,
            # Calibri's twin, with 12 pt to spare, so that no numeral is broken.
            for line in lines_:
                self.assertLess(carlito_width(line) + 12, column, line)
                widths.append((carlito_width(line), line))
            starts.append(start)
        self.assertEqual(starts, rules.ROMAN_STARTS)
        # The comment's longest line: the 75 letters of 63888 in ROMAN.
        self.assertEqual(max(widths)[1], f"PAGE \\* ROMAN: {roman_numeral(63888)}")
        self.assertEqual(len(roman_numeral(63888)), 75)

    def test_cases_bisect_the_range(self):
        starts = rules.ROMAN_STARTS
        self.assertEqual(starts, sorted(set(starts)))
        # Between the 10000 Word writes and the 64999 it does not, as its references show.
        lines = reference_lines("E-number-formats-letters")
        self.assertIn("Case 08: page numbers restarted at 10000", lines)
        self.assertIn(f"PAGE \\* ROMAN: {'M' * 10}", lines)
        self.assertIn(f"PAGE \\* ROMAN: {roman_numeral(1664)}", lines)
        lines = reference_lines("E-number-formats-limits")
        at = lines.index("Case 13: page numbers restarted at 64999")
        self.assertEqual(lines[at + 1], "PAGE \\* ROMAN: Error! Number cannot be represented "
                                        "in specified format.")
        self.assertEqual((starts[0], starts[-1]), (10001, 64000))
        self.assertTrue(all(10000 < s < 64999 for s in starts))
        # Round thousands at least every 8000; 16384 and 32768, powers of two, and the
        # numbers below them.
        thousands = [s for s in starts if s % 1000 == 0]
        self.assertTrue(all(b - a <= 8000 for a, b in zip(thousands, thousands[1:])))
        for power in (14, 15):
            self.assertIn(2 ** power, starts)
            self.assertIn(2 ** power - 1, starts)
        # Numerals longer than those of larger round thousands: a limit on the length and
        # one on the number give different switches.
        longer = {16383: (20000, 24000), 31888: (32000, 36000, 40000), 63888: (64000,)}
        for number, larger in longer.items():
            self.assertIn(number, starts)
            for other in larger:
                self.assertIn(other, thousands)
                self.assertGreater(other, number)
                self.assertGreater(len(roman_numeral(number)), len(roman_numeral(other)))
        self.assertEqual([s for s in starts if s % 1000 and s not in (16384, 32768, 32767)],
                         [10001, 16383, 31888, 63888])

    def test_purpose(self):
        purpose = self.doc.purpose
        for claim in ("PAGE fields in ROMAN, roman and Arabic at page numbers from 10001 to "
                      "64000", "between the 10000 Word writes and the 64999 it does not",
                      "the powers of two 16384 and 32768 and the numbers below them",
                      "16383, 31888 and 63888, whose numerals are longer than those of 20000 "
                      "and 24000, of 32000 to 40000 and of 64000",
                      "each label gives the numeral's length",
                      "A3 pages in landscape, whose text column holds every numeral on its "
                      "line unbroken"):
            self.assertIn(claim, purpose)
        self.assertEqual(compat(self.doc), ([], 15))

    def test_roman(self):
        # The generator's numerals are Word's, as the references show them and as the test's
        # own reckoning gives them.
        lines = reference_lines("E-number-formats-letters")
        for start in (520, 780, 781, 1040, 1300, 1664, 5000, 10000):
            self.assertIn(f"PAGE \\* ROMAN: {rules.roman(start)}", lines)
        for number in list(range(1, 4000)) + rules.ROMAN_STARTS:
            self.assertEqual(rules.roman(number), roman_numeral(number), number)



def png_level(png):
    """The grey level of the first pixel of a stored PNG the generator wrote."""
    at = png.index(b"IDAT")
    (size,) = struct.unpack(">I", png[at - 4:at])
    return zlib.decompress(png[at + 4:at + 4 + size])[1]


LIBERATION = CARLITO.parents[1] / "liberation/LiberationSans-Regular.ttf"


def b19_text(element):
    return "".join(t.text or "" for t in element.iter(f"{W}t"))


def b19_paragraph(p):
    """A paragraph of the columns documents: its lines, each line's exact height in points,
    the space before and after it in points, whether widow control and keep lines are on,
    its justification, and the breaks of its runs as (type, lines of text before it)."""
    lines, breaks = [""], []
    for r in p.findall(f"{W}r"):
        for child in r:
            if child.tag == f"{W}t":
                lines[-1] += child.text or ""
            elif child.tag == f"{W}br":
                kind = child.get(f"{W}type")
                if kind is None:
                    lines.append("")
                else:
                    breaks.append((kind, "".join(lines)))
    props = p.find(f"{W}pPr")
    spacing = props.find(f"{W}spacing")
    assert spacing.get(f"{W}lineRule") == "exact"
    widow = props.find(f"{W}widowControl")
    jc = props.find(f"{W}jc")
    return {"lines": lines, "height": int(spacing.get(f"{W}line")) / 20,
            "before": int(spacing.get(f"{W}before", "0")) / 20,
            "after": int(spacing.get(f"{W}after", "0")) / 20,
            "widow": widow is None or widow.get(f"{W}val") != "0",
            "keep": props.find(f"{W}keepLines") is not None,
            "jc": None if jc is None else jc.get(f"{W}val"), "breaks": breaks,
            "rules": [rect.get(f"{B19_O}hrpct") for rect in p.iter(f"{B19_V}rect")
                      if rect.get(f"{B19_O}hr") == "t"]}


B19_V = "{urn:schemas-microsoft-com:vml}"
B19_O = "{urn:schemas-microsoft-com:office:office}"


def b19_sections(name):
    """Each section of a document: its start type, columns (number, space in points, line
    between, w:equalWidth and the w:col as (width, space) in points), page (width, height,
    orientation), margins (top, right, bottom, left) in points, header and footer paragraphs
    by element name, and its body paragraphs."""
    doc = doc_named(name)
    parts = dict(rules.parts(doc))
    targets = {r.get("Id"): r.get("Target") for r in ElementTree.fromstring(
        parts["word/_rels/document.xml.rels"])}
    body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
    found, paragraphs = [], []
    for child in body:
        if child.tag == f"{W}sectPr":
            sect = child
        else:
            assert child.tag == f"{W}p", child.tag
            paragraphs.append(b19_paragraph(child))
            sect = child.find(f"{W}pPr/{W}sectPr")
            if sect is None:
                continue
        kind = sect.find(f"{W}type")
        cols = sect.find(f"{W}cols")
        size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
        stories = {}
        for ref in sect:
            if ref.tag in (f"{W}headerReference", f"{W}footerReference"):
                story = ElementTree.fromstring(parts["word/" + targets[ref.get(f"{REL_ID}id")]])
                stories[ref.tag[len(W):-len("Reference")]] = [b19_paragraph(p) for p in story]
        found.append({
            "kind": None if kind is None else kind.get(f"{W}val"),
            "num": int(cols.get(f"{W}num", "1")),
            "space": int(cols.get(f"{W}space")) / 20,
            "sep": cols.get(f"{W}sep") == "1",
            "equal": cols.get(f"{W}equalWidth"),
            "cols": [(int(c.get(f"{W}w")) / 20,
                      None if c.get(f"{W}space") is None else int(c.get(f"{W}space")) / 20)
                     for c in cols],
            "page": (int(size.get(f"{W}w")), int(size.get(f"{W}h")), size.get(f"{W}orient")),
            "margins": tuple(int(mar.get(f"{W}{side}")) / 20
                             for side in ("top", "right", "bottom", "left")),
            "stories": stories, "paragraphs": paragraphs,
        })
        paragraphs = []
    assert not paragraphs
    return found


def b19_labelled(name):
    """The cases of a columns document whose labels are its headers: (label, sections)."""
    cases = []
    for sect in b19_sections(name):
        label = sect["stories"]["header"][0]["lines"][0]
        if not cases or cases[-1][0] != label:
            cases.append((label, []))
        cases[-1][1].append(sect)
    return cases


def b19_lines(sect):
    return [line for p in sect["paragraphs"] for line in p["lines"]]


A4_PAGE = (rules.PAGE_W, rules.PAGE_H, None)
B19_MARGINS = (72.0,) * 4


class ColumnDocuments(unittest.TestCase):
    """#785: E-columns-fill, -start, -break and -shape; every label read against the
    sections, columns, breaks and lines of its case."""

    NAMES = ("E-columns-fill", "E-columns-fill-14", "E-columns-fill-nobalance",
             "E-columns-fill-nobalance-14", "E-columns-start", "E-columns-start-14",
             "E-columns-break", "E-columns-shape", "E-columns-shape-fewer",
             "E-columns-shape-more")

    def one_after(self, sect, prefix, kind="continuous"):
        self.assertEqual((sect["kind"], sect["num"]), (kind, 1))
        self.assertEqual(b19_lines(sect), [f"{prefix} after, one column"])

    def numbered(self, sect, prefix, count, first=1):
        self.assertEqual(b19_lines(sect),
                         [f"{prefix} L{n:02d}" for n in range(first, first + count)])

    def plain(self, sect):
        """One-line or unbroken paragraphs of exact 20 pt, nothing else that moves them."""
        for p in sect["paragraphs"]:
            self.assertEqual((p["height"], p["before"], p["after"], p["widow"], p["keep"],
                              p["jc"], p["breaks"], p["rules"]),
                             (20, 0, 0, False, False, None, [], []), p["lines"])

    def equal_columns(self, sect, num, sep=False):
        self.assertEqual((sect["num"], sect["space"], sect["sep"], sect["equal"], sect["cols"]),
                         (num, 35.4, sep, None, []))

    def test_every_document(self):
        for name in self.NAMES:
            with self.subTest(name=name):
                doc = doc_named(name)
                self.assertEqual(run_defaults(doc), ({"Liberation Sans"}, 11))
                flags = ["noColumnBalance"] if "nobalance" in name else []
                self.assertEqual(compat(doc), (flags, 14 if name.endswith("-14") else 15))
                self.assertLessEqual(len(doc.purpose), 600)
                for sect in b19_sections(name):
                    # Labels, of the header or of the body, fit one line of the page's text.
                    labels = [p["lines"][0] for p in sect["paragraphs"]
                              + sect["stories"].get("header", [])
                              if p["lines"][0].startswith("Case ")]
                    for label in labels:
                        self.assertLess(carlito_width(label, font=LIBERATION) + 12, 451.3, label)
        for name in ("E-columns-fill", "E-columns-start"):
            twins = [dict(rules.parts(doc_named(n))) for n in (name, f"{name}-14")]
            self.assertEqual(twins[0].keys(), twins[1].keys())
            differing = {part for part in twins[0] if twins[0][part] != twins[1][part]}
            self.assertEqual(differing, {"word/settings.xml", "docProps/core.xml"})

    def test_fill(self):
        for name in ("E-columns-fill", "E-columns-fill-14"):
            cases = b19_labelled(name)
            self.assertEqual([label[:8].rstrip(": ") for label, _ in cases],
                             ["Case 01", "Case 02", "Case 04", "Case 05", "Case 06a",
                              "Case 06b", "Case 07", "Case 03"])
            for label, sects in cases:
                with self.subTest(name=name, label=label):
                    first = sects[0]
                    number = label[5:label.index(":")]
                    prefix = f"c{number}"
                    self.assertEqual((first["kind"], first["page"], first["margins"]),
                                     (None, A4_PAGE, B19_MARGINS))
                    self.equal_columns(first, 3 if "3 columns" in label else 2)
                    self.assertIn(f": {first['num']} columns, ", label)
                    if number in ("01", "02", "04", "05"):
                        count = int(re.search(r"(\d+) lines,", label)[1])
                        self.numbered(first, prefix, count)
                        self.plain(first)
                        self.assertEqual(len(sects), 2)
                        self.assertIn(("next page" if number == "02" else "continuous")
                                      + " break, 1 column of 1 line", label)
                        self.one_after(sects[1], prefix, None if number == "02" else "continuous")
                    elif number == "03":
                        self.assertTrue(label.endswith("13 lines, the last section of the "
                                                       "document"), label)
                        self.assertEqual(len(sects), 1)
                        self.numbered(first, prefix, 13)
                        self.plain(first)
                    elif number.startswith("06"):
                        sizes = [len(p["lines"]) for p in first["paragraphs"]]
                        self.assertIn("paragraphs of 3, 3, 3, 3 and 1 lines", label)
                        self.assertEqual(sizes, [3, 3, 3, 3, 1])
                        self.assertEqual(b19_lines(first),
                                         [f"{prefix} p{p} line {n}"
                                          for p, size in enumerate(sizes, 1)
                                          for n in range(1, size + 1)])
                        keep = number == "06b"
                        self.assertTrue(label.endswith(
                            "keep lines together" if keep else "widow control on"), label)
                        for p in first["paragraphs"]:
                            self.assertEqual((p["widow"], p["keep"], p["height"], p["before"],
                                              p["after"]), (not keep, keep, 20, 0, 0))
                        self.one_after(sects[1], prefix)
                    else:
                        heights = [p["height"] for p in first["paragraphs"]]
                        self.assertEqual(
                            label, "Case 07: 2 columns, one-line paragraphs of "
                            + ", ".join(f"{h:g}" for h in heights) + " pt")
                        self.assertEqual(b19_lines(first),
                                         [f"c07 L{n:02d} of {h:g} pt"
                                          for n, h in enumerate(heights, 1)])
                        self.assertTrue(all(not p["widow"] and not p["before"]
                                            and not p["after"] for p in first["paragraphs"]))
                        # The plausible balancing rules part the paragraphs differently.
                        sums = [sum(heights[:k]) for k in range(len(heights) + 1)]
                        total = sums[-1]
                        lowest = min(sums, key=lambda s: max(s, total - s))
                        past_half = min(s for s in sums if s >= total / 2)
                        by_count = sums[(len(heights) + 1) // 2]
                        self.assertEqual(len({lowest, past_half, by_count}), 3)
                        self.one_after(sects[1], prefix)
            # Case 03 is the document's last section, and more lines than two columns of a
            # page hold are in case 05 alone.
            self.assertEqual(len(cases[-1][1]), 1)
            per_page = 2 * int(697.9 // 20)
            self.assertGreater(len(b19_lines(cases[3][1][0])), per_page)
            self.assertLess(len(b19_lines(cases[3][1][0])), 2 * per_page)
        for name in ("E-columns-fill-nobalance", "E-columns-fill-nobalance-14"):
            with self.subTest(name=name):
                [(label, sects)] = b19_labelled(name)
                self.assertEqual(label, "Case 08: 2 columns, 13 lines, continuous break, "
                                        "w:noColumnBalance")
                self.equal_columns(sects[0], 2)
                self.numbered(sects[0], "c08", 13)
                self.plain(sects[0])
                self.one_after(sects[1], "c08")

    def broken(self, sect, prefix, total, before):
        """total numbered lines with a column break at the start of each line in before + 1."""
        self.assertEqual(b19_lines(sect), [f"{prefix} L{n:02d}" for n in range(1, total + 1)])
        self.assertEqual([(n, p["breaks"]) for n, p in enumerate(sect["paragraphs"], 1)
                          if p["breaks"]],
                         [(k + 1, [("column", "")]) for k in before])

    def test_break(self):
        cases = b19_labelled("E-columns-break")
        self.assertEqual([label for label, _ in cases], [
            "Case 01: 2 columns, a column break before line 4 of 8 lines",
            "Case 02a: as case 01, then a continuous break to 1 column",
            "Case 02b: 3 columns, a column break before line 4 of 13, continuous break",
            "Case 03: 2 columns, column breaks before lines 4 and 7 of 9 lines",
            "Case 04: 2 columns, a page break before line 4 of 6 lines",
            "Case 05: 2 columns of 5 lines, then a next column section of 3 lines"])
        sects = [found for _, found in cases]
        for found in sects:
            self.assertEqual(found[0]["kind"], None)
            self.equal_columns(found[0], 3 if found is sects[2] else 2)
        self.assertEqual([len(found) for found in sects], [1, 2, 2, 1, 1, 2])
        self.broken(sects[0][0], "c01", 8, [3])
        self.broken(sects[1][0], "c02a", 8, [3])
        self.one_after(sects[1][1], "c02a")
        self.broken(sects[2][0], "c02b", 13, [3])
        self.one_after(sects[2][1], "c02b")
        self.broken(sects[3][0], "c03", 9, [3, 6])
        self.assertEqual(b19_lines(sects[4][0]), [f"c04 L{n:02d}" for n in range(1, 7)])
        self.assertEqual([(n, p["breaks"]) for n, p in enumerate(sects[4][0]["paragraphs"], 1)
                          if p["breaks"]], [(4, [("page", "")])])
        first, following = sects[5]
        self.numbered(first, "c05 first", 5)
        self.plain(first)
        self.assertEqual(following["kind"], "nextColumn")
        self.equal_columns(following, 2)
        self.numbered(following, "c05 next", 3)
        self.plain(following)

    def filled(self, sect, prefix, count):
        """count columns' worth of content: two lines and a justified paragraph each, every
        one after the first started by a column break."""
        found = sect["paragraphs"]
        self.assertEqual(len(found), 3 * count)
        for k in range(count):
            head, second, long = found[3 * k : 3 * k + 3]
            self.assertEqual(head["lines"], [f"{prefix} col {k + 1}"])
            self.assertEqual(head["breaks"], [("column", "")] if k else [])
            self.assertEqual(second["lines"], [f"{prefix} k{k + 1} L2"])
            self.assertEqual((long["jc"], long["height"], len(long["lines"])), ("both", 20, 1))
            self.assertTrue(long["lines"][0].startswith(f"{prefix} k{k + 1} justified: "))
            self.assertGreater(carlito_width(long["lines"][0], font=LIBERATION), 3 * 250)

    def test_shape(self):
        cases = b19_labelled("E-columns-shape")
        labels = [label for label, _ in cases]
        self.assertEqual([label[:7] for label in labels],
                         ["Case 01", "Case 02", "Case 03", "Case 04", "Case 06", "Case 07"])
        self.assertEqual([len(found) for _, found in cases], [1, 1, 3, 1, 1, 1])
        one, two, three, four, six, seven = (found for _, found in cases)
        unequal = [(100.0, 50.0), (250.0, None)]
        self.assertIn("100 and 250 pt, 50 pt between, w:sep", labels[0])
        self.assertEqual((one[0]["num"], one[0]["sep"], one[0]["equal"], one[0]["cols"]),
                         (2, True, "0", unequal))
        self.filled(one[0], "c01", 2)
        self.assertIn("3 equal columns, w:sep, of 10, 10 and 4 lines", labels[1])
        self.equal_columns(two[0], 3, sep=True)
        self.assertEqual(b19_lines(two[0]), [f"c02 L{n:02d}" for n in range(1, 25)])
        self.assertEqual([n for n, p in enumerate(two[0]["paragraphs"], 1) if p["breaks"]],
                         [11, 21])
        self.assertIn("3 lines, then columns of 100 and 250 pt, w:sep, 13 lines", labels[2])
        self.numbered(three[0], "c03 above", 3)
        self.assertEqual(three[0]["num"], 1)
        self.assertEqual((three[1]["kind"], three[1]["sep"], three[1]["equal"],
                          three[1]["cols"]), ("continuous", True, "0", unequal))
        self.numbered(three[1], "c03", 13)
        self.one_after(three[2], "c03")
        widths = [w for w, _ in four[0]["cols"]]
        self.assertIn("300 and 250 pt, 50 pt between, on 451.3 pt", labels[3])
        self.assertEqual((widths, four[0]["cols"][0][1], four[0]["equal"], four[0]["sep"]),
                         ([300, 250], 50, "0", False))
        self.assertGreater(sum(widths) + 50, rules.TEXT_W / 20)
        self.filled(four[0], "c04", 2)
        self.assertIn("100 and 250 pt, w:num 2, no w:equalWidth", labels[4])
        self.assertEqual((six[0]["num"], six[0]["space"], six[0]["equal"], six[0]["cols"],
                          six[0]["sep"]), (2, 35.4, None, unequal, False))
        self.filled(six[0], "c06", 2)
        self.assertIn("a 50 % rule in column 2 (100 and 250 pt) and one in the header",
                      labels[5])
        self.assertEqual((seven[0]["equal"], seven[0]["cols"]), ("0", unequal))
        self.assertEqual(b19_lines(seven[0]),
                         ["c07 col 1", "c07 col 2", "", "c07 under the rule"])
        self.assertEqual([p["rules"] for p in seven[0]["paragraphs"]], [[], [], ["500"], []])
        self.assertEqual([p["breaks"] for p in seven[0]["paragraphs"]],
                         [[], [("column", "")], [], []])
        header = seven[0]["stories"]["header"]
        self.assertEqual([p["rules"] for p in header], [[], ["500"], []])
        self.assertEqual(header[2]["lines"], ["c07 header line under the rule"])
        # Only case 07's header has a rule.
        for _, found in cases[:-1]:
            self.assertEqual([p["rules"] for p in found[0]["stories"]["header"]], [[]])

    def test_shape_counts_that_do_not_match(self):
        for name, num, widths, contents, said in (
                ("E-columns-shape-fewer", 3, [(100, 30), (150, None)], 3,
                 "w:num 3 and two w:col, of 100 and 150 pt, 30 pt between"),
                ("E-columns-shape-more", 2, [(80, 30), (120, 30), (150, None)], 3,
                 "w:num 2 and three w:col, of 80, 120 and 150 pt, 30 pt between")):
            with self.subTest(name=name):
                [(label, [sect])] = b19_labelled(name)
                self.assertIn(said, label)
                self.assertEqual((sect["num"], sect["equal"], sect["cols"], sect["sep"]),
                                 (num, "0", widths, False))
                self.assertNotEqual(num, len(widths))
                # The page holds the widest reading of the widths.
                self.assertLess(sum(w + (s or 0) for w, s in widths), rules.TEXT_W / 20)
                self.filled(sect, "c05", contents)

    def test_start(self):
        for name in ("E-columns-start", "E-columns-start-14"):
            cases = []
            for sect in b19_sections(name):
                if sect["kind"] is None:
                    cases.append([])
                cases[-1].append(sect)
            labels = [found[0]["paragraphs"][0]["lines"][0] for found in cases]
            self.assertEqual(labels, [
                "Case 01a: 1, 2, 1 columns; 9 lines in the 2, balanced",
                "Case 01b: 1, 2, 1 columns; 3 lines, column break, 6 lines",
                "Case 02a: as 01a, 18 pt after, 6 pt before at each break",
                "Case 02b: as 01b, 18 pt after, 6 pt before at each break",
                "Case 02c: as 01a, 6 pt after, 18 pt before at each break",
                "Case 02d: as 01b, 6 pt after, 18 pt before at each break",
                "Case 03: continuous section, left margin 144 pt, right 36 pt",
                "Case 04: continuous section, top margin 144 pt, bottom 216 pt",
                "Case 05a: continuous section on a Letter page (612 x 792 pt)",
                "Case 05b: continuous section on a landscape A4 page",
                "Case 06: continuous section with a header of 6 lines and a footer of 5"])
            spaces = {"02a": (18, 6), "02b": (18, 6), "02c": (6, 18), "02d": (6, 18)}
            for found, number in zip(cases, ("01a", "01b", *spaces)):
                with self.subTest(name=name, number=number):
                    before, inside, after = found
                    self.assertEqual([s["kind"] for s in found],
                                     [None, "continuous", "continuous"])
                    self.assertEqual([s["num"] for s in found], [1, 2, 1])
                    self.equal_columns(inside, 2)
                    self.assertEqual(b19_lines(before)[1:],
                                     [f"c{number} above L02", f"c{number} above L03"])
                    self.numbered(after, f"c{number} below", 3)
                    if number[-1] in "bd":
                        self.broken(inside, f"c{number} cols", 9, [3])
                    else:
                        self.numbered(inside, f"c{number} cols", 9)
                        self.assertFalse(any(p["breaks"] for p in inside["paragraphs"]))
                    spaced = [(s, n, p["before"], p["after"])
                              for s, sect in enumerate(found)
                              for n, p in enumerate(sect["paragraphs"])
                              if p["before"] or p["after"]]
                    expected = []
                    if number in spaces:
                        end, start = spaces[number]
                        expected = [(0, 2, 0, end), (1, 0, start, 0), (1, 8, 0, end),
                                    (2, 0, start, 0)]
                    self.assertEqual(spaced, expected)
                    for sect in found:
                        self.assertTrue(all(p["height"] == 20 and not p["widow"]
                                            for p in sect["paragraphs"]))
            for found in cases[6:]:
                first, second = found
                self.assertEqual((first["kind"], first["page"], first["margins"],
                                  second["kind"], first["num"], second["num"]),
                                 (None, A4_PAGE, B19_MARGINS, "continuous", 1, 1))
            changed = [found[1] for found in cases[6:]]
            third, fourth, letter, landscape, sixth = changed
            # No two readings of the space at a break agree in both orders.
            answers = [(max(end, start), end + start, end, start)
                       for end, start in set(spaces.values())]
            self.assertEqual(len(set(zip(*answers))), 4)
            # What each changes, and nothing else.
            self.assertEqual((third["margins"], third["page"]), ((72, 36, 72, 144), A4_PAGE))
            self.assertEqual((fourth["margins"], fourth["page"]), ((144, 72, 216, 72), A4_PAGE))
            self.assertEqual((letter["page"], letter["margins"]),
                             ((12240, 15840, None), B19_MARGINS))
            self.assertEqual((landscape["page"], landscape["margins"]),
                             ((16838, 11906, "landscape"), B19_MARGINS))
            self.assertEqual((sixth["page"], sixth["margins"]), (A4_PAGE, B19_MARGINS))
            text = b19_lines(third)
            self.assertEqual([t for t in text if "justified" not in t],
                             [f"c03 new L{n:02d}" for n in range(1, 38)])
            self.assertEqual([(n, p["jc"]) for n, p in enumerate(third["paragraphs"])
                              if p["jc"]], [(3, "both"), (38, "both")])
            self.numbered(fourth, "c04 new", 40)
            self.numbered(letter, "c05a new", 5)
            self.numbered(landscape, "c05b new", 5)
            self.numbered(sixth, "c06 new", 45)
            for n, found in enumerate(cases[6:], 4):
                self.assertEqual(len(found[0]["paragraphs"]), 10 if n == 5 else 5)
            # Only case 06, the last, has headers and footers, a section's own in each.
            self.assertFalse(any(s["stories"] for found in cases[:-1] for s in found))
            for sect, which, counts in ((cases[-1][0], "A", (1, 1)), (sixth, "B", (6, 5))):
                for kind, count in zip(("header", "footer"), counts):
                    [p] = sect["stories"][kind]
                    self.assertEqual(p["lines"], [f"c06 {kind} of section {which}, line {n}"
                                                  for n in range(1, count + 1)])
                    self.assertEqual(p["height"], 20)
            # The footer of section B and its header reach into the body.
            self.assertGreater(35.4 + 20 * 5, 72)


class LineMultipleFootBeneath(unittest.TestCase):
    """#753: E-line-multiple-foot-beneath is E-line-multiple-foot with its footnotes beneath
    the text."""

    def test_only_the_place_of_the_notes_differs(self):
        for suffix, mode in (("", 15), ("-14", 14)):
            plain = dict(rules.parts(doc_named(f"E-line-multiple-foot{suffix}")))
            doc = doc_named(f"E-line-multiple-foot-beneath{suffix}")
            beneath = dict(rules.parts(doc))
            self.assertEqual(compat(doc), ([], mode))
            self.assertEqual(plain.keys(), beneath.keys())
            self.assertEqual({p for p in plain if plain[p] != beneath[p]},
                             {"word/document.xml", "docProps/core.xml"})
            note_pr = b'<w:footnotePr><w:pos w:val="beneathText"/></w:footnotePr>'
            self.assertEqual(beneath["word/document.xml"].count(note_pr), 1)
            self.assertNotIn(b"footnotePr", plain["word/document.xml"])
            self.assertEqual(beneath["word/document.xml"].replace(note_pr, b""),
                             plain["word/document.xml"])
            sect = ElementTree.fromstring(beneath["word/document.xml"]).find(
                f"{W}body/{W}sectPr")
            self.assertEqual(sect.find(f"{W}footnotePr/{W}pos").get(f"{W}val"), "beneathText")


def b19_ptab_runs(p):
    """The paragraph's text, tabs and absolute position tabs in order."""
    found = []
    for r in p.findall(f"{W}r"):
        for child in r:
            if child.tag == f"{W}t":
                found.append(child.text)
            elif child.tag == f"{W}tab":
                found.append(("tab",))
            elif child.tag == f"{W}ptab":
                found.append(("ptab", child.get(f"{W}alignment"), child.get(f"{W}relativeTo"),
                              child.get(f"{W}leader")))
    return found


def b19_ptab_props(p):
    props = p.find(f"{W}pPr")
    found = {}
    for child in [] if props is None else props:
        if child.tag == f"{W}ind":
            found["ind"] = (int(child.get(f"{W}left", "0")) / 20,
                            int(child.get(f"{W}right", "0")) / 20)
        elif child.tag == f"{W}tabs":
            found["tabs"] = [(t.get(f"{W}val"), int(t.get(f"{W}pos")) / 20) for t in child]
        elif child.tag == f"{W}jc":
            found["jc"] = child.get(f"{W}val")
        elif child.tag != f"{W}sectPr":
            found[child.tag] = True
    return found


class PtabDocument(unittest.TestCase):
    """#146, #785: E-ptab, each label against its line."""

    def line(self, relative="margin", leader="none"):
        return ["Left", ("ptab", "center", relative, "none"), "Centre",
                ("ptab", "right", relative, leader), "Right"]

    def expected(self):
        """label (after the case's number): the line's runs and properties."""
        stops = {"tabs": [("left", 100), ("right", 300)]}
        inds = {"ind": (72, 36)}
        right = lambda leader: ["Left", ("ptab", "right", "margin", leader), "Right"]
        left = ("ptab", "left", "margin", "none")
        return {
            "01": ("centre and right ptabs, relative to the margin", self.line(), {}),
            "02a": ("relative to the indent, indents of 72 pt left and 36 pt right",
                    self.line("indent"), inds),
            "02b": ("relative to the margin, indents of 72 pt left and 36 pt right",
                    self.line(), inds),
            "03a": ("a left ptab relative to the margin after Left, left indent 72 pt",
                    ["Left", left, "After"], {"ind": (72, 0)}),
            "03b": ("a left ptab relative to the margin first, left indent 72 pt",
                    [left, "After"], {"ind": (72, 0)}),
            "04a": ("a right ptab with the leader dot", right("dot"), {}),
            "04b": ("a right ptab with the leader hyphen", right("hyphen"), {}),
            "04c": ("a right ptab with the leader underscore", right("underscore"), {}),
            "04d": ("a right ptab with the leader middleDot", right("middleDot"), {}),
            "05a": ("a text past the middle before a centre ptab",
                    [rules.PTAB_PAST_CENTRE, ("ptab", "center", "margin", "none"), "Centre"], {}),
            "05b": ("a text leaving too little room before a right ptab",
                    [rules.PTAB_NO_ROOM, ("ptab", "right", "margin", "none"),
                     rules.PTAB_AFTER_NO_ROOM], {}),
            "06a": ("tab stops 100 pt left, 300 pt right: a tab, then a right ptab",
                    ["A", ("tab",), "B", ("ptab", "right", "margin", "none"), "C"], stops),
            "06b": ("tab stops 100 pt left, 300 pt right: a centre ptab, then a tab",
                    ["A", ("ptab", "center", "margin", "none"), "B", ("tab",), "C"], stops),
            "07a": ("as case 01 in a centred paragraph", self.line(), {"jc": "center"}),
            "07b": ("as case 01 in a justified paragraph", self.line(), {"jc": "both"}),
        }

    def pairs(self, paragraphs, prefix=""):
        """(number, label, line paragraph) of each labelled line."""
        found = []
        for label, line in zip(paragraphs[::2], paragraphs[1::2]):
            match = re.fullmatch(rf"Case (\d\d[a-d]?): {prefix}(.*)", b19_text(label))
            self.assertIsNotNone(match, b19_text(label))
            self.assertEqual(b19_ptab_runs(label), [b19_text(label)])
            self.assertLess(carlito_width(b19_text(label)) + 12, 468, b19_text(label))
            found.append((match[1], match[2], line))
        self.assertEqual(len(paragraphs) % 2, 0)
        return found

    def check(self, found, numbers):
        expected = self.expected()
        self.assertEqual([number for number, _, _ in found], numbers)
        for number, label, line in found:
            text_, runs, props = expected[number]
            self.assertEqual((label, b19_ptab_runs(line), b19_ptab_props(line)),
                             (text_, runs, props), number)

    def test_cases(self):
        doc = doc_named("E-ptab")
        self.assertEqual(run_defaults(doc), ({"Calibri"}, 11))
        self.assertEqual(compat(doc), ([], 15))
        self.assertLessEqual(len(doc.purpose), 600)
        body = doc_part(doc, "word/document.xml").find(f"{W}body")
        children = list(body)
        table = body.find(f"{W}tbl")
        at = children.index(table)
        self.check(self.pairs(children[: at - 1]), list(self.expected()))
        self.assertEqual(b19_text(children[at - 1]), "Case 08: as case 01 in a table cell 200 pt "
                                                     "wide")
        [cell_] = table.iter(f"{W}tc")
        [grid] = table.iter(f"{W}gridCol")
        self.assertEqual(int(grid.get(f"{W}w")) / 20, 200)
        [in_cell] = cell_.findall(f"{W}p")
        self.assertEqual((b19_ptab_runs(in_cell), b19_ptab_props(in_cell)), (self.line(), {}))
        end, label, line = children[at + 1 : -1]
        self.assertEqual(b19_text(end), "End of the first section.")
        ninth = "as case 01, left margin 90 pt, right 54 pt"
        self.assertEqual(b19_text(label), f"Case 09: {ninth}")
        self.assertEqual((b19_ptab_runs(line), b19_ptab_props(line)), (self.line(), {}))

        sections = [end.find(f"{W}pPr/{W}sectPr"), children[-1]]
        targets = {r.get("Id"): r.get("Target") for r in
                   doc_part(doc, "word/_rels/document.xml.rels")}
        headers = []
        for sect, sides in zip(sections, ((72, 72), (90, 54))):
            size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
            self.assertEqual((size.get(f"{W}w"), size.get(f"{W}h")), ("12240", "15840"))
            self.assertEqual(tuple(int(mar.get(f"{W}{s}")) / 20
                                   for s in ("left", "right", "top", "bottom")),
                             (*sides, 72, 72))
            [ref] = sect.findall(f"{W}headerReference")
            headers.append(doc_part(doc, "word/" + targets[ref.get(f"{REL_ID}id")]))
        self.assertIsNone(sections[1].find(f"{W}type"))
        self.check(self.pairs(list(headers[0]), "in the header, "),
                   ["01", "02a", "02b", "06a", "06b"])
        [(number, label_, line_)] = self.pairs(list(headers[1]), "in the header, ")
        self.assertEqual((number, label_, b19_ptab_runs(line_), b19_ptab_props(line_)),
                         ("09", ninth, self.line(), {}))

    def test_texts_leave_no_exact_fit(self):
        # Calibri 11 pt as its twin Carlito measures it: 468 pt of text.
        past = carlito_width(rules.PTAB_PAST_CENTRE)
        self.assertGreater(past, 234 + carlito_width("Centre") / 2 + 12)
        self.assertLess(past + carlito_width("Centre") + 12, 468)
        before = carlito_width(rules.PTAB_NO_ROOM)
        self.assertLess(before + 12, 468)
        # Nor does a part of the text after the tab, should Word break the line there.
        words = rules.PTAB_AFTER_NO_ROOM.split()
        ends = [before + carlito_width(" ".join(words[:k])) for k in range(1, len(words) + 1)]
        self.assertGreater(ends[-1], 468 + 12)
        for end in ends:
            self.assertGreater(abs(end - 468), 12, end)


LIBERATION_SANS = CARLITO.parents[1] / "liberation/LiberationSans-Regular.ttf"
TEXT_PT = 451.3


class ColumnsAndFloats:
    """What the documents of #785 share: Liberation Sans, lines of exact 20 pt without space
    or widow control, numbered lines, and labels of one line each."""

    def parts(self, name):
        return dict(rules.parts(doc_named(name)))

    def xml(self, name, part_name="word/document.xml"):
        return ElementTree.fromstring(self.parts(name)[part_name])

    def body(self, name):
        return self.xml(name).find(f"{W}body")

    def check_defaults(self, name, mode=15):
        styles = self.xml(name, "word/styles.xml")
        fonts = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr/{W}rFonts")
        self.assertEqual(set(fonts.attrib.values()), {"Liberation Sans"})
        (normal,) = [s for s in styles.iter(f"{W}style") if s.get(f"{W}styleId") == "Normal"]
        widow = normal.find(f"{W}pPr/{W}widowControl")
        self.assertEqual(widow.get(f"{W}val"), "0")
        self.assertEqual(self.spacing(normal), (0, 0, 20, "exact"))
        settings = self.xml(name, "word/settings.xml")
        modes = [s.get(f"{W}val") for s in settings.iter(f"{W}compatSetting")
                 if s.get(f"{W}name") == "compatibilityMode"]
        self.assertEqual(modes, [str(mode)])

    def spacing(self, element):
        s = element.find(f"{W}pPr/{W}spacing")
        return (int(s.get(f"{W}before")) / 20, int(s.get(f"{W}after")) / 20,
                int(s.get(f"{W}line")) / 20, s.get(f"{W}lineRule"))

    def check_label(self, label):
        self.assertLess(carlito_width(label, 11, LIBERATION_SANS) + 12, TEXT_PT, label)

    def texts(self, paragraph):
        return [line for line, _ in b14_lines(paragraph)]

    def cases(self, name):
        """The blocks (paragraphs and tables) of each case, from its label paragraph on."""
        found, current = [], None
        for block in self.body(name):
            if block.tag == f"{W}p":
                match = re.fullmatch(r"Case (\d\d): (.*)", b14_text(block))
                if match:
                    self.assertEqual(int(match[1]), len(found) + 1)
                    self.check_label(b14_text(block))
                    current = []
                    found.append((match[2], block, current))
                    continue
                if b14_text(block) == "End of the document.":
                    break
            if current is not None and block.tag in (f"{W}p", f"{W}tbl"):
                current.append(block)
        return found

    def check_labels_and_pages(self, name, labels, paged):
        cases = self.cases(name)
        self.assertEqual([label for label, _, _ in cases], labels)
        for n, (_, p, _) in enumerate(cases, 1):
            self.assertEqual(p.find(f"{W}pPr/{W}pageBreakBefore") is not None, n in paged, n)
        return cases

    def check_twins(self, name):
        parts, twin = self.parts(name), self.parts(f"{name}-14")
        self.assertEqual(set(parts), set(twin))
        differ = {p for p in parts if parts[p] != twin[p]}
        # The title of docProps/core.xml is the document's name.
        self.assertEqual(differ, {"word/settings.xml", "docProps/core.xml"})

    def numbers(self, paragraphs, pattern):
        """The numbers that the one-line paragraphs matching pattern give, in order."""
        return [int(m[1]) for p in paragraphs
                if (m := re.fullmatch(pattern, b14_text(p)))]


class ColumnCases(ColumnsAndFloats):
    """Cases that are sections of their own, labelled by their headers."""

    def sections(self, name):
        """Each section as (its w:sectPr, its blocks)."""
        body = self.body(name)
        found, blocks = [], []
        for block in body:
            if block.tag == f"{W}sectPr":
                found.append((block, blocks))
                break
            blocks.append(block)
            sect = block.find(f"{W}pPr/{W}sectPr") if block.tag == f"{W}p" else None
            if sect is not None:
                found.append((sect, blocks))
                blocks = []
        return found

    def column_cases(self, name):
        """Each case as (label, columns, blocks, blocks of its continuous section)."""
        targets = {r.get("Id"): r.get("Target")
                   for r in self.xml(name, "word/_rels/document.xml.rels")}
        found = []
        for sect, blocks in self.sections(name):
            width, height, left, right, top, bottom = b14_geometry(sect)
            self.assertAlmostEqual(height - top - bottom, 697.9, places=1)
            self.assertAlmostEqual(width - left - right, TEXT_PT, places=1)
            kind = sect.find(f"{W}type")
            refs = sect.findall(f"{W}headerReference")
            if kind is not None:
                self.assertEqual((kind.get(f"{W}val"), refs), ("continuous", []))
                self.assertIsNone(sect.find(f"{W}cols").get(f"{W}num"))
                found[-1][3].extend(blocks)
                continue
            (ref,) = refs
            header = self.xml(name, "word/" + targets[ref.get(f"{REL_ID}id")])
            (p,) = list(header)
            label = b14_text(p)
            match = re.fullmatch(r"Case (\d\d): (.*)", label)
            self.assertEqual(int(match[1]), len(found) + 1)
            self.check_label(label)
            cols = sect.find(f"{W}cols")
            self.assertEqual(cols.get(f"{W}space"), "720")
            found.append((match[2], int(cols.get(f"{W}num")), blocks, []))
        return found


class ColumnsNotes(ColumnCases, unittest.TestCase):
    NAME = "E-columns-notes"

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.column_cases(self.NAME)
        self.assertEqual([(label, num) for label, num, _, _ in cases], [
            ("two columns; a 3-line note from line 05 and a 5-line note from line 45", 2),
            ("two columns; a 40-line note from line 28, 137.9 pt above the foot of the body",
             2),
            ("13 lines in two columns, notes of 2 and 4 lines, then a continuous break", 2),
            ("three columns, 126.4 pt wide; a note of 2 lines from line 40", 3),
        ])
        notes = {n.get(f"{W}id"): n for n in
                 self.xml(self.NAME, "word/footnotes.xml") if n.get(f"{W}type") is None}
        expected = [(50, {5: 3, 45: 5}), (70, {28: 40}), (13, {3: 2, 10: 4}), (50, {40: 2})]
        seen = []
        for n, ((_, _, blocks, after), (count, refs)) in enumerate(zip(cases, expected), 1):
            self.assertEqual(self.numbers(blocks, rf"C{n:02d} line (\d\d)(?: holds a note)?"),
                             list(range(1, count + 1)))
            self.assertEqual(len(blocks), count)
            found = {}
            for k, p in enumerate(blocks, 1):
                for reference in p.iter(f"{W}footnoteReference"):
                    note = notes[reference.get(f"{W}id")]
                    seen.append(reference.get(f"{W}id"))
                    found[k] = sum(len(self.texts(q)) for q in note)
                    for q in note:
                        self.assertEqual((q.find(f"{W}pPr/{W}spacing").get(f"{W}line"),
                                          q.find(f"{W}pPr/{W}spacing").get(f"{W}lineRule")),
                                         ("240", "exact"))
            self.assertEqual(found, refs, n)
            self.assertEqual(self.numbers(after, rf"C{n:02d} after (\d\d)"),
                             list(range(1, 6)) if n == 3 else [])
        self.assertEqual(seen, [str(k) for k in range(1, 7)])
        # Case 02: the body below line 28 holds the separator and 10 note lines, not 11.
        below = 697.9 - 28 * 20
        self.assertGreater(below - 10 * 12 - 12.65, 0.8)
        self.assertLess(below - 11 * 12 - 12.65, -0.8)
        self.assertLess((TEXT_PT - 2 * 36) / 3, 144)


class ColumnsKeep(ColumnCases, unittest.TestCase):
    LABELS = [
        "32 lines, paragraph A of 2 lines with keepNext, paragraph B of 2 lines",
        "32 lines, then a paragraph of 4 lines with keepLines",
        "33 lines, then a paragraph of 4 lines with widow control",
        "31 lines, then a paragraph of 4 lines with widow control",
        "34 lines, then a line with 12 pt before, first in column 2",
        "68 lines, then a line with 12 pt before, first on page 2 (to compare)",
    ]

    def flags(self, p):
        widow = p.find(f"{W}pPr/{W}widowControl")
        return (p.find(f"{W}pPr/{W}keepNext") is not None,
                p.find(f"{W}pPr/{W}keepLines") is not None,
                widow is not None and widow.get(f"{W}val") is None)

    def test_cases(self):
        for name, mode in (("E-columns-keep", 15), ("E-columns-keep-14", 14)):
            self.check_defaults(name, mode)
            cases = self.column_cases(name)
            self.assertEqual([c[0] for c in cases], self.LABELS)
            self.assertEqual({c[1] for c in cases}, {2})
            for n, (label, _, blocks, after) in enumerate(cases, 1):
                self.assertEqual(after, [])
                count = int(label.split()[0])
                self.assertEqual(self.numbers(blocks[:count], rf"C{n:02d} line (\d\d)"),
                                 list(range(1, count + 1)), label)
                self.assertEqual({self.flags(p) for p in blocks[:count] + blocks[-5:]},
                                 {(False, False, False)})
                self.assertEqual(self.numbers(blocks[-5:], rf"C{n:02d} after (\d\d)"),
                                 list(range(1, 6)))
                middle = blocks[count:-5]
                got = [(self.texts(p), self.flags(p)) for p in middle]
                if n == 1:
                    self.assertEqual(got, [
                        (["C01 A line 1", "C01 A line 2"], (True, False, False)),
                        (["C01 B line 1", "C01 B line 2"], (False, False, False))])
                elif n <= 4:
                    self.assertEqual(got, [([f"C{n:02d} P line {k}" for k in range(1, 5)],
                                            (False, n == 2, n > 2))])
                else:
                    self.assertEqual(got, [([f"C{n:02d} spaced line"], (False, False, False))])
                    self.assertEqual(self.spacing(middle[0]), (12, 0, 20, "exact"))
        self.check_twins("E-columns-keep")


class ColumnsObjects(ColumnCases, unittest.TestCase):
    NAME = "E-columns-objects"

    def table(self, tbl):
        grid = [int(g.get(f"{W}w")) / 20 for g in tbl.find(f"{W}tblGrid")]
        fixed = tbl.find(f"{W}tblPr/{W}tblLayout") is not None
        width = tbl.find(f"{W}tblPr/{W}tblW")
        rows = tbl.findall(f"{W}tr")
        headers = [k for k, r in enumerate(rows, 1)
                   if r.find(f"{W}trPr/{W}tblHeader") is not None]
        return grid, fixed, (width.get(f"{W}w"), width.get(f"{W}type")), len(rows), headers

    def anchor(self, p):
        (anchor,) = p.iter(f"{WP}anchor")
        facts = b14_anchor(anchor)
        self.assertEqual(facts["wrap"], "wrapSquare")
        self.assertEqual(anchor.find(f"{WP}wrapSquare").get("wrapText"), "bothSides")
        self.assertEqual([anchor.get(f"dist{s}") for s in "TBLR"],
                         ["0", "0", str(9 * EMU_PT), str(9 * EMU_PT)])
        return facts["across"], facts["down"], facts["size"]

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.column_cases(self.NAME)
        self.assertEqual([(c[0], c[1]) for c in cases], [(label, 2) for label in (
            "28 lines, then 12 table rows with a repeated header row",
            "3 lines, a fixed table 300 pt wide, then 40 lines",
            "3 lines, an autofit table 300 pt wide, then 40 lines",
            "a square picture 150 pt wide, 120 pt from column 1, 100 pt down",
            "a square picture 100 pt wide, 0 pt from its column, at line 39")])
        column = (TEXT_PT - 36) / 2
        blocks = cases[0][2]
        self.assertEqual(self.numbers(blocks[:28], r"C01 line (\d\d)"), list(range(1, 29)))
        self.assertEqual(self.table(blocks[28]),
                         ([200], True, ("4000", "dxa"), 12, [1]))
        self.assertEqual(self.numbers(blocks[29:], r"C01 after (\d\d)"), [1, 2, 3])
        rows = ["".join(t.text for t in r.iter(f"{W}t")) for r in blocks[28].findall(f"{W}tr")]
        self.assertEqual(rows, ["C01 header row"] + [f"C01 row {k:02d}" for k in range(2, 13)])
        # Six rows of 20 pt and their borders of 0.5 pt fit below line 28, seven do not.
        below = 697.9 - 28 * 20
        self.assertTrue(6 * 20.5 + 0.5 + 0.8 < below < 7 * 20.5 + 0.5 - 0.8)
        for n, fixed, width in ((2, True, ("6000", "dxa")), (3, False, ("0", "auto"))):
            blocks = cases[n - 1][2]
            self.assertEqual(self.numbers(blocks[:3], rf"C{n:02d} before (\d\d)"), [1, 2, 3])
            self.assertEqual(self.table(blocks[3]), ([150, 150], fixed, width, 4, []))
            self.assertEqual({c.get(f"{W}w") for c in blocks[3].iter(f"{W}tcW")}, {"3000"})
            self.assertEqual(self.numbers(blocks[4:], rf"C{n:02d} line (\d\d)"),
                             list(range(1, 41)))
            self.assertGreater(300, column)
        (p,) = cases[3][2]
        self.assertEqual(self.anchor(p), (("column", 120.0), ("paragraph", 100.0), (150, 100)))
        self.assertEqual(b14_text(p), rules.wrap_text(4, 44))
        self.assertGreater(120 + 150, column + 36)
        blocks = cases[4][2]
        self.assertEqual(self.numbers(blocks, r"C05 line (\d\d)"), list(range(1, 51)))
        self.assertEqual(self.anchor(blocks[38]),
                         (("column", 0.0), ("paragraph", 0.0), (100, 100)))
        self.assertEqual(b14_text(blocks[38]), "C05 line 39")


class BreakClear(ColumnsAndFloats, unittest.TestCase):
    NAME = "E-break-clear"
    LABEL = re.compile(r"(left|right) picture at 0 pt, (left|right) one at (\d+) pt"
                       r"(, under line 3|, under the first|, beside line 3 only)?"
                       r"; clear (left|right|all|none)")

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.cases(self.NAME)
        self.assertEqual(len(cases), 9)
        kinds = []
        for n, (label, p, blocks) in enumerate(cases, 1):
            self.assertEqual(p.find(f"{W}pPr/{W}pageBreakBefore") is not None, n > 1)
            first, second, top, place, clear = self.LABEL.fullmatch(label).groups()
            top = int(top)
            kinds.append((first, clear))
            (body,) = blocks
            self.assertEqual(self.texts(body), [f"C{n:02d} line {k}" for k in range(1, 10)])
            breaks = [b.attrib for b in body.iter(f"{W}br")]
            self.assertEqual(len(breaks), 8)
            self.assertEqual(breaks[1], {f"{W}type": "textWrapping", f"{W}clear": clear})
            self.assertEqual([b for k, b in enumerate(breaks) if k != 1], [{}] * 7)
            pictures = []
            for anchor in body.iter(f"{WP}anchor"):
                facts = b14_anchor(anchor)
                self.assertEqual(facts["wrap"], "wrapSquare")
                self.assertEqual(facts["down"][0], "paragraph")
                self.assertEqual([anchor.get(f"dist{s}") for s in "TBLR"],
                                 ["0", "0", str(9 * EMU_PT), str(9 * EMU_PT)])
                relative, value = facts["across"]
                self.assertEqual(relative, "margin")
                pictures.append(({0.0: "left", "right": "right"}[value], facts["down"][1],
                                 facts["size"]))
            height = 60 if place == ", under the first" else 105
            self.assertEqual(pictures, [(first, 0, (100, 90)), (second, top, (100, height))])
            self.assertNotEqual(first, second)

            # Lines of 20 pt: the break ends line 2, at 20 to 40 pt.
            beside = lambda line: top < line + 20 and top + height > line
            self.assertEqual({
                None: beside(20) and beside(40),
                ", beside line 3 only": not beside(20) and beside(40),
                ", under line 3": not beside(40) and beside(90),
                ", under the first": not beside(90) and top > 90}[place], True, label)
            # Wherever line 3 starts, no later line's edge comes near a picture's edge.
            edges = [90, top, top + height]
            for start in (40, 90, top + height):
                for edge in edges:
                    if edge > start:
                        self.assertTrue(4 < (edge - start) % 20 < 16, (label, start, edge))
        self.assertEqual(kinds, [("left", "left"), ("left", "right"), ("left", "all"),
                                 ("left", "none"), ("right", "left"), ("right", "right"),
                                 ("left", "all"), ("left", "all"), ("left", "right")])


class TableVmergeExactMargins(ColumnsAndFloats, unittest.TestCase):
    NAME = "E-table-vmerge-exact-margins"
    MARGINS = [
        # bottom margins in points: the table's, the merge's first cell's, its continuing
        # cell's and those of the other cells of row 3
        (0, 8, 8, 0), (0, 0, 0, 0), (8, 0, 0, 0), (0, 8, 8, 0), (0, 0, 0, 0),
        (0, 20, 20, 0), (20, 0, 0, 0), (0, 0, 0, 20), (0, 0, 20, 0),
    ]

    def bottom(self, element, path):
        found = element.find(path)
        return 0 if found is None else int(found.get(f"{W}w")) / 20

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.check_labels_and_pages(self.NAME, [
            "5 lines of 20 pt; the merge's cells have an 8 pt bottom margin",
            "5 lines of 20 pt; no bottom margin",
            "5 lines of 20 pt; the table's bottom margin is 8 pt",
            "16 lines of 7 pt; the merge's cells have an 8 pt bottom margin",
            "16 lines of 7 pt; no bottom margin",
            "16 lines of 7 pt; the merge's cells have a 20 pt bottom margin",
            "16 lines of 7 pt; the table's bottom margin is 20 pt",
            "16 lines of 7 pt; only the other cells of row 3 have 20 pt at the bottom",
            "16 lines of 7 pt; only the continuing cell has a 20 pt bottom margin",
        ], (4, 7))
        for n, ((label, _, blocks), margins) in enumerate(zip(cases, self.MARGINS), 1):
            tbl = blocks[0]
            rows = tbl.findall(f"{W}tr")
            heights = [r.find(f"{W}trPr/{W}trHeight") for r in rows]
            self.assertEqual([None if h is None else (h.get(f"{W}val"), h.get(f"{W}hRule"))
                              for h in heights],
                             [None, ("600", "exact"), ("600", "exact"), None])
            cells = [r.findall(f"{W}tc") for r in rows]
            self.assertEqual(cells[1][0].find(f"{W}tcPr/{W}vMerge").get(f"{W}val"), "restart")
            self.assertIsNone(cells[2][0].find(f"{W}tcPr/{W}vMerge").get(f"{W}val"))
            mar = f"{W}tcPr/{W}tcMar/{W}bottom"
            table = self.bottom(tbl, f"{W}tblPr/{W}tblCellMar/{W}bottom")
            others = {self.bottom(c, mar) for c in cells[2][1:]}
            self.assertEqual((table, self.bottom(cells[1][0], mar),
                              self.bottom(cells[2][0], mar), *others), margins, label)
            self.assertIsNone(tbl.find(f"{W}tblPr/{W}tblCellMar/{W}top"))
            count, height = map(int, re.match(r"(\d+) lines of (\d+) pt", label).groups())
            merged = cells[1][0].findall(f"{W}p")
            self.assertEqual([b14_text(p) for p in merged],
                             [f"C{n:02d} m{k:02d}" for k in range(1, count + 1)])
            self.assertEqual({p.find(f"{W}pPr/{W}spacing").get(f"{W}line") for p in merged},
                             {str(height * 20)})
            sizes = {s.get(f"{W}val") for p in merged for s in p.iter(f"{W}sz")}
            self.assertEqual(sizes, {"12"} if height == 7 else set())
            # More text than the tallest span any reading gives: 60 pt and 20 at each row.
            self.assertGreaterEqual(count * height, 100)
            self.assertEqual(b14_text(rows[3].find(f"{W}tc")), f"C{n:02d} row 4")
        # With 7 pt lines, no cut of a span of 60 pt, with a margin of 8 or 20 pt once or
        # in both rows, ends within 0.8 pt of a line's edge.
        for cut in (40, 52, 60, 68, 76, 80, 100):
            self.assertGreater(min(cut % 7, 7 - cut % 7), 0.8, cut)


class TablesJoinedFormats(ColumnsAndFloats, unittest.TestCase):
    NAME = "E-tables-joined-formats"

    def facts(self, tbl):
        style = tbl.find(f"{W}tblPr/{W}tblStyle")
        look = tbl.find(f"{W}tblPr/{W}tblLook")
        on = {key: look.get(W + key) for key in
              ("firstRow", "lastRow", "firstColumn", "lastColumn", "noHBand", "noVBand")}
        rows = tbl.findall(f"{W}tr")
        state = {(1, 1, 1, 1, 0, 0): "on", (0, 0, 0, 0, 1, 1): "off"}[
            tuple(int(v) for v in on.values())]
        return (None if style is None else style.get(f"{W}val"), state, len(rows),
                len(rows[0].findall(f"{W}tc")),
                [k for k, r in enumerate(rows, 1)
                 if r.find(f"{W}trPr/{W}tblHeader") is not None],
                sum(int(g.get(f"{W}w")) for g in tbl.find(f"{W}tblGrid")))

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.check_labels_and_pages(self.NAME, [
            "both tables in style Joined, every condition on",
            "the second table in style Other",
            "the second table's w:tblLook with every condition off",
            "the first table's w:tblLook with every condition off",
            "27 lines, then both tables with w:tblHeader on their first row",
            "the second table without w:tblStyle",
            "the second table with four columns over the same width",
            "one table of 8 rows in style Joined (to compare)",
            "the first table with five rows, every condition on",
        ], range(2, 10))
        base = ("Joined", "on", 4, 3, [], 9000)
        head = ("Joined", "on", 4, 3, [1], 9000)
        expected = [
            [base, base], [base, ("Other",) + base[1:]],
            [base, ("Joined", "off") + base[2:]], [("Joined", "off") + base[2:], base],
            [head, head], [base, (None,) + base[1:]],
            [base, ("Joined", "on", 4, 4, [], 9000)], [("Joined", "on", 8, 3, [], 9000)],
            [("Joined", "on", 5, 3, [], 9000), base],
        ]
        for n, ((_, _, blocks), tables) in enumerate(zip(cases, expected), 1):
            found = [b for b in blocks if b.tag == f"{W}tbl"]
            self.assertEqual([self.facts(t) for t in found], tables, n)
            # Nothing between the tables, and an empty paragraph after them.
            first = blocks.index(found[0])
            self.assertEqual(blocks[first:first + len(found)], found)
            self.assertEqual(b14_text(blocks[-1]), "")
            for part_number, tbl in enumerate(found, 1):
                for r, row in enumerate(tbl.findall(f"{W}tr"), 1):
                    for c, cell in enumerate(row.findall(f"{W}tc"), 1):
                        self.assertEqual(b14_text(cell), f"C{n:02d} t{part_number} r{r}c{c}")
        lines = [b for b in cases[4][2] if b.tag == f"{W}p"][:-1]
        self.assertEqual(self.numbers(lines, r"C05 line (\d\d)"), list(range(1, 28)))
        # Bands of one row after a first row: where the second table starts them again, its
        # rows have other bands than where they run on only after an odd number of rows.
        for tables, told in ((expected[0], False), (expected[8], True)):
            first = tables[0][2]
            again = [(r - 2) % 2 for r in range(2, 5)]
            on = [(first + r - 2) % 2 for r in range(2, 5)]
            self.assertEqual(again != on, told)
        # Six rows fit below the label and 27 lines, the seventh does not.
        below = 697.9 - 28 * 20
        self.assertTrue(6 * 20.5 + 0.5 + 0.8 < below < 7 * 20.5 + 0.5 - 0.8)
        styles = {s.get(f"{W}styleId"): s for s in
                  self.xml(self.NAME, "word/styles.xml").iter(f"{W}style")}
        fills = {}
        for name in ("Joined", "Other"):
            # Without a band size Word draws no bands (E-table-style-bands, case 01).
            band = styles[name].find(f"{W}tblPr/{W}tblStyleRowBandSize")
            self.assertEqual(band.get(f"{W}val"), "1")
            conditions = styles[name].findall(f"{W}tblStylePr")
            self.assertEqual([c.get(f"{W}type") for c in conditions],
                             ["firstRow", "lastRow", "firstCol", "lastCol", "band1Horz",
                              "band2Horz"])
            fills[name] = [int(c.find(f"{W}tcPr/{W}shd").get(f"{W}fill")[:2], 16)
                           for c in conditions]
        levels = sorted(fills["Joined"] + fills["Other"])
        self.assertGreaterEqual(min(b - a for a, b in zip(levels, levels[1:])), 8)
        self.assertLessEqual(levels[-1], 0xF4)


class FloatingTables(ColumnsAndFloats):
    def floating(self, tbl):
        """A floating table's w:tblpPr, w:tblOverlap, width in twips, rows' texts and
        repeated rows; its rows are exactly 20 pt."""
        pr = tbl.find(f"{W}tblPr")
        position = {k[len(W):]: v for k, v in pr.find(f"{W}tblpPr").attrib.items()}
        self.assertEqual((position.pop("leftFromText"), position.pop("rightFromText")),
                         ("180", "180"))
        overlap = pr.find(f"{W}tblOverlap")
        (column,) = tbl.find(f"{W}tblGrid")
        self.assertEqual(pr.find(f"{W}tblW").get(f"{W}w"), column.get(f"{W}w"))
        rows = tbl.findall(f"{W}tr")
        for row in rows:
            height = row.find(f"{W}trPr/{W}trHeight")
            self.assertEqual((height.get(f"{W}val"), height.get(f"{W}hRule")),
                             ("400", "exact"))
        return (position, None if overlap is None else overlap.get(f"{W}val"),
                int(column.get(f"{W}w")), [b14_text(r) for r in rows],
                [k for k, r in enumerate(rows, 1)
                 if r.find(f"{W}trPr/{W}tblHeader") is not None])

    def rows(self, name, count):
        return [f"{name} r{k:02d}" for k in range(1, count + 1)]


class TableFloatText(FloatingTables, unittest.TestCase):
    LABELS = [
        "w:tblpX 1, w:tblpY 1, measured from the text",
        "w:tblpX 1, w:tblpY 475",
        "as case 01, 12 pt before the paragraph after the table",
        "w:horzAnchor margin, w:tblpXSpec center, w:tblpY 1",
        "as case 01, the table as wide as the text, 451.3 pt",
        "as case 05, with w:topFromText and w:bottomFromText 200",
        "w:tblpX 1, w:tblpY -400",
        "as case 01, then an empty paragraph and a heading with keepNext",
    ]
    PLAIN = {"vertAnchor": "text", "tblpX": "1", "tblpY": "1"}

    def test_cases(self):
        plain = self.PLAIN
        distances = {"topFromText": "200", "bottomFromText": "200"}
        positions = [plain, {**plain, "tblpY": "475"}, plain,
                     {"vertAnchor": "text", "horzAnchor": "margin", "tblpXSpec": "center",
                      "tblpY": "1"}, plain, {**plain, **distances},
                     {**plain, "tblpY": "-400"}, plain]
        widths = [4000, 4000, 4000, 4000, 9026, 9026, 4000, 4000]
        for name, mode in (("E-table-float-text", 15), ("E-table-float-text-14", 14)):
            self.check_defaults(name, mode)
            cases = self.check_labels_and_pages(name, self.LABELS, range(2, 9))
            for n, (_, _, blocks) in enumerate(cases, 1):
                before, tbl, *rest = blocks
                self.assertEqual(b14_text(before), " ".join(
                    f"Before {k:02d} of case {n:02d} stands above the table."
                    for k in range(1, 6)))
                width = carlito_width(b14_text(before), 11, LIBERATION_SANS) / TEXT_PT
                self.assertTrue(2.1 < width < 2.9, width)
                self.assertEqual(self.floating(tbl), (
                    positions[n - 1], None, widths[n - 1], self.rows(f"C{n:02d}", 3), []))
                if n == 8:
                    empty, heading, after = rest
                    self.assertEqual(b14_text(empty), "")
                    self.assertEqual(b14_text(heading), "C08 heading kept with the next")
                    self.assertIsNotNone(heading.find(f"{W}pPr/{W}keepNext"))
                else:
                    (after,) = rest
                self.assertEqual(b14_text(after), rules.wrap_text(n, 24))
                if n == 3:
                    self.assertEqual(self.spacing(after), (12, 0, 20, "exact"))
                else:
                    self.assertIsNone(after.find(f"{W}pPr/{W}spacing"))
                lines = carlito_width(b14_text(after), 11, LIBERATION_SANS) / TEXT_PT
                self.assertTrue(10.5 < lines < 12, lines)
        self.check_twins("E-table-float-text")


class TableFloatPages(FloatingTables, unittest.TestCase):
    def test_cases(self):
        text = {"vertAnchor": "text", "tblpX": "1", "tblpY": "1"}

        def page(y):
            return {"vertAnchor": "page", "horzAnchor": "margin", "tblpY": str(y)}

        expected = [(24, text, 20, []), (24, text, 20, [1]), (3, text, 60, []),
                    (3, page(16000), 3, []), (3, page(14800), 3, [])]
        for name, mode in (("E-table-float-pages", 15), ("E-table-float-pages-14", 14)):
            self.check_defaults(name, mode)
            cases = self.check_labels_and_pages(name, [
                "24 lines, then 20 rows of 20 pt measured from the text",
                "as case 01, with a repeated header row",
                "3 lines, then 60 rows of 20 pt measured from the text",
                "3 rows 800 pt from the top of the page, past the page's edge",
                "3 rows 740 pt from the top of the page, past the bottom margin",
            ], range(2, 6))
            for n, ((_, _, blocks), (lines, position, rows, header)) in enumerate(
                    zip(cases, expected), 1):
                self.assertEqual(len(blocks), lines + 7)
                self.assertEqual(self.numbers(blocks[:lines], rf"C{n:02d} line (\d\d)"),
                                 list(range(1, lines + 1)))
                self.assertEqual(self.floating(blocks[lines]), (
                    position, None, 4000, self.rows(f"C{n:02d}", rows), header))
                self.assertEqual(b14_text(blocks[lines + 1]), f"C{n:02d} anchor paragraph")
                self.assertEqual(self.numbers(blocks[lines + 2:], rf"C{n:02d} after (\d\d)"),
                                 list(range(1, 6)))
        sect = self.body("E-table-float-pages").find(f"{W}sectPr")
        _, height, _, _, _, bottom = b14_geometry(sect)
        # Case 01: 198 pt are left under the label and 24 lines, for 9 of the rows.
        self.assertAlmostEqual(697.9 - 25 * 20, 197.9)
        self.assertGreater(800 + 3 * 20, height + 0.8)
        self.assertTrue(height - bottom < 740 + 3 * 20 and 740 + 3 * 20.5 < height - 0.8)
        self.check_twins("E-table-float-pages")


class TableFloatMany(FloatingTables, unittest.TestCase):
    NAME = "E-table-float-many"
    PLACE = {"vertAnchor": "page", "horzAnchor": "margin", "tblpX": "1", "tblpY": "3000"}

    def picture(self, p):
        (anchor,) = p.iter(f"{WP}anchor")
        facts = b14_anchor(anchor)
        self.assertEqual(anchor.get("allowOverlap"), "1")
        return facts["across"], facts["down"], facts["size"], facts["wrap"]

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.check_labels_and_pages(self.NAME, [
            "tables A and B at one place, w:tblOverlap never, a paragraph between",
            "as case 01, without w:tblOverlap",
            "as case 02, without the paragraph between the tables",
            "a square picture and a table at one place, without w:tblOverlap",
            "as case 04, with w:tblOverlap never",
            "a table floating at the right of a cell 300 pt wide of another table",
        ], range(2, 7))
        for n, overlap, parted in ((1, "never", True), (2, None, True), (3, None, False)):
            blocks = cases[n - 1][2]
            tables = [b for b in blocks if b.tag == f"{W}tbl"]
            self.assertEqual(
                [self.floating(t) for t in tables],
                [(self.PLACE, overlap, 4000, self.rows(f"C{n:02d} {name}", 3), [])
                 for name in "AB"])
            self.assertEqual([b.tag[len(W):] for b in blocks],
                             ["tbl", "p", "tbl", "p"] if parted else ["tbl", "tbl", "p"])
            if parted:
                self.assertEqual(b14_text(blocks[1]), "")
            self.assertEqual(b14_text(blocks[-1]), rules.wrap_text(n, 24))
        for n, overlap in ((4, None), (5, "never")):
            tbl, p = cases[n - 1][2]
            self.assertEqual(self.floating(tbl), (
                self.PLACE, overlap, 4000, self.rows(f"C{n:02d}", 3), []))
            # The table's place: 150 pt from the top of the page, at the margin.
            self.assertEqual(self.picture(p), (("margin", 0.0), ("page", 150.0), (100, 100),
                                               "wrapSquare"))
            self.assertEqual(b14_text(p), rules.wrap_text(n, 24))
        outer, after = cases[5][2]
        self.assertIsNone(outer.find(f"{W}tblPr/{W}tblpPr"))
        (cell,) = outer.findall(f"{W}tr/{W}tc")
        self.assertEqual(cell.find(f"{W}tcPr/{W}tcW").get(f"{W}w"), "6000")
        before, inner, text = [c for c in cell if c.tag != f"{W}tcPr"]
        self.assertEqual(b14_text(before), "C06 cell before the inner table")
        self.assertEqual(self.floating(inner), (
            {"vertAnchor": "text", "tblpXSpec": "right", "tblpY": "1"}, None, 2000,
            self.rows("C06 inner", 3), []))
        self.assertEqual(b14_text(text), rules.wrap_text(6, 8))
        self.assertEqual(b14_text(after), "C06 after the outer table")


class AnchorOpenCases(unittest.TestCase):
    """#314's open cases: an anchor right after a letter, a picture centred on or aligned to
    the bottom of its paragraph, pictures of one relativeHeight and the margin areas with a
    gutter; every label against its markup."""

    # The helpers of the documents of batch 14 part B.
    setUp = FloatingObjectDocuments.setUp
    parts = FloatingObjectDocuments.parts
    body = FloatingObjectDocuments.body
    cases = FloatingObjectDocuments.cases
    check_paged = FloatingObjectDocuments.check_paged

    NAMES = ("E-anchor-character-letter", "E-anchor-paragraph-align", "E-anchor-stack-equal",
             "E-anchor-inside-strip", "E-anchor-inside-strip-mirror")

    def test_labels_are_one_line(self):
        # Each label fits one line of its section in Carlito, Calibri's twin, with 12 pt to
        # spare; each document has one section.
        for name in self.NAMES:
            width, _, left, right, _, _ = b14_geometry(self.body(name).find(f"{W}sectPr"))
            for _, p in self.cases(name).values():
                self.assertLess(carlito_width(b14_text(p)) + 12, width - left - right,
                                f"{name}: {b14_text(p)}")
        names = [doc.name for doc in DOCUMENTS]
        first = names.index(self.NAMES[0])
        self.assertEqual(names[first:first + len(self.NAMES)], list(self.NAMES))

    def anchored_after(self, name, label_p):
        """The first paragraph after a label's that holds a floating picture."""
        paragraphs = self.body(name).findall(f"{W}p")
        return next(q for q in paragraphs[paragraphs.index(label_p) + 1:]
                    if list(q.iter(f"{WP}anchor")))

    def test_anchor_character_letter(self):
        name = "E-anchor-character-letter"
        line = carlito_line_height(11)
        found = []
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            self.assertIsNotNone(label_p.find(f"{W}pPr/{W}keepNext"))
            p = self.anchored_after(name, label_p)
            (anchor,) = p.iter(f"{WP}anchor")
            facts = b14_anchor(anchor)
            relative, value = facts["across"]
            self.assertEqual(relative, "character")
            if isinstance(value, str):
                words = {"left": "aligned left against", "center": "centred on",
                         "right": "aligned right against"}[value]
                self.assertTrue(label.startswith(f"Case {n:02d}: {words} the character of "
                                                 "the anchor, "), label)
            else:
                self.assertTrue(label.startswith(f"Case {n:02d}: {value:g} pt from the "
                                                 "character of the anchor, "), label)
            self.assertEqual((facts["down"], facts["size"], facts["wrap"], facts["behind"]),
                             (("paragraph", 18), (96, 48), "wrapNone", False))
            # What comes before the anchor's run.
            runs = p.findall(f"{W}r")
            at = next(k for k, r in enumerate(runs) if r.find(f".//{WP}anchor") is not None)
            before = "".join(b14_text(r) for r in runs[:at])
            after = "".join(b14_text(r) for r in runs[at + 1:])
            self.assertTrue(after.startswith("MMM"), label)
            if at == 0:
                kind = "first in its paragraph"
            elif before.endswith("M"):
                kind = "right after the letter M"
            elif before.endswith(",  "):
                kind = "after two spaces"
            else:
                self.assertTrue(before.endswith(", "), label)
                kind = "after a space"
            self.assertTrue(label.endswith(kind), label)
            found.append((value, kind))
            # One line, the picture below it and within the paragraph's 60 pt after.
            self.assertLess(carlito_width(b14_text(p)) + 12, rules.TEXT_W / 20)
            after_pt = int(p.find(f"{W}pPr/{W}spacing").get(f"{W}after")) / 20
            self.assertEqual(after_pt, 60)
            self.assertGreater(18, line)
            self.assertLessEqual(18 + 48, line + after_pt)
        letter = "right after the letter M"
        self.assertEqual(found, [(0, letter), ("left", letter), ("center", letter),
                                 ("right", letter), (0, "after a space"),
                                 (0, "after two spaces"), (0, "first in its paragraph")])
        # The comment's numbers: M is 9.4 pt wide, almost four spaces.
        m, space = carlito_width("M"), carlito_width(" ")
        self.assertAlmostEqual(m, 9.4, places=1)
        self.assertTrue(3.5 < m / space < 4)
        purpose = self.docs[name].purpose
        for claim in ("follows a letter directly (an offset of 0 pt, aligned left, centred and "
                      "right), one space or two, or nothing, first in its paragraph",
                      "18 pt below its paragraph's top"):
            self.assertIn(claim, purpose)

    def test_anchor_paragraph_align(self):
        name = "E-anchor-paragraph-align"
        paragraphs = self.body(name).findall(f"{W}p")
        h = carlito_line_height(11)
        found = []
        for n, (page, label_p) in self.cases(name).items():
            label = b14_text(label_p)
            at = paragraphs.index(label_p)
            spacer, p = paragraphs[at + 1], paragraphs[at + 2]
            spacing = spacer.find(f"{W}pPr/{W}spacing")
            self.assertEqual((b14_text(spacer), spacing.get(f"{W}line"),
                              spacing.get(f"{W}lineRule")), ("", "720", "exact"))
            for kept in (label_p, spacer):
                self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepNext"))
            self.assertIsNotNone(p.find(f"{W}pPr/{W}keepLines"))
            after = int(p.find(f"{W}pPr/{W}spacing").get(f"{W}after")) / 20
            self.assertEqual(after, 36)
            lines_ = b14_lines(p)
            count = len(lines_)
            (holder,) = [k for k, (_, drawings) in enumerate(lines_, 1) if drawings]
            self.assertEqual([t for t, _ in lines_],
                             [f"Case {n:02d} line {k}" + (" holds the anchor" if k == holder
                                                          else "")
                              for k in range(1, count + 1)])
            (facts,) = [b14_anchor(a) for a in lines_[holder - 1][1]]
            relative, align = facts["down"]
            self.assertEqual(relative, "paragraph")
            self.assertEqual((facts["across"], facts["size"], facts["wrap"]),
                             (("margin", rules.FIRST_ACROSS), (96, 48), "wrapNone"))
            words = {"center": "centred on", "bottom": "aligned bottom against",
                     "top": "aligned top against"}[align]
            if count == 1:
                what = "its paragraph of one line"
                # Shorter than the picture, which the label says but for the top's case.
                self.assertLess(h, facts["size"][1])
                if align != "top":
                    what += ", shorter than the picture"
            else:
                self.assertEqual(count, 5)
                what = f"its paragraph of five lines, anchored in line {holder}"
            compare = " (to compare)" if align == "top" else ""
            self.assertEqual(label, f"Case {n:02d}: {words} {what}{compare}")
            found.append((count, holder, align))
            # The lines lie left of the picture; a picture that reaches above or below its
            # paragraph by its height less the paragraph's stays within the empty line above
            # and the space after.
            for text_line, _ in lines_:
                self.assertLess(carlito_width(text_line), rules.FIRST_ACROSS)
            self.assertLessEqual(facts["size"][1] - count * h, 36)
        self.assertEqual(found, [(5, 3, "center"), (5, 3, "bottom"), (5, 3, "top"),
                                 (5, 5, "center"), (5, 5, "bottom"), (1, 1, "center"),
                                 (1, 1, "bottom"), (1, 1, "top")])
        self.assertIn("a paragraph of five lines anchored in line 3 and in line 5, and a "
                      "paragraph of one line, shorter than the picture",
                      self.docs[name].purpose)

    def test_anchor_stack_equal(self):
        name = "E-anchor-stack-equal"
        parts = self.parts(name)
        rels = {r.get("Id"): r.get("Target")
                for r in ElementTree.fromstring(parts["word/_rels/document.xml.rels"])}

        def shade(facts):
            level = png_level(parts["word/" + rels[facts["picture"]]])
            return {64: "dark", 208: "light"}[level]

        paragraphs = self.body(name).findall(f"{W}p")
        cases = self.cases(name)
        self.assertEqual([page for page, _ in cases.values()], [1, 2, 3, 4, 5, 6])
        found, heights, ids = [], [], []
        for n, (page, label_p) in cases.items():
            label = b14_text(label_p)
            self.assertEqual(label_p.find(f"{W}pPr/{W}pageBreakBefore") is not None, n > 1)
            p = paragraphs[paragraphs.index(label_p) + 1]
            self.assertEqual([t for t, _ in b14_lines(p)],
                             [f"Text of case {n:02d}, which the pictures lie over or under, "
                              f"line {k}" for k in range(1, 6)])
            here = [b14_anchor(a) for a in label_p.iter(f"{WP}anchor")]
            below = [b14_anchor(a) for a in p.iter(f"{WP}anchor")]
            ids += [a.find(f"{WP}docPr").get("id") for q in (label_p, p)
                    for a in q.iter(f"{WP}anchor")]
            every = here + below
            self.assertEqual(sorted(shade(f) for f in every), ["dark", "light"], label)
            self.assertEqual(len({f["height"] for f in every}), 1, label)
            heights.append(every[0]["height"])
            layers = {f["behind"] for f in every}
            self.assertEqual(len(layers), 1, label)
            layer = "both behind the text" if layers == {True} else "both in front"
            self.assertTrue(label.startswith(f"Case {n:02d}: {layer}, one relativeHeight, "),
                            label)
            if here:
                ((first,), (second,)) = here, below
                self.assertTrue(label.endswith(f"{shade(first)} anchored here, "
                                               f"{shade(second)} below"), label)
                order = ("split", shade(first))
            else:
                self.assertTrue(label.endswith(f"{shade(every[0])} written first"), label)
                order = ("written", shade(every[0]))
            found.append((layer, *order))
            # The light one 48 pt right of and 24 pt below the dark one, overlapping it by a
            # quarter, both from the margins, under the label's line.
            dark, light = sorted(every, key=lambda f: shade(f))
            self.assertEqual((dark["across"], dark["down"]), (("margin", 100), ("margin", 30)))
            self.assertEqual((light["across"], light["down"]), (("margin", 148), ("margin", 54)))
            self.assertGreater(30, carlito_line_height(11))
            for f in every:
                self.assertEqual((f["size"], f["wrap"]), ((96, 48), "wrapNone"))
        self.assertEqual(found, [("both in front", "written", "dark"),
                                 ("both in front", "written", "light"),
                                 ("both behind the text", "written", "dark"),
                                 ("both behind the text", "written", "light"),
                                 ("both in front", "split", "dark"),
                                 ("both in front", "split", "light")])
        self.assertEqual(len(set(heights)), len(heights))
        self.assertEqual(sorted(int(i) for i in ids), list(range(1, 13)))

    def test_anchor_inside_strip(self):
        placements = [("aligned right", "insideMargin", "right"),
                      ("centred", "insideMargin", "center"),
                      ("aligned left", "outsideMargin", "left"),
                      ("centred", "outsideMargin", "center"),
                      ("aligned right", "leftMargin", "right"),
                      ("aligned left", "rightMargin", "left")]
        documents = {}
        for name, mirrored in (("E-anchor-inside-strip", False),
                               ("E-anchor-inside-strip-mirror", True)):
            parts = self.parts(name)
            settings = ElementTree.fromstring(parts["word/settings.xml"])
            self.assertEqual(settings.find(f"{W}mirrorMargins") is not None, mirrored)
            documents[name] = parts["word/document.xml"]
            body = self.body(name)
            self.assertEqual([p for p in body.findall(f"{W}p")
                              if p.find(f"{W}pPr/{W}sectPr") is not None], [], "one section")
            cases = self.check_paged(name, list(range(1, 13)))
            found = []
            for n, (page, p, sect) in cases.items():
                label = b14_text(p)
                match = re.fullmatch(r"Case (\d\d): (aligned right|centred|aligned left) in "
                                     r"(\w+); page (\d+), (odd|even)", label)
                self.assertIsNotNone(match, label)
                self.assertEqual((int(match[4]), match[5]),
                                 (page, "odd" if page % 2 else "even"), label)
                (anchor,) = p.iter(f"{WP}anchor")
                facts = b14_anchor(anchor)
                self.assertEqual((facts["size"], facts["down"], facts["wrap"]),
                                 ((48, 24), ("page", 400), "wrapNone"))
                area, align = facts["across"]
                self.assertEqual((match[3], {"right": "aligned right", "center": "centred",
                                             "left": "aligned left"}[align]),
                                 (area, match[2]), label)
                found.append((match[2], area, align, match[5]))
                # A gutter of 36 pt on the margins of 72 and 144 pt; the picture fits the
                # narrowest margin area and lies below the label's line.
                width, height, left, right, top, bottom = b14_geometry(sect)
                self.assertEqual(sect.find(f"{W}pgMar").get(f"{W}gutter"), "720")
                self.assertEqual((width, height, left, right, top, bottom),
                                 (595.3, 841.9, 108, 144, 72, 144))
                self.assertLessEqual(facts["size"][0], min(left - 36, right) - 24)
                self.assertGreater(facts["down"][1], top + 100 + carlito_line_height(11))
            self.assertEqual(found, [(*placement, parity) for placement in placements
                                     for parity in ("odd", "even")])
            purpose = self.docs[name].purpose
            self.assertIn("with a gutter of 36 pt", purpose)
            self.assertIn(("with" if mirrored else "without") + " mirrored margins", purpose)
            self.assertIn("aligned right and centred in insideMargin, aligned left and centred "
                          "in outsideMargin, aligned right in leftMargin and left in "
                          "rightMargin, each on an odd and an even page", purpose)
        # The two documents differ only in their settings.
        self.assertEqual(*documents.values())


NOTO_CFF = CARLITO.parents[1] / "noto/NotoSans-Regular.otf"


def noto_metrics(font):
    """Noto Sans's OS/2 typographic ascent, descent and line gap, its superscript size and
    offset, in em, and whether it sets USE_TYPO_METRICS (bit 7 of fsSelection)."""
    tables = font_tables(font)
    (units,) = struct.unpack(">H", tables[b"head"][18:20])
    os2 = tables[b"OS/2"]
    (superscript,) = struct.unpack(">h", os2[20:22])
    (offset,) = struct.unpack(">h", os2[24:26])
    (selection,) = struct.unpack(">H", os2[62:64])
    ascender, descender, gap = struct.unpack(">hhh", os2[68:74])
    return (ascender / units, -descender / units, gap / units, superscript / units,
            offset / units, bool(selection & 0x80))


def superscript_rise(ascent, gap, size, drawn):
    """How far Word raises a superscript drawn at drawn pt beside text of size pt, in a face
    of this ascent and line gap (em): the ascent with the gap at size less the ascent at
    drawn, each in whole dots of 600 dpi, then to the half point (display.rs)."""
    def dots(points):
        return round(points * 600 / 72)

    def half_point(count):
        return round(count * 72 / 600 * 2) / 2

    top = half_point(round(ascent * dots(size)) + round(gap * dots(size)))
    return top - half_point(round(ascent * dots(drawn)))


class PositionCases:
    """What the documents of #680 share: a paragraph of Noto Sans 10 pt for each case, its
    lines broken by w:br and labelled, every run and the paragraph mark with the case's run
    properties, no space before or after, widow control off, each case from a new page; in
    compatibility modes 15 and 12."""

    PREFIX = ""
    LABEL = None

    def setUp(self):
        ascent, descent, gap, superscript, offset, typo = noto_metrics(NOTO_CFF)
        # The TrueType build installed for Word's renders has the same metrics, and Word lays
        # it out by them (E-line-fonts-truetype).
        self.assertEqual(noto_metrics(NOTO_TRUETYPE),
                         (ascent, descent, gap, superscript, offset, typo))
        self.assertTrue(typo)
        self.assertEqual(gap, 0)
        self.ascent, self.descent, self.gap = ascent, descent, gap
        self.superscript, self.offset = superscript, offset
        self.docs = [doc for doc in DOCUMENTS
                     if doc.name in (self.PREFIX, f"{self.PREFIX}-12")]
        self.assertEqual({(doc.name, doc.mode) for doc in self.docs},
                         {(self.PREFIX, 15), (f"{self.PREFIX}-12", 12)})

    def body(self, doc):
        parts = dict(rules.parts(doc))
        # Mode 12 is Word's default without a compatibilityMode setting.
        self.assertEqual(compat_mode(parts), None if doc.mode == 12 else doc.mode)
        self.assertTrue(doc.purpose.endswith(f"; in compatibility mode {doc.mode}"))
        self.assertLessEqual(len(doc.purpose), 700)
        # No flag of w:compat, such as usePrinterMetrics, lays the lines out otherwise.
        self.assertEqual(doc.compat_flags, ())
        body = ElementTree.fromstring(parts["word/document.xml"]).find(f"{W}body")
        # The one section has no header or footer, which could push the body's edges, and
        # nothing else that lays its page out.
        self.assertEqual([child.tag for child in body.find(f"{W}sectPr")],
                         [f"{W}{name}" for name in ("pgSz", "pgMar", "cols", "docGrid")])
        # A document grid without a type, which lays no line out.
        self.assertEqual(body.find(f"{W}sectPr/{W}docGrid").attrib, {f"{W}linePitch": "360"})
        # The defaults raise or indent no text, and Normal, the paragraphs' style, adds
        # nothing to them.
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        defaults = styles.find(f"{W}docDefaults")
        self.assertEqual([child.tag for child in defaults.find(f"{W}rPrDefault/{W}rPr")],
                         [f"{W}{name}" for name in ("rFonts", "sz", "szCs", "lang")])
        self.assertEqual([child.tag for child in defaults.find(f"{W}pPrDefault/{W}pPr")],
                         [f"{W}widowControl", f"{W}spacing"])
        normal = [style for style in styles.findall(f"{W}style")
                  if style.get(f"{W}styleId") == "Normal"]
        self.assertEqual([[child.tag for child in style] for style in normal],
                         [[f"{W}name", f"{W}qFormat"]])
        paragraphs = body.findall(f"{W}p")
        self.assertEqual(b14_text(paragraphs[-1]), "End of the document.")
        self.assertEqual(len(list(body)), len(paragraphs) + 1)
        return body, paragraphs[:-1]

    def case(self, p, n):
        """Case n's paragraph: the label of its first line, its lines, its run properties
        and its w:spacing; the runs holding a drawing come first."""
        ppr = p.find(f"{W}pPr")
        self.assertEqual([child.tag for child in ppr],
                         [f"{W}pageBreakBefore"] * (n > 1)
                         + [f"{W}widowControl", f"{W}spacing", f"{W}rPr"])
        self.assertEqual(ppr.find(f"{W}widowControl").get(f"{W}val"), "0")
        mark = ElementTree.tostring(ppr.find(f"{W}rPr"))
        runs = p.findall(f"{W}r")
        self.assertEqual([None if r.find(f"{W}rPr") is None
                          else ElementTree.tostring(r.find(f"{W}rPr")) for r in runs],
                         [mark] * len(runs))
        props = ppr.find(f"{W}rPr")
        fonts = props.find(f"{W}rFonts")
        self.assertEqual({fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia",
                                                                 "cs")}, {"Noto Sans"})
        self.assertEqual((props.find(f"{W}sz").get(f"{W}val"),
                          props.find(f"{W}szCs").get(f"{W}val")), ("20", "20"))
        space = ppr.find(f"{W}spacing")
        self.assertEqual((space.get(f"{W}before"), space.get(f"{W}after")), ("0", "0"))
        # No w:beforeLines, w:beforeAutospacing or the like, which Word puts before those.
        self.assertEqual(set(space.attrib),
                         {f"{W}{name}" for name in ("before", "after", "line", "lineRule")})
        # Every break ends a line, not a page or a column.
        self.assertEqual([br.attrib for br in p.iter(f"{W}br")],
                         [{}] * len(p.findall(f".//{W}br")))
        found = b14_lines(p)
        texts = [line for line, _ in found]
        label = texts[0]
        self.assertTrue(label.startswith(f"Case {n:02d} line 01: "), label)
        self.assertEqual(texts[1:], [f"Case {n:02d} line {k:02d}"
                                     for k in range(2, len(texts) + 1)])
        # No line wraps: each fits the column in Noto Sans 10 pt.
        for value in texts:
            self.assertLess(carlito_width(value, 10, NOTO_TRUETYPE), 451.3, value)
        drawings = [d for _, items in found for d in items]
        self.assertEqual([d for d in found[0][1]], drawings)
        return label, len(texts), props, space, drawings

    def shift(self, props):
        """The w:position of run properties, in points, and their w:vertAlign."""
        position = props.find(f"{W}position")
        align = props.find(f"{W}vertAlign")
        order = [child.tag[len(W):] for child in props]
        self.assertEqual(order, ["rFonts"] + ["position"] * (position is not None)
                         + ["sz", "szCs"] + ["vertAlign"] * (align is not None))
        return (0 if position is None else int(position.get(f"{W}val")) / 2,
                None if align is None else align.get(f"{W}val"))


class LoweredFoot(PositionCases, unittest.TestCase):
    """#680, cases 1 to 3: lines lowered by w:position at the foot of a page, the 36th line
    of exact spacing ending 1 pt above the body's bottom; every edge recomputed from Noto
    Sans's metrics."""

    PREFIX = "E-lowered-foot"
    LABEL = re.compile(r"Case (\d\d) line 01: lowered (\d+) pt \(w:position (-\d+)\), "
                       r"(?:lines of exactly (\d+) pt|(single spacing))")
    # (lowered, exact height or None for single spacing, lines), as #680 names the cases; a
    # paragraph of single lines needs more lines than 40 for a page to end inside it.
    CASES = [(30, 20, 40), (30, None, 60), (10, 20, 40)]

    def test_cases(self):
        for doc in self.docs:
            body, cases = self.body(doc)
            width, height, left, right, top, bottom = b14_geometry(body.find(f"{W}sectPr"))
            self.assertEqual((width, height, left, right, top, bottom),
                             (595.3, 841.9, 72, 72, 100.9, 20))
            body_end = height - bottom
            # 36 lines of 20 pt fill the body but for 1 pt.
            self.assertEqual(round(body_end - top - 36 * 20, 6), 1)
            self.assertIn("a bottom margin of 20 pt, whose body holds 36 lines of 20 pt and "
                          "1 pt", doc.purpose)
            found = []
            for n, p in enumerate(cases, 1):
                label, count, props, space, drawings = self.case(p, n)
                with self.subTest(doc=doc.name, case=n, label=label):
                    self.assertEqual(drawings, [])
                    match = self.LABEL.fullmatch(label)
                    self.assertIsNotNone(match)
                    lowered = int(match[2])
                    self.assertEqual(int(match[3]), -2 * lowered)
                    self.assertEqual(self.shift(props), (-lowered, None))
                    exact = int(match[4]) if match[4] else None
                    found.append((lowered, exact, count))
                    if exact:
                        self.assertEqual((space.get(f"{W}line"), space.get(f"{W}lineRule")),
                                         (str(exact * 20), "exact"))
                        # The last line the body holds, its baseline at 0.8 of it
                        # (E-line-exact), and where its lowered glyphs are drawn.
                        last = top + 35 * exact
                        self.assertEqual(round(body_end - (last + exact), 6), 1)
                        baseline = last + 0.8 * exact + lowered
                        glyph_top = baseline - self.ascent * 10
                        glyph_end = baseline + self.descent * 10
                        # The glyphs reach below the body, the top of them on the page.
                        self.assertLess(glyph_top, height)
                        self.assertGreater(glyph_end, body_end)
                        if lowered > bottom:
                            # Lowered more than the bottom margin: the baseline past the
                            # page's edge.
                            self.assertEqual(round(baseline - height, 6), 5)
                            self.assertIn(f"lowered {lowered} pt, past the page's edge",
                                          doc.purpose)
                        else:
                            self.assertLess(glyph_end, height - 10)
                            self.assertLess(glyph_top, body_end)
                            self.assertIn(f"lowered {lowered} pt, into the bottom margin",
                                          doc.purpose)
                    else:
                        self.assertEqual(match[5], "single spacing")
                        self.assertEqual((space.get(f"{W}line"), space.get(f"{W}lineRule")),
                                         ("240", "auto"))
                        # Whatever height the lowering gives a line, none, its own or down
                        # to the lowered glyphs, the paragraph passes the page's end, and the
                        # first line past the body's bottom is clear of an exact fit.
                        single = (self.ascent + self.descent) * 10
                        for line in (single, single + lowered, self.descent * 10 + lowered):
                            fit = int((body_end - top) // line)
                            self.assertLess(fit, count)
                            self.assertGreater(top + (fit + 1) * line - body_end, 0.8)
                            self.assertGreater(body_end - (top + fit * line), 0.8)
            self.assertEqual(found, self.CASES)
        self.assertEqual(self.docs[0].body, self.docs[1].body)


class RaisedBelowPicture(PositionCases, unittest.TestCase):
    """#680, cases 4 and 5: the first line below a floating picture as wide as the column,
    raised 20 pt or of superscripts, its glyphs ending about 1 pt above and past the page's
    edge and the body's bottom, and plain text about the body's bottom; every edge recomputed
    from Noto Sans's metrics and the picture's markup."""

    PREFIX = "E-raised-below-picture"
    LABEL = re.compile(r"Case (\d\d) line 01: (?:raised (\d+) pt, single spacing|"
                       r"(superscripts), exactly (\d+) pt|(not raised), single spacing), "
                       r"glyphs end (about )?1 pt (above|past) the (page's edge|body's bottom)")
    CASES = [(kind, edge, side) for kind in ("raised", "superscripts")
             for edge in ("page's edge", "body's bottom") for side in ("above", "past")]
    CASES += [("plain", "body's bottom", side) for side in ("above", "past")]

    def test_cases(self):
        for doc in self.docs:
            body, cases = self.body(doc)
            width, height, left, right, top, bottom = b14_geometry(body.find(f"{W}sectPr"))
            self.assertEqual((width, height, left, right, top, bottom),
                             (595.3, 841.9, 72, 72, 72, 10))
            self.assertIn("a bottom margin of 10 pt", doc.purpose)
            column, body_end = width - left - right, height - bottom
            found = []
            for n, p in enumerate(cases, 1):
                label, count, props, space, drawings = self.case(p, n)
                with self.subTest(doc=doc.name, case=n, label=label):
                    self.assertEqual(count, 40)
                    match = self.LABEL.fullmatch(label)
                    self.assertIsNotNone(match)
                    edge = {"page's edge": height, "body's bottom": body_end}[match[8]]
                    side = {"above": -1, "past": 1}[match[7]]
                    line_top = top + self.picture(p, drawings, column)
                    # The first line starts inside the body, as in #676.
                    self.assertLess(line_top, body_end - 2)
                    if match[3]:
                        exact = int(match[4])
                        self.assertEqual(self.shift(props), (0, "superscript"))
                        self.assertEqual((space.get(f"{W}line"), space.get(f"{W}lineRule")),
                                         (str(exact * 20), "exact"))
                        self.assertIsNotNone(match[6])
                        # The rise by the ascents (display.rs), and the smaller one of the
                        # font's own superscript offset, which no reference tells apart yet:
                        # the glyphs end on the side the label names by either.
                        drawn = self.superscript * 10
                        rises = (superscript_rise(self.ascent, self.gap, 10, drawn),
                                 self.offset * 10)
                        self.assertEqual(rises, (4, 3.5))
                        baseline = line_top + 0.8 * exact
                        for rise in rises:
                            glyph_end = baseline - rise + self.descent * drawn
                            self.assertGreaterEqual(round(side * (glyph_end - edge), 2), 0.74)
                            self.assertLessEqual(round(side * (glyph_end - edge), 2), 1.26)
                        kind = "superscripts"
                    else:
                        raised = int(match[2] or 0)
                        self.assertEqual(self.shift(props), (raised, None))
                        self.assertEqual((space.get(f"{W}line"), space.get(f"{W}lineRule")),
                                         ("240", "auto"))
                        self.assertIsNone(match[6])
                        # The line's ascent is the font's and the rise; its raised glyphs
                        # end their descent below the baseline raised by the rise.
                        baseline = line_top + self.ascent * 10 + raised
                        glyph_end = baseline - raised + self.descent * 10
                        self.assertAlmostEqual(glyph_end, edge + side, delta=0.006)
                        kind = "raised" if raised else "plain"
                        self.assertEqual(raised, 20 if match[2] else 0)
                    if kind != "plain":
                        self.assertGreater(baseline, edge)
                    found.append((kind, match[8], match[7]))
            self.assertEqual(found, self.CASES)
        self.assertEqual(self.docs[0].body, self.docs[1].body)

    def picture(self, p, drawings, column):
        """The height of the picture, the paragraph's only drawing: as wide as the column, at
        the margins' corner, wrapped top and bottom with no distances, visible, its image as
        large as its frame, anchored in the first run, which holds no text."""
        (anchor,) = drawings
        first = p.findall(f"{W}r")[0]
        self.assertIsNotNone(first.find(f".//{WP}anchor"))
        self.assertEqual(b14_text(first), "")
        facts = b14_anchor(anchor)
        self.assertEqual(tuple(int(anchor.get(f"dist{side}")) for side in "TBLR"), (0, 0, 0, 0))
        self.assertEqual((facts["across"], facts["down"], facts["wrap"]),
                         (("margin", 0.0), ("margin", 0.0), "wrapTopAndBottom"))
        self.assertEqual((facts["behind"], facts["hidden"], anchor.get("hidden")),
                         (False, False, None))
        self.assertEqual(facts["effects"], (0, 0, 0, 0))
        self.assertAlmostEqual(facts["size"][0], column, places=6)
        image = anchor.find(f".//{DML}xfrm/{DML}ext")
        self.assertEqual((int(image.get("cx")) / EMU_PT, int(image.get("cy")) / EMU_PT),
                         facts["size"])
        return facts["size"][1]


def b19c_attrs(element):
    """An element's w: attributes by local name, or None for no element."""
    if element is None:
        return None
    return {k.removeprefix(W): v for k, v in element.attrib.items()}


def b19c_body(doc):
    return doc_part(doc, "word/document.xml").find(f"{W}body")


class Batch19C(unittest.TestCase):
    """What the classes of batch 19 part C share."""

    def assert_one_line(self, label):
        self.assertLess(carlito_width(label) + 12, rules.TEXT_W / 20, label)

    def assert_exact(self, p, points):
        spacing = p.find(f"{W}pPr/{W}spacing")
        self.assertEqual((spacing.get(f"{W}line"), spacing.get(f"{W}lineRule")),
                         (str(points * 20), "exact"), b14_text(p))

    def assert_new_page_section(self, sect):
        """A section break that starts a new page of the same geometry."""
        self.assertIsNone(sect.find(f"{W}type"))
        self.assertEqual(b14_geometry(sect), (595.3, 841.9, 72, 72, 72, 72))

    def labelled_cases(self, body):
        """The label paragraph and the elements after it, up to the next, of each case."""
        cases = []
        for element in body:
            if element.tag == f"{W}sectPr":
                continue
            text_ = b14_text(element) if element.tag == f"{W}p" else ""
            if re.match(r"Case \d\d: ", text_):
                self.assertEqual(int(text_[5:7]), len(cases) + 1, text_)
                cases.append((text_[9:], element, []))
            elif text_ != "End of the document.":
                cases[-1][2].append(element)
        self.assertEqual(b14_text(body[-2]), "End of the document.")
        return cases


class ShadingJoined(Batch19C):
    """#823: two or three shaded paragraphs under each label; every label against the fills,
    spacing, indents and breaks of its paragraphs."""

    PAIR = re.compile(r"(\w{6}) with (\d+) pt after, then (\w{6}) with (\d+) pt before")
    INDENT = re.compile(r"12 pt after, 24 pt before; w:(left|right|firstLine) 36 pt on "
                        r"(the lower only|the upper only|both)")
    CONTEXT = re.compile(r"(\d+) pt after, (\d+) pt before; w:contextualSpacing on "
                         r"(both|the upper only|the lower only)")
    CELL = re.compile(r"in a table cell, (\d+) pt after, then (\d+) pt before")
    THREE = re.compile(r"three shaded, each (\d+) pt after and (\d+) pt before the next")
    FIXED = {
        "12 pt after, 24 pt before; a box border on the lower only": (12, 24),
        "24 pt after, then 24 pt before with w:pageBreakBefore": (24, 24),
        "0 pt after, the upper ending its section (next page), 24 pt before": (0, 24),
        "12 pt after, an empty unshaded paragraph, 24 pt before": (12, 24),
    }

    def setUp(self):
        self.doc = doc_named("E-shading-joined")
        self.body = b19c_body(self.doc)
        self.cases = self.labelled_cases(self.body)

    def facts(self, p):
        self.assert_exact(p, 20)
        ppr = p.find(f"{W}pPr")
        spacing = b19c_attrs(ppr.find(f"{W}spacing"))
        shd = ppr.find(f"{W}shd")
        return {
            "text": b14_text(p),
            "fill": None if shd is None else shd.get(f"{W}fill"),
            "before": int(spacing.get("before", 0)) / 20,
            "after": int(spacing.get("after", 0)) / 20,
            "ind": b19c_attrs(ppr.find(f"{W}ind")),
            "box": None if ppr.find(f"{W}pBdr") is None else
                   [(side.tag[len(W):], b19c_attrs(side)) for side in ppr.find(f"{W}pBdr")],
            "contextual": ppr.find(f"{W}contextualSpacing") is not None,
            "break": ppr.find(f"{W}pageBreakBefore") is not None,
            "sect": ppr.find(f"{W}sectPr"),
        }

    def expected(self, label):
        """The shaded paragraphs a label asks for: (name, fill, before, after, extras)."""
        grey, dark = "D9D9D9", "BFBFBF"

        def pair(after, before, upper=grey, lower=dark, up=None, low=None):
            return [("Upper", upper, 0, after, up or {}), ("Lower", lower, before, 0, low or {})]

        if m := self.PAIR.fullmatch(label):
            return pair(int(m[2]), int(m[4]), m[1], m[3])
        if m := self.INDENT.fullmatch(label):
            ind = {"ind": {m[1]: "720"}}
            return pair(12, 24, up=None if "lower only" in m[2] else ind,
                        low=None if "upper only" in m[2] else ind)
        if m := self.CONTEXT.fullmatch(label):
            on = {"contextual": True}
            return pair(int(m[1]), int(m[2]), up=None if "lower only" in m[3] else on,
                        low=None if "upper only" in m[3] else on)
        if m := self.CELL.fullmatch(label):
            return pair(int(m[1]), int(m[2]))
        if m := self.THREE.fullmatch(label):
            after, before = int(m[1]), int(m[2])
            return [("Upper", grey, 0, after, {}), ("Middle", dark, before, after, {}),
                    ("Lower", grey, before, 0, {})]
        extras = {}
        if "box border" in label:
            side = {"val": "single", "sz": "4", "space": "4", "color": "000000"}
            extras = {"low": {"box": [(s, side) for s in ("top", "left", "bottom", "right")]}}
        elif "pageBreakBefore" in label:
            extras = {"low": {"break": True}}
        elif "ending its section" in label:
            extras = {"up": {"sect": True}}
        return pair(*self.FIXED[label], **extras)

    def test_cases(self):
        for n, (label, head, content) in enumerate(self.cases, 1):
            self.assert_one_line(f"Case {n:02d}: {label}")
            self.assert_exact(head, 20)
            self.assertIsNone(head.find(f"{W}pPr/{W}shd"), label)
            if self.CELL.fullmatch(label):
                (table_,) = content
                self.assertEqual(table_.tag, f"{W}tbl", label)
                (tc,) = table_.iter(f"{W}tc")
                content = tc.findall(f"{W}p")
            found = [self.facts(p) for p in content]
            if "empty unshaded" in label:
                empty = found.pop(1)
                self.assertEqual((empty["text"], empty["fill"], empty["before"], empty["after"],
                                  empty["ind"], empty["box"]), ("", None, 0, 0, None, None))
            expected = self.expected(label)
            self.assertEqual(len(found), len(expected), label)
            for facts, (name, fill, before, after, extras) in zip(found, expected):
                sect = facts.pop("sect")
                self.assertEqual(sect is not None, extras.get("sect", False), label)
                if sect is not None:
                    self.assert_new_page_section(sect)
                self.assertEqual(facts, {
                    "text": f"{name} {n:02d}", "fill": fill, "before": before, "after": after,
                    "ind": extras.get("ind"), "box": extras.get("box"),
                    "contextual": extras.get("contextual", False),
                    "break": extras.get("break", False),
                }, label)

    def test_every_case_of_the_issue(self):
        labels = [label for label, _, _ in self.cases]
        fills = [(m[1], int(m[2]), m[3], int(m[4])) for label in labels
                 if (m := self.PAIR.fullmatch(label))]
        g, d = "D9D9D9", "BFBFBF"
        self.assertEqual(fills, [
            (g, 24, d, 0), (g, 0, d, 24), (g, 12, d, 24), (g, 24, d, 12), (g, 24, d, 24),
            (d, 12, g, 24), (d, 24, g, 12), (d, 24, g, 24), (g, 12, g, 24), (g, 24, g, 12)])
        self.assertEqual([m.groups() for label in labels if (m := self.INDENT.fullmatch(label))], [
            ("left", "the lower only"), ("left", "the upper only"), ("left", "both"),
            ("right", "the lower only"), ("right", "the upper only"),
            ("firstLine", "the lower only"), ("firstLine", "the upper only")])
        self.assertEqual([m.groups() for label in labels if (m := self.CONTEXT.fullmatch(label))],
                         [("24", "12", "both"), ("24", "12", "the upper only"),
                          ("12", "24", "the lower only")])
        for pattern in (self.CELL, self.THREE):
            self.assertEqual([m.groups() for label in labels if (m := pattern.fullmatch(label))],
                             [("12", "24"), ("24", "12")])
        self.assertLessEqual(set(self.FIXED), set(labels))
        self.assertEqual(len(labels), 28)

    def test_pages(self):
        # A case starts a page before six have filled one, and where its two paragraphs are
        # to be split; the tallest case is under a sixth of the body.
        starts = [n for n, (_, head, _) in enumerate(self.cases, 1)
                  if head.find(f"{W}pPr/{W}pageBreakBefore") is not None]
        self.assertEqual(starts, [7, 13, 19, 24])
        self.assertEqual([self.cases[k][0] for k in (23, 24)],
                         ["24 pt after, then 24 pt before with w:pageBreakBefore",
                          "0 pt after, the upper ending its section (next page), 24 pt before"])
        # Each page's cases fit it: a line of 20 pt for the label and every paragraph, and
        # at most 24 pt between two paragraphs.
        bounds = [1, *starts, len(self.cases) + 1]
        for first, past in zip(bounds, bounds[1:]):
            total = 0
            for _, _, content in self.cases[first - 1:past - 1]:
                count = sum(1 for element in content for _ in element.iter(f"{W}p"))
                total += 20 * (1 + count) + 24 * (count - 1)
            self.assertLess(total, (rules.PAGE_H - 2 * rules.MARGIN) / 20, first)
        self.assertEqual((compat(self.doc), run_defaults(self.doc)),
                         (([], 15), ({"Calibri"}, 11)))


class TableBorderStrokes(Batch19C):
    """#825: a 2 by 2 table with the strokes its label names on all six sides, and the same
    table in single 0.5 pt after it."""

    LABEL = re.compile(r"all six table borders (\w+), w:sz (\d+) \(([\d.]+) pt\)")

    def setUp(self):
        self.doc = doc_named("E-table-border-strokes")
        self.body = b19c_body(self.doc)

    def borders(self, table_):
        borders = table_.find(f"{W}tblPr/{W}tblBorders")
        self.assertEqual([side.tag[len(W):] for side in borders],
                         ["top", "left", "bottom", "right", "insideH", "insideV"])
        (found,) = {tuple(sorted(b19c_attrs(side).items())) for side in borders}
        return dict(found)

    def shape(self, table_):
        """The table without its borders."""
        copy = ElementTree.fromstring(ElementTree.tostring(table_))
        tbl_pr = copy.find(f"{W}tblPr")
        tbl_pr.remove(tbl_pr.find(f"{W}tblBorders"))
        return ElementTree.tostring(copy)

    def test_cases(self):
        found, shapes = [], set()
        for n, (label, head, content) in enumerate(self.labelled_cases(self.body), 1):
            self.assert_one_line(f"Case {n:02d}: {label}")
            self.assert_exact(head, 12)
            self.assertEqual(head.find(f"{W}pPr/{W}pageBreakBefore") is not None, n == 7)
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            name, eighths = match[1], int(match[2])
            self.assertEqual(float(match[3]), eighths / 8, label)
            stroked, between, control, after = content
            self.assertEqual(self.borders(stroked),
                             {"val": name, "sz": str(eighths), "space": "0", "color": "000000"})
            self.assertEqual(self.borders(control),
                             {"val": "single", "sz": "4", "space": "0", "color": "000000"})
            self.assertEqual(b14_text(between),
                             f"Between the tables of case {n:02d}; below, single 0.5 pt")
            self.assertEqual(b14_text(after), f"After case {n:02d}.")
            for p in (between, after):
                self.assert_exact(p, 12)
            shapes |= {self.shape(stroked), self.shape(control)}
            found.append((name, eighths))
        self.assertEqual(found, [(name, eighths) for name in (
            "double", "triple", "thinThickSmallGap", "thickThinSmallGap",
            "thinThickThinSmallGap") for eighths in (4, 12)] + [("single", 12)])
        # One shape for every table: fixed, two columns of 144 pt, two rows of one line.
        (shape,) = shapes
        table_ = ElementTree.fromstring(shape)
        self.assertEqual(table_.find(f"{W}tblPr/{W}tblLayout").get(f"{W}type"), "fixed")
        self.assertEqual([c.get(f"{W}w") for c in table_.find(f"{W}tblGrid")], ["2880"] * 2)
        self.assertEqual([c.get(f"{W}w") for c in table_.iter(f"{W}tcW")], ["2880"] * 4)
        self.assertEqual([b14_text(p) for p in table_.iter(f"{W}p")],
                         ["Upper left", "Upper right", "Lower left", "Lower right"])
        for p in table_.iter(f"{W}p"):
            self.assert_exact(p, 12)
        # Six cases to a page: seven lines of 12 pt and, for each table's three horizontal
        # borders, at most five strokes and gaps of 1.5 pt.
        self.assertLess(6 * (7 * 12 + 3 * 7.5 + 3 * 0.5),
                        (rules.PAGE_H - 2 * rules.MARGIN) / 20)
        self.assertEqual((compat(self.doc), run_defaults(self.doc)),
                         (([], 15), ({"Calibri"}, 11)))


class FormFields(Batch19C):
    """#826: a legacy form field between "Before" and "after" under each label; every label
    against the field's data, instruction, result, size and line spacing."""

    ENTRIES = ["Alpha entry", "Bravo entry", "Charlie entry"]

    def setUp(self):
        self.doc = doc_named("E-form-fields")
        self.body = b19c_body(self.doc)
        self.cases = []
        for n, (label, head, content) in enumerate(self.labelled_cases(self.body), 1):
            self.assert_one_line(f"Case {n:02d}: {label}")
            self.assert_exact(head, 12)
            self.assertEqual(head.find(f"{W}pPr/{W}pageBreakBefore") is not None,
                             n % 14 == 1 and n > 1)
            (line,) = content
            self.cases.append((label, line))

    def read(self, p):
        """The size of every run, the text before, the field (instruction, its data as
        (tag, attributes), whether it has a separate mark, its result) and the text after."""
        runs = p.findall(f"{W}r")
        sizes = set()
        for r in runs:
            size = r.find(f"{W}rPr/{W}sz")
            sizes.add(11 if size is None else int(size.get(f"{W}val")) / 2)
        (size,) = sizes
        kinds = [r.find(f"{W}fldChar").get(f"{W}fldCharType")
                 if r.find(f"{W}fldChar") is not None else None for r in runs]
        self.assertEqual((b14_text(runs[0]), b14_text(runs[-1])), ("Before ", " after"))
        if len(runs) == 2:
            return size, None
        begin, end = kinds.index("begin"), kinds.index("end")
        self.assertEqual((begin, end), (1, len(runs) - 2))
        instr = runs[2].find(f"{W}instrText").text.strip()
        separate = "separate" in kinds
        if separate:
            self.assertEqual(kinds.index("separate"), 3)
        result = "".join(b14_text(r) for r in runs[4:end]) if separate else None
        data = runs[begin].find(f"{W}fldChar/{W}ffData")
        self.assertEqual([c.tag[len(W):] for c in data][:3], ["name", "enabled", "calcOnExit"])
        (kind,) = list(data)[3:]
        entries = [(c.tag[len(W):], b19c_attrs(c)) for c in kind]
        name = data.find(f"{W}name").get(f"{W}val")
        return size, (instr, kind.tag[len(W):], entries, result, name)

    def expected(self, label):
        """The instruction, data element, its children and the result a label asks for."""
        if label.startswith("no field"):
            return None
        stored = re.search(r'stored result "([^"]+)"', label)
        result = stored[1] if stored else ""
        if label.startswith("check box"):
            size = re.search(r"w:size (\d+) \(([\d.]+) pt\)", label)
            self.assertEqual(size is None, "sizeAuto" in label, label)
            children = [("size", {"val": size[1]}) if size else ("sizeAuto", {})]
            if size:
                self.assertEqual(float(size[2]), int(size[1]) / 2)
            default = re.search(r"default (\d)", label)
            if "no default" not in label:
                children.append(("default", {"val": default[1]}))
            checked = re.search(r"checked (\d|without a value)", label)
            if checked:
                value = {} if checked[1].startswith("without") else {"val": checked[1]}
                children.append(("checked", value))
            if "no separate mark" in label:
                result = None
            return "FORMCHECKBOX", "checkBox", children, result
        if label.startswith("list"):
            children = []
            for tag, pattern in (("result", r"(?<!stored )result (\d)"),
                                 ("default", r"default (\d)")):
                if m := re.search(pattern, label):
                    children.append((tag, {"val": m[1]}))
            if "no entries" not in label:
                children += [("listEntry", {"val": entry}) for entry in self.ENTRIES]
            return "FORMDROPDOWN", "ddList", children, result
        self.assertTrue(label.startswith("text input: "), label)
        default = re.search(r'default "([^"]+)"', label)
        children = [("default", {"val": default[1]})] if default else []
        if "no separate mark" in label:
            result = None
        elif "five U+2002" in label:
            result = "\u2002" * 5
        elif typed := re.search(r', result "([^"]+)"', label):
            result = typed[1]
        else:
            self.assertIn("empty result", label)
        return "FORMTEXT", "textInput", children, result

    def size_and_line(self, label):
        size = re.search(r"(?<!w:size )\b(8|11|20) pt(?=, single| text|, exact)", label)
        return (int(size[1]) if size else 11), "exact 12" if "exact 12 pt" in label else "single"

    def test_cases(self):
        names = []
        for label, line in self.cases:
            size, found = self.read(line)
            spacing = line.find(f"{W}pPr/{W}spacing")
            rule = {("240", "auto"): "single", ("240", "exact"): "exact 12"}[
                (spacing.get(f"{W}line"), spacing.get(f"{W}lineRule"))]
            self.assertEqual((size, rule), self.size_and_line(label), label)
            expected = self.expected(label)
            if expected is None:
                self.assertIsNone(found, label)
                continue
            self.assertEqual(found[:4], expected, label)
            names.append(found[4])
        self.assertEqual(len(names), len(set(names)))

    def test_every_case_of_the_issue(self):
        labels = [label for label, _ in self.cases]
        self.assertEqual(len(labels), len(set(labels)))
        for default in (0, 1):
            for checked in ("0", "1", "without a value"):
                self.assertIn(f"check box, sizeAuto, default {default}, checked {checked}",
                              labels)
        for size in (8, 20):
            self.assertIn(f"check box, sizeAuto, default 0, {size} pt text", labels)
            self.assertIn(f"no field, {size} pt, single (to compare)", labels)
        for half in ("20 (10 pt)", "40 (20 pt)"):
            self.assertIn(f"check box, w:size {half}, default 0, 11 pt text", labels)
        for result in (0, 1, 2):
            self.assertIn(f"list of three: result {result}", labels)
        for label in ("list of three: default 1, no result",
                      "list with no entries, no stored result",
                      'text input: default "Default words", no separate mark',
                      "text input: no default, result of five U+2002",
                      "check box, sizeAuto, default 0, exact 12 pt",
                      "check box, sizeAuto, default 0, no separate mark, no result"):
            self.assertIn(label, labels)
        self.assertEqual(len(labels), 46)

    def test_no_protection_and_pages(self):
        settings = doc_part(self.doc, "word/settings.xml")
        self.assertIsNone(settings.find(f"{W}documentProtection"))
        # Fourteen cases to a page, each a label of 12 pt and a line no taller than one of
        # 20 pt text that holds a box of 20 pt.
        self.assertLess(14 * (12 + carlito_line_height(20) + 12),
                        (rules.PAGE_H - 2 * rules.MARGIN) / 20)
        self.assertEqual((compat(self.doc), run_defaults(self.doc)),
                         (([], 15), ({"Calibri"}, 11)))


class SpaceBeforeUnequal(Batch19C):
    """#804: the first paragraph of a page with B before after a paragraph with A after; each
    label against the paragraphs on both sides of the page's start."""

    PAIRS = [(24, 12), (12, 24), (24, 0), (24, 24), (36, 10)]
    LABEL = re.compile(r"(\d+) pt before; (.*)")

    def read(self, mode):
        doc = doc_named(f"E-space-before-unequal{'' if mode == 15 else f'-{mode}'}")
        body = b19c_body(doc)
        blocks = [e for e in body if e.tag == f"{W}p"]
        self.assertEqual(len(blocks), len(body) - 1)
        self.assertEqual(b14_text(blocks[-1]), "End of the document.")
        return doc, blocks

    def facts(self, p):
        ppr = p.find(f"{W}pPr")
        spacing = ppr.find(f"{W}spacing")
        self.assert_exact(p, 20)
        shd = ppr.find(f"{W}shd")
        sect = ppr.find(f"{W}sectPr")
        if sect is not None:
            self.assert_new_page_section(sect)
        return (int(spacing.get(f"{W}before", 0)) / 20, int(spacing.get(f"{W}after", 0)) / 20,
                ppr.find(f"{W}contextualSpacing") is not None,
                None if shd is None else shd.get(f"{W}fill"),
                sect is not None, ppr.find(f"{W}pageBreakBefore") is not None)

    def test_cases(self):
        _, blocks = self.read(15)
        found = []
        for k, p in enumerate(blocks):
            label = b14_text(p)
            if not re.match(r"Case \d\d: ", label):
                continue
            n = len(found) + 1
            self.assertEqual(int(label[5:7]), n, label)
            self.assert_one_line(label)
            match = self.LABEL.fullmatch(label[9:])
            self.assertIsNotNone(match, label)
            before, how = int(match[1]), match[2]
            after = int(re.search(r"(\d+) pt after", how)[1])
            side = re.search(r"contextual spacing on the (upper|lower)", how)
            side = side[1] if side else None
            second = self.facts(p)
            previous = blocks[k - 1]
            self.assert_one_line(b14_text(previous))
            if how.startswith("a page break at the end of the one above, "):
                # The break is the last thing of the paragraph before.
                start = "break"
                runs = previous.findall(f"{W}r")
                self.assertEqual([[e.tag for e in r] for r in runs], [[f"{W}t"], [f"{W}br"]])
                self.assertEqual(runs[1][0].attrib, {f"{W}type": "page"})
                self.assertEqual(b14_text(previous), f"Case {n:02d} follows: {after} pt after "
                                 "here, then a page break")
                self.assertEqual(self.facts(previous), (0, after, False, None, False, False))
            elif how.startswith("empty section break"):
                empty, previous = previous, blocks[k - 2]
                self.assert_one_line(b14_text(previous))
                on_empty = how.startswith("empty section break with ")
                start = "empty-A" if on_empty else "empty-0"
                self.assertEqual(b14_text(empty), "")
                self.assertEqual(self.facts(empty),
                                 (0, after if on_empty else 0, False, None, True, False), label)
                here = 0 if on_empty else after
                self.assertEqual(b14_text(previous),
                                 f"Case {n:02d} follows: {here} pt after here, then an empty "
                                 "paragraph")
                self.assertEqual(self.facts(previous), (0, here, False, None, False, False))
            else:
                start = ("section" if how.startswith("new section")
                         else "pageBreakBefore" if how.startswith("w:pageBreakBefore")
                         else "flow")
                if start == "flow":
                    self.assertTrue(how.startswith("flows to a new page, "), label)
                context = f", contextual spacing on the {side}" if side else ""
                self.assertEqual(b14_text(previous),
                                 f"Case {n:02d} follows: {after} pt after here{context}")
                self.assertEqual(self.facts(previous),
                                 (0, after, side == "upper", None, start == "section", False),
                                 label)
            self.assertEqual(second, (before, 0, side == "lower", "D9D9D9", False,
                                      start == "pageBreakBefore"), label)
            if start == "flow":
                # A page of its own: 33 lines and the paragraph before leave less than a
                # line of the body.
                fill = blocks[k - 2]
                self.assertEqual(self.facts(fill), (0, 0, False, None, False, True))
                self.assertEqual(fill.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
                self.assertEqual([t for t, _ in b14_lines(fill)],
                                 [f"Filler line {i}" for i in range(1, 34)])
                room = (rules.PAGE_H - 2 * rules.MARGIN) / 20 - 34 * 20
                self.assertTrue(0.8 < room < 20 - 0.8, room)
            found.append((start, before, after, side))
        self.assertEqual(found, [(start, *pair, None) for start in
                                 ("section", "empty-0", "empty-A", "pageBreakBefore", "break")
                                 for pair in self.PAIRS]
                         + [(start, 24, 12, side) for start in ("section", "pageBreakBefore")
                            for side in ("upper", "lower")]
                         + [("flow", *pair, None) for pair in self.PAIRS])

    def test_twins(self):
        xml = set()
        for mode in (15, 14, 12, 11):
            doc, _ = self.read(mode)
            parts = dict(rules.parts(doc))
            self.assertEqual(doc.mode, mode)
            self.assertEqual(compat_mode(parts), None if mode == 12 else mode)
            self.assertTrue(doc.purpose.endswith(f"in compatibility mode {mode}"))
            self.assertEqual(run_defaults(doc), ({"Calibri"}, 11))
            self.assertEqual([e.tag for e in doc_part(doc, "word/settings.xml").find(f"{W}compat")
                              if e.tag != f"{W}compatSetting"], [])
            xml.add(tuple((name, data) for name, data in parts.items()
                          if name != "word/settings.xml"
                          and name != "docProps/core.xml"))
        self.assertEqual(len(xml), 1)


class AutospacingFirst(Batch19C):
    """#833: paragraphs with automatic spacing, and their 0/0 controls, at the edges of the
    document, sections, pages, cells, text boxes, headers and around a list."""

    AUTO = {"before": "100", "beforeAutospacing": "1", "after": "100", "afterAutospacing": "1",
            "line": "400", "lineRule": "exact"}
    ZERO = {"before": "0", "after": "0", "line": "400", "lineRule": "exact"}

    def setUp(self):
        self.doc = doc_named("E-autospacing-first")
        self.parts = dict(rules.parts(self.doc))
        self.body = b19c_body(self.doc)

    def mark(self, p):
        """A paragraph in a word or three: its text, A for automatic spacing, Z for shaded
        0/0 or - for an unshaded 0/0 one, and what else its properties set."""
        ppr = p.find(f"{W}pPr")
        spacing = b19c_attrs(ppr.find(f"{W}spacing"))
        shaded = ppr.find(f"{W}shd") is not None
        self.assertIn(spacing, (self.AUTO, self.ZERO), b14_text(p))
        if spacing == self.AUTO:
            self.assertTrue(shaded, b14_text(p))
        flags = ["A" if spacing == self.AUTO else "Z" if shaded else "-"]
        if ppr.find(f"{W}pageBreakBefore") is not None:
            flags.append("pbb")
        if ppr.find(f"{W}numPr") is not None:
            flags.append("list")
        sect = ppr.find(f"{W}sectPr")
        if sect is not None:
            start = sect.find(f"{W}type")
            flags.append("end:" + ("nextPage" if start is None else start.get(f"{W}val")))
        if [br.get(f"{W}type") for br in p.iter(f"{W}br")] == ["page"]:
            flags.append("break")
        return f"{b14_text(p)} [{' '.join(flags)}]"

    def walk(self):
        out = []
        for element in self.body:
            if element.tag == f"{W}tbl":
                (tc,) = element.iter(f"{W}tc")
                out.append("cell: " + " + ".join(self.mark(p) for p in tc.findall(f"{W}p")))
                continue
            if element.tag != f"{W}p":
                continue
            boxes = list(element.iter(f"{W}txbxContent"))
            if boxes:
                (box,) = boxes
                (body_pr,) = [e for e in element.iter() if e.tag.endswith("}bodyPr")]
                (extent,) = element.iter(f"{WP}extent")
                self.assertEqual((extent.get("cx"), extent.get("cy")), ("5486400", "1270000"))
                out.append(f"box {body_pr.get('anchor')}: "
                           + " + ".join(self.mark(p) for p in box.findall(f"{W}p")))
            elif b14_text(element).startswith("Filler line 1 "):
                texts = [t for t, _ in b14_lines(element)]
                self.assertEqual(element.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
                self.assertIsNotNone(element.find(f"{W}pPr/{W}pageBreakBefore"))
                first = texts[0].removeprefix("Filler line 1 ")
                self.assertEqual(texts, [f"Filler line {k} {first}" for k in range(1, 35)])
                out.append(f"34 filler lines {first}")
            else:
                out.append(self.mark(element))
        return out

    def expected(self):
        a, z = "automatic spacing", "0/0 (control)"
        out = [f"Case 01: first paragraph of the document, {a} [A]",
               "Reference line after case 01 [- end:nextPage]"]
        for n, place, kind, start in (
            (2, "first paragraph of a section on a new page", a, "nextPage"),
            (3, "first paragraph of a section on a new page", z, "nextPage"),
            (4, "first paragraph of a continuous section", a, "continuous"),
            (5, "first paragraph of a continuous section", z, "continuous"),
        ):
            out += [f"Case {n:02d}: {place}, {kind} [{'A' if kind == a else 'Z'}]",
                    f"Reference line after case {n:02d} [- end:{start}]"]
        for n, kind, flag, before in ((6, a, "A", "- pbb"), (7, z, "Z", "-")):
            out += [f"Reference line before case {n:02d} [{before}]", " [- break]",
                    f"Case {n:02d}: after a paragraph that holds only a page break, {kind} "
                    f"[{flag}]", f"Reference line after case {n:02d} [-]"]
        for n, kind, flag in ((8, a, "A"), (9, z, "Z")):
            out += [f"Case {n:02d}: with w:pageBreakBefore, {kind} [{flag} pbb]",
                    f"Reference line after case {n:02d} [-]"]
        for n, kind, flag in ((10, a, "A"), (11, z, "Z")):
            out += [f"34 filler lines before case {n:02d}",
                    f"Case {n:02d}: flows to a new page, {kind} [{flag}]",
                    f"Reference line after case {n:02d} [-]"]
        for n in range(12, 20):
            kind, flag = (a, "A") if n % 2 == 0 else (z, "Z")

            def case(place, n=n, kind=kind, flag=flag):
                return f"Case {n:02d}: {place}, {kind} [{flag}]"

            content = {
                12: lambda: case("first paragraph of a table cell")
                + f" + Second paragraph of the cell of case {n:02d} [-]",
                14: lambda: f"First paragraph of the cell of case {n:02d} [-] + "
                + case("last paragraph of a table cell"),
                16: lambda: case("alone in a table cell"),
                18: lambda: case("first of two in a table cell") + " + "
                + case("second of two in a table cell"),
            }[n - n % 2]()
            pbb = " pbb" if n in (12, 16) else ""
            out += [f"Reference line above case {n:02d} [-{pbb}]", f"cell: {content}"]
        out.append("Reference line after case 19 [-]")
        for n, place, kind, flag, anchor in (
            (20, "first", a, "A", "t"), (21, "first", z, "Z", "t"),
            (22, "last", a, "A", "b"), (23, "last", z, "Z", "b"),
        ):
            tested = f"Case {n:02d}: {place} paragraph of a text box, {kind} [{flag}]"
            other = f"Another line of the box of case {n:02d} [-]"
            pair = [tested, other] if place == "first" else [other, tested]
            out += [f"Reference line above case {n:02d} [-{' pbb' if n == 20 else ''}]",
                    f"box {anchor}: {' + '.join(pair)}"]
        out.append("Reference line after case 23 [-]")
        for n, kind, flag, around, mark in (
            (24, a, "A", "0/0", "Z"), (25, a, "A", a, "A"), (26, z, "Z", "0/0", "Z"),
        ):
            out += [f"Reference line above case {n:02d} [-{' pbb' if n == 24 else ''}]",
                    f"Paragraph before the list of case {n:02d}, {around} [{mark}]"]
            out += [f"Case {n:02d}: list item {k} of 3, {kind} [{flag} list]"
                    for k in (1, 2, 3)]
            out.append(f"Paragraph after the list of case {n:02d}, {around} [{mark}]")
        out.append("Reference line after case 26 [- end:nextPage]")
        out += [f"Body line under the header of case {n} [- end:nextPage]" for n in (27, 28, 29)]
        out.append("Body line under the header of case 30 [-]")
        return out

    def test_body(self):
        self.assertEqual(self.walk(), self.expected())
        for p in self.body.iter(f"{W}p"):
            for text_, _ in b14_lines(p):
                if text_:
                    # One line of the body, of a cell and of a box of 432 pt.
                    self.assertLess(carlito_width(text_) + 12, 432 - 14.4, text_)

    def test_headers(self):
        targets = {r.get("Id"): r.get("Target") for r in ElementTree.fromstring(
            self.parts["word/_rels/document.xml.rels"])}
        sects = list(self.body.iter(f"{W}sectPr"))
        with_header = []
        for sect in sects:
            refs = sect.findall(f"{W}headerReference")
            if not refs:
                self.assertEqual(with_header, [])
                continue
            (ref,) = refs
            self.assertEqual(ref.get(f"{W}type"), "default")
            self.assertIsNone(sect.find(f"{W}type"))
            mar = sect.find(f"{W}pgMar")
            self.assertEqual((mar.get(f"{W}header"), mar.get(f"{W}top")), ("708", "1440"))
            root = ElementTree.fromstring(self.parts["word/" + targets[ref.get(f"{REL_ID}id")]])
            with_header.append([self.mark(p) for p in root])
        a, z = ("automatic spacing", "A"), ("0/0 (control)", "Z")
        expected = []
        for n, (kind, flag) in ((27, a), (28, z)):
            expected.append([f"Case {n}: first paragraph of a header, {kind} [{flag}]",
                             f"Header line after case {n} [-]"])
        for n, (kind, flag) in ((29, a), (30, z)):
            expected.append([f"Header line 1 of case {n} [-]", f"Header line 2 of case {n} [-]",
                             f"Case {n}: last paragraph of a header taller than its margin, "
                             f"{kind} [{flag}]"])
        self.assertEqual(with_header, expected)
        # Each header ends below the top margin, so the body line shows its height.
        self.assertGreater(708 + 2 * 400, 1440 + 16)

    def test_list_and_twin(self):
        numbering = doc_part(self.doc, "word/numbering.xml")
        (lvl,) = numbering.iter(f"{W}lvl")
        self.assertEqual(lvl.find(f"{W}numFmt").get(f"{W}val"), "decimal")
        self.assertEqual({(e.find(f"{W}ilvl").get(f"{W}val"), e.find(f"{W}numId").get(f"{W}val"))
                          for e in self.body.iter(f"{W}numPr")}, {("0", "1")})
        self.assertEqual([p for p in self.body.iter(f"{W}p")
                          if p.find(f"{W}pPr/{W}pStyle") is not None], [])
        twin = doc_named("E-autospacing-first-14")
        parts = dict(rules.parts(twin))
        self.assertEqual((compat_mode(self.parts), compat_mode(parts)), (15, 14))
        self.assertEqual(self.doc.compat_flags + twin.compat_flags, ())
        self.assertEqual(set(parts), set(self.parts))
        for name in set(parts) - {"word/settings.xml", "docProps/core.xml"}:
            self.assertEqual(parts[name], self.parts[name], name)
        for doc, mode in ((self.doc, 15), (twin, 14)):
            self.assertTrue(doc.purpose.endswith(f"in compatibility mode {mode}"))
            self.assertLess(len(doc.purpose), 400)


def b19_paragraphs(doc):
    """The body of a document and its children."""
    body = doc_part(doc, "word/document.xml").find(f"{W}body")
    return body, list(body)


def b19_label(case, element):
    """The label after "Case NN: " of a paragraph, checked for its number."""
    text_ = b14_text(element)
    case.assertTrue(re.match(r"Case \d\d: ", text_), text_)
    return int(text_[5:7]), text_[9:]


def b19_value(p):
    """A paragraph's text with [tab] for each tab."""
    return "".join((e.text or "") if e.tag == f"{W}t" else "[tab]"
                   for e in p.iter() if e.tag in (f"{W}t", f"{W}tab")
                   and e not in p.findall(f"{W}pPr/{W}tabs/{W}tab"))


def b19_spacing(p, name):
    spacing = p.find(f"{W}pPr/{W}spacing")
    return None if spacing is None else spacing.get(f"{W}{name}")


def b19_one_line(case, label, width=None):
    case.assertLess(carlito_width(label) + 12, width or rules.TEXT_W / 20, label)


def b19_twins(case, names, modes):
    """Documents that differ in their compatibility mode alone."""
    docs = [doc_named(name) for name in names]
    for doc, mode in zip(docs, modes):
        # A document without the setting is in Word's default, mode 12.
        settings = doc_part(doc, "word/settings.xml").find(f"{W}compat")
        found = [(s.get(f"{W}name"), s.get(f"{W}val")) for s in settings]
        written = [value for name, value in found if name == "compatibilityMode"]
        case.assertEqual(written, [] if mode == 12 else [str(mode)], doc.name)
        case.assertEqual([e for e in settings if e.tag != f"{W}compatSetting"], [], doc.name)
    parts = [{name: data for name, data in rules.parts(doc)
              if name not in ("word/settings.xml", "docProps/core.xml")} for doc in docs]
    for other in parts[1:]:
        case.assertEqual(other, parts[0])
    for doc, mode in zip(docs, modes):
        case.assertTrue(doc.purpose.endswith(f"in compatibility mode {mode}"), doc.name)


def b19_cell(case, tbl, width):
    """A one-cell table of fixed layout, width twips wide: its cell."""
    case.assertEqual(tbl.find(f"{W}tblPr/{W}tblLayout").get(f"{W}type"), "fixed")
    case.assertEqual([c.get(f"{W}w") for c in tbl.findall(f"{W}tblGrid/{W}gridCol")],
                     [str(width)])
    (row,) = tbl.findall(f"{W}tr")
    (tc,) = row.findall(f"{W}tc")
    case.assertEqual(tc.find(f"{W}tcPr/{W}tcW").get(f"{W}w"), str(width))
    case.assertIsNone(row.find(f"{W}trPr"))
    return tc


class LoweredFootMeasure(unittest.TestCase):
    """#677: lowered lines at the foot of a page, by their baseline and by their glyphs'
    bottom; each case's distances recomputed from its section and runs."""

    LABEL = re.compile(r"Case (\d\d) line 01: lowered ([\d.]+) pt, bottom margin (\d+) pt")

    def test_cases(self):
        doc = doc_named("E-lowered-foot-measure")
        body, children = b19_paragraphs(doc)
        self.assertEqual([e.tag for e in children], [f"{W}p"] * 6 + [f"{W}sectPr"])
        self.assertEqual((compat(doc), doc.headers), (([], 15), ()))
        noto = font_tables(NOTO_TRUETYPE)
        (units,) = struct.unpack(">H", noto[b"head"][18:20])
        (descender,) = struct.unpack(">h", noto[b"OS/2"][70:72])
        descent = -descender * 10 / units
        self.assertAlmostEqual(descent, 2.93, places=2)
        found = []
        for n, p in enumerate(children[:-1], 1):
            sect = p.find(f"{W}pPr/{W}sectPr") if n < 6 else children[-1]
            self.assertEqual([e.tag for e in sect if e.tag.endswith("Reference")
                              or e.tag == f"{W}type"], [])
            lines_ = [t for t, _ in b14_lines(p)]
            match = self.LABEL.fullmatch(lines_[0])
            self.assertIsNotNone(match, lines_[0])
            self.assertEqual(int(match[1]), n)
            lowering, margin = float(match[2]), int(match[3])
            self.assertEqual(lines_[1:], [f"Case {n:02d} line {k:02d}" for k in range(2, 37)])
            for r_pr in [p.find(f"{W}pPr/{W}rPr"), *(r.find(f"{W}rPr")
                                                     for r in p.findall(f"{W}r"))]:
                self.assertEqual(r_pr.find(f"{W}rFonts").get(f"{W}ascii"), "Noto Sans")
                self.assertEqual(r_pr.find(f"{W}rFonts").get(f"{W}hAnsi"), "Noto Sans")
                self.assertEqual(r_pr.find(f"{W}sz").get(f"{W}val"), "20")
                self.assertEqual(int(r_pr.find(f"{W}position").get(f"{W}val")),
                                 -2 * lowering)
            spacing = p.find(f"{W}pPr/{W}spacing")
            self.assertEqual({k[len(W):]: v for k, v in spacing.attrib.items()},
                             {"before": "0", "after": "0", "line": "400", "lineRule": "exact"})
            self.assertEqual(p.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
            _, height, _, _, top, bottom = b14_geometry(sect)
            self.assertEqual(bottom, margin)
            # The 36 lines end 1 pt above the body's bottom; a 37th would not fit.
            self.assertAlmostEqual(height - bottom - (top + 36 * 20), 1)
            baseline = top + 35 * 20 + 16 + lowering
            edge = height - bottom if margin == 36 else height
            distances = (baseline - edge, baseline + descent - edge)
            for distance in distances:
                self.assertGreaterEqual(abs(distance), 0.5)
            found.append((margin, *(distance > 0 for distance in distances)))
            # The figures the comment gives, to the hundredth of a point.
            self.assertEqual(tuple(round(d, 2) for d in distances),
                             [(-4, -1.07), (-1.5, 1.43), (1.5, 4.43)][(n - 1) % 3], lines_[0])
            # A body's case stays on the page.
            if margin == 36:
                self.assertLess(baseline + descent, height - 0.5)
        self.assertEqual(found, [(margin, *past) for margin in (36, 10)
                                 for past in ((False, False), (False, True), (True, True))])


class TabDecimalCell(unittest.TestCase):
    """#790: decimal, centre and right tab stops in table cells; each label read against its
    paragraph."""

    STOPS = {"a decimal stop at 100 pt": [("decimal", "2000")],
             "decimal stops at 60 and 150 pt": [("decimal", "1200"), ("decimal", "3000")],
             "a centre stop at 100 pt": [("center", "2000")],
             "a right stop at 150 pt": [("right", "3000")]}
    LABEL = re.compile(r'(in a cell of 200 pt|in the body), ([^:]+): "(.*)"')

    def test_cases(self):
        doc = doc_named("E-tab-decimal-cell")
        _, children = b19_paragraphs(doc)
        found, n, k = [], 0, 0
        while b14_text(children[k]) != "End of the document.":
            number, label = b19_label(self, children[k])
            n += 1
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(children[k]))
            self.assertIsNotNone(children[k].find(f"{W}pPr/{W}keepNext"))
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            where, stops, value = match.groups()
            if where == "in the body":
                p = children[k + 1]
            else:
                self.assertEqual(children[k + 1].tag, f"{W}tbl")
                (p,) = b19_cell(self, children[k + 1], 4000).findall(f"{W}p")
            self.assertEqual([(t.get(f"{W}val"), t.get(f"{W}pos"))
                              for t in p.findall(f"{W}pPr/{W}tabs/{W}tab")], self.STOPS[stops])
            self.assertIsNone(p.find(f"{W}pPr/{W}jc"))
            self.assertIsNone(p.find(f"{W}pPr/{W}ind"))
            self.assertEqual(b19_value(p), value, label)
            found.append((where != "in the body", stops, value))
            k += 2
        t = "[tab]"
        decimal, two, center, right = self.STOPS
        self.assertEqual(found, [
            *((True, decimal, v) for v in (
                "1,234.50", t + "1,234.50", "7", t + "7", "12,345.678", t + "12,345.678",
                t + "85", t + "no digits", "1.50" + t + "22.75", "Total" + t + "1,234.50",
                "The amount due this month" + t + "1,234.50", t + t + "1,234.50")),
            *((True, two, v) for v in ("1.5", t + "1.5", "1.5" + t + "22.75",
                                       t + "1.5" + t + "22.75", t + t + "22.75")),
            *((True, s, v) for s in (center, right)
              for v in ("1,234.50", t + "1,234.50", "Total" + t + "1,234.50")),
            *((False, decimal, v) for v in ("1,234.50", t + "1,234.50", "1.50" + t + "22.75",
                                            "Total" + t + "1,234.50"))])
        self.assertEqual((compat(doc), run_defaults(doc)), (([], 15), ({"Calibri"}, 11)))
        # The comment's claim: the long text before the tab passes the stop.
        self.assertGreater(carlito_width("The amount due this month"), 100)


class ListBreakFirst(unittest.TestCase):
    """#791: paragraphs that begin with breaks; each label read against its paragraph."""

    LABEL = re.compile(
        r"(list item|first-line indent 36 pt|list item, first-line indent 36 pt|hanging indent "
        r"36 pt|no label or indent), (12|24) pt before, (.+?)(, mid-page|, at a page top|, after "
        r"10 pt of space)?")
    KINDS = {"list item": (True, None),
             "first-line indent 36 pt": (False, {"firstLine": "720"}),
             "list item, first-line indent 36 pt": (True, {"left": "0", "firstLine": "720"}),
             "hanging indent 36 pt": (False, {"left": "720", "hanging": "720"}),
             "no label or indent": (False, None)}
    # The runs of the case's paragraph before its text: each a list of what it holds.
    BREAKS = {"a page break in its own run": ([["page"]], []),
              "a page break in the text's run": ([], ["page"]),
              "two page breaks": ([["page"]] * 2, []),
              "three page breaks": ([["page"]] * 3, []),
              "a column break": ([["column"]], []),
              "a w:br without a type": ([["line"]], []),
              "4 spaces, then a page break": ([["    "], ["page"]], [])}

    def held(self, run_):
        return [e.get(f"{W}type", "line") if e.tag == f"{W}br" else e.text
                for e in run_ if e.tag in (f"{W}br", f"{W}t")]

    def test_cases(self):
        doc = doc_named("E-list-break-first")
        _, children = b19_paragraphs(doc)
        paragraphs = children[:-1]
        starts = [k for k, p in enumerate(paragraphs)
                  if re.match(r"Case \d\d: ", b14_text(p)) and "," in b14_text(p)]
        numbering = doc_part(doc, "word/numbering.xml")
        found, lists = [], []
        for n, k in enumerate(starts, 1):
            label_p, p, after = paragraphs[k:k + 3]
            number, _ = b19_label(self, label_p)
            self.assertEqual(number, n)
            label = b14_lines(label_p)[0][0][9:]
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            kind, before, brk, place = match.groups()
            listed, ind = self.KINDS[kind]
            self.assertEqual(b19_spacing(p, "before"), str(int(before) * 20), label)
            self.assertEqual(p.find(f"{W}pPr/{W}numPr") is not None, listed, label)
            found_ind = p.find(f"{W}pPr/{W}ind")
            self.assertEqual(found_ind if found_ind is None else
                             {key[len(W):]: v for key, v in found_ind.attrib.items()}, ind, label)
            if listed:
                lists.append(p.find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val"))
            runs = p.findall(f"{W}r")
            own, lead = self.BREAKS[brk]
            self.assertEqual([self.held(r) for r in runs[:-1]], own, label)
            self.assertEqual(self.held(runs[-1]),
                             lead + [f"Text after the break of case {n:02d}.", "line",
                                     f"Second line of case {n:02d}."], label)
            self.assertEqual(b14_text(after), f"After case {n:02d}.")
            for q in (label_p, p, after):
                if q is not p:
                    self.assertIsNone(q.find(f"{W}pPr/{W}numPr"))
                    self.assertIsNone(q.find(f"{W}pPr/{W}ind"))
                self.assertEqual((b19_spacing(q, "line"), b19_spacing(q, "lineRule")),
                                 ("240", "exact"))
                self.assertIsNone(q.find(f"{W}pPr/{W}keepNext"))
            # The place: what stands on the label's page before the paragraph.
            page_break = label_p.find(f"{W}pPr/{W}pageBreakBefore") is not None
            lines_ = [t for t, _ in b14_lines(label_p)]
            after_pt = b19_spacing(label_p, "after")
            expected = {None: (False, 1, None), ", mid-page": (False, 20, None),
                        ", at a page top": (True, 58, None),
                        ", after 10 pt of space": (False, 1, "200")}[place]
            self.assertEqual((page_break, len(lines_), after_pt), expected, label)
            b19_one_line(self, lines_[0])
            found.append((kind, int(before), brk, place))
        self.assertEqual(len(lists), len(set(lists)))
        for num_id in lists:
            (num,) = [e for e in numbering.findall(f"{W}num") if e.get(f"{W}numId") == num_id]
            abstract = num.find(f"{W}abstractNumId").get(f"{W}val")
            (definition,) = [e for e in numbering.findall(f"{W}abstractNum")
                             if e.get(f"{W}abstractNumId") == abstract]
            level = definition.find(f"{W}lvl")
            self.assertEqual(level.find(f"{W}lvlText").get(f"{W}val"), "%1.")
            found_ind = level.find(f"{W}pPr/{W}ind")
            self.assertEqual((found_ind.get(f"{W}left"), found_ind.get(f"{W}hanging")),
                             ("720", "360"))
        breaks = list(self.BREAKS)
        places = [", mid-page", ", at a page top",
                  ", after 10 pt of space"]
        list_, first, both, hanging, plain = self.KINDS
        self.assertEqual(found, [
            *((kind, 12, brk, None) for kind in (list_, first, plain) for brk in breaks),
            *((kind, 12, brk, None) for kind in (both, hanging)
              for brk in (breaks[0], breaks[2])),
            *((kind, 24, breaks[0], place) for kind in (list_, plain) for place in places)])
        # The page holds 58 lines of 12 pt and not 59.
        height = (rules.PAGE_H - 2 * rules.MARGIN) / 20
        self.assertTrue(58 * 12 + 0.8 <= height < 59 * 12)

    def test_twins(self):
        b19_twins(self, ["E-list-break-first", "E-list-break-first-14",
                         "E-list-break-first-12"], [15, 14, 12])


class CellWidow(unittest.TestCase):
    """#792: paragraphs cut by the end of a page, in a cell and in the body; each label read
    against its filler and paragraphs."""

    LABEL = re.compile(r"(in a cell|in the body), (.+); (1 line fits|3 lines fit)")
    SAID = {"4 lines": ((4,), []), "2 lines": ((2,), []),
            "4 lines, w:keepLines": ((4,), [["keepLines"]]),
            "2 lines, w:keepLines": ((2,), [["keepLines"]]),
            "2 and 2 lines, the first w:keepNext": ((2, 2), [["keepNext"], []]),
            "4 lines, widow control off": ((4,), [["widowControl 0"]]),
            "2 lines, widow control off": ((2,), [["widowControl 0"]])}

    def props(self, p):
        found = []
        for e in p.find(f"{W}pPr"):
            name = e.tag[len(W):]
            if name != "spacing":
                value = e.get(f"{W}val")
                found.append(name if value is None else f"{name} {value}")
        return found

    def test_cases(self):
        doc = doc_named("E-cell-widow")
        body, children = b19_paragraphs(doc)
        sect = body.find(f"{W}sectPr")
        _, height, _, _, top, bottom = b14_geometry(sect)
        found, k, n = [], 0, 0
        while children[k].tag != f"{W}sectPr":
            filler = children[k]
            n += 1
            number, label = b19_label(self, filler)
            self.assertEqual(number, n)
            texts = [t for t, _ in b14_lines(filler)]
            b19_one_line(self, texts[0])
            first_line = texts[0][9:]
            match = self.LABEL.fullmatch(first_line)
            self.assertIsNotNone(match, first_line)
            where, said, fits = match.groups()
            self.assertIsNotNone(filler.find(f"{W}pPr/{W}pageBreakBefore"))
            self.assertEqual(texts[1:], [f"filler line {i}" for i in range(2, len(texts) + 1)])
            self.assertEqual(b19_spacing(filler, "line"), "240")
            counts, props = self.SAID[said]
            if where == "in a cell":
                tbl = children[k + 1]
                self.assertEqual(tbl.find(
                    f"{W}tblPr/{W}tblBorders/{W}top").get(f"{W}sz"), "4")
                paragraphs = b19_cell(self, tbl, rules.TEXT_W).findall(f"{W}p")
                k += 3
            else:
                paragraphs = children[k + 1:k + 1 + len(counts)]
                k += 2 + len(counts)
            self.assertEqual(b14_text(children[k - 1]), f"After case {n:02d}.")
            self.assertEqual(len(paragraphs), len(counts))
            props = props or [[] for _ in counts]
            for i, (p, count, own) in enumerate(zip(paragraphs, counts, props), 1):
                self.assertEqual([t for t, _ in b14_lines(p)],
                                 [f"Case {n:02d} paragraph {i} line {j}"
                                  for j in range(1, count + 1)])
                self.assertEqual(self.props(p), own, label)
                self.assertEqual((b19_spacing(p, "line"), b19_spacing(p, "lineRule")),
                                 ("240", "exact"))
            # The room below the filler, less the table's 0.5 pt borders, holds the lines
            # the label says, with 0.8 pt to spare either way.
            room = height - top - bottom - 12 * len(texts)
            fit = int(fits.split()[0])
            for used in (0, 1) if where == "in a cell" else (0,):
                self.assertTrue(12 * fit + 0.8 <= room - used <= 12 * (fit + 1) - 0.8, label)
            found.append((where, said, fit))
        cases = [("4 lines", 1), ("4 lines", 3), ("2 lines", 1), ("4 lines, w:keepLines", 1),
                 ("4 lines, w:keepLines", 3), ("2 lines, w:keepLines", 1),
                 ("2 and 2 lines, the first w:keepNext", 3), ("4 lines, widow control off", 1),
                 ("4 lines, widow control off", 3), ("2 lines, widow control off", 1)]
        self.assertEqual(found, [(where, *case) for where in ("in a cell", "in the body")
                                 for case in cases])

    def test_twins(self):
        b19_twins(self, ["E-cell-widow", "E-cell-widow-14", "E-cell-widow-12",
                         "E-cell-widow-11"], [15, 14, 12, 11])
        # Widow control is on by the document defaults, as the cases' labels take it.
        styles = doc_part(doc_named("E-cell-widow"), "word/styles.xml")
        self.assertIsNotNone(styles.find(
            f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}widowControl"))


class LineMultiplePicture(unittest.TestCase):
    """#795: inline pictures in lines of multiple spacing; each label read against its
    paragraph."""

    LABEL = re.compile(r"(in the body|in a cell), w:line (\d+) auto \(([\d.]+) lines\), "
                       r"(only text|a picture (6|60) pt tall (alone|beside text))")

    def test_cases(self):
        doc = doc_named("E-line-multiple-picture")
        _, children = b19_paragraphs(doc)
        found, k, n = [], 0, 0
        while b14_text(children[k]) != "End of the document.":
            number, label = b19_label(self, children[k])
            n += 1
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(children[k]))
            self.assertIsNone(children[k].find(f"{W}pPr/{W}spacing"))
            self.assertIsNotNone(children[k].find(f"{W}pPr/{W}keepNext"))
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            where, value, lines_, what, height, how = match.groups()
            self.assertEqual(float(lines_), round(int(value) / 240, 3))
            if where == "in the body":
                p = children[k + 1]
            else:
                (p,) = b19_cell(self, children[k + 1], 4513).findall(f"{W}p")
            self.assertEqual((b19_spacing(p, "line"), b19_spacing(p, "lineRule")),
                             (value, "auto"), label)
            self.assertIsNotNone(p.find(f"{W}pPr/{W}keepNext"))
            extents = [int(e.get("cy")) / 12700 for e in p.iter(f"{WP}extent")]
            if what == "only text":
                self.assertEqual((extents, b14_text(p)), ([], "Text alone"))
            else:
                self.assertEqual(extents, [int(height)], label)
                self.assertEqual(b14_text(p), "" if how == "alone" else "Text  text")
                self.assertEqual(len(list(p.iter(f"{WP}inline"))), 1)
            after = children[k + 2]
            self.assertEqual(b14_text(after), f"After case {n:02d}.")
            self.assertIsNone(after.find(f"{W}pPr"))
            found.append((where, int(value), height and int(height), how))
            k += 3
        self.assertEqual(found, [(where, value, *case)
                                 for where in ("in the body", "in a cell")
                                 for value in (192, 240, 276, 480, 720)
                                 for case in [(None, None), (6, "alone"), (6, "beside text"),
                                              (60, "alone"), (60, "beside text")]])
        # A picture lower and one taller than the text's line.
        self.assertTrue(6 < carlito_line_height(11) < 60)

    def test_twins(self):
        b19_twins(self, ["E-line-multiple-picture", "E-line-multiple-picture-14"], [15, 14])


class LineGapObject(unittest.TestCase):
    """#820: lines with inline objects, 60 pt tall or about as tall as the text; each label
    read against its paragraph."""

    LABEL = re.compile(r"(Times New Roman|Arial|Calibri|Noto Sans) (11|20|40) pt, (text only "
                       r"\(to compare\)|an inline (picture|DrawingML text box|VML text box) "
                       r"([\d.]+) pt tall, (alone|beside text))")

    def props(self, element, font, size):
        r_pr = element.find(f"{W}rPr")
        fonts = r_pr.find(f"{W}rFonts")
        self.assertEqual({fonts.get(f"{W}{s}") for s in ("ascii", "hAnsi", "eastAsia", "cs")},
                         {font})
        self.assertEqual(r_pr.find(f"{W}sz").get(f"{W}val"), str(size * 2))

    @staticmethod
    def ascent_and_gap(path):
        """hhea's ascender and line gap, in ems."""
        data = path.read_bytes()
        tables = {data[at:at + 4]: struct.unpack(">I", data[at + 8:at + 12])[0]
                  for at in range(12, 12 + 16 * struct.unpack(">H", data[4:6])[0], 16)}
        (units,) = struct.unpack(">H", data[tables[b"head"] + 18:tables[b"head"] + 20])
        ascent, _, gap = struct.unpack(">hhh", data[tables[b"hhea"] + 4:tables[b"hhea"] + 10])
        return ascent / units, gap / units

    def height(self, p):
        heights = [int(e.get("cy")) / 12700 for e in p.iter(f"{WP}extent")]
        heights += [float(b14_css(s)["height"].removesuffix("pt"))
                    for s in p.iter(f"{VML}shape")]
        return heights

    def test_cases(self):
        doc = doc_named("E-line-gap-object")
        _, children = b19_paragraphs(doc)
        found, ids = [], []
        paragraphs = children[:-2]
        for n, k in enumerate(range(0, len(paragraphs), 3), 1):
            label_p, p, after = paragraphs[k:k + 3]
            number, label = b19_label(self, label_p)
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(label_p))
            self.assertIsNone(label_p.find(f"{W}pPr/{W}spacing"))
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            font, size, what, kind, tall, how = match.groups()
            size, tall = int(size), tall and float(tall)
            self.props(p.find(f"{W}pPr"), font, size)
            self.assertIsNone(p.find(f"{W}pPr/{W}spacing"))
            runs = p.findall(f"{W}r")
            for r in runs:
                self.props(r, font, size)
            if kind is None:
                self.assertEqual((self.height(p), b14_text(p)), ([], "Hxg"))
            else:
                self.assertEqual(self.height(p), [tall], label)
                self.assertEqual(b14_text(p), "" if how == "alone" else "Hxg  Hxg")
                self.assertEqual(len(runs), 1 if how == "alone" else 3)
                holds = (kind == "picture", kind == "DrawingML text box",
                         kind == "VML text box")
                self.assertEqual((p.find(f".//{PIC}pic") is not None,
                                  p.find(f".//{WPS}wsp") is not None,
                                  p.find(f".//{VML}textbox") is not None), holds, label)
                # The shape drawn is as tall as its frame.
                for ext in p.iter(f"{DML}ext"):
                    self.assertEqual(int(ext.get("cy")), tall * 12700, label)
                box = p.find(f".//{W}txbxContent")
                self.assertEqual(box is None, kind == "picture")
                if box is not None:
                    self.assertEqual(b14_text_all(box), "Box")
                ids += [e.get("id") for e in p.iter(f"{WP}docPr")]
                ids += [e.get("id") for e in p.iter(f"{VML}shape")]
            self.assertEqual(b14_text(after), f"After case {n:02d}.")
            found.append((font, size, kind, tall, how))
        sizes = [(font, size, 60) for font in ("Times New Roman", "Arial", "Calibri", "Noto Sans")
                 for size in (11, 20)]
        near = [("Times New Roman", 40, 36.5), ("Arial", 40, 36.75)]
        self.assertEqual(found, [
            (font, size, *case) for font, size, tall in sizes + near
            for case in [(None, None, None),
                         *((kind, tall, how) for kind in
                           ("picture", "DrawingML text box", "VML text box")
                           for how in ("alone", "beside text"))]])
        # The low objects end 0.5 pt or more above the text's ascent and below that ascent
        # and the font's line gap.
        for (font, size, tall), face in zip(near, (LIBERATION_SERIF, LIBERATION)):
            ascent, gap = self.ascent_and_gap(face)
            self.assertGreater(tall, ascent * size + 0.5, font)
            self.assertLess(tall, (ascent + gap) * size - 0.5, font)
        self.assertEqual([self.ascent_and_gap(face)[1] for face in (CARLITO, NOTO_TRUETYPE)],
                         [0, 0])
        self.assertEqual(len(ids), len(set(ids)))
        self.assertEqual((compat(doc), run_defaults(doc)), (([], 15), ({"Calibri"}, 11)))


def b14_text_all(element):
    return "".join(t.text or "" for t in element.iter(f"{W}t"))


class RuleCellWidth(unittest.TestCase):
    """#803: horizontal rules in table cells; each label read against its rule and table."""

    LABEL = re.compile(r"(in the body|in a cell of (100|250) pt|in a cell of (100|250) pt "
                       r"nested in one of 300 pt|in the header, a cell of (100|250) pt), (no "
                       r"width|o:hrpct 500|o:hrpct 250|a width of 60 pt|a width of 300 pt), "
                       r"aligned (left|centre|right)")
    WIDTHS = {"no width": ("0", None), "o:hrpct 500": ("0", "500"),
              "o:hrpct 250": ("0", "250"), "a width of 60 pt": ("60pt", None),
              "a width of 300 pt": ("300pt", None)}

    def rule(self, p, width_, align):
        (rect,) = p.iter(f"{VML}rect")
        css = b14_css(rect)
        self.assertEqual(css, {"width": self.WIDTHS[width_][0], "height": "1.5pt"})
        self.assertEqual(rect.get(f"{OFFICE}hrpct"), self.WIDTHS[width_][1])
        self.assertEqual(rect.get(f"{OFFICE}hr"), "t")
        self.assertEqual(rect.get(f"{OFFICE}hralign"),
                         {"centre": "center"}.get(align, align))
        self.assertIsNone(p.find(f"{W}pPr"))
        return rect.get("id")

    def cases(self, children):
        found, ids = [], []
        k = 0
        while k < len(children) - 2 and b14_text(children[k]).startswith("Case "):
            number, label = b19_label(self, children[k])
            b19_one_line(self, b14_text(children[k]))
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            where, cell_, nested, header, width_, align = match.groups()
            element = children[k + 1]
            if where == "in the body":
                p = element
            else:
                size = int(cell_ or nested or header) * 20
                self.assertEqual(element.find(f"{W}tblPr/{W}tblInd").get(f"{W}w"), "2880")
                if nested:
                    tc = b19_cell(self, element, 6000)
                    inner, last = list(tc)[1:]
                    self.assertEqual(list(last), [])
                    self.assertIsNone(inner.find(f"{W}tblPr/{W}tblInd"))
                    (p,) = b19_cell(self, inner, size).findall(f"{W}p")
                else:
                    (p,) = b19_cell(self, element, size).findall(f"{W}p")
            ids.append(self.rule(p, width_, align))
            self.assertEqual(b14_text(children[k + 2]), f"After case {number:02d}.")
            kind = "body" if where == "in the body" else (
                "nested" if nested else "header" if header else "cell")
            found.append((number, kind, int(cell_ or nested or header or 0), width_, align))
            k += 3
        return found, ids, k

    def test_cases(self):
        doc = doc_named("E-rule-cell-width")
        body, children = b19_paragraphs(doc)
        found, ids, k = self.cases(children)
        # The break between the sections, the header's page and the forms of #785.
        self.assertIsNotNone(children[k].find(f"{W}pPr/{W}sectPr"))
        self.assertIsNone(children[k].find(f"{W}pPr/{W}sectPr/{W}headerReference"))
        header_end = children[k + 1].find(f"{W}pPr/{W}sectPr")
        self.assertEqual(b14_text(children[k + 1]), "The page of the header's cases ends here.")
        (ref,) = header_end.findall(f"{W}headerReference")
        self.assertEqual(ref.get(f"{REL_ID}id"), "rIdheader1")
        header = list(doc_part(doc, "word/header1.xml"))
        self.assertEqual(header[-1].tag, f"{W}p")
        in_header, more, end = self.cases(header)
        self.assertEqual(end, len(header) - 1)
        widths = list(self.WIDTHS)
        aligns = ["left", "centre", "right"]
        expected = [("body", 0, w, a) for a in aligns for w in widths]
        expected += [("cell", c, w, a) for c in (100, 250) for a in aligns for w in widths]
        expected += [("nested", c, w, "centre") for c in (100, 250) for w in widths]
        expected += [("nested", 100, "no width", a) for a in ("left", "right")]
        expected += [("header", c, w, "centre") for c in (100, 250) for w in widths]
        self.assertEqual(found + in_header,
                         [(n, *case) for n, case in enumerate(expected, 1)])
        self.assertEqual(len(ids + more), len(set(ids + more)))
        # The tables' indent: a rule of the text column's width centred on a 100 pt cell
        # stands clear of the column and within the page.
        width, _, left, right, _, _ = b14_geometry(header_end)
        centre = left + 144 + 50
        column = width - left - right
        self.assertTrue(centre - column / 2 < left - 10 and centre - column / 2 > 10)
        self.assertEqual(compat(doc), ([], 15))

    # #785's forms, after the cases above: what each label says after "Case NN: ".
    FORM = re.compile(r"(?:in a cell of (?P<cell>\d+) pt|in an autofit table beside a long "
                      r"text)(?P<box> in a text box of 300 pt)?(?P<columns> in the first of two "
                      r"columns)?(?P<indent>, indented 36 pt left and 18 pt right)?(?P<row>, in a "
                      r"row of exactly 20 pt)?, (?P<width>no width|o:hrpct 500 with a width of "
                      r"225\.65 pt|o:hrpct 500 with no width|a width of (?:300|100) pt), aligned "
                      r"(?P<align>left|centre|right)")
    STYLES = {"no width": ("0", None), "o:hrpct 500 with a width of 225.65 pt":
              ("225.65pt", "500"), "o:hrpct 500 with no width": ("0", "500"),
              "a width of 300 pt": ("300pt", None), "a width of 100 pt": ("100pt", None)}

    def forms(self):
        """Each case after the header's page: its number, label match and table or box."""
        doc = doc_named("E-rule-cell-width")
        body, children = b19_paragraphs(doc)
        k = next(i for i, c in enumerate(children)
                 if b14_text(c) == "The page of the header's cases ends here.") + 1
        found = []
        while b14_text(children[k]).startswith("Case "):
            number, label = b19_label(self, children[k])
            match = self.FORM.fullmatch(label)
            self.assertIsNotNone(match, label)
            self.assertIsNotNone(children[k].find(f"{W}pPr/{W}keepNext"))
            b19_one_line(self, b14_text(children[k]))
            self.assertEqual(b14_text(children[k + 2]), f"After case {number:02d}.")
            found.append((number, match, children[k], children[k + 1]))
            k += 3
        self.assertEqual(b14_text(children[k]), "End of the document.")
        self.assertEqual(k + 2, len(children))
        return doc, found, children[k + 1]

    def test_forms(self):
        doc, found, last = self.forms()
        self.assertEqual(
            [(n, m["cell"], bool(m["box"]), bool(m["columns"]), bool(m["indent"]),
              bool(m["row"]), m["width"], m["align"]) for n, m, _, _ in found],
            [(68, "200", False, False, False, False, "no width", "centre"),
             (69, "200", False, False, False, False, "no width", "left"),
             (70, "200", False, False, False, False, "no width", "right"),
             (71, "200", False, False, False, False,
              "o:hrpct 500 with a width of 225.65 pt", "centre"),
             (72, "200", False, False, False, False, "o:hrpct 500 with no width", "centre"),
             (73, "200", False, False, False, False, "a width of 300 pt", "centre"),
             (74, "200", False, False, False, False, "a width of 100 pt", "centre"),
             (75, "200", False, False, True, False, "no width", "centre"),
             (76, "200", True, False, False, False, "no width", "centre"),
             (77, None, False, False, False, False, "no width", "centre"),
             (78, "200", False, False, False, True, "no width", "centre"),
             (79, "100", False, True, False, False, "no width", "centre")])
        ids = []
        for number, m, label, element in found:
            (rect,) = element.iter(f"{VML}rect")
            ids.append(rect.get("id"))
            css_width, share = self.STYLES[m["width"]]
            self.assertEqual(b14_css(rect), {"width": css_width, "height": "1.5pt"}, number)
            self.assertEqual(rect.get(f"{OFFICE}hrpct"), share, number)
            self.assertEqual(rect.get(f"{OFFICE}hr"), "t")
            self.assertEqual(rect.get(f"{OFFICE}hralign"),
                             {"centre": "center"}.get(m["align"], m["align"]), number)
            (table_,) = element.iter(f"{W}tbl")
            (row,) = table_.findall(f"{W}tr")
            rule_cell, *others = row.findall(f"{W}tc")
            first, second = rule_cell.findall(f"{W}p")
            self.assertEqual(len(list(first.iter(f"{VML}rect"))), 1, number)
            self.assertEqual(b14_text(second), "Text of the cell")
            ind = first.find(f"{W}pPr/{W}ind")
            self.assertEqual(None if ind is None else (ind.get(f"{W}left"), ind.get(f"{W}right")),
                             ("720", "360") if m["indent"] else None, number)
            height = row.find(f"{W}trPr/{W}trHeight")
            self.assertEqual(None if height is None else
                             (height.get(f"{W}val"), height.get(f"{W}hRule")),
                             ("400", "exact") if m["row"] else None, number)
            boxes = list(element.iter(f"{W}txbxContent"))
            self.assertEqual(len(boxes), bool(m["box"]), number)
            if m["box"]:
                (size,) = element.iter(f"{WP}extent")
                self.assertEqual(int(size.get("cx")) / EMU_PT, 300)
                self.assertIn(table_, list(boxes[0]))
            else:
                self.assertIs(element, table_)
            widths = [c.find(f"{W}tcPr/{W}tcW") for c in [rule_cell, *others]]
            layout = table_.find(f"{W}tblPr/{W}tblLayout")
            if m["cell"]:
                if not m["row"]:
                    b19_cell(self, table_, int(m["cell"]) * 20)
                self.assertEqual([c.get(f"{W}w") for c in table_.findall(
                    f"{W}tblGrid/{W}gridCol")], [str(int(m["cell"]) * 20)])
                self.assertEqual(layout.get(f"{W}type"), "fixed")
                self.assertEqual(widths[0].get(f"{W}w"), str(int(m["cell"]) * 20))
                self.assertEqual(others, [])
            else:
                self.assertIsNone(layout)
                self.assertEqual([w.get(f"{W}type") for w in widths], ["auto", "auto"])
                text_width = b14_geometry(last)
                long_ = b14_text(others[0])
                self.assertGreater(carlito_width(long_), text_width[0] - sum(text_width[2:4]))
        self.assertEqual(len(ids), len(set(ids)))
        self.assertEqual(compat(doc), ([], 15))

    def test_the_forms_pages_show_no_cases_of_the_header(self):
        """A section without header references takes over those of the one before it, so the
        sections of the forms name a header of their own, which is empty."""
        doc = doc_named("E-rule-cell-width")
        _, children = b19_paragraphs(doc)
        (end,) = [i for i, c in enumerate(children)
                  if b14_text(c) == "The page of the header's cases ends here."]
        sections = [sect for c in children[end + 1:] for sect in (
            [c] if c.tag == f"{W}sectPr" else c.findall(f"{W}pPr/{W}sectPr"))]
        shown, taken = [], [("default", "rIdheader1")]
        for sect in sections:
            refs = [(ref.get(f"{W}type"), ref.get(f"{REL_ID}id"))
                    for ref in sect.findall(f"{W}headerReference")]
            taken = refs or taken
            shown.append(taken)
            self.assertIsNone(sect.find(f"{W}titlePg"))
        self.assertEqual(shown, [[("default", "rIdheader2")]] * 2)
        header = doc_part(doc, "word/header2.xml")
        self.assertEqual("".join(header.itertext()).strip(), "")
        self.assertEqual([(e.tag, len(e)) for e in header], [(f"{W}p", 0)])

    def test_answers_differ(self):
        """The widths Word may take for each rule are clearly apart, in points."""
        doc, found, last = self.forms()
        page, _, left, right, _, _ = b14_geometry(last)
        text_width = page - left - right
        cols = last.find(f"{W}cols")
        column = (text_width - int(cols.get(f"{W}space")) / 20) / int(cols.get(f"{W}num"))
        self.assertEqual(last.find(f"{W}type").get(f"{W}val"), "continuous")
        self.assertIsNone(last.find(f"{W}headerReference"))
        for number, m, label, element in found:
            if not m["cell"]:
                continue
            (table_,) = element.iter(f"{W}tbl")
            cell_ = int(m["cell"])
            margins = sum(int(side.get(f"{W}w")) / 20
                          for side in table_.find(f"{W}tblPr/{W}tblCellMar"))
            answers = {"page text": text_width, "cell": cell_, "cell less margins":
                       cell_ - margins}
            if m["indent"]:
                answers["page text less indents"] = text_width - 54
                answers["cell less margins and indents"] = cell_ - margins - 54
            if m["box"]:
                (body_pr,) = element.iter(f"{WPS}bodyPr")
                self.assertIsNone(body_pr.get("lIns"))
                # DrawingML's default insets, 7.2 pt at each side.
                answers["box"] = 300
                answers["box text"] = 300 - 14.4
            if m["columns"]:
                answers["column"] = column
            if "225.65" in m["width"] or m["width"].endswith("with no width"):
                answers = {key: value / 2 for key, value in answers.items()}
            values = sorted(answers.values())
            for low, high in zip(values, values[1:]):
                self.assertGreater(high - low, 5, (number, answers))
            if m["width"].startswith("a width of"):
                own = int(m["width"].split()[3])
                self.assertTrue(all(abs(own - value) > 5 for value in values), number)
        # The second half of case 71's width is the page's text halved.
        self.assertAlmostEqual(text_width / 2, 225.65, delta=0.05)


class HeaderCutRoom2(unittest.TestCase):
    """#723: headers that leave the body 19.2 to 30 pt, on A4, A3 and A5; each label read
    against its section."""

    LABEL = re.compile(r"(A[345]), header (\d+) at ([\d.]+) pt, no footer, ([\d.]+) pt left")

    sections = HeaderCutRoom.sections
    lines = HeaderCutRoom.lines

    def setUp(self):
        self.doc = doc_named("E-header-cut-room-2")
        self.parts = dict(rules.parts(self.doc))
        self.body = ElementTree.fromstring(self.parts["word/document.xml"]).find(f"{W}body")

    def test_sections(self):
        found = []
        for n, (label, sect, stories) in enumerate(self.sections(), 1):
            number, rest = int(label[5:7]), label[9:]
            self.assertEqual(number, n)
            match = self.LABEL.fullmatch(rest)
            self.assertIsNotNone(match, label)
            page, count, distance, room = match.groups()
            count, distance, room = int(count), float(distance), float(room)
            size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
            width, height = int(size.get(f"{W}w")), int(size.get(f"{W}h"))
            self.assertEqual((width, height), tuple(
                round(mm * 1440 / 25.4) for mm in HeaderCutRoom.MM[page]), label)
            self.assertEqual((mar.get(f"{W}top"), mar.get(f"{W}bottom")), ("1440", "1440"))
            self.assertEqual(int(mar.get(f"{W}header")), round(distance * 20), label)
            self.assertEqual(sect.find(f"{W}docGrid").get(f"{W}linePitch"), "360")
            sides = int(mar.get(f"{W}left")) + int(mar.get(f"{W}right"))
            b19_one_line(self, label, (width - sides) / 20)
            self.assertEqual(set(stories), {"header", "footer"})
            self.assertEqual(self.lines(stories["header"], "header"), count)
            (empty,) = list(stories["footer"])
            self.assertEqual((empty.tag, b14_text(empty)), (f"{W}p", ""))
            self.assertEqual((b19_spacing(empty, "line"), b19_spacing(empty, "lineRule")),
                             ("240", "exact"))
            self.assertEqual(round(height - 1440 - distance * 20 - 240 * count),
                             round(room * 20), label)
            self.assertGreater(240 * count, 0.4 * height)
            found.append((page, count, room))
        self.assertEqual(found, [(page, count, room)
                                 for page, count in (("A4", 60), ("A3", 89), ("A5", 39))
                                 for room in (19.2, 19.4, 19.6, 19.8, 20, 21, 24, 30)])
        self.assertEqual(compat(self.doc), ([], 15))


class HangulBreak(unittest.TestCase):
    """#806: line ends in words of Hangul syllables; each label read against its paragraph,
    and each line's width against the width of Word's Hangul."""

    LABEL = re.compile(r"(.+?), (Malgun Gothic|Batang), (ko-KR|zh-CN|no w:lang), w:wordWrap "
                       r"(not written|0|1), a line of ([\d.]+) pt")

    def test_cases(self):
        doc = doc_named("E-hangul-break")
        _, children = b19_paragraphs(doc)
        paragraphs = children[:-2]
        found = []
        em = self.syllable()
        for n, k in enumerate(range(0, len(paragraphs), 2), 1):
            label_p, p = paragraphs[k:k + 2]
            number, label = b19_label(self, label_p)
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(label_p))
            match = self.LABEL.fullmatch(label)
            self.assertIsNotNone(match, label)
            what, font, lang, wrap, line = match.groups()
            for r in p.findall(f"{W}r"):
                r_pr = r.find(f"{W}rPr")
                fonts = r_pr.find(f"{W}rFonts")
                self.assertEqual(fonts.attrib, {f"{W}eastAsia": font})
                found_lang = r_pr.find(f"{W}lang")
                self.assertEqual(None if found_lang is None else found_lang.attrib,
                                 None if lang == "no w:lang" else {f"{W}eastAsia": lang})
                self.assertIsNone(r_pr.find(f"{W}sz"))
            word_wrap = p.find(f"{W}pPr/{W}wordWrap")
            self.assertEqual(None if word_wrap is None else word_wrap.get(f"{W}val"),
                             None if wrap == "not written" else wrap)
            self.assertIsNone(p.find(f"{W}pPr/{W}jc"))
            right = int(p.find(f"{W}pPr/{W}ind").get(f"{W}right"))
            width = (rules.TEXT_W - right) / 20
            self.assertEqual(width, float(line))
            value = b14_text(p)
            self.assertTrue(value.startswith(f"Case {n:02d} "))
            found.append((what, font, lang, wrap, value[8:]))
            self.fits(what, value, width, em)
        word = "도서관이용"
        malgun, ko, none = "Malgun Gothic", "ko-KR", "not written"
        long_ = "도서관이용안내문" * 2
        self.assertEqual(found, [
            ("a word", malgun, ko, none, word), ("a word", malgun, ko, "0", word),
            ("a word", malgun, ko, "1", word),
            ("a long word", malgun, ko, none, long_),
            ("a long word", malgun, ko, "0", long_),
            ("after a Latin word", malgun, ko, none, "library " + word),
            ("joined to Latin", malgun, ko, none, "library" + word),
            ("after a solidus", malgun, ko, none, "이용안내/" + word),
            ("before a parenthesis", malgun, ko, none, word + "(별관)"),
            ("Hangul, then Han", malgun, ko, none, "도서관圖書館"),
            ("Han, then Hangul", malgun, ko, none, "圖書館도서관"),
            ("a word", malgun, "zh-CN", none, word),
            ("a word", malgun, "no w:lang", none, word),
            ("a word", "Batang", ko, none, word), ("a word", "Batang", ko, "0", word)])
        self.assertEqual((compat(doc), run_defaults(doc)), (([], 15), ({"Calibri"}, 11)))

    def syllable(self):
        """The width of a syllable of Malgun Gothic at 11 pt in Word: "한국/조선" of case 20 in
        its reference of E-solidus-break, less the solidus of Calibri."""
        path = ROOT / "tests/corpus/reference/word-rules/E-solidus-break/geometry.json"
        geometry = json.loads(path.read_text(encoding="utf-8"))
        (box,) = [w["box"] for page in geometry["pages"] for line in page["lines"]
                  for w in line["words"] if w["text"] == "한국/조선"]
        em = (box[2] - box[0] - carlito_width("/")) / 4
        self.assertAlmostEqual(em, 11.03, delta=0.02)
        return em

    def fits(self, what, value, width, em):
        """The line holds "Case NN " and the text up to the character the case is about, and
        ends 2.5 pt or more from the ends of the characters around its edge."""
        head, rest = value[:8], value[8:]
        start = carlito_width(head)
        wide = lambda s: (carlito_width("".join(c for c in s if ord(c) < 0x3000))
                          + em * sum(ord(c) >= 0x3000 for c in s))
        ends = [start + wide(rest[:k]) for k in range(1, len(rest) + 1)]
        self.assertGreater(min(abs(end - width) for end in ends), 2.5, what)
        held = rest[:sum(end < width for end in ends)]
        word = "도서관"
        self.assertEqual(held, {
            "a long word": "도서관이용", "after a Latin word": "library " + word,
            "joined to Latin": "library" + word, "after a solidus": "이용안내/도서",
            "before a parenthesis": "도서관이용(", "Han, then Hangul": "圖書館",
        }.get(what, word), what)
        # What Word may move to the next line fits there, but for the long word, which goes on
        # on a third line; its second line ends as far from a syllable's end.
        if what == "a long word":
            self.assertGreater(wide(rest), width + 2.5, what)
            self.assertGreater(min(abs(wide(rest[:k]) - width) for k in range(1, 17)), 2.5)
        elif what == "after a solidus":
            self.assertLess(wide(rest[rest.index("/") + 1:]) + 2.5, width, what)
        else:
            self.assertLess(wide(rest.removeprefix("library ")) + 2.5, width, what)


class NoteAndMergeCases:
    """What the documents of #837 and #835 share: Liberation Sans, and the helpers of
    Batch14A."""

    LIBERATION = Batch14A.LIBERATION
    BODY, TEXT = Batch14A.BODY, Batch14A.TEXT
    texts = staticmethod(Batch14A.texts)
    load = Batch14A.load
    assert_twins = Batch14A.assert_twins

    @classmethod
    def setUpClass(cls):
        cls.docs = {doc.name: doc for doc in DOCUMENTS}

    def fonts(self, parts, size):
        styles = ElementTree.fromstring(parts["word/styles.xml"])
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        self.assertEqual(set(defaults.find(f"{W}rFonts").attrib.values()), {"Liberation Sans"})
        self.assertEqual(defaults.find(f"{W}sz").get(f"{W}val"), str(2 * size))

    def fits(self, label, size=11, width=None):
        self.assertLess(carlito_width(label, size, self.LIBERATION) + 6,
                        self.TEXT if width is None else width, label)

    def exact(self, p):
        space = p.find(f"{W}pPr/{W}spacing")
        self.assertEqual(space.get(f"{W}lineRule"), "exact")
        return int(space.get(f"{W}line")) / 20

    def widow_on(self, p):
        element = p.find(f"{W}pPr/{W}widowControl")
        return element is None or element.get(f"{W}val") != "0"

    def note_entries(self, parts, kind):
        root = ElementTree.fromstring(parts[f"word/{kind}s.xml"])
        return {e.get(f"{W}id"): e for e in root.findall(f"{W}{kind}")}

    def note_text(self, note):
        return [self.texts(p) for p in note.findall(f"{W}p")]

    def refs(self, element, kind="endnote"):
        return [r.get(f"{W}id") for r in element.iter(f"{W}{kind}Reference")]

    def positions(self, parts, body):
        """w:pos of the endnotes in the settings and in every section."""
        settings = ElementTree.fromstring(parts["word/settings.xml"])
        found = [p.get(f"{W}val") for p in settings.findall(f"{W}endnotePr/{W}pos")]
        sections = [[p.get(f"{W}val") for p in s.findall(f"{W}endnotePr/{W}pos")]
                    for s in body.iter(f"{W}sectPr")]
        return found, sections

    def sections(self, body):
        """The body's sections, each as (its elements, its w:sectPr)."""
        found, current = [], []
        for element in body:
            if element.tag == f"{W}sectPr":
                found.append((current, element))
                continue
            current.append(element)
            sect = element.find(f"{W}pPr/{W}sectPr")
            if sect is not None:
                found.append((current, sect))
                current = []
        return found

    @staticmethod
    def separator():
        """The separator's line: one line of single spacing of Liberation Sans 11 pt, whose
        height is between the win metrics and these with hhea's line gap."""
        ascent, descent = win_metrics(NoteAndMergeCases.LIBERATION, 11)
        return ascent + descent, 1.15 * 11

    def lines_that_fit(self, room):
        found = {int((room - s) // 12) for s in self.separator()}
        self.assertEqual(len(found), 1, room)
        (lines_,) = found
        for s in self.separator():
            self.assertGreater((room - s) % 12, 0.8, room)
        return lines_


class EndnotePages(NoteAndMergeCases, unittest.TestCase):
    LABEL = re.compile(r"Case (\d\d): (\d+) lines of text, then an endnote of (\d+) lines, "
                       r"widow control (on|off)(, with a notice)?")

    def case(self, content, notes, label, note_id):
        """A case's paragraphs against its label: the lines of text, the note's lines and its
        widow control."""
        match = self.LABEL.fullmatch(label)
        self.assertIsNotNone(match, label)
        self.fits(label)
        count, lines_, widow = int(match[2]), int(match[3]), match[4] == "on"
        self.assertEqual(len(content), count)
        self.assertEqual({self.exact(p) for p in content}, {12})
        self.assertEqual([self.texts(p) for p in content[1:]],
                         ["Line 02 holds a reference"]
                         + [f"Line {k:02d}" for k in range(3, count + 1)])
        self.assertEqual([self.refs(p) for p in content],
                         [[], [note_id]] + [[]] * (count - 2))
        (p,) = notes[note_id].findall(f"{W}p")
        self.assertEqual(self.exact(p), 12)
        self.assertEqual(self.widow_on(p), widow)
        number = note_id if len(notes) > 3 else "1"
        self.assertEqual(self.texts(p), " " + "".join(
            f"Note {number}, line {k}" for k in range(1, lines_ + 1)))
        self.assertEqual(Batch14A.segments(p), [lines_])
        return count, lines_, widow

    def test_cases_at_the_end_of_sections(self):
        self.assert_twins(["E-endnote-pages", "E-endnote-pages-14"])
        for name, mode in (("E-endnote-pages", "15"), ("E-endnote-pages-14", "14")):
            parts, body, found_mode = self.load(name)
            self.assertEqual(found_mode, [mode])
            self.fonts(parts, 11)
            self.assertEqual(self.positions(parts, body), (["sectEnd"], [["sectEnd"]] * 9))
            notes = self.note_entries(parts, "endnote")
            sections = self.sections(body)
            self.assertEqual([self.texts(p) for p in sections[-1][0]], ["End of the document."])
            found = []
            for n, (content, sect) in enumerate(sections[:-1], 1):
                self.assertIsNone(sect.find(f"{W}type"))
                label = self.texts(content[0])
                self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
                found.append(self.case(content, notes, label, str(n)))
            self.assertEqual(found, [(53, 12, True), (53, 12, False), (56, 12, True),
                                     (56, 12, False), (46, 12, True), (46, 12, False),
                                     (10, 120, True), (57, 12, True)])
            # The lines of the note that the room below the text holds.
            self.assertEqual([self.lines_that_fit(self.BODY - 12 * count)
                              for count, _, _ in found], [4, 4, 1, 1, 11, 11, 47, 0])
            # The long note runs over three pages.
            self.assertEqual(self.lines_that_fit(self.BODY), 57)
            self.assertGreater(120 - 47 - 57, 0)

    def test_cases_at_the_end_of_the_document(self):
        for name, count, widow, notice in (("E-endnote-pages-end", 53, True, False),
                                           ("E-endnote-pages-end-off", 53, False, False),
                                           ("E-endnote-pages-notice", 53, True, True),
                                           ("E-endnote-pages-room-end", 57, True, False)):
            with self.subTest(name):
                parts, body, mode = self.load(name)
                self.assertEqual(mode, ["15"])
                self.fonts(parts, 11)
                self.assertEqual(self.positions(parts, body), ([], [[]]))
                content = body.findall(f"{W}p")
                notes = self.note_entries(parts, "endnote")
                label = self.texts(content[0])
                self.assertEqual(label.endswith(", with a notice"), notice)
                self.assertEqual(self.case(content, notes, label, "1"), (count, 12, widow))
                settings = ElementTree.fromstring(parts["word/settings.xml"])
                listed = [e.get(f"{W}id") for e in settings.find(f"{W}endnotePr")]
                self.assertEqual(listed, ["-1", "0"] + ["2"] * notice)
                kinds = {i: e.get(f"{W}type") for i, e in notes.items()}
                self.assertEqual(kinds, {"-1": "separator", "0": "continuationSeparator",
                                         "1": None,
                                         **({"2": "continuationNotice"} if notice else {})})
                if notice:
                    (p,) = notes["2"].findall(f"{W}p")
                    self.assertEqual((self.texts(p), self.exact(p)),
                                     ("Continuation notice: the endnote goes on overleaf.", 12))
                    self.assertEqual(self.lines_that_fit(self.BODY - 12 * count - 12), 3)


class EndnoteBeside(NoteAndMergeCases, unittest.TestCase):
    def test_beside(self):
        self.assert_twins(["E-endnote-beside", "E-endnote-beside-14"])
        _, _, mode = self.load("E-endnote-beside-14")
        self.assertEqual(mode, ["14"])
        parts, body, mode = self.load("E-endnote-beside")
        self.assertEqual(mode, ["15"])
        self.fonts(parts, 11)
        self.assertEqual(self.positions(parts, body), (["sectEnd"], [["sectEnd"]] * 9))
        notes = self.note_entries(parts, "endnote")
        footnotes = self.note_entries(parts, "footnote")
        sections = self.sections(body)
        self.assertEqual(len(sections), 9)
        labels = [self.texts(content[0]) for content, _ in sections]
        for n, label in enumerate(labels, 1):
            self.assertTrue(label.startswith(f"Case {n:02d}: "), label)
            self.fits(label)
        for content, sect in sections:
            self.assertIsNone(sect.find(f"{W}type"))
        # Each section's references name the notes in order, each once.
        for kind, count in (("endnote", 9), ("footnote", 3)):
            self.assertEqual(self.refs(body, kind), [str(k) for k in range(1, count + 1)])
        for n in (0, 8):
            content, _ = sections[n]
            self.assertEqual(labels[n][9:], "a footnote and an endnote on one page")
            self.assertEqual((len(self.refs(content[1], "footnote")),
                              len(self.refs(content[2]))), (1, 1))
        # Case 02.
        content, _ = sections[1]
        self.assertEqual(labels[1], "Case 02: 43 lines and 6 pt, a footnote of 5 lines, an "
                         "endnote of 10")
        heights = [self.exact(p) for p in content]
        self.assertEqual(heights, [12] * 42 + [6, 12])
        self.assertEqual(Batch14A.segments(footnotes["2"].find(f"{W}p")), [5])
        self.assertEqual(Batch14A.segments(notes["2"].find(f"{W}p")), [10])
        room = self.BODY - sum(heights)
        for separator in self.separator():
            left = room - separator - 5 * 12
            self.assertEqual(int((left - separator) // 12), 7)
            self.assertGreater((left - separator) % 12, 0.8)
            # Without the footnote's room, the whole endnote would fit.
            self.assertGreater(room - separator, 10 * 12 + 0.8)
        # Cases 03 to 06: space after the last text and before the note.
        found = []
        for n in range(2, 6):
            content, _ = sections[n]
            (ref,) = self.refs(content[-1])
            last = content[-1].find(f"{W}pPr/{W}spacing").get(f"{W}after")
            (p,) = notes[ref].findall(f"{W}p")
            first = p.find(f"{W}pPr/{W}spacing").get(f"{W}before")
            after, before = int(last or 0) / 20, int(first or 0) / 20
            found.append((after, before))
            words = (f"{after:g} pt after the last text" if after
                     else "no space after the text")
            words += f", {before:g} pt before the note" if before else ", none before the note"
            self.assertEqual(labels[n], f"Case {n + 1:02d}: {words}")
            self.assertEqual((self.exact(content[-1]), self.exact(p)), (12, 12))
        self.assertEqual(found, [(0, 0), (18, 0), (0, 12), (18, 12)])
        # Case 07: a table between two paragraphs.
        (ref,) = self.refs(sections[6][0][-1])
        self.assertEqual([e.tag[len(W):] for e in notes[ref]], ["p", "tbl", "p"])
        rows = notes[ref].find(f"{W}tbl").findall(f"{W}tr")
        self.assertEqual([len(r.findall(f"{W}tc")) for r in rows], [2, 2])
        self.assertIn("2 x 2", labels[6])
        # Case 08: an inline picture, in a line that no exact height cuts.
        (ref,) = self.refs(sections[7][0][-1])
        first, second = notes[ref].findall(f"{W}p")
        (extent_,) = first.iter(f"{WP}extent")
        self.assertEqual((int(extent_.get("cx")) / 12700, int(extent_.get("cy")) / 12700),
                         (72, 36))
        self.assertIn("72 x 36 pt", labels[7])
        self.assertEqual(len(list(first.iter(f"{WP}inline"))), 1)
        for p in (first, second):
            self.assertIsNone(p.find(f"{W}pPr/{W}spacing"))
        self.assertIn("word/media/image1.png", parts)
        self.assertIn(b"media/image1.png", parts["word/_rels/endnotes.xml.rels"])

    def test_section_columns(self):
        parts, body, mode = self.load("E-endnote-section-columns")
        self.assertEqual(mode, ["15"])
        self.fonts(parts, 11)
        self.assertEqual(self.positions(parts, body), (["sectEnd"], [["sectEnd"]] * 6))
        found = []
        for content, sect in self.sections(body):
            kind = sect.find(f"{W}type")
            cols = sect.find(f"{W}cols")
            margins = sect.find(f"{W}pgMar")
            found.append((None if kind is None else kind.get(f"{W}val"),
                          cols.get(f"{W}num", "1"), int(margins.get(f"{W}left")) / 20,
                          int(margins.get(f"{W}right")) / 20, len(content),
                          self.refs(body_of(content))))
            label = self.texts(content[0])
            if label.startswith("Case"):
                width = self.TEXT
                if cols.get(f"{W}num") == "2":
                    width = (self.TEXT - int(cols.get(f"{W}space")) / 20) / 2
                    self.assertIn("two columns", label)
                self.fits(label, width=width)
                lines_ = int(re.search(r"(\d+) lines", label)[1])
                self.assertEqual(len(content), lines_)
            self.assertEqual({self.exact(p) for p in content}, {12})
        self.assertEqual(found, [
            (None, "2", 72, 72, 6, ["1"]), (None, "2", 72, 72, 64, ["2"]),
            (None, "2", 72, 72, 11, ["3"]), ("continuous", "1", 144, 144, 2, []),
            (None, "1", 72, 72, 6, ["4"]), ("continuous", "1", 144, 144, 2, [])])
        # 64 lines go into the second column of the first page; the note wraps in a column
        # and in the page's width.
        self.assertGreater(64, self.BODY // 12)
        for note in list(self.note_entries(parts, "endnote").values())[2:]:
            self.assertGreater(carlito_width(self.texts(note), 10, self.LIBERATION), self.TEXT)


def body_of(content):
    element = ElementTree.Element("body")
    element.extend(content)
    return element


class TableVmergeRows(NoteAndMergeCases, unittest.TestCase):
    def cells(self, table):
        """Each row as its cells: (merge, lines, line height, space after, margins, box)."""
        rows = []
        for tr in table.findall(f"{W}tr"):
            row = []
            for tc in tr.findall(f"{W}tc"):
                merge = tc.find(f"{W}tcPr/{W}vMerge")
                merge = "own" if merge is None else (
                    "start" if merge.get(f"{W}val") == "restart" else "on")
                (p,) = tc.findall(f"{W}p")
                space = p.find(f"{W}pPr/{W}spacing")
                margins = {e.tag[len(W):]: int(e.get(f"{W}w")) / 20
                           for e in tc.findall(f"{W}tcPr/{W}tcMar/*")}
                box = [(e.tag[len(W):], int(e.get(f"{W}sz")) / 8)
                       for e in tc.findall(f"{W}tcPr/{W}tcBorders/*")]
                if box:
                    self.assertEqual(box, [(s, 4) for s in ("top", "left", "bottom", "right")])
                row.append((merge, Batch14A.segments(p)[0] if self.texts(p) else 0,
                            self.exact(p), int(space.get(f"{W}after", "0")) / 20,
                            margins, bool(box)))
            rows.append(row)
        return rows

    def test_rows(self):
        parts, body, mode = self.load("E-table-vmerge-rows")
        self.assertEqual(mode, ["15"])
        self.fonts(parts, 10)
        children = [e for e in body if e.tag != f"{W}sectPr"]
        self.assertEqual(len(children), 3 * 24)

        def c(merge="own", lines_=1, height=12, after=0, margins=None, box=False):
            return (merge, lines_, height, after, margins or {}, box)

        def on(height=12, after=0, **kw):
            return c("on", 0, height, after, **kw)

        def start(lines_=1, **kw):
            return c("start", lines_, **kw)

        def space_after(merged):
            return [[start(), c(), c()], [on(), start(merged, after=8), start()],
                    [c(), on(), on()]]

        def borders(boxed):
            return [[start(box=boxed[0]) if k == 0 else on(box=boxed[k]), c()]
                    for k in range(4)]

        def whose(merge, empty):
            return [[start(height=merge)] * 3, [on(empty)] * 3, [c()] * 3]

        def whose_start(merge, empty):
            return [[start(height=merge), c(), start(height=merge)],
                    [on(empty), start(), on(empty)], [c(), on(), c()]]

        def top(margin):
            return [[start(), c()], [on(margins={"top": 10} if margin else {}), c()]]

        def exact_merge(where):
            bottom = {"bottom": 10}
            return [[start(6, margins=bottom if where == "start" else {}), c()],
                    [on(margins=bottom if where == "continuation" else {}), c()]]

        def exact_row(left, right):
            return [[c(lines_=5, margins={"bottom": m} if m else {}) for m in (left, right)]]

        def exact_last():
            return [[start(8), c()], [on(), c()], [on(), c()]]

        def hidden(lines_):
            return [[c(lines_=lines_, margins={"top": 10}), c()]]

        def borders_start():
            return [[start(box=True), c(), c()], [on(box=True), c(), c()],
                    [on(box=True), start(), c()], [on(box=True), on(), c()]]

        def cut():
            return [[c(lines_=66, box=True), c(lines_=66, margins={"top": 10}, box=True)]]

        shapes = [space_after(1), space_after(2),
                  [[start()] * 3, [on(after=8)] * 3, [c()] * 3],
                  borders((True,) * 4), borders((False,) * 4),
                  borders((True, False, False, False)),
                  whose(12, 20), whose(20, 12), whose_start(12, 20), whose_start(20, 12),
                  top(True), top(False), exact_merge("start"), exact_merge("continuation"),
                  exact_merge(""), exact_row(0, 10), exact_row(10, 0), exact_row(0, 0),
                  exact_last(), hidden(0), hidden(1), hidden(0), borders_start(), cut()]
        words = [
            "row 2 has merged cells only; B starts there, 1 line, 8 pt after",
            "row 2 has merged cells only; B starts there, 2 lines, 8 pt after",
            "row 2 has only continuations, their empty paragraphs 8 pt after",
            "a merge over 4 rows, each of its cells with a 4 pt box",
            "as case 04, no boxes", "as case 04, a box on the merge's first cell only",
            "row 2 continuations, empty paragraphs 20 pt; merges' lines 12 pt",
            "row 2 continuations, empty paragraphs 12 pt; merges' lines 20 pt",
            "row 2 starts B, 12 pt line; continuations 20 pt; A and C 12 pt",
            "row 2 starts B, 12 pt line; continuations 12 pt; A and C 20 pt",
            "a continuation with a 10 pt top margin beside a cell without one",
            "as case 11, no margin",
            "6 lines merged over 2 rows of exactly 22 pt; 10 pt bottom margin, first cell",
            "as case 13, the margin on the continuation cell only", "as case 13, no margin",
            "a row of exactly 30 pt; bottom margins 0 left, 10 pt right",
            "as case 16, bottom margins 10 pt left, 0 right",
            "as case 16, no bottom margins",
            "8 lines merged over 3 rows, the last of exactly 24 pt",
            "empty cell, 10 pt top margin, hidden end-of-cell mark; b beside",
            "one line, 10 pt top margin, hidden end-of-cell mark; b beside",
            "as case 20, the end-of-cell mark not hidden",
            "as case 04, and a merge starting in row 3 of column 2",
            "a row cut over pages, 66 lines a cell; top margins 0 left, 10 pt right",
        ]
        exact_heights = {13: 22, 14: 22, 15: 22, 16: 30, 17: 30, 18: 30}
        for n, (shape, text_) in enumerate(zip(shapes, words), 1):
            label, table, under = children[3 * n - 3:3 * n]
            with self.subTest(case=n):
                self.assertEqual(self.texts(label), f"Case {n:02d}: {text_}")
                self.fits(self.texts(label), 10)
                self.assertEqual(self.texts(under), f"Case {n:02d}: the line under the table")
                self.assertEqual((self.exact(label), self.exact(under)), (12, 12))
                self.assertEqual(label.find(f"{W}pPr/{W}pageBreakBefore") is not None,
                                 n in (7, 13, 19, 24))
                self.assertEqual(self.cells(table), shape)
                # Cases 20 and 21 hide the mark of the first cell, their end-of-cell mark;
                # no other mark of the document is hidden.
                hidden_marks = [p.find(f"{W}pPr/{W}rPr/{W}vanish") is not None
                                for p in table.iter(f"{W}p")]
                self.assertEqual(hidden_marks,
                                 [n in (20, 21) and k == 0 for k in range(len(hidden_marks))])
                rules_ = [(h.get(f"{W}hRule"), int(h.get(f"{W}val")) / 20)
                          for h in table.iter(f"{W}trHeight")]
                height = exact_heights.get(n)
                expected = [("exact", height)] * len(shape) if height else []
                self.assertEqual(rules_, [("exact", 24)] if n == 19 else expected)
                if n == 19:
                    self.assertEqual(
                        [tr.find(f"{W}trPr/{W}trHeight") is not None
                         for tr in table.findall(f"{W}tr")], [False, False, True])
                sides = table.find(f"{W}tblPr/{W}tblBorders")
                self.assertEqual({e.get(f"{W}val") for e in sides},
                                 {"nil"} if n in (4, 5, 6, 23) else {"single"})
                margins = table.find(f"{W}tblPr/{W}tblCellMar")
                self.assertEqual([e.tag[len(W):] for e in margins], ["left", "right"])
        # Cases 13 to 15: a bottom margin of 10 pt cuts inside another line than the rows'
        # bottom; cases 16 to 18 alike.
        for bottom in (44, 30):
            self.assertGreater(min(bottom % 12, 12 - bottom % 12), 0.8)
            self.assertNotEqual(bottom // 12, (bottom - 10) // 12)
        self.later_answers(children)

    def later_answers(self, children):
        """Cases 19 to 24: what each plausible answer of Word puts where, in points."""
        def apart(*answers):
            for k, one in enumerate(answers):
                for other in answers[k + 1:]:
                    self.assertGreaterEqual(max(abs(a - b) for a, b in zip(one, other)), 2,
                                            (one, other))

        def tops(heights):
            return [sum(heights[:k]) for k in range(len(heights) + 1)]

        def rows(case):
            return self.cells(children[3 * case - 2])

        # Case 19: the tops of the rows and the table's bottom. The text is cut, the first or
        # the second row takes what is missing, the two share it, or the exact row grows.
        line = rows(19)[0][0][2]
        need = rows(19)[0][0][1] * line
        exact = int(children[3 * 19 - 2].find(f".//{W}trHeight").get(f"{W}val")) / 20
        short = need - 2 * line - exact
        self.assertGreater(short, 0)
        apart(*(tops(h) for h in (
            [line, line, exact], [line + short, line, exact], [line, line + short, exact],
            [line + short / 2, line + short / 2, exact], [line, line, exact + short])))
        # Cases 20 to 22: where b stands below the row's top, and the row's height.
        for case in (20, 21, 22):
            (a, b), = rows(case)
            margin = a[4]["top"]
            apart([0, b[2]], [margin, margin + b[2]])
        # Case 23: the tops of the four rows, each boundary 0, 4 or 8 pt further apart.
        # Inside merge A only, where merge B starts, and inside both merges.
        border = 4
        answers = [tops([12 + extra for extra in (first, start, both)])
                   for first in (0, border, 2 * border)
                   for start in (0, border, 2 * border)
                   for both in (0, border, 2 * border)]
        apart(*answers)
        # Case 24: below the next page's top, the text starts at the row's top or the margin
        # below it, under no border or a repeated one. Both cells go on under every answer.
        (left, right), = rows(24)
        margin = right[4]["top"]
        apart(*([border_ + down] for border_ in (0, border) for down in (0, margin)))
        room = self.BODY - (24 + 12) - margin - 2 * border
        self.assertGreater(left[1] * left[2] - self.BODY + 24 + 12, 2 * left[2])
        self.assertLess(left[1] * left[2], room + self.BODY)
        # No other case of the new pages is cut: their tallest answers fit one page.
        tallest = [8 * 12 + 24, 22, 22, 22, 4 * 20]
        self.assertLess(sum(24 + 12 + table + 12 for table in tallest), self.BODY)


class PictureTurned(unittest.TestCase):
    """#785, for #788: E-picture-turned and its twin of mode 14, read from their XML: every
    case's label against its markup, and, under every reading of where a turned picture
    stands, what it can reach."""

    NAMES = {"E-picture-turned": 15, "E-picture-turned-14": 14}
    TB = "floating, top and bottom, "
    # number: (label, kind, a:xfrm's rot and flips, cropped, effect extent t and b, page)
    CASES = {
        "01": (TB + "rot 5400000 (90 degrees)", "tb", {"rot": "5400000"}, False, 0, 1),
        "02": (TB + "rot 1800000 (30 degrees)", "tb", {"rot": "1800000"}, False, 0, 1),
        "03a": (TB + "rot 16200000 (270 degrees)", "tb", {"rot": "16200000"}, False, 0, 2),
        "03b": (TB + "rot -5400000 (-90 degrees)", "tb", {"rot": "-5400000"}, False, 0, 2),
        "04a": (TB + "flipH", "tb", {"flipH": "1"}, False, 0, 3),
        "04b": (TB + "flipH and rot 1800000 (30 degrees)", "tb",
                {"rot": "1800000", "flipH": "1"}, False, 0, 3),
        "05": (TB + "flipV and rot 5400000 (90 degrees)", "tb",
               {"rot": "5400000", "flipV": "1"}, False, 0, 4),
        "06": (TB + 'a:srcRect l="10000" and flipH', "tb", {"flipH": "1"}, True, 0, 4),
        "07": (TB + 'a:srcRect l="10000" and rot 5400000 (90 degrees)', "tb",
               {"rot": "5400000"}, True, 0, 5),
        "08": ("in line, rot 5400000, effectExtent t and b 457200 (36 pt)", "line",
               {"rot": "5400000"}, False, 36, 5),
        "09": ("in line, rot 5400000, effectExtent all 0", "line", {"rot": "5400000"},
               False, 0, 6),
        "10": ("in line, rot 1800000 (30 degrees), effectExtent all 0", "line",
               {"rot": "1800000"}, False, 0, 6),
        "11": ("floating, wrap square, rot 5400000 (90 degrees)", "square",
               {"rot": "5400000"}, False, 0, 7),
        "12": ("floating, wrap square, rot 1800000 (30 degrees)", "square",
               {"rot": "1800000"}, False, 0, 7),
        "13": ("VML, floating, not wrapped, flip:x;rotation:30", "vml",
               {"flip": "x", "rotation": "30"}, False, 0, 8),
        "14": ('VML, floating, not wrapped, cropleft "0.1" and flip:x', "vml",
               {"flip": "x"}, True, 0, 8),
        "15": (TB + "rot 5400000, effectExtent t and b 457200 (36 pt)", "tb",
               {"rot": "5400000"}, False, 36, 9),
        "16": ("floating, wrap square, rot 5400000, effectExtent t and b 457200 (36 pt)",
               "square", {"rot": "5400000"}, False, 36, 9),
    }
    # Liberation Sans 11 pt as Word sets it in E-line-fonts.
    PITCH = 12.65

    def cases(self, name):
        """number: (page, label paragraph, the paragraphs after it up to the next label)."""
        body = doc_part(doc_named(name), "word/document.xml").find(f"{W}body")
        pages = b14_pages(body)
        self.assertEqual(b14_text(pages[-1][1]), "End of the document.")
        found, number = {}, None
        for page, p in pages[:-1]:
            label = re.match(r"Case (\d\d[ab]?): (?!anchor|the )", b14_text(p))
            if label:
                number = label[1]
                self.assertNotIn(number, found)
                found[number] = (page, p, [])
            else:
                found[number][2].append(p)
        return found

    def spacing(self, p):
        """The space after a paragraph; its lines are single, without space before."""
        element = p.find(f"{W}pPr/{W}spacing")
        if element is None:
            return 0
        self.assertEqual(element.attrib.keys(), {f"{W}after"})
        return int(element.get(f"{W}after")) / 20

    def test_settings(self):
        other = dict(rules.parts(doc_named("E-vml-crop-rotate")))["word/media/image1.png"]
        for name, mode in self.NAMES.items():
            with self.subTest(name=name):
                doc = doc_named(name)
                self.assertEqual(doc.mode, mode)
                self.assertEqual(compat(doc), ([], mode))
                self.assertEqual(run_defaults(doc), ({"Liberation Sans"}, 11))
                defaults = doc_part(doc, "word/styles.xml").find(
                    f"{W}docDefaults/{W}pPrDefault/{W}pPr/{W}spacing")
                self.assertEqual({k[len(W):]: v for k, v in defaults.attrib.items()},
                                 {"after": "0", "line": "240", "lineRule": "auto"})
                body = doc_part(doc, "word/document.xml").find(f"{W}body")
                self.assertEqual(b14_geometry(body.find(f"{W}sectPr")),
                                 (612, 792, 72, 72, 72, 72))
                self.assertEqual(dict(rules.parts(doc))["word/media/image1.png"], other)
                self.assertLessEqual(len(doc.purpose), 600)
                self.assertTrue(doc.purpose.endswith(f"compatibility mode {mode}"))
        first, second = (dict(rules.parts(doc_named(n)))["word/document.xml"]
                         for n in self.NAMES)
        self.assertEqual(first, second)

    def test_labels_pages_and_paragraphs(self):
        for name in self.NAMES:
            found = self.cases(name)
            self.assertEqual(list(found), list(self.CASES))
            for number, (page, label, after) in found.items():
                text_, kind, *_, expected_page = self.CASES[number]
                with self.subTest(name=name, case=number):
                    case = f"Case {number}: "
                    self.assertEqual(b14_text(label), case + text_)
                    self.assertLess(carlito_width(case + text_, font=LIBERATION), 456)
                    self.assertEqual(page, expected_page)
                    self.assertIsNotNone(label.find(f"{W}pPr/{W}keepNext"))
                    self.assertEqual(self.spacing(label), 0)
                    lines_ = [[line for line, _ in b14_lines(p)] for p in after]
                    spaces = [self.spacing(p) for p in after]
                    if kind == "tb":
                        self.assertEqual(lines_, [
                            [f"{case}anchor paragraph, line {k}" for k in (1, 2, 3)],
                            [f"{case}the line below"]])
                        self.assertEqual(spaces, [0, 72])
                        self.assertEqual(len(b14_lines(after[0])[0][1]), 1, "on line 1")
                    elif kind == "line":
                        self.assertEqual(lines_, [
                            [f"{case}the line above", "Before the picture  after it.",
                             f"{case}the line below it"], [f"{case}the paragraph below"]])
                        self.assertEqual(spaces, [0, 36])
                        order = [e.tag for e in after[0].iter()
                                 if e.tag in (f"{W}t", f"{W}br", f"{WP}inline")]
                        t, br = f"{W}t", f"{W}br"
                        self.assertEqual(order, [t, br, t, f"{WP}inline", t, br, t])
                    elif kind == "square":
                        self.assertEqual(lines_, [[rules.wrap_text(int(number), 28)],
                                                  [f"{case}the paragraph below"]])
                        self.assertEqual(spaces, [0, 24])
                        first = after[0].find(f"{W}r")
                        self.assertIsNotNone(first.find(f"{W}drawing"), "before the text")
                    else:
                        self.assertEqual(lines_, [[f"{case}the anchor paragraph"],
                                                  [f"{case}the line below"]])
                        self.assertEqual(spaces, [168, 24])

    def test_drawingml(self):
        for name in self.NAMES:
            ids = []
            for number, (_, _, after) in self.cases(name).items():
                _, kind, turn, crop, effect, _ = self.CASES[number]
                if kind == "vml":
                    continue
                with self.subTest(name=name, case=number):
                    tag = f"{WP}inline" if kind == "line" else f"{WP}anchor"
                    (drawing,) = [e for p in after for e in p.iter()
                                  if e.tag in (f"{WP}inline", f"{WP}anchor")]
                    self.assertEqual(drawing.tag, tag)
                    ids.append(drawing.find(f"{WP}docPr").get("id"))
                    extent = drawing.find(f"{WP}extent")
                    self.assertEqual((extent.get("cx"), extent.get("cy")),
                                     (str(144 * EMU_PT), str(72 * EMU_PT)))
                    effects = drawing.find(f"{WP}effectExtent")
                    reach = str(effect * EMU_PT)
                    self.assertEqual(effects.attrib,
                                     {"l": "0", "t": reach, "r": "0", "b": reach})
                    xfrm = drawing.find(f".//{PIC}spPr/{DML}xfrm")
                    self.assertEqual(xfrm.attrib, turn)
                    self.assertEqual(xfrm.find(f"{DML}off").attrib, {"x": "0", "y": "0"})
                    self.assertEqual(xfrm.find(f"{DML}ext").attrib, extent.attrib)
                    fill = drawing.find(f".//{PIC}blipFill")
                    self.assertEqual([c.tag[len(DML):] for c in fill],
                                     ["blip", "srcRect", "stretch"] if crop
                                     else ["blip", "stretch"])
                    if crop:
                        self.assertEqual(fill.find(f"{DML}srcRect").attrib, {"l": "10000"})
                    if kind == "line":
                        self.assertEqual(drawing.attrib, dict.fromkeys(
                            ("distT", "distB", "distL", "distR"), "0"))
                        continue
                    facts = b14_anchor(drawing)
                    self.assertEqual(
                        (facts["across"], facts["down"], facts["wrap"], facts["behind"]),
                        (("margin", 72), ("paragraph", 40),
                         "wrapSquare" if kind == "square" else "wrapTopAndBottom", False))
                    self.assertEqual([drawing.get(f"dist{s}") for s in "TBLR"],
                                     ["0", "0", str(9 * EMU_PT), str(9 * EMU_PT)])
                    if kind == "square":
                        self.assertEqual(drawing.find(f"{WP}wrapSquare").get("wrapText"),
                                         "bothSides")
            self.assertEqual(len(ids), len(set(ids)))

    def test_vml(self):
        for name in self.NAMES:
            found = self.cases(name)
            for number in ("13", "14"):
                _, _, turn, crop, _, _ = self.CASES[number]
                with self.subTest(name=name, case=number):
                    (shape,) = [s for p in found[number][2] for s in p.iter(f"{VML}shape")]
                    css = b14_css(shape)
                    self.assertEqual({k: css[k] for k in ("flip", "rotation") if k in css},
                                     turn)
                    self.assertEqual(
                        [css[k] for k in ("position", "width", "height", "margin-left",
                                          "margin-top", "mso-position-horizontal-relative",
                                          "mso-position-vertical-relative")],
                        ["absolute", "144pt", "72pt", "72pt", "40pt", "margin", "text"])
                    data = shape.find(f"{VML}imagedata")
                    cropped = {k: v for k, v in data.attrib.items() if k.startswith("crop")}
                    self.assertEqual(cropped, {"cropleft": "0.1"} if crop else {})
                    self.assertEqual(data.get(f"{REL_ID}id"), "rIdimage1")
                    wraps = [c.get("type") for c in shape if c.tag.endswith("}wrap")]
                    self.assertEqual(wraps, ["none"])

    @staticmethod
    def boxes(kind, turn):
        """Every reading of the box a floating picture takes, in points from the margin and
        from its paragraph's top: its frame of 144 x 72 pt at (72, 40); the bounding box of
        the turned frame about the frame's centre; and that box with its corner at
        (72, 40)."""
        angle = turn.get("rot", turn.get("rotation", "0"))
        degrees = int(angle) if kind == "vml" else int(angle) / 60000
        c, s = (abs(f(math.radians(degrees))) for f in (math.cos, math.sin))
        width, height = 144 * c + 72 * s, 144 * s + 72 * c
        return [(72, 40, 216, 112),
                (144 - width / 2, 76 - height / 2, 144 + width / 2, 76 + height / 2),
                (72, 40, 72 + width, 40 + height)]

    def flow(self, texts, pitch, box, square):
        """Word's flow of paragraphs beside a box: the lines of each paragraph's line texts
        as (top, left edge), the text set greedily in the parts of the 468 pt the box
        leaves, 9 pt from it, or below it where it wraps top and bottom; and the bottom."""
        y, found = 0, []
        for value in texts:
            words = value.split()
            while words:
                parts = [(0, 468)]
                if box and y < box[3] and y + pitch > box[1]:
                    if not square:
                        y = box[3]
                        continue
                    parts = [(0, box[0] - 9), (box[2] + 9, 468)]
                for left, right in parts:
                    taken = []
                    while words and carlito_width(" ".join(taken + words[:1]),
                                                  font=LIBERATION) <= right - left:
                        taken.append(words.pop(0))
                    if taken:
                        found.append((y, left))
                y += pitch
        return found, y

    def test_floating_cases_under_every_reading(self):
        for name in self.NAMES:
            found = self.cases(name)
            pages = {}
            for number, (page, label, after) in found.items():
                _, kind, turn, _, effect, _ = self.CASES[number]
                texts = [[line for line, _ in b14_lines(p)] for p in after]
                pitch = self.PITCH
                with self.subTest(name=name, case=number):
                    above, below = [], []
                    if kind == "line":
                        # The picture's line is as tall as its frame, its effect extent
                        # or its turned box, with a descent below; the picture stands
                        # in the middle of it or reaches half past its frame.
                        height = self.boxes(kind, turn)[1]
                        height = height[3] - height[1]
                        line = max(72, height, 72 + 2 * effect) + pitch / 4
                        reach = max(height - 72, 0) / 2
                        above.append(reach - 2 * pitch)
                        below.append(reach - 2 * pitch - self.spacing(after[-1]))
                        total = pitch + 2 * pitch + line + pitch
                        space = self.spacing(after[-1])
                    else:
                        boxes = self.boxes(kind, turn)
                        for box in boxes:
                            # No reading reaches the label or lies on a line's edge.
                            self.assertGreaterEqual(box[1], 0.8)
                            for edge in (box[1], box[3]):
                                off = edge % pitch
                                if kind != "vml":
                                    self.assertGreater(min(off, pitch - off), 0.8, edge)
                        space = self.spacing(after[-1])
                        if kind == "vml":
                            top = pitch + self.spacing(after[0])
                            ends = [top + pitch]
                            self.assertGreater(top, max(b[3] for b in boxes) + 0.8)
                        else:
                            flowed = [sum(texts, [])]
                            ends = [self.flow(flowed[0], pitch, box, kind == "square")[1]
                                    for box in boxes]
                        # The next case's label stays below the picture, drawn by any
                        # reading, wherever any reading puts the lines.
                        self.assertGreaterEqual(min(ends) + space,
                                                max(b[3] for b in boxes) + 0.8)
                        total = pitch + max(ends)
                    pages.setdefault(page, []).append((total, space, above, below))
            for page, cases in pages.items():
                with self.subTest(name=name, page=page):
                    height = sum(t + s for t, s, _, _ in cases) - cases[-1][1]
                    self.assertLessEqual(height, 648)
                    for (_, space, _, _), (_, _, above, _) in zip(cases, cases[1:]):
                        self.assertLessEqual(sum(a for a in above if a > 0) + 0.8, space)
                    for _, _, _, below in cases:
                        self.assertTrue(all(b <= 0 for b in below))

    def test_readings_told_apart(self):
        for name in self.NAMES:
            for number, (_, _, after) in self.cases(name).items():
                _, kind, turn, *_ = self.CASES[number]
                if kind not in ("tb", "square"):
                    continue
                texts = sum(([line for line, _ in b14_lines(p)] for p in after), [])
                frame, turned, _ = self.boxes(kind, turn)
                if turned == frame:
                    continue
                with self.subTest(name=name, case=number):
                    square = kind == "square"
                    before = self.flow(texts, self.PITCH, frame, square)[0]
                    then = self.flow(texts, self.PITCH, turned, square)[0]
                    self.assertNotEqual(before, then)
                    if square:
                        # Eight lines or more; those beside the box differ in number and
                        # in where they start.
                        rows = sorted({y for y, _ in before})
                        self.assertGreaterEqual(len(rows), 8)
                        beside = [{(y, x) for y, x in f if x > 0} for f in (before, then)]
                        self.assertNotEqual(len(beside[0]), len(beside[1]))
                        self.assertNotEqual({x for _, x in beside[0]},
                                            {x for _, x in beside[1]})


def b19g_font_table(doc):
    """What the font table says of each font: {name: [(element, w:val), ...]}."""
    return {f.get(f"{W}name"): [(c.tag.removeprefix(W), c.get(f"{W}val")) for c in f]
            for f in doc_part(doc, "word/fontTable.xml")}


def b19g_run_font(case, r):
    """The one font a run names in all four slots, and its size in points or None."""
    fonts = r.find(f"{W}rPr/{W}rFonts")
    (font,) = {fonts.get(f"{W}{slot}") for slot in ("ascii", "hAnsi", "eastAsia", "cs")}
    size = r.find(f"{W}rPr/{W}sz")
    return font, None if size is None else int(size.get(f"{W}val")) / 2


class MissingFonts(unittest.TestCase):
    """#843: each label read against the font its sample names and that font's entry."""

    PANOSE = {"Arial": "020B0604020202020204", "Times New Roman": "02020603050405020304",
              "Courier New": "02070309020205020404", "Calibri": "020F0502020204030204",
              "Georgia": "02040502050405020303", "Comic Sans MS": "030F0702030302020204",
              "no font (all 0)": "0" * 20}
    ORDER = ["altName", "panose1", "charset", "family", "pitch", "sig"]
    # The code pages of w:sig: Latin 1 (bit 0), Cyrillic (2), Simplified Chinese (18), symbols
    # (31), as OpenType's OS/2 numbers them.
    CODE_PAGES = {"00": 1, "CC": 1 | 1 << 2, "86": 1 | 1 << 18, "02": 1 << 31}
    # Its Unicode ranges: Basic Latin and Latin-1 (0, 1), Cyrillic (9), CJK ideographs (59).
    RANGES = {"00": 3, "CC": 3 | 1 << 9, "86": 3 | 1 << 59, "02": 0}

    def setUp(self):
        self.doc = doc_named("E-missing-fonts")
        self.table = b19g_font_table(self.doc)
        _, children = b19_paragraphs(self.doc)
        self.cases = []
        self.assertEqual(len(children) % 2, 1)
        for n, (label, sample) in enumerate(zip(children[::2], children[1::2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            self.assertIsNotNone(label.find(f"{W}pPr/{W}keepNext"))
            (r,) = sample.findall(f"{W}r")
            font, size = b19g_run_font(self, r)
            self.assertIsNone(size)
            self.cases.append((said, font, b14_text(sample)))

    def expected(self, said):
        """The entry a label describes, None for a font the table leaves out."""
        said = re.sub(r'^"[^"]+", ', "", said)
        said = re.sub(r", (Cyrillic|Chinese) text$", "", said)
        if said == "no entry in the font table":
            return None
        if said == "an empty entry":
            return []
        entry = {"charset": "00", "pitch": "variable", "sig": None}
        if said.endswith(", no w:sig"):
            said = said.removesuffix(", no w:sig")
            del entry["sig"]
        no_charset = said.endswith(", no w:charset")
        said = said.removesuffix(", no w:charset").replace("02 (symbol)", "02")
        alt = re.search(r', w:altName "([^"]+)"$', said)
        if alt:
            entry["altName"] = alt.group(1)
            said = said[:alt.start()]
        shape = re.search(r", w:panose1 of (.+)$", said)
        if shape:
            entry["panose1"] = self.PANOSE[shape.group(1)]
            said = said[:shape.start()]
        for piece in said.split(", "):
            name, value = re.fullmatch(r"w:(family|pitch|charset) (.+)", piece).groups()
            entry[name] = value
        if no_charset:
            del entry["charset"]
        return [(name, entry[name]) for name in self.ORDER
                if entry.get(name, "not written") != "not written"]

    def test_entries(self):
        self.assertEqual(len(self.cases), 85)
        for n, (said, font, _) in enumerate(self.cases, 1):
            with self.subTest(case=n, said=said):
                self.assertEqual(self.table.get(font), self.expected(said))
                named = re.match(r'"([^"]+)", ', said)
                self.assertEqual(font, named.group(1) if named else f"Absent Face {n:02d}")
        # w:sig is that of a font of the entry's character set.
        for font in doc_part(self.doc, "word/fontTable.xml"):
            sig, charset = font.find(f"{W}sig"), font.find(f"{W}charset")
            if sig is None:
                continue
            code = "00" if charset is None else charset.get(f"{W}val")
            self.assertEqual(int(sig.get(f"{W}csb0"), 16), self.CODE_PAGES[code])
            ranges = [int(sig.get(f"{W}usb{k}"), 16) << 32 * k for k in range(4)]
            self.assertEqual(sum(ranges), self.RANGES[code])
            self.assertEqual(int(sig.get(f"{W}csb1"), 16), 0)
            self.assertEqual({len(sig.get(f"{W}{part}")) for part in
                              ("usb0", "usb1", "usb2", "usb3", "csb0", "csb1")}, {8})
        # No two cases give the same altName; an absent one carries its case's number.
        names = [alt.get(f"{W}val") for alt in
                 doc_part(self.doc, "word/fontTable.xml").iter(f"{W}altName")]
        self.assertEqual((len(names), len(set(names))), (15, 15))
        absent = re.findall(r"Other Face (\d\d)", " ".join(said for said, *_ in self.cases))
        self.assertEqual(absent, [f"{n:02d}" for n, (said, *_) in enumerate(self.cases, 1)
                                  if "Other Face" in said])
        self.assertEqual(len(absent), 7)
        # Every case has a font of its own, so no entry answers for two.
        self.assertEqual(len({font for _, font, _ in self.cases}), len(self.cases))
        # No other font of the document is described.
        others = self.table.keys() - {font for _, font, _ in self.cases}
        self.assertEqual({name: self.table[name] for name in others}, {"Calibri": []})

    def test_text(self):
        for n, (said, _, sample) in enumerate(self.cases, 1):
            with self.subTest(case=n):
                cyrillic = any("\u0400" <= c <= "\u04ff" for c in sample)
                chinese = any("\u4e00" <= c <= "\u9fff" for c in sample)
                self.assertEqual((cyrillic, chinese), (said.endswith("Cyrillic text"),
                                                       said.endswith("Chinese text")))
                # Capitals and digits, whose widths tell the fonts apart, one line.
                self.assertIn("0123456789", sample)
                self.assertIn("ABC" if not cyrillic else "АБВ", sample)

    def test_cases(self):
        families = [said for said, *_ in self.cases[:18]]
        self.assertEqual(families, [f"w:family {family}, w:pitch {pitch}"
                                    for family in ("swiss", "roman", "modern", "script",
                                                   "decorative", "auto")
                                    for pitch in ("variable", "fixed", "default")])
        said = [said for said, *_ in self.cases]
        self.assertEqual(sum("w:altName" in s for s in said), 15)
        self.assertEqual(sum(s.endswith("no w:sig") for s in said), 10)
        self.assertEqual(sum("w:panose1" in s for s in said), 11)
        self.assertEqual(sum(s.startswith('"') for s in said), 16)
        self.assertEqual(len(set(said)), len(said))

    def test_the_font_table_refuses(self):
        for described in ((("Other", ""),), (("Calibri", ""), ("Calibri", None))):
            with self.assertRaises(ValueError):
                rules.font_table_xml(["Calibri"], (), described)


def b19g_after(case, element, n):
    """The paragraph after a case, from whose place the height of the case is read."""
    case.assertEqual(b14_text(element), f"After case {n:02d}.")
    case.assertIsNone(element.find(f"{W}pPr"))


class LabelPictureLine(unittest.TestCase):
    """#845: list items holding a picture alone and lines of several pictures; each label
    read against its paragraph."""

    ITEM = re.compile(r"(in the body|in a cell), a label of (\d+) pt, a picture (\d+) pt tall "
                      r"and no text")
    SEVERAL = re.compile(r"four pictures (\d+) pt tall (that wrap, two to a line|"
                         r"each but the last before a line break)")

    def test_cases(self):
        doc = doc_named("E-label-picture-line")
        numbering = doc_part(doc, "word/numbering.xml")
        levels = {a.get(f"{W}abstractNumId"): a.find(f"{W}lvl")
                  for a in numbering.findall(f"{W}abstractNum")}
        label_of = {i.get(f"{W}numId"): levels[i.find(f"{W}abstractNumId").get(f"{W}val")]
                    for i in numbering.findall(f"{W}num")}
        _, children = b19_paragraphs(doc)
        self.assertEqual(b14_text(children[-2]), "End of the document.")
        items, several = [], []
        for n, k in enumerate(range(0, len(children) - 2, 3), 1):
            number, said = b19_label(self, children[k])
            self.assertEqual(number, n)
            self.assertLess(carlito_width(b14_text(children[k]), 11, LIBERATION) + 6,
                            rules.TEXT_W / 20)
            self.assertIsNotNone(children[k].find(f"{W}pPr/{W}keepNext"))
            b19g_after(self, children[k + 2], n)
            p = children[k + 1]
            one = self.ITEM.fullmatch(said)
            if one:
                where, size, height = one.groups()
                if where == "in a cell":
                    (p,) = b19_cell(self, p, rules.TEXT_W // 2).findall(f"{W}p")
                level = label_of[p.find(f"{W}pPr/{W}numPr/{W}numId").get(f"{W}val")]
                self.assertEqual(level.find(f"{W}rPr/{W}sz").get(f"{W}val"), str(2 * int(size)))
                self.assertEqual(level.find(f"{W}lvlText").get(f"{W}val"), "%1.")
                heights, across, breaks = [int(height)], 72, 0
                items.append((where, int(size), int(height)))
            else:
                height, how = self.SEVERAL.fullmatch(said).groups()
                self.assertIsNone(p.find(f"{W}pPr/{W}numPr"))
                breaks = 3 if "break" in how else 0
                heights, across = [int(height)] * 4, 200
                several.append((int(height), breaks))
            # The height is read from the paragraph after it, so both stand on one page.
            self.assertIsNotNone(p.find(f"{W}pPr/{W}keepNext"), said)
            extents = [(int(e.get("cx")) / 12700, int(e.get("cy")) / 12700)
                       for e in p.iter(f"{WP}extent")]
            self.assertEqual(extents, [(across, h) for h in heights], said)
            self.assertEqual(b14_text(p), "")
            # The pictures' runs and the mark are of the document's own size.
            self.assertEqual([r for r in p.iter(f"{W}rPr")], [])
            order = [e.tag for r in p.findall(f"{W}r") for e in r]
            between = [f"{W}br"] if breaks else []
            self.assertEqual(order, ([f"{W}drawing"] + between) * (len(heights) - 1)
                             + [f"{W}drawing"])
        self.assertEqual(items, [(where, size, height)
                                 for where in ("in the body", "in a cell")
                                 for size in (11, 12, 20) for height in (5, 9, 10, 12, 14, 20)])
        self.assertEqual(several, [(height, breaks) for height in (5, 10, 14)
                                   for breaks in (0, 3)])
        # Two pictures of 200 pt share a line, a third does not fit.
        self.assertTrue(2 * 200 < rules.TEXT_W / 20 < 3 * 200)
        ids = [e.get("id") for e in doc_part(doc, "word/document.xml").iter(f"{WP}docPr")]
        self.assertEqual(len(ids), 36 + 24)
        self.assertEqual(len(set(ids)), len(ids))

    def test_defaults(self):
        fonts, size = run_defaults(doc_named("E-label-picture-line"))[:2]
        self.assertEqual((fonts, size), run_defaults(doc_named("E-line-multiple-mixed"))[:2])

    def test_twins(self):
        b19_twins(self, ["E-label-picture-line", "E-label-picture-line-14"], [15, 14])


class LineMultipleMixed(unittest.TestCase):
    """#859: lines of multiple spacing of two pictures or of lowered text; each label read
    against its paragraph."""

    LABEL = re.compile(r"w:line (\d+) auto \(([\d.]+) lines\), (.*)")
    PICTURES = re.compile(r"pictures (\d+) pt tall \(run (\d+) pt\), (\d+) pt tall "
                          r"\(run (\d+) pt\)")
    ONE = re.compile(r"picture (\d+) pt tall \(run (\d+) pt\), (mark|text) (\d+) pt")
    TEXT = re.compile(r"(Liberation Sans|Times New Roman) 11 pt, "
                      r"(not lowered \(to compare\)|lowered 14 pt|"
                      r"lowered 14 pt with its mark)")

    @staticmethod
    def lowered(r_pr):
        position = r_pr.find(f"{W}position")
        return None if position is None else int(position.get(f"{W}val"))

    def test_cases(self):
        doc = doc_named("E-line-multiple-mixed")
        _, children = b19_paragraphs(doc)
        self.assertEqual(b14_text(children[-2]), "End of the document.")
        found = []
        for n, k in enumerate(range(0, len(children) - 2, 3), 1):
            number, said = b19_label(self, children[k])
            self.assertEqual(number, n)
            self.assertLess(carlito_width(b14_text(children[k]), 11, LIBERATION) + 6,
                            rules.TEXT_W / 20)
            self.assertIsNone(children[k].find(f"{W}pPr/{W}spacing"))
            b19g_after(self, children[k + 2], n)
            value, lines_, rest = self.LABEL.fullmatch(said).groups()
            self.assertEqual(float(lines_), int(value) / 240)
            p = children[k + 1]
            # The height is read from the paragraphs around it, so all stand on one page.
            for kept in (children[k], p):
                self.assertIsNotNone(kept.find(f"{W}pPr/{W}keepNext"), said)
            self.assertEqual((b19_spacing(p, "line"), b19_spacing(p, "lineRule")),
                             (value, "auto"))
            mark = p.find(f"{W}pPr/{W}rPr")
            pictures = self.PICTURES.fullmatch(rest)
            if pictures:
                shown = []
                for r in p.findall(f"{W}r"):
                    (extent,) = r.iter(f"{WP}extent")
                    shown += [int(extent.get("cy")) // 12700,
                              int(r.find(f"{W}rPr/{W}sz").get(f"{W}val")) // 2]
                self.assertEqual(shown, [int(v) for v in pictures.groups()])
                self.assertIsNone(mark)
                self.assertEqual(b14_text(p), "")
                found.append((int(value), tuple(shown)))
                continue
            one = self.ONE.fullmatch(rest)
            if one:
                height, size, kind, other = one.groups()
                r, *beside = p.findall(f"{W}r")
                (extent,) = r.iter(f"{WP}extent")
                self.assertEqual(int(extent.get("cy")) / 12700, int(height))
                sizes = [int(e.find(f"{W}sz").get(f"{W}val")) / 2
                         for e in (r.find(f"{W}rPr"), *(b.find(f"{W}rPr") for b in beside), mark)]
                text_sizes = [int(other)] if kind == "text" else []
                self.assertEqual(sizes, [int(size), *text_sizes, int(other)])
                self.assertEqual([b14_text(b) for b in beside], ["Hxgp"] * len(text_sizes))
                found.append((int(value), (kind, *map(int, (height, size, other)))))
                continue
            font, how = self.TEXT.fullmatch(rest).groups()
            (r,) = p.findall(f"{W}r")
            self.assertEqual(b14_text(p), "Hxgp")
            self.assertEqual(b19g_run_font(self, r), (font, None))
            self.assertEqual({f.get(f"{W}ascii") for f in mark.iter(f"{W}rFonts")}, {font})
            low = None if how.startswith("not") else -28
            self.assertEqual(self.lowered(r.find(f"{W}rPr")), low)
            self.assertEqual(self.lowered(mark), low if how.endswith("mark") else None)
            found.append((int(value), (font, how)))
        texts = [(font, how) for font in ("Liberation Sans", "Times New Roman")
                 for how in ("not lowered (to compare)", "lowered 14 pt",
                             "lowered 14 pt with its mark")]
        self.assertEqual(found, [(value, case) for value in (240, 276, 480)
                                 for case in [(12, 36, 40, 11), (40, 36, 12, 11),
                                              (40, 11, 12, 36), (12, 11, 16, 36),
                                              ("mark", 12, 11, 36), ("mark", 12, 36, 11),
                                              ("mark", 11, 11, 11), ("text", 40, 36, 11),
                                              *texts]])
        # The third single picture is taller than the font's ascent, lower than its line.
        ascent, descent = win_metrics(LIBERATION, 11)
        self.assertTrue(ascent < 11 < ascent + descent)
        # Lowered by more than the ascent: the text's top is below the line it was on.
        for font in (LIBERATION, LIBERATION_SERIF):
            ascent, _ = win_metrics(font, 11)[:2]
            self.assertLess(ascent, 14)

    def test_twins(self):
        b19_twins(self, ["E-line-multiple-mixed", "E-line-multiple-mixed-14"], [15, 14])


class LineMultiplePictureOlder(unittest.TestCase):
    """The older modes of E-line-multiple-picture and mode 14 without leading."""

    def test_twins(self):
        b19_twins(self, ["E-line-multiple-picture", "E-line-multiple-picture-12",
                         "E-line-multiple-picture-11"], [15, 12, 11])

    def test_no_leading(self):
        plain, bare = (doc_named(f"E-line-multiple-picture{suffix}-14")
                       for suffix in ("", "-noleading"))
        both = [[(e.tag.removeprefix(W), e.get(f"{W}val"))
                 for e in doc_part(doc, "word/settings.xml").find(f"{W}compat")]
                for doc in (plain, bare)]
        self.assertEqual([e for e in both[1] if e[0] == "noLeading"], [("noLeading", None)])
        self.assertEqual([e for e in both[1] if e[0] != "noLeading"], both[0])
        self.assertIn(("compatSetting", "14"), both[0])
        body = [doc_part(doc, "word/document.xml") for doc in (plain, bare)]
        self.assertEqual(*(ElementTree.tostring(b) for b in body))
        self.assertTrue(bare.purpose.endswith("mode 14 with the w:compat option noLeading"))


class UnderlineSizes(unittest.TestCase):
    """#798: underlines at more sizes and in more fonts; each label read against its line."""

    LABEL = re.compile(r"([\w, ]+) at (\d+) pt in (Calibri|Liberation Sans|Noto Sans)")
    ACROSS = re.compile(r"(double|thick) across runs of 11, 24 and 11 pt in Calibri")

    def runs(self, p):
        """(text, font, size, w:u) of each run."""
        found = []
        for r in p.findall(f"{W}r"):
            line = r.find(f"{W}rPr/{W}u")
            found.append((b14_text(r), *b19g_run_font(self, r),
                          None if line is None else line.get(f"{W}val")))
        return found

    def test_cases(self):
        _, children = b19_paragraphs(doc_named("E-underline-sizes"))
        self.assertEqual(len(children), 2 * 27 + 1)
        found, across = [], []
        for n, (label, p) in enumerate(zip(children[::2], children[1::2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            self.assertIsNotNone(label.find(f"{W}pPr/{W}keepNext"))
            # Room below the sample, so that no stroke touches the next label.
            self.assertEqual(b19_spacing(p, "after"), "360")
            joined = self.ACROSS.fullmatch(said)
            if joined:
                kind = joined.group(1)
                self.assertEqual(self.runs(p), [("Hxg", "Calibri", size, kind)
                                                for size in (11, 24, 11)])
                across.append(kind)
                continue
            kinds, size, font = self.LABEL.fullmatch(said).groups()
            size = int(size)
            expected = []
            for kind in kinds.split(", "):
                expected += [(" ", font, size, None), ("Hxg", font, size, kind)]
            self.assertEqual(self.runs(p), expected[1:], said)
            found.append((kinds, size, font))
        three = "double, thick, wavyDouble"
        self.assertEqual(found, [
            *((three, size, "Calibri") for size in (6, 8, 9, 10, 12, 14, 16, 18, 20, 28, 36, 48,
                                                    72)),
            *((three, size, font) for font in ("Liberation Sans", "Noto Sans")
              for size in (11, 24, 48)),
            *((kinds, size, "Calibri") for size in (8, 16, 36)
              for kinds in ("dottedHeavy, dashedHeavy, dashLongHeavy",
                            "dashDotHeavy, dashDotDotHeavy, wavyHeavy"))])
        self.assertEqual(across, ["double", "thick"])


class SymbolRunLong(unittest.TestCase):
    """#740, item 2: runs of the symbol font longer than a line; each label read against its
    paragraph."""

    def test_cases(self):
        _, children = b19_paragraphs(doc_named("E-symbol-run-long"))
        self.assertEqual(len(children), 2 * 5 + 1)
        font_file = ROOT / "tests/fonts-word/noto-truetype/NotoSans-Regular.ttf"
        # The symbol font has the widths of the font it is made from.
        widths = {}
        texts = []
        for n, (label, p) in enumerate(zip(children[::2], children[1::2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            runs = p.findall(f"{W}r")
            before = "".join(b14_text(r) for r in runs[:-1])
            self.assertEqual(before, {2: "Before ", 3: "Here is some text before "}.get(n, ""))
            for r in runs[:-1]:
                self.assertIsNone(r.find(f"{W}rPr"))
            font, size = b19g_run_font(self, runs[-1])
            self.assertEqual((font, size), ("Noto Sans" if n == 5 else
                                            "Officewright Test Symbol", None))
            value = b14_text(runs[-1])
            self.assertEqual(" " in value, "without spaces" not in said)
            widths[n] = carlito_width(value, 11, font_file)
            texts.append(value)
        line = rules.TEXT_W / 20
        for n in (1, 2, 4):
            self.assertGreater(widths[n], 2 * line, n)
        # The third fits on a line, but not on the one the word before it has begun.
        self.assertLess(widths[3], line)
        self.assertGreater(widths[3] + carlito_width("Here is some text before "), line)
        self.assertEqual(texts[0], texts[4])
        self.assertEqual(texts[0], texts[1])


class HintEastAsianFont(unittest.TestCase):
    """#740, item 3: Greek and Cyrillic in a run with w:hint eastAsia; each label read against
    its run."""

    def test_cases(self):
        _, children = b19_paragraphs(doc_named("E-hint-east-asian-font"))
        found = []
        for n, (label, p) in enumerate(zip(children[::2], children[1::2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            east, hint = re.fullmatch(r'w:eastAsia="([^"]+)", (w:hint="eastAsia"|no w:hint)',
                                      said).groups()
            (r,) = p.findall(f"{W}r")
            fonts = {name.removeprefix(W): value
                     for name, value in r.find(f"{W}rPr/{W}rFonts").items()}
            expected = {"ascii": "Calibri", "hAnsi": "Calibri", "cs": "Calibri",
                        "eastAsia": east}
            if not hint.startswith("no"):
                expected["hint"] = "eastAsia"
            self.assertEqual(fonts, expected)
            text_ = b14_text(p)
            self.assertTrue(any("\u0370" <= c <= "\u03ff" for c in text_))
            self.assertTrue(any("\u0400" <= c <= "\u04ff" for c in text_))
            found.append((east, "hint" in expected))
        self.assertEqual(found, [(east, hint) for east in ("SimSun", "Malgun Gothic",
                                                           "Times New Roman")
                                 for hint in (True, False)])


class FootnoteBesideText(unittest.TestCase):
    """#901: the rest of a note beside a table's rows, and a whole note that leaves less than
    the next line; each label read against its page, whose rooms are reckoned again."""

    PAGE = (rules.PAGE_H - 2 * rules.MARGIN) / 20
    # A line of the 11 pt default text.
    SEPARATOR = carlito_line_height(11)

    def height(self, element):
        """The height of a paragraph or of a cell's paragraphs, of lines of exact height."""
        total = 0
        for p in element.iter(f"{W}p"):
            self.assertEqual(b19_spacing(p, "lineRule"), "exact")
            self.assertEqual([b19_spacing(p, "before"), b19_spacing(p, "after")], [None] * 2)
            total += int(b19_spacing(p, "line")) / 20 * len(b14_lines(p))
        return total

    def lines_in(self, room, line):
        """How many lines fit into the room, which is not near one line more or less."""
        count, spare = divmod(room, line)
        self.assertTrue(0.8 <= spare <= line - 0.8, (room, line))
        return int(count)

    def cases(self, name, pattern):
        """Each case's label match, the three elements after its label and its note, whose
        lines are 13 pt high."""
        doc = doc_named(name)
        self.assertEqual(run_defaults(doc), ({"Calibri"}, 11))
        _, children = b19_paragraphs(doc)
        self.assertEqual([b14_text(e) for e in children[16:]], ["End of the document.", ""])
        notes = {n.get(f"{W}id"): n for n in doc_part(doc, "word/footnotes.xml")}
        for n in range(1, 5):
            label, *rest = children[4 * n - 4:4 * n]
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(label))
            self.assertEqual(label.find(f"{W}pPr/{W}pageBreakBefore") is not None, n > 1)
            self.assertEqual((self.height(label), b14_text(rest[0])), (12, ""))
            (ref,) = rest[1].iter(f"{W}footnoteReference")
            self.assertEqual(ref.get(f"{W}id"), str(n))
            (note,) = notes[str(n)]
            texts = [t.strip() for t, _ in b14_lines(note)]
            self.assertEqual(texts, [f"Footnote {n}, line {k}" for k in range(1, len(texts) + 1)])
            self.assertEqual(self.height(note), 13 * len(texts))
            yield re.fullmatch(pattern, said), rest, note

    def test_the_rest_beside_rows(self):
        found = []
        for match, (spacer, tbl, after), note in self.cases(
                "E-footnote-rest-header-rows", r"a (\d+)-line note from row 2; row 1 (repeats as "
                r"a header row|is no header row)"):
            count, repeats = int(match[1]), match[2].startswith("repeats")
            self.assertEqual(len(b14_lines(note)), count)
            rows = tbl.findall(f"{W}tr")
            self.assertEqual([[e.tag for e in r.findall(f"{W}trPr/*")] for r in rows],
                             [[f"{W}tblHeader"] if repeats else [], [], []])
            self.assertEqual([self.height(r) for r in rows], [3 * 18, 12, 6 * 12])
            self.assertEqual([len(list(r.iter(f"{W}footnoteReference"))) for r in rows], [0, 1, 0])
            self.assertEqual({b.get(f"{W}sz") for b in tbl.find(f"{W}tblPr/{W}tblBorders")}, {"4"})
            for p in [*tbl.iter(f"{W}p"), note]:
                self.assertEqual(p.find(f"{W}pPr/{W}widowControl").get(f"{W}val"), "0")
            # The first page: 8 lines of the note below row 2, and no room for a line of row 3.
            room = self.PAGE - 12 - self.height(spacer) - 54 - 12 - 1 - self.SEPARATOR
            self.assertEqual(self.lines_in(room, 13), 8)
            self.assertLess(room - 8 * 13, 12 - 0.8)
            # The second: 52 lines and nothing else.
            self.assertEqual(self.lines_in(self.PAGE - self.SEPARATOR, 13), 52)
            self.assertLess(self.PAGE - self.SEPARATOR - 52 * 13, 12 - 0.8)
            # The third: the lines of row 3 beside the rest, -1 where the header row has no room.
            left = self.PAGE - self.SEPARATOR - (count - 60) * 13 - 0.5
            found.append((count, repeats, self.lines_in(left - 54.5 * repeats, 12)))
            self.assertRegex(b14_text(after), r"the line after the table$")
        self.assertEqual(found, [(109, True, -1), (108, True, 0), (106, True, 2), (109, False, 3)])

    def test_the_whole_note(self):
        found = []
        for match, (spacer, three, tall), note in self.cases(
                "E-footnote-whole-then-line", r"a (\d)-line note that leaves (\d+) pt below line 2 "
                r"of 3, widow control (on|off)"):
            count, left = int(match[1]), int(match[2])
            self.assertEqual(len(b14_lines(note)), count)
            self.assertIsNone(note.find(f"{W}pPr/{W}widowControl"))
            widow = three.find(f"{W}pPr/{W}widowControl")
            self.assertEqual(None if widow is None else widow.get(f"{W}val"),
                             {"on": None, "off": "0"}[match[3]])
            order = [e.tag[len(W):] for e in three.iter()
                     if e.tag in (f"{W}t", f"{W}br", f"{W}footnoteReference")]
            self.assertEqual(order, ["t", "br", "t", "footnoteReference", "br", "t"])
            self.assertEqual((self.height(three), self.height(tall)), (36, 48))
            below = self.PAGE - 12 - self.height(spacer) - 24 - self.SEPARATOR - 13 * count
            self.assertAlmostEqual(below, left, delta=0.05)
            found.append((count, left, match[3], self.lines_in(below, 12)))
            # The third line fits once two lines of the note go on; the tall one never does.
            self.assertGreater(below + 26, 12)
            self.assertLess(below, 48)
        self.assertEqual(found, [(4, 6, "on", 0), (4, 6, "off", 0), (4, 18, "on", 1),
                                 (1, 6, "on", 0)])

    def test_twins(self):
        for name in ("E-footnote-rest-header-rows", "E-footnote-whole-then-line"):
            b19_twins(self, [name, f"{name}-14"], [15, 14])


class LineEastAsianFonts(unittest.TestCase):
    """#897: lines that hold an East Asian font; each label read against every run, line break
    and paragraph mark of its case."""

    NAME, TIMES = "E-line-east-asian-fonts", "Times New Roman"
    LABEL = re.compile(r"(12|24) pt( on the grid)?, (?:Times New Roman alone|(a ballot box|a "
                       r"square) in (.+) in lines? (1|1 to 3)|(an empty paragraph|only Latin text|"
                       r"only Han text) in ([^,]+)(?:, lines of at least (\d+) pt)?)")
    SAMPLES = {"a ballot box": "\u2610", "a square": "\u25a1", "only Latin text": "Hxgy 0123",
               "only Han text": "\u4e00\u5341\u56fd\u65e5"}

    def test_cases(self):
        doc = doc_named(self.NAME)
        self.assertEqual(run_defaults(doc), ({self.TIMES}, 12))
        _, children = b19_paragraphs(doc)
        sections = [children.pop(126).find(f"{W}pPr/{W}sectPr"), children.pop()]
        self.assertEqual([s.find(f"{W}docGrid").attrib for s in sections],
                         [{f"{W}linePitch": "360"}, {f"{W}type": "lines", f"{W}linePitch": "300"}])
        self.assertEqual(b14_text(children.pop()), "End of the document.")
        found = []
        for n, (label, p, after) in enumerate(zip(*[iter(children)] * 3), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            self.assertLess(carlito_width(b14_text(label), 12, LIBERATION_SERIF) + 12, TEXT_PT)
            size, grid, box, box_font, held, only, only_font, least = self.LABEL.fullmatch(
                said).groups()
            self.assertEqual(grid is not None, n > 42)
            own = only_font or self.TIMES
            expected = []
            for k in () if only == "an empty paragraph" else (1, 2, 3):
                if k > 1:
                    expected.append((own, None, "\n"))
                if only:
                    expected.append((own, "eastAsia", self.SAMPLES[only]))
                    continue
                if box and k <= int(held[-1]):
                    expected.append((box_font, "eastAsia", self.SAMPLES[box]))
                expected.append((self.TIMES, None, f" line {k}"))
            runs = []
            for r in p.findall(f"{W}r"):
                font, points = b19g_run_font(self, r)
                self.assertEqual(points, int(size))
                runs.append((font, r.find(f"{W}rPr/{W}rFonts").get(f"{W}hint"),
                             "\n" if r.find(f"{W}br") is not None else b14_text(r)))
            self.assertEqual(runs, expected, said)
            self.assertEqual(b19g_run_font(self, p.find(f"{W}pPr")), (own, int(size)))
            # The case is whole on one page, with its label and the line after it.
            self.assertEqual([[e.tag[len(W):] for e in q.find(f"{W}pPr")] for q in (label, p)],
                             [["keepNext"], ["keepNext", "keepLines", *["spacing"] * bool(least),
                                             "rPr"]])
            if least:
                self.assertEqual(p.find(f"{W}pPr/{W}spacing").attrib, {
                    f"{W}line": str(int(least) * 20), f"{W}lineRule": "atLeast"})
            b19g_after(self, after, n)
            found.append((int(size), n > 42, box or only, box_font or only_font, held,
                          least and int(least)))
        gothic, fonts = "MS Gothic", ("MS Gothic", "SimSun", "Yu Gothic")
        single = [[
            (size, grid, *case, None) for size in (12, 24) for case in [
                (None, None, None),
                *((what, font, held) for what, those in (("a ballot box", fonts[:1]),
                                                         ("a square", () if grid else fonts))
                  for font in those for held in ("1", "1 to 3")),
                *((what, font, None) for font in ([gothic] if grid else fonts)
                  for what in ("only Latin text", "only Han text"))]] for grid in (False, True)]
        # A least height between the font's, 1 em, and its lines', 1.3 em, and one above both.
        least = {size: [points for *_, points in found if points and _[0] == size]
                 for size in (12, 24)}
        for size, (below, above, *again) in least.items():
            self.assertEqual(again, [below, above])
            self.assertTrue(size + 1 < below < 1.3 * size - 1 < 1.3 * size + 1 < above, size)
        self.assertEqual(found, single[0] + [
            (size, False, what, font, None, points) for size in (12, 24) for font in fonts[:2]
            for what, points in (("an empty paragraph", None), ("only Han text", least[size][0]),
                                 ("only Han text", least[size][1]))] + single[1])

    def test_the_grid_tells_the_heights_apart(self):
        # A line of the font's own height and one 1.3 times its size take other numbers of
        # grid lines.
        body, _ = b19_paragraphs(doc_named(self.NAME))
        pitch = int(body.find(f"{W}sectPr/{W}docGrid").get(f"{W}linePitch")) / 20
        tables = font_tables(LIBERATION_SERIF)
        ascent, descent, gap = struct.unpack(">hhh", tables[b"hhea"][4:10])
        for size, plain, tall in ((12, 1, 2), (24, 2, 3)):
            own = (ascent - descent + gap) * size / 2048
            self.assertEqual([math.ceil(h / pitch) for h in (own, 1.3 * size)], [plain, tall])

    def test_twins(self):
        b19_twins(self, [self.NAME, *(f"{self.NAME}-{mode}" for mode in (14, 12, 11))],
                  [15, 14, 12, 11])


class TabDecimalPlace(unittest.TestCase):
    """#923: tab characters and numbers without one at a decimal stop in table cells; each
    label read against the cell beside it, and where the number fits reckoned again."""

    NAME = "E-tab-decimal-place"
    LONG, SHORT, WIDE = "[tab]5,582.50", "[tab]412.80", "[tab]1,234.50"
    AT_100 = [("decimal", 100, None)]
    # What the paragraph of a case without a tab character has besides its text and one stop
    # at 100 pt.
    PLAIN = {
        "aligned center": {"jc": {"val": "center"}}, "aligned right": {"jc": {"val": "right"}},
        "aligned both": {"jc": {"val": "both"}}, "two lines by a line break": {},
        "lines by wrapping": {}, "a list label": {"numPr": {}},
        "left indent 36 pt, hanging 18 pt": {"ind": {"left": "720", "hanging": "360"}},
        "a left stop at 40 pt before it": [("left", 40, None), *AT_100],
        "a dot leader": [("decimal", 100, "dot")],
        "a stop at 220 pt, past the cell's edge": [("decimal", 220, None)],
        "a table fitted to its content": {}, "in a text box": {},
    }

    def paragraph(self, p):
        """A paragraph's stops in points, its text and the size of its runs."""
        stops = [(t.get(f"{W}val"), int(t.get(f"{W}pos")) / 20, t.get(f"{W}leader"))
                 for t in p.findall(f"{W}pPr/{W}tabs/{W}tab")]
        ((font, size),) = {(None, None) if r.find(f"{W}rPr") is None else b19g_run_font(self, r)
                           for r in p.findall(f"{W}r")}
        self.assertEqual(font, size and "Liberation Sans")
        return stops, b19_value(p), size

    def cells(self):
        """Each case of the tables of two columns: its label, the cell beside it, that cell's
        room for text in points and whether it is in the first column."""
        doc = doc_named(self.NAME)
        self.assertEqual((compat(doc), run_defaults(doc)), (([], 15), ({"Calibri"}, 11)))
        self.assertEqual(doc_part(doc, "word/settings.xml").find(
            f"{W}defaultTabStop").get(f"{W}val"), "720")
        _, children = b19_paragraphs(doc)
        found = []
        for tbl in children[:children.index(self.fitted(children)) - 1]:
            grid = [int(c.get(f"{W}w")) for c in tbl.findall(f"{W}tblGrid/{W}gridCol")]
            for row in tbl.findall(f"{W}tr"):
                self.assertEqual(tbl.find(f"{W}tblPr/{W}tblLayout").get(f"{W}type"), "fixed")
                tcs = row.findall(f"{W}tc")
                self.assertEqual([int(c.find(f"{W}tcPr/{W}tcW").get(f"{W}w")) for c in tcs], grid)
                texts = [b14_text(c) for c in tcs]
                at = texts[0].startswith("Case ")
                rooms = [w / 20 - 10.8 for w in grid]
                self.assertEqual(texts[not at][:9], f"Case {len(found) + 1:02d}: ")
                self.assertLess(carlito_width(texts[not at]) + 5, rooms[not at], texts[not at])
                (p,) = tcs[at].findall(f"{W}p")
                found.append((texts[not at][9:], p, rooms[at], not at))
        return found

    def fitted(self, children):
        (tbl,) = [t for t in children if t.tag == f"{W}tbl"
                  and t.find(f"{W}tblPr/{W}tblLayout") is None]
        return tbl

    def test_tab_characters(self):
        cells = [c for c in self.cells() if not c[0].startswith("no tab")]
        found = []
        for label, p, room, first in cells:
            self.assertLessEqual({e.tag for e in p.find(f"{W}pPr")}, {f"{W}tabs", f"{W}rPr"})
            (((kind, stop, leader),), value, size) = self.paragraph(p)
            self.assertEqual((kind, leader), ("decimal", None))
            found.append((label, round(room, 2), stop, value, size, first))
            # The stop and the next default one are 1 pt or more apart, and where the number
            # starts at either it is clear whether it fits.
            following = 36 * (stop // 36 + 1)
            self.assertGreaterEqual(following - stop, 1)
            wide = carlito_width(value.split("]")[1], size or 11, LIBERATION if size else CARLITO)
            for start in (stop, following, 108):
                self.assertGreater(abs(start + wide - room), 0.4, label)
            if "column" in label:
                self.assertTrue(stop + wide < room < following + wide, label)
        self.assertEqual(found, [
            *((f"stop {d:g} pt before 108", 189.2, 108 - d, self.WIDE, None, True)
              for d in (1, 2, 4, 6, 7, 7.2, 7.5, 8, 10, 12, 18, 24, 35)),
            *((f"room {room:g} pt, stop at {stop} pt, {value}", room, stop, value, 9, True)
              for room in (95, 100.5, 104.2, 107.5, 108.5, 120, 142, 145, 189.2)
              for stop in (65, 64) for value in (self.LONG, self.SHORT)),
            *((f"{column} column, {size} pt, stop at 65 pt, {value}", 104.2, 65, value, size,
               column == "first") for column in ("first", "second")
              for size, value in ((9, self.LONG), (11, self.SHORT))),
            *((f"{value}, stop at 65 pt", 104.2, 65, value, 9, True)
              for value in ("Total" + self.LONG, "1.50[tab]22.75")),
            *((f"stop at {t} twips", 104.2, t / 20, self.LONG, 9, True)
              for t in range(1294, 1307)),
            *((f"stop at {t} twips", 189.2, t / 20, self.WIDE, None, True)
              for t in range(1994, 2007))])
        # On the printer's dots, 600 to the inch, 65 pt rounds up, 64 and 100 pt down, and the
        # stops one twip apart go either way about both.
        up = [{stop: stop * 600 / 72 % 1 > 0.5 for _, _, stop, *_ in cases}
              for cases in (found, found[-26:-13], found[-13:])]
        self.assertEqual((up[0][65], up[0][64], up[0][100]), (True, False, False))
        self.assertEqual([set(those.values()) for those in up[1:]], [{True, False}] * 2)
        # A number at any of the places fits some of the rooms and not others.
        for start in (65, 72, 108):
            end = start + carlito_width("5,582.50", 9, LIBERATION)
            self.assertEqual({room > end for _, room, *_ in found[13:49]}, {True, False})

    def test_no_tab_character(self):
        cells = [(label, p, room) for label, p, room, _ in self.cells()
                 if label.startswith("no tab")]
        _, children = b19_paragraphs(doc_named(self.NAME))
        tbl = self.fitted(children)
        self.assertEqual(tbl.find(f"{W}tblPr/{W}tblW").get(f"{W}type"), "auto")
        self.assertIsNone(tbl.find(f".//{W}tcW"))
        (box,) = children[-3].iter(f"{W}txbxContent")
        for k, (label, p) in enumerate(((children[children.index(tbl) - 1], tbl.find(f".//{W}p")),
                                        (children[-4], box.find(f"{W}p"))), 92):
            self.assertEqual(b19_label(self, label)[0], k)
            cells.append((b14_text(label)[9:], p, 0))
        self.assertEqual([label for label, *_ in cells], [f"no tab, {said}" for said in self.PLAIN])
        for (label, p, room), props in zip(cells, self.PLAIN.values()):
            stops, value, _ = self.paragraph(p)
            self.assertEqual(stops, self.AT_100 if isinstance(props, dict) else props, label)
            self.assertEqual({e.tag[len(W):]: {k[len(W):]: v for k, v in e.attrib.items()}
                              for e in p.find(f"{W}pPr") if e.tag != f"{W}tabs"},
                             props if isinstance(props, dict) else {}, label)
            self.assertNotIn("[tab]", value)
            lines_ = [t for t, _ in b14_lines(p)]
            if label.endswith("wrapping"):
                self.assertGreater(carlito_width(value), 1.5 * room)
                self.assertIn("1,234.50", value)
            else:
                self.assertEqual(lines_, ["1,234.50"] + ["7.5"] * label.endswith("break"), label)
        level = doc_part(doc_named(self.NAME), "word/numbering.xml").find(f".//{W}lvl")
        self.assertEqual(level.find(f"{W}lvlText").get(f"{W}val"), "%1.")

    def test_twins(self):
        b19_twins(self, [self.NAME, *(f"{self.NAME}-{mode}" for mode in (14, 12, 11))],
                  [15, 14, 12, 11])


class HeaderCutFooter(unittest.TestCase):
    """#548: headers that leave the body 8 to 374.5 pt, each section with a footer, most of
    them empty, or none with one; each label read against its section."""

    LABEL = re.compile(r"(A[345]), header (\d+) at ([\d.]+), (?:no footer|(?:empty footer|"
                       r"footer (\d+))(?: at (\d+|35\.4))?), ([\d.]+) left")

    sections = HeaderCutRoom.sections
    lines = HeaderCutRoom.lines

    def cases(self, footer):
        self.doc = doc_named(f"E-header-cut-{'empty' if footer else 'without'}-footer")
        self.parts = dict(rules.parts(self.doc))
        self.body = ElementTree.fromstring(self.parts["word/document.xml"]).find(f"{W}body")
        self.assertEqual(any("footer" in name for name in self.parts), footer)
        found = []
        for n, (label, sect, stories) in enumerate(self.sections(), 1):
            self.assertEqual(int(label[5:7]), n)
            page, count, distance, foot, low, room = self.LABEL.fullmatch(label[9:]).groups()
            self.assertEqual("no footer" in label, not footer)
            size, mar = sect.find(f"{W}pgSz"), sect.find(f"{W}pgMar")
            width, height = int(size.get(f"{W}w")), int(size.get(f"{W}h"))
            self.assertEqual((width, height), tuple(
                round(mm * 1440 / 25.4) for mm in HeaderCutRoom.MM[page]), label)
            self.assertEqual({mar.get(f"{W}{side}") for side in (
                "top", "bottom", "left", "right")}, {"1440"})
            self.assertEqual(sect.find(f"{W}docGrid").attrib, {f"{W}linePitch": "360"})
            b19_one_line(self, label, width / 20 - 144)
            self.assertEqual(set(stories), {"header", "footer"} if footer else {"header"})
            self.assertEqual(self.lines(stories["header"], "header"), int(count))
            tall = 0
            if foot:
                tall = self.lines(stories["footer"], "footer")
                self.assertEqual(tall, int(foot))
            elif footer:
                (empty,) = list(stories["footer"])
                self.assertEqual((b14_text(empty), b19_spacing(empty, "line")), ("", "240"))
            top, bottom = (int(mar.get(f"{W}{kind}")) for kind in ("header", "footer"))
            self.assertEqual((top, bottom), (round(float(distance) * 20),
                                             round(float(low or 35.4) * 20)), label)
            # The body ends at the bottom margin or above the footer.
            self.assertAlmostEqual((height - max(1440, bottom + 240 * tall) - top) / 20
                                   - 12 * int(count), float(room))
            # Word cuts to the whole lines within 0.4 of the page: it would leave out a line of
            # every header here and none of a footer.
            self.assertTrue(tall <= 0.4 * height // 240 < int(count), label)
            found.append((page, int(count), float(distance), float(room), tall, low))
        self.assertEqual(compat(self.doc), ([], 15))
        return found

    def test_sections(self):
        def by_lines(*pages):
            return [(page, first + 2 * k, 35.4, round(most - 24 * k, 1), 0, None)
                    for page, first, most, count in pages for k in range(count)]
        found = self.cases(True)
        alone = by_lines(("A4", 30, 374.5, 15), ("A5", 20, 247.9, 10))
        self.assertEqual(found[:25], alone)
        self.assertIn("38.5 to 374.5 pt on A4 and 31.9 to 247.9 pt on A5", self.doc.purpose)
        # A header two lines lower than the lowest would lose no line to a cut.
        for page in ("A4", "A5"):
            lowest = min(count for of, count, *_ in found if of == page)
            self.assertLessEqual(lowest - 2, 0.4 * HeaderCutRoom.MM[page][1] * 72 / 25.4 / 12)
        # Beside a case with an empty footer at 35.4 pt, the footer's lines or its distance
        # alone differ; the taller footers leave the room of one of those within 1 pt.
        within, taller = found[25:37], found[37:]
        self.assertEqual(within, [
            (*alone[at][:4], tall, low) for at in (11, 4) for tall, low in (
                (1, "35.4"), (2, "35.4"), (3, "35.4"), (0, "0"), (0, "18"), (0, "54"))])
        self.assertEqual([(count, tall, low) for _, count, _, _, tall, low in taller],
                         [(45, 10, "35.4"), (35, 20, "35.4"), (31, 10, "35.4")])
        for (*_, room, _, _), (*_, same, _, _) in zip(taller, (alone[11], alone[11], alone[4])):
            self.assertAlmostEqual(room, same, delta=1)
        found = self.cases(False)
        self.assertEqual([c for c in found if c[3] > 30],
                         by_lines(("A4", 44, 206.5, 8), ("A5", 24, 199.9, 8)))
        self.assertEqual([(page, count, room) for page, count, _, room, *_ in found if room <= 30],
                         [(page, count, room)
                          for page, count in (("A4", 60), ("A3", 89), ("A5", 39))
                          for room in (8, 10, 12, 14, 16, 18, 19, 21, 24, 30)])
        self.assertEqual([page for page, *_ in found], sorted(
            (page for page, *_ in found), key=["A4", "A3", "A5"].index))


def han_text(case, p, hint=None, lang=None):
    """The runs of a paragraph of Chinese text as (text with its tabs, size): SimSun for its
    East Asian text, Times New Roman for the rest, with these w:hint and w:lang."""
    found = []
    for r in p.findall(f"{W}r"):
        r_pr = r.find(f"{W}rPr")
        fonts = {k[len(W):]: v for k, v in r_pr.find(f"{W}rFonts").attrib.items()}
        case.assertEqual(fonts, {"ascii": "Times New Roman", "hAnsi": "Times New Roman",
                                 "eastAsia": "SimSun", **({"hint": hint} if hint else {})})
        written = r_pr.find(f"{W}lang")
        case.assertEqual(None if written is None else written.attrib,
                         {f"{W}eastAsia": lang} if lang else None)
        found.append((b19_value(r).replace("[tab]", "\t"),
                      int(r_pr.find(f"{W}sz").get(f"{W}val")) / 2))
    return found


def han_props(p):
    """The properties of a paragraph by element: its w:val, or its right indent as the width
    of its line in points."""
    return {e.tag[len(W):]: e.get(f"{W}val") if e.tag != f"{W}ind" else
            (rules.TEXT_W - int(e.get(f"{W}right"))) / 20 for e in p.findall(f"{W}pPr/*")}


def han_width(value, size):
    """The width of text, one em a Chinese character or mark, the rest in Times New Roman."""
    latin = "".join(c for c in value if ord(c) < 0x2000)
    return (len(value) - len(latin)) * size + carlito_width(latin, size, LIBERATION_SERIF)


def han_cases(case, doc, count):
    """Each case of a document of Chinese text: its label, of 8 pt and one line, and the
    count paragraphs after it."""
    case.assertEqual(compat(doc), ([], 15))
    _, children = b19_paragraphs(doc)
    case.assertEqual(b14_text(children[-2]), "End of the document.")
    found = []
    for n, (label, *rest) in enumerate(zip(*[iter(children[:-2])] * (count + 1)), 1):
        number, said = b14_text(label).split(": ", 1)
        case.assertEqual(number, f"Case {n:02d}")
        case.assertEqual({s.get(f"{W}val") for s in label.iter(f"{W}sz")}, {"16"})
        case.assertLess(han_width(b14_text(label), 8) + 12, TEXT_PT)
        found.append((said, *rest))
    case.assertEqual(len(children), len(found) * (count + 1) + 2)
    return found


class EastAsianSpacing(unittest.TestCase):
    """#794: eight documents that differ in the East Asian language and font of their defaults
    and in w:themeFontLang alone, one of them with the settings of the Chinese business
    documents; each label read against the mark and the runs."""

    NAMES = {(lang, theme, font): f"E-east-asian-spacing-{lang[:2]}-{theme[:2]}-{font.lower()}"
             for lang in ("zh-CN", "en-US") for theme in ("zh-CN", "en-US")
             for font in ("SimSun", "Calibri")}

    def test_defaults(self):
        self.assertEqual({d.name for d in DOCUMENTS if "asian-spacing" in d.name},
                         {*self.NAMES.values(), "E-east-asian-spacing-zh-zh-simsun-nocompress"})
        rest = []
        for (lang, theme, font), name in self.NAMES.items():
            doc = doc_named(name)
            parts = dict(rules.parts(doc))
            # The three that differ, each written once, and nothing else but what follows.
            for part_name, value in (("styles", f'<w:lang w:val="en-US" w:eastAsia="{lang}"'),
                                     ("styles", f'w:hAnsi="Times New Roman" w:eastAsia="{font}"'),
                                     ("settings", f'<w:themeFontLang w:val="en-US" w:eastAsia="'
                                                  f'{theme}"')):
                key = f"word/{part_name}.xml"
                self.assertEqual(parts[key].count(value.encode()), 1, (name, value))
                parts[key] = parts[key].replace(value.encode(), b"")
            del parts["docProps/core.xml"], parts["word/fontTable.xml"]
            rest.append(parts)
            self.assertIn(f"the East Asian language {lang} and the font {font}, "
                          f"w:themeFontLang has {theme} and ", doc.purpose)
        self.assertEqual([parts == rest[0] for parts in rest], [True] * 8)

    def settings(self, parts):
        """What the comment above HAN_TEXT names, of the parts of a document."""
        settings, styles = (ElementTree.fromstring(parts[f"word/{name}.xml"])
                            for name in ("settings", "styles"))
        defaults = styles.find(f"{W}docDefaults/{W}rPrDefault/{W}rPr")
        return {e.tag[len(W):]: e.attrib for e in (
            settings.find(f"{W}characterSpacingControl"), settings.find(f"{W}themeFontLang"),
            defaults.find(f"{W}lang"), defaults.find(f"{W}rFonts"))}

    def test_the_business_document_and_the_twins(self):
        # The documents whose defaults are all Chinese have the settings of the contract in
        # which Word does both.
        with zipfile.ZipFile(rules.OUT_DIR.parent / "generated" / "contract-zh.docx") as package:
            known = self.settings({name: package.read(name) for name in package.namelist()})
        for name in (self.NAMES["zh-CN", "zh-CN", "SimSun"], "E-east-asian-latin-space",
                     "E-east-asian-hanging", "E-number-formats-chinese"):
            self.assertEqual(self.settings(dict(rules.parts(doc_named(name)))), known, name)
        control = f"{W}characterSpacingControl"
        for name in (*self.NAMES.values(), "E-east-asian-latin-space", "E-east-asian-hanging"):
            doc = doc_named(name)
            self.assertEqual(doc_part(doc, "word/settings.xml").find(control).get(f"{W}val"),
                             "compressPunctuation", name)
            self.assertIn("w:characterSpacingControl is compressPunctuation", doc.purpose)
        for name in (self.NAMES["zh-CN", "zh-CN", "SimSun"], "E-east-asian-hanging"):
            doc, twin = doc_named(name), doc_named(f"{name}-nocompress")
            parts, others = dict(rules.parts(doc)), dict(rules.parts(twin))
            for of in (parts, others):
                del of["docProps/core.xml"]
            self.assertNotEqual(parts, others)
            old, new = "compressPunctuation", "doNotCompress"
            self.assertEqual(parts["word/settings.xml"].count(old.encode()), 1)
            parts["word/settings.xml"] = parts["word/settings.xml"].replace(old.encode(),
                                                                            new.encode())
            self.assertEqual(parts, others)
            self.assertEqual(doc.purpose.replace(old, new), twin.purpose)

    def test_cases(self):
        found = []
        for label, date, comma in han_cases(self, doc_named(self.NAMES["zh-CN", "zh-CN",
                                                                       "SimSun"]), 2):
            mark, lang, runs = re.fullmatch(
                r"w:lang of the mark (none|zh-CN|en-US), of the runs (none|zh-CN|en-US), "
                r"(one run|digits in runs of their own)", label).groups()
            for p in (date, comma):
                written = p.find(f"{W}pPr/{W}rPr/{W}lang")
                self.assertEqual("none" if written is None else written.get(f"{W}eastAsia"), mark)
            pieces = han_text(self, date, lang=None if lang == "none" else lang)
            self.assertEqual({size for _, size in pieces}, {12})
            pieces = [value for value, _ in pieces]
            self.assertEqual("".join(pieces), "日期2026年3月12日止")
            self.assertEqual(pieces, ["".join(pieces)] if runs == "one run" else
                             re.findall(r"\d+|\D+", "".join(pieces)))
            self.assertLessEqual(set(han_props(date)), {"rPr"})
            # The comma is the 21st character and has half the room it takes.
            ((value, size),) = han_text(self, comma, lang=None if lang == "none" else lang)
            self.assertEqual((size, value.index("，"), value.count("，"), len(value)),
                             (12, 20, 1, 27))
            props = han_props(comma)
            self.assertEqual((props["jc"], props["ind"]), ("both", 20.5 * 12))
            found.append((mark, lang, runs))
        langs = ("none", "zh-CN", "en-US")
        self.assertEqual(found, [(mark, lang, runs) for mark in langs for lang in langs
                                 for runs in ("one run", "digits in runs of their own")])


class EastAsianLatinSpace(unittest.TestCase):
    """#794: other text between Chinese characters; each label read against its paragraph."""

    SIGNS = ["7", "x", "Ω", "Я", "é", "%", "(", ")", "-", ".", ",", "/", "$", "+", "“", "，",
             "2026", "A4", "3%", "(7)", "-7", "7."]
    SCRIPTS = {"Hiragana": "HIRAGANA", "Katakana": "KATAKANA", "Hangul": "HANGUL",
               "Bopomofo": "BOPOMOFO", "full-width digits": "FULLWIDTH DIGIT",
               "a circled digit": "CIRCLED DIGIT"}

    def expected(self, sign, said, runs, props):
        """The runs and properties of a case about a sign, told by its label's words; the two
        cases about a line's end and the justified ones are checked here, against runs."""
        around = [(f"中文{sign}中文{sign}中文", 12)]
        if match := re.fullmatch(r" between Chinese characters, (12|16) pt", said):
            return [(around[0][0], int(match[1]))], {}
        if match := re.fullmatch(r", w:(autoSpaceD[EN]) 0", said):
            return around, {match[1]: "0"}
        if match := re.fullmatch(r" of (\d+) pt between characters of (\d+) pt", said):
            inner, outer = int(match[1]), int(match[2])
            self.assertEqual({inner, outer}, {12, 24})
            return [("中文", outer), (sign, inner), ("中文", outer)], {}
        ((value, _),), line = runs, props.get("ind")
        if said == " after every two characters of a justified line":
            self.assertRegex(value, rf"^([\u4e00-\u9fff]{{2}}{sign}){{12}}$")
            # Two lines, with a space of a quarter em or without; four signs or more in the
            # justified one.
            self.assertGreater(han_width(value, 12), line + 12)
            self.assertLess(4 * (24 + 2 * 3 + han_width(sign, 12)), line)
            return runs, {"jc": "both", "ind": line}
        if match := re.fullmatch(r" after ten characters, at the (line's end|next line's start)",
                                 said):
            self.assertRegex(value, rf"^[\u4e00-\u9fff]{{10}}{sign}[\u4e00-\u9fff]{{9}}$")
            ends = 10 * 12 + han_width(sign, 12)
            if match[1] == "line's end":
                # The sign fits with a space of a quarter em, the character after it does not.
                self.assertTrue(ends + 3 < line < ends + 12 - 0.8, value)
            else:
                self.assertTrue(10 * 12 + 0.8 < line < ends - 0.8, value)
            return runs, {"ind": line}
        return [({" with a space typed on both sides": f"中文 {sign} 中文 {sign} 中文",
                  " first in its paragraph and last": f"{sign}中文{sign}",
                  " after a tab and before one": f"中文\t{sign}中文{sign}\t中文"}[said], 12)], {}

    def test_cases(self):
        found = []
        for label, p in han_cases(self, doc_named("E-east-asian-latin-space"), 1):
            runs, props = han_text(self, p), han_props(p)
            if script := re.fullmatch(r"(.+) beside 7 and x", label):
                ((value, size),) = runs
                sample = re.fullmatch(r"(..)7\1x\1", value)[1]
                self.assertEqual({unicodedata.name(c).startswith(self.SCRIPTS[script[1]])
                                  for c in sample}, {True}, label)
                self.assertEqual((size, props), (12, {}))
                found.append(script[1])
                continue
            sign, said = re.fullmatch(r"\[([^\]]+)\](.+)", label).groups()
            self.assertEqual((runs, props), self.expected(sign, said, runs, props), label)
            found.append((sign, said))
        self.assertEqual(found, [
            *((sign, f" between Chinese characters, {size} pt") for size in (12, 16)
              for sign in self.SIGNS),
            *((sign, f", w:{name} 0") for name in ("autoSpaceDE", "autoSpaceDN") for sign in "7x"),
            *((sign * (4 if said.endswith("start") else 1), said) for sign in "7x" for said in (
                " with a space typed on both sides", " of 24 pt between characters of 12 pt",
                " of 12 pt between characters of 24 pt", " first in its paragraph and last",
                " after a tab and before one", " after ten characters, at the line's end",
                " after ten characters, at the next line's start",
                " after every two characters of a justified line")),
            *self.SCRIPTS])


class EastAsianHanging(unittest.TestCase):
    """#794: marks at the end of a line of Chinese text; each label read against its paragraph
    and the room its line leaves after 20 characters."""

    MARKS = "，。、；：！？）」』】》”’％%,.)]"

    def places(self, room, wide):
        """Where the left edge of the mark after the 20 characters of a justified line stands,
        from their natural end, or None where the mark goes to the next line: the mark hangs
        whole, is set half as wide, or hangs with the characters not spread."""
        if room < -0.1:
            return None, None, None
        return room, room - wide / 2 if room > wide / 2 - 0.1 else None, max(room - wide, 0)

    def test_hanging_is_told_from_narrower(self):
        rooms = {}
        for label, p in han_cases(self, doc_named("E-east-asian-hanging"), 1):
            if match := re.match(r"\[(.)\] after 20 .+ both$", label):
                ((_, size),) = han_text(self, p, hint="eastAsia")
                rooms.setdefault((match[1], size), []).append(han_props(p)["ind"] - 20 * size)
        self.assertEqual(len(rooms), 21)
        for (mark, size), those in rooms.items():
            places = [self.places(room, han_width(mark, size)) for room in those]
            for a, b in ((0, 1), (1, 2), (0, 2)):
                self.assertTrue(any(
                    (one is None) != (two is None) or one is not None and abs(one - two) > 1
                    for one, two in ((found[a], found[b]) for found in places)), (mark, a, b))

    def test_cases(self):
        found = []
        for label, p in han_cases(self, doc_named("E-east-asian-hanging"), 1):
            marks, said, jc = re.fullmatch(r"\[(..?)\] (.+), (left|both)", label).groups()
            last = said == "last in its paragraph"
            ((value, size),) = han_text(self, p, hint=None if last else "eastAsia")
            props = han_props(p)
            self.assertEqual(props.pop("jc"), jc)
            # 20 characters, the marks, and enough after them for a second line.
            self.assertRegex(value, r"^[\u4e00-\u9fff]{20}" + re.escape(marks)
                             + ("$" if last else r"[\u4e00-\u9fff]{6}$"))
            room, wide = props.pop("ind") - 20 * size, han_width(marks[0], size)
            share, points = 0.5, 12
            if match := re.fullmatch(r"after 20 characters, room for (half|none) of it", said):
                share = {"half": 0.5, "none": 0}[match[1]]
            elif match := re.fullmatch(r"after 20 characters, room for (\S+) em of it, (\d+) pt",
                                       said):
                share, points = float(match[1]), int(match[2])
            elif match := re.fullmatch(r"with w:(overflowPunct|kinsoku) 0", said):
                self.assertEqual(props.pop(match[1]), "0")
            elif said == "with room for one and a half":
                share = 1.5
            else:
                self.assertIn(said, ("with room for half of the first", "last in its paragraph"))
            self.assertEqual((size, props), (points, {}), label)
            self.assertAlmostEqual(room, share * wide, delta=0.03, msg=label)
            # A line that has no room for the mark lacks 1 pt or more.
            self.assertTrue(share >= 1 or wide - room >= 1, label)
            found.append((marks, said, jc))
        self.assertEqual({unicodedata.category(mark) for mark in self.MARKS}, {"Po", "Pe", "Pf"})
        self.assertEqual(len(set(self.MARKS)), 20)
        sides = ("left", "both")
        self.assertEqual(found, [
            *((mark, f"after 20 characters, room for {share} of it", jc) for jc in sides
              for share in ("half", "none") for mark in self.MARKS),
            *(("，", f"after 20 characters, room for {room} em of it, {size} pt", jc)
              for jc in sides for size in (12, 16)
              for room in ("-0.5", "-0.1", "0.1", "0.25", "0.4", "0.6", "0.75", "0.9", "1")),
            *((marks, said, jc) for jc in sides for marks, said in (
                ("，", "with w:overflowPunct 0"), ("，", "with w:kinsoku 0"),
                ("）。", "with room for half of the first"), ("）。", "with room for one and a half"),
                ("。”", "with room for half of the first"), ("，", "last in its paragraph")))])


class NumberFormatsChinese(unittest.TestCase):
    """#794: Chinese counting in list labels, page numbers and footnotes; each line's number
    counted again from the numbering part and its section."""

    FORMATS = ("chineseCounting", "chineseCountingThousand", "chineseLegalSimplified")
    NUMBERS = [0, 9, 10, 11, 12, 19, 20, 21, 30, 99, 100, 101, 105, 110, 111, 119, 120, 1000, 1001,
               1010, 1100, 1101, 1110, 9999, 10000, 10005, 10010, 10100, 11005, 11111, 20000,
               99999, 100000, 100005, 120000, 999999, 1000000]

    def lists(self, name):
        """The list items as (format, number), counted as their w:num does, and the rest."""
        doc = doc_named(name)
        self.assertEqual(compat(doc), ([], 15))
        numbering = doc_part(doc, "word/numbering.xml")
        levels = {a.get(f"{W}abstractNumId"): a.find(f"{W}lvl")
                  for a in numbering.findall(f"{W}abstractNum")}
        nums = {}
        for num in numbering.findall(f"{W}num"):
            lvl = levels[num.find(f"{W}abstractNumId").get(f"{W}val")]
            self.assertEqual([lvl.find(f"{W}{tag}").get(f"{W}val") for tag in ("suff", "lvlText")],
                             ["space", "[%1]"])
            start = num.find(f"{W}lvlOverride/{W}startOverride").get(f"{W}val")
            nums[num.get(f"{W}numId")] = [lvl.find(f"{W}numFmt").get(f"{W}val"), int(start)]
        found, rest = [], []
        for p in b19_paragraphs(doc)[1][:-1]:
            if (num_id := p.find(f"{W}pPr/{W}numPr/{W}numId")) is None:
                rest.append(p)
                continue
            fmt, number = nums[num_id.get(f"{W}val")]
            nums[num_id.get(f"{W}val")][1] += 1
            self.assertEqual(b14_text(p), f"{fmt} {number}")
            found.append((fmt, number))
        self.assertEqual([b14_text(p) for p in rest[:3]], [f"Lists in {f}" for f in self.FORMATS])
        return doc, found, rest[3:]

    def test_lists(self):
        _, found, _ = self.lists("E-number-formats-chinese")
        self.assertEqual(found, [(fmt, n) for fmt in self.FORMATS for n in self.NUMBERS])
        _, found, rest = self.lists("E-number-formats-chinese-large")
        self.assertEqual(found, [(fmt, n) for fmt in self.FORMATS
                                 for n in (217483647, 217483648, 2 ** 31 - 1)])
        self.assertEqual([b14_text(p) for p in rest], ["End of the document."])

    def test_pages(self):
        doc, _, (first, *pages, last) = self.lists("E-number-formats-chinese")
        self.assertIsNotNone(first.find(f"{W}pPr/{W}sectPr"))
        self.assertEqual(b14_text(last), "End of the document.")
        ids = [n.get(f"{W}id") for n in doc_part(doc, "word/footnotes.xml")
               if n.get(f"{W}type") is None]
        found = []
        for p in pages:
            noted, value, fmt = re.fullmatch(
                r"Page number( and footnote)? (\d+) in (\w+): \[1\](?(1), reference)",
                b14_text(p)).groups()
            self.assertEqual([f.get(f"{W}instr") for f in p.iter(f"{W}fldSimple")], [" PAGE "])
            self.assertEqual([r.get(f"{W}id") for r in p.iter(f"{W}footnoteReference")],
                             [ids.pop(0)] if noted else [])
            # The largest number a note may have in Word ([MS-OI29500], §17.11.20).
            self.assertEqual(noted is not None, int(value) <= 65535)
            sect = p.find(f"{W}pPr/{W}sectPr")
            if sect is None:
                self.assertIs(p, pages[-1])
                sect = b19_paragraphs(doc)[0].find(f"{W}sectPr")
            self.assertIsNone(sect.find(f"{W}type"))
            self.assertEqual(sect.find(f"{W}pgNumType").attrib,
                             {f"{W}fmt": fmt, f"{W}start": value})
            self.assertEqual([(e.tag[len(W):], e.get(f"{W}val"))
                              for e in sect.findall(f"{W}footnotePr/*")],
                             [("numFmt", fmt), ("numStart", value),
                              ("numRestart", "eachSect")] if noted else [])
            # One line, with numerals of five characters, the reference's in superscript.
            self.assertLess(han_width(b14_text(p), 11) + 5 * (11 + 8) + 12, TEXT_PT)
            found.append((fmt, int(value)))
        self.assertEqual(ids, [])
        self.assertEqual(found, [(fmt, value) for fmt in self.FORMATS for value in (
            0, 10, 11, 20, 105, 110, 1010, 10000, 100000, 1000000)])


class MissingFontsByTheme(unittest.TestCase):
    """#906: the same missing fonts under five choices of theme and default font; each label
    read against its sample's font and that font's entry."""

    # The theme's major and minor font and the default font.
    THEMES = {"bare": (None, None, "Calibri"), "bare-georgia": (None, None, "Georgia"),
              "theme": ("Calibri", "Cambria", "Calibri"),
              "theme-arial": ("Calibri", "Cambria", "Arial"),
              "theme-georgia": ("Georgia", "Verdana", "Calibri")}
    CASES = [("Absent Face A", "w:family auto, w:pitch default, no w:sig"),
             ("Helvetica Neue", "the same entry"), ("Noto Sans Symbols", "the same entry"),
             ("Absent Face B", "the same entry with w:sig"),
             ("Absent Face C", "w:family swiss, w:pitch variable"),
             ("Absent Face D", "w:family roman, w:pitch variable"),
             ("Absent Face E", "no entry in the font table"),
             ("Noto Sans Display", "no entry in the font table"),
             ("Absent Face F", 'w:altName "Calibri", w:family auto, w:pitch default')]
    # The cases of a symbol font's names, after those nine, in two of the documents.
    DINGBATS = {"bare": "no entry in the font table",
                "bare-georgia": "w:charset 00, the entry of case 04"}
    ORDER, PANOSE = MissingFonts.ORDER, MissingFonts.PANOSE
    expected = MissingFonts.expected

    def test_documents(self):
        for which, (major, minor, default) in self.THEMES.items():
            doc = doc_named(f"E-missing-fonts-{which}")
            self.assertEqual(run_defaults(doc), ({default}, 11))
            parts = dict(rules.parts(doc))
            self.assertEqual("word/theme/theme1.xml" in parts, major is not None)
            if major:
                fonts = doc_part(doc, "word/theme/theme1.xml").find(f".//{DML}fontScheme")
                self.assertEqual([fonts.find(f"{DML}{kind}Font/{DML}latin").get("typeface")
                                  for kind in ("major", "minor")], [major, minor])
            self.assertIn((f"a theme of {major} and {minor}" if major else "no theme part")
                          + f" and {default} as the default font", doc.purpose)
            b19_twins(self, [doc.name, f"{doc.name}-14"], [15, 14])
        # The default font, the theme's two and a font that is always the same give the five
        # documents different answers.
        answers = [*zip(*self.THEMES.values()), ("Calibri",) * 5, ("Times New Roman",) * 5]
        self.assertEqual(len(set(answers)), 5)

    def test_cases(self):
        docs = [doc_named(f"E-missing-fonts-{which}") for which in self.THEMES]
        bodies = [[ElementTree.tostring(e) for e in b19_paragraphs(doc)[1]] for doc in docs]
        _, children = b19_paragraphs(docs[0])
        for which, those in zip(self.THEMES, bodies):
            self.assertEqual(those[:18] + those[-2:], bodies[0][:18] + bodies[0][-2:])
            self.assertEqual(len(those), 2 * len(self.CASES) + 2 + 6 * (which in self.DINGBATS))
        for n, (name, said) in enumerate(self.CASES, 1):
            label, sample = children[2 * n - 2:2 * n]
            self.assertEqual(b19_label(self, label), (n, f'"{name}", {said}'))
            # One line with a fifth to spare, since Georgia is wider than Calibri.
            b19_one_line(self, b14_text(label), TEXT_PT / 1.2)
            (r,) = sample.findall(f"{W}r")
            self.assertEqual(b19g_run_font(self, r), (name, None))
            self.assertEqual(b14_text(r), rules.MISSING_SAMPLE)
            said = said.replace("the same entry", "w:family auto, w:pitch default" + (
                "" if said.endswith("w:sig") else ", no w:sig")).removesuffix(" with w:sig")
            entry = self.expected(re.sub(r'^(w:altName "\w+"), (.+)', r"\2, \1", said))
            for doc in docs:
                self.assertEqual(b19g_font_table(doc).get(name), entry, (doc.name, name))

    def test_dingbats(self):
        names = ["ZapfDingbats", "Zapf Dingbats", "ITC Zapf Dingbats"]
        for which, said in self.DINGBATS.items():
            doc = doc_named(f"E-missing-fonts-{which}")
            _, children = b19_paragraphs(doc)
            for n, (name, label, sample) in enumerate(zip(names, children[18::2],
                                                          children[19::2]), 10):
                self.assertEqual(b19_label(self, label), (n, f'"{name}", {said}'))
                b19_one_line(self, b14_text(label), TEXT_PT / 1.2)
                (r,) = sample.findall(f"{W}r")
                self.assertEqual((b19g_run_font(self, r), b14_text(r)),
                                 ((name, None), rules.MISSING_SAMPLE))
                table = b19g_font_table(doc)
                self.assertEqual(table.get(name),
                                 table["Absent Face B"] if "case 04" in said else None)
            # An entry that names no symbol font: neither its character set nor its code pages.
            (entry,) = [e for e in doc_part(doc, "word/fontTable.xml")
                        if e.get(f"{W}name") == "Absent Face B"]
            self.assertEqual(entry.find(f"{W}charset").get(f"{W}val"), "00")
            self.assertEqual(int(entry.find(f"{W}sig").get(f"{W}csb0"), 16) >> 31, 0)


class JustifySoftHyphen(unittest.TestCase):
    """#914: justified lines that end at a word with a soft hyphen or a hyphen; each label read
    against its paragraph, the widths reckoned with Liberation Sans."""

    LABEL = re.compile(r"(5|25) spaces, a (soft hyphen|hyphen) in (\w+)-(\w+), its first part "
                       r"ends (-?[\d.]+) pt past the line's end")

    def test_cases(self):
        doc = doc_named("E-justify-soft-hyphen")
        self.assertEqual(compat(doc), ([], 15))
        settings = {e.tag for e in doc_part(doc, "word/settings.xml")}
        self.assertFalse(settings & {f"{W}autoHyphenation", f"{W}hyphenationZone"})
        _, children = b19_paragraphs(doc)
        self.assertEqual(b14_text(children[-2]), "End of the document.")
        wide = lambda value: carlito_width(value, 11, LIBERATION)
        found = []
        for n, (label, p) in enumerate(zip(children[:-2:2], children[1:-2:2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            self.assertLess(carlito_width(b14_text(label), 8) + 12, TEXT_PT)
            count, kind, part_, rest, past = self.LABEL.fullmatch(said).groups()
            count = int(count)
            self.assertEqual({b19g_run_font(self, r) for r in p.findall(f"{W}r")},
                             {("Liberation Sans", 11)})
            pieces = [(e.text or "") if e.tag == f"{W}t" else "\u00ad" for e in p.iter()
                      if e.tag in (f"{W}t", f"{W}softHyphen")]
            word = [part_, "\u00ad", rest] if kind == "soft hyphen" else [f"{part_}-{rest}"]
            self.assertEqual(pieces, ["on " * count, *word, " on" * 8])
            props = han_props(p)
            line = props.pop("ind")
            self.assertEqual(props, {"jc": "both"})
            before = wide("on " * count)
            self.assertAlmostEqual(before + wide(part_ + "-") - line, float(past), delta=0.03)
            # The whole word is far past the line's end.
            self.assertGreater(before + wide(part_ + rest) - line, 8)
            # Without the part the spaces would widen by more than half only with 5 of them,
            # and the room would reach the hyphenation zone, 18 pt, only without "min-", as
            # long as that ends no further past the line's end.
            room = line - before + wide(" ")
            self.assertEqual(room / (count - 1) > 0.5 * wide(" "), count == 5, said)
            self.assertEqual(room > 18, part_ == "min" and float(past) < 6.4, said)
            self.assertGreater(abs(room - 18), 0.2)
            found.append((kind, count, f"{part_}-{rest}", float(past)))
        pasts = (-0.4, 0.2, 0.6, 1, 1.4, 1.8, 2.2, 2.6, 3, 3.6)
        far = {"fil-tration": (4.4, 4.8, 5.2, 5.6), "min-ing": (5, 6.2, 6.7, 8.2, 8.6)}
        self.assertEqual(found, [
            (kind, count, word, past)
            for kind, those in (("soft hyphen", pasts), ("hyphen", (0.2, 1.8, 3.6)))
            for count in (5, 25) for word in far
            for past in (*those, *(far[word] if count == 25 else ()))])
        # With 25 spaces the pasts lie close on both sides of what #914's rule for a word gives
        # for the part, W * S / (2 R + S), and of where the room without "min-", with the space
        # before it or without, falls below the zone.
        space = wide(" ")
        for word, past_ends in far.items():
            part = wide(word.split("-")[0] + "-")
            limits = [(part + space) * 25 / (2 * 24 + 25)]
            limits += [part + space - 18, part - 18] if word == "min-ing" else []
            for limit in limits:
                near = [past for past in (*pasts, *past_ends) if abs(past - limit) < 0.4]
                self.assertTrue(near and min(near) < limit < max(near), (word, limit))


class TablesJoinedBands(ColumnsAndFloats, unittest.TestCase):
    """#758: three joined tables, column bands and bands of two rows; each label read against
    its tables, and the readings of the bands told apart."""

    NAME = "E-tables-joined-bands"
    facts = TablesJoinedFormats.facts
    CASES = {
        "three tables of 4 rows in style Joined": [("Joined", 4, 3)] * 3,
        "three tables, the second of one row": [("Joined", 4, 3), ("Joined", 1, 3),
                                                ("Joined", 4, 3)],
        "three tables, the second in style Columns": [("Joined", 4, 3), ("Columns", 4, 3),
                                                      ("Joined", 4, 3)],
        "three tables, the last row of the joined table in one of a single row":
            [("Joined", 4, 3), ("Joined", 4, 3), ("Joined", 1, 3)],
        "one table of 5 columns in style Columns (to compare)": [("Columns", 3, 5)],
        "two tables in style Columns, of 5 and of 4 columns": [("Columns", 3, 5),
                                                               ("Columns", 3, 4)],
        "two tables in style Pairs, row bands of two rows, of 4 and 6 rows": [("Pairs", 4, 3),
                                                                              ("Pairs", 6, 3)],
        "two tables in style Pairs, of 5 and 6 rows": [("Pairs", 5, 3), ("Pairs", 6, 3)],
        "two tables in style Pairs, the first one's w:tblLook with every condition off":
            [("Pairs", 5, 3), ("Pairs", 6, 3)],
    }

    def test_cases(self):
        self.check_defaults(self.NAME)
        cases = self.check_labels_and_pages(self.NAME, list(self.CASES), (3, 5, 8))
        used, pages = 0, []
        for n, ((label, p, blocks), tables) in enumerate(zip(cases, self.CASES.values()), 1):
            *found, last = blocks
            self.assertEqual((last.tag, b14_text(last)), (f"{W}p", ""))
            self.assertEqual([self.facts(t) for t in found], [
                (style, "off" if label.endswith("off") and k == 0 else "on", rows, cols, [], 9000)
                for k, (style, rows, cols) in enumerate(tables)])
            for k, (tbl, (_, rows, cols)) in enumerate(zip(found, tables), 1):
                self.assertEqual([[b14_text(c) for c in r.findall(f"{W}tc")]
                                  for r in tbl.findall(f"{W}tr")],
                                 [[f"C{n:02d} t{k} r{r}c{c}" for c in range(1, cols + 1)]
                                  for r in range(1, rows + 1)])
            # Every page holds its cases whole: rows of 20 pt and their borders of 0.5 pt.
            if p.find(f"{W}pPr/{W}pageBreakBefore") is not None:
                used = 0
            used += 40 + 0.5 + 20.5 * sum(rows for _, rows, _ in tables)
            pages.append(used)
        self.assertLess(max(pages), 697.9)

    def test_styles(self):
        styles = {s.get(f"{W}styleId"): s for s in
                  self.xml(self.NAME, "word/styles.xml").iter(f"{W}style")}
        ends, fills = ["firstRow", "lastRow", "firstCol", "lastCol"], {}
        for name, bands, kinds in (("Joined", ["1", None], ["band1Horz", "band2Horz"]),
                                   ("Pairs", ["2", None], ["band1Horz", "band2Horz"]),
                                   ("Columns", [None, "1"], ["band1Vert", "band2Vert"])):
            sizes = [styles[name].find(f"{W}tblPr/{W}tblStyle{side}BandSize")
                     for side in ("Row", "Col")]
            self.assertEqual([None if s is None else s.get(f"{W}val") for s in sizes], bands)
            conditions = styles[name].findall(f"{W}tblStylePr")
            self.assertEqual([c.get(f"{W}type") for c in conditions], ends + kinds)
            for c in conditions:
                fill = c.find(f"{W}tcPr/{W}shd").get(f"{W}fill")
                self.assertEqual(fills.setdefault(c.get(f"{W}type"), fill), fill)
        # Eight formats, whose greys a raster tells apart from each other and from white.
        levels = sorted(int(fill[:2], 16) for fill in fills.values())
        self.assertEqual(len(levels), 8)
        self.assertGreaterEqual(min(b - a for a, b in zip(levels, levels[1:] + [255])), 8)

    def bands(self, tables, size, reading):
        """The format of each row but the first and the last of the joined table: its band, 0 or
        1, counted on through the tables, from each table's first row, or, as if each table
        stood alone, from its second row on."""
        rows = [(k, r, count) for k, count in enumerate(tables) for r in range(count)]
        found = []
        for at, (k, r, count) in list(enumerate(rows))[1:-1]:
            if reading == "on":
                found.append((at - 1) // size % 2)
            elif reading == "alone":
                found.append({0: "first", count - 1: "last"}.get(r, (r - 1) // size % 2))
            else:
                found.append((r - (k == 0)) // size % 2)
        return found

    def test_the_bands_tell_the_readings_apart(self):
        for style, size in (("Joined", 1), ("Pairs", 2)):
            groups = [[rows for _, rows, _ in tables] for tables in self.CASES.values()
                      if {name for name, *_ in tables} == {style}]
            for one, other in (("on", "alone"), ("on", "again"), ("alone", "again")):
                self.assertTrue(any(
                    a != b for rows in groups for a, b in zip(
                        self.bands(rows, size, one), self.bands(rows, size, other))
                    if {a, b} <= {0, 1}), (style, one, other))


class BreakClearObjects(ColumnsAndFloats, unittest.TestCase):
    """#624: breaks that clear beside pictures of other wrappings and distances; each label
    read against its picture and breaks."""

    NAME = "E-break-clear-objects"
    # The label, the picture's wrapping, the distance below it, the share of its height its
    # polygon has, and the breaks after line 1.
    CASES = [
        ("left picture, square, distB 14 pt; clear all", "wrapSquare", 14, None, ["all"]),
        ("left picture, tight, its polygon the whole picture; clear all", "wrapTight", 0, 1,
         ["all"]),
        ("left picture, tight, its polygon the upper half; clear all", "wrapTight", 0, 0.5,
         ["all"]),
        ("left picture, through, its polygon the upper half; clear all", "wrapThrough", 0, 0.5,
         ["all"]),
        ("left picture, top and bottom, distB 14 pt; clear all (a control: line 1 is below it)",
         "wrapTopAndBottom", 14, None, ["all"]),
        ("left picture of the paragraph before, square; clear left", "wrapSquare", 0, None,
         ["left"]),
        ("no object on the line's height; clear all", None, 0, None, ["all"]),
        ("two breaks in a row beside a left picture; clear left, then all", "wrapSquare", 0, None,
         ["left", "all"]),
        ("in a table cell, a square picture in the cell; clear all", "wrapSquare", 0, None,
         ["all"]),
    ]

    def test_cases(self):
        self.check_defaults(self.NAME)
        self.check_defaults(f"{self.NAME}-14", 14)
        self.check_twins(self.NAME)
        cases = self.check_labels_and_pages(self.NAME, [c[0] for c in self.CASES], (3, 5, 7, 9))
        heights = []
        for n, ((_, label, blocks), (_, wrap, below, share, kinds)) in enumerate(
                zip(cases, self.CASES), 1):
            paragraphs = [p for b in blocks for p in b.iter(f"{W}p")]
            self.assertEqual([b.tag == f"{W}tbl" for b in blocks],
                             {9: [True, False], 6: [False, False]}.get(n, [False]))
            broken = paragraphs[1 if n == 6 else 0]
            self.assertEqual([self.texts(p) for p in paragraphs if p is not broken],
                             {9: [["beside"], [""]], 6: [["C06 the anchor paragraph"]]}.get(n, []))
            self.assertEqual(self.texts(broken), [f"C{n:02d} line 1", *[""] * (len(kinds) - 1),
                                                  *(f"C{n:02d} line {k}" for k in range(2, 9))])
            self.assertEqual([b.attrib for b in broken.iter(f"{W}br")], [
                *({f"{W}type": "textWrapping", f"{W}clear": kind} for kind in kinds), *[{}] * 6])
            anchors = [a for p in paragraphs[:1] for a in p.iter(f"{WP}anchor")]
            self.assertEqual(anchors, [a for b in blocks for a in b.iter(f"{WP}anchor")])
            self.assertEqual(len(anchors), wrap is not None)
            for anchor in anchors:
                facts = b14_anchor(anchor)
                self.assertEqual((facts["across"], facts["down"], facts["size"], facts["wrap"]),
                                 (("column", 0.0), ("paragraph", 0.0), (100, 90), wrap))
                self.assertEqual([int(anchor.get(f"dist{s}")) / EMU_PT for s in "TBLR"],
                                 [0, below, 9, 9])
                polygon = [(int(e.get("x")), int(e.get("y")))
                           for e in anchor.findall(f"{WP}{wrap}/{WP}wrapPolygon/*")]
                bottom = share and int(21600 * share)
                self.assertEqual((set(polygon), polygon[:1]), (set(), []) if share is None else (
                    {(x, y) for x in (0, 21600) for y in (0, bottom)}, polygon[-1:]))
                # Where line 2 may start: no clearing, the frame's bottom, the distance's or
                # the polygon's, each 10 pt or more from the others; in the control no line
                # stands beside the picture.
                starts = sorted({20, 90, 90 + below, 90 * (share or 1)})
                self.assertGreaterEqual(min(b - a for a, b in zip(starts, starts[1:])), 10)
                self.assertEqual("control" in b14_text(label), wrap == "wrapTopAndBottom")
            # More than any reading takes: every line below the picture and its distance.
            heights.append(20 + 20 * sum(len(self.texts(p)) for p in paragraphs)
                           + (90 + below) * len(anchors))
        for first, second in zip(heights[::2], heights[1::2] + [0]):
            self.assertLess(first + second, 697.9)


class PictureTurnedAngles(unittest.TestCase):
    """#788: a picture in line turned by 24 angles; each label read against its a:xfrm."""

    ANGLES = [1, 30, 40, 44, 44.9, 45, 45.1, 46, 50, 60, 89, 91, 134, 135, 136, 150, 224, 225,
              226, 314, 315, 316, -45, -46]

    def test_cases(self):
        doc = doc_named("E-picture-turned-angles")
        self.assertEqual((compat(doc), run_defaults(doc)), (([], 15), ({"Calibri"}, 11)))
        body, _ = b19_paragraphs(doc)
        *cases, (_, end) = b14_pages(body)
        self.assertEqual(b14_text(end), "End of the document.")
        found, used = [], {}
        line = carlito_line_height(11)
        for n, ((page, label), (same, p)) in enumerate(zip(cases[::2], cases[1::2]), 1):
            number, said = b19_label(self, label)
            self.assertEqual((number, same), (n, page))
            self.assertIsNotNone(label.find(f"{W}pPr/{W}keepNext"))
            angle = float(re.fullmatch(r"in line, 72 x 36 pt, turned by (\S+) degrees", said)[1])
            self.assertIsNone(p.find(f"{W}pPr"))
            self.assertEqual([e.text or "picture" for e in p.iter()
                              if e.tag in (f"{W}t", f"{WP}inline")], ["Before ", "picture",
                                                                      " after"])
            (inline,) = p.iter(f"{WP}inline")
            xfrm = inline.find(f".//{PIC}spPr/{DML}xfrm")
            self.assertEqual(xfrm.attrib, {"rot": f"{angle * 60000:.0f}"})
            size = {"cx": str(72 * EMU_PT), "cy": str(36 * EMU_PT)}
            self.assertEqual([inline.find(f"{WP}extent").attrib, xfrm.find(f"{DML}ext").attrib],
                             [size, size])
            self.assertEqual(set(inline.find(f"{WP}effectExtent").attrib.values()), {"0"})
            # The tallest line under any reading: the bounding box of the turned picture.
            turn = math.radians(angle)
            used[page] = used.get(page, 0) + 2 * line + max(
                72, 72 * abs(math.sin(turn)) + 36 * abs(math.cos(turn)))
            found.append(angle)
        self.assertEqual(found, self.ANGLES)
        self.assertEqual(list(used), [1, 2, 3, 4])
        self.assertLess(max(used.values()), 697.9 - line)
        # At every angle where the frame may change, and 1 degree or less on both sides of it.
        for edge in (45, 135, 225, 315):
            self.assertLessEqual({edge - 1, edge, edge + 1}, set(found))
        self.assertEqual([angle % 360 for angle in found[-2:]], [315, 314])


class CellKeepNext(unittest.TestCase):
    """#919: rows with paragraphs kept with the next one at a page's end; each label read
    against its filler and cells, and where the readings of w:keepNext cut the row."""

    NAME = "E-cell-keep-next"
    LABEL = re.compile(r"(.+) lines, w:keepNext on (none|paragraph .+); (\d+) lines fit")
    CASES = [("4 + 4", [(1, 1)], 5), ("4 + 4", [(1, 1)], 3), ("4 + 4", [], 5),
             ("2 + 2 + 2", [(1, 1), (1, 2)], 5), ("3 + 2 + 2", [(1, 2)], 4),
             ("3 + 2 + 2", [(1, 2)], 6), ("4 + 4 beside 8", [(1, 1)], 5),
             ("8 beside 4 + 4", [(2, 1)], 5), ("2 + 2", [(1, 2)], 3), ("6 + 58", [(1, 1)], 7),
             ("6 + 58", [(1, 1)], 5), ("60 + 4", [(1, 1)], 20), ("2 + 2", [(1, 1)], 4),
             ("2 + 2", [(1, 2)], 4)]
    READINGS = ("nothing", "border", "paragraph", "row", "next row")

    def test_cases(self):
        body, children = b19_paragraphs(doc_named(self.NAME))
        _, height, _, _, top, bottom = b14_geometry(body.find(f"{W}sectPr"))
        found = []
        for n, (filler, tbl, after) in enumerate(zip(*[iter(children[:-1])] * 3), 1):
            texts = [t for t, _ in b14_lines(filler)]
            self.assertEqual(texts[0][:9], f"Case {n:02d}: ")
            b19_one_line(self, texts[0])
            said, kept, fit = self.LABEL.fullmatch(texts[0][9:]).groups()
            kept = [(int(c), int(k)) for k, c in re.findall(r"paragraph (\d) of cell (\d)", kept)]
            counts = [[int(k) for k in c.split(" + ")] for c in said.split(" beside ")]
            self.assertEqual([e.tag[len(W):] for e in filler.find(f"{W}pPr")],
                             ["pageBreakBefore", "spacing"])
            grid = [c.get(f"{W}w") for c in tbl.findall(f"{W}tblGrid/{W}gridCol")]
            self.assertEqual(grid, [str(rules.TEXT_W // len(counts))] * len(counts))
            row, below = tbl.findall(f"{W}tr")
            self.assertEqual([b14_text(c) for c in below.findall(f"{W}tc")],
                             [f"C{n:02d} the row below"] * len(counts))
            self.assertEqual(b14_text(after), f"After case {n:02d}.")
            self.assertEqual([[[t for t, _ in b14_lines(p)] for p in c.findall(f"{W}p")]
                              for c in row.findall(f"{W}tc")],
                             [[[f"C{n:02d} cell {c} par {k} line {i}" for i in range(1, count + 1)]
                               for k, count in enumerate(cell_, 1)]
                              for c, cell_ in enumerate(counts, 1)])
            self.assertEqual([(c, k) for c, tc in enumerate(row.findall(f"{W}tc"), 1)
                              for k, p in enumerate(tc.findall(f"{W}p"), 1)
                              if p.find(f"{W}pPr/{W}keepNext") is not None], kept)
            # Nothing else holds lines together, and every line is 12 pt high.
            self.assertEqual({e.tag[len(W):] for p in tbl.iter(f"{W}p") for e in p.find(f"{W}pPr")},
                             {"spacing"} | ({"keepNext"} if kept else set()))
            self.assertEqual({(b19_spacing(p, "line"), b19_spacing(p, "lineRule")) for p in (
                filler, after, *tbl.iter(f"{W}p"))}, {("240", "exact")})
            self.assertEqual([e.tag for r in (row, below) for e in r.findall(f"{W}trPr")], [])
            room = height - top - bottom - 12 * len(texts)
            for borders in (0.5, 1):
                self.assertTrue(12 * int(fit) + 0.8 <= room - borders <= 12 * int(fit) + 11.2)
            found.append((said, kept, int(fit)))
        self.assertEqual(found, self.CASES)

    def cut(self, counts, kept, room, reading):
        """The lines of a cell before the page's end: widow control keeps two lines of a
        paragraph together at either side, and w:keepNext forbids nothing, a cut at the kept
        paragraph's end, one in it too, every cut of the row, or besides a page's end between
        the row and the one below it."""
        if sum(counts) <= room:
            # The row fits, and the line of the row below it does not.
            self.assertEqual(sum(counts), room)
            return 0 if reading == "next row" and kept else room
        if reading in ("row", "next row") and kept:
            return 0
        best = start = 0
        for k, count in enumerate(counts, 1):
            held = k in kept
            places = [] if held and reading == "paragraph" else list(range(2, count - 1))
            if not held or reading == "nothing":
                places.append(count)
            best = max([best, *(start + i for i in places if start + i <= room)])
            start += count
        return best

    def test_the_readings_are_told_apart(self):
        answers = []
        for said, kept, room in self.CASES:
            cells = [[int(k) for k in c.split(" + ")] for c in said.split(" beside ")]
            ((c, _), *_) = kept or [(1, 1)]
            answers.append(tuple(self.cut(cells[c - 1], [k for _, k in kept], room, reading)
                                 for reading in self.READINGS))
            self.assertEqual(len(set(answers[-1])) > 1, bool(kept), said)
        for a in range(5):
            for b in range(a):
                self.assertTrue(any(found[a] != found[b] for found in answers), (a, b))
        # Without w:keepNext case 03 is cut where case 01 is if Word ignores it.
        self.assertEqual((answers[0], answers[2]), ((4, 2, 0, 0, 0), (4, 4, 4, 4, 4)))
        # Three rows are taller than a page.
        self.assertEqual([said for said, *_ in self.CASES if sum(map(int, re.findall(
            r"\d+", said.split(" beside ")[0]))) > rules.LINES_PER_PAGE],
                         ["6 + 58", "6 + 58", "60 + 4"])

    def test_twins(self):
        b19_twins(self, [self.NAME, f"{self.NAME}-14"], [15, 14])


class RuleAttributes(unittest.TestCase):
    """#803: horizontal rules with and without o:hrstd, o:hrpct and a width; each label read
    against the rule in the body and the one in the cell."""

    LABEL = re.compile(r"o:hrstd (t|f|not written), o:hrpct (0|500|not written), width (\d+) pt, "
                       r"o:hralign (left|center|right|not written)")

    def test_cases(self):
        doc = doc_named("E-rule-attributes")
        self.assertEqual(compat(doc), ([], 15))
        _, children = b19_paragraphs(doc)
        self.assertEqual(b14_text(children[-2]), "End of the document.")
        found, ids = [], []
        for n, (label, p, tbl, space) in enumerate(zip(*[iter(children[:-2])] * 4), 1):
            number, said = b19_label(self, label)
            self.assertEqual(number, n)
            b19_one_line(self, b14_text(label))
            match = self.LABEL.fullmatch(said)
            self.assertIsNotNone(match, said)
            (inner,) = b19_cell(self, tbl, 4000).findall(f"{W}p")
            self.assertIsNone(tbl.find(f"{W}tblPr/{W}tblInd"))
            expected = {f"{OFFICE}{name}": value for name, value in zip(
                ("hrstd", "hrpct", "hralign"), (match[1], match[2], match[4]))
                if value != "not written"}
            for q in (p, inner):
                self.assertIsNone(q.find(f"{W}pPr"))
                (rect,) = q.iter(f"{VML}rect")
                attributes = dict(rect.attrib)
                ids.append(attributes.pop("id"))
                self.assertEqual(b14_css(rect), {
                    "width": "0" if match[3] == "0" else f"{match[3]}pt", "height": "1.5pt"})
                self.assertEqual({k: v for k, v in attributes.items() if k.startswith(OFFICE)},
                                 {f"{OFFICE}hr": "t", **expected}, said)
            self.assertEqual((b14_text(space), b19_spacing(space, "line")), ("", "120"))
            found.append(match.groups())
        self.assertEqual(len(set(ids)), 60)
        none = "not written"
        self.assertEqual(found, [
            *((std, share, width, "center") for std in ("t", none, "f")
              for share in (none, "0", "500") for width in ("0", "60")),
            *((std, share, "60", align) for std in ("t", none) for share in ("0", "500")
              for align in ("left", "right", none))])
        # The widths Word may take: the page's text, the cell or its text, half of each, and
        # the style's.
        self.assertIn("one of 60 pt, and aligned", doc.purpose)
        widths = [w / k for w in (TEXT_PT, 200, 200 - 10.8) for k in (1, 2)]
        widths += {int(own) for _, _, own, _ in found if own != "0"}
        self.assertGreater(min(abs(a - b) for k, a in enumerate(widths) for b in widths[:k]), 5)


if __name__ == "__main__":
    unittest.main()
