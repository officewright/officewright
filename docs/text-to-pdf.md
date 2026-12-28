# Text to PDF

Officewright writes PDF files from plain text, with a font of your choice embedded.

## From the command line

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

## From C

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

`ow_pdf_document_save_bytes` writes to memory instead.
