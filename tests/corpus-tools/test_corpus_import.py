"""Checks scripts/corpus-import.py with fake make-reference.ps1 results.

The poppler tools are replaced by fixed output, so the checks run where poppler is not
installed (Windows) and do not depend on its version.
"""

import base64
import dataclasses
import hashlib
import importlib.util
import io
import json
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
import warnings
import zipfile
import zlib
from pathlib import Path
from unittest import mock

from pngcheck import png_pixels

SCRIPTS = Path(__file__).resolve().parents[2] / "scripts"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


importer = load("corpus-import")
rules = load("make-rule-docs")


def load_checks():
    """test_corpus_references, the checks of committed references, as a module of its own, so
    that a test can point them at the corpus an import wrote."""
    path = Path(__file__).resolve().parent / "test_corpus_references.py"
    spec = importlib.util.spec_from_file_location("reference_checks", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

# pdffonts 24.02 output for a document with one embedded subset and one referenced font.
PDFFONTS = """\
name                                 type              encoding         emb sub uni object ID
------------------------------------ ----------------- ---------------- --- --- --- ---------
ABCDEF+Calibri                       CID TrueType      Identity-H       yes yes yes      9  0
Garamond                             TrueType          WinAnsi          no  no  no      12  0
"""

# The same after the importer embedded Garamond into its copy.
PDFFONTS_EMBEDDED = PDFFONTS.replace(
    "Garamond                             TrueType          WinAnsi          no  no  no ",
    "Garamond                             TrueType          WinAnsi          yes no  no ",
)
assert PDFFONTS_EMBEDDED != PDFFONTS

# The page tree of the fake PDFs of qpdf's JSON: three A4 pages, no annotations. Its objects
# are numbered above the fakes' maxobjectid, as the objects the embedding adds are not.
PAGE_TREE = {
    "trailer": {"value": {"/Root": "90 0 R", "/Size": 95}},
    "obj:90 0 R": {"value": {"/Type": "/Catalog", "/Pages": "91 0 R"}},
    "obj:91 0 R": {"value": {"/Type": "/Pages", "/Count": 3, "/MediaBox": [0, 0, 595.32, 841.92],
                             "/Kids": ["92 0 R", "93 0 R", "94 0 R"]}},
    **{f"obj:{n} 0 R": {"value": {"/Type": "/Page", "/Parent": "91 0 R"}} for n in (92, 93, 94)},
}

# qpdf --json=2 output (abridged) for that document: Calibri's descriptor embeds a font file,
# Garamond's does not; a second Garamond descriptor (another encoding) embeds one already.
OBJECTS = {
    "qpdf": [
        {"jsonversion": 2, "maxobjectid": 12},
        {
            **PAGE_TREE,
            "obj:7 0 R": {"value": {"/Type": "/FontDescriptor", "/FontName": "/Garamond",
                                    "/FontFile2": "8 0 R"}},
            "obj:9 0 R": {"value": {"/Type": "/FontDescriptor", "/FontName": "/ABCDEF+Calibri",
                                    "/FontFile2": "10 0 R"}},
            "obj:10 0 R": {"stream": {"dict": {"/Length1": 1000}}},
            "obj:11 0 R": {"value": {"/Type": "/Font", "/BaseFont": "/Garamond",
                                     "/FontDescriptor": "12 0 R"}},
            "obj:12 0 R": {"value": {"/Type": "/FontDescriptor", "/FontName": "/Garamond",
                                     "/Flags": 32, "/Ascent": 891}},
        },
    ]
}


def name_table(names):
    """A name table with Windows Unicode records, US English, for the given IDs."""
    records, storage = b"", b""
    for name_id, text in sorted(names.items()):
        data = text.encode("utf-16-be")
        records += struct.pack(">HHHHHH", 3, 1, 0x409, name_id, len(data), len(storage))
        storage += data
    return struct.pack(">HHH", 0, len(names), 6 + len(records)) + records + storage


def face_tables(postscript, full_name, version, cff):
    # head with a stale checkSumAdjustment (bytes 8 to 12), which a cut-out face must fix.
    head = struct.pack(">IIII", 0x00010000, 0x00010000, 0x12345678, 0x5F0F3CF5) + bytes(38)
    tables = {b"name": name_table({4: full_name, 5: version, 6: postscript}), b"head": head}
    tables[b"CFF " if cff else b"glyf"] = b"\x00" * 8
    return sorted(tables.items())


def directory(version, tables, start):
    """An offset table and its records for tables laid out from start, and the tables."""
    head = version + struct.pack(">HHHH", len(tables), 16, 0, 0)
    records, body = b"", b""
    for tag, data in tables:
        records += struct.pack(">4sIII", tag, 0, start + len(body), len(data))
        body += data + b"\x00" * (-len(data) % 4)
    return head + records, body


def sfnt(postscript, full_name="Test Font", version="Version 1.0", cff=False):
    """A font file with a name table and one outline table, enough for the importer."""
    tables = face_tables(postscript, full_name, version, cff)
    head, body = directory(b"OTTO" if cff else b"\x00\x01\x00\x00", tables, 12 + 16 * len(tables))
    return head + body


def collection(*faces):
    """A TrueType collection of faces given as (postscript, full_name, version)."""
    header_size = 12 + 4 * len(faces)
    tables = [face_tables(*face, False) for face in faces]
    directories_size = sum(12 + 16 * len(face) for face in tables)
    heads, bodies, offsets = b"", b"", []
    for face in tables:
        offsets.append(header_size + len(heads))
        head, body = directory(
            b"\x00\x01\x00\x00", face, header_size + directories_size + len(bodies)
        )
        heads += head
        bodies += body
    header = b"ttcf" + struct.pack(">HHI", 1, 0, len(faces))
    header += struct.pack(f">{len(faces)}I", *offsets)
    return header + heads + bodies


# pdftotext -bbox-layout output for three pages, one line on the first.
BBOX = """\
<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title></title></head>
<body>
<doc>
  <page width="595.320000" height="841.920000">
    <flow><block xMin="72.024000" yMin="79.820000" xMax="135.000000" yMax="90.860000">
      <line xMin="72.024000" yMin="79.820000" xMax="135.000000" yMax="90.860000">
        <word xMin="72.024000" yMin="79.820000" xMax="93.011000" yMax="90.860000">Case</word>
        <word xMin="95.429000" yMin="79.820000" xMax="135.000000" yMax="90.860000">one</word>
      </line>
    </block></flow>
  </page>
  <page width="595.320000" height="841.920000"></page>
  <page width="595.320000" height="841.920000"></page>
</doc>
</body>
</html>
"""


def bbox_of(pages: list[list[str]]) -> str:
    """pdftotext -bbox-layout output with the given lines of text on each page."""
    out = ['<?xml version="1.0" encoding="UTF-8"?>',
           '<html xmlns="http://www.w3.org/1999/xhtml"><head><title></title></head><body><doc>']
    for lines in pages:
        out.append('<page width="595.320000" height="841.920000"><flow><block>')
        for number, text in enumerate(lines):
            y = 80 + 14 * number
            out.append(f'<line xMin="72" yMin="{y}" xMax="300" yMax="{y + 11}">')
            for word in text.split():
                out.append(f'<word xMin="72" yMin="{y}" xMax="90" yMax="{y + 11}">{word}</word>')
            out.append("</line>")
        out.append("</block></flow></page>")
    out.append("</doc></body></html>")
    return "\n".join(out)


def pixels_of(page, width=4, height=2):
    """Distinct grey values per pixel, so a test sees any reordering."""
    return bytes((10 * page + index) % 256 for index in range(width * height))


def pgm(width, height, pixels):
    return f"P5\n{width} {height}\n255\n".encode() + pixels


SOURCES = """\
# Corpus sources

## Reference renders (`reference/`)

| File | Rendered from | Application and version | Date | Notes |
|------|---------------|-------------------------|------|-------|

## External corpora
"""


def sha256(data):
    return hashlib.sha256(data).hexdigest()


# The name Word gave Liberation Mono when it embedded the font again in E-embedded-font's
# re-saved copy (Word 16.0.17932), and a key for a copy that Word obfuscates with a new one.
WORD_NAME = "___WRD_EMBED_SUB_1349"
NEW_KEY = "{0F1E2D3C-4B5A-4978-8695-A4B3C2D1E0F9}"


def rewrite(path, changes):
    """Rewrite a package, replacing bytes in the named parts."""
    with zipfile.ZipFile(path) as archive:
        parts = [(info.filename, archive.read(info)) for info in archive.infolist()]
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in parts:
            for old, new in changes.get(name, []):
                data = data.replace(old, new)
            archive.writestr(name, data)


class Import(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.temp)
        self.corpus = self.temp / "corpus"
        self.results = self.temp / "out"
        (self.corpus / "word-rules").mkdir(parents=True)
        self.results.mkdir()
        (self.corpus / "SOURCES.md").write_text(SOURCES, encoding="utf-8")
        self.info = "Producer:        Microsoft Word\nAuthor:          \nPages:           3\n"
        self.xmp = ""
        self.bbox = BBOX
        self.poppler = "26.01.0"
        self.raster_pages = 3
        self.font_dir = self.temp / "fonts"
        self.font_dir.mkdir()
        self.garamond = sfnt("Garamond", "Garamond", "Version 2.40")
        (self.font_dir / "GARA.TTF").write_bytes(self.garamond)
        self.pdffonts = PDFFONTS
        self.copy_fonts = PDFFONTS_EMBEDDED
        self.updates = []
        self.rasterized = []
        self.tools = importer.Tools(
            info=lambda path: self.info,
            xmp=lambda path: self.xmp,
            fonts=self.fonts,
            raster=self.raster,
            bbox=lambda path: self.bbox,
            version=lambda: self.poppler,
            objects=lambda path: json.dumps(OBJECTS),
            update=self.update,
        )
        for doc in rules.documents()[:2]:
            self.add_result(doc)

    def add_result(self, doc, **changes):
        original = rules.package(doc)
        (self.corpus / "word-rules" / f"{doc.name}.docx").write_bytes(original)
        resaved = self.results / f"{doc.name}.resaved.docx"
        resaved.write_bytes(original)
        pdf = self.results / f"{doc.name}.pdf"
        pdf.write_bytes(b"%PDF-1.7\n%%EOF\n")
        record = {
            "script_version": 2,
            "file": f"{doc.name}.docx",
            "sha256": sha256(original),
            "resaved_file": resaved.name,
            "resaved_sha256": sha256(resaved.read_bytes()),
            "pdf_file": pdf.name,
            "pdf_sha256": sha256(pdf.read_bytes()),
            "status": "rendered",
            "error": "",
            "pages": 3,
            "compatibility_mode": 15,
            "fonts": ["Calibri"],
            "fonts_missing": [],
            "privacy_findings": [],
            "word_version": "16.0",
            "word_build": "16.0.1",
            "printer": "Microsoft Print to PDF",
            "default_printer": "Microsoft Print to PDF",
            "windows_version": "10.0.26100.0",
            "windows_display_version": "24H2",
            "rendered": "2026-10-13",
            "export_seconds": 1.5,
        }
        record.update(changes)
        (self.results / f"{doc.name}.json").write_text(json.dumps(record), encoding="utf-8")
        return record

    def fonts(self, pdf):
        return self.copy_fonts if pdf.name == "embedded.pdf" else self.pdffonts

    def update(self, pdf, update, copy):
        """qpdf --update-from-json as Ubuntu 26.04's AppArmor profile for qpdf confines it,
        opening only .pdf, .json and .qdf files: records the update with the data of each
        new stream."""
        for path in (pdf, update, copy):
            if path.suffix.lower() not in (".pdf", ".json", ".qdf"):
                raise importer.Refused(f"qpdf: open {path}: Permission denied")
        update = json.loads(update.read_text(encoding="utf-8"))
        data = {}
        for key, value in update["qpdf"][1].items():
            stream = value.get("stream")
            if stream is None:
                continue
            if "datafile" in stream:
                path = Path(stream["datafile"])
                if path.suffix.lower() not in (".pdf", ".json", ".qdf"):
                    raise importer.Refused(f"qpdf: open {path}: Permission denied")
                data[key] = path.read_bytes()
            else:
                data[key] = base64.b64decode(stream["data"])
        self.updates.append((pdf.name, update, data))
        copy.write_bytes(pdf.read_bytes())

    def raster(self, pdf, directory):
        self.rasterized.append(pdf.name)
        pages = []
        for number in range(1, self.raster_pages + 1):
            page = directory / f"page-{number}.pgm"
            page.write_bytes(pgm(4, 2, pixels_of(number)))
            pages.append(page)
        return pages

    def save_record(self, record):
        name = record["file"][: -len(".docx")]
        (self.results / f"{name}.json").write_text(json.dumps(record), encoding="utf-8")

    def change_resaved(self, record, changes):
        """Edit the re-saved copy and record its new hash, as if Word had written it."""
        resaved = self.results / record["resaved_file"]
        rewrite(resaved, changes)
        record["resaved_sha256"] = sha256(resaved.read_bytes())
        self.save_record(record)

    def run_import(self, dry_run=False, allow_locale=False, font_dirs=None):
        return importer.import_results(
            self.results,
            "word-rules",
            self.corpus,
            self.tools,
            dry_run,
            allow_locale,
            [self.font_dir] if font_dirs is None else font_dirs,
        )

    def refused(self, **arguments):
        with self.assertRaises(importer.Refused) as caught:
            self.run_import(**arguments)
        self.assertFalse((self.corpus / "reference").exists(), "nothing may be copied")
        return str(caught.exception)

    def test_imports_rasters_geometry_and_sources_rows_but_no_pdf(self):
        checked = self.run_import()
        self.assertEqual(len(checked), 2)
        reference = self.corpus / "reference" / "word-rules"
        resaved = self.corpus / "resaved" / "word-rules"
        self.assertEqual(
            sorted(p.name for p in reference.iterdir()), ["E-line-exact", "E-line-fonts"]
        )
        self.assertEqual(
            sorted(p.name for p in (reference / "E-line-fonts").iterdir()),
            ["geometry.json", "page-001.png", "page-002.png", "page-003.png"],
        )
        self.assertEqual(list(self.corpus.rglob("*.pdf")), [])
        self.assertEqual(sorted(p.name for p in resaved.iterdir()),
                         ["E-line-exact.docx", "E-line-fonts.docx"])
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        pdf_sha256 = sha256(b"%PDF-1.7\n%%EOF\n")
        self.assertIn(
            "| reference/word-rules/E-line-fonts/ | word-rules/E-line-fonts.docx, re-saved by "
            "Word as resaved/word-rules/E-line-fonts.docx | Microsoft Word 16.0, build 16.0.1, "
            "Windows 10.0.26100.0 (24H2) | 2026-10-13 | compatibility mode 15; 3 pages; printer "
            "Microsoft Print to PDF; fonts Word substituted: none; w:compat settings Word "
            "dropped from the re-saved copy: none; style and numbering properties of the "
            "re-saved copy: 0 dropped, 0 added, 0 changed (listed in geometry.json); paragraph "
            "styles of the re-saved copy changed: 0 (listed in geometry.json); fields as saved; "
            "PDF not "
            f"committed, SHA-256 {pdf_sha256}; rasters and geometry by poppler 26.01.0 at 110 dpi, "
            "grey; fonts the PDF does not embed, rasterized with the maintainer's installed "
            f"copies: Garamond (Garamond, Version 2.40, SHA-256 {sha256(self.garamond)}) |",
            sources,
        )

    def test_refuses_a_poppler_of_another_major_version(self):
        # pdftotext 24.02 reads letters drawn over each other otherwise than the 26.x with
        # which our PDFs are read (#571).
        for version in ("24.02.0", "25.12.0", "27.01.0", "2.26.0", "260.1", "unknown", ""):
            with self.subTest(version=version):
                self.poppler = version
                message = self.refused()
                self.assertEqual(
                    message,
                    "references are read with poppler 26, the version CI reads our PDFs with, "
                    f"not with {version}",
                )
                self.assertEqual(self.refused(dry_run=True), message)

    def test_records_the_version_that_read_the_reference(self):
        for version in ("26.01.0", "26.11.0"):
            with self.subTest(version=version):
                self.poppler = version
                self.run_import()
                folder = self.corpus / "reference" / "word-rules" / "E-line-fonts"
                geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
                self.assertEqual(geometry["made_with"], f"pdftotext {version} -bbox-layout")
                self.assertIn(f"; rasters and geometry by poppler {version} at 110 dpi",
                              (self.corpus / "SOURCES.md").read_text(encoding="utf-8"))

    def versions(self, status=0, **printed):
        """Replaces the tools by ones that print this to stderr, or fail to start with it."""
        def run(args, **_):
            (tool, flag) = args
            self.assertEqual(flag, "-v")
            if isinstance(printed[tool], OSError):
                raise printed[tool]
            return subprocess.CompletedProcess(args, status, b"", printed[tool])
        return mock.patch.object(importer.subprocess, "run", run)

    def test_the_version_is_of_pdftotext_and_pdftoppm_alike(self):
        versions = self.versions
        new, old = b"version 26.01.0\nCopyright", b"version 24.02.0\nCopyright"
        with versions(pdftotext=b"pdftotext " + new, pdftoppm=b"pdftoppm " + new):
            self.assertEqual(importer.poppler_version(), "26.01.0")
        newer = b"version 26.11.0\nCopyright"
        for text, raster, said in ((old, new, ("24.02.0", "26.01.0")),
                                   (new, newer, ("26.01.0", "26.11.0")),
                                   (newer, new, ("26.11.0", "26.01.0"))):
            with self.subTest(versions=said):
                with versions(pdftotext=b"pdftotext " + text, pdftoppm=b"pdftoppm " + raster):
                    with self.assertRaises(importer.Refused) as caught:
                        importer.poppler_version()
                self.assertEqual(str(caught.exception),
                                 f"pdftotext is of poppler {said[0]}, but pdftoppm of poppler "
                                 f"{said[1]}")
        with versions(pdftotext=b"no version", pdftoppm=b"no version"):
            self.assertEqual(importer.poppler_version(), "unknown")
        # Some versions end with a status of their own after printing it.
        with versions(status=99, pdftotext=b"pdftotext " + new, pdftoppm=b"pdftoppm " + new):
            self.assertEqual(importer.poppler_version(), "26.01.0")

    def test_refuses_a_poppler_tool_that_does_not_run(self):
        works = b"pdftotext version 26.01.0"
        missing = FileNotFoundError(2, "No such file or directory")
        denied = PermissionError(13, "Permission denied")
        library = b"error while loading shared libraries: libpoppler.so.157\n"
        for status, printed, message in (
                (0, (missing, works), "pdftotext is not installed (apt install poppler-utils)"),
                (0, (works, missing), "pdftoppm is not installed (apt install poppler-utils)"),
                (0, (works, denied), "pdftoppm cannot be started: Permission denied"),
                (127, (works, library), "pdftoppm -v failed with exit status 127: "
                                        "error while loading shared libraries: libpoppler.so.157"),
                (1, (works, b""), "pdftoppm -v failed with exit status 1"),
                (-11, (works, b""), "pdftoppm -v was killed by SIGSEGV"),
                (-15, (works, b"out of memory\n"), "pdftoppm -v was killed by SIGTERM: "
                                                   "out of memory"),
                (-200, (works, b" \n"), "pdftoppm -v was killed by signal 200")):
            with self.subTest(message=message):
                with self.versions(status, pdftotext=printed[0], pdftoppm=printed[1]):
                    with self.assertRaises(importer.Refused) as caught:
                        importer.poppler_version()
                self.assertEqual(str(caught.exception), message)

    def test_says_how_a_tool_failed_on_a_file(self):
        for status, printed, message in (
                (3, b"pdf.pdf: not a PDF file\n", "failed with exit status 3: pdf.pdf: not a PDF file"),
                (1, b"", "failed with exit status 1"),
                (-11, b"", "was killed by SIGSEGV")):
            with self.subTest(message=message):
                failed = subprocess.CalledProcessError(status, ["pdfinfo"], b"", printed)
                with mock.patch.object(importer.subprocess, "run", side_effect=failed):
                    with self.assertRaises(importer.Refused) as caught:
                        importer.TOOLS.info(Path("pdf.pdf"))
                self.assertEqual(str(caught.exception), f"pdfinfo pdf.pdf {message}")

    def test_rasters_are_grey_pngs_of_each_page(self):
        self.run_import()
        pages = self.corpus / "reference" / "word-rules" / "E-line-fonts"
        for number in (1, 2, 3):
            width, height, per_metre, pixels = png_pixels(
                (pages / f"page-{number:03}.png").read_bytes()
            )
            self.assertEqual((width, height, pixels), (4, 2, pixels_of(number)))
            self.assertEqual(per_metre, (4331, 4331, 1))  # 110 dpi

    def test_geometry_holds_pages_lines_words_and_word_page_breaks(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        # Word marks a page break before the first line of the first paragraph, and one in
        # the middle of the third paragraph, after "Cambria 11 pt, line 01: ...gjpqy".
        first = b'<w:t xml:space="preserve">Calibri 11 pt, line 01'
        third = b'<w:t xml:space="preserve">Cambria 11 pt, line 02'
        self.change_resaved(record, {"word/document.xml": [
            (first, b"<w:lastRenderedPageBreak/>" + first),
            (third, b"<w:lastRenderedPageBreak/>" + third),
        ]})
        self.run_import()
        text = (self.corpus / "reference" / "word-rules" / doc.name / "geometry.json").read_text(
            encoding="utf-8"
        )
        geometry = json.loads(text)
        self.assertEqual(text, importer.geometry_text(geometry))
        self.assertEqual(geometry["page_count"], 3)
        self.assertEqual(geometry["document"], f"word-rules/{doc.name}.docx")
        self.assertEqual(geometry["fonts_not_embedded"], ["Garamond"])
        page = geometry["pages"][0]
        self.assertEqual((page["number"], page["width"], page["height"]), (1, 595.32, 841.92))
        self.assertEqual(page["lines"][0]["text"], "Case one")
        self.assertEqual(page["lines"][0]["box"], [72.024, 79.82, 135.0, 90.86])
        self.assertEqual(
            page["lines"][0]["words"][1], {"text": "one", "box": [95.429, 79.82, 135.0, 90.86]}
        )
        first, third = geometry["page_breaks"]
        self.assertEqual((first["paragraph"], first["offset"], first["text_before"]), (0, 0, ""))
        self.assertTrue(first["text_after"].startswith("Calibri 11 pt, line 01"))
        line = "Cambria 11 pt, line 01: Hamburgefonts gjpqy"
        self.assertEqual((third["paragraph"], third["offset"]), (2, len(line)))
        self.assertEqual(third["text_before"], line[-30:])
        self.assertTrue(third["text_after"].startswith("Cambria 11 pt, line 02"))

    def test_the_reference_s_pages_decide_the_next_row_s_mark(self):
        # The re-saved copy has a row whose last cell crosses from page 1 to page 2, and a
        # next row marked at its start; page 2 shows the next row right after the cell.
        doc = rules.documents()[0]
        record = self.add_result(doc)
        table = RenderedPageBreaks.NEXT_ROW.encode()
        self.change_resaved(record, {"word/document.xml": [(b"<w:body>", b"<w:body>" + table)]})
        self.bbox = bbox_of([["Helpful Instructions", "signed by each participating GSA Schedule"],
                             ["contractor", "Identify each member", "Schedule Contractors Input"],
                             []])
        self.run_import()
        geometry = json.loads((self.corpus / "reference" / "word-rules" / doc.name
                               / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual([(b["paragraph"], b["text_after"]) for b in geometry["page_breaks"]],
                         [(1, "contractor")])

    def test_importing_again_replaces_rows_and_old_pages(self):
        self.run_import()
        stale = self.corpus / "reference" / "word-rules" / "E-line-fonts" / "page-009.png"
        stale.write_bytes(b"stale")
        self.run_import()
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertEqual(sources.count("| reference/word-rules/E-line-fonts/ |"), 1)
        self.assertEqual(sources.count("| reference/word-rules/E-line-exact/ |"), 1)
        self.assertFalse(stale.exists())

    def test_records_compat_flags_word_dropped(self):
        doc = next(d for d in rules.documents() if d.name == "E-tab-hanging-noindenttab")
        record = self.add_result(doc)
        self.change_resaved(record, {"word/settings.xml": [
            (b"<w:doNotUseIndentAsNumberingTabStop/>", b""),
        ]})
        self.run_import()
        folder = self.corpus / "reference" / "word-rules" / doc.name
        geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["compat_flags_dropped"], ["doNotUseIndentAsNumberingTabStop"])
        self.assertEqual(geometry["compat_flags_added"], [])
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertIn(
            "w:compat settings Word dropped from the re-saved copy: "
            "doNotUseIndentAsNumberingTabStop;",
            sources,
        )

    def test_records_style_numbering_and_paragraph_style_changes(self):
        # #297: what Word drops, adds and changes in the styles and the numbering of the copy
        # it re-saves, and the paragraph styles it writes, go into geometry.json, the
        # SOURCES.md row and the import's summary.
        doc = next(d for d in rules.documents() if d.name == "E-list-label-format")
        record = self.add_result(doc)
        self.change_resaved(record, {
            "word/styles.xml": [
                # The name is the user interface's: losing it changes nothing. The size is new.
                (b'<w:style w:type="paragraph" w:customStyle="1" w:styleId="BoldStyle">'
                 b'<w:name w:val="BoldStyle"/><w:basedOn w:val="Normal"/><w:rPr><w:b/><w:bCs/>'
                 b'</w:rPr></w:style>',
                 b'<w:style w:type="paragraph" w:customStyle="1" w:styleId="BoldStyle">'
                 b'<w:basedOn w:val="Normal"/><w:rPr><w:b/><w:bCs/><w:sz w:val="24"/>'
                 b'</w:rPr></w:style>'),
                (b'<w:style w:type="paragraph" w:default="1" w:styleId="Normal">',
                 b'<w:style w:type="paragraph" w:styleId="Normal">'),
            ],
            "word/numbering.xml": [
                (b'<w:pStyle w:val="LabelParaOneWay"/>', b""),
                # Word numbers definitions and instances again; the nsid stays.
                (b'w:abstractNumId="0"><w:nsid w:val="5C3A0101"/>',
                 b'w:abstractNumId="9"><w:nsid w:val="5C3A0101"/>'),
                (b'<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>',
                 b'<w:num w:numId="11"><w:abstractNumId w:val="9"/></w:num>'),
                (b'w:abstractNumId="1"><w:nsid w:val="5C3A0102"/><w:multiLevelType '
                 b'w:val="singleLevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt '
                 b'w:val="decimal"/><w:lvlText w:val="%1."/>',
                 b'w:abstractNumId="1"><w:nsid w:val="5C3A0102"/><w:multiLevelType '
                 b'w:val="singleLevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt '
                 b'w:val="decimal"/><w:lvlText w:val="%1)"/>'),
            ],
            "word/document.xml": [
                (b'<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/>',
                 b'<w:p><w:pPr><w:pStyle w:val="BoldStyle"/><w:numPr><w:ilvl w:val="0"/>'
                 b'<w:numId w:val="1"/>'),
            ],
        })
        checked = self.run_import()
        folder = self.corpus / "reference" / "word-rules" / doc.name
        geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["styles_changed"],
                         ["+ BoldStyle: rPr/sz val=24", "- Normal: default"])
        self.assertEqual(geometry["numbering_changed"], [
            "~ abstractNum 1 level 0: lvlText val=%1. -> %1)",
            "- abstractNum 7 level 0: pStyle val=LabelParaOneWay",
        ])
        self.assertEqual(geometry["paragraph_styles_changed"], ["paragraph 1: none -> BoldStyle"])
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertIn(
            "; style and numbering properties of the re-saved copy: 2 dropped, 1 added, 1 changed "
            "(listed in geometry.json); paragraph styles of the re-saved copy changed: 1 (listed "
            "in geometry.json); ",
            sources,
        )
        lines = importer.summary(checked, "imported")
        for line in (
            "  note: styles of the re-saved copy: - Normal: default",
            "  note: numbering of the re-saved copy: ~ abstractNum 1 level 0: lvlText val=%1. -> %1)",
            "  note: Word changed the paragraph style of paragraph 1: none -> BoldStyle",
        ):
            self.assertIn(line, lines)

    def test_the_checks_of_committed_references_read_what_the_import_writes(self):
        # A row or geometry.json the importer writes must pass test_corpus_references, or
        # the next import fails check.sh. A document with changed styles and an extra
        # paragraph in the copy gives every note its numbers.
        doc = next(d for d in rules.documents() if d.name == "E-list-label-format")
        record = self.add_result(doc)
        self.change_resaved(record, {
            "word/styles.xml": [(b'<w:style w:type="paragraph" w:default="1" w:styleId="Normal">',
                                 b'<w:style w:type="paragraph" w:styleId="Normal">')],
            "word/document.xml": [(b"</w:body>", b"<w:p/></w:body>")],
        })
        self.run_import()
        self.assertEqual(self.reference_check_failures(), [])
        geometry = json.loads((self.corpus / "reference" / "word-rules" / doc.name /
                               "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["styles_changed"], ["- Normal: default"])
        self.assertEqual(geometry["paragraph_styles_changed"][0][:22], "the re-saved copy has ")

    def with_annotations(self, annotations, catalog=None, extra=None):
        """The fake PDF with the annotations (object dictionaries) on page 1."""
        objects = {**PAGE_TREE, **(extra or {})}
        refs = []
        for n, annotation in enumerate(annotations, 200):
            objects[f"obj:{n} 0 R"] = {"value": annotation}
            refs.append(f"{n} 0 R")
        objects["obj:92 0 R"] = {"value": {"/Type": "/Page", "/Parent": "91 0 R",
                                           "/Annots": refs}}
        if catalog:
            objects["obj:90 0 R"] = {"value": {"/Type": "/Catalog", "/Pages": "91 0 R",
                                               **catalog}}
        data = {"qpdf": [{"jsonversion": 2, "maxobjectid": 12}, objects]}
        self.tools = dataclasses.replace(self.tools, objects=lambda path: json.dumps(data))

    def geometry_of(self, doc):
        return json.loads((self.corpus / "reference" / "word-rules" / doc.name /
                           "geometry.json").read_text(encoding="utf-8"))

    def test_geometry_records_the_links_and_named_destinations_of_the_pdf(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        link = {"/Type": "/Annot", "/Subtype": "/Link"}
        self.with_annotations(
            [
                {**link, "/Rect": [72, 700, 200, 714],
                 "/A": {"/S": "/URI", "/URI": "u:https://example.org/a"}},
                {**link, "/Rect": [200, 680, 72, 694],
                 "/QuadPoints": [72, 694, 200, 694, 72, 680, 200, 680],
                 "/A": {"/S": "/GoTo", "/D": ["93 0 R", "/XYZ", 72, 770, None]}},
                {**link, "/Rect": [72, 660, 200, 674], "/Dest": "u:_Toc1"},
                {**link, "/Rect": [72, 640, 200, 654], "/Dest": ["94 0 R", "/Fit"]},
                {**link, "/Rect": [72, 620, 200, 634],
                 "/A": {"/S": "/URI", "/URI": "u:file:///C:/reports/next.docx"}},
                {**link, "/Rect": [72, 600, 200, 614], "/A": {"/S": "/Launch"}},
                {"/Type": "/Annot", "/Subtype": "/Widget", "/Rect": [0, 0, 1, 1]},
            ],
            catalog={"/Names": {"/Dests": "300 0 R"}, "/Dests": {"/Old": ["92 0 R", "/XYZ", 0, 800, 0]}},
            extra={
                "obj:300 0 R": {"value": {"/Kids": ["301 0 R"]}},
                "obj:301 0 R": {"value": {"/Names": ["u:_Toc1", {"/D": ["93 0 R", "/XYZ", 90, 500, 0]},
                                                     "b:546f63", ["94 0 R", "/XYZ", None, None, 0]]}},
            },
        )
        self.run_import()
        geometry = self.geometry_of(doc)
        self.assertEqual(geometry["links"], [
            {"page": 1, "box": [72.0, 127.92, 200.0, 141.92], "uri": "https://example.org/a"},
            {"page": 1, "box": [72.0, 147.92, 200.0, 161.92],
             "quad_points": [[72.0, 147.92], [200.0, 147.92], [72.0, 161.92], [200.0, 161.92]],
             "dest": {"page": 2, "fit": "XYZ", "x": 72.0, "y": 71.92}},
            {"page": 1, "box": [72.0, 167.92, 200.0, 181.92], "dest": {"name": "_Toc1"}},
            {"page": 1, "box": [72.0, 187.92, 200.0, 201.92], "dest": {"page": 3, "fit": "Fit"}},
            # A file: URI names a folder of the machine Word ran on: only its scheme is kept.
            {"page": 1, "box": [72.0, 207.92, 200.0, 221.92], "uri": "file:"},
            {"page": 1, "box": [72.0, 227.92, 200.0, 241.92], "action": "Launch"},
        ])
        self.assertEqual(geometry["destinations"], [
            {"name": "Old", "page": 1, "fit": "XYZ", "x": 0.0, "y": 41.92},
            {"name": "Toc", "page": 3, "fit": "XYZ", "x": None, "y": None},
            {"name": "_Toc1", "page": 2, "fit": "XYZ", "x": 90.0, "y": 341.92},
        ])

    def test_a_pdf_without_links_records_none(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        self.run_import()
        geometry = self.geometry_of(doc)
        self.assertEqual((geometry["links"], geometry["destinations"]), ([], []))

    def with_page_tree(self, change):
        """The fake PDF of with_annotations, its objects changed by change(objects)."""
        tree = json.loads(self.tools.objects(None))
        change(tree["qpdf"][1])
        self.tools = dataclasses.replace(self.tools, objects=lambda path: json.dumps(tree))

    def test_links_are_measured_from_the_media_box_as_pdftotext_measures_words(self):
        # pdftotext -bbox-layout and pdftoppm measure from the MediaBox, as the importer runs
        # them, whatever the CropBox; a MediaBox off the origin moves both.
        doc = rules.documents()[0]
        self.add_result(doc)
        for boxes, expected in (
            ({"/CropBox": [10, 20, 585.32, 821.92]}, [30.0, 127.92, 40.0, 141.92]),
            ({"/MediaBox": [10, 20, 605.32, 861.92], "/CropBox": [10, 20, 585.32, 821.92]},
             [20.0, 147.92, 30.0, 161.92]),
            ({"/Rotate": 360}, [30.0, 127.92, 40.0, 141.92]),
        ):
            with self.subTest(boxes=boxes):
                self.with_annotations([{"/Subtype": "/Link", "/Rect": [30, 700, 40, 714],
                                        "/A": {"/S": "/URI", "/URI": "u:https://example.org/"}}])
                self.with_page_tree(lambda objects: objects["obj:91 0 R"]["value"].update(boxes))
                self.run_import()
                self.assertEqual(self.geometry_of(doc)["links"][0]["box"], expected)

    def test_a_turned_page_is_refused(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        for where, rotate, message in (
            ("obj:91 0 R", 90, "page 1 is turned (/Rotate 90)"),
            ("obj:93 0 R", -90, "page 2 is turned (/Rotate -90)"),
            ("obj:94 0 R", "/Ninety", "page 3 has a /Rotate that is no number"),
        ):
            with self.subTest(rotate=rotate):
                self.with_annotations([])
                self.with_page_tree(lambda objects: objects[where]["value"].update(
                    {"/Rotate": rotate}))
                with self.assertRaises(importer.Refused) as raised:
                    self.run_import()
                self.assertIn(f"cannot read the PDF's links: {message}", str(raised.exception))

    def test_a_page_tree_that_loops_is_read_once(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        self.with_annotations([{"/Subtype": "/Link", "/Rect": [0, 0, 1, 1],
                                "/A": {"/S": "/URI", "/URI": "u:https://example.org/"}}],
                              catalog={"/Names": {"/Dests": "300 0 R"}},
                              extra={"obj:300 0 R": {"value": {"/Kids": ["300 0 R"]}}})
        tree = json.loads(self.tools.objects(None))
        tree["qpdf"][1]["obj:91 0 R"]["value"]["/Kids"].append("91 0 R")
        self.tools = dataclasses.replace(self.tools, objects=lambda path: json.dumps(tree))
        self.run_import()
        geometry = self.geometry_of(doc)
        self.assertEqual([link["page"] for link in geometry["links"]], [1])
        self.assertEqual(geometry["destinations"], [])

    def test_links_naming_a_user_profile_or_without_a_rectangle_are_refused(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        for annotation, message in (
            ({"/A": {"/S": "/URI", "/URI": "u:https://example.org/Users/<name>/cv"},
              "/Rect": [0, 0, 1, 1]}, "a link of the PDF names a user profile path"),
            ({"/Dest": "b:5c55736572735c6e616d65", "/Rect": [0, 0, 1, 1]},
             "a link of the PDF names a user profile path"),
            ({"/A": {"/S": "/URI", "/URI": "u:https://example.org/"}},
             "cannot read the PDF's links: a link on page 1 has no rectangle"),
            ({"/A": {"/S": "/URI", "/URI": "u:https://example.org/"}, "/Rect": [0, 0, 1, 1],
              "/QuadPoints": [0, 0, 1, 0, 0, 1]},
             "cannot read the PDF's links: a link on page 1 has malformed /QuadPoints"),
            ({"/A": {"/S": "/URI", "/URI": "u:https://example.org/"}, "/Rect": [0, 0, 1, 1],
              "/QuadPoints": [0, 0, 1, 0, 0, 1, 1, "u:one"]},
             "cannot read the PDF's links: a link on page 1 has malformed /QuadPoints"),
            ({"/A": {"/S": "/URI"}, "/Rect": [0, 0, 1, 1]},
             "cannot read the PDF's links: a link on page 1 has a URI action without a URI"),
            ({"/A": {"/S": "/GoTo"}, "/Rect": [0, 0, 1, 1]},
             "cannot read the PDF's links: a link on page 1 goes to no destination"),
            ({"/Dest": 7, "/Rect": [0, 0, 1, 1]},
             "cannot read the PDF's links: a link on page 1 goes to no destination"),
            # A destination on an object that is none of the PDF's pages.
            ({"/Dest": ["91 0 R", "/Fit"], "/Rect": [0, 0, 1, 1]},
             "cannot read the PDF's links: a link on page 1 goes to no destination"),
            ({"/A": {"/S": "/URI", "/URI": "u:https://example.org/"}, "/Rect": [0, 0, 1, 1],
              "/QuadPoints": []},
             "cannot read the PDF's links: a link on page 1 has malformed /QuadPoints"),
        ):
            with self.subTest(message=message, annotation=annotation):
                self.with_annotations([{"/Subtype": "/Link", **annotation}])
                with self.assertRaises(importer.Refused) as raised:
                    self.run_import()
                self.assertIn(message, str(raised.exception))

    def test_named_destinations_naming_a_user_profile_or_no_destination_are_refused(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        for names, message in (
            # Only destinations that name a page are recorded, so the name needs one.
            (["u:C:\\Users\\<name>\\notes", ["92 0 R", "/Fit"]],
             "a link of the PDF names a user profile path"),
            (["u:Elsewhere", "/Another"],
             "cannot read the PDF's links: the named destination Elsewhere is not a destination"),
            (["u:Nowhere", {"/S": "/GoTo"}],
             "cannot read the PDF's links: the named destination Nowhere is not a destination"),
            (["u:Away", ["300 0 R", "/Fit"]],
             "cannot read the PDF's links: the named destination Away is not a destination"),
        ):
            with self.subTest(message=message, names=names):
                self.with_annotations([], catalog={"/Names": {"/Dests": "300 0 R"}},
                                      extra={"obj:300 0 R": {"value": {"/Names": names}}})
                with self.assertRaises(importer.Refused) as raised:
                    self.run_import()
                self.assertIn(message, str(raised.exception))

    def test_local_paths_keep_only_the_scheme_and_strings_are_no_references(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        uris = ["u:D:\\reports\\next.docx", "u:d:/reports/next.docx", "u:\\\\server\\share\\a",
                "u: FILE:///C:/reports/next.docx", "u:  D:\\reports\\next.docx",
                "u:https://example.org/a R"]
        self.with_annotations([{"/Subtype": "/Link", "/Rect": [0, 0, 1, 1],
                                "/A": {"/S": "/URI", "/URI": uri}} for uri in uris])
        self.run_import()
        self.assertEqual([link["uri"] for link in self.geometry_of(doc)["links"]],
                         ["file:", "file:", "file:", "file:", "file:", "https://example.org/a R"])

    def test_qpdf_output_without_a_page_tree_is_refused(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        no_pages = {**PAGE_TREE, "obj:90 0 R": {"value": {"/Type": "/Catalog"}}}
        no_root = {**PAGE_TREE, "trailer": {"value": {"/Size": 95}}}
        dangling = {key: value for key, value in PAGE_TREE.items() if key != "obj:91 0 R"}
        short = {**PAGE_TREE, "obj:91 0 R": {"value": {
            **PAGE_TREE["obj:91 0 R"]["value"], "/Kids": ["92 0 R", "93 0 R"]}}}
        held = "the page tree of qpdf's JSON holds {} pages, not 3"
        for data, message in (({"qpdf": [{"jsonversion": 2}, {}]}, "the PDF has no trailer"),
                              ("not json", "not qpdf's JSON of a PDF"),
                              ({"qpdf": [{"jsonversion": 2}, no_pages]}, held.format(0)),
                              ({"qpdf": [{"jsonversion": 2}, no_root]}, held.format(0)),
                              ({"qpdf": [{"jsonversion": 2}, dangling]}, held.format(0)),
                              ({"qpdf": [{"jsonversion": 2}, short]}, held.format(2))):
            with self.subTest(message=message):
                text = data if isinstance(data, str) else json.dumps(data)
                self.tools = dataclasses.replace(self.tools, objects=lambda path, t=text: t)
                with self.assertRaises(importer.Refused) as raised:
                    self.run_import()
                self.assertIn(f"cannot read the PDF's links: {message}", str(raised.exception))

    def test_records_compat_settings_word_added_or_dropped(self):
        record = self.add_result(rules.documents()[0])
        hyphenation = (
            b'<w:compatSetting w:name="useWord2013TrackBottomHyphenation" '
            b'w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>'
        )
        self.change_resaved(record, {"word/settings.xml": [
            (b"</w:compat>", hyphenation + b"</w:compat>"),
            (b'<w:compatSetting w:name="enableOpenTypeFeatures" '
             b'w:uri="http://schemas.microsoft.com/office/word" w:val="1"/>', b""),
        ]})
        self.run_import()
        folder = self.corpus / "reference" / "word-rules" / rules.documents()[0].name
        geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["compat_flags_added"], ["useWord2013TrackBottomHyphenation=1"])
        self.assertEqual(geometry["compat_flags_dropped"], ["enableOpenTypeFeatures=1"])

    def test_refuses_a_resaved_copy_without_a_document_part(self):
        record = self.add_result(rules.documents()[0])
        resaved = self.results / record["resaved_file"]
        with zipfile.ZipFile(resaved) as archive:
            parts = [(i.filename, archive.read(i)) for i in archive.infolist()]
        with zipfile.ZipFile(resaved, "w") as archive:
            for name, data in parts:
                if name != "word/document.xml":
                    archive.writestr(name, data)
        record["resaved_sha256"] = sha256(resaved.read_bytes())
        self.save_record(record)
        self.assertIn("cannot read a package", self.refused())

    def test_refuses_an_image_pdftoppm_should_not_write(self):
        original = self.raster
        for image in (b"P6\n1 1\n255\n\x00\x00\x00", b"P5\n1 1\n65535\n\x00\x00"):
            with self.subTest(image=image[:2]):

                def unexpected(pdf, directory, image=image):
                    pages = original(pdf, directory)
                    pages[0].write_bytes(image)
                    return pages

                self.tools = importer.Tools(**{**self.tools.__dict__, "raster": unexpected})
                self.assertIn("pdftoppm wrote an unexpected image", self.refused())

    def test_rasterizes_a_copy_with_the_fonts_the_pdf_does_not_embed(self):
        self.run_import()
        self.assertEqual(self.rasterized, ["embedded.pdf", "embedded.pdf"])
        source, update, data = self.updates[0]
        self.assertTrue(source.endswith(".pdf") and source != "embedded.pdf")
        header, objects = update["qpdf"]
        self.assertEqual((header["jsonversion"], header["maxobjectid"]), (2, 13))
        # Garamond's descriptor gains the file, keeps everything else; Calibri's, which
        # embeds a font already, is not touched.
        self.assertEqual(
            objects["obj:12 0 R"]["value"],
            {"/Type": "/FontDescriptor", "/FontName": "/Garamond", "/Flags": 32,
             "/Ascent": 891, "/FontFile2": "13 0 R"},
        )
        self.assertEqual(objects["obj:13 0 R"]["stream"]["dict"], {"/Length1": len(self.garamond)})
        self.assertEqual(data, {"obj:13 0 R": self.garamond})
        self.assertEqual(sorted(objects), ["obj:12 0 R", "obj:13 0 R"])

    def test_a_cff_font_is_embedded_as_opentype(self):
        noto = sfnt("Garamond", "Garamond", "Version 3", cff=True)
        (self.font_dir / "GARA.TTF").unlink()
        (self.font_dir / "Garamond.otf").write_bytes(noto)
        self.run_import()
        objects = self.updates[0][1]["qpdf"][1]
        self.assertEqual(objects["obj:12 0 R"]["value"]["/FontFile3"], "13 0 R")
        self.assertNotIn("/FontFile2", objects["obj:12 0 R"]["value"])
        self.assertEqual(objects["obj:13 0 R"]["stream"]["dict"], {"/Subtype": "/OpenType"})
        self.assertEqual(self.updates[0][2], {"obj:13 0 R": noto})

    def test_geometry_names_the_font_file_by_version_and_hash_not_by_path(self):
        self.run_import()
        folder = self.corpus / "reference" / "word-rules" / "E-line-fonts"
        geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["fonts_not_embedded"], ["Garamond"])
        self.assertEqual(
            geometry["fonts_rasterized_with"],
            [{"font": "Garamond", "full_name": "Garamond", "version": "Version 2.40",
              "sha256": sha256(self.garamond)}],
        )
        written = (folder / "geometry.json").read_text(encoding="utf-8")
        written += (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        for secret in (str(self.font_dir), str(self.temp), "GARA.TTF"):
            self.assertNotIn(secret, written)

    def test_refuses_a_font_no_font_folder_has(self):
        message = self.refused(font_dirs=[])
        self.assertIn("Garamond is not embedded in the PDF", message)
        self.assertIn("--font-dir", message)
        (self.font_dir / "GARA.TTF").write_bytes(sfnt("Garamond-Bold"))
        self.assertIn("Garamond is not embedded in the PDF", self.refused())

    def test_a_dry_run_checks_the_fonts_but_embeds_nothing(self):
        self.assertIn("Garamond is not embedded", self.refused(dry_run=True, font_dirs=[]))
        self.run_import(dry_run=True)
        self.assertEqual((self.updates, self.rasterized), ([], []))

    def test_refuses_different_fonts_of_the_same_name(self):
        (self.font_dir / "gara2.ttf").write_bytes(self.garamond)  # the same font twice is fine
        self.run_import()
        shutil.rmtree(self.corpus / "reference")
        (self.font_dir / "gara3.ttf").write_bytes(sfnt("Garamond", "Garamond", "Version 2.41"))
        message = self.refused()
        self.assertIn("different fonts of that name: GARA.TTF, gara2.ttf, gara3.ttf", message)

    def test_refuses_a_style_word_synthesizes(self):
        self.pdffonts = PDFFONTS.replace("Garamond          ", "Garamond,Bold     ")
        self.assertIn("Garamond,Bold: Word names a style it synthesizes", self.refused())

    def test_refuses_a_copy_that_still_does_not_embed_the_font(self):
        self.copy_fonts = PDFFONTS
        self.assertIn("still not embedded after embedding: Garamond", self.refused())

    def test_refuses_a_font_name_that_would_break_the_row(self):
        (self.font_dir / "GARA.TTF").write_bytes(sfnt("Garamond", "Gara|mond"))
        self.assertIn("unexpected name or version in GARA.TTF", self.refused())

    def test_a_face_of_a_collection_is_cut_out(self):
        (self.font_dir / "GARA.TTF").unlink()
        (self.font_dir / "fonts.ttc").write_bytes(
            collection(("Other", "Other", "Version 1"), ("Garamond", "Garamond", "Version 2.40"))
        )
        self.run_import()
        data = self.updates[0][2]["obj:13 0 R"]
        # The cut-out face is a font of its own with the face's tables.
        (self.temp / "cut.ttf").write_bytes(data)
        (face,) = importer.font_faces(self.temp / "cut.ttf")
        self.assertEqual((face.postscript, face.collection, face.cff), ("Garamond", False, False))
        folder = self.corpus / "reference" / "word-rules" / "E-line-fonts"
        geometry = json.loads((folder / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["fonts_rasterized_with"][0]["face_in_collection"], 1)

    def test_refuses_a_font_part_that_no_font_table_entry_leads_to(self):
        record = self.add_result(rules.documents()[0])
        resaved = self.results / record["resaved_file"]
        with zipfile.ZipFile(resaved, "a") as archive:
            archive.writestr("word/fonts/font1.odttf", b"font")
        self.change_resaved(record, {"word/fontTable.xml": [
            (b'<w:font w:name="Calibri"/>',
             b'<w:font w:name="Calibri"><w:embedRegular w:fontKey="{0}" r:id="rId1" '
             b'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"/>'
             b"</w:font>"),
        ]})
        message = self.refused()
        self.assertIn("word/fonts/font1.odttf is an embedded font that no font table entry "
                      "names", message)
        self.assertIn("word/fontTable.xml: the embedRegular of 'Calibri' names no font "
                      "relationship of its part", message)

    def embedded_font_result(self):
        doc = next(d for d in rules.documents() if d.name == "E-embedded-font")
        return doc, self.add_result(doc)

    def test_imports_a_copy_that_embeds_an_ofl_test_font_and_names_it(self):
        # Word's copy embeds the test font the input embeds, as the input does.
        doc, record = self.embedded_font_result()
        self.run_import()
        resaved = self.corpus / "resaved" / "word-rules" / f"{doc.name}.docx"
        self.assertEqual(resaved.read_bytes(), rules.package(doc))
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        rows = sources.splitlines()
        (row,) = [r for r in rows if r.startswith(f"| reference/word-rules/{doc.name}/")]
        self.assertIn(
            "; fonts the re-saved copy embeds, OFL test fonts: "
            "tests/fonts/liberation/LiberationMono-Regular.ttf (SHA-256 "
            "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1)", row)
        # Rows of copies that embed nothing say nothing of embedded fonts.
        (other,) = [r for r in rows if r.startswith("| reference/word-rules/E-line-fonts/")]
        self.assertNotIn("embeds", other)

    def test_refuses_a_copy_that_embeds_another_font_naming_its_part(self):
        # A synthetic font where Word's copy has the test font, obfuscated with the same key.
        doc, record = self.embedded_font_result()
        key = rules.EMBEDDED_MONO.key
        foreign = sfnt("ForeignSans", "Foreign Sans")
        self.change_resaved(record, {"word/fonts/font1.odttf": [
            (rules.obfuscated(rules.EMBEDDED_MONO.data(), key), rules.obfuscated(foreign, key)),
        ]})
        message = self.refused()
        self.assertIn(
            "word/fonts/font1.odttf, the embedRegular of 'Liberation Mono', is not one of the "
            f"OFL test fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(foreign)})", message)
        self.assertFalse((self.corpus / "resaved").exists())

    def test_refuses_a_copy_with_a_foreign_font_under_another_name(self):
        # The check by content: a synthetic font, obfuscated, as a picture the copy names
        # nowhere.
        doc, record = self.embedded_font_result()
        foreign = rules.obfuscated(sfnt_of("ForeignSans"), rules.EMBEDDED_MONO.key)
        resaved = self.results / record["resaved_file"]
        with zipfile.ZipFile(resaved, "a") as archive:
            archive.writestr("word/media/image9.png", foreign)
        record["resaved_sha256"] = sha256(resaved.read_bytes())
        self.save_record(record)
        self.assertIn(f"{doc.name}.docx: word/media/image9.png holds a font that is none of the "
                      "OFL test fonts THIRD-PARTY-NOTICES.md names", self.refused())
        self.assertFalse((self.corpus / "resaved").exists())

    def test_refuses_a_copy_that_names_a_font_part_twice(self):
        # A dict of the parts would keep one entry of a repeated name and check only it,
        # while the copy is committed with both: a synthetic foreign font, obfuscated with the
        # document's key, beside the test font, in either order, under Word's name or under
        # one that a reader takes for it (percent-encoded, with backslashes, with a leading
        # slash), which changes both the folder and the extension.
        doc, record = self.embedded_font_result()
        key = rules.EMBEDDED_MONO.key
        foreign = rules.obfuscated(sfnt("ForeignSans", "Foreign Sans"), key)
        resaved = self.results / record["resaved_file"]
        font = "word/fonts/font1.odttf"
        spellings = (font, "%77ord/fonts/font1.odtt%66", "word\\fonts\\font1.odtt%66",
                     "/word/fonts/font1.odtt%66", "word%5Cfonts%5Cfont1.odtt%66")
        for spelling in spellings:
            for order in ("foreign first", "foreign last"):
                with self.subTest(spelling=spelling, order=order):
                    entries = []
                    for name, data in rules.parts(doc):
                        if name == font and order == "foreign first":
                            entries += [(spelling, foreign), (name, data)]
                        elif name == font:
                            entries += [(name, data), (spelling, foreign)]
                        else:
                            entries.append((name, data))
                    with warnings.catch_warnings():
                        warnings.simplefilter("ignore")  # zipfile warns of a repeated name
                        with zipfile.ZipFile(resaved, "w") as archive:
                            for name, data in entries:
                                archive.writestr(name, data)
                    # The names as the ZIP holds them (zipfile on Windows writes a backslash
                    # as a slash).
                    with zipfile.ZipFile(resaved) as archive:
                        first, second = [n for n in archive.namelist()
                                         if importer.part_key(n) == font]
                    also = "" if first == second else f", also as {second}"
                    record["resaved_sha256"] = sha256(resaved.read_bytes())
                    self.save_record(record)
                    message = self.refused()
                    self.assertIn(f"{doc.name}.docx: cannot read a package: {resaved.name} "
                                  f"names the entry {first} twice{also}", message)
                    self.assertFalse((self.corpus / "resaved").exists())

    MONO = "tests/fonts/liberation/LiberationMono-Regular.ttf"
    MONO_SHA256 = "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1"

    def word_reembedded_result(self, key=NEW_KEY, font=None):
        """E-embedded-font's result whose re-saved copy holds Liberation Mono as Word embeds it
        again (as_word_embeds with Word's names), or font, obfuscated with key, which the font
        table gives (None: stored plain, without a key)."""
        doc, record = self.embedded_font_result()
        mono = rules.EMBEDDED_MONO.data()
        if font is None:
            font = as_word_embeds(mono, name_table_of(renamed_records(font_table(mono, b"name"))))
        old = rules.EMBEDDED_MONO.key
        stored = rules.obfuscated(mono, old)
        if key is None:
            self.change_resaved(record, {
                "word/fontTable.xml": [(f' w:fontKey="{old}"'.encode(), b"")],
                "word/fonts/font1.odttf": [(stored, font)]})
        else:
            self.change_resaved(record, {
                "word/fontTable.xml": [(old.encode(), key.encode())],
                "word/fonts/font1.odttf": [(stored, rules.obfuscated(font, key))]})
        return doc, record, font

    def reference_check_failures(self, unfit=()):
        """The failures of test_corpus_references over the corpus the import wrote, but for
        the checks this harness cannot pass (rasters of the page's size, the business
        documents) and those of unfit."""
        checks = load_checks()
        unfit = {"test_each_folder_holds_its_document_pages_and_geometry",
                 "test_every_business_document_has_a_reference_or_says_why_not", *unfit}
        names = [name for name in unittest.TestLoader().getTestCaseNames(checks.References)
                 if name not in unfit]
        self.assertGreater(len(names), 10)
        result = unittest.TestResult()
        with unittest.mock.patch.object(checks, "CORPUS", self.corpus), \
                unittest.mock.patch.object(checks, "REFERENCE", self.corpus / "reference"):
            unittest.TestSuite(checks.References(name) for name in names).run(result)
        return [f"{test}: {trace}" for test, trace in result.failures + result.errors]

    def test_imports_without_its_copy_a_reference_whose_copy_holds_a_font_word_embedded_again(
            self):
        # Word embedded Liberation Mono again with a new key, its family, unique and full
        # names renamed: the copy is refused, the reference imported without it, and an
        # earlier import's copy removed.
        doc, record, _ = self.word_reembedded_result()
        earlier = self.corpus / "resaved" / "word-rules" / f"{doc.name}.docx"
        earlier.parent.mkdir(parents=True)
        earlier.write_bytes(b"an earlier import's copy")
        lines = importer.summary(self.run_import(dry_run=True), "would import")
        self.assertIn("  note: the re-saved copy is not committed: Word embedded "
                      f"{self.MONO} again as {WORD_NAME}", lines)
        self.assertFalse((self.corpus / "reference").exists())
        self.assertTrue(earlier.exists())
        checked = self.run_import()
        self.assertEqual([len(item.reembedded) for item in checked], [1, 0, 0])
        reference = self.corpus / "reference" / "word-rules"
        self.assertEqual(sorted(p.name for p in (reference / doc.name).iterdir()),
                         ["geometry.json", "page-001.png", "page-002.png", "page-003.png"])
        geometry = json.loads((reference / doc.name / "geometry.json").read_text(encoding="utf-8"))
        self.assertEqual(geometry["document"], f"word-rules/{doc.name}.docx")
        self.assertEqual(sorted(p.name for p in (self.corpus / "resaved" / "word-rules").iterdir()),
                         ["E-line-exact.docx", "E-line-fonts.docx"])
        rows = (self.corpus / "SOURCES.md").read_text(encoding="utf-8").splitlines()
        (row,) = [r for r in rows if r.startswith(f"| reference/word-rules/{doc.name}/ ")]
        self.assertTrue(row.startswith(
            f"| reference/word-rules/{doc.name}/ | word-rules/{doc.name}.docx, re-saved by Word, "
            "copy not committed | Microsoft Word 16.0, build 16.0.1, "), row)
        self.assertTrue(row.endswith(
            f"; re-saved copy not committed (SHA-256 {record['resaved_sha256']}), as it holds "
            "OFL test fonts that Word embedded again under names of its own; font Word embedded "
            f"again in the re-saved copy: {self.MONO} (SHA-256 {self.MONO_SHA256}), with a new "
            "w:fontKey, its family, unique and full names (name IDs 1, 3 and 4) renamed to "
            f"{WORD_NAME} (ID 3 with :Subset) and head's checkSumAdjustment recomputed, every "
            "other table byte for byte the test font's |"), row)
        self.assertNotIn("fonts the re-saved copy embeds", row)
        (other,) = [r for r in rows if r.startswith("| reference/word-rules/E-line-fonts/ ")]
        self.assertIn("re-saved by Word as resaved/word-rules/E-line-fonts.docx |", other)
        self.assertNotIn("copy not committed", other)
        # The checks of committed references read the row, and fail on a copy that is there
        # after all, on a note that names no test font, and on a row that says nothing of
        # the copy.
        self.assertEqual(self.reference_check_failures(), [])
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        for what, change in (
            ("a copy", lambda: earlier.write_bytes(rules.package(doc))),
            ("another font", lambda: (self.corpus / "SOURCES.md").write_text(
                sources.replace(f"{self.MONO} (SHA-256 {self.MONO_SHA256}), with",
                                f"{self.MONO} (SHA-256 {'0' * 64}), with"), encoding="utf-8")),
            ("no note", lambda: (self.corpus / "SOURCES.md").write_text(
                sources.replace("; re-saved copy not committed (", "; re-saved copy (", 1),
                encoding="utf-8")),
            ("a cell that names the copy", lambda: (self.corpus / "SOURCES.md").write_text(
                sources.replace("re-saved by Word, copy not committed |",
                                f"re-saved by Word as resaved/word-rules/{doc.name}.docx |"),
                encoding="utf-8")),
            ("no note of the font", lambda: (self.corpus / "SOURCES.md").write_text(
                sources.replace("; font Word embedded again in the re-saved copy: ",
                                "; font: "), encoding="utf-8")),
            ("no SHA-256 of the copy", lambda: (self.corpus / "SOURCES.md").write_text(
                sources.replace(f"(SHA-256 {record['resaved_sha256']})", "(SHA-256 none)"),
                encoding="utf-8")),
        ):
            with self.subTest(what=what):
                change()
                self.assertNotEqual(self.reference_check_failures(), [])
                earlier.unlink(missing_ok=True)
                (self.corpus / "SOURCES.md").write_text(sources, encoding="utf-8")
                self.assertEqual(self.reference_check_failures(), [])

    def test_the_row_says_which_key_the_font_word_embedded_again_has(self):
        old = rules.EMBEDDED_MONO.key
        for key, lower, said in ((old, False, "with the input's w:fontKey"),
                                 (old, True, "with the input's w:fontKey"),
                                 (None, False, "stored plain"),
                                 (NEW_KEY, False, "with a new w:fontKey")):
            with self.subTest(key=key, lower=lower):
                doc, record, _ = self.word_reembedded_result(key)
                if lower:
                    # The input's key, its digits written in lower case.
                    self.change_resaved(record, {"word/fontTable.xml": [
                        (old.encode(), old.lower().encode())]})
                self.run_import()
                rows = (self.corpus / "SOURCES.md").read_text(encoding="utf-8").splitlines()
                (row,) = [r for r in rows if r.startswith(f"| reference/word-rules/{doc.name}/ ")]
                self.assertIn(f"{self.MONO} (SHA-256 {self.MONO_SHA256}), {said}, its family",
                              row)
                self.assertFalse((self.corpus / "resaved" / "word-rules" / f"{doc.name}.docx")
                                 .exists())
                if key == old and not lower:
                    # The checks of committed references take the input's key only from an
                    # input that has one.
                    self.assertEqual(self.reference_check_failures(), [])
                    rewrite(self.corpus / "word-rules" / f"{doc.name}.docx",
                            {"word/fontTable.xml": [(f' w:fontKey="{old}"'.encode(), b"")]})
                    self.assertTrue(any("the input embeds no font with a key" in failure
                                        for failure in self.reference_check_failures()))

    def test_a_font_word_embedded_again_with_any_other_problem_is_refused_as_before(self):
        mono = rules.EMBEDDED_MONO.data()
        names = font_table(mono, b"name")
        changed = bytearray(mono)
        changed[5000] ^= 1
        foreign = rules.obfuscated(sfnt_of("ForeignSans"), NEW_KEY)

        def add(record, name, data):
            resaved = self.results / record["resaved_file"]
            with zipfile.ZipFile(resaved, "a") as archive:
                archive.writestr(name, data)
            record["resaved_sha256"] = sha256(resaved.read_bytes())
            self.save_record(record)

        for what, font, problem, message in (
            ("a name in the copy", None, lambda r: self.change_resaved(r, {"docProps/core.xml": [
                (b"<dc:creator>Officewright", b"<dc:creator>John Doe")]}),
             "docProps/core.xml: creator is 'John Doe'"),
            ("a language Word added", None, lambda r: self.change_resaved(r, {
                "word/settings.xml": [(b'<w:themeFontLang w:val="en-US"',
                                       b'<w:themeFontLang w:val="xx-YY"')]}),
             "the re-saved copy names the language xx-YY"),
            ("a foreign font as a picture", None,
             lambda r: add(r, "word/media/image9.png", foreign),
             "word/media/image9.png holds a font that is none of the OFL test fonts"),
            ("a font part no entry names", None,
             lambda r: add(r, "word/fonts/font2.odttf", b"font"),
             "word/fonts/font2.odttf is an embedded font that no font table entry names"),
            ("an author in the PDF", None,
             lambda r: setattr(self, "info", "Author:          Jane Roe\nPages:           3\n"),
             "PDF Author is 'Jane Roe'"),
            ("the font changed in another table too",
             as_word_embeds(bytes(changed), name_table_of(renamed_records(names))),
             lambda r: None, ""),
            ("names Word does not give", as_word_embeds(mono, name_table_of(renamed_records(
                names, {1: "Other", 3: "Other", 4: "Other"}))), lambda r: None, ""),
        ):
            with self.subTest(what=what):
                self.info = "Producer:        Microsoft Word\nAuthor:          \nPages:           3\n"
                doc, record, font = self.word_reembedded_result(font=font)
                problem(record)
                refused = self.refused()
                self.assertIn(message, refused)
                # The copy's own font refusals, as for any font that is no test font.
                self.assertIn(f"{doc.name}.docx: ", refused)
                self.assertIn(
                    "word/fonts/font1.odttf, the embedRegular of 'Liberation Mono', is not one of "
                    f"the OFL test fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(font)})",
                    refused)
                self.assertIn("word/fonts/font1.odttf holds a font that is none of the OFL test "
                              "fonts THIRD-PARTY-NOTICES.md names", refused)
                self.assertFalse((self.corpus / "resaved").exists())

    def test_a_copy_with_the_test_font_as_it_is_and_another_problem_is_refused(self):
        doc, record = self.embedded_font_result()
        self.change_resaved(record, {"docProps/core.xml": [
            (b"<dc:creator>Officewright", b"<dc:creator>John Doe")]})
        refused = self.refused()
        self.assertIn(f"{doc.name}.docx: docProps/core.xml: creator is 'John Doe'", refused)
        self.assertNotIn("OFL test fonts", refused)
        self.assertFalse((self.corpus / "resaved").exists())

    def test_refuses_a_page_count_pdftotext_does_not_find(self):
        self.bbox = BBOX.replace('<page width="595.320000" height="841.920000"></page>', "", 1)
        self.assertIn("pdftotext found 2 pages, not 3", self.refused())

    def test_refuses_rasters_of_another_page_count_and_writes_nothing(self):
        self.raster_pages = 2
        message = self.refused()
        self.assertIn("pdftoppm wrote 2 pages, not 3", message)
        self.assertEqual((self.corpus / "SOURCES.md").read_text(encoding="utf-8"), SOURCES)

    def test_dry_run_copies_nothing(self):
        self.assertEqual(len(self.run_import(dry_run=True)), 2)
        self.assertFalse((self.corpus / "reference").exists())
        self.assertEqual((self.corpus / "SOURCES.md").read_text(encoding="utf-8"), SOURCES)

    def test_accepts_a_single_element_array_written_as_its_element(self):
        doc = rules.documents()[0]
        self.add_result(doc, fonts_missing="Aptos")
        self.run_import()
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertIn("fonts Word substituted: Aptos;", sources)

    def test_refuses_a_failed_render(self):
        self.add_result(rules.documents()[0], status="failed", error="Word exited")
        self.assertIn("status failed: Word exited", self.refused())

    def test_refuses_personal_data_found_on_windows(self):
        self.add_result(
            rules.documents()[0],
            status="privacy-failed",
            privacy_findings=["docProps/core.xml: the Office user name"],
        )
        self.assertIn("docProps/core.xml: the Office user name", self.refused())

    def test_refuses_other_bytes_than_the_committed_document(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        (self.corpus / "word-rules" / f"{doc.name}.docx").write_bytes(b"changed")
        self.assertIn("other bytes than the committed file", self.refused())

    def test_refuses_an_output_changed_after_word_wrote_it(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        (self.results / f"{doc.name}.pdf").write_bytes(b"%PDF-1.7\nchanged\n%%EOF\n")
        self.assertIn(f"{doc.name}.pdf changed after Word wrote it", self.refused())

    def test_refuses_names_in_the_resaved_document(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        resaved = self.results / record["resaved_file"]
        with zipfile.ZipFile(resaved, "a") as archive:
            app = "<Properties><Company>Example Corp</Company><Manager>Joe</Manager></Properties>"
            archive.writestr("docProps/app.xml", app)
        self.change_resaved(record, {
            "docProps/core.xml": [
                (b"<dc:creator>Officewright", b"<dc:creator>John Doe"),
                (b"<cp:lastModifiedBy>Officewright", b"<cp:lastModifiedBy>Jane Roe"),
            ],
            "word/settings.xml": [
                (b"<w:zoom", b"<!-- C:\\Users\\<name>\\Normal.dotm --><w:zoom"),
            ],
        })
        message = self.refused()
        self.assertIn("docProps/core.xml: creator is 'John Doe'", message)
        self.assertIn("docProps/core.xml: lastModifiedBy is 'Jane Roe'", message)
        self.assertIn("docProps/app.xml: Company is 'Example Corp'", message)
        self.assertIn("docProps/app.xml: Manager is 'Joe'", message)
        self.assertIn("word/settings.xml contains a user profile path", message)

    def test_refuses_a_profile_path_in_the_pdf(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        pdf = self.results / record["pdf_file"]
        pdf.write_bytes(b"%PDF-1.7\n% C:\\Users\\<name>\\file.docx\n%%EOF\n")
        record["pdf_sha256"] = sha256(pdf.read_bytes())
        self.save_record(record)
        self.assertIn("PDF contains a user profile path", self.refused())

    def test_refuses_findings_even_when_the_status_says_rendered(self):
        self.add_result(rules.documents()[0], privacy_findings=["pdf: the Windows user name"])
        self.assertIn("personal data: pdf: the Windows user name", self.refused())

    def test_refuses_a_missing_output(self):
        record = self.add_result(rules.documents()[0])
        (self.results / record["resaved_file"]).unlink()
        self.assertIn(f"{record['resaved_file']} is missing", self.refused())

    def test_refuses_a_document_that_is_not_committed(self):
        doc = rules.documents()[0]
        self.add_result(doc)
        (self.corpus / "word-rules" / f"{doc.name}.docx").unlink()
        self.assertIn("tests/corpus/word-rules/ has no such document", self.refused())

    def test_refuses_outputs_of_another_document(self):
        for key, value in (("pdf_file", "E-line-exact.pdf"),
                           ("resaved_file", "E-line-exact.resaved.docx")):
            with self.subTest(key=key):
                self.add_result(rules.documents()[0], **{key: value})
                self.assertIn(f"{key} must be 'E-line-fonts", self.refused())

    def test_refuses_a_compatibility_mode_word_did_not_keep(self):
        mode_12 = next(d for d in rules.documents() if d.name.endswith("-12"))
        self.add_result(mode_12)
        self.assertIn("Word reported compatibility mode 15, the input asks for 12", self.refused())

    def test_refuses_a_resaved_copy_in_another_mode(self):
        record = self.add_result(rules.documents()[0])
        self.change_resaved(record, {
            "word/settings.xml": [(b'w:name="compatibilityMode" w:uri="http://schemas.'
                                   b'microsoft.com/office/word" w:val="15"',
                                   b'w:name="compatibilityMode" w:uri="http://schemas.'
                                   b'microsoft.com/office/word" w:val="14"')],
        })
        self.assertIn("the re-saved copy has compatibility mode 14", self.refused())

    def test_refuses_a_resaved_copy_it_cannot_read(self):
        for part, old, new in (
            ("word/settings.xml", b'w:val="15"', b'w:val="fifteen"'),
            ("word/document.xml", b"</w:body>", b"</w:bod>"),
        ):
            with self.subTest(part=part):
                record = self.add_result(rules.documents()[0])
                self.change_resaved(record, {part: [(old, new)]})
                self.assertIn("cannot read a package", self.refused())

    def test_refuses_languages_and_number_formats_word_added(self):
        record = self.add_result(rules.documents()[0])
        self.change_resaved(record, {
            "word/settings.xml": [
                (b'<w:themeFontLang w:val="en-US"', b'<w:themeFontLang w:val="xx-YY"'),
                (b'<w:decimalSymbol w:val="."/>', b'<w:decimalSymbol w:val=","/>'),
            ],
        })
        message = self.refused()
        self.assertIn("the re-saved copy names the language xx-YY", message)
        self.assertIn("the re-saved copy has decimalSymbol ','", message)

    def test_allow_locale_accepts_them(self):
        record = self.add_result(rules.documents()[0])
        self.change_resaved(record, {
            "word/settings.xml": [
                (b'<w:listSeparator w:val=","/>', b'<w:listSeparator w:val=";"/>'),
                (b'<w:decimalSymbol w:val="."/>', b'<w:decimalSymbol w:val=","/>'),
            ],
        })
        self.assertEqual(len(self.run_import(allow_locale=True)), 2)
        # SOURCES.md names what was accepted, and only for that document.
        rows = [
            line for line in (self.corpus / "SOURCES.md").read_text(encoding="utf-8").splitlines()
            if "accepted with --allow-locale" in line
        ]
        self.assertEqual(len(rows), 1)
        self.assertIn(
            f"| reference/word-rules/{rules.documents()[0].name}/ ", rows[0]
        )
        self.assertIn(
            "accepted with --allow-locale: the re-saved copy has decimalSymbol ',', "
            "the re-saved copy has listSeparator ';'",
            rows[0],
        )

    def test_a_locale_trace_that_would_break_the_table_is_refused(self):
        record = self.add_result(rules.documents()[0])
        self.change_resaved(record, {
            "word/settings.xml": [
                (b'<w:listSeparator w:val=","/>', b'<w:listSeparator w:val="|"/>'),
            ],
        })
        self.assertIn("which would break the SOURCES.md table", self.refused(allow_locale=True))

    def test_refuses_values_that_would_break_the_table(self):
        for key, value in (("word_build", "16.0 | x"), ("rendered", "today"),
                           ("windows_display_version", "24H2|"), ("fonts_missing", ["A|B"]),
                           ("printer", "PDF|x"), ("default_printer", "a\nb")):
            with self.subTest(key=key):
                self.add_result(rules.documents()[0], **{key: value})
                self.assertIn("E-line-fonts.json", self.refused())

    def test_refuses_an_author_in_the_pdf(self):
        self.info = "Author:          Jane Roe\nPages:           3\n"
        self.assertIn("PDF Author is 'Jane Roe'", self.refused())

    def test_refuses_a_creator_in_the_xmp_metadata(self):
        self.xmp = (
            "<x:xmpmeta><rdf:RDF><rdf:Description><dc:creator><rdf:Seq>"
            "<rdf:li>Jane Roe</rdf:li></rdf:Seq></dc:creator>"
            "</rdf:Description></rdf:RDF></x:xmpmeta>"
        )
        self.assertIn("PDF XMP dc:creator is 'Jane Roe'", self.refused())

    def test_refuses_a_page_count_word_did_not_report(self):
        self.info = "Author:          \nPages:           4\n"
        self.assertIn("Word counted 3 pages, the PDF has 4", self.refused())

    def use_helvetica(self, arial=True):
        """A PDF that names Helvetica and Helvetica,Bold without embedding them."""
        columns = "TrueType          WinAnsi          no  no  no "
        listing = PDFFONTS.replace(
            f"{'Garamond':<37}{columns}     12  0\n",
            f"{'Helvetica':<37}{columns}     12  0\n{'Helvetica,Bold':<37}{columns}     14  0\n",
        )
        self.assertNotEqual(listing, PDFFONTS)
        self.pdffonts = listing
        self.copy_fonts = listing.replace("no  no  no ", "yes no  no ")
        objects = {"qpdf": [
            {"jsonversion": 2, "maxobjectid": 14},
            {
                **PAGE_TREE,
                "obj:12 0 R": {"value": {"/Type": "/FontDescriptor", "/FontName": "/Helvetica"}},
                "obj:14 0 R": {"value": {"/Type": "/FontDescriptor",
                                         "/FontName": "/Helvetica,Bold"}},
            },
        ]}
        self.tools = dataclasses.replace(self.tools, objects=lambda path: json.dumps(objects))
        self.arial = sfnt("ArialMT", "Arial", "Version 7.06")
        self.arial_bold = sfnt("Arial-BoldMT", "Arial Bold", "Version 7.06")
        if arial:
            (self.font_dir / "arial.ttf").write_bytes(self.arial)
            (self.font_dir / "arialbd.ttf").write_bytes(self.arial_bold)

    def test_helvetica_is_drawn_with_arial_as_windows_substitutes_it(self):
        self.use_helvetica()
        self.run_import()
        embedded = {}
        for _, update, data in self.updates:
            for key, value in update["qpdf"][1].items():
                if "value" in value:
                    name = value["value"]["/FontName"]
                    stream = value["value"]["/FontFile2"].replace(" 0 R", "")
                    embedded[name] = data[f"obj:{stream} 0 R"]
        self.assertEqual(embedded["/Helvetica"], self.arial)
        self.assertEqual(embedded["/Helvetica,Bold"], self.arial_bold)
        doc = rules.documents()[0]
        geometry = json.loads(
            (self.corpus / "reference" / "word-rules" / doc.name / "geometry.json")
            .read_text(encoding="utf-8")
        )
        drawn = {font["font"]: font for font in geometry["fonts_rasterized_with"]}
        self.assertEqual(
            (drawn["Helvetica"]["windows_substitute"], drawn["Helvetica"]["full_name"]),
            ("ArialMT", "Arial"),
        )
        self.assertEqual(drawn["Helvetica,Bold"]["windows_substitute"], "Arial-BoldMT")
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertIn(
            "Helvetica,Bold (drawn with Arial-BoldMT as Windows substitutes it, Arial Bold, "
            f"Version 7.06, SHA-256 {sha256(self.arial_bold)})",
            sources,
        )

    def test_helvetica_without_arial_is_refused(self):
        self.use_helvetica(arial=False)
        self.assertIn(
            "Helvetica is not embedded in the PDF, and no --font-dir folder has a font with the "
            "PostScript name ArialMT, which Windows draws it with",
            self.refused(),
        )

    def test_refuses_another_format_version(self):
        self.add_result(rules.documents()[0], script_version=1)
        self.assertIn("format 1", self.refused())

    def test_notes_another_printer_without_its_name(self):
        self.add_result(rules.documents()[0], printer="\\\\print01\\Floor 3")
        self.run_import()
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        self.assertIn("printer other than Microsoft Print to PDF, name not recorded;", sources)
        self.assertNotIn("print01", sources)

    def test_refuses_a_path_instead_of_a_file_name(self):
        for path in ("..\\elsewhere.docx", "../elsewhere.docx", "sub/E-line-fonts.docx", ".docx"):
            with self.subTest(path=path):
                self.add_result(rules.documents()[0], file=path)
                self.assertIn("file must be the name of a .docx file", self.refused())


class CompatibilityMode(unittest.TestCase):
    """compatibility_mode() reads the mode as Word does: digits as written, digits with white
    space around them as no setting (Word's reference of E-whitespace-compat), anything else
    refused."""

    URI = "http://schemas.microsoft.com/office/word"

    def parts(self, value=None):
        setting = ("" if value is None else
                   f'<w:compatSetting w:name="compatibilityMode" w:uri="{self.URI}" '
                   f'w:val="{value}"/>')
        settings = (f'<w:settings xmlns:w="{rules.W_NS}"><w:compat>{setting}</w:compat>'
                    "</w:settings>").encode()
        doc = next(d for d in rules.documents() if d.name == "E-whitespace-compat")
        parts = dict(rules.parts(doc))
        parts["word/settings.xml"] = settings
        return parts

    def test_digits_are_the_mode(self):
        for value, mode in (("15", 15), ("14", 14), ("12", 12), ("11", 11)):
            with self.subTest(value):
                self.assertEqual(importer.compatibility_mode(self.parts(value)), mode)

    def test_no_setting_is_mode_12(self):
        self.assertEqual(importer.compatibility_mode(self.parts()), 12)

    def test_digits_with_white_space_around_them_are_no_setting(self):
        for value in (" 15 ", "15 ", " 14", "&#9;15&#10;", "&#13;11"):
            with self.subTest(value):
                self.assertEqual(importer.compatibility_mode(self.parts(value)), 12)

    def test_the_rule_document_asks_for_mode_12_as_word_reads_it(self):
        doc = next(d for d in rules.documents() if d.name == "E-whitespace-compat")
        self.assertEqual(importer.compatibility_mode(dict(rules.parts(doc))), 12)

    def test_other_values_are_refused(self):
        for value in ("fifteen", "+15", "1 5", "15.0", "", "\u0661\u0665", "\u00a015"):
            with self.subTest(value):
                with self.assertRaises(ValueError):
                    importer.compatibility_mode(self.parts(value))


class RenderedPageBreaks(unittest.TestCase):
    """Within a table row each page counts once among Word's page breaks (#410). The first
    tests give the marks of Word's re-saved copies of E-table-row-split,
    E-table-row-cant-split-tall, E-table-row-split-nested and E-table-row-cant-split."""

    @staticmethod
    def document(body: str) -> dict:
        w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        xml = f'<w:document xmlns:w="{w}"><w:body>{body}</w:body></w:document>'
        return {"word/document.xml": xml.encode()}

    @staticmethod
    def p(text: str, mark: bool = False) -> str:
        # Word writes a mark at a paragraph's start in its first run, after the run's
        # properties.
        before = "<w:lastRenderedPageBreak/>" if mark else ""
        return f"<w:p><w:r><w:rPr><w:b/></w:rPr>{before}<w:t>{text}</w:t></w:r></w:p>"

    @staticmethod
    def mid(before: str, after: str) -> str:
        return (f"<w:p><w:r><w:t>{before}</w:t><w:lastRenderedPageBreak/>"
                f"<w:t>{after}</w:t></w:r></w:p>")

    def cell(self, *paragraphs: str) -> str:
        return f"<w:tc>{''.join(paragraphs)}</w:tc>"

    def row(self, *cells: str) -> str:
        return f"<w:tr>{''.join(cells)}</w:tr>"

    def breaks(self, body: str, pages: list[list[str]] | None = None) -> list[tuple[int, str]]:
        # pages: the text of each line of each page of a reference, when it has some.
        reference = None
        if pages is not None:
            reference = [{"number": n, "lines": [{"text": text} for text in lines]}
                         for n, lines in enumerate(pages, 1)]
        return [(b["paragraph"], b["text_after"])
                for b in importer.rendered_page_breaks(self.document(body), reference)]

    def test_the_cell_after_one_that_crosses_a_page_repeats_it_at_its_start(self):
        # E-table-row-split: the first cell crosses the page before "Long 18"; Word marks
        # "r3c2" at its start, though its text is on the page before, and not "r3c3".
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Long 17"), self.p("Long 18", True)),
                            self.cell(self.p("r3c2", True)), self.cell(self.p("r3c3")))
                 + self.row(self.cell(self.p("r4c1")), self.cell(self.p("r4c2")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(self.p("before") + table + self.p("after")),
                         [(2, "Long 18")])

    def test_a_row_that_starts_a_page_and_crosses_another(self):
        # E-table-row-cant-split-tall: the row starts a page at "Long 01" and crosses the
        # next at "Long 52", and "r3c2" repeats the second.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Long 01", True), self.p("Long 52", True)),
                            self.cell(self.p("r3c2", True)), self.cell(self.p("r3c3")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Long 01"), (1, "Long 52")])

    def test_a_row_that_only_starts_a_page_keeps_its_mark(self):
        # E-table-row-cant-split: Word marks the first cell alone.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Long 01", True)), self.cell(self.p("r3c2")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Long 01")])

    def test_a_nested_table_counts_once_at_each_level(self):
        # E-table-row-split-nested: the nested row "Inner 13" starts the page, and the outer
        # cell after the one holding the nested table repeats it at its start.
        inner = ("<w:tbl>"
                 + self.row(self.cell(self.p("Inner 12a")), self.cell(self.p("Inner 12b")))
                 + self.row(self.cell(self.p("Inner 13a", True)), self.cell(self.p("Inner 13b")))
                 + "</w:tbl>")
        outer = ("<w:tbl>"
                 + self.row(self.cell(self.p("Outer cell"), inner, self.p("")),
                            self.cell(self.p("Outer b", True)))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(outer), [(3, "Inner 13a")])

    def test_a_later_cell_that_crosses_a_page_the_row_starts_on_counts(self):
        # The row starts a page; only its second cell crosses into the next one, within its
        # first paragraph or at the start of its second.
        for second, crossing in ((self.cell(self.mid("ab", "cd")), (1, "cd")),
                                 (self.cell(self.p("first"), self.p("second", True)),
                                  (2, "second"))):
            with self.subTest(second=second):
                table = ("<w:tbl>" + self.row(self.cell(self.p("Name", True)), second)
                         + "</w:tbl>")
                self.assertEqual(self.breaks(table), [(0, "Name"), crossing])

    def test_a_mark_at_a_later_cell_s_start_with_none_before_it_stays(self):
        # Only a mark after an earlier cell's repeats a page; one with none before it is
        # kept, as every mark outside a table is.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("short")), self.cell(self.p("starts", True)))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(1, "starts")])

    # A row's start mark in a paragraph whose content before it shows nothing: one case for
    # each name of corpus-import.py's UNSHOWN and WRAPPERS, which share cases where one
    # element holds the other.
    MARK = "<w:r><w:rPr><w:b/></w:rPr><w:lastRenderedPageBreak/><w:t>Name</w:t></w:r>"
    FIELD_CODE = ('<w:r><w:fldChar w:fldCharType="begin"/></w:r>'
                  "<w:r><w:instrText> PAGE </w:instrText></w:r>"
                  '<w:r><w:fldChar w:fldCharType="separate"/></w:r>')
    SDT = ('<w:sdt><w:sdtPr><w:alias w:val="x"/></w:sdtPr><w:sdtEndPr><w:rPr/></w:sdtEndPr>'
           f"<w:sdtContent>{MARK}</w:sdtContent></w:sdt>")
    SMART_TAG = f'<w:smartTag w:uri="u" w:element="e"><w:smartTagPr/>{MARK}</w:smartTag>'
    CUSTOM_XML = f'<w:customXml w:element="e"><w:customXmlPr/>{MARK}</w:customXml>'
    COMMENT_END = ('<w:commentRangeEnd w:id="1"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/>'
                   '</w:rPr><w:commentReference w:id="1"/></w:r>')
    UNSHOWN_BEFORE = {
        "pPr": f'<w:pPr><w:spacing w:after="0"/></w:pPr>{MARK}',
        "rPr": MARK,
        "sdtPr": SDT, "sdtEndPr": SDT, "smartTagPr": SMART_TAG, "customXmlPr": CUSTOM_XML,
        # Word's _Hlk bookmark before a row's start (form-ec-state-aid-notification-de).
        "bookmarkStart": f'<w:bookmarkStart w:id="3" w:name="_Hlk1"/>{MARK}',
        "bookmarkEnd": f'<w:bookmarkEnd w:id="2"/>{MARK}',
        "proofErr": f'<w:proofErr w:type="spellStart"/>{MARK}',
        "commentRangeStart": f'<w:commentRangeStart w:id="1"/>{MARK}',
        # Word writes the comment's reference mark right after its range.
        "commentRangeEnd": COMMENT_END + MARK,
        "commentReference": COMMENT_END + MARK,
        "permStart": f'<w:permStart w:id="1" w:edGrp="everyone"/>{MARK}',
        "permEnd": f'<w:permEnd w:id="1"/>{MARK}',
        "moveFromRangeStart": f'<w:moveFromRangeStart w:id="1" w:name="m"/>{MARK}',
        "moveFromRangeEnd": f'<w:moveFromRangeEnd w:id="1"/>{MARK}',
        "moveToRangeStart": f'<w:moveToRangeStart w:id="2" w:name="m"/>{MARK}',
        "moveToRangeEnd": f'<w:moveToRangeEnd w:id="2"/>{MARK}',
        # The mark at the field's result: its code shows nothing.
        "fldChar": FIELD_CODE + MARK + '<w:r><w:fldChar w:fldCharType="end"/></w:r>',
        "instrText": FIELD_CODE + MARK + '<w:r><w:fldChar w:fldCharType="end"/></w:r>',
        # Deleted and moved-away text: the reference is exported without markup.
        "del": f'<w:del w:id="1" w:author="A"><w:r><w:delText>old</w:delText></w:r></w:del>{MARK}',
        "moveFrom": f'<w:moveFrom w:id="1" w:author="A"><w:r><w:t>old</w:t></w:r></w:moveFrom>{MARK}',
    }
    WRAPPED = {
        "r": MARK,
        "hyperlink": f'<w:hyperlink w:anchor="x">{MARK}</w:hyperlink>',
        "ins": f'<w:ins w:id="1" w:author="A">{MARK}</w:ins>',
        "moveTo": f'<w:moveTo w:id="1" w:author="A">{MARK}</w:moveTo>',
        "smartTag": SMART_TAG, "sdt": SDT, "sdtContent": SDT, "customXml": CUSTOM_XML,
        "fldSimple": f'<w:fldSimple w:instr=" PAGE ">{MARK}</w:fldSimple>',
        "dir": f'<w:dir w:val="rtl">{MARK}</w:dir>',
        "bdo": f'<w:bdo w:val="rtl">{MARK}</w:bdo>',
    }

    def test_each_kind_of_unshown_content_and_wrapper_has_a_case(self):
        self.assertEqual(set(self.UNSHOWN_BEFORE), importer.UNSHOWN)
        self.assertEqual(set(self.WRAPPED), importer.WRAPPERS)

    def test_a_row_start_after_what_a_paragraph_does_not_show_stays_the_start(self):
        # The second cell's crossing into the next page counts.
        for name, content in (*self.UNSHOWN_BEFORE.items(), *self.WRAPPED.items()):
            with self.subTest(name=name):
                table = ("<w:tbl>"
                         + self.row(self.cell(f"<w:p>{content}</w:p>"),
                                    self.cell(self.mid("ab", "cd")))
                         + "</w:tbl>")
                self.assertEqual(self.breaks(table), [(0, "Name"), (1, "cd")])

    def test_hidden_text_before_a_row_start_shows_nothing(self):
        # Text the run's own w:vanish hides precedes the row's start mark: the second cell's
        # crossing counts. With w:vanish off, the text shows, the mark crosses a page, and
        # the second cell's crossing is the same page.
        for value, expected in (("", [(0, "Name"), (1, "cd")]),
                                (' w:val="true"', [(0, "Name"), (1, "cd")]),
                                (' w:val="1"', [(0, "Name"), (1, "cd")]),
                                (' w:val="on"', [(0, "Name"), (1, "cd")]),
                                (' w:val="0"', [(0, "Name")]),
                                (' w:val="false"', [(0, "Name")]),
                                (' w:val="off"', [(0, "Name")])):
            with self.subTest(value=value):
                first = (f"<w:p><w:r><w:rPr><w:vanish{value}/></w:rPr><w:t>hidden</w:t></w:r>"
                         f"{self.MARK}</w:p>")
                table = ("<w:tbl>" + self.row(self.cell(first), self.cell(self.mid("ab", "cd")))
                         + "</w:tbl>")
                self.assertEqual(self.breaks(table), expected)

    def test_a_row_start_inside_hidden_text_stays_the_start(self):
        # The mark sits inside a hidden run, after its hidden text.
        first = ("<w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>x</w:t><w:lastRenderedPageBreak/>"
                 "<w:t>y</w:t></w:r><w:r><w:t>Name</w:t></w:r></w:p>")
        table = ("<w:tbl>" + self.row(self.cell(first), self.cell(self.mid("ab", "cd")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Name"), (1, "cd")])

    def test_a_run_once_hidden_by_a_tracked_change_shows(self):
        # The run's w:vanish hides it, not the one its tracked change of properties
        # (w:rPrChange) records: its text shows, the mark crosses a page, and the second
        # cell's crossing is the same page.
        first = ('<w:p><w:r><w:rPr><w:rPrChange w:id="1" w:author="A"><w:rPr><w:vanish/></w:rPr>'
                 "</w:rPrChange></w:rPr><w:t>shown</w:t></w:r>" + self.MARK + "</w:p>")
        table = ("<w:tbl>" + self.row(self.cell(first), self.cell(self.mid("ab", "cd")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Name")])

    def test_a_row_start_in_a_later_cell_after_an_empty_one_stays_the_start(self):
        table = ("<w:tbl>"
                 + self.row(self.cell("<w:p/>"), self.cell(self.p("Name", True)),
                            self.cell(self.mid("ab", "cd")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(1, "Name"), (2, "cd")])

    def test_a_mark_after_what_a_paragraph_shows_is_not_a_repeat(self):
        # The row starts a page; the second cell's first paragraph shows a picture, a line
        # break, a symbol or a field's result on that page before the mark, and its caption
        # on the next page.
        field = (self.FIELD_CODE + "<w:r><w:t>7</w:t></w:r>"
                 + '<w:r><w:fldChar w:fldCharType="end"/></w:r>')
        shown = ("<w:r><w:drawing/></w:r>", "<w:r><w:br/></w:r>",
                 '<w:r><w:sym w:font="Symbol" w:char="F041"/></w:r>', field)
        for item in shown:
            with self.subTest(item=item):
                second = f"<w:p>{item}<w:r><w:lastRenderedPageBreak/><w:t>caption</w:t></w:r></w:p>"
                table = ("<w:tbl>" + self.row(self.cell(self.p("Name", True)),
                                              self.cell(second)) + "</w:tbl>")
                self.assertEqual(self.breaks(table), [(0, "Name"), (1, "caption")])

    def test_a_later_cell_whose_first_paragraph_shows_nothing_crosses_at_its_second(self):
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Name", True)),
                            self.cell("<w:p/>", self.p("second", True)))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Name"), (2, "second")])

    def test_a_row_s_second_leading_mark_repeats_its_first(self):
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Name", True)), self.cell(self.p("Value", True)))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "Name")])

    # contract-hhs-teaming-agreement: a one-cell row crosses into page 4 at "contractor", and
    # Word marks the next row's start too, though it goes on on page 4 (#410).
    NEXT_ROW = ("<w:tbl>"
                "<w:tr><w:tc>"
                "<w:p><w:r><w:t>Helpful Instructions</w:t></w:r></w:p>"
                "<w:p><w:r><w:t>signed by each participating GSA Schedule </w:t>"
                "<w:lastRenderedPageBreak/><w:t>contractor</w:t></w:r></w:p>"
                "<w:p><w:r><w:t>Identify each member</w:t></w:r></w:p>"
                "</w:tc></w:tr>"
                "<w:tr><w:tc>"
                "<w:p><w:r><w:lastRenderedPageBreak/>"
                "<w:t>Schedule Contractors Input</w:t></w:r></w:p>"
                "</w:tc></w:tr>"
                "</w:tbl>")
    BOTH = [(1, "contractor"), (3, "Schedule Contractors Input")]

    def test_a_mark_at_the_next_row_s_start_stays_without_the_reference(self):
        # The marks alone do not tell it from a next row that starts a page of its own.
        self.assertEqual(self.breaks(self.NEXT_ROW), self.BOTH)

    def test_the_reference_shows_the_next_row_s_mark_repeats_the_page(self):
        # On the page that "contractor" starts, the next row's text follows the end of the
        # text before it, line after line (the list label "○" shows on the page only).
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule", "3 of 7"],
                 ["contractor", "○ Identify each member", "Schedule Contractors Input", "4 of 7"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), [(1, "contractor")])

    def test_the_reference_shows_the_next_row_starts_a_page(self):
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "○ Identify each member"],
                 ["Schedule Contractors Input"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), self.BOTH)

    def test_the_lines_must_follow_on_the_page_the_crossing_starts(self):
        # The page before ends with the words before the crossing, and the crossing's page
        # lacks one piece of the evidence each time: the mark stays.
        before = ["Helpful Instructions", "signed by each participating GSA Schedule"]
        cases = {
            "no line starts with the crossing's text":
                ["Identify each member", "Schedule Contractors Input"],
            "the crossing's text starts a line only below the pair":
                ["x contractor Identify each member", "Schedule Contractors Input",
                 "contractor Identify each member"],
            "a line between the cell's text and the next row's":
                ["contractor", "Identify each member", "a line between",
                 "Schedule Contractors Input"],
            "other text before the next row's":
                ["contractor", "Identify each member", "Not the Schedule Contractors Input"],
            "too little of the cell's text before the next row's":
                ["contractor", "Identify each", "Schedule Contractors Input"],
        }
        for case, page in cases.items():
            with self.subTest(case=case):
                self.assertEqual(self.breaks(self.NEXT_ROW, [before, page]), self.BOTH)
        # The words before the crossing in the middle of a line of the page before, not at
        # its end.
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule and more"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), self.BOTH)

    def test_the_last_crossing_of_the_cell_names_the_page(self):
        # The row's last cell crosses two pages; the next row goes on on the second.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.mid("one ", "two"), self.mid("three ", "four"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["one"], ["two three"], ["four", "Identify each member",
                                          "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages), [(0, "two"), (1, "four")])

    def test_a_row_that_only_starts_a_page_crosses_none(self):
        # The row before starts a page at its first cell's start and crosses none: the next
        # row's mark is no repeat of a crossing, whatever its page shows.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions", True),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["x"],
                 ["Helpful Instructions", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages),
                         [(0, "Helpful Instructions"), (2, "Schedule Contractors Input")])

    def test_copies_of_the_block_on_two_later_pages_leave_a_real_break(self):
        # The crossing shows on two pairs of pages: nothing is shown, and the mark stays.
        again = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.p("signed by each participating GSA Schedule "
                                             "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input: {{Fill-in}}")))
                 + "</w:tbl>")
        copy = ["Helpful Instructions", "signed by each participating GSA Schedule",
                "contractor", "Identify each member", "Schedule Contractors Input: {{Fill-in}}"]
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member"],
                 ["Schedule Contractors Input", "a row that cannot split"],
                 copy, copy]
        self.assertEqual(self.breaks(self.NEXT_ROW + again + again, pages), self.BOTH)

    def test_a_footer_like_the_next_row_leaves_a_real_break(self):
        # The cell ends at the bottom of its page, and the running footer that pdftotext
        # reads next begins like the next row, which starts the page after.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Confidential", True),
                                      self.p("The parties keep this agreement secret")))
                 + "</w:tbl>")
        # The page after may start with the next row or, read first, with a line of its own.
        for first in ([], ["Draft"]):
            with self.subTest(first=first):
                pages = [["Helpful Instructions", "signed by each participating GSA Schedule",
                          "Confidential 3 of 7"],
                         ["contractor", "Identify each member", "Confidential 4 of 7"],
                         [*first, "Confidential", "The parties keep this agreement secret",
                          "Confidential 5 of 7"]]
                self.assertEqual(self.breaks(table, pages),
                                 [(1, "contractor"), (3, "Confidential")])

    def test_a_footer_of_two_lines_like_the_next_row_leaves_a_real_break(self):
        # pdftotext reads the footer's text and its page number as two lines, as on the pages
        # of contract-hhs-sow-usability-testing; the next row, which starts the page after,
        # begins like the footer's text.
        footer = "U.S. Department of Health & Human Services - 200 Independence Avenue, S.W."
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("U.S. Department of Health and Human Services",
                                             True),
                                      self.p("Signature")))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule", footer,
                  "3"],
                 ["contractor", "Identify each member", footer, "4"],
                 ["U.S. Department of Health and Human Services", "Signature", footer, "5"]]
        expected = [(1, "contractor"), (3, "U.S. Department of Health and ")]
        self.assertEqual(self.breaks(table), expected)
        self.assertEqual(self.breaks(table, pages), expected)

    def test_a_page_number_like_the_next_row_s_number_leaves_a_real_break(self):
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("4", True)), self.cell(self.p("Fourth item")))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule", "3"],
                 ["contractor", "Identify each member", "4"],
                 ["4 Fourth item", "5"]]
        expected = [(1, "contractor"), (3, "4")]
        self.assertEqual(self.breaks(table), expected)
        self.assertEqual(self.breaks(table, pages), expected)

    def test_a_next_row_that_starts_the_page_after_its_header_keeps_its_mark(self):
        # The page after starts with a running header, then the next row: the next row may
        # start that page, so the line like it on the crossing's page is not taken for it.
        pages = [["Agreement", "Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["Agreement", "contractor", "Identify each member",
                  "Schedule Contractors Input"],
                 ["Agreement", "Schedule Contractors Input", "More text"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), self.BOTH)

    def test_a_next_row_below_other_lines_of_the_page_after_keeps_its_mark(self):
        # The footer of two lines begins like the next row, which starts the page after;
        # pdftotext reads that row's words there after other lines, or over short lines.
        footer = "U.S. Department of Health & Human Services - 200 Independence Avenue, S.W."
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("U.S. Department of Health and Human Services",
                                             True)),
                            self.cell(self.p("Signature")))
                 + "</w:tbl>")
        expected = [(1, "contractor"), (3, "U.S. Department of Health and ")]
        self.assertEqual(self.breaks(table), expected)
        row = ["U.S. Department of Health and Human Services", "Signature"]
        cases = {
            # The first cell narrower than the row's first four words.
            "a wrapped first line": ([], [], ["U.S. Department", "of Health and",
                                              "Human Services", "Signature"]),
            # A header row repeated on each page of the table, one line per cell as on
            # page 2 of word-rules/E-table-header-repeat.
            "a repeated header row": ([], ["Party", "Role"], row),
            # A running header of two lines.
            "a header of two lines": (["Teaming Agreement", "Draft for review"], [], row),
        }
        for case, (head, header_row, next_row) in cases.items():
            with self.subTest(case=case):
                pages = [[*head, "Helpful Instructions",
                          "signed by each participating GSA Schedule", footer, "3"],
                         [*head, *header_row, "contractor", "Identify each member", footer,
                          "4"],
                         [*head, *header_row, *next_row, footer, "5"]]
                self.assertEqual(self.breaks(table, pages), expected)

    def test_the_page_after_is_read_past_its_page_number_and_its_own_header(self):
        # The footer of two lines begins like the next row, which starts the page after.
        footer = "U.S. Department of Health & Human Services - 200 Independence Avenue, S.W."
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("U.S. Department of Health and Human Services",
                                             True)),
                            self.cell(self.p("Signature")))
                 + "</w:tbl>")
        expected = [(1, "contractor"), (3, "U.S. Department of Health and ")]
        row = ["U.S. Department of Health and Human Services", "Signature"]
        cases = {
            # A header that holds only the page number, and the title at the foot.
            "a page number on top": (["3", "4", "5"], ["Teaming Agreement"] * 3),
            # Odd and even headers: the crossing's page has the even one.
            "odd and even headers": (["Teaming Agreement", "Draft for review",
                                      "Teaming Agreement"], ["3", "4", "5"]),
        }
        for case, (top, foot) in cases.items():
            with self.subTest(case=case):
                pages = [[top[0], "Helpful Instructions",
                          "signed by each participating GSA Schedule", footer, foot[0]],
                         [top[1], "contractor", "Identify each member", footer, foot[1]],
                         [top[2], *row, footer, foot[2]]]
                self.assertEqual(self.breaks(table, pages), expected)

    def test_a_line_that_starts_one_page_and_ends_another_is_no_footer(self):
        # The next row goes on at the end of the crossing's page, and its text also begins
        # page 1: no other page ends with it, so it is no running footer, and the repeat goes.
        body = self.p("Schedule Contractors Input") + self.NEXT_ROW + self.p("More", True)
        pages = [["Schedule Contractors Input", "Helpful Instructions",
                  "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"],
                 ["More"]]
        self.assertEqual(self.breaks(body),
                         [(2, "contractor"), (4, "Schedule Contractors Input"), (5, "More")])
        self.assertEqual(self.breaks(body, pages), [(2, "contractor"), (5, "More")])

    def test_the_page_after_must_start_with_all_of_the_next_row_s_key(self):
        # The page after starts with the next row's first word only: the repeat goes.
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"],
                 ["Schedule of payments", "More text"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), [(1, "contractor")])

    def test_a_next_row_without_words_keeps_its_mark(self):
        # A line of rules is no text to find: whatever line follows the cell's text, the mark
        # stays.
        table = self.NEXT_ROW.replace("Schedule Contractors Input", "______________")
        for after in (["4 of 7"], ["a line of the page"]):
            with self.subTest(after=after):
                pages = [["Helpful Instructions", "signed by each participating GSA Schedule",
                          "3 of 7"],
                         ["contractor", "Identify each member", *after],
                         ["______________", "5 of 7"]]
                self.assertEqual(self.breaks(table, pages),
                                 [(1, "contractor"), (3, "______________")])

    def test_a_crossing_without_words_after_it_keeps_the_next_row_s_mark(self):
        # The cell crosses at the end of its text: no line can start with what follows.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule", "")))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["x", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages), [(1, ""), (2, "Schedule Contractors Input")])

    def test_a_crossing_shown_on_two_pairs_of_pages_shows_nothing(self):
        # The first pair shows the next row right after the cell, but a later copy of the
        # block crosses a page the same way: the evidence is not the cell's alone, and the
        # mark stays.
        again = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.p("signed by each participating GSA Schedule "
                                             "contractor"),
                                      self.p("Identify each member")))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"],
                 ["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member"]]
        self.assertEqual(self.breaks(self.NEXT_ROW + again, pages), self.BOTH)

    def test_a_crossing_without_words_before_it_keeps_the_next_row_s_mark(self):
        # The cell crosses at the start of its text, after an empty paragraph: no page can
        # show what ended the page before.
        table = ("<w:tbl>"
                 + self.row(self.cell("<w:p/>", self.p("contractor", True),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["x"], ["contractor", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages),
                         [(1, "contractor"), (3, "Schedule Contractors Input")])

    def test_words_are_compared_without_case_labels_or_punctuation(self):
        self.assertEqual(importer.words(" ○ Identify Each,  member. "),
                         ["identify", "each", "member"])
        self.assertEqual(importer.words("ﬁle １２"), ["file", "12"])

    def test_without_text_before_the_next_row_its_mark_stays(self):
        # The last cell of the row before crosses a page in a paragraph without text: no
        # line can show where the crossing starts or what the next row follows.
        table = ("<w:tbl>"
                 + self.row(self.cell("<w:p/>", "<w:p><w:r><w:lastRenderedPageBreak/></w:r></w:p>"))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [[], ["Header", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages), [(1, ""), (2, "Schedule Contractors Input")])

    def test_a_repeated_block_on_another_page_leaves_a_real_break(self):
        # A form repeats the block: the next row after the crossing starts page 3 (it cannot
        # split), and a later copy of the block lies wholly on page 4. Page 4 shows the
        # copy's lines in the same order, but it is not the page after the one the crossing
        # ends: the next row's mark stays.
        again = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.p("signed by each participating GSA Schedule "
                                             "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input: {{Fill-in}}")))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member"],
                 ["Schedule Contractors Input", "a row that cannot split"],
                 ["Helpful Instructions", "signed by each participating GSA Schedule",
                  "contractor", "Identify each member", "Schedule Contractors Input: {{Fill-in}}"]]
        self.assertEqual(self.breaks(self.NEXT_ROW + again, pages), self.BOTH)

    def test_the_page_before_must_end_where_the_crossing_starts(self):
        # The crossing's page follows a page whose lines do not end with the words before
        # the crossing: the mark stays.
        pages = [["Helpful Instructions", "signed by each participating"],
                 ["contractor", "○ Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), self.BOTH)

    def test_the_last_of_several_cells_crosses(self):
        # The row before has two cells; its last one crosses the page.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Name")),
                            self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)),
                            self.cell(self.p("Value")))
                 + "</w:tbl>")
        pages = [["Name Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input Value"]]
        self.assertEqual(self.breaks(table, pages), [(2, "contractor")])

    def test_the_cell_s_text_ends_at_its_last_paragraph_with_text(self):
        # An empty paragraph closes the cell; the crossing is in the cell's last paragraph
        # with text, and one word follows the mark.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      "<w:p/>"))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(table, pages), [(1, "contractor")])

    def test_texts_are_matched_by_up_to_four_words(self):
        # Only the last word of the text before the next row matches the page: the mark
        # stays. The cell's text before the crossing begins two pages before it, and its
        # last four words end the page before: the mark goes.
        pages = [["Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Name a member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), self.BOTH)
        pages = [["Helpful Instructions"], ["signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(self.NEXT_ROW, pages), [(1, "contractor")])

    def test_a_page_that_several_cells_cross_counts_once(self):
        # Three cells cross one page, each marked where it does and, after the first, at its
        # start too; the page counts once, at the first cell's mark.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.mid("a1", "a2")),
                            self.cell(self.p("b1", True), self.mid("b1", "b2")),
                            self.cell(self.p("c1", True), self.mid("c1", "c2")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "a2")])

    def test_a_page_counts_once_across_a_cell_that_does_not_cross_it(self):
        # The second cell is short: it repeats the first cell's page at its start, and the
        # third cell's crossing is the same page.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.mid("a1", "a2")), self.cell(self.p("b1", True)),
                            self.cell(self.mid("c1", "c2")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "a2")])

    def test_a_later_cell_that_crosses_more_pages_keeps_the_further_ones(self):
        table = ("<w:tbl>"
                 + self.row(self.cell(self.mid("a1", "a2")),
                            self.cell(self.p("b1", True), self.mid("b1", "b2"),
                                      self.mid("b2", "b3")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "a2"), (3, "b3")])

    def test_a_nested_row_s_repeats_do_not_count_for_the_cell_around_it(self):
        # The nested row's second cell repeats its first cell's page, so the outer first
        # cell crosses one page; the outer second cell crosses two, and its second stays.
        inner = ("<w:tbl>"
                 + self.row(self.cell(self.mid("x1", "x2")),
                            self.cell(self.p("y1", True), self.mid("y1", "y2")))
                 + "</w:tbl>")
        outer = ("<w:tbl>"
                 + self.row(self.cell(self.p("Outer"), inner),
                            self.cell(self.p("z1", True), self.mid("z1", "z2"),
                                      self.mid("z2", "z3")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(outer), [(1, "x2"), (6, "z3")])

    def test_marks_outside_tables_all_count(self):
        body = self.p("one", True) + self.mid("ab", "cd") + self.p("two", True)
        self.assertEqual(self.breaks(body), [(0, "one"), (1, "cd"), (2, "two")])

    # Character and paragraph styles that hide their runs, directly or through w:basedOn.
    STYLES = ('<w:style w:type="character" w:styleId="Hidden"><w:rPr><w:vanish/></w:rPr>'
              "</w:style>"
              '<w:style w:type="character" w:styleId="HiddenToo"><w:basedOn w:val="Hidden"/>'
              "</w:style>"
              '<w:style w:type="character" w:styleId="Shown"><w:basedOn w:val="Hidden"/>'
              '<w:rPr><w:vanish w:val="0"/></w:rPr></w:style>'
              '<w:style w:type="paragraph" w:styleId="HiddenPara"><w:rPr><w:vanish/></w:rPr>'
              "</w:style>"
              '<w:style w:type="paragraph" w:styleId="Plain"/>')

    def styled(self, body: str, styles: str, defaults: str = "") -> dict:
        w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        parts = self.document(body)
        parts["word/styles.xml"] = (f'<w:styles xmlns:w="{w}">{defaults}{styles}'
                                    "</w:styles>").encode()
        return parts

    def run_hidden(self, run: str, paragraph_properties: str = "", styles: str = STYLES,
                   defaults: str = "") -> bool:
        parts = self.styled(f"<w:p>{paragraph_properties}{run}</w:p>", styles, defaults)
        paragraph = next(importer.ElementTree.fromstring(parts["word/document.xml"])
                         .iter(f"{importer.W}p"))
        return importer.hiding(parts).hides(paragraph.find(f"{importer.W}r"), paragraph)

    def test_a_run_is_hidden_by_its_own_vanish_then_its_styles_then_the_defaults(self):
        hidden_para = '<w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>'
        default_hidden = '<w:style w:type="paragraph" w:default="1" w:styleId="Normal">' \
                         "<w:rPr><w:vanish/></w:rPr></w:style>"
        doc_defaults = "<w:docDefaults><w:rPrDefault><w:rPr><w:vanish/></w:rPr>" \
                       "</w:rPrDefault></w:docDefaults>"
        cases = {
            "no formatting": ("<w:r><w:t>x</w:t></w:r>", "", self.STYLES, "", False),
            "its own w:vanish": ("<w:r><w:rPr><w:vanish/></w:rPr></w:r>", "", self.STYLES, "",
                                 True),
            "its own w:vanish off over a hiding style":
                ('<w:r><w:rPr><w:rStyle w:val="Hidden"/><w:vanish w:val="off"/></w:rPr></w:r>',
                 "", self.STYLES, "", False),
            "its character style": ('<w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr></w:r>', "",
                                    self.STYLES, "", True),
            "the style its character style is based on":
                ('<w:r><w:rPr><w:rStyle w:val="HiddenToo"/></w:rPr></w:r>', "", self.STYLES, "",
                 True),
            "a character style that sets w:vanish off over its base":
                ('<w:r><w:rPr><w:rStyle w:val="Shown"/></w:rPr></w:r>', "", self.STYLES, "",
                 False),
            "its paragraph's style": ("<w:r/>", hidden_para, self.STYLES, "", True),
            "its character style over its paragraph's style":
                ('<w:r><w:rPr><w:rStyle w:val="Shown"/></w:rPr></w:r>', hidden_para,
                 self.STYLES, "", False),
            "a character style that sets none, over its paragraph's style":
                ('<w:r><w:rPr><w:rStyle w:val="Missing"/></w:rPr></w:r>', hidden_para,
                 self.STYLES, "", True),
            "the default paragraph style": ("<w:r/>", "", self.STYLES + default_hidden, "",
                                            True),
            "a paragraph style named over the default one":
                ("<w:r/>", '<w:pPr><w:pStyle w:val="Plain"/></w:pPr>',
                 self.STYLES + default_hidden, "", False),
            "the document's defaults": ("<w:r/>", "", self.STYLES, doc_defaults, True),
            "a paragraph style that sets none, over the document's defaults":
                ("<w:r/>", '<w:pPr><w:pStyle w:val="Plain"/></w:pPr>', self.STYLES,
                 doc_defaults, True),
            "styles based on each other":
                ('<w:r><w:rPr><w:rStyle w:val="A"/></w:rPr></w:r>', "",
                 '<w:style w:type="character" w:styleId="A"><w:basedOn w:val="B"/></w:style>'
                 '<w:style w:type="character" w:styleId="B"><w:basedOn w:val="A"/></w:style>',
                 "", False),
        }
        for case, (run, properties, styles, defaults, expected) in cases.items():
            with self.subTest(case=case):
                self.assertEqual(self.run_hidden(run, properties, styles, defaults), expected)
        # Without word/styles.xml, only a run's own w:vanish hides it.
        self.assertEqual(importer.hiding(self.document("")), importer.OWN_VANISH)

    def test_the_text_a_paragraph_shows(self):
        # Tab stops, moved-away, deleted and hidden text show no characters; a drop-down
        # form field shows its entry.
        paragraph = importer.ElementTree.fromstring(
            f'<w:p xmlns:w="{importer.W[1:-1]}">'
            '<w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>'
            "<w:r><w:t>a</w:t><w:tab/></w:r>"
            "<w:moveFrom><w:r><w:t>moved</w:t></w:r></w:moveFrom>"
            "<w:del><w:r><w:delText>gone</w:delText></w:r></w:del>"
            "<w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t><w:tab/></w:r>"
            '<w:r><w:fldChar w:fldCharType="begin"><w:ffData><w:ddList>'
            '<w:listEntry w:val="one"/></w:ddList></w:ffData></w:fldChar></w:r>'
            "<w:r><w:lastRenderedPageBreak/><w:t>b</w:t></w:r></w:p>")
        text, offsets = importer.paragraph_text(paragraph)
        self.assertEqual(text, "a\toneb")
        self.assertEqual(list(offsets.values()), [5])

    def test_a_drop_down_shows_the_entry_it_names(self):
        def field(choices: str) -> importer.ElementTree.Element:
            return importer.ElementTree.fromstring(
                f'<w:fldChar xmlns:w="{importer.W[1:-1]}" w:fldCharType="begin"><w:ffData>'
                f'<w:ddList>{choices}<w:listEntry w:val="one"/><w:listEntry w:val="two"/>'
                "</w:ddList></w:ffData></w:fldChar>")

        cases = {
            "": "one",
            '<w:result w:val="1"/>': "two",
            '<w:default w:val="1"/>': "two",
            '<w:result w:val="0"/><w:default w:val="1"/>': "one",
            '<w:result w:val="2"/>': "",
            '<w:result w:val="-1"/>': "",
            '<w:result w:val="x"/>': "one",
        }
        for choices, expected in cases.items():
            with self.subTest(choices=choices):
                self.assertEqual(importer.drop_down_text(field(choices)), expected)
        check_box = importer.ElementTree.fromstring(
            f'<w:fldChar xmlns:w="{importer.W[1:-1]}" w:fldCharType="begin"><w:ffData>'
            "<w:checkBox/></w:ffData></w:fldChar>")
        self.assertEqual(importer.drop_down_text(check_box), "")

    def test_offsets_and_texts_count_what_the_paragraph_shows(self):
        body = ('<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>'
                '<w:r><w:t>a</w:t></w:r><w:moveFrom><w:r><w:t>moved</w:t></w:r></w:moveFrom>'
                '<w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr><w:t>hidden</w:t></w:r>'
                "<w:r><w:lastRenderedPageBreak/><w:t>b</w:t></w:r></w:p>")
        breaks = importer.rendered_page_breaks(self.styled(body, self.STYLES))
        self.assertEqual(breaks, [{"paragraph": 0, "offset": 1, "text_before": "a",
                                   "text_after": "b"}])

    def test_a_mark_inside_deleted_or_moved_away_text_starts_its_cell(self):
        # word-rules/E-row-break-revisions: Word marks the second cell's start inside the
        # text it deleted or moved away, which the reference does not show, so the second
        # cell's crossing is the page the first cell crossed. Inserted text shows, and Word
        # marks it the same way.
        for name, start in (("del", "<w:del><w:r><w:lastRenderedPageBreak/>"
                                    "<w:delText>Deleted </w:delText></w:r></w:del>"),
                            ("moveFrom", "<w:moveFrom><w:r><w:lastRenderedPageBreak/>"
                                         "<w:t>Moved </w:t></w:r></w:moveFrom>"),
                            ("ins", "<w:ins><w:r><w:lastRenderedPageBreak/>"
                                    "<w:t>Inserted </w:t></w:r></w:ins>")):
            with self.subTest(name=name):
                second = f"<w:p>{start}<w:r><w:t>Second</w:t></w:r></w:p>"
                table = ("<w:tbl>"
                         + self.row(self.cell(self.p("First 17"), self.p("First 18", True)),
                                    self.cell(second, self.p("Second 17", True)))
                         + "</w:tbl>")
                self.assertEqual(self.breaks(table), [(1, "First 18")])

    def test_text_a_style_hides_before_a_mark_shows_nothing(self):
        # Hidden through a character style or the paragraph's style, the text before the
        # second cell's mark shows nothing: the mark starts the cell and repeats the page.
        for name, second in (
            ("character style", '<w:p><w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr>'
                                "<w:t>x</w:t></w:r>" + self.MARK + "</w:p>"),
            ("paragraph style", '<w:p><w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>'
                                "<w:r><w:t>x</w:t></w:r>"
                                "<w:r><w:lastRenderedPageBreak/></w:r></w:p>"),
        ):
            with self.subTest(name=name):
                table = ("<w:tbl>"
                         + self.row(self.cell(self.mid("ab", "cd")),
                                    self.cell(second, self.mid("ef", "gh")))
                         + "</w:tbl>")
                breaks = importer.rendered_page_breaks(self.styled(table, self.STYLES))
                self.assertEqual([(b["paragraph"], b["text_after"]) for b in breaks],
                                 [(0, "cd")])
        # Without the styles, the text shows: the mark is a crossing of the second cell.
        table = ("<w:tbl>"
                 + self.row(self.cell(self.mid("ab", "cd")),
                            self.cell('<w:p><w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr>'
                                      "<w:t>x</w:t></w:r>" + self.MARK + "</w:p>",
                                      self.mid("ef", "gh")))
                 + "</w:tbl>")
        self.assertEqual(self.breaks(table), [(0, "cd"), (2, "gh")])

    def test_a_drop_down_before_a_mark_shows(self):
        # A drop-down form field shows its entry: a mark after it is a crossing of the first
        # cell, not the row's start, and the second cell's crossing is the same page; a check
        # box shows nothing of the field's text, and the mark starts the row.
        drop_down = ('<w:r><w:fldChar w:fldCharType="begin"><w:ffData><w:ddList>'
                     '<w:listEntry w:val="First choice"/></w:ddList></w:ffData></w:fldChar></w:r>'
                     "<w:r><w:instrText> FORMDROPDOWN </w:instrText></w:r>"
                     '<w:r><w:fldChar w:fldCharType="separate"/></w:r>'
                     '<w:r><w:fldChar w:fldCharType="end"/></w:r>')
        for content, expected in ((drop_down, [(0, "Name")]),
                                  (self.FIELD_CODE.replace("PAGE", "FORMCHECKBOX"),
                                   [(0, "Name"), (1, "cd")])):
            with self.subTest(content=content[:40]):
                table = ("<w:tbl>"
                         + self.row(self.cell(f"<w:p>{content}{self.MARK}</w:p>"),
                                    self.cell(self.mid("ab", "cd")))
                         + "</w:tbl>")
                self.assertEqual(self.breaks(table), expected)

    # word-rules/E-row-break-fields, case 01: every cell of the row crosses page 1, and the
    # next row goes on on page 2 below them. pdftotext reads page 1 across the cells, line by
    # line, and page 2 down each cell in turn, the next row's first cell below the first.
    EVERY_CELL = ("<w:tbl>"
                  "<w:tr><w:tc>"
                  "<w:p><w:r><w:t>First cell 16</w:t></w:r></w:p>"
                  "<w:p><w:r><w:t>First cell 17</w:t></w:r></w:p>"
                  "<w:p><w:r><w:lastRenderedPageBreak/><w:t>First cell 18</w:t></w:r></w:p>"
                  "<w:p><w:r><w:t>First cell 19</w:t></w:r></w:p>"
                  "</w:tc><w:tc>"
                  "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Second cell</w:t></w:r></w:p>"
                  "<w:p><w:r><w:t>Second cell 17</w:t></w:r></w:p>"
                  "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Second cell 18</w:t></w:r></w:p>"
                  "</w:tc></w:tr>"
                  "<w:tr><w:tc>"
                  "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>"
                  "</w:tc><w:tc><w:p><w:r><w:t>Beside</w:t></w:r></w:p></w:tc></w:tr>"
                  "</w:tbl>")
    EVERY_CELL_PAGES = [["Case 01", "First cell 16", "Second cell", "First cell 17",
                         "Second cell 17"],
                        ["First cell 18", "First cell 19", "Next row", "Second cell 18",
                         "Beside"]]

    def test_the_next_row_may_follow_the_first_cell_when_every_cell_crosses(self):
        # The last cell's crossing is a repeat of the first cell's page, yet it still crosses;
        # the next row's text follows the first cell's lines, and its mark repeats the page.
        self.assertEqual(self.breaks(self.EVERY_CELL, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18")])
        # Without the reference, or with the next row on a page of its own, the mark stays.
        self.assertEqual(self.breaks(self.EVERY_CELL),
                         [(2, "First cell 18"), (7, "Next row")])
        pages = [self.EVERY_CELL_PAGES[0], ["First cell 18", "First cell 19", "Second cell 18"],
                 ["Next row", "Beside"]]
        self.assertEqual(self.breaks(self.EVERY_CELL, pages),
                         [(2, "First cell 18"), (7, "Next row")])

    def test_a_next_row_mark_needs_the_last_cell_to_cross(self):
        # Only the first cell crosses: Word marks the second cell's start, not the next
        # row's, so a mark at the next row's start is a page of its own, whatever the pages.
        table = self.EVERY_CELL.replace(
            "<w:r><w:lastRenderedPageBreak/><w:t>Second cell 18</w:t>",
            "<w:r><w:t>Second cell 18</w:t>")
        self.assertEqual(self.breaks(table, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18"), (7, "Next row")])

    def test_the_words_before_a_crossing_are_those_of_its_last_paragraph(self):
        # Page 1 is read across the cells: "Second cell" comes between "First cell 16" and
        # "First cell 17", so the four words before the first cell's crossing are not
        # together on it, yet those of its last paragraph end a line.
        self.assertEqual(self.breaks(self.EVERY_CELL, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18")])
        # A page on which they end no line shows no crossing.
        pages = [["Case 01", "First cell 16", "Second cell", "First cell 17 Second cell 17"],
                 self.EVERY_CELL_PAGES[1]]
        self.assertEqual(self.breaks(self.EVERY_CELL, pages),
                         [(2, "First cell 18"), (7, "Next row")])

    def test_the_next_row_s_text_is_what_its_first_cell_shows(self):
        # word-rules/E-row-break-hidden and -revisions: the next row's first paragraph, or
        # its first words, are hidden, deleted or moved away; the reference shows the rest.
        starts = {
            "hidden by a style": '<w:p><w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr>'
                                 "<w:lastRenderedPageBreak/><w:t>Hidden by a style </w:t></w:r>"
                                 "<w:r><w:t>Next row</w:t></w:r></w:p>",
            "a paragraph hidden by its style":
                '<w:p><w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr><w:r>'
                "<w:lastRenderedPageBreak/><w:t>A paragraph hidden by its style</w:t></w:r></w:p>"
                "<w:p><w:r><w:t>Next row</w:t></w:r></w:p>",
            "moved away": "<w:p><w:moveFrom><w:r><w:lastRenderedPageBreak/><w:t>Moved words </w:t>"
                          "</w:r></w:moveFrom><w:r><w:t>Next row</w:t></w:r></w:p>",
        }
        for case, start in starts.items():
            with self.subTest(case=case):
                table = self.EVERY_CELL.replace(
                    "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>", start)
                breaks = importer.rendered_page_breaks(
                    self.styled(table, self.STYLES),
                    [{"number": n, "lines": [{"text": text} for text in lines]}
                     for n, lines in enumerate(self.EVERY_CELL_PAGES, 1)])
                self.assertEqual([(b["paragraph"], b["text_after"]) for b in breaks],
                                 [(2, "First cell 18")])

    def test_each_copy_of_a_crossing_takes_its_own_pair_of_pages(self):
        # word-rules/E-row-break-fields repeats its table for each case: the same crossing
        # shows on two pairs of pages, and the first copy takes the first pair, the second
        # the second, so both next rows' marks repeat their pages. The pages between the
        # copies start with a case's label.
        case = [*self.EVERY_CELL_PAGES[1], "After the case"]
        pages = [self.EVERY_CELL_PAGES[0], case, ["Case 02", *self.EVERY_CELL_PAGES[0][1:]],
                 case]
        # The copies differ in the paragraph before the one that ends their pages, which
        # the words before the crossing leave out.
        body = (self.EVERY_CELL + self.p("Case 02", True)
                + self.EVERY_CELL.replace("First cell 16", "First cell 15"))
        pages[2][1] = "First cell 15"
        self.assertEqual(self.breaks(body, pages),
                         [(2, "First cell 18"), (9, "Case 02"), (12, "First cell 18")])
        # The second copy's next row starts the page after: only the first copy's mark
        # repeats a page.
        pages = [*pages[:3], [*self.EVERY_CELL_PAGES[1][:2], "Second cell 18"],
                 ["Next row", "Beside", "After the case"]]
        self.assertEqual(self.breaks(body, pages),
                         [(2, "First cell 18"), (9, "Case 02"), (12, "First cell 18"),
                          (17, "Next row")])
        # A third pair shows the crossing, where the document has two: nothing is shown.
        pages = [*pages[:4], ["Next row", "Beside", "After the case"],
                 self.EVERY_CELL_PAGES[0], case]
        self.assertEqual(self.breaks(body, pages),
                         [(2, "First cell 18"), (7, "Next row"), (9, "Case 02"),
                          (12, "First cell 18"), (17, "Next row")])

    def test_the_next_row_s_text_is_its_first_paragraph_with_words(self):
        # A short first paragraph of the next row: pdftotext reads the page across the row,
        # so the next line holds the row's other cells too, and only the first paragraph's
        # words start it (review of #533).
        table = ("<w:tbl>"
                 + self.row(self.cell(self.p("Name")),
                            self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + self.row(self.cell(self.p("Schedule", True), self.p("Contractors Input")),
                            self.cell(self.p("Value")))
                 + "</w:tbl>")
        pages = [["Name Helpful Instructions", "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Value", "Contractors Input"]]
        self.assertEqual(self.breaks(table, pages), [(2, "contractor")])
        # The first paragraph that shows words, past an empty one and one a style hides.
        start = ("<w:p><w:r><w:lastRenderedPageBreak/></w:r></w:p>"
                 '<w:p><w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>'
                 "<w:r><w:t>Hidden words</w:t></w:r></w:p>"
                 "<w:p><w:r><w:t>Next row</w:t></w:r></w:p>")
        table = self.EVERY_CELL.replace(
            "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>", start)
        self.assertEqual(self.styled_breaks(table, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18")])
        # A first paragraph that shows only a tab shows no words (re-check of #533).
        table = self.EVERY_CELL.replace(
            "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>",
            "<w:p><w:r><w:lastRenderedPageBreak/><w:tab/></w:r></w:p>"
            "<w:p><w:r><w:t>Next row</w:t></w:r></w:p>")
        self.assertEqual(self.breaks(table, self.EVERY_CELL_PAGES), [(2, "First cell 18")])

    def styled_breaks(self, body: str, pages: list[list[str]]) -> list[tuple[int, str]]:
        reference = [{"number": n, "lines": [{"text": text} for text in lines]}
                     for n, lines in enumerate(pages, 1)]
        return [(b["paragraph"], b["text_after"])
                for b in importer.rendered_page_breaks(self.styled(body, self.STYLES),
                                                       reference)]

    def test_a_crossing_in_a_nested_table_counts_once(self):
        # The outer cell's last crossing is the nested cell's: one crossing, which the
        # reference shows on one pair of pages (review of #533).
        inner = ("<w:tbl>"
                 + self.row(self.cell(self.p("Helpful Instructions"),
                                      self.mid("signed by each participating GSA Schedule ",
                                               "contractor"),
                                      self.p("Identify each member")))
                 + "</w:tbl>")
        outer = ("<w:tbl>"
                 + self.row(self.cell(self.p("Outer intro"), inner, "<w:p/>"))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["Outer intro", "Helpful Instructions",
                  "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(outer, pages), [(2, "contractor")])
        # The outer cell also crosses a page in its own text first: its last crossing is
        # still the nested cell's, and counts once (re-check of #533).
        outer = ("<w:tbl>"
                 + self.row(self.cell(self.p("Outer intro"),
                                      self.mid("Outer before the crossing ", "outer after it"),
                                      inner, "<w:p/>"))
                 + self.row(self.cell(self.p("Schedule Contractors Input", True)))
                 + "</w:tbl>")
        pages = [["Outer intro", "Outer before the crossing"],
                 ["outer after it", "Helpful Instructions",
                  "signed by each participating GSA Schedule"],
                 ["contractor", "Identify each member", "Schedule Contractors Input"]]
        self.assertEqual(self.breaks(outer, pages), [(1, "outer after it"), (3, "contractor")])

    def test_text_a_style_hides_counts_for_nothing_on_the_next_row_s_path(self):
        hidden = '<w:r><w:rPr><w:rStyle w:val="Hidden"/></w:rPr><w:t>Secret</w:t></w:r>'
        # Before the next row's mark: the mark still starts the row, and repeats the page.
        table = self.EVERY_CELL.replace(
            "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>",
            f"<w:p>{hidden}<w:r><w:lastRenderedPageBreak/><w:t>Next row</w:t></w:r></w:p>")
        self.assertEqual(self.styled_breaks(table, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18")])
        # At the end of the paragraph before a crossing, in every cell: the words before
        # the crossing are still those the page shows.
        table = self.EVERY_CELL
        for text in ("First cell 17", "Second cell 17"):
            table = table.replace(f"<w:t>{text}</w:t></w:r>", f"<w:t>{text}</w:t></w:r>{hidden}")
        self.assertEqual(self.styled_breaks(table, self.EVERY_CELL_PAGES),
                         [(2, "First cell 18")])
        # Before the only mark of the last cell, which starts the cell: that cell crosses no
        # page, so the next row's mark stays, though the first page ends with the hidden word.
        table = self.EVERY_CELL.replace(
            "<w:p><w:r><w:lastRenderedPageBreak/><w:t>Second cell</w:t></w:r></w:p>",
            f"<w:p>{hidden}<w:r><w:lastRenderedPageBreak/><w:t>Second cell</w:t></w:r></w:p>"
        ).replace("<w:r><w:lastRenderedPageBreak/><w:t>Second cell 18</w:t>",
                  "<w:r><w:t>Second cell 18</w:t>")
        pages = [[*self.EVERY_CELL_PAGES[0], "Secret"],
                 ["Second cell", *self.EVERY_CELL_PAGES[1]]]
        self.assertEqual(self.styled_breaks(table, pages),
                         [(2, "First cell 18"), (7, "Next row")])

    def test_the_row_break_rule_documents_break_where_word_s_pages_start(self):
        # The re-saved copies of batch 9 and their references: every mark left starts a
        # page (#472).
        expected = {
            "E-row-break-fields": [(58, "First cell 18"), (105, "Case 02"),
                                   (163, "First cell 18"), (210, "Case 03"),
                                   (268, "First cell 18"), (315, "Case 04"),
                                   (372, "First cell 17")],
            "E-row-break-hidden": [(58, "First cell 18"), (105, "Case 02"),
                                   (162, "First cell 17"), (212, "Case 03"),
                                   (270, "First cell 18")],
            "E-row-break-numbers": [(57, "First cell 17"), (105, "Case 02"),
                                    (164, "First cell 16"), (213, "Case 03"),
                                    (270, "First cell 17")],
            "E-row-break-revisions": [(58, "First cell 18"), (105, "Case 02"),
                                      (162, "First cell 17"), (210, "Case 03"),
                                      (268, "First cell 18"), (315, "Case 04"),
                                      (356, "Paragraph line 17")],
        }
        corpus = Path(__file__).resolve().parents[1] / "corpus"
        for name, breaks in expected.items():
            with self.subTest(name=name):
                with zipfile.ZipFile(corpus / "resaved" / "word-rules" / f"{name}.docx") as z:
                    parts = {n: z.read(n) for n in z.namelist() if n.endswith(".xml")}
                geometry = json.loads((corpus / "reference" / "word-rules" / name
                                       / "geometry.json").read_text(encoding="utf-8"))
                found = importer.rendered_page_breaks(parts, geometry["pages"])
                self.assertEqual([(b["paragraph"], b["text_after"][:len(start)])
                                  for b, (_, start) in zip(found, breaks)], breaks)
                self.assertEqual(len(found), len(geometry["pages"]) - 1)


class GeometryText(unittest.TestCase):
    GEOMETRY = {
        "format": 1,
        "document": "word-rules/E-x.docx",
        "fonts_not_embedded": [],
        "pages": [
            {"number": 1, "width": 595.3, "height": 841.9, "lines": [
                {"text": "Привіт, «world»", "box": [72.0, 72.5, 140.5, 85.4],
                 "words": [{"text": "Привіт,", "box": [72.0, 72.5, 110.0, 85.4]},
                           {"text": "«world»", "box": [112.0, 72.5, 140.5, 85.4]}]},
            ]},
            {"number": 2, "width": 595.3, "height": 841.9, "lines": []},
        ],
        "page_count": 2,
    }

    def test_reads_back_as_written_without_indentation(self):
        text = importer.geometry_text(self.GEOMETRY)
        self.assertEqual(json.loads(text), self.GEOMETRY)
        self.assertEqual(list(json.loads(text)), list(self.GEOMETRY))
        self.assertTrue(text.endswith("}\n"))
        self.assertIn("Привіт", text)
        self.assertFalse([row for row in text.split("\n") if row.startswith((" ", "\t"))])

    def test_each_text_starts_a_line_and_its_box_follows_one_number_a_line(self):
        # officewright-layout's tests (display.rs, fonts.rs) read geometry.json line by line:
        # a line that starts with "text": " holds a text, the next one opens its box, and the
        # four after that are its left, top, right and bottom edges.
        rows = importer.geometry_text(self.GEOMETRY).split("\n")
        texts = [n for n, row in enumerate(rows) if row.startswith('"text": "')]
        self.assertEqual([rows[n] for n in texts],
                         ['"text": "Привіт, «world»",', '"text": "Привіт,",', '"text": "«world»",'])
        for n, box in zip(texts, ([72.0, 72.5, 140.5, 85.4], [72.0, 72.5, 110.0, 85.4],
                                  [112.0, 72.5, 140.5, 85.4])):
            self.assertEqual(rows[n + 1], '"box": [')
            self.assertEqual([float(row.rstrip(",")) for row in rows[n + 2:n + 6]], box)


class Changes(unittest.TestCase):
    """What Word changed in the styles, the numbering and the paragraph styles of the copy it
    re-saved: the functions alone, on packages of a part or two."""

    def test_style_changes_name_each_attribute_word_dropped_added_or_changed(self):
        def styles(body, defaults=""):
            return {"word/styles.xml": (
                f'<w:styles xmlns:w="{importer.W[1:-1]}" xmlns:x="urn:x">{defaults}{body}'
                "</w:styles>").encode()}

        def style(style_id, inner, default=""):
            return (f'<w:style w:type="paragraph"{default} w:styleId="{style_id}">'
                    f"{inner}</w:style>")

        before = styles(
            style("Title", '<w:name w:val="Title"/><w:uiPriority w:val="10"/><w:rsid w:val="1"/>'
                  '<w:pPr><w:spacing w:after="120" w:before="0"/><w:ind w:leftChars="200"/>'
                  '<w:tabs><w:tab w:val="left" w:pos="720"/><w:tab w:val="right" w:pos="9000"/>'
                  '</w:tabs></w:pPr><w:rPr><w:rFonts w:ascii="A" w:hAnsi="A" x:y="1"/>'
                  '<w:sz w:val="22"/></w:rPr>'
                  '<w:tblStylePr w:type="firstRow"><w:rPr><w:b/></w:rPr></w:tblStylePr>'
                  '<w:tblStylePr w:type="lastRow"><w:rPr><w:b/></w:rPr></w:tblStylePr>',
                  ' w:default="1"'),
            '<w:docDefaults><w:pPrDefault><w:pPr><w:spacing w:after="0"/></w:pPr>'
            "</w:pPrDefault></w:docDefaults>",
        )
        after = styles(
            # The interface's children and other namespaces' attributes go; the attributes
            # come in another order; "true" says default as "1" does.
            style("Title", '<w:pPr><w:spacing w:after="120"/><w:ind w:left="200" '
                  'w:leftChars="200"/><w:tabs><w:tab w:val="right" w:pos="9000"/></w:tabs>'
                  '</w:pPr><w:rPr><w:rFonts w:hAnsi="A" w:ascii="A"/><w:sz w:val="24"/></w:rPr>'
                  '<w:tblStylePr w:type="firstRow"><w:rPr><w:b/></w:rPr><w:tblPr/></w:tblStylePr>'
                  '<w:tblStylePr w:type="lastRow"/>', ' w:default="true"')
            # A style Word adds whole is not one the document used.
            + style("Added", '<w:rPr><w:i/></w:rPr>'),
            # Defaults every document has: what Word fills in there counts.
            '<w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault>'
            "<w:pPrDefault/></w:docDefaults>",
        )
        self.assertEqual(importer.style_changes(before, after), [
            "+ Title: pPr/ind left=200",
            "- Title: pPr/spacing before=0",
            "- Title: pPr/tabs/tab[pos=720] val=left",
            "~ Title: rPr/sz val=22 -> 24",
            "- Title: tblStylePr[type=lastRow]/rPr/b",
            "- docDefaults: pPrDefault/pPr/spacing after=0",
            "+ docDefaults: rPrDefault/rPr/sz val=22",
        ])
        self.assertEqual(importer.style_changes(before, before), [])
        self.assertEqual(importer.style_changes({}, {}), [])
        # Elements that repeat with nothing to tell them apart are numbered, not folded.
        twice = styles(style("T", '<w:pPr><w:x w:val="1"/><w:x w:val="2"/></w:pPr>'))
        once = styles(style("T", '<w:pPr><w:x w:val="1"/></w:pPr>'))
        self.assertEqual(importer.style_changes(twice, once),
                         ["+ T: pPr/x val=1", "- T: pPr/x#1 val=1", "- T: pPr/x#2 val=2"])
        without_default = styles(style("Title", "", ""))
        self.assertIn("- Title: default",
                      importer.style_changes(styles(style("Title", "", ' w:default="on"')),
                                             without_default))

    def test_numbering_changes_follow_definitions_word_numbers_again(self):
        def numbering(*items):
            return {"word/numbering.xml": (
                f'<w:numbering xmlns:w="{importer.W[1:-1]}">{"".join(items)}</w:numbering>'
            ).encode()}

        def definition(number, nsid, levels, extra="", template="ABCD"):
            body = "".join(
                f'<w:lvl w:ilvl="{i}" w:tplc="0409000{i}"><w:start w:val="1"/>{inner}</w:lvl>'
                for i, inner in levels
            )
            return (f'<w:abstractNum w:abstractNumId="{number}"><w:nsid w:val="{nsid}"/>'
                    f'<w:tmpl w:val="{template}"/>{extra}{body}</w:abstractNum>')

        def instance(number, uses, overrides=""):
            return (f'<w:num w:numId="{number}"><w:abstractNumId w:val="{uses}"/>{overrides}'
                    "</w:num>")

        def override_level(code):
            return (f'<w:lvlOverride w:ilvl="2"><w:lvl w:ilvl="2" w:tplc="{code}">'
                    '<w:start w:val="3"/></w:lvl></w:lvlOverride>')

        restart = ('<w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride>'
                   '<w:lvlOverride w:ilvl="1"><w:startOverride w:val="1"/></w:lvlOverride>'
                   + override_level("1"))
        before = numbering(
            definition(1, "00AA", [(0, '<w:lvlText w:val="%1."/>')],
                       '<w:multiLevelType w:val="hybridMultilevel"/>'),
            definition(4, "00BB", [(0, '<w:pStyle w:val="P"/>'), (1, "")]),
            instance(6, 1, restart), instance(2, 4),
        )
        # Word numbers the definitions from 0 and the instance 6 as 5, fills in levels the
        # input did not give, drops one override and a level's pStyle, changes the type, and
        # writes another template and level template codes, which only its interface reads.
        after = numbering(
            definition(0, "00AA", [(0, '<w:lvlText w:val="%1."/>'),
                                   (1, '<w:lvlText w:val="%2."/>')],
                       '<w:multiLevelType w:val="multilevel"/>', "1234"),
            definition(1, "00BB", [(0, ""), (1, '<w:lvlJc w:val="left"/>')]),
            instance(5, 0, '<w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/>'
                     "</w:lvlOverride>" + override_level("2")),
            instance(2, 1),
        )
        self.assertEqual(importer.numbering_changes(before, after), [
            "~ abstractNum 1: multiLevelType val=hybridMultilevel -> multilevel",
            "- abstractNum 4 level 0: pStyle val=P",
            "+ abstractNum 4 level 1: lvlJc val=left",
            "- num 6: lvlOverride[ilvl=1]/startOverride val=1",
        ])
        self.assertEqual(importer.numbering_changes(before, before), [])
        self.assertEqual(importer.numbering_changes({}, after), [])
        # A list instance a style names is mapped too, so its renumbering is no change.
        styles_before = {"word/styles.xml": (
            f'<w:styles xmlns:w="{importer.W[1:-1]}"><w:style w:type="paragraph" w:styleId="L">'
            '<w:pPr><w:numPr><w:numId w:val="6"/></w:numPr></w:pPr></w:style></w:styles>'
        ).encode()}
        styles_after = {"word/styles.xml": styles_before["word/styles.xml"].replace(
            b'w:val="6"', b'w:val="5"')}
        self.assertEqual(importer.style_changes({**before, **styles_before},
                                                {**after, **styles_after}), [])
        # An id no instance of the copy has names nothing, and stays as written.
        self.assertEqual(importer.style_changes({**before, **styles_before},
                                                {**before, **styles_after}),
                         ["~ L: pPr/numPr/numId val=6 -> 5"])
        self.assertEqual(importer.style_changes({**before, **styles_after},
                                                {**before, **styles_after}), [])

    def test_paragraph_style_changes_compare_paragraphs_in_order(self):
        def document(*paragraphs, wrap=lambda body: body):
            body = "".join(
                "<w:p>" + (f'<w:pPr><w:pStyle w:val="{s}"/></w:pPr>' if s else "")
                + (f"<w:r><w:t>{t}</w:t></w:r>" if t else "") + "</w:p>"
                for s, t in (p if isinstance(p, tuple) else (p, "") for p in paragraphs)
            )
            xml = (f'<w:document xmlns:w="{importer.W[1:-1]}" xmlns:mc="http://schemas.'
                   'openxmlformats.org/markup-compatibility/2006"><w:body>'
                   f"{wrap(body)}</w:body></w:document>")
            return {"word/document.xml": xml.encode()}

        self.assertEqual(
            importer.paragraph_style_changes(document(None, "A", "B"), document("D", "A", None)),
            ["paragraph 1: none -> D", "paragraph 3: B -> none"],
        )
        self.assertEqual(importer.paragraph_style_changes(document("A"), document("A")), [])
        # Paragraphs in tables and content controls are the body's.
        for wrap in (lambda body: f"<w:tbl><w:tr><w:tc>{body}</w:tc></w:tr></w:tbl>",
                     lambda body: f"<w:sdt><w:sdtContent>{body}</w:sdtContent></w:sdt>"):
            self.assertEqual(
                importer.paragraph_style_changes(document("A", wrap=wrap),
                                                 document("B", wrap=wrap)),
                ["paragraph 1: A -> B"],
            )
        # A text box is a story of its own, and alternative content is not the main story.
        boxed = document("A")
        boxed["word/document.xml"] = boxed["word/document.xml"].replace(
            b"</w:p>",
            b"<w:r><w:pict><w:txbxContent><w:p><w:pPr><w:pStyle w:val=\"Box\"/></w:pPr></w:p>"
            b"</w:txbxContent></w:pict></w:r></w:p>",
        )
        self.assertEqual(importer.paragraph_style_changes(document("A"), boxed), [])
        alternative = document("A", wrap=lambda body: body + (
            '<mc:AlternateContent><mc:Choice Requires="w14"><w:p><w:pPr><w:pStyle w:val="C"/>'
            "</w:pPr></w:p></mc:Choice></mc:AlternateContent>"))
        self.assertEqual(importer.paragraph_style_changes(document("A"), alternative), [])
        # Another number of paragraphs: said first, and the rest paired by their text.
        self.assertEqual(
            importer.paragraph_style_changes(
                document(("A", "one"), ("B", "two")),
                document((None, "new"), ("A", "one"), ("C", "two"))),
            ["the re-saved copy has 3 paragraphs, the input 2", "paragraph 2: B -> C"],
        )
        # The main part is the one _rels/.rels names, by the transitional relationship; a
        # strict one is not followed, since its part would be in the strict namespace.
        def moved(kind):
            return {"word/main.xml": document("A")["word/document.xml"], "_rels/.rels": (
                '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/'
                f'relationships"><Relationship Id="rId1" Type="{kind}/officeDocument" '
                'Target="/word/main.xml"/></Relationships>').encode()}

        transitional = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        strict = "http://purl.oclc.org/ooxml/officeDocument/relationships"
        self.assertEqual(importer.paragraph_style_changes(moved(transitional), document("B")),
                         ["paragraph 1: A -> B"])
        self.assertEqual(importer.paragraph_style_changes(moved(strict), document("B")),
                         ["the re-saved copy has 1 paragraph, the input 0"])

    def test_styles_and_numbering_are_the_parts_the_main_part_names(self):
        rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

        def package(bold):
            styles = (f'<w:styles xmlns:w="{importer.W[1:-1]}"><w:style w:type="paragraph" '
                      f'w:styleId="A"><w:rPr>{"<w:b/>" if bold else ""}</w:rPr></w:style>'
                      "</w:styles>")
            relationships = (
                '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/'
                'relationships">{}</Relationships>')
            return {
                "_rels/.rels": relationships.format(
                    f'<Relationship Id="rId1" Type="{rel}/officeDocument" '
                    'Target="word/main.xml"/>').encode(),
                "word/main.xml": f'<w:document xmlns:w="{importer.W[1:-1]}"/>'.encode(),
                "word/_rels/main.xml.rels": relationships.format(
                    f'<Relationship Id="rId1" Type="{rel}/styles" Target="look.xml"/>').encode(),
                "word/look.xml": styles.encode(),
                # Not the styles part, although it has the usual name.
                "word/styles.xml": styles.replace("A", "Other").encode(),
            }

        self.assertEqual(importer.style_changes(package(True), package(False)), ["- A: rPr/b"])
        # An external relationship names no part of the package: that copy has no styles.
        external = {name: data.replace(b'Target="look.xml"', b'Target="look.xml" '
                                       b'TargetMode="External"')
                    for name, data in package(True).items()}
        self.assertEqual(importer.style_changes(package(True), external), ["- A: rPr/b"])

    def test_no_list_is_no_instance(self):
        # w:numId 0 takes a style out of lists; it maps onto nothing.
        d, i = self.definition, self.instance
        numbering = self.numbering(d(0, "00AA"), i(1, 0))
        self.assertEqual(importer.style_changes({**numbering, **self.style_naming(0)},
                                                {**numbering, **self.style_naming(0)}), [])


    @staticmethod
    def numbering(*items):
        return {"word/numbering.xml": (
            f'<w:numbering xmlns:w="{importer.W[1:-1]}">{"".join(items)}</w:numbering>'
        ).encode()}

    @staticmethod
    def definition(number, nsid, text="%1.", level=""):
        nsid_xml = f'<w:nsid w:val="{nsid}"/>' if nsid else ""
        return (f'<w:abstractNum w:abstractNumId="{number}">{nsid_xml}<w:lvl w:ilvl="0"{level}>'
                f'<w:start w:val="1"/><w:lvlText w:val="{text}"/></w:lvl></w:abstractNum>')

    @staticmethod
    def instance(number, uses, start=None):
        override = ""
        if start is not None:
            override = (f'<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/>'
                        "</w:lvlOverride>")
        return f'<w:num w:numId="{number}"><w:abstractNumId w:val="{uses}"/>{override}</w:num>'

    @staticmethod
    def style_naming(number):
        return {"word/styles.xml": (
            f'<w:styles xmlns:w="{importer.W[1:-1]}"><w:style w:type="paragraph" w:styleId="L">'
            f'<w:pPr><w:numPr><w:numId w:val="{number}"/></w:numPr></w:pPr></w:style></w:styles>'
        ).encode()}

    def test_instances_word_numbers_again_are_paired_in_their_order(self):
        # Word closes the gaps in the numIds and keeps their order (contract-zh: 1, 2, 3, 4, 6
        # became 1 to 5). Instances 3 and 4 of one definition, restarted at 5 and 9, become 2
        # and 3: nothing changed, although instance 3 of the input and of the copy differ.
        d, i = self.definition, self.instance
        before = self.numbering(d(0, "00AA"), i(1, 0), i(3, 0, 5), i(4, 0, 9))
        after = self.numbering(d(0, "00AA"), i(1, 0), i(2, 0, 5), i(3, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after), [])
        self.assertEqual(importer.style_changes({**before, **self.style_naming(4)},
                                                {**after, **self.style_naming(3)}), [])
        # The same with three definitions, which Word numbers again too.
        before = self.numbering(d(1, "00AA"), d(2, "00BB"), d(3, "00CC"),
                                i(1, 1), i(3, 2), i(4, 3))
        after = self.numbering(d(0, "00AA"), d(1, "00BB"), d(2, "00CC"), i(1, 0), i(2, 1), i(3, 2))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # Instances in another order of definitions are paired by their definitions.
        before = self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 1))
        after = self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 1), i(2, 0))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # A restart Word did change is still one.
        before = self.numbering(d(0, "00AA"), i(1, 0), i(3, 0, 5))
        after = self.numbering(d(0, "00AA"), i(1, 0), i(2, 0, 6))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ num 3: lvlOverride[ilvl=0]/startOverride val=5 -> 6"])

    def test_an_instance_word_dropped_leaves_the_others_paired_by_their_definition(self):
        # Word drops instance 2 and numbers 3 as 2: the copy's 2 is the input's 3, which uses
        # the same definition, not the input's 2, which uses another.
        d, i = self.definition, self.instance
        before = self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 1), i(3, 0, 4))
        after = self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0, 4))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["- num 2: abstractNumId val=1"])

    def test_another_number_of_instances_is_recorded_not_guessed(self):
        # When the copy has another number of instances of a definition, nothing tells a
        # dropped instance from a changed one or an added one, so only the count is recorded.
        d, i = self.definition, self.instance
        # Word drops instance 1 and numbers 2 and 3 as 1 and 2.
        before = self.numbering(d(0, "00AA"), i(1, 0), i(2, 0, 5), i(3, 0, 9))
        after = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 0: num count=3 -> 2"])
        # Word adds an instance after the others; a style naming instance 1 is no change.
        before = {**self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0)), **self.style_naming(1)}
        after = {**self.numbering(d(0, "00AA"), i(1, 0, 9), i(2, 0), i(3, 0, 5)),
                 **self.style_naming(1)}
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 0: num count=2 -> 3"])
        self.assertEqual(importer.style_changes(before, after), [])
        # The definition numbered again too: the count is the input's definition's.
        before = self.numbering(d(1, "00AA"), i(1, 1), i(2, 1, 5), i(3, 1, 9))
        after = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 1: num count=3 -> 2"])
        # The other definitions keep their pairs; an instance of a definition the input does
        # not have takes no instance of an unpaired one.
        before = self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0, 5), i(3, 1, 7))
        after = self.numbering(d(0, "00AA"), d(1, "00BB"), d(2, "00CC"), i(1, 0), i(2, 2),
                               i(3, 1, 8))
        self.assertEqual(importer.numbering_changes(before, after), [
            "~ abstractNum 0: num count=2 -> 1",
            "~ num 3: lvlOverride[ilvl=0]/startOverride val=7 -> 8",
        ])

    def test_unpaired_instances_in_styles_and_across_definitions(self):
        d, i, named = self.definition, self.instance, self.style_naming
        # A style that moves from list 1 to an instance of an unpaired list 0 is a change: it
        # names an unpaired instance in the copy only.
        before = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0), i(3, 1)),
                  **named(3)}
        after = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(4, 0), i(5, 0), i(2, 1)),
                 **named(4)}
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 0: num count=2 -> 3"])
        self.assertEqual(importer.style_changes(before, after),
                         ["~ L: pPr/numPr/numId val=3 -> copy 4"])
        # Two unpaired lists in one save: each one's instances stay with their own list.
        before = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0, 5), i(3, 1, 9)),
                  **named(1)}
        after = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 1), i(3, 1, 9)),
                 **named(3)}
        self.assertEqual(importer.numbering_changes(before, after), [
            "~ abstractNum 0: num count=2 -> 1",
            "~ abstractNum 1: num count=1 -> 2",
        ])
        self.assertEqual(importer.style_changes(before, after),
                         ["~ L: pPr/numPr/numId val=1 -> copy 3"])
        # The second pass pairs no instance of an unpaired list by its id: list 1 kept no
        # instance, and the copy's 3 belongs to the unpaired list 0.
        before = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0), i(3, 1, 7)),
                  **named(3)}
        after = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0), i(2, 0), i(3, 0, 7)),
                 **named(3)}
        self.assertEqual(importer.numbering_changes(before, after), [
            "~ abstractNum 0: num count=2 -> 3",
            "- num 3: abstractNumId val=1",
            "- num 3: lvlOverride[ilvl=0]/startOverride val=7",
        ])
        self.assertEqual(importer.style_changes(before, after),
                         ["~ L: pPr/numPr/numId val=3 -> copy 3"])
        # A list the input has without instances is not unpaired: the copy's instance of it
        # is paired by its id with the input's instance of the list the copy kept none of.
        before = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 1)), **named(1)}
        after = {**self.numbering(d(0, "00AA"), d(1, "00BB"), i(1, 0)), **named(1)}
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ num 1: abstractNumId val=1 -> 0"])
        self.assertEqual(importer.style_changes(before, after), [])

    def test_kept_ids_and_kept_counts_pair_instances_before_their_overrides(self):
        d, i = self.definition, self.instance

        def styles():
            return {"word/styles.xml": (
                f'<w:styles xmlns:w="{importer.W[1:-1]}">' + "".join(
                    f'<w:style w:type="paragraph" w:styleId="List{n}"><w:pPr><w:numPr>'
                    f'<w:numId w:val="{n}"/></w:numPr></w:pPr></w:style>' for n in (1, 2))
                + "</w:styles>").encode()}

        # Word keeps every id and restarts instance 1 at 9, like instance 2: still 1 and 2.
        before = {**self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9)), **styles()}
        after = {**self.numbering(d(0, "00AA"), i(1, 0, 9), i(2, 0, 9)), **styles()}
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ num 1: lvlOverride[ilvl=0]/startOverride val=5 -> 9"])
        self.assertEqual(importer.style_changes(before, after), [])
        # Word numbers 1, 3 and 4 as 1, 2 and 3 and drops the restart of 3: in order.
        before = self.numbering(d(0, "00AA"), i(1, 0), i(3, 0, 5), i(4, 0, 9))
        after = self.numbering(d(0, "00AA"), i(1, 0), i(2, 0), i(3, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["- num 3: lvlOverride[ilvl=0]/startOverride val=5"])

    def test_pairing_by_id_and_in_order(self):
        d, i = self.definition, self.instance
        # The same ids, written in another order: by id.
        before = self.numbering(d(0, "00AA"), i(2, 0, 9), i(1, 0, 5))
        after = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # Numbered again and the first restart changed to the second's: in order, so the
        # style that names the first still names it.
        before = {**self.numbering(d(0, "00AA"), i(2, 0, 5), i(3, 0, 9)), **self.style_naming(2)}
        after = {**self.numbering(d(0, "00AA"), i(1, 0, 9), i(2, 0, 9)), **self.style_naming(1)}
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ num 2: lvlOverride[ilvl=0]/startOverride val=5 -> 9"])
        self.assertEqual(importer.style_changes(before, after), [])

    def test_pairing_follows_the_order_of_the_ids(self):
        d, i = self.definition, self.instance
        # numbering.xml written out of id order: in order means in the order of the ids.
        before = self.numbering(d(0, "00AA"), i(3, 0, 9), i(2, 0, 5))
        after = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # And the copy's: written 2 then 1.
        before = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        after = self.numbering(d(0, "00AA"), i(2, 0, 9), i(1, 0, 5))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # The order of the ids is that of their numbers: 9 comes before 10.
        before = self.numbering(d(0, "00AA"), i(9, 0, 5), i(10, 0, 9))
        after = self.numbering(d(0, "00AA"), i(1, 0, 5), i(2, 0, 9))
        self.assertEqual(importer.numbering_changes(before, after), [])
        # An id that is not a number, from a damaged input, is ordered too.
        self.assertEqual(importer.id_order("²"), (1, "²"))
        # A style that names an instance only the input has now names none.
        before = {**self.numbering(d(0, "00AA"), i(1, 0), i(6, 0, 5)), **self.style_naming(6)}
        after = {**self.numbering(d(0, "00AA"), i(1, 0)), **self.style_naming(6)}
        self.assertEqual(importer.style_changes(before, after),
                         ["~ L: pPr/numPr/numId val=6 -> copy 6"])

    def test_list_ids_of_styles_stay_without_numbering_on_both_sides(self):
        numbering = self.numbering(self.definition(0, "00AA"), self.instance(4, 0))
        self.assertEqual(importer.style_changes(self.style_naming(4), self.style_naming(4)), [])
        self.assertEqual(importer.style_changes(self.style_naming(4),
                                                {**numbering, **self.style_naming(4)}), [])

    def test_definitions_without_their_nsid_are_matched_through_instances_or_ids(self):
        d, i = self.definition, self.instance
        # No nsid: the copy's definition 0 is the input's 3, which instance 1 uses on both sides.
        before = self.numbering(d(3, None), i(1, 3))
        after = self.numbering(d(0, None, "%1)"), i(1, 0))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 3 level 0: lvlText val=%1. -> %1)"])
        # No nsid and no instance: the same id.
        before = self.numbering(d(2, None))
        after = self.numbering(d(2, None, "%1)"))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 2 level 0: lvlText val=%1. -> %1)"])
        # Word may write an nsid in capitals or not.
        before = self.numbering(d(1, "00ab12cd"), i(6, 1))
        after = self.numbering(d(0, "00AB12CD", "%1)"), i(5, 0))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["~ abstractNum 1 level 0: lvlText val=%1. -> %1)"])

    def test_a_definition_of_the_copy_alone_does_not_fall_together_with_the_input_s(self):
        # The copy's 0 and 2 are the input's 1 and 2 by their nsid; its 1, used by no
        # instance, is the copy's own and must not read as a change of the input's 1.
        d = self.definition
        before = self.numbering(d(1, "00AA"), d(2, "00BB"))
        after = self.numbering(d(0, "00AA"), d(1, "00CC", "x"), d(2, "00BB"))
        self.assertEqual(importer.numbering_changes(before, after), [])

    def test_what_word_adds_to_an_instance_and_what_it_leaves_out(self):
        d, i = self.definition, self.instance
        # An override Word adds to an instance the input had is an addition.
        before = self.numbering(d(0, "00AA"), i(1, 0))
        after = self.numbering(d(0, "00AA"), i(1, 0, 1))
        self.assertEqual(importer.numbering_changes(before, after),
                         ["+ num 1: lvlOverride[ilvl=0]/startOverride val=1"])
        # w:tentative only says whether Word's interface shows a level as used.
        def overridden(tentative):
            return self.numbering(d(0, "00AA"), (
                '<w:num w:numId="1"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0">'
                f'<w:lvl w:ilvl="0"{tentative}><w:start w:val="3"/></w:lvl></w:lvlOverride>'
                "</w:num>"))

        self.assertEqual(importer.numbering_changes(overridden(""),
                                                    overridden(' w:tentative="1"')), [])

    def test_a_paragraph_whose_text_changed_is_still_paired(self):
        def document(*paragraphs):
            body = "".join(f'<w:p><w:pPr><w:pStyle w:val="{s}"/></w:pPr><w:r><w:t>{t}</w:t>'
                           "</w:r></w:p>" for s, t in paragraphs)
            return {"word/document.xml": (f'<w:document xmlns:w="{importer.W[1:-1]}"><w:body>'
                                          f"{body}</w:body></w:document>").encode()}

        # Word adds a paragraph at the end, and the text of the second differs (a field it
        # updated): the second is still the second.
        self.assertEqual(
            importer.paragraph_style_changes(
                document(("A", "one"), ("B", "page 1"), ("A", "three")),
                document(("A", "one"), ("C", "page 2"), ("A", "three"), ("A", "end"))),
            ["the re-saved copy has 4 paragraphs, the input 3", "paragraph 2: B -> C"],
        )

    def test_the_note_and_the_summary_tell_the_count_of_paragraphs_from_a_changed_style(self):
        geometry = {"styles_changed": ["- Normal: default", "+ A: rPr/b"],
                    "numbering_changed": ["~ num 1: abstractNumId val=0 -> 1"],
                    "paragraph_styles_changed": [
                        "the re-saved copy has 2 paragraphs, the input 1"]}
        self.assertEqual(importer.style_notes(geometry), [
            "style and numbering properties of the re-saved copy: 1 dropped, 1 added, 1 changed "
            "(listed in geometry.json)",
            "paragraph styles of the re-saved copy changed: 0 (listed in geometry.json)",
        ])
        item = importer.Checked(
            record={"file": "x.docx"}, pdf=Path("x.pdf"), resaved=Path("x.resaved.docx"),
            row="", geometry={**geometry, "page_count": 1, "compat_flags_dropped": []}, drawn=[],
        )
        lines = importer.summary([item], "imported")
        self.assertIn("  note: the re-saved copy has 2 paragraphs, the input 1", lines)
        self.assertFalse([line for line in lines if "paragraph style of the re-saved" in line])

    def test_a_note_that_would_read_as_two_is_refused(self):
        record = {"file": "x.docx", "windows_version": "10", "printer": "Microsoft Print to PDF",
                  "compatibility_mode": 15, "pages": 1, "fonts_missing": [],
                  "pdf_sha256": "0" * 64, "word_version": "16.0", "word_build": "16.0.1",
                  "rendered": "2026-10-19"}
        importer.reference_row("word-rules", record, [], "24.02.0", [])
        with self.assertRaisesRegex(importer.Refused, "x.docx: the SOURCES.md note 'a; b' would "
                                    "read as two notes"):
            importer.reference_row("word-rules", record, [], "24.02.0", [],
                                   styles=["a; b"])
        # Any note: the formatting note too.
        with self.assertRaisesRegex(importer.Refused, "would read as two notes"):
            importer.reference_row("word-rules", record, [], "24.02.0", [], formatting_note="a; b")

