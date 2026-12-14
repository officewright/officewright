"""Checks that the committed reference renders agree with each other and with SOURCES.md.

For every folder tests/corpus/reference/<group>/<name>/: geometry.json describes the
committed document, there is one valid grey PNG per page at 110 dpi, the re-saved copy
exists, and the SOURCES.md row names the folder, the page count and the PDF's SHA-256. A row
may say instead that the copy is not committed, as corpus-import.py writes it when the copy
holds fonts Word embedded again from OFL test fonts (word_reembedded_fonts): then no copy
exists, and the row names the copy's SHA-256 and each such font's test font, which must be one
of the OFL test fonts; the checks that need the copy are made against what the row and
geometry.json say.

The checks scripts/corpus-import.py makes at import time are made again over what is
committed, so a later change cannot slip past them: no person's name or profile path in a
re-saved copy, and no embedded font but the OFL test fonts the importer accepts, each named in
the row's notes, no part of any committed package that holds a font but those test fonts, no
language or number format Word added that SOURCES.md does not name as
accepted, no profile path in geometry.json or formatting.json, no PNG chunk
the importer does not write, and Word's page breaks as the re-saved copy has them. Every
document of business/ and generated/ has a reference or a SOURCES.md row saying why it has
none.

The notes of each SOURCES.md row say what the files show: the compatibility mode and the
w:compat settings Word dropped from the re-saved copy, the fonts the rasters were drawn
with, the formatting export and, from #297 on, how many style and numbering properties Word
dropped, added and changed and how many paragraph styles it changed; geometry.json names the
settings Word dropped and added and lists those properties and paragraph styles; and the body
paragraphs of formatting.json carry the style ids of the re-saved copy.
"""

import importlib.util
import json
import math
import re
import struct
import sys
import unittest
import zipfile
from pathlib import Path

from pngcheck import png_pixels

ROOT = Path(__file__).resolve().parents[2]
CORPUS = ROOT / "tests" / "corpus"
REFERENCE = CORPUS / "reference"
DPI = 110
PER_METRE = round(DPI / 0.0254)


