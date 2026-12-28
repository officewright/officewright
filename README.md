# Officewright

Read, write and convert office documents — DOCX/DOC, XLSX/XLS, PPTX/PPT and PDF —
without Microsoft Office or LibreOffice.

The core is written in Rust. Every other language uses it through a stable C ABI,
shipped as prebuilt libraries with a C header, so any language with an FFI can call
it without a Rust toolchain.

> **Status: pre-release 0.1.0.** It writes PDF files with text from Rust, C and the
> command line; see [what 0.1.0 does](#what-010-does). The main branch also converts
> DOCX to PDF, in an early version that is not in a release yet; see
> [DOCX to PDF](#docx-to-pdf-early-version).

Officewright is a source-available alternative to Spire.Office and Aspose. It is not
affiliated with, endorsed by or connected to the makers of either product; the
names are trademarks of their respective owners and are used here only to describe
what this project is an alternative to.

## What 0.1.0 does

0.1.0 is a pre-release for trying the C library and the command-line tool. It is not ready
for production use.

It can:

- write PDF files with text: Helvetica for Latin text, or a TrueType or OpenType font for
  Latin, Greek, Cyrillic, Armenian, Georgian, Han, Hiragana, Katakana and Hangul text,
  embedded and, unless its license forbids subsetting, reduced to the glyphs the text uses;
- choose a font by family name, with substitutes measured against Word's own rendering and
  a report of every substitution;
- do this from Rust, from any language through the C library, prebuilt for Linux, Windows
  and macOS on the [releases page](https://github.com/officewright/officewright/releases),
  and with `officewright text-to-pdf`.

It cannot yet:

- convert DOCX, DOC, XLSX or PPTX to PDF. The main branch converts DOCX in an early
  version, [described below](#docx-to-pdf-early-version);
- shape text (Arabic, Hebrew, the Indic scripts), or draw images, tables and vector
  graphics;
- read PDF files;
- be installed from crates.io or a package manager.

[CHANGELOG.md](CHANGELOG.md) lists everything in the release.

## DOCX to PDF (early version)

The main branch converts Word documents (DOCX, and DOCM, DOTX and DOTM) to PDF. This is
an early version that is not in a release yet: build it from source. Expect its pages to
differ from Word's, most of all where a document uses something from the list below,
but elsewhere too: lines and page breaks do not yet always fall where Word puts them.

It follows Word's rules for laying out text: the fonts the document embeds come first,
then those you give and the system's, then for a missing font its metric-compatible
substitute (Carlito for Calibri, Gelasio for Georgia, Liberation for Arial, Times New
Roman and Courier New) if it is installed or given, else one of similar design, the font
the document gives as its other name, or a common font of the same kind; characters the
font lacks, such as the Cyrillic letters of text in Gelasio, are drawn in another; text
is shaped with HarfRust, or without kerning and ligatures from a font whose layout tables
it cannot use; lines break and paragraphs are spaced, kept together and kept from widows
as in Word; each section gets its page size and margins, its columns, headers, footers and
page numbers.
List items get their numbers and bullets, counted as Word counts them. Tables get their
columns fitted to their content as Word fits them (the grid's widths in fixed layout),
merged cells, borders and shading, and their rows are cut across pages with the header
rows repeated; floating tables stand at their place. It draws PNG, JPEG, EMF and WMF
pictures and text boxes in the line and floating ones where they are anchored, with the
text around them, the boxes with their paragraphs, insets, fill and outline, lines and
horizontal rules, links that can be clicked, the numbers of references to footnotes and
endnotes, endnotes at the end of the document or of their section, footnotes
under their separator at the bottom of the page of their reference, or beneath the
page's text where the section places them so (a note that does not fit below its line is
cut where its widow control lets it: what fits stays, followed by the continuation
notice if the document has one, and the rest goes on at the top of the next page's notes
under the continuation separator; where not even the start of the note fits, the line
moves to the next page with it, or, in documents in the compatibility mode of Word 2010
or older, the note goes there whole), and underlines, strikethrough, highlight and shading.
Much of what it shows otherwise than Word would, such as a substituted font or something
not laid out yet, it reports: the command line prints it as notes, and the C library and
Rust return it as a report.
The EXIF data of pictures (such as place, author and camera), their thumbnails and their
comments do not go into the PDF, and the pictures look the same without them.

The main things not laid out yet:

- in tables: spacing between cells, borders of several lines other than double ones (drawn
  as one line), right-to-left tables, vertical text in cells, the content of a cell merged
  into the one above, and, across pages, rows that a vertically merged cell ties together
  and the rows of a table in a table cell, which move whole to the next page (the header
  rows of such a table are not repeated);
- floating tables that their page has no room for, that stand in a table cell or have no
  paragraph right after them, or that hold the reference of a footnote, which are laid out in
  the text, and those that may not overlap, which are not moved apart;
- list numbers in formats such as Hebrew letters or Chinese counting, which are written in
  decimal, and picture bullets, for which the level's text stands in;
- footnotes whose reference is in a table nested in a table cell, which are left out, and
  footnotes in columns, which stand in the column of their reference where Word sets them
  in one block across the page;
- text wrapping for lines above the paragraph that anchors a floating object, for tables and
  footnotes, and around the floating objects of headers, footers and notes: such text runs
  over or under the object;
- floating pictures and text boxes in table cells, shapes other than lines and text boxes,
  groups of shapes and drawing canvases, with the pictures and text boxes in them, charts,
  SmartArt and equations;
- WordArt, such as a "DRAFT" across the page, which is left out;
- tables and floating objects in text boxes; a chain of linked boxes (its text all goes into
  the first), turned boxes and vertical text (drawn upright and across), boxes shaped other
  than as a rectangle (drawn as rectangles), columns in a box, shadows and other effects,
  gradient and pattern fills (drawn in their first colour) and picture fills;
- columns that share a page with another section (laid out in one column or, where they hold
  a column break, in columns with the next section on a new page) or that endnotes follow
  (laid out in one column), and sections with other margins that continue on the same page
  (they start a new one);
- mirrored margins (even pages take the margins of odd pages) and a gutter at the top (laid
  out on the left), text centred or set at the bottom of its pages (laid out from the top),
  page borders, paragraph borders in notes, beside a paragraph (`w:bar`) and of several lines
  other than double ones (drawn as one line), and line numbers;
- the document grid, which sets the line height of many Chinese and Japanese documents;
- frames and drop caps, and character borders and effects such as emboss, outline,
  shadow, glow, reflection and emphasis marks;
- right-to-left text (Arabic, Hebrew) in its reading order, vertical text, and phonetic
  guides (ruby), which are left out with the text they stand over;
- automatic hyphenation;
- PNG and JPEG pictures whose crop leaves nothing, which are drawn as grey boxes, and cropped
  pictures that are damaged, JPEG ones of a rare kind and those that would take too much time or
  memory to cut, such as one with a thousand different crops, which are grey boxes too unless the
  document shows the whole picture as well: the PDF never holds pixels that only a crop cuts off,
  though a cropped picture with a palette keeps all its colours;
- rotated or mirrored EMF and WMF pictures, which are drawn upright, pictures in
  formats other than PNG, JPEG, EMF and WMF, which are drawn as grey boxes, and the outlines
  and colour adjustments of pictures;
- the bitmaps, patterns and gradients inside EMF and WMF pictures, whose lines, filled shapes
  and text are drawn; a picture that holds nothing else is a grey box, and so is one whose
  text cannot all be drawn, such as one with right-to-left text;
- fields other than page numbers and page counts, which show the result stored in the
  document, but for the drop-down lists of legacy forms, which show their chosen entry, and
  their check boxes, which are left out, and page numbers in table header rows repeated on later pages or in a table
  row cut across pages, which show the number of one page.

Of this list, the report names everything but table borders of several lines
([#862](https://github.com/officewright/officewright/issues/862)) and the rows of a table
in a table cell that move whole to the next page. It also names smaller
differences that the list leaves out, such as pictures in raised or lowered text, which
are drawn on the baseline. Comments are left out and tracked changes are shown as
accepted, as in Word's PDF of a document without markup, except that deleted paragraph
marks, table rows and table cells stay, so a deleted paragraph leaves an empty line; the
report names those. DOC and RTF files, and files that need a password to open, cannot be
opened yet.

From the command line:

```sh
cargo build --release -p officewright-cli
target/release/officewright docx-to-pdf letter.docx letter.pdf
target/release/officewright docx-to-pdf --font-dir ./fonts --report notes.json cv.docx cv.pdf
```

It prints notes such as these:

```text
note: sections[0].blocks[1].rows[0].cells[1].blocks[1]: floating objects in table cells are not drawn yet
note: document: "Calibri" → "Carlito" (metric-compatible substitute)
```

`--report FILE` also writes the notes to a JSON file, `--font FILE` adds a font file,
`--no-system-fonts` leaves out the system's fonts, and `--max-pages N` makes a document
that takes more pages fail (100,000 by default).

From C, with the library that `scripts/install-capi.sh PREFIX` builds (it needs
[cargo-c](https://github.com/lu-zero/cargo-c)) and installs in the layout of a release
archive. The example uses the fonts of a folder `fonts`, which must exist: a folder that
cannot be read makes the conversion fail.

```c
#include <stdio.h>
#include <officewright.h>

int main(void) {
    OwDocDocument *doc = NULL;
    OwRenderOptions *options = NULL;
    OwLayoutReport *report = NULL;
    size_t len = 0;
    int ok = ow_doc_document_open_path("report.docx", &doc) == OW_STATUS_OK
          && ow_render_options_new(&options) == OW_STATUS_OK
          && ow_render_options_add_font_dir(options, "fonts") == OW_STATUS_OK
          && ow_doc_document_save_pdf_path(doc, "report.pdf", options, &report) == OW_STATUS_OK
          && ow_layout_report_len(report, &len) == OW_STATUS_OK;
    if (!ok) fprintf(stderr, "error: %s\n", ow_last_error_message());
    for (size_t i = 0; i < len; i++) {
        int32_t kind;
        const char *location, *message;
        if (ow_layout_report_entry(report, i, &kind, &location, &message) == OW_STATUS_OK)
            printf("note: %s: %s\n", location, message);
    }
    ow_layout_report_free(report);
    ow_render_options_free(options);
    ow_doc_document_free(doc);
    return ok ? 0 : 1;
}
```

`ow_doc_document_open_bytes` and `ow_doc_document_save_pdf_bytes` do the same in
memory; save a document with hundreds of megabytes of pictures to a path, so that its PDF takes
no memory beside them and more crops of one picture can be cut out of it. From Rust,
`officewright_doc::Document::open` and `save_pdf_path` do it, with the crate's feature `pdf`.

## Command line

```sh
officewright text-to-pdf notes.txt notes.pdf
officewright text-to-pdf --page-size letter --font-size 10 notes.txt notes.pdf
officewright text-to-pdf --font DejaVuSans.ttf notes.txt notes.pdf
officewright text-to-pdf --font "Times New Roman" --font-dir ./fonts notes.txt notes.pdf
```

The text file must be UTF-8. Without `--font` it is set in Helvetica, which shows Latin
text only (WinAnsiEncoding). With `--font` the font is embedded, reduced to the glyphs the
text uses unless its license forbids subsetting, and shows the characters it has of the
Latin, Greek, Cyrillic, Armenian, Georgian, Han, Hiragana and Katakana scripts and Hangul
syllables. Text is not shaped yet, so scripts that need shaping or right-to-left layout
(Arabic, Hebrew, the Indic scripts…) are refused. `--font` also takes a family name,
looked up among the system fonts and the folders given with `--font-dir`
(`--no-system-fonts` leaves the system out); when the family is missing, its
metric-compatible substitute (Carlito for Calibri, Liberation for Arial, Times New Roman
and Courier New) is used, else a font of similar design (Caladea for Cambria, which lays
out differently than Cambria in Word) or a common font of the same kind. Characters a font
cannot show are reported with their line and column; substitutions and restrictions in the
font's license are printed as warnings. Page content and embedded fonts are compressed
with the Flate filter.

## C library

Each release publishes `officewright-<version>-<target>.tar.gz` (`.zip` on Windows) for
Linux (x86_64 and aarch64 glibc, x86_64 musl), Windows (x86_64, aarch64) and macOS
(x86_64, aarch64), with `include/officewright.h`, the shared and static library and
`lib/pkgconfig/officewright.pc`, which works wherever the archive is unpacked. The Linux
libraries need glibc 2.28 or newer; the musl libraries need musl and libgcc at run time
(`apk add libgcc` on Alpine), also when linked statically.

```sh
export PKG_CONFIG_PATH=/path/to/officewright/lib/pkgconfig
cc hello.c $(pkg-config --cflags --libs officewright) -o hello
```

```c
#include <stdio.h>
#include <officewright.h>

int main(void) {
    OwPdfFont *font = NULL;
    OwPdfDocument *doc = NULL;
    int ok = ow_pdf_font_new_standard(OW_STANDARD_FONT_HELVETICA, &font) == OW_STATUS_OK
          && ow_pdf_document_from_text("Hello, world", 595.28, 841.89, font, 11.0, &doc) == OW_STATUS_OK
          && ow_pdf_document_save_path(doc, "hello.pdf") == OW_STATUS_OK;
    if (!ok) fprintf(stderr, "error: %s\n", ow_last_error_message());
    ow_pdf_document_free(doc);
    ow_pdf_font_free(font);
    return ok ? 0 : 1;
}
```

Every function that writes a file also has an in-memory variant
(`ow_pdf_document_save_bytes`), and any language with a C FFI can load the shared
library; `tests/ffi-python` does it with Python's `ctypes`.

## Roadmap

1. Workspace, licenses, quality gates and CI.
2. Minimal PDF writer, C ABI, `officewright text-to-pdf`, prebuilt native libraries.
3. TrueType/OpenType font embedding with subsetting (Cyrillic and other non-Latin text).
4. DOCX → PDF: reader, layout engine, fidelity tests against Microsoft Word.
5. XLSX and PPTX read/write, PDF reading and text extraction.
6. Language packages (.NET, Python, Node, Java, Go, WebAssembly).

0.1.0 has steps 1 to 3; step 4 is in progress, and the main branch converts DOCX to PDF
in an [early version](#docx-to-pdf-early-version).

## Clean room

Officewright is written only from public specifications (ECMA-376, ISO 32000,
Microsoft Open Specifications) and the observable behaviour of the original
applications. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Officewright is source-available under the [Business Source License 1.1](LICENSE):

- Anyone may read, change and redistribute the code, and use it to develop, test and
  evaluate software.
- Production use is free for individuals acting for non-commercial purposes,
  non-profits, educational institutions and organizations with less than USD 1M in
  annual revenue, as long as they do not offer Officewright to others as a document
  library, SDK, API, command-line tool or hosted service, and the product that uses it
  credits Officewright.
- Everyone else needs a [commercial license](COMMERCIAL.md).
- Each version becomes available under the Apache License 2.0 four years after its
  first public release.

The exact terms are the Additional Use Grant in [LICENSE](LICENSE).

The Helvetica metrics are derived from Adobe's Core 14 AFM files, which have their own
terms; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Contributions are accepted under the [Contributor License Agreement](CLA.md); see
[CONTRIBUTING.md](CONTRIBUTING.md).