class Pdffonts(unittest.TestCase):
    def test_lists_fonts_that_are_not_embedded_without_subset_tags(self):
        self.assertEqual(importer.not_embedded(PDFFONTS), ["Garamond"])

    def test_a_name_longer_than_its_column_is_read(self):
        name = "SomeFoundryExtraLongFontFamilyName-SemiBoldItalic"
        row = f"{name} TrueType          WinAnsi          no  no  no      14  0"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), sorted(["Garamond", name]))


    def test_emb_is_told_from_sub_and_uni(self):
        columns = "TrueType          WinAnsi          "
        rows = (
            "NotEmbedded" + " " * 26 + columns + "no  no  yes     21  0\n"
            "EmbeddedWhole" + " " * 24 + columns + "yes no  no      22  0\n"
        )
        self.assertEqual(importer.not_embedded(PDFFONTS + rows), ["Garamond", "NotEmbedded"])

    def test_a_font_that_is_not_an_object_of_its_own_is_read(self):
        row = "Direct" + " " * 31 + "TrueType          WinAnsi          no  no  no  [none]"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), ["Direct", "Garamond"])

    def test_a_name_with_spaces_is_read_whole(self):
        row = "Segoe UI" + " " * 29 + "TrueType          WinAnsi          no  no  no      15  0"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), ["Garamond", "Segoe UI"])

    def test_a_row_it_cannot_read_is_refused(self):
        with self.assertRaises(importer.Refused):
            importer.not_embedded(PDFFONTS + "Odd                Mystery  WinAnsi no no no 16 0\n")

    def test_a_type_with_spaces_is_read(self):
        row = "Helvetica" + " " * 28 + "Type 1            WinAnsi          no  no  no       3  0"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), ["Garamond", "Helvetica"])

    def test_an_opentype_suffix_is_read(self):
        # The suffix is built from parts: spelled out, the spelling check reads it as a word.
        suffix = "(" + "O" + "T)"
        row = f"{'Minion':<37}{'Type 1C ' + suffix:<18}Custom           no  no  no      17  0"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), ["Garamond", "Minion"])

    def test_an_embedded_opentype_font_is_read_as_embedded(self):
        # As pdffonts lists a CFF face embedded as /FontFile3 /OpenType: emb yes.
        suffix = "(" + "O" + "T)"
        name = "ABCDEF+Minion"
        row = f"{name:<37}{'Type 1C ' + suffix:<18}Custom           yes yes no      17  0"
        self.assertEqual(importer.not_embedded(PDFFONTS + row + "\n"), ["Garamond"])