def load_importer():
    path = ROOT / "scripts" / "corpus-import.py"
    spec = importlib.util.spec_from_file_location("corpus_import", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


importer = load_importer()


# The note of a font Word embedded again in a re-saved copy that is not committed
# (corpus-import.py's reembedded_notes): the test font's file and SHA-256, the key, and the
# name Word gave the font.
REEMBEDDED = re.compile(
    r"font Word embedded again in the re-saved copy: (\S+) \(SHA-256 ([0-9a-f]{64})\), "
    r"(with a new w:fontKey|with the input's w:fontKey|stored plain), its family, unique and "
    r"full names \(name IDs 1, 3 and 4\) renamed to ___WRD_EMBED_SUB_[0-9]{1,10} \(ID 3 with "
    r":Subset\) and head's checkSumAdjustment recomputed, every other table byte for byte the "
    r"test font's")


def folders():
    return sorted(path for path in REFERENCE.glob("*/*") if path.is_dir())


class References(unittest.TestCase):
    def setUp(self):
        self.sources = (CORPUS / "SOURCES.md").read_text(encoding="utf-8")

    def test_there_are_references(self):
        self.assertTrue(folders(), "tests/corpus/reference/ holds no rendered documents")

    def test_each_folder_holds_its_document_pages_and_geometry(self):
        for folder in folders():
            group, name = folder.parent.name, folder.name
            with self.subTest(document=f"{group}/{name}"):
                text = (folder / "geometry.json").read_text(encoding="utf-8")
                geometry = json.loads(text)
                # The form corpus-import.py writes (geometry_text): every value on a line of
                # its own, without indentation.
                self.assertEqual(text, importer.geometry_text(geometry))
                self.assertEqual(geometry["format"], 1)
                self.assertEqual(geometry["document"], f"{group}/{name}.docx")
                self.assertTrue((CORPUS / group / f"{name}.docx").is_file())
                count = geometry["page_count"]
                self.assertEqual(len(geometry["pages"]), count)
                pngs = sorted(p.name for p in folder.glob("*.png"))
                self.assertEqual(pngs, [f"page-{n:03}.png" for n in range(1, count + 1)])
                # formatting.json comes with references made by make-reference.ps1 format 3.
                files = sorted(p.name for p in folder.iterdir() if p.name != "formatting.json")
                self.assertEqual(files, sorted(pngs + ["geometry.json"]))
                if (folder / "formatting.json").exists():
                    text = (folder / "formatting.json").read_text(encoding="utf-8")
                    formatting = json.loads(text)
                    self.assertEqual(formatting["format"], 1)
                    self.assertEqual(formatting["document"], geometry["document"])
                    self.assertTrue(formatting["stories"])
                    fonts, formats = len(formatting["fonts"]), len(formatting["paragraph_formats"])
                    for story in formatting["stories"]:
                        for paragraph in story["paragraphs"]:
                            self.assertLess(paragraph["font"], fonts)
                            self.assertLess(paragraph["format"], formats)
                            # make-reference.ps1 gives every paragraph its runs, or none.
                            self.assertEqual("runs" in paragraph, formatting["runs"])
                            for length, font in paragraph.get("runs", []):
                                self.assertIs(type(length), int)
                                self.assertGreaterEqual(length, 1)
                                self.assertIn(font, range(fonts))
                    self.assertLess((folder / "formatting.json").stat().st_size, 1_000_000)
                for page in geometry["pages"]:
                    png = (folder / f"page-{page['number']:03}.png").read_bytes()
                    width, height, per_metre, _ = png_pixels(png)
                    # pdftoppm rounds the page size in pixels up.
                    self.assertEqual(width, math.ceil(page["width"] * DPI / 72))
                    self.assertEqual(height, math.ceil(page["height"] * DPI / 72))
                    self.assertEqual(per_metre, (PER_METRE, PER_METRE, 1))

    def test_each_re_saved_copy_is_there_unless_the_row_says_it_is_not_committed(self):
        for folder in folders():
            group, name = folder.parent.name, folder.name
            with self.subTest(document=f"{group}/{name}"):
                self.assertEqual((CORPUS / "resaved" / group / f"{name}.docx").is_file(),
                                 not self.uncommitted(folder))

    def test_every_font_word_did_not_embed_is_drawn_with_a_named_file(self):
        for folder in folders():
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                drawn = geometry["fonts_rasterized_with"]
                self.assertEqual([font["font"] for font in drawn], geometry["fonts_not_embedded"])
                for font in drawn:
                    self.assertRegex(font["sha256"], r"^[0-9a-f]{64}$")
                    self.assertTrue(font["full_name"])

    def test_each_folder_has_its_sources_row(self):
        for folder in folders():
            group, name = folder.parent.name, folder.name
            with self.subTest(document=f"{group}/{name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                key = f"| reference/{group}/{name}/ |"
                rows = [r for r in self.sources.splitlines() if r.startswith(key)]
                self.assertEqual(len(rows), 1)
                copy = (", copy not committed" if self.uncommitted(folder)
                        else f" as resaved/{group}/{name}.docx")
                self.assertTrue(rows[0].startswith(
                    f"{key} {group}/{name}.docx, re-saved by Word{copy} | "), rows[0])
                for font in geometry["fonts_rasterized_with"]:
                    substitute = ""
                    if "windows_substitute" in font:
                        substitute = (
                            f"drawn with {font['windows_substitute']} as Windows substitutes it, "
                        )
                    self.assertIn(f"{font['font']} ({substitute}{font['full_name']}, ", rows[0])
                    self.assertIn(f"SHA-256 {font['sha256']})", rows[0])
                count = geometry["page_count"]
                self.assertIn(f"; {count} page{'s' if count != 1 else ''};", rows[0])
                self.assertIn(f"SHA-256 {geometry['pdf_sha256']};", rows[0])
                self.assertRegex(geometry["pdf_sha256"], r"^[0-9a-f]{64}$")

    def resaved(self, folder):
        """The re-saved copy and the input of the folder's document; the copy is None when
        the row says that it is not committed (and then there is no such file, as
        test_each_re_saved_copy_is_there_unless_the_row_says_it_is_not_committed checks)."""
        group, name = folder.parent.name, folder.name
        original = CORPUS / group / f"{name}.docx"
        if self.uncommitted(folder):
            return None, original
        return CORPUS / "resaved" / group / f"{name}.docx", original

    def uncommitted(self, folder):
        """Whether the row says that the re-saved copy is not committed."""
        return any(note.startswith(importer.NOT_COMMITTED) for note in self.notes(folder))

    def check_uncommitted_notes(self, folder, allowed, original):
        """The notes of a row whose re-saved copy is not committed: the copy's SHA-256, once,
        and for each font Word embedded again the test font it was made from, which must be
        one of the OFL test fonts, and the name Word gave it. Every test font a note names as
        embedded is one too."""
        notes = self.notes(folder)
        said = [note for note in notes if note.startswith(importer.NOT_COMMITTED)]
        self.assertEqual(len(said), 1, said)
        self.assertRegex(said[0], rf"^{importer.NOT_COMMITTED} \(SHA-256 [0-9a-f]{{64}}\), as it "
                                  "holds OFL test fonts that Word embedded again under names of "
                                  "its own$")
        fonts = [note for note in notes if note.startswith("font Word embedded again ")]
        self.assertTrue(fonts)
        keys = importer.font_keys(importer.read_parts(original))
        for note in fonts:
            match = REEMBEDDED.fullmatch(note)
            self.assertIsNotNone(match, note)
            file, digest, key = match.group(1, 2, 3)
            self.assertEqual(allowed.get(digest), file, note)
            if key == "with the input's w:fontKey":
                self.assertTrue(keys, "the input embeds no font with a key")
        for note in notes:
            if note.startswith("fonts the re-saved copy embeds"):
                for file, digest in re.findall(r"(\S+) \(SHA-256 ([0-9a-f]{64})\)", note):
                    self.assertEqual(allowed.get(digest), file, note)

    def test_re_saved_copies_carry_no_personal_data_and_embed_only_test_fonts(self):
        allowed = importer.ofl_test_fonts()
        tails = importer.font_tails(allowed)
        for folder in folders():
            resaved, original = self.resaved(folder)
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                if resaved is None:
                    self.check_uncommitted_notes(folder, allowed, original)
                    continue
                problems = importer.docx_privacy_problems(resaved)
                parts = importer.read_parts(resaved)
                font_problems, embedded = importer.embedded_fonts(parts, allowed)
                problems += importer.foreign_fonts(list(parts.items()), tails)
                self.assertEqual(problems + font_problems, [])
                # The row names the test fonts the copy embeds, and only a copy that embeds
                # some has such a note.
                said = [note for note in self.notes(folder)
                        if note.startswith("fonts the re-saved copy embeds")]
                self.assertEqual(said, [importer.embedded_note(embedded)] if embedded else [])

    def test_no_committed_package_holds_a_font_but_the_test_fonts(self):
        # Every part of every package of tests/corpus, originals and re-saved copies, and of
        # the packages nested in them, checked by its content, as corpus-import.py checks a
        # re-saved copy: only E-embedded-font holds a font, the test font it embeds, so no
        # picture, text or other part is taken for one.
        tails = importer.font_tails(importer.ofl_test_fonts())
        packages = sorted(p for p in CORPUS.rglob("*") if p.is_file()
                          and p.suffix.lower() in (".docx", ".docm", ".dotx", ".xlsx", ".pptx"))
        self.assertTrue(packages)
        found = []
        for path in packages:
            with self.subTest(path.relative_to(CORPUS).as_posix()):
                with zipfile.ZipFile(path) as archive:
                    entries = [(i.filename, archive.read(i)) for i in archive.infolist()]
                self.assertEqual(importer.foreign_fonts(entries, tails), [])
                found += [path.relative_to(CORPUS).as_posix()
                          for _, data in entries if importer.holds_font(data)]
        self.assertEqual([path for path in found if not path.endswith("/E-embedded-font.docx")],
                         [])
        if (CORPUS / "word-rules" / "E-embedded-font.docx").is_file():
            self.assertIn("word-rules/E-embedded-font.docx", found)

    def row(self, folder):
        key = f"| reference/{folder.parent.name}/{folder.name}/ |"
        (row,) = [r for r in self.sources.splitlines() if r.startswith(key)]
        return row

    def notes(self, folder):
        """The Notes cell of the folder's SOURCES.md row, as its separate notes."""
        return self.row(folder).rstrip(" |").rsplit(" | ", 1)[-1].split("; ")

    def test_locale_traces_are_only_those_sources_md_names_as_accepted(self):
        for folder in folders():
            resaved, original = self.resaved(folder)
            if resaved is None:
                continue  # without the copy, there is nothing to compare a locale note with
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                added = importer.locale_problems(
                    importer.read_parts(original), importer.read_parts(resaved)
                )
                accepted = [
                    note for note in self.notes(folder)
                    if note.startswith("accepted with --allow-locale")
                ]
                self.assertEqual(accepted, [importer.locale_note(added)] if added else [])

    def test_sources_md_describes_each_formatting_export(self):
        for folder in folders():
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                said = [
                    note for note in self.notes(folder)
                    if note.startswith("formatting as Word computes it")
                ]
                path = folder / "formatting.json"
                if path.exists():
                    formatting = json.loads(path.read_text(encoding="utf-8"))
                    self.assertEqual(said, [importer.formatting_note(formatting)])
                else:
                    self.assertEqual(said, [], "the row describes a formatting.json")

    def test_the_notes_give_the_mode_and_the_dropped_settings_of_the_re_saved_copy(self):
        for folder in folders():
            resaved, original = self.resaved(folder)
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                original_parts = importer.read_parts(original)
                notes = self.notes(folder)
                # The importer refuses a copy saved in another mode than the input's.
                mode = importer.compatibility_mode(original_parts)
                if resaved is None:
                    # What geometry.json says the copy dropped, as the import read it.
                    geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                    dropped = geometry["compat_flags_dropped"]
                else:
                    resaved_parts = importer.read_parts(resaved)
                    self.assertEqual(importer.compatibility_mode(resaved_parts), mode)
                    dropped = sorted(
                        importer.compat_flags(original_parts) - importer.compat_flags(resaved_parts)
                    )
                said = [note for note in notes if note.startswith("compatibility mode ")]
                self.assertEqual(said, [f"compatibility mode {mode}"])
                said = [note for note in notes if note.startswith("w:compat settings ")]
                self.assertEqual(
                    said,
                    [
                        "w:compat settings Word dropped from the re-saved copy: "
                        + (", ".join(dropped) or "none")
                    ],
                )

    def test_geometry_names_the_settings_word_dropped_and_added(self):
        for folder in folders():
            resaved, original = self.resaved(folder)
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                before = importer.compat_flags(importer.read_parts(original))
                if resaved is None:
                    # Only what the input's settings allow: the copy dropped settings the input
                    # has, and added others.
                    after = (before - set(geometry["compat_flags_dropped"])
                             | set(geometry["compat_flags_added"]))
                else:
                    after = importer.compat_flags(importer.read_parts(resaved))
                self.assertEqual(geometry["compat_flags_dropped"], sorted(before - after))
                self.assertEqual(geometry["compat_flags_added"], sorted(after - before))

    def test_geometry_names_the_style_numbering_and_paragraph_style_changes(self):
        keys = ("styles_changed", "numbering_changed", "paragraph_styles_changed")
        for folder in folders():
            resaved, original = self.resaved(folder)
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                said = [note for note in self.notes(folder)
                        if note.startswith(("style and numbering properties ",
                                            "paragraph styles of the re-saved copy "))]
                present = [key in geometry for key in keys]
                if not any(present):
                    # Imported before #297: neither the lists nor the note.
                    self.assertEqual(said, [])
                    continue
                self.assertTrue(all(present))
                self.assertEqual(said, importer.style_notes(geometry))
                if resaved is None:
                    continue  # the lists cannot be made again without the copy
                before = importer.read_parts(original)
                after = importer.read_parts(resaved)
                self.assertEqual(geometry["styles_changed"], importer.style_changes(before, after))
                self.assertEqual(geometry["numbering_changed"],
                                 importer.numbering_changes(before, after))
                self.assertEqual(geometry["paragraph_styles_changed"],
                                 importer.paragraph_style_changes(before, after))

    def test_the_notes_name_exactly_the_fonts_the_rasters_draw_with(self):
        for folder in folders():
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                said = [
                    note for note in self.notes(folder)
                    if note.startswith("fonts the PDF does not embed")
                ]
                # Both ways: a font the note adds fails, as does one it leaves out.
                self.assertEqual(
                    said, [importer.rasterized_note(geometry["fonts_rasterized_with"])]
                )

    def test_body_style_ids_are_those_of_the_re_saved_copy(self):
        for folder in folders():
            path = folder / "formatting.json"
            if not path.exists():
                continue
            resaved, _ = self.resaved(folder)
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                formatting = json.loads(path.read_text(encoding="utf-8"))
                main = [s for s in formatting["stories"] if s["story"] == "main"]
                # Only the main story's paragraphs are matched to the copy.
                for story in formatting["stories"]:
                    if story["story"] != "main" or not formatting["styles_from_resaved_copy"]:
                        for paragraph in story["paragraphs"]:
                            self.assertNotIn("style_id", paragraph)
                            self.assertNotIn("style_name", paragraph)
                if not formatting["styles_from_resaved_copy"]:
                    continue
                self.assertEqual(len(main), 1)
                if resaved is None:
                    continue  # the style ids cannot be read again without the copy
                expected = importer.body_paragraph_styles(importer.read_parts(resaved))
                paragraphs = main[0]["paragraphs"]
                self.assertEqual(len(paragraphs), len(expected))
                for paragraph, (text, style_id, style_name) in zip(paragraphs, expected):
                    # The importer's own test that the export and the copy line up.
                    self.assertTrue(
                        importer.alnum(text).startswith(importer.alnum(paragraph["text"])[:20]),
                        (paragraph["index"], paragraph["text"], text),
                    )
                    # An entry Word folded empty hidden-mark paragraphs into has no style id
                    # (report-hhs-usability-test-plan, entry 195).
                    self.assertEqual(
                        (paragraph.get("style_id"), paragraph.get("style_name")),
                        (style_id, style_name),
                        (paragraph["index"], paragraph["text"]),
                    )

    def test_word_s_page_breaks_are_those_of_the_re_saved_copy(self):
        for folder in folders():
            resaved, _ = self.resaved(folder)
            if resaved is None:
                continue  # the page breaks cannot be read again without the copy
            with self.subTest(document=f"{folder.parent.name}/{folder.name}"):
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                parts = importer.read_parts(resaved)
                expected = importer.rendered_page_breaks(parts, geometry["pages"])
                self.assertEqual(geometry["page_breaks"], expected)

    def test_every_re_saved_copy_belongs_to_a_reference(self):
        # Every file at any depth: resaved/<group>/<name>.docx with its reference folder.
        resaved = CORPUS / "resaved"
        for path in sorted(p for p in resaved.rglob("*") if p.is_file()):
            relative = path.relative_to(resaved)
            with self.subTest(file=str(path.relative_to(CORPUS))):
                self.assertEqual(len(relative.parts), 2, "not resaved/<group>/<name>.docx")
                self.assertEqual(path.suffix, ".docx")
                self.assertTrue((REFERENCE / relative.parts[0] / path.stem).is_dir())

    def test_reference_files_name_no_profile_path(self):
        for folder in folders():
            for path in sorted(folder.glob("*.json")):
                with self.subTest(file=str(path.relative_to(CORPUS))):
                    self.assertIsNone(importer.PROFILE_PATH.search(path.read_bytes()))

    def test_pngs_hold_only_the_chunks_the_importer_writes(self):
        for folder in folders():
            for path in sorted(folder.glob("*.png")):
                with self.subTest(file=str(path.relative_to(CORPUS))):
                    data = path.read_bytes()
                    kinds, position = [], 8
                    while position < len(data):
                        (length,) = struct.unpack(">I", data[position : position + 4])
                        kinds.append(data[position + 4 : position + 8])
                        position += 12 + length
                    self.assertTrue(set(kinds) <= {b"IHDR", b"pHYs", b"IDAT", b"IEND"}, kinds)

    def test_every_sources_row_has_its_folder(self):
        for path in re.findall(r"^\| reference/([^ |]+)/ \|", self.sources, re.M):
            with self.subTest(row=path):
                self.assertTrue((REFERENCE / path / "geometry.json").is_file())

    def test_every_business_document_has_a_reference_or_says_why_not(self):
        heading = "### Business documents without a committed reference"
        self.assertEqual(self.sources.count(heading), 1)
        section = self.sources.split(heading, 1)[1].split("\n#", 1)[0]
        listed = re.findall(r"^\| `((?:business|generated)/[^ |`]+)\.docx` \|", section, re.M)
        self.assertTrue(listed)
        self.assertEqual(len(listed), len(set(listed)))
        for name in listed:
            with self.subTest(listed=name):
                self.assertTrue((CORPUS / f"{name}.docx").is_file())
                # The SHA-256 of the input Word rendered is the committed file's.
                (row,) = [r for r in section.splitlines() if r.startswith(f"| `{name}.docx` |")]
                input_sha = row.strip("| ").split(" | ")[5]
                self.assertEqual(input_sha, importer.sha256(CORPUS / f"{name}.docx"))
        for group in ("business", "generated"):
            for document in sorted((CORPUS / group).glob("*.docx")):
                name = f"{group}/{document.stem}"
                with self.subTest(document=name):
                    # One or the other: a reference, or a row that says why there is none.
                    has_reference = (REFERENCE / group / document.stem).is_dir()
                    self.assertNotEqual(has_reference, name in listed)


if __name__ == "__main__":
    unittest.main()
