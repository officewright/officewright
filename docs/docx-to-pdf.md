# DOCX to PDF

What the conversion of Word documents (DOCX, DOCM, DOTX and DOTM) to PDF does, what it
does not do yet, and how to call it. Pages can differ from Word's most of all where a
document uses something from [the list below](#not-laid-out-yet), but elsewhere too: lines
and page breaks do not yet always fall where Word puts them.

## What it lays out

**Fonts.** The fonts the document embeds come first, then those you give, then the
system's. For a missing font it takes the metric-compatible substitute if there is one
installed or given (Carlito for Calibri, Gelasio for Georgia, Liberation for Arial, Times
New Roman and Courier New), else one of similar design, the font the document gives as its
other name, or a common font of the same kind. Characters the font lacks, such as the
Cyrillic letters of text in Gelasio, are drawn in another font.

**Text.** Text is shaped with HarfRust, or without kerning and ligatures from a font whose
layout tables it cannot use. Underlines, strikethrough, highlight, shading and links are
drawn, and links can be clicked.

**Paragraphs.** Lines break, and paragraphs are spaced, kept together and kept from widows,
as in Word. List items get their numbers and bullets, counted as Word counts them.

**Pages.** Each section gets its page size and margins, its columns, headers, footers and
page numbers.

**Notes.** Footnotes stand under their separator at the bottom of the page of their
reference, or beneath the page's text where the section places them so. Of a note that does
not fit, what fits stays on the page, with the continuation notice if the document has one,
and the rest goes on at the top of the next page's notes. Where not even its start fits, the
line moves to the next page with it, or, in documents in the compatibility mode of Word 2010
or older, the note goes there whole. Endnotes stand at the end of the document or of their
section.

**Tables.** Columns are fitted to their content as Word fits them, or take the grid's widths
in fixed layout. Merged cells, borders and shading are drawn, rows are cut across pages, and
the header rows are repeated. Floating tables stand at their place, are cut at the foot of the
page and move apart where they may not overlap.

**Pictures and shapes.** PNG, JPEG, EMF and WMF pictures and text boxes stand in the line or
where they are anchored, with the text around them; text boxes have their paragraphs,
insets, fill and outline. Lines and horizontal rules are drawn.

**Comments and changes.** Comments are left out and tracked changes are shown as accepted, as
in Word's PDF of a document without markup, except that deleted paragraph marks, table rows
and table cells stay, so a deleted paragraph leaves an empty line; the report names those.

## Not laid out yet

The report names what a document uses of these tables, except where a line says otherwise. It
also names smaller differences that are not listed here, such as pictures in raised or lowered
text, which are drawn on the baseline.

### Files

| What | What happens |
|---|---|
| DOC and RTF files | they are refused |
| Files that need a password to open | they are refused |
| Content that the document keeps as another file inside it (`w:altChunk`) | it is left out |

### Text

| What | What the PDF shows |
|---|---|
| Right-to-left text (Arabic, Hebrew) | its letters in the wrong order |
| Vertical text | text across the page |
| Tracked changes (not in the report) | the text as if all changes were accepted |
| Phonetic guides (ruby) | nothing: the text they stand over is left out too |
| Automatic hyphenation | lines without hyphens |
| The document grid, which sets the line height of many Chinese and Japanese documents | lines of the height of their fonts |
| The space Word sets between Chinese or Japanese characters and Latin letters or digits, and punctuation that hangs past the edge (not in the report) | no space, and no punctuation past the edge |
| Text fitted to a width, and two lines in one (not in the report) | plain text |
| Borders around characters, and effects such as emboss, outline, shadow, glow, reflection and emphasis marks | plain text |

### Paragraphs and lists

| What | What the PDF shows |
|---|---|
| Borders of several lines other than double ones | one line |
| Borders in notes, and beside a paragraph (`w:bar`) | no border |
| Indents that change sides on even pages (not in the report) | the indents of odd pages |
| Frames and drop caps | the text in its place among the paragraphs |
| List numbers in formats such as Hebrew letters or Japanese counting, and 0 and 10 to 19 in `chineseCountingThousand` | decimal numbers |
| Picture bullets | the text of the list level |

### Pages, columns and notes

| What | What the PDF shows |
|---|---|
| Columns that share a page with another section | one column or, where they hold a column break, columns with the next section on a new page |
| Columns that endnotes follow | one column |
| A section with other margins that continues on the same page | the section on a new page |
| Footnotes in columns, which Word sets in one block across the page | footnotes in the column of their reference |
| Footnotes whose reference is in a table in a table cell | no footnote |
| Mirrored margins | even pages with the margins of odd pages |
| A gutter at the top | the gutter on the left |
| Text centred or set at the bottom of its pages | text from the top |
| Page borders and line numbers | none |

### Tables

| What | What the PDF shows |
|---|---|
| Spacing between cells | cells side by side |
| Borders of several lines other than double ones, and inset, outset and 3-D ones (not in the report) | one line |
| Diagonal borders in cells | none |
| Right-to-left tables | columns from left to right |
| Vertical text in cells | text across the cell |
| The content of a cell merged into the one above | nothing |
| Rows that a vertically merged cell ties together, across pages | the rows whole on the next page |
| Rows of a table in a table cell, across pages (not in the report) | the rows whole on the next page, without repeated header rows |
| Floating tables that stand in a table cell, have no paragraph right after them or hold the reference of a footnote | the table in the text |
| Floating tables that the rest of their page has no room for, where several stand before one paragraph or one is aligned at the foot of the page or of the margins | the tables in the text |
| Floating tables of headers and footers that may not overlap | tables that may overlap |

### Pictures, shapes and text boxes

| What | What the PDF shows |
|---|---|
| Floating pictures and text boxes in table cells | nothing |
| Shapes other than lines and text boxes, charts, SmartArt and equations | nothing |
| Groups of shapes and drawing canvases, with the pictures and text boxes in them | nothing |
| Watermarks such as "DRAFT" and other WordArt in VML | nothing |
| WordArt in DrawingML, as Word 2010 and later write it | its text, plain, in a box |
| Text around floating objects: lines above the paragraph that anchors the object, tables, footnotes, and the objects of headers, footers and notes | text over or under the object |
| Tables and floating objects in text boxes | nothing |
| A chain of linked text boxes | all the text in the first |
| Text boxes that grow with their text (not in the report) | boxes of the height stored in the document: the last lines may run over the text below |
| Turned text boxes, and vertical text in them | upright boxes, text across |
| Text boxes shaped other than as a rectangle | rectangles |
| Columns in a text box | one column |
| Shadows and other effects | none |
| Gradient and pattern fills | their first colour |
| Picture fills | none |
| Turned or mirrored EMF and WMF pictures | upright pictures |
| Pictures turned by about a quarter, in documents in the compatibility mode of Word 2007 or older | the turned picture in the room of the upright one; what Word does there is not known |
| Bitmaps, patterns and gradients inside EMF and WMF pictures | the lines, filled shapes and text of the picture; a grey box where it holds nothing else |
| EMF and WMF pictures with text that cannot all be drawn, such as right-to-left text, or with text in a font with CFF outlines at the edge of a crop | a grey box |
| Pictures in formats other than PNG, JPEG, EMF and WMF | a grey box |
| Pictures cut to a shape, such as a round portrait | the whole picture, as a rectangle |
| Pictures that are linked and not in the document | a grey box; nothing for one in VML that names its file only by `r:href` or `src` |
| Outlines and colour adjustments of pictures | the plain picture |
| What a crop cuts off a JPEG picture that is damaged or of a rare kind, or off pictures that would take too much time or memory to cut | hidden, but it can still be taken out of the PDF |

### Fields

| What | What the PDF shows |
|---|---|
| Fields other than page numbers and page counts | the result stored in the document |
| Check boxes of legacy forms | nothing |
| Page numbers in table header rows repeated on later pages, or in a table row cut across pages | the number of one page |

## From the command line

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

| Option | What it does |
|---|---|
| `--font-dir DIR` | uses the fonts of a folder before the system's |
| `--font FILE` | uses a font file before the folders' and the system's fonts |
| `--no-system-fonts` | leaves out the system's fonts |
| `--report FILE` | writes the notes to a JSON file too |
| `--max-pages N` | fails if the document takes more pages (100,000 by default) |

## From Rust

`officewright::doc::Document::open` opens a document and `save_pdf_path` converts it, with the
crate's features `doc` and `pdf`, which are on by default. `RenderOptions` takes fonts and
limits, and the `LayoutReport` that comes back holds the notes.

## From C

`scripts/install-capi.sh PREFIX` builds the library (it needs
[cargo-c](https://github.com/lu-zero/cargo-c)) and installs it in the layout of a release
archive. The example uses the fonts of a folder `fonts`, which must exist: a folder that
cannot be read makes the conversion fail.
[The C library](../README.md#the-c-library) in the README says how to compile and run it.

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

`ow_doc_document_open_bytes` and `ow_doc_document_save_pdf_bytes` do the same in memory.