def word_export(parts, runs=True, texts=None):
    """make-reference.ps1's formatting export for a package, as Word would write it: the
    body paragraphs with their texts, a built-in style, and a header story."""
    body = importer.body_paragraph_styles(parts)
    font = {"name": "Calibri", "size": 11, "bold": False, "italic": False, "color": "auto"}
    bold = dict(font, bold=True)
    paragraphs = []
    for index, (text, _, _) in enumerate(body):
        paragraph = {
            "index": index, "text": (texts[index] if texts else text)[:60], "style": None,
            "style_builtin": True, "left_indent": 0, "right_indent": 0,
            "first_line_indent": 0, "space_before": 0, "space_after": 0,
            "space_before_auto": False, "space_after_auto": False, "line_spacing": 12,
            "line_spacing_rule": "single", "alignment": "left", "list_string": "",
            "list_level": None, "font": font,
        }
        if runs:
            paragraph["runs"] = [{"length": 3, "font": bold}, {"length": 4, "font": font}]
        paragraphs.append(paragraph)
    header = dict(paragraphs[0], text="Header", style="Letterhead", style_builtin=False,
                  list_string="1.", list_level=1, alignment="other-6")
    return {
        "format": 1, "complete": True, "runs": runs, "runs_note": "",
        "paragraph_seconds": 0.4, "run_seconds": 0.3,
        "stories": [
            {"story": "main", "instance": 0, "paragraphs": paragraphs},
            # PowerShell 5.1 writes a one-element array as its element.
            {"story": "primary-header", "instance": 0, "paragraphs": header},
        ],
    }


class Formatting(Import):
    def add_v3(self, export=None, doc=None, **changes):
        doc = doc or rules.documents()[0]
        record = self.add_result(doc)
        parts = importer.read_parts(self.results / record["resaved_file"])
        export = export if export is not None else word_export(parts)
        path = self.results / f"{doc.name}.formatting.json"
        path.write_text(json.dumps(export), encoding="utf-8")
        record.update({
            "script_version": 3,
            "formatting_file": path.name,
            "formatting_sha256": sha256(path.read_bytes()),
            "formatting_paragraphs": sum(
                len(s["paragraphs"]) if isinstance(s["paragraphs"], list) else 1
                for s in export["stories"]
            ),
            "formatting_runs": export["runs"],
            "formatting_complete": export["complete"],
        })
        record.update(changes)
        self.save_record(record)
        return doc, parts

    def committed(self, doc):
        folder = self.corpus / "reference" / "word-rules" / doc.name
        return json.loads((folder / "formatting.json").read_text(encoding="utf-8"))

    def test_the_export_is_committed_compact_with_styles_from_the_resaved_copy(self):
        doc, parts = self.add_v3()
        self.run_import()
        formatting = self.committed(doc)
        body = importer.body_paragraph_styles(parts)
        self.assertEqual(formatting["format"], 1)
        self.assertEqual(formatting["document"], f"word-rules/{doc.name}.docx")
        self.assertTrue(formatting["styles_from_resaved_copy"])
        main, header = formatting["stories"]
        self.assertEqual(len(main["paragraphs"]), len(body))
        first = main["paragraphs"][0]
        self.assertEqual((first["style_id"], first["style_name"]), body[0][1:])
        self.assertNotIn("style", first)
        # Fonts and paragraph formats are tables; runs are [length, font] pairs.
        self.assertEqual(len(formatting["fonts"]), 2)
        self.assertEqual(len(formatting["paragraph_formats"]), 2)
        self.assertEqual(formatting["fonts"][first["font"]]["name"], "Calibri")
        self.assertEqual([length for length, _ in first["runs"]], [3, 4])
        self.assertTrue(formatting["fonts"][first["runs"][0][1]]["bold"])
        self.assertEqual(header["paragraphs"][0]["style"], "Letterhead")
        self.assertEqual(header["paragraphs"][0]["list_string"], "1.")
        self.assertNotIn("style_id", header["paragraphs"][0])
        sources = (self.corpus / "SOURCES.md").read_text(encoding="utf-8")
        count = len(body) + 1
        self.assertIn(f"formatting as Word computes it: {count} paragraphs, with runs", sources)

    def test_whether_a_style_is_built_in_is_committed(self):
        # Outside the body there is no style id from the re-saved copy, so the flag is what
        # tells a built-in style from a missing one (#126).
        doc = rules.documents()[0]
        record = self.add_result(doc)
        export = word_export(importer.read_parts(self.results / record["resaved_file"]))
        export["stories"][0]["paragraphs"][1]["style_builtin"] = None  # Word could not say
        self.add_v3(export)
        self.run_import()
        main, header = self.committed(doc)["stories"]
        self.assertIs(main["paragraphs"][0]["style_builtin"], True)
        self.assertNotIn("style_builtin", main["paragraphs"][1])
        self.assertIs(header["paragraphs"][0]["style_builtin"], False)

    def test_a_theme_colour_is_committed_with_its_tint_or_shade(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        export = word_export(importer.read_parts(self.results / record["resaved_file"]))
        font = export["stories"][0]["paragraphs"][0]["font"]
        font.update(color=None, theme_color="accent1", tint_shade=-0.25)
        self.add_v3(export)
        self.run_import()
        formatting = self.committed(doc)
        first = formatting["stories"][0]["paragraphs"][0]
        committed = formatting["fonts"][first["font"]]
        self.assertEqual((committed["theme_color"], committed["tint_shade"]), ("accent1", -0.25))
        self.assertIsNone(committed["color"])

    def test_tint_and_shade_may_reach_their_bounds(self):
        doc = rules.documents()[0]
        for tint_shade in (-1, 1):
            with self.subTest(tint_shade):
                record = self.add_result(doc)
                export = word_export(importer.read_parts(self.results / record["resaved_file"]))
                font = export["stories"][0]["paragraphs"][0]["font"]
                font.update(color=None, theme_color="text2", tint_shade=tint_shade)
                self.add_v3(export)
                self.run_import()
                formatting = self.committed(doc)
                first = formatting["stories"][0]["paragraphs"][0]
                self.assertEqual(formatting["fonts"][first["font"]]["tint_shade"], tint_shade)

    def test_the_run_reader_check_note_is_accepted(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        export = word_export(importer.read_parts(self.results / record["resaved_file"]), runs=False)
        export.update(runs_note="left out: Word failed the check of the run reader")
        self.add_v3(export, formatting_runs=False)
        self.run_import()
        self.assertFalse(self.committed(doc)["runs"])

    def test_a_style_name_may_have_253_characters(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        export = word_export(importer.read_parts(self.results / record["resaved_file"]))
        export["stories"][0]["paragraphs"][0]["style"] = "S" * 253
        self.add_v3(export)
        self.run_import()
        self.assertEqual(self.committed(doc)["stories"][0]["paragraphs"][0]["style"], "S" * 253)

    def test_misaligned_paragraphs_get_no_style_ids(self):
        doc = rules.documents()[0]
        record = self.add_result(doc)
        parts = importer.read_parts(self.results / record["resaved_file"])
        texts = ["Something else entirely"] * len(importer.body_paragraph_styles(parts))
        self.add_v3(word_export(parts, texts=texts))
        self.run_import()
        formatting = self.committed(doc)
        self.assertFalse(formatting["styles_from_resaved_copy"])
        self.assertNotIn("style_id", formatting["stories"][0]["paragraphs"][0])

    def test_refusals(self):
        first = lambda export: export["stories"][0]["paragraphs"][0]
        cases = {
            "changed after Word wrote it": (None, {"formatting_sha256": "0" * 64}),
            "does not match its record": (None, {"formatting_paragraphs": 1}),
            "unexpected alignment": (lambda e: first(e).update(alignment="sideways"), {}),
            "unexpected colour": (lambda e: first(e)["font"].update(color="red"), {}),
            "text is not an excerpt": (lambda e: first(e).update(text="x" * 61), {}),
            "is not a known story": (lambda e: e["stories"][0].update(story="glossary"), {}),
            "length is not a count": (lambda e: first(e)["runs"][0].update(length=0), {}),
            "names a user profile path": (
                lambda e: first(e).update(text="C:\\Users\\<name>\\x"), {}
            ),
            "unexpected runs_note": (lambda e: e.update(runs_note="left out: Ausnahme"), {}),
            "unexpected theme font": (lambda e: first(e)["font"].update(theme="+Textkoerper"), {}),
            "unexpected font name": (lambda e: first(e)["font"].update(name="+Body"), {}),
            "an unresolved theme font has a name": (
                lambda e: first(e)["font"].update(theme="unresolved"), {}
            ),
            "does not match its record (complete)": (None, {"formatting_complete": False}),
            "unexpected style name": (lambda e: first(e).update(style="S" * 254), {}),
            "unexpected runs_note (not text)": (lambda e: e.update(runs_note=["x"]), {}),
            "unexpected alignment (not text)": (lambda e: first(e).update(alignment=["left"]), {}),
            "unexpected theme font (not text)": (lambda e: first(e)["font"].update(theme={}), {}),
            "unexpected theme colour": (
                lambda e: first(e)["font"].update(color=None, theme_color="accent9", tint_shade=0), {}
            ),
            "unexpected tint or shade": (
                lambda e: first(e)["font"].update(color=None, theme_color="accent1", tint_shade=2), {}
            ),
            "unexpected tint or shade (true)": (
                lambda e: first(e)["font"].update(color=None, theme_color="accent1", tint_shade=True), {}
            ),
            "unexpected theme colour (tint or shade alone)": (
                lambda e: first(e)["font"].update(color=None, theme_color=None, tint_shade=0), {}
            ),
            "unexpected tint or shade (missing)": (
                lambda e: first(e)["font"].update(color=None, theme_color="accent1"), {}
            ),
            "a theme colour next to an RGB colour": (
                lambda e: first(e)["font"].update(color="FF0000", theme_color="accent1", tint_shade=0), {}
            ),
        }
        doc = rules.documents()[0]
        for message, (edit, changes) in cases.items():
            with self.subTest(message):
                record = self.add_result(doc)
                export = word_export(importer.read_parts(self.results / record["resaved_file"]))
                if edit:
                    edit(export)
                self.add_v3(export, **changes)
                self.assertIn(message.split(" (")[0], self.refused())

    def test_a_complete_export_needs_every_header_and_footer_story_it_reads(self):
        # E-header-tall's sections have a header and a footer of their own (#464).
        doc = next(d for d in rules.documents() if d.name == "E-header-tall")
        record = self.add_result(doc)
        parts = importer.read_parts(self.results / record["resaved_file"])
        self.assertEqual(importer.header_footer_stories(parts), {"primary-header",
                                                                  "primary-footer"})
        without = word_export(parts)
        self.add_v3(without, doc=doc)
        message = self.refused()
        self.assertIn("formatting.json has no primary-footer story, which the re-saved copy has",
                      message)
        self.assertIn("make-reference.ps1 -FormattingOnly", message)
        # An export that ran out of time may lack it.
        incomplete = word_export(parts)
        incomplete["complete"] = False
        self.add_v3(incomplete, doc=doc)
        self.run_import(dry_run=True)
        # With the footer it imports.
        complete = word_export(parts)
        footer = dict(complete["stories"][1], story="primary-footer")
        complete["stories"].append(footer)
        self.add_v3(complete, doc=doc)
        self.run_import()
        stories = [s["story"] for s in self.committed(doc)["stories"]]
        self.assertEqual(stories, ["main", "primary-header", "primary-footer"])

    def test_runs_are_dropped_to_stay_under_the_size_limit(self):
        doc, _ = self.add_v3()
        limit = importer.MAX_FORMATTING_BYTES
        self.addCleanup(setattr, importer, "MAX_FORMATTING_BYTES", limit)
        with_runs = importer.formatting_bytes(self.check_compact(doc))
        importer.MAX_FORMATTING_BYTES = len(with_runs) - 1
        self.run_import()
        formatting = self.committed(doc)
        self.assertFalse(formatting["runs"])
        self.assertEqual(formatting["runs_note"], "left out to keep the file under 1 MB")
        self.assertNotIn("runs", formatting["stories"][0]["paragraphs"][0])
        # The bold font only runs used goes with them.
        self.assertEqual([font["bold"] for font in formatting["fonts"]], [False])
        self.assertEqual({p["font"] for s in formatting["stories"] for p in s["paragraphs"]}, {0})
        importer.MAX_FORMATTING_BYTES = 10
        shutil.rmtree(self.corpus / "reference")
        self.assertIn("formatting.json would be", self.refused())

    def check_compact(self, doc):
        record = json.loads((self.results / f"{doc.name}.json").read_text(encoding="utf-8"))
        parts = importer.read_parts(self.results / record["resaved_file"])
        export = importer.read_formatting((self.results / record["formatting_file"]).read_bytes())
        result, _ = importer.compact_formatting(export, parts, "x", "y")
        return result

    def test_a_format_2_result_still_imports_without_formatting(self):
        self.run_import()
        folder = self.corpus / "reference" / "word-rules" / rules.documents()[0].name
        self.assertFalse((folder / "formatting.json").exists())


class HeaderFooterStories(unittest.TestCase):
    """The header and footer stories of a re-saved copy that its formatting export must hold."""

    W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

    def parts(self, sections, settings=""):
        """A main part whose sections hold these children of w:sectPr, and settings."""
        body = "".join(f"<w:p><w:pPr><w:sectPr>{s}</w:sectPr></w:pPr></w:p>"
                       for s in sections[:-1])
        document = (f'<w:document xmlns:w="{self.W}" xmlns:r="{self.R}"><w:body>{body}'
                    f"<w:sectPr>{sections[-1]}</w:sectPr></w:body></w:document>")
        return {
            "word/document.xml": document.encode(),
            "word/settings.xml": f'<w:settings xmlns:w="{self.W}">{settings}</w:settings>'.encode(),
        }

    @staticmethod
    def reference(kind, ref_type):
        return f'<w:{kind}Reference w:type="{ref_type}" r:id="rId{kind}{ref_type}"/>'

    def test_each_kind_of_reference_of_any_section_counts(self):
        header, footer = self.reference("header", "default"), self.reference("footer", "default")
        parts = self.parts(["", header, footer])
        self.assertEqual(importer.header_footer_stories(parts), {"primary-header",
                                                                  "primary-footer"})
        self.assertEqual(importer.header_footer_stories(self.parts([""])), set())

    def test_a_first_page_one_counts_only_in_a_section_with_a_title_page(self):
        first = self.reference("footer", "first")
        self.assertEqual(importer.header_footer_stories(self.parts([first])), set())
        for title in ("<w:titlePg/>", '<w:titlePg w:val="1"/>', '<w:titlePg w:val="on"/>'):
            with self.subTest(title=title):
                parts = self.parts([first + title, ""])
                self.assertEqual(importer.header_footer_stories(parts), {"first-page-footer"})
        for off in ('<w:titlePg w:val="0"/>', '<w:titlePg w:val="false"/>',
                    '<w:titlePg w:val="off"/>'):
            with self.subTest(off=off):
                parts = self.parts([first + off])
                self.assertEqual(importer.header_footer_stories(parts), set())
        # The title page of another section does not show this section's.
        parts = self.parts([first, "<w:titlePg/>"])
        self.assertEqual(importer.header_footer_stories(parts), set())

    def test_an_even_pages_one_counts_only_with_even_and_odd_headers(self):
        even = self.reference("header", "even")
        self.assertEqual(importer.header_footer_stories(self.parts([even])), set())
        parts = self.parts([even], "<w:evenAndOddHeaders/>")
        self.assertEqual(importer.header_footer_stories(parts), {"even-pages-header"})
        for off in ('<w:evenAndOddHeaders w:val="0"/>', '<w:evenAndOddHeaders w:val="off"/>'):
            with self.subTest(off=off):
                parts = self.parts([even], off)
                self.assertEqual(importer.header_footer_stories(parts), set())


class BodyParagraphs(unittest.TestCase):
    def test_text_boxes_are_not_body_paragraphs(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
        mc = 'xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"'
        box = "<w:txbxContent><w:p><w:r><w:t>In a box</w:t></w:r></w:p></w:txbxContent>"
        document = (
            f"<w:document {w} {mc}><w:body>"
            '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>'
            f"<w:p><w:r><mc:AlternateContent><mc:Choice>{box}</mc:Choice>"
            f"<mc:Fallback>{box}</mc:Fallback></mc:AlternateContent></w:r>"
            "<w:r><w:t>After the box</w:t></w:r></w:p>"
            f"<w:p><w:r><w:pict>{box}</w:pict></w:r></w:p>"
            "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"
            "</w:body></w:document>"
        )
        styles = (
            f"<w:styles {w}>"
            '<w:style w:type="paragraph" w:default="1" w:styleId="Normal">'
            '<w:name w:val="Normal"/></w:style>'
            '<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>'
            "</w:styles>"
        )
        found = importer.body_paragraph_styles(
            {"word/document.xml": document.encode(), "word/styles.xml": styles.encode()}
        )
        self.assertEqual(found, [
            ("Title", "Heading1", "heading 1"),
            ("After the box", "Normal", "Normal"),
            ("", "Normal", "Normal"),
            ("Cell", "Normal", "Normal"),
            ("", None, None),
        ])

    def test_a_paragraph_without_a_style_has_none_unless_one_style_is_the_default(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
        document = (
            f"<w:document {w}><w:body>"
            "<w:p><w:r><w:t>No style</w:t></w:r></w:p>"
            '<w:p><w:pPr><w:pStyle w:val="AlsoDefault"/></w:pPr><w:r><w:t>Named</w:t></w:r></w:p>'
            "</w:body></w:document>"
        )

        def parts(*defaults):
            styles = ""
            for style_id, name in (("Normal", "Normal"), ("AlsoDefault", "Also Default")):
                default = ' w:default="1"' if style_id in defaults else ""
                styles += (
                    f'<w:style w:type="paragraph"{default} w:styleId="{style_id}">'
                    f'<w:name w:val="{name}"/></w:style>'
                )
            return {"word/document.xml": document.encode(),
                    "word/styles.xml": f"<w:styles {w}>{styles}</w:styles>".encode()}

        def found(*defaults):
            return importer.body_paragraph_styles(parts(*defaults))

        named = ("Named", "AlsoDefault", "Also Default")
        self.assertEqual(found("Normal"), [("No style", "Normal", "Normal"), named])
        self.assertEqual(found("AlsoDefault"), [("No style", "AlsoDefault", "Also Default"), named])
        # Two styles marked default, or none: which one Word applied is not known (#149).
        self.assertEqual(found("Normal", "AlsoDefault"), [("No style", None, None), named])
        self.assertEqual(found(), [("No style", None, None), named])
        # formatting.json then leaves the style out for that paragraph only.
        font = {"name": "Calibri", "size": 11, "bold": False, "italic": False,
                "color": "auto", "theme": "minorHAnsi"}
        export = {"format": 1, "complete": True, "runs": False, "runs_note": "", "stories": [
            {"story": "main", "instance": 0, "paragraphs": [
                {"index": i, "text": text, "style": None, "style_builtin": True,
                 "left_indent": 0, "right_indent": 0, "first_line_indent": 0,
                 "space_before": 0, "space_after": 0, "space_before_auto": False,
                 "space_after_auto": False, "line_spacing": 12, "line_spacing_rule": "single",
                 "alignment": "left", "list_string": "", "list_level": None, "font": font}
                for i, text in enumerate(["No style", "Named"])
            ]},
        ]}
        export = importer.read_formatting(json.dumps(export).encode())
        result, _ = importer.compact_formatting(export, parts("Normal", "AlsoDefault"), "x", "y")
        first, second = result["stories"][0]["paragraphs"]
        self.assertNotIn("style_id", first)
        self.assertNotIn("style_name", first)
        self.assertEqual(
            (second["style_id"], second["style_name"]), ("AlsoDefault", "Also Default")
        )

    def test_an_empty_paragraph_with_a_hidden_mark_is_folded_into_the_next(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'

        def paragraph(text, mark="", run="", style=None):
            p_style = f'<w:pStyle w:val="{style}"/>' if style else ""
            mark_xml = f"<w:rPr>{mark}</w:rPr>" if mark else ""
            p_pr = f"<w:pPr>{p_style}{mark_xml}</w:pPr>" if style or mark else ""
            r = f"<w:r><w:rPr>{run}</w:rPr><w:t>{text}</w:t></w:r>" if text or run else ""
            return f"<w:p>{p_pr}{r}</w:p>"

        hidden = "<w:vanish/>"
        document = (
            f"<w:document {w}><w:body>"
            + paragraph("Before")
            + paragraph("", hidden)  # folded into "Impact", as Word folds it
            + paragraph("", '<w:vanish w:val="true"/>')  # folded too
            + paragraph("Impact", style="Heading3")
            + paragraph("Hidden mark", hidden)  # text: not folded
            + paragraph("", '<w:vanish w:val="0"/>')
            + paragraph("", '<w:vanish w:val="false"/>')
            + paragraph("", '<w:vanish w:val="off"/>')
            + paragraph("")
            + paragraph("", "<w:b/>")
            + paragraph("", run=hidden)  # a hidden run, not a hidden mark
            + paragraph("After", style="Heading3")
            + paragraph("", hidden)
            + paragraph("", hidden)
            + paragraph("")  # an empty paragraph after them takes the fold as well
            + "</w:body></w:document>"
        )
        styles = (
            f"<w:styles {w}>"
            '<w:style w:type="paragraph" w:default="1" w:styleId="Normal">'
            '<w:name w:val="Normal"/></w:style>'
            '<w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/>'
            "</w:style></w:styles>"
        )
        parts = {"word/document.xml": document.encode(), "word/styles.xml": styles.encode()}
        normal = ("Normal", "Normal")
        texts = ["Before", "Impact", "Hidden mark", "", "", "", "", "", "", "After", ""]
        self.assertEqual(
            importer.body_paragraph_styles(parts),
            [
                ("Before", *normal),
                # Word gives the entry the formatting of the first paragraph folded into it,
                # so the style of "Impact" is not the one Word applied.
                ("Impact", None, None),
                ("Hidden mark", *normal),
                *[("", *normal)] * 6,
                ("After", "Heading3", "heading 3"),
                ("", None, None),
            ],
        )
        # So the export of such a document lines up with the copy, and the folded entry
        # gets no style id.
        font = {"name": "Calibri", "size": 11, "bold": False, "italic": False,
                "color": "auto", "theme": "minorHAnsi"}
        export = {"format": 1, "complete": True, "runs": False, "runs_note": "", "stories": [
            {"story": "main", "instance": 0, "paragraphs": [
                {"index": i, "text": text, "style": None, "style_builtin": True,
                 "left_indent": 0, "right_indent": 0, "first_line_indent": 0,
                 "space_before": 0, "space_after": 0, "space_before_auto": False,
                 "space_after_auto": False, "line_spacing": 12, "line_spacing_rule": "single",
                 "alignment": "left", "list_string": "", "list_level": None, "font": font}
                for i, text in enumerate(texts)
            ]},
        ]}
        export = importer.read_formatting(json.dumps(export).encode())
        result, note = importer.compact_formatting(export, parts, "x", "y")
        self.assertTrue(result["styles_from_resaved_copy"])
        self.assertNotIn("not matched", note)
        paragraphs = result["stories"][0]["paragraphs"]
        self.assertEqual(
            [p.get("style_id") for p in paragraphs],
            ["Normal", None] + ["Normal"] * 7 + ["Heading3", None],
        )

    def test_every_spelling_of_true_marks_the_default(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
        document = (
            f"<w:document {w}><w:body><w:p><w:r><w:t>Plain</w:t></w:r></w:p></w:body></w:document>"
        )
        for value, expected in (("1", "Body"), ("true", "Body"), ("on", "Body"),
                                ("0", None), ("false", None), ("off", None)):
            styles = (
                f"<w:styles {w}>"
                f'<w:style w:type="paragraph" w:default="{value}" w:styleId="Body">'
                '<w:name w:val="Body"/></w:style></w:styles>'
            )
            with self.subTest(value=value):
                found = importer.body_paragraph_styles(
                    {"word/document.xml": document.encode(), "word/styles.xml": styles.encode()}
                )
                self.assertEqual(found, [("Plain", expected, expected)])

    def test_style_ids_land_on_their_paragraphs_around_a_table(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'

        def paragraph(text, style=None):
            p_pr = f'<w:pPr><w:pStyle w:val="{style}"/></w:pPr>' if style else ""
            return f"<w:p>{p_pr}<w:r><w:t>{text}</w:t></w:r></w:p>"

        def cell(text):
            return f"<w:tc>{paragraph(text)}</w:tc>"

        document = (
            f"<w:document {w}><w:body>{paragraph('Before', 'Title')}<w:tbl>"
            f"<w:tr>{cell('A')}{cell('B')}</w:tr><w:tr>{cell('C')}{cell('D')}</w:tr></w:tbl>"
            f"{paragraph('After', 'Heading1')}</w:body></w:document>"
        )
        styles = f"<w:styles {w}>" + "".join(
            f'<w:style w:type="paragraph"{default} w:styleId="{sid}"><w:name w:val="{sid}"/>'
            "</w:style>"
            for sid, default in (("Normal", ' w:default="1"'), ("Title", ""), ("Heading1", ""))
        ) + "</w:styles>"
        parts = {"word/document.xml": document.encode(), "word/styles.xml": styles.encode()}
        font = {"name": "Calibri", "size": 11, "bold": False, "italic": False,
                "color": "auto", "theme": "minorHAnsi"}
        texts = ["Before", "A", "B", "", "C", "D", "", "After"]
        export = {"format": 1, "complete": True, "runs": False, "runs_note": "", "stories": [
            {"story": "main", "instance": 0, "paragraphs": [
                {"index": i, "text": text, "style": None, "style_builtin": True,
                 "left_indent": 0, "right_indent": 0, "first_line_indent": 0,
                 "space_before": 0, "space_after": 0, "space_before_auto": False,
                 "space_after_auto": False, "line_spacing": 12, "line_spacing_rule": "single",
                 "alignment": "left", "list_string": "", "list_level": None, "font": font}
                for i, text in enumerate(texts)
            ]},
        ]}
        export = importer.read_formatting(json.dumps(export).encode())
        result, _ = importer.compact_formatting(export, parts, "x", "y")
        found = [p.get("style_id") for p in result["stories"][0]["paragraphs"]]
        self.assertEqual(
            found, ["Title", "Normal", "Normal", None, "Normal", "Normal", None, "Heading1"]
        )

    def test_table_row_ends_line_up_with_words_paragraphs(self):
        w = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'

        def cell(text):
            return f"<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"

        document = (
            f"<w:document {w}><w:body><w:p><w:r><w:t>Before</w:t></w:r></w:p><w:tbl>"
            f"<w:tr>{cell('A')}{cell('B')}</w:tr><w:tr>{cell('C')}{cell('D')}</w:tr></w:tbl>"
            "<w:p><w:r><w:t>After</w:t></w:r></w:p></w:body></w:document>"
        )
        parts = {"word/document.xml": document.encode()}

        def export(texts):
            font = {"name": "Calibri", "size": 11, "bold": False, "italic": False,
                    "color": "auto", "theme": "minorHAnsi"}
            paragraphs = [
                {"index": i, "text": text, "style": None, "style_builtin": True,
                 "left_indent": 0, "right_indent": 0, "first_line_indent": 0,
                 "space_before": 0, "space_after": 0, "space_before_auto": False,
                 "space_after_auto": False, "line_spacing": 12, "line_spacing_rule": "single",
                 "alignment": "left", "list_string": "", "list_level": None, "font": font}
                for i, text in enumerate(texts)
            ]
            data = {"format": 1, "complete": True, "runs": False, "runs_note": "",
                    "stories": [{"story": "main", "instance": 0, "paragraphs": paragraphs}]}
            return importer.read_formatting(json.dumps(data).encode())

        # Word's main story of this document: each row ends with a paragraph of its own.
        words = ["Before", "A", "B", "", "C", "D", "", "After"]
        result, note = importer.compact_formatting(export(words), parts, "x", "y")
        self.assertTrue(result["styles_from_resaved_copy"])
        paragraphs = result["stories"][0]["paragraphs"]
        self.assertNotIn("style_id", paragraphs[3])
        # No styles part, so no default style: the copy does not say which style Word applied.
        self.assertNotIn("style_id", paragraphs[4])
        self.assertTrue(all("style_id" not in p for p in paragraphs))
        self.assertNotIn("not matched", note)
        result, note = importer.compact_formatting(
            export(["Before", "A", "B", "C", "D", "After"]), parts, "x", "y"
        )
        self.assertFalse(result["styles_from_resaved_copy"])
        self.assertIn("body styles not matched to the re-saved copy", note)


class Summary(unittest.TestCase):
    """What the import prints about each document."""

    def item(self, word_pages, pages, drawn=()):
        return importer.Checked(
            record={"file": "report.docx", "pages": word_pages},
            pdf=Path("report.pdf"),
            resaved=Path("report.resaved.docx"),
            row="",
            geometry={"page_count": pages, "compat_flags_dropped": []},
            drawn=list(drawn),
        )

    def test_each_document_and_the_count(self):
        lines = importer.summary([self.item(35, 35), self.item(1, 1)], "would import")
        self.assertEqual(
            lines,
            [
                "would import report.docx: 35 pages",
                "would import report.docx: 1 page",
                "corpus-import.py: would import 2 reference renders",
            ],
        )

    def test_a_substituted_font_is_named_with_its_substitute(self):
        face = importer.FontFace(
            path=Path("arial.ttf"), index=0, collection=False, postscript="ArialMT",
            full_name="Arial", version="Version 7.06", cff=False,
        )
        drawn = importer.DrawnFont("Helvetica", face, b"", "ArialMT")
        lines = importer.summary([self.item(1, 1, [drawn])], "imported")
        self.assertEqual(
            lines[1],
            "  note: Helvetica is not embedded; rasterized with Arial Version 7.06, as Windows "
            "substitutes it for Helvetica",
        )


class FormattingNote(unittest.TestCase):
    """SOURCES.md's note on a formatting export, made from the committed file."""

    def result(self, **changes):
        result = {"runs": True, "runs_note": "", "complete": True,
                  "styles_from_resaved_copy": True,
                  "stories": [{"paragraphs": [{}, {}]}, {"paragraphs": [{}]}]}
        result.update(changes)
        return result

    def test_each_part_of_the_note(self):
        note = importer.formatting_note
        self.assertEqual(
            note(self.result()), "formatting as Word computes it: 3 paragraphs, with runs"
        )
        self.assertEqual(
            note(self.result(runs=False, runs_note=importer.SIZE_RUNS_NOTE)),
            "formatting as Word computes it: 3 paragraphs, runs left out (size)",
        )
        self.assertEqual(
            note(self.result(runs=False, complete=False, styles_from_resaved_copy=False)),
            "formatting as Word computes it: 3 paragraphs, without runs, incomplete (time budget), "
            "body styles not matched to the re-saved copy",
        )

    def test_a_file_over_the_limit_loses_its_runs_and_says_so(self):
        font = {"name": "Calibri"}
        paragraphs = [{"index": i, "text": "x", "font": 0, "runs": [[1, 1]] * 2000}
                      for i in range(150)]
        result = self.result(fonts=[font, dict(font, bold=True)], document="x.docx",
                             stories=[{"story": "main", "instance": 0, "paragraphs": paragraphs}])
        self.assertGreater(len(importer.formatting_bytes(result)), importer.MAX_FORMATTING_BYTES)
        data, note = importer.within_size(result, importer.formatting_note(result))
        self.assertLess(len(data), importer.MAX_FORMATTING_BYTES)
        self.assertEqual(
            note, "formatting as Word computes it: 150 paragraphs, runs left out (size)"
        )


class FontFiles(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.temp)

    def test_an_unreadable_face_is_refused_when_it_is_needed(self):
        good = collection(("Other", "Other", "1"), ("Garamond", "Garamond", "2"))
        # The name table is fine, but the face's glyf record (the first of glyf, head and
        # name) points past the end of the file.
        (second,) = struct.unpack(">I", good[16:20])
        record = second + 12
        broken = bytearray(good)
        broken[record + 8 : record + 12] = struct.pack(">I", len(good) + 100)
        (self.temp / "broken.ttc").write_bytes(bytes(broken))
        index = importer.font_index([self.temp])
        self.assertIn("Garamond", index)
        with self.assertRaises(importer.Refused) as caught:
            importer.drawn_font("Garamond", index)
        self.assertIn("Garamond: the font file cannot be read: broken.ttc", str(caught.exception))

    def test_only_the_substituted_styles_of_helvetica_may_have_a_comma(self):
        (self.temp / "arial.ttf").write_bytes(sfnt("ArialMT", "Arial", "Version 7.06"))
        (self.temp / "arialbd.ttf").write_bytes(sfnt("Arial-BoldMT", "Arial Bold", "7.06"))
        (self.temp / "ariali.ttf").write_bytes(sfnt("Arial-ItalicMT", "Arial Italic", "7.06"))
        index = importer.font_index([self.temp])
        self.assertEqual(importer.drawn_font("Helvetica", index).substitute, "ArialMT")
        self.assertEqual(importer.drawn_font("Helvetica,Bold", index).face.full_name, "Arial Bold")
        self.assertEqual(importer.drawn_font("ArialMT", index).substitute, "")
        # Styles Word's PDFs have not shown are not guessed.
        refused = ("Helvetica,Italic", "Helvetica,BoldItalic", "Helvetica,Oblique", "ArialMT,Bold")
        for name in refused:
            with self.assertRaises(importer.Refused) as caught:
                importer.drawn_font(name, index)
            self.assertIn(f"{name}: Word names a style it synthesizes", str(caught.exception))

    def test_a_pdf_font_name_that_would_break_the_row_is_refused(self):
        (self.temp / "font.ttf").write_bytes(sfnt("Gara|mond", "Garamond", "Version 1.0"))
        index = importer.font_index([self.temp])
        for name in ("Gara|mond", "Gara\x07mond"):
            with self.assertRaises(importer.Refused) as caught:
                importer.drawn_font(name, index)
            self.assertIn("unexpected font name in the PDF", str(caught.exception))

    def test_a_folder_that_cannot_be_listed_is_refused(self):
        with mock.patch.object(Path, "iterdir", side_effect=PermissionError("denied")):
            with self.assertRaises(importer.Refused) as caught:
                importer.font_index([self.temp])
        self.assertIn("cannot be listed", str(caught.exception))

    def test_files_that_are_not_fonts_are_skipped(self):
        (self.temp / "broken.ttf").write_bytes(b"\x00\x01\x00\x00" + b"\xff" * 3)
        (self.temp / "empty.otf").write_bytes(b"")
        (self.temp / "notes.txt").write_bytes(sfnt("Hidden"))
        (self.temp / "font.ttf").write_bytes(sfnt("Found"))
        self.assertEqual(sorted(importer.font_index([self.temp])), ["Found"])

    def test_a_missing_folder_is_refused(self):
        with self.assertRaises(importer.Refused):
            importer.font_index([self.temp / "missing"])

    def test_us_english_windows_names_come_first(self):
        mac = "Mac Name".encode("mac_roman")
        german = "Deutscher Name".encode("utf-16-be")
        english = "English Name".encode("utf-16-be")
        records = [(1, 0, 0, 4, mac), (3, 1, 0x407, 4, german), (3, 1, 0x409, 4, english),
                   (1, 0, 0, 6, b"OnlyMac")]
        storage, packed = b"", b""
        for platform, encoding, language, name_id, data in records:
            packed += struct.pack(">HHHHHH", platform, encoding, language, name_id, len(data),
                                  len(storage))
            storage += data
        table = struct.pack(">HHH", 0, len(records), 6 + len(packed)) + packed + storage
        self.assertEqual(importer.name_strings(table), {4: "English Name", 6: "OnlyMac"})

    def test_the_cut_out_face_keeps_its_tables(self):
        data = collection(("First", "First", "1"), ("Second", "Second Font", "2"))
        (self.temp / "pair.ttc").write_bytes(data)
        faces = importer.font_faces(self.temp / "pair.ttc")
        self.assertEqual([(f.index, f.postscript) for f in faces], [(0, "First"), (1, "Second")])
        cut = importer.face_bytes(faces[1])
        (self.temp / "cut.ttf").write_bytes(cut)
        read = lambda offset, size: cut[offset : offset + size]
        tables = importer.table_directory(read, 0)
        (second,) = struct.unpack(">I", data[16:20])
        original = importer.table_directory(lambda o, n: data[o : o + n], second)
        self.assertEqual(sorted(tables), sorted(original))
        for tag, (offset, length) in tables.items():
            start, size = original[tag]
            if tag != b"head":
                self.assertEqual(cut[offset : offset + length], data[start : start + size])
            self.assertEqual(offset % 4, 0)
        # Each table's checksum and head's checkSumAdjustment are right for the new file.
        (count,) = struct.unpack(">H", cut[4:6])
        for record in range(12, 12 + 16 * count, 16):
            tag, checksum, offset, length = struct.unpack(">4sIII", cut[record : record + 16])
            table = bytearray(cut[offset : offset + length])
            if tag == b"head":
                table[8:12] = bytes(4)
            self.assertEqual(checksum, importer.checksum32(table), tag)
        self.assertEqual(importer.checksum32(cut), 0xB1B0AFBA)


class PageOrder(unittest.TestCase):
    def test_pages_are_sorted_by_number(self):
        names = [Path(f"page-{n}.pgm") for n in (10, 9, 1, 2)]
        self.assertEqual(
            [p.name for p in importer.in_page_order(names)],
            ["page-1.pgm", "page-2.pgm", "page-9.pgm", "page-10.pgm"],
        )

    def test_no_fonts(self):
        self.assertEqual(importer.not_embedded(PDFFONTS.split("-")[0]), [])


class EmbeddedFonts(unittest.TestCase):
    """embedded_fonts(): a re-saved copy may embed only the OFL test fonts the notices name
    (#145), on the parts of E-embedded-font, which embeds Liberation Mono Regular."""

    MONO = "tests/fonts/liberation/LiberationMono-Regular.ttf"
    MONO_SHA256 = "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1"
    PART = "word/fonts/font1.odttf"
    FOREIGN = sfnt("ForeignSans", "Foreign Sans")

    def setUp(self):
        self.doc = next(d for d in rules.documents() if d.name == "E-embedded-font")
        self.parts = dict(rules.parts(self.doc))
        self.allowed = importer.ofl_test_fonts()
        self.key = rules.EMBEDDED_MONO.key
        self.font = (importer.ROOT / self.MONO).read_bytes()

    def check(self, parts=None):
        return importer.embedded_fonts(self.parts if parts is None else parts, self.allowed)

    def replaced(self, name, old, new):
        parts = dict(self.parts)
        self.assertIn(old, parts[name])
        parts[name] = parts[name].replace(old, new)
        return parts

    def test_a_relationship_without_an_id_or_with_a_repeated_one_is_refused(self):
        # package_relationships() keeps one relationship per Id, while the reader takes the
        # first of several that match: the re-check's copy had two fontTable relationships
        # without an Id, the first leading to a font table that the importer never saw.
        rels = "word/_rels/document.xml.rels"
        font_table = (b'<Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/'
                      b'relationships/fontTable" Target="fontTable.dat"/>')
        other = (b'<Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/'
                 b'relationships/settings" Target="settings.xml"/>')
        no_id = self.replaced(rels, b"</Relationships>", font_table + other + b"</Relationships>")
        problems, _ = self.check(no_id)
        self.assertEqual(problems.count(f"{rels}: a relationship has no Id"), 2, problems)
        empty_id = self.replaced(rels, b"</Relationships>",
                                 b'<Relationship Id="" Type="t" Target="x.xml"/></Relationships>')
        self.assertIn(f"{rels}: a relationship has no Id", self.check(empty_id)[0])
        first = re.search(rb'Id="([^"]+)"', self.parts[rels]).group(1)
        twice = self.replaced(rels, b"</Relationships>",
                              b'<Relationship Id="' + first + b'" Type="t" Target="x.xml"/>'
                              b"</Relationships>")
        self.assertIn(f"{rels}: the relationship Id {first.decode()!r} is given twice",
                      self.check(twice)[0])
        # Every relationship of the rule document has an Id of its own.
        self.assertEqual(importer.relationship_id_problems(self.parts), [])

    def test_the_test_fonts_are_the_font_files_the_notices_name_under_the_ofl(self):
        self.assertEqual(self.allowed[self.MONO_SHA256], self.MONO)
        self.assertEqual(
            self.allowed["f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595"],
            "tests/fonts/carlito/Carlito-Regular.ttf")
        # Every font file of both folders, and no license file.
        files = sorted(p.relative_to(importer.ROOT).as_posix()
                       for folder in ("tests/fonts", "tests/fonts-word")
                       for p in (importer.ROOT / folder).rglob("*")
                       if p.suffix in (".ttf", ".otf"))
        self.assertEqual(sorted(self.allowed.values()), files)
        for digest, path in self.allowed.items():
            self.assertEqual(sha256((importer.ROOT / path).read_bytes()), digest, path)

    def test_only_a_section_under_the_ofl_names_a_test_font_and_only_with_its_hash(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        fonts = root / "tests" / "fonts"
        fonts.mkdir(parents=True)
        files = {name: sfnt(name) for name in ("Open", "Other", "Changed", "Gone")}
        for name, data in files.items():
            if name != "Gone":
                (fonts / f"{name}.ttf").write_bytes(data)

        def listed(name, digest=None):
            return f"`tests/fonts/{name}.ttf`\n  (SHA-256 `{digest or sha256(files[name])}`)"

        (root / "THIRD-PARTY-NOTICES.md").write_text(
            "# Notices\n\n### Open\n\n- Files: " + listed("Open") + ", " + listed("Gone")
            + ", " + listed("Changed", "0" * 64) + "\n- License: SIL Open Font\n  License 1.1.\n\n"
            "### Other\n\n- Files: " + listed("Other") + "\n- License: Apache-2.0.\n",
            encoding="utf-8")
        self.assertEqual(importer.ofl_test_fonts(root),
                         {sha256(files["Open"]): "tests/fonts/Open.ttf"})

    def test_the_rule_document_embeds_a_test_font(self):
        self.assertEqual(self.check(), ([], [importer.EmbeddedFont(
            self.PART, "Liberation Mono", self.MONO, self.MONO_SHA256)]))

    def test_a_package_without_fonts_has_none(self):
        self.assertEqual(self.check(dict(rules.parts(rules.documents()[0]))), ([], []))

    def test_a_foreign_font_is_refused_by_its_part(self):
        parts = dict(self.parts)
        parts[self.PART] = rules.obfuscated(self.FOREIGN, self.key)
        self.assertEqual(self.check(parts), ([
            f"{self.PART}, the embedRegular of 'Liberation Mono', is not one of the OFL test "
            f"fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(self.FOREIGN)})"], []))

    def test_a_test_font_changed_after_its_first_32_bytes_is_refused(self):
        # As a subset of the font would be.
        changed = bytearray(self.font)
        changed[1000] ^= 1
        parts = dict(self.parts)
        parts[self.PART] = rules.obfuscated(bytes(changed), self.key)
        problems, fonts = self.check(parts)
        self.assertEqual(fonts, [])
        self.assertIn(f"(SHA-256 {sha256(bytes(changed))})", problems[0])

    def test_the_key_de_obfuscates_the_part(self):
        # The same part read with another key is another font; stored plain, with or without
        # a key, it is the test font.
        other = self.replaced("word/fontTable.xml", self.key.encode(),
                              b"{11111111-2222-3333-4444-555555555555}")
        self.assertEqual(self.check(other)[1], [])
        plain = dict(self.parts)
        plain[self.PART] = self.font
        self.assertEqual(len(self.check(plain)[1]), 1)
        no_key = self.replaced("word/fontTable.xml", f' w:fontKey="{self.key}"'.encode(), b"")
        self.assertEqual(self.check(no_key)[0], [
            f"{self.PART}, the embedRegular of 'Liberation Mono', is not one of the OFL test "
            f"fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(self.parts[self.PART])})"])
        no_key[self.PART] = self.font
        self.assertEqual(len(self.check(no_key)[1]), 1)
        self.assertEqual(self.check(no_key)[0], [])
        foreign = dict(no_key)
        foreign[self.PART] = self.FOREIGN
        self.assertEqual(self.check(foreign)[1], [])

    def test_the_key_takes_the_pairs_of_digits_from_the_last(self):
        self.assertEqual(importer.font_key("{00010203-0405-0607-0809-0A0B0C0D0E0F}"),
                         bytes(range(15, -1, -1)))
        for value in ("00010203-0405-0607-0809-0A0B0C0D0E0F", "{0}", " {00010203-0405-0607-"
                      "0809-0A0B0C0D0E0F}", "{00010203-0405-0607-0809-0A0B0C0D0E0G}"):
            self.assertIsNone(importer.font_key(value), value)
        bad = self.replaced("word/fontTable.xml", self.key.encode(), b"{0}")
        self.assertEqual(self.check(bad), ([
            "word/fontTable.xml: the embedRegular of 'Liberation Mono' has a w:fontKey that is "
            "not a GUID"], []))
        # Lower-case digits are read too, as officewright-doc's reader reads them, and give
        # the same key.
        self.assertEqual(importer.font_key("{00010203-0405-0607-0809-0a0b0c0d0e0f}"),
                         bytes(range(15, -1, -1)))
        lower = self.replaced("word/fontTable.xml", self.key.encode(), self.key.lower().encode())
        self.assertNotEqual(self.key.lower(), self.key)
        self.assertEqual(self.check(lower), self.check())
        self.assertEqual(len(self.check(lower)[1]), 1)

    def test_a_package_that_names_an_entry_twice_is_refused(self):
        # Also when the names differ only in case, as OPC part names are compared.
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        foreign = rules.obfuscated(self.FOREIGN, self.key)
        mixed = "word/FONTS/Font1.odttf"
        for first, second, also in ((self.PART, self.PART, ""),
                                    (self.PART, mixed, f", also as {mixed}"),
                                    (mixed, self.PART, f", also as {self.PART}")):
            with self.subTest(first=first, second=second):
                path = folder / "copy.docx"
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore")  # zipfile warns of the repeated name
                    with zipfile.ZipFile(path, "w") as archive:
                        archive.writestr(first, foreign)
                        archive.writestr(second, self.parts[self.PART])
                with self.assertRaises(ValueError) as caught:
                    importer.read_parts(path)
                self.assertEqual(str(caught.exception),
                                 f"copy.docx names the entry {first} twice{also}")
        # A repeated part that holds no font is refused as well: a repeated relationships
        # part could lead the font table's entry to one font while the other leads it to a
        # foreign one.
        types, rels = "[Content_Types].xml", "word/_rels/fontTable.xml.rels"
        for original, name in ((types, types), (rels, rels), (types, "[content_types].XML"),
                               (rels, "word/_rels/fontTable.xml.rel%73")):
            with self.subTest(name):
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore")  # zipfile warns of the repeated name
                    with zipfile.ZipFile(path, "w") as archive:
                        for part, data in self.parts.items():
                            archive.writestr(part, data)
                        archive.writestr(name, self.parts[original])
                with self.assertRaises(ValueError) as caught:
                    importer.read_parts(path)
                also = "" if name == original else f", also as {name}"
                self.assertEqual(str(caught.exception),
                                 f"copy.docx names the entry {original} twice{also}")
        # Names that differ otherwise are read, and Word's names of the rule document.
        with zipfile.ZipFile(path, "w") as archive:
            for part, data in self.parts.items():
                archive.writestr(part, data)
        self.assertEqual(importer.read_parts(path), self.parts)
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr(self.PART, foreign)
            archive.writestr("word/fonts/font2.odttf", foreign)
        self.assertEqual(importer.read_parts(path),
                         {self.PART: foreign, "word/fonts/font2.odttf": foreign})

    def test_a_font_part_no_entry_names_is_refused_wherever_it_is(self):
        # Even the test font: nothing says how to read a part no entry names. A name read as
        # OPC reads part names (part_key) is under word/fonts/, also when its content type is
        # not a font's.
        for name in ("word/fonts/font2.odttf", "word/Fonts/font9.odttf", "word/FONTS/font2.dat",
                     "%77ord/fonts/font2.dat", "word\\fonts\\font2.dat", "/word/fonts/font2.dat"):
            parts = dict(self.parts)
            parts[name] = self.parts[self.PART]
            parts["[Content_Types].xml"] = parts["[Content_Types].xml"].replace(
                b"</Types>", b'<Override PartName="/word/FONTS/font2.dat" '
                b'ContentType="application/octet-stream"/></Types>')
            self.assertEqual(self.check(parts)[0],
                             [f"{name} is an embedded font that no font table entry names"], name)
        # A part outside word/fonts/ that a font content type or a font relationship marks.
        typed = self.replaced("[Content_Types].xml", b"</Types>",
                              b'<Override PartName="/word/media/a.bin" ContentType="application/'
                              b'vnd.openxmlformats-officedocument.obfuscatedFont"/></Types>')
        typed["word/media/a.bin"] = self.FOREIGN
        related = self.replaced(
            "word/_rels/document.xml.rels", b"</Relationships>",
            b'<Relationship Id="rId99" Type="http://schemas.openxmlformats.org/officeDocument/'
            b'2006/relationships/font" Target="media/b.bin"/></Relationships>')
        related["word/media/b.bin"] = self.FOREIGN
        # The same with the names spelled otherwise in [Content_Types].xml and the target.
        typed_encoded = self.replaced("[Content_Types].xml", b"</Types>",
                                      b'<Override PartName="/WORD/media/%61.bin" ContentType='
                                      b'"application/x-font-ttf"/></Types>')
        typed_encoded["word/media/a.bin"] = self.FOREIGN
        related_encoded = self.replaced(
            "word/_rels/document.xml.rels", b"</Relationships>",
            b'<Relationship Id="rId99" Type="http://schemas.openxmlformats.org/officeDocument/'
            b'2006/relationships/font" Target="Media/%62.bin"/></Relationships>')
        related_encoded["word/media/b.bin"] = self.FOREIGN
        # And an entry spelled otherwise than the part name [Content_Types].xml types, and a
        # Default whose extension is percent-encoded.
        entry_encoded = dict(typed)
        entry_encoded["word/media/%61.bin"] = entry_encoded.pop("word/media/a.bin")
        default_encoded = self.replaced("[Content_Types].xml", b"</Types>",
                                        b'<Default Extension="F%4Ft" ContentType="font/ttf"/>'
                                        b"</Types>")
        default_encoded["word/media/c.fot"] = self.FOREIGN
        for parts, name in ((typed, "word/media/a.bin"), (related, "word/media/b.bin"),
                            (typed_encoded, "word/media/a.bin"),
                            (related_encoded, "word/media/b.bin"),
                            (entry_encoded, "word/media/%61.bin"),
                            (default_encoded, "word/media/c.fot")):
            self.assertEqual(self.check(parts)[0],
                             [f"{name} is an embedded font that no font table entry names"], name)

    def test_an_entry_that_leads_to_no_font_part_is_refused(self):
        entry = "word/fontTable.xml: the embedRegular of 'Liberation Mono'"
        rels = "word/_rels/fontTable.xml.rels"
        cases = [
            (self.replaced("word/fontTable.xml", b'r:id="rId1"', b'r:id="rId7"'),
             f"{entry} names no font relationship of its part"),
            (self.replaced(rels, b"relationships/font\"", b"relationships/image\""),
             f"{entry} names no font relationship of its part"),
            (self.replaced(rels, b'Target="fonts/font1.odttf"', b'Target="fonts/gone.odttf"'),
             f"{entry} is in word/fonts/gone.odttf, which the package does not have"),
            # A missing target is named as the package writes it.
            (self.replaced(rels, b'Target="fonts/font1.odttf"', b'Target="Fonts/Gone.odttf"'),
             f"{entry} is in word/Fonts/Gone.odttf, which the package does not have"),
            (self.replaced(rels, b'Target="fonts/font1.odttf"', b'Target="/Fonts/G%6Fne.odttf"'),
             f"{entry} is in Fonts/G%6Fne.odttf, which the package does not have"),
            (self.replaced(rels, b'Target="fonts/font1.odttf"',
                           b'Target="file:///font.ttf" TargetMode="External"'),
             f"{entry} is in a file outside the package, which the package does not have"),
        ]
        for parts, problem in cases:
            with self.subTest(problem):
                problems, fonts = self.check(parts)
                self.assertIn(problem, problems)
                self.assertEqual(fonts, [])

    def test_a_target_is_resolved_against_its_folder_as_written(self):
        # The font table in a folder whose name holds a percent-encoded "%" (%25), its font at
        # f.bin beside it: a reader decodes the folder and the target once, so the font is
        # <folder>/f.bin, which holds a synthetic foreign font. Decoding the folder twice
        # would take the test font in the decoy folder for it.
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        foreign = rules.obfuscated(self.FOREIGN, self.key)
        for written, decoy in (("d%2577", "dw"), ("word%252F", "word"), ("w%256Frd", "word")):
            with self.subTest(written):
                parts = {}
                for name, data in self.parts.items():
                    if name == "word/_rels/document.xml.rels":
                        data = data.replace(b'Target="fontTable.xml"',
                                            f'Target="../{written}/fontTable.xml"'.encode())
                    elif name == "[Content_Types].xml":
                        data = data.replace(b'"/word/fontTable.xml"',
                                            f'"/{written}/fontTable.xml"'.encode())
                    elif name == "word/_rels/fontTable.xml.rels":
                        name = f"{written}/_rels/fontTable.xml.rels"
                        data = data.replace(b'Target="fonts/font1.odttf"', b'Target="f.bin"')
                    elif name == "word/fontTable.xml":
                        name = f"{written}/fontTable.xml"
                    elif name == self.PART:
                        continue
                    parts[name] = data
                parts[f"{written}/f.bin"] = foreign
                parts[f"{decoy}/f.bin"] = self.parts[self.PART]
                path = folder / "copy.docx"
                with zipfile.ZipFile(path, "w") as archive:
                    for name, data in parts.items():
                        archive.writestr(name, data)
                self.assertEqual(self.check(importer.read_parts(path)), ([
                    f"{written}/f.bin, the embedRegular of 'Liberation Mono', is not one of the "
                    f"OFL test fonts THIRD-PARTY-NOTICES.md names (SHA-256 "
                    f"{sha256(self.FOREIGN)})"], []))
        # With the test font in that folder, the copy is accepted, the font found where the
        # folder's name says.
        parts[f"{written}/f.bin"] = self.parts[self.PART]
        self.assertEqual(self.check(parts)[1], [importer.EmbeddedFont(
            f"{written}/f.bin", "Liberation Mono", self.MONO, self.MONO_SHA256)])
        # A target missing there is named in the folder as written.
        rels = f"{written}/_rels/fontTable.xml.rels"
        parts[rels] = parts[rels].replace(b'Target="f.bin"', b'Target="Gone.bin"')
        self.assertIn(f"{written}/fontTable.xml: the embedRegular of 'Liberation Mono' is in "
                      f"{written}/Gone.bin, which the package does not have", self.check(parts)[0])

    def test_a_font_table_is_found_by_its_relationship_and_its_entries_at_any_depth(self):
        # Whatever the font table is named, and however deep its entry is, the font it leads
        # to through a font relationship is checked: the test font found, a foreign one
        # refused by its part.
        foreign = rules.obfuscated(self.FOREIGN, self.key)
        refused = ("word/media/f.bin, the embedRegular of 'Liberation Mono', is not one of the "
                   f"OFL test fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(self.FOREIGN)})")
        packages = re_check_packages(self.parts, self.parts[self.PART], self.key, "font")
        for table, parts in packages.items():
            with self.subTest(table):
                self.assertEqual(self.check(parts), ([], [importer.EmbeddedFont(
                    "word/media/f.bin", "Liberation Mono", self.MONO, self.MONO_SHA256)]))
                parts = dict(parts)
                parts["word/media/f.bin"] = foreign
                self.assertEqual(self.check(parts), ([refused], []))
        # A font table under the Strict relationship type.
        rels = "word/_rels/document.xml.rels"
        strict = dict(packages["word/fontTable.dat"])
        strict[rels] = strict[rels].replace(
            b"http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable",
            b"http://purl.oclc.org/ooxml/officeDocument/relationships/fontTable")
        self.assertNotEqual(strict[rels], packages["word/fontTable.dat"][rels])
        strict["word/media/f.bin"] = foreign
        self.assertEqual(self.check(strict), ([refused], []))
        # Every relationship of a font table, of any type, leads to a part that must be a
        # font an entry names; the same relationship of another part does not.
        picture = (b'<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/'
                   b'officeDocument/2006/relationships/image" Target="media/x.png"/>'
                   b"</Relationships>")
        extra = self.replaced("word/_rels/fontTable.xml.rels", b"</Relationships>", picture)
        extra["word/media/x.png"] = b"\x89PNG\r\n\x1a\n" + bytes(64)
        self.assertEqual(self.check(extra), (
            ["word/media/x.png is an embedded font that no font table entry names"],
            self.check()[1]))
        other = self.replaced(rels, b"</Relationships>", picture)
        other["word/media/x.png"] = extra["word/media/x.png"]
        self.assertEqual(self.check(other), self.check())
        # A target outside the package, or one it does not have, holds nothing to check.
        nothing = self.replaced("word/_rels/fontTable.xml.rels", b"</Relationships>", (
            b'<Relationship Id="rId8" Type="http://schemas.openxmlformats.org/officeDocument/'
            b'2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>'
        ) + picture)
        self.assertEqual(self.check(nothing), self.check())
        # An embedding element outside a font element is no entry, and is not read.
        stray = self.replaced("word/fontTable.xml", b"</w:fonts>",
                              b'<w:embedBold r:id="rId7"/></w:fonts>')
        self.assertEqual(self.check(stray), self.check())

    def moved_font(self, target, entries, rels="word/_rels/fontTable.xml.rels"):
        """The rule document's parts with the font table's relationship (in the entry rels)
        going to target, and entries in place of the font part."""
        parts = {n: d for n, d in self.parts.items() if n not in (self.PART, rels)}
        parts[rels] = self.parts["word/_rels/fontTable.xml.rels"].replace(
            b'Target="fonts/font1.odttf"', f'Target="{target}"'.encode())
        parts.update(entries)
        return parts

    def test_a_target_is_resolved_as_written_before_it_is_read_as_a_part_name(self):
        # officewright-opc removes "." and ".." before it decodes anything: the foreign font
        # is where it resolves the target; the test font is where decoding first would
        # resolve it.
        foreign = rules.obfuscated(self.FOREIGN, self.key)
        mono = self.parts[self.PART]
        for target, read, decoded_first in (
            ("x/%2E%2E/../f.bin", "word/x/f.bin", "f.bin"),
            ("x/%2E/../f.bin", "word/x/f.bin", "word/f.bin"),
            ("a%5Cb/../f.bin", "word/f.bin", "word/a/f.bin"),
            ("a%2Fb/../f.bin", "word/f.bin", "word/a/f.bin"),
            ("a\\b/../f.bin", "word/f.bin", "word/a/f.bin"),
            ("x//../f.bin", "word/x/f.bin", "word/f.bin"),
        ):
            with self.subTest(target):
                parts = self.moved_font(target, {read: foreign, decoded_first: mono})
                self.assertEqual(self.check(parts), ([
                    f"{read}, the embedRegular of 'Liberation Mono', is not one of the OFL test "
                    f"fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(self.FOREIGN)})"], []))
        # The source's folder is read with a backslash as a slash, as the entry names it.
        parts = self.moved_font("x/../f.bin", {"word/f.bin": foreign, "f.bin": mono},
                                rels="word\\_rels\\fontTable.xml.rels")
        self.assertEqual(self.check(parts)[0][0][:len("word/f.bin, ")], "word/f.bin, ")
        self.assertEqual(importer.resolve_target("word", "../../f.bin"), "f.bin")
        self.assertEqual(importer.resolve_target("", "/word/./fonts/f.odttf"),
                         "word/fonts/f.odttf")


def sfnt_of(postscript, count=9):
    """A synthetic TrueType font of count tables: its name table and tables of 64 bytes
    under the tags of TrueType's required tables, sorted as a table directory sorts them."""
    tags = [b"OS/2", b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp", b"post"]
    tables = [(b"name", name_table({4: postscript, 6: postscript}))]
    tables += [(tag, bytes(range(64))) for tag in tags[: count - 1]]
    tables.sort()
    head, body = directory(b"\x00\x01\x00\x00", tables, 12 + 16 * len(tables))
    return head + body


def sfnt_tables(font):
    """The (tag, bytes) of each table of a font's table directory, in its order."""
    count = struct.unpack_from(">H", font, 4)[0]
    return [(tag, font[offset : offset + length]) for tag, _, offset, length in (
        struct.unpack_from(">4sIII", font, 12 + 16 * k) for k in range(count))]


MC = "http://schemas.openxmlformats.org/markup-compatibility/2006"


def re_check_packages(parts, font, key, kind):
    """E-embedded-font's parts made into the two packages of the PR's re-check, by the name
    of the part that holds the font table's entry: word/fontTable.dat, the font table
    renamed, and word/fontTable.xml, its embedRegular under mc:AlternateContent and
    mc:Fallback. In each the entry has the w:fontKey key, and the font table's relationship,
    of the given kind (font, image), leads to font in word/media/f.bin."""
    relationship = f'relationships/{kind}" Target="media/f.bin"'.encode()
    rels = parts["word/_rels/fontTable.xml.rels"].replace(
        b'relationships/font" Target="fonts/font1.odttf"', relationship)
    table = parts["word/fontTable.xml"].replace(rules.EMBEDDED_MONO.key.encode(), key.encode())
    common = {n: d for n, d in parts.items() if n not in (
        "word/fonts/font1.odttf", "word/fontTable.xml", "word/_rels/fontTable.xml.rels")}
    common["word/media/f.bin"] = font
    renamed = dict(common)
    renamed["word/fontTable.dat"] = table
    renamed["word/_rels/fontTable.dat.rels"] = rels
    renamed["word/_rels/document.xml.rels"] = renamed["word/_rels/document.xml.rels"].replace(
        b'Target="fontTable.xml"', b'Target="fontTable.dat"')
    renamed["[Content_Types].xml"] = renamed["[Content_Types].xml"].replace(
        b'"/word/fontTable.xml"', b'"/word/fontTable.dat"')
    alternate = dict(common)
    alternate["word/fontTable.xml"] = re.sub(
        rb"(<w:embedRegular [^>]*/>)",
        f'<mc:AlternateContent xmlns:mc="{MC}"><mc:Fallback>'.encode() + rb"\1"
        + b"</mc:Fallback></mc:AlternateContent>", table)
    alternate["word/_rels/fontTable.xml.rels"] = rels
    return {"word/fontTable.dat": renamed, "word/fontTable.xml": alternate}


def zipped(entries):
    """A ZIP package of the (name, bytes) entries."""
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        for name, data in entries:
            archive.writestr(name, data)
    return out.getvalue()


def checksum(data):
    """The OpenType checksum: the sum of the big-endian 32-bit words, zero-padded."""
    data = bytes(data) + bytes(-len(data) % 4)
    return sum(struct.unpack(f">{len(data) // 4}I", data)) & 0xFFFFFFFF


def font_table(font, tag):
    """The bytes of a font's table."""
    return dict(sfnt_tables(font))[tag]


def name_records_of(table):
    """The records of a name table of format 0, in their order: (platform, encoding,
    language, name ID) and the string's bytes."""
    _, count, storage = struct.unpack_from(">HHH", table)
    out = []
    for k in range(count):
        *ids, length, offset = struct.unpack_from(">HHHHHH", table, 6 + 12 * k)
        out.append((tuple(ids), table[storage + offset : storage + offset + length]))
    return out


def name_table_of(records, shared=False, gap=b"", tail=b""):
    """A name table of format 0 of the records, their strings after them in their order, or,
    shared, a string found in those before it stored only there, as Word stores them; gap
    goes between the records and the strings, tail after the strings."""
    head, strings = b"", b""
    for ids, text in records:
        at = strings.find(text) if shared else -1
        if at < 0:
            at = len(strings)
            strings += text
        head += struct.pack(">HHHHHH", *ids, len(text), at)
    return struct.pack(">HHH", 0, len(records), 6 + len(head) + len(gap)) + head + gap + (
        strings + tail)


def renamed_records(table, names=None, codecs=None):
    """The records of a name table with the strings of the name IDs that names maps to a text
    replaced, by default the family, unique and full names (IDs 1, 3 and 4) as Word renames
    them, in the text of each platform (codecs maps a platform to another)."""
    names = {1: WORD_NAME, 3: f"{WORD_NAME}:Subset", 4: WORD_NAME} if names is None else names
    codecs = {0: "utf-16-be", 1: "ascii", 3: "utf-16-be", **(codecs or {})}
    return [(ids, names[ids[3]].encode(codecs[ids[0]]) if ids[3] in names else text)
            for ids, text in name_records_of(table)]


def with_adjustment(font, head=None):
    """The font with head's checkSumAdjustment computed again for all of it (OpenType), head
    being the offset of the head table."""
    if head is None:
        head = next(offset for tag, _, offset, _ in (
            struct.unpack_from(">4sIII", font, 12 + 16 * k)
            for k in range(struct.unpack_from(">H", font, 4)[0])) if tag == b"head")
    out = bytearray(font)
    out[head + 8 : head + 12] = bytes(4)
    out[head + 8 : head + 12] = struct.pack(">I", (0xB1B0AFBA - checksum(out)) & 0xFFFFFFFF)
    return bytes(out)


def as_word_embeds(font, name_table, order=None):
    """The font as Word embeds it again with name_table for its name table: every table laid
    out again after the table directory in the order of their offsets (or of the tags of
    order), each padded to four bytes, the name table's record given its checksum and length
    while the others keep theirs, and head's checkSumAdjustment computed again. Given Word's
    name table, this is byte for byte the font of E-embedded-font's re-saved copy."""
    count = struct.unpack_from(">H", font, 4)[0]
    records = [struct.unpack_from(">4sIII", font, 12 + 16 * k) for k in range(count)]
    tables = {tag: font[offset : offset + length] for tag, _, offset, length in records}
    tables[b"name"] = name_table
    layout = order or [tag for tag, _, _, _ in sorted(records, key=lambda record: record[2])]
    offsets, body = {}, b""
    for tag in layout:
        offsets[tag] = 12 + 16 * count + len(body)
        body += tables[tag] + bytes(-len(tables[tag]) % 4)
    directory = font[:12]
    for tag, sum_, _, _ in records:
        sum_ = checksum(name_table) if tag == b"name" else sum_
        directory += struct.pack(">4sIII", tag, sum_, offsets[tag], len(tables[tag]))
    return with_adjustment(directory + body, offsets[b"head"])


class FontContent(unittest.TestCase):
    """foreign_fonts(): every entry of a re-saved copy is checked by what it holds, whatever
    its name, relationships and content type say (#145)."""

    PART = "word/fonts/font1.odttf"
    MESSAGE = "holds a font that is none of the OFL test fonts THIRD-PARTY-NOTICES.md names"

    def setUp(self):
        self.doc = next(d for d in rules.documents() if d.name == "E-embedded-font")
        self.parts = dict(rules.parts(self.doc))
        self.key = rules.EMBEDDED_MONO.key
        self.tails = importer.font_tails(importer.ofl_test_fonts())
        self.mono = rules.EMBEDDED_MONO.data()
        self.foreign = sfnt_of("ForeignSans")

    def check(self, parts):
        return importer.foreign_fonts(list(parts.items()), self.tails)

    def test_fonts_are_found_by_their_content(self):
        for signature in (b"\x00\x01\x00\x00", b"true", b"OTTO", b"ttcf", b"wOFF", b"wOF2"):
            self.assertTrue(importer.holds_font(signature + bytes(60)), signature)
        eot = bytearray(80)
        eot[0:4] = (80).to_bytes(4, "little")
        eot[34:36] = b"\x4c\x50"
        self.assertTrue(importer.holds_font(bytes(eot)))
        eot[0:4] = (81).to_bytes(4, "little")
        self.assertFalse(importer.holds_font(bytes(eot)))
        # Its length without the magic number is not a font either.
        eot[0:4] = (80).to_bytes(4, "little")
        eot[34:36] = b"\x4c\x51"
        self.assertFalse(importer.holds_font(bytes(eot)))
        # As stored, obfuscated, and with its signature gone; the test font too.
        for font in (self.foreign, self.mono, sfnt_of("Five", 5)):
            self.assertTrue(importer.holds_font(font))
            self.assertTrue(importer.holds_font(rules.obfuscated(font, self.key)))
            self.assertTrue(importer.holds_font(bytes(4) + font[4:]))
        # The limit: an obfuscated font of four tables keeps only two records as stored.
        self.assertTrue(importer.holds_font(sfnt_of("Four", 4)))
        self.assertFalse(importer.holds_font(rules.obfuscated(sfnt_of("Four", 4), self.key)))
        # The first font of a collection of 20, whose records start at byte 104, past where
        # a single font's do.
        collection = b"ttcf" + struct.pack(">HHI", 1, 0, 20) + struct.pack(">20I", *[92] * 20)
        self.assertEqual(len(collection), 92)
        first = sfnt_of("InCollection")
        table_start = len(collection) + 12
        head, body = directory(b"\x00\x01\x00\x00", sorted(
            (tag, first[offset : offset + length]) for tag, _, offset, length in (
                struct.unpack_from(">4sIII", first, 12 + 16 * k) for k in range(9))),
            table_start + 16 * 9)
        packed = collection + head + body
        self.assertTrue(importer.holds_font(rules.obfuscated(packed, self.key)))
        # Not a font: records with printable tags whose tables are not after them, or are not
        # within the data; random bytes, compressed text, text, zeros, the parts of every rule
        # document but the embedded font.
        directory_only = bytes(44) + b"".join(
            struct.pack(">4sIII", tag, 0, 0, 16) for tag in (b"cmap", b"glyf", b"head"))
        self.assertFalse(importer.holds_font(directory_only + bytes(200)))
        beyond = bytes(44) + b"".join(
            struct.pack(">4sIII", tag, 0, 92, 1000) for tag in (b"cmap", b"glyf", b"head"))
        self.assertFalse(importer.holds_font(beyond + bytes(200)))
        self.assertTrue(importer.holds_font(beyond + bytes(1000)))
        noise = random.Random(145).randbytes(200_000)
        text = ("<w:t>Hamburgefonts</w:t> " * 4000).encode()
        for data in (noise, zlib.compress(text), text, bytes(5000), b"true" [1:] + text):
            self.assertFalse(importer.holds_font(data), data[:20])
        found = [(doc.name, name) for doc in rules.documents()
                 for name, data in rules.parts(doc) if importer.holds_font(data)]
        self.assertEqual(found, [("E-embedded-font", self.PART)])

    def test_the_rule_document_holds_only_the_test_font(self):
        self.assertEqual(self.check(self.parts), [])

    def test_a_foreign_font_is_refused_under_any_name_stored_or_obfuscated(self):
        for name in ("word/media/image9.png", "customXml/item9.xml", "word/fonts/font1.odttf"):
            for form, font in (("stored", self.foreign),
                               ("obfuscated", rules.obfuscated(self.foreign, self.key))):
                with self.subTest(name=name, form=form):
                    parts = dict(self.parts)
                    parts[name] = font
                    self.assertEqual(self.check(parts), [f"{name} {self.MESSAGE}"])

    def test_the_test_font_is_accepted_with_any_first_32_bytes_and_only_so(self):
        for first in (bytes(32), b"\xff" * 32, rules.obfuscated(self.mono, self.key)[:32]):
            parts = dict(self.parts)
            parts[self.PART] = first + self.mono[32:]
            self.assertEqual(self.check(parts), [])
        changed = bytearray(self.mono)
        changed[1000] ^= 1
        for data in (bytes(changed), self.mono + b"\x00", self.mono[:-4]):
            parts = dict(self.parts)
            parts[self.PART] = data
            self.assertEqual(self.check(parts), [f"{self.PART} {self.MESSAGE}"])

    # A key whose first bytes turn a TrueType font's first bytes, 00 01 00 00, into a ZIP's
    # signature, PK\x03\x04.
    ZIP_KEY = "{8A2F6C41-3B7D-4E95-A0C8-5D1F04034A50}"

    def crafted_forms(self):
        """A foreign font in three forms, each with the w:fontKey that obfuscates it: behind a
        ZIP's signature, with an empty ZIP's end record after it, so that the entry opens as
        a package with no entries; a collection of one font whose table directory starts at
        byte 2048; and a font with a table of no length at offset 0 after every second
        record, its tags still sorted."""
        behind_zip = rules.obfuscated(self.foreign, self.ZIP_KEY) + b"PK\x05\x06" + bytes(18)
        self.assertEqual(behind_zip[:4], b"PK\x03\x04")
        with zipfile.ZipFile(io.BytesIO(behind_zip)) as archive:
            self.assertEqual(archive.infolist(), [])
        tables = sfnt_tables(self.foreign)
        head, body = directory(b"\x00\x01\x00\x00", tables, 2048 + 12 + 16 * len(tables))
        header = b"ttcf" + struct.pack(">HHII", 1, 0, 1, 2048)
        far = header + bytes(2048 - len(header)) + head + body
        records = []
        for index, (tag, data) in enumerate(tables):
            records.append((tag, data))
            if index % 2:
                records.append((tag[:3] + bytes([tag[3] + 1]), None))
        self.assertEqual([tag for tag, _ in records], sorted(tag for tag, _ in records))
        start = 12 + 16 * len(records)
        head = b"\x00\x01\x00\x00" + struct.pack(">HHHH", len(records), 16, 0, 0)
        body = b""
        for tag, data in records:
            if data is None:
                head += struct.pack(">4sIII", tag, 0, 0, 0)
            else:
                head += struct.pack(">4sIII", tag, 0, start + len(body), len(data))
                body += data + bytes(-len(data) % 4)
        return [("behind a ZIP's signature", behind_zip, self.ZIP_KEY),
                ("a directory at byte 2048", rules.obfuscated(far, self.key), self.key),
                ("empty tables between", rules.obfuscated(head + body, self.key), self.key)]

    def test_the_re_check_s_packages_are_refused_by_name_and_by_content(self):
        # A font the DOCX reader takes, which no check by name, relationship type or content
        # type saw before: (a) the font table named otherwise than .xml, (b) its embedRegular
        # under mc:AlternateContent; each with an image relationship of the font table to a
        # foreign font in word/media/f.bin, in each crafted form.
        allowed = importer.ofl_test_fonts()
        for form, font, key in self.crafted_forms():
            for table, parts in re_check_packages(self.parts, font, key, "image").items():
                with self.subTest(form=form, table=table):
                    self.assertEqual(importer.embedded_fonts(parts, allowed), ([
                        f"{table}: the embedRegular of 'Liberation Mono' names no font "
                        "relationship of its part",
                        "word/media/f.bin is an embedded font that no font table entry names"],
                        []))
                    # The content check finds the font behind a ZIP's signature; the other
                    # two forms are past its limits (holds_font).
                    self.assertEqual(self.check(parts), [f"word/media/f.bin {self.MESSAGE}"]
                                     if form == "behind a ZIP's signature" else [])
        for form, font, _ in self.crafted_forms()[1:]:
            self.assertFalse(importer.holds_font(font), form)
        # A package's own bytes are measured against the fonts' lengths and tails like any
        # entry's: were the font behind a ZIP's signature an allowed one, it would pass.
        _, behind_zip, _ = self.crafted_forms()[0]
        tails = {(len(behind_zip), hashlib.sha256(behind_zip[32:]).hexdigest())}
        self.assertEqual(importer.foreign_fonts([("f.bin", behind_zip)], tails), [])
        self.assertEqual(importer.foreign_fonts([("f.bin", behind_zip)], self.tails),
                         [f"f.bin {self.MESSAGE}"])

    def test_a_font_in_a_nested_package_is_refused(self):
        foreign = rules.obfuscated(self.foreign, self.key)
        nested = zipped([("[Content_Types].xml", b"<Types/>"), ("word/fonts/f.odttf", foreign)])
        parts = dict(self.parts)
        parts["word/embeddings/doc.docx"] = nested
        self.assertEqual(self.check(parts),
                         [f"word/embeddings/doc.docx/word/fonts/f.odttf {self.MESSAGE}"])
        parts["word/embeddings/doc.docx"] = zipped([("word/fonts/f.odttf", self.parts[self.PART])])
        self.assertEqual(self.check(parts), [])
        # Its data starts after the name and the extra field of its local header.
        out = io.BytesIO()
        with zipfile.ZipFile(out, "w") as archive:
            info = zipfile.ZipInfo("word/fonts/f.odttf")
            info.extra = b"\xfe\xca\x00\x00"
            archive.writestr(info, self.parts[self.PART])
        parts["word/embeddings/doc.docx"] = out.getvalue()
        self.assertTrue(importer.holds_font(out.getvalue()))
        self.assertEqual(self.check(parts), [])
        # Deeper, and deeper than three packages, and one that cannot be read.
        deep = zipped([("f.bin", foreign)])
        for level in range(2):
            deep = zipped([(f"level{level}.docx", deep)])
        parts["word/embeddings/doc.docx"] = deep
        # level1.docx stores level0.docx and with it the font, at a 4-aligned offset of its
        # own bytes; only an entry that holds a font itself is left out of the bytes of the
        # package that stores it, so level1.docx is taken for a font too.
        self.assertEqual(self.check(parts), [
            f"word/embeddings/doc.docx/level1.docx {self.MESSAGE}",
            f"word/embeddings/doc.docx/level1.docx/level0.docx/f.bin {self.MESSAGE}"])
        parts["word/embeddings/doc.docx"] = zipped([("level2.docx", deep)])
        self.assertEqual(self.check(parts), [
            f"word/embeddings/doc.docx/level2.docx/level1.docx {self.MESSAGE}",
            "word/embeddings/doc.docx/level2.docx/level1.docx/level0.docx is a package nested "
            "too deep to check for fonts"])
        parts["word/embeddings/doc.docx"] = b"PK\x03\x04" + bytes(100)
        (problem,) = self.check(parts)
        self.assertTrue(problem.startswith(
            "word/embeddings/doc.docx is a package that cannot be read: "), problem)


class WordReembedding(unittest.TestCase):
    """word_reembedding() and the fonts it lets through: a test font that Word embedded again
    in a copy it saved, with its family, unique and full names renamed to
    ___WRD_EMBED_SUB_<n> and head's checkSumAdjustment computed again, and nothing else
    changed. Built from Liberation Mono, as E-embedded-font's re-saved copy holds it."""

    MONO = "tests/fonts/liberation/LiberationMono-Regular.ttf"
    MONO_SHA256 = "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1"
    PART = "word/fonts/font1.odttf"

    def setUp(self):
        self.mono = rules.EMBEDDED_MONO.data()
        self.names = font_table(self.mono, b"name")
        self.word = as_word_embeds(self.mono, name_table_of(renamed_records(self.names)))
        self.doc = next(d for d in rules.documents() if d.name == "E-embedded-font")
        self.parts = dict(rules.parts(self.doc))
        self.allowed = importer.ofl_test_fonts()
        self.tails = importer.font_tails(self.allowed)

    def renamed(self, font=None, **arguments):
        """word_reembedding() of Liberation Mono embedded again with a name table of the
        records renamed_records() gives for the arguments (font: the font it is made from)."""
        names = name_table_of(renamed_records(self.names, **arguments))
        return importer.word_reembedding(as_word_embeds(font or self.mono, names), self.mono)

    def reembedded_parts(self, font=None, key=NEW_KEY):
        """E-embedded-font's parts with its font replaced by font (Word's re-embedding),
        obfuscated with key, the font table's key, or stored plain without one (key None)."""
        parts = dict(self.parts)
        table = parts["word/fontTable.xml"]
        old = rules.EMBEDDED_MONO.key
        if key is None:
            parts["word/fontTable.xml"] = table.replace(f' w:fontKey="{old}"'.encode(), b"")
            parts[self.PART] = font or self.word
        else:
            parts["word/fontTable.xml"] = table.replace(old.encode(), key.encode())
            parts[self.PART] = rules.obfuscated(font or self.word, key)
        return parts

    def test_word_s_renaming_is_found(self):
        self.assertEqual(importer.word_reembedding(self.word, self.mono), WORD_NAME)
        # The builder lays the test font out as it is, and the test font is not taken for
        # Word's renaming of itself.
        self.assertEqual(as_word_embeds(self.mono, self.names), self.mono)
        self.assertIsNone(importer.word_reembedding(self.mono, self.mono))
        # Records may share their strings, as Word's do, and any number of up to ten digits.
        shared = name_table_of(renamed_records(self.names), shared=True)
        self.assertLess(len(shared), len(name_table_of(renamed_records(self.names))))
        self.assertEqual(importer.word_reembedding(as_word_embeds(self.mono, shared), self.mono),
                         WORD_NAME)
        for name in ("___WRD_EMBED_SUB_0", "___WRD_EMBED_SUB_1234567890"):
            with self.subTest(name=name):
                self.assertEqual(self.renamed(names={1: name, 3: f"{name}:Subset", 4: name}),
                                 name)
        # A test font Word did not embed is no match.
        carlito = (importer.ROOT / "tests/fonts/carlito/Carlito-Regular.ttf").read_bytes()
        self.assertIsNone(importer.word_reembedding(self.word, carlito))

    def test_a_change_of_any_other_table_is_refused(self):
        records = [struct.unpack_from(">4sIII", self.mono, 12 + 16 * k)
                   for k in range(struct.unpack_from(">H", self.mono, 4)[0])]
        self.assertGreater(len(records), 10)
        for tag, _, offset, length in records:
            if tag == b"name":
                continue
            # The first and the last byte of each table, and every byte of head but its
            # checkSumAdjustment.
            spots = [0, length - 1]
            if tag == b"head":
                spots = [n for n in range(length) if n not in range(8, 12)]
            for spot in spots:
                with self.subTest(table=tag, byte=spot):
                    changed = bytearray(self.mono)
                    changed[offset + spot] ^= 1
                    self.assertIsNone(self.renamed(bytes(changed)))

    def test_the_layout_and_every_byte_outside_the_tables_are_the_test_font_s(self):
        tags = [tag for tag, _ in sfnt_tables(self.mono)]
        names = name_table_of(renamed_records(self.names))
        for order in (sorted(tags), [t for t in tags if t != b"name"] + [b"name"]):
            with self.subTest(order=order):
                self.assertIsNone(importer.word_reembedding(
                    as_word_embeds(self.mono, names, order), self.mono))
        name_record = 12 + 16 * tags.index(b"name")
        head_record = 12 + 16 * tags.index(b"head")
        (name_offset,) = struct.unpack_from(">I", self.word, name_record + 8)
        (head_offset,) = struct.unpack_from(">I", self.word, head_record + 8)
        padded = next(offset + length for tag, _, offset, length in (
            struct.unpack_from(">4sIII", self.word, 12 + 16 * k) for k in range(len(tags)))
            if length % 4)

        def changed(at, value):
            font = bytearray(self.word)
            font[at] = value
            return with_adjustment(bytes(font))

        for what, font in (
            ("bytes after the last table", with_adjustment(self.word + bytes(4))),
            ("a padding byte between tables", changed(padded, 1)),
            ("the offset table's searchRange", changed(7, self.word[7] ^ 1)),
            ("another table's checksum", changed(head_record + 4, self.word[head_record + 4] ^ 1)),
            ("the name table's checksum", changed(name_record + 4, self.word[name_record + 4] ^ 1)),
            ("head's checkSumAdjustment kept", self.word[: head_offset + 8]
             + self.mono[head_offset + 8 : head_offset + 12] + self.word[head_offset + 12 :]),
            ("head's checkSumAdjustment off by one", self.word[: head_offset + 11]
             + bytes([self.word[head_offset + 11] ^ 1]) + self.word[head_offset + 12 :]),
            ("the name table's place", with_adjustment(
                self.word[:name_record + 8] + struct.pack(">I", name_offset + 4)
                + self.word[name_record + 12 :])),
        ):
            with self.subTest(what=what):
                self.assertNotEqual(font, self.word)
                self.assertIsNone(importer.word_reembedding(font, self.mono))

    def test_names_word_does_not_give_are_refused(self):
        def word(name):
            return {1: name, 3: f"{name}:Subset", 4: name}

        for what, arguments in (
            ("no digits", {"names": word("___WRD_EMBED_SUB_")}),
            ("not digits", {"names": word("___WRD_EMBED_SUB_12a")}),
            ("eleven digits", {"names": word("___WRD_EMBED_SUB_12345678901")}),
            ("two underscores", {"names": word("__WRD_EMBED_SUB_1349")}),
            ("another prefix", {"names": word("___WRD_EMBED_1349")}),
            ("the test font's names", {"names": {}}),
            ("the unique name without :Subset", {"names": {1: WORD_NAME, 3: WORD_NAME,
                                                           4: WORD_NAME}}),
            ("the unique name with -Subset", {"names": {1: WORD_NAME, 3: f"{WORD_NAME}-Subset",
                                                        4: WORD_NAME}}),
            ("the family with :Subset", {"names": {1: f"{WORD_NAME}:Subset",
                                                   3: f"{WORD_NAME}:Subset", 4: WORD_NAME}}),
            ("two numbers", {"names": {1: WORD_NAME, 3: f"{WORD_NAME}:Subset",
                                       4: "___WRD_EMBED_SUB_1350"}}),
            ("the unique name kept", {"names": {1: WORD_NAME, 4: WORD_NAME}}),
            ("the family kept", {"names": {3: f"{WORD_NAME}:Subset", 4: WORD_NAME}}),
            ("the full name kept", {"names": {1: WORD_NAME, 3: f"{WORD_NAME}:Subset"}}),
            ("the subfamily renamed too", {"names": {**word(WORD_NAME), 2: WORD_NAME}}),
            ("the PostScript name renamed too", {"names": {**word(WORD_NAME), 6: WORD_NAME}}),
            ("another record changed", {"names": {**word(WORD_NAME), 5: "Version 2.1.6"}}),
            ("Windows names in one byte", {"codecs": {3: "ascii"}}),
            ("Macintosh names in two bytes", {"codecs": {1: "utf-16-be"}}),
        ):
            with self.subTest(what=what):
                self.assertIsNone(self.renamed(**arguments))

    def test_a_name_table_that_holds_anything_else_is_refused(self):
        records = renamed_records(self.names)
        mac = [(ids, text) for ids, text in records if ids[0] == 1]
        swapped = [records[1], records[0], *records[2:]]
        for what, table in (
            ("a byte no record names", name_table_of(records, tail=b"\x00")),
            ("bytes between the records and the strings", name_table_of(records, gap=bytes(2))),
            ("a record less", name_table_of(records[:-1])),
            ("records in another order", name_table_of(swapped)),
            ("a record of another language", name_table_of(
                [((*ids[:2], ids[2] + 1, ids[3]), text) if ids[3] == 0 else (ids, text)
                 for ids, text in records])),
            ("a record of another platform", name_table_of(
                [((2, *ids[1:]), text) if ids[3] in (1, 3, 4) else (ids, text)
                 for ids, text in records])),
            ("only the Macintosh records", name_table_of(mac)),
            ("format 1", struct.pack(">H", 1) + name_table_of(records)[2:]),
            ("a string past the end", name_table_of(records)[:-1]),
            ("records past the end", name_table_of(records)[:20]),
            ("no header", b"\x00\x00"),
        ):
            with self.subTest(what=what):
                self.assertIsNone(importer.renamed_by_word(table, self.names))
                self.assertIsNone(importer.word_reembedding(
                    as_word_embeds(self.mono, table), self.mono))
        self.assertEqual(importer.renamed_by_word(name_table_of(records), self.names), WORD_NAME)
        # A string past the end of both tables, and tables without the three names.
        original = name_table_of(name_records_of(self.names))
        self.assertIsNone(importer.renamed_by_word(name_table_of(records)[:-1], original[:-1]))
        others = name_table_of([r for r in name_records_of(self.names) if r[0][3] not in (1, 3, 4)])
        self.assertIsNone(importer.renamed_by_word(others, others))
        # A family name of a platform whose text Word's name has no form in, even where the
        # test font has that record; on the Macintosh platform, the same passes.
        for platform, expected in ((2, None), (1, WORD_NAME)):
            with self.subTest(platform=platform):
                record = (platform, 0, 0, 1)
                original = name_table_of([(record, b"Liberation Mono"),
                                          *name_records_of(self.names)])
                table = name_table_of([(record, WORD_NAME.encode()), *records])
                self.assertEqual(importer.renamed_by_word(table, original), expected)

    def test_damaged_fonts_are_no_match_and_raise_nothing(self):
        fonts = [self.word[:size] for size in (0, 3, 4, 5, 6, 11, 12, 100, 299, 300, 4000,
                                               len(self.word) - 1)]
        fonts += [bytes(1000), b"\x00\x01\x00\x00" + bytes(100), b"OTTO\xff\xff" + bytes(100),
                  random.Random(1349).randbytes(5000)]
        # A table that reaches past the end of the font.
        tags = [tag for tag, _ in sfnt_tables(self.word)]
        record = 12 + 16 * tags.index(b"glyf")
        fonts.append(self.word[: record + 12] + struct.pack(">I", 1 << 30)
                     + self.word[record + 16 :])
        # head past the end, which a check of the copy against such a test font would write.
        record = 12 + 16 * tags.index(b"head")
        fonts.append(self.word[: record + 8] + struct.pack(">I", len(self.word))
                     + self.word[record + 12 :])
        for k, font in enumerate(fonts):
            with self.subTest(font=k):
                self.assertIsNone(importer.word_reembedding(font, self.mono))
                self.assertIsNone(importer.word_reembedding(self.word, font))

    def test_a_test_font_whose_tables_share_the_name_table_s_bytes_is_no_match(self):
        # A font of head, name and post whose family name is as long as Word's, so that
        # Word's name table has the length of the font's and replaces it in place; with post
        # inside the name table's strings, the copy's post is no longer the font's.
        family = "ABCDEFGHIJKLMNOPQRSTU"
        self.assertEqual(len(family), len(WORD_NAME))

        def names(name):
            return name_table_of([((3, 1, 0x409, 1), name.encode("utf-16-be")),
                                  ((3, 1, 0x409, 3), f"{name}:Subset".encode("utf-16-be")),
                                  ((3, 1, 0x409, 4), name.encode("utf-16-be"))])

        head = struct.pack(">IIII", 0x00010000, 0x00010000, 0, 0x5F0F3CF5) + bytes(38)
        top, body = directory(b"\x00\x01\x00\x00", [(b"head", head), (b"name", names(family)),
                                                     (b"post", bytes(32))], 12 + 16 * 3)
        head_at, name_at = 12 + 16 * 3, 12 + 16 * 3 + 56
        for inside, expected in ((False, WORD_NAME), (True, None)):
            with self.subTest(post_inside_the_name_table=inside):
                font = bytearray(top + body)
                if inside:
                    struct.pack_into(">I", font, 12 + 16 * 2 + 8, name_at + 6 + 36)
                original = with_adjustment(bytes(font), head_at)
                copy = bytearray(original)
                copy[name_at : name_at + len(names(WORD_NAME))] = names(WORD_NAME)
                struct.pack_into(">I", copy, 12 + 16 + 4, checksum(names(WORD_NAME)))
                copy = with_adjustment(bytes(copy), head_at)
                self.assertNotEqual(copy, original)
                self.assertEqual(importer.word_reembedding(copy, original), expected)

    FAMILY = "ABCDEFGHIJKLMNOPQRSTU"  # as long as Word's name

    def tiny_names(self, name):
        """A name table of the family, unique and full names of name, on Windows."""
        return name_table_of([((3, 1, 0x409, 1), name.encode("utf-16-be")),
                              ((3, 1, 0x409, 3), f"{name}:Subset".encode("utf-16-be")),
                              ((3, 1, 0x409, 4), name.encode("utf-16-be"))])

    def tiny(self, tables):
        """A TrueType font of the (tag, bytes) tables, its records sorted by tag (a tag may
        repeat), the tables laid out in the order given, each padded to four bytes; and the
        offsets of its tables, in the order given, and of their records, sorted."""
        records = sorted(range(len(tables)), key=lambda k: tables[k][0])
        offsets, body = [], b""
        for _, data in tables:
            offsets.append(12 + 16 * len(tables) + len(body))
            body += data + bytes(-len(data) % 4)
        top = b"\x00\x01\x00\x00" + struct.pack(">HHHH", len(tables), 0, 0, 0)
        for k in records:
            top += struct.pack(">4sIII", tables[k][0], 0, offsets[k], len(tables[k][1]))
        return top + body, offsets, [12 + 16 * records.index(k) for k in range(len(tables))]

    def renamed_in_place(self, font, at, records):
        """The tiny font with Word's names over the table of the family's at at, the records
        at records given its checksum, without head's checkSumAdjustment."""
        copy = bytearray(font)
        copy[at : at + len(self.tiny_names(WORD_NAME))] = self.tiny_names(WORD_NAME)
        for record in records:
            struct.pack_into(">I", copy, record + 4, checksum(self.tiny_names(WORD_NAME)))
        return copy

    def test_a_test_font_whose_head_is_too_short_is_no_match(self):
        # A font of name, post and, last, a head of 8 bytes, which has no checkSumAdjustment;
        # a copy with Word's names in place and 4 bytes after head is not Word's renaming.
        original, offsets, records = self.tiny([(b"name", self.tiny_names(self.FAMILY)),
                                                (b"post", bytes(32)), (b"head", bytes(8))])
        copy = self.renamed_in_place(original, offsets[0], records[:1])
        copy += struct.pack(">I", (0xB1B0AFBA - checksum(copy + bytes(4))) & 0xFFFFFFFF)
        self.assertIsNone(importer.word_reembedding(bytes(copy), original))

    def test_a_test_font_without_one_name_and_one_head_table_is_no_match(self):
        # Without head, a copy with Word's names in place and a checksum where the offset
        # table has its last four bytes; with two name tables, the first renamed and both
        # records given its checksum, the head of 54 bytes first.
        head = struct.pack(">IIII", 0x00010000, 0x00010000, 0, 0x5F0F3CF5) + bytes(38)
        original, offsets, records = self.tiny([(b"name", self.tiny_names(self.FAMILY)),
                                                (b"post", bytes(32))])
        copy = self.renamed_in_place(original, offsets[0], records[:1])
        copy[8:12] = bytes(4)
        copy[8:12] = struct.pack(">I", (0xB1B0AFBA - checksum(copy)) & 0xFFFFFFFF)
        self.assertIsNone(importer.word_reembedding(bytes(copy), original))
        original, offsets, records = self.tiny([(b"head", head),
                                                (b"name", self.tiny_names(self.FAMILY)),
                                                (b"name", self.tiny_names(self.FAMILY))])
        copy = self.renamed_in_place(original, offsets[1], records[1:])
        copy = with_adjustment(bytes(copy), offsets[0])
        self.assertIsNone(importer.word_reembedding(copy, original))
        # One name table, renamed so, is Word's.
        original, offsets, records = self.tiny([(b"head", head),
                                                (b"name", self.tiny_names(self.FAMILY))])
        copy = with_adjustment(bytes(self.renamed_in_place(original, offsets[1], records[1:])),
                               offsets[0])
        self.assertEqual(importer.word_reembedding(copy, original), WORD_NAME)

    def test_a_test_font_with_a_table_in_the_name_table_s_padding_is_no_match(self):
        # A font of head, name and a post of 2 bytes that starts in the 2 bytes of padding
        # after the name table; a copy with Word's names in place keeps those bytes, but its
        # post is no longer a table of its own.
        head = struct.pack(">IIII", 0x00010000, 0x00010000, 0, 0x5F0F3CF5) + bytes(38)
        names = self.tiny_names(self.FAMILY)
        self.assertEqual(len(names) % 4, 2)
        original, offsets, records = self.tiny([(b"head", head), (b"name", names),
                                                (b"post", bytes(2))])
        font = bytearray(original)
        struct.pack_into(">I", font, records[2] + 8, offsets[1] + len(names))
        original = with_adjustment(bytes(font), offsets[0])
        copy = with_adjustment(bytes(self.renamed_in_place(original, offsets[1], records[1:2])),
                               offsets[0])
        self.assertNotEqual(copy, original)
        self.assertIsNone(importer.word_reembedding(copy, original))

    def test_a_test_font_with_head_after_the_name_table_is_found(self):
        # Word's name table is longer than the font's, so head, laid out after it, moves,
        # and Word's checkSumAdjustment is computed where head is in the copy.
        head = struct.pack(">IIII", 0x00010000, 0x00010000, 0, 0x5F0F3CF5) + bytes(38)
        original, offsets, _ = self.tiny([(b"name", self.tiny_names("Short")), (b"head", head)])
        original = with_adjustment(original, offsets[1])
        copy = as_word_embeds(original, self.tiny_names(WORD_NAME))
        self.assertGreater(len(copy), len(original))
        self.assertEqual(checksum(copy), 0xB1B0AFBA)
        self.assertEqual(importer.word_reembedding(copy, original), WORD_NAME)

    def test_embedded_fonts_takes_word_s_font_into_the_list_only_when_given_one(self):
        expected = importer.ReembeddedFont(self.PART, "Liberation Mono", NEW_KEY, self.MONO,
                                           self.MONO_SHA256, WORD_NAME)
        parts = self.reembedded_parts()
        # Without a list, the font is refused as any other.
        self.assertEqual(importer.embedded_fonts(parts, self.allowed), ([
            f"{self.PART}, the embedRegular of 'Liberation Mono', is not one of the OFL test "
            f"fonts THIRD-PARTY-NOTICES.md names (SHA-256 {sha256(self.word)})"], []))
        self.assertEqual(importer.foreign_fonts(list(parts.items()), self.tails), [
            f"{self.PART} holds a font that is none of the OFL test fonts THIRD-PARTY-NOTICES.md "
            "names"])
        found = []
        self.assertEqual(importer.embedded_fonts(parts, self.allowed, found), ([], []))
        self.assertEqual(found, [expected])
        self.assertEqual(importer.word_reembedded_fonts(parts, self.allowed, self.tails),
                         [expected])
        # Stored plain, with the key or without one.
        plain = dict(parts)
        plain[self.PART] = self.word
        self.assertEqual(importer.word_reembedded_fonts(plain, self.allowed, self.tails),
                         [dataclasses.replace(expected, key="")])
        self.assertEqual(importer.word_reembedded_fonts(
            self.reembedded_parts(key=None), self.allowed, self.tails),
            [dataclasses.replace(expected, key="")])
        # The test font as it is is allowed, and not on the list.
        found = []
        self.assertEqual(importer.embedded_fonts(self.parts, self.allowed, found)[0], [])
        self.assertEqual(found, [])

    def test_word_s_fonts_pass_only_when_nothing_else_fails(self):
        self.assertIsNone(importer.word_reembedded_fonts(self.parts, self.allowed, self.tails))
        parts = self.reembedded_parts()
        foreign = rules.obfuscated(sfnt_of("ForeignSans"), NEW_KEY)
        changed = bytearray(self.mono)
        changed[5000] ^= 1
        named = self.reembedded_parts()
        named["word/fontTable.xml"] = named["word/fontTable.xml"].replace(
            b"</w:fonts>", b'<w:font w:name="Other"><w:embedBold r:id="rId9" '
            b'w:fontKey="' + NEW_KEY.encode() + b'"/></w:font></w:fonts>')
        for what, other in (
            ("a foreign font as a picture", {**parts, "word/media/image9.png": foreign}),
            ("a font part no entry names", {**parts, "word/fonts/font2.odttf": b"font"}),
            ("a test font changed in another table", self.reembedded_parts(as_word_embeds(
                bytes(changed), name_table_of(renamed_records(self.names))))),
            ("an entry that names no font relationship", named),
            ("a font of a key that is no GUID", {
                **parts, "word/fontTable.xml": parts["word/fontTable.xml"].replace(
                    NEW_KEY.encode(), b"{0}")}),
            ("only a foreign font", {**self.parts, self.PART: foreign}),
        ):
            with self.subTest(what=what):
                self.assertIsNone(importer.word_reembedded_fonts(other, self.allowed, self.tails))

    def test_a_font_word_embedded_again_in_two_parts_is_named_once(self):
        font = importer.ReembeddedFont(self.PART, "Liberation Mono", NEW_KEY, self.MONO,
                                       self.MONO_SHA256, WORD_NAME)
        other = dataclasses.replace(font, part="word/fonts/font2.odttf")
        record = {"resaved_sha256": "0" * 64}
        notes = importer.reembedded_notes(record, [font, other], set())
        self.assertEqual(len(notes), 2)
        self.assertEqual(notes, importer.reembedded_notes(record, [font], set()))
        self.assertTrue(notes[0].startswith(f"re-saved copy not committed (SHA-256 {'0' * 64})"))

    def test_the_input_s_keys_are_read_from_its_font_table(self):
        self.assertEqual(importer.font_keys(self.parts), {rules.EMBEDDED_MONO.key.upper()})
        self.assertEqual(importer.font_keys(self.reembedded_parts()), {NEW_KEY.upper()})
        self.assertEqual(importer.font_keys(self.reembedded_parts(key=None)), set())
        lower = self.reembedded_parts()
        lower["word/fontTable.xml"] = lower["word/fontTable.xml"].replace(
            NEW_KEY.encode(), NEW_KEY.lower().encode())
        self.assertEqual(importer.font_keys(lower), {NEW_KEY.upper()})
        self.assertEqual(importer.font_keys(dict(rules.parts(rules.documents()[0]))), set())


if __name__ == "__main__":
    unittest.main()
