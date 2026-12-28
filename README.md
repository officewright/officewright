# Officewright

Officewright converts Word documents (DOCX) to PDF without Microsoft Office or
LibreOffice. It lays a document out by Word's own rules, with the aim that lines, tables
and pages come out where Word puts them, and it reports most of what it draws otherwise.

It is for programs that have to turn documents into PDF where Word cannot run: on a Linux
server, in a container, inside a product. It is a library written in Rust, with a C
library for every other language and a command-line tool. Reading and writing DOCX, XLSX,
PPTX and PDF files is the goal; [the roadmap](#roadmap) says what comes when.

![The same page of a document, drawn by Microsoft Word on the left and by Officewright on the right: a heading, a paragraph and four shaded tables, with the same line ends and the same positions](docs/images/word-and-officewright.png)

*Page 2 of a contract template of the United States Government (public domain), exported to
PDF by Word and converted by Officewright.*

> **Status: preview**, for trying it out. It is not ready for production use, and pages can
> differ from Word's. DOCX to PDF is in the main branch and in no release yet: build it from
> source. The release 0.1.0 writes PDF files from plain text only. Until 1.0 the library's
> interface may change from one version to the next.
>
> **Free in production** for individuals with non-commercial purposes, non-profits,
> accredited educational institutions and organizations that, together with their
> affiliates, have less than USD 1M in annual revenue, as long as they do not offer
> Officewright or its functionality to others as a document library, SDK, API, command-line
> tool or hosted service, and their product credits it. Everyone else needs a [commercial
> license](COMMERCIAL.md) for production, which is not on sale yet. Developing, testing and
> evaluating with it is free for all. The terms are under [License](#license).

Officewright is a source-available alternative to Spire.Office and Aspose. It is not
affiliated with, endorsed by or connected to the makers of either product; the
names are trademarks of their respective owners and are used here only to describe
what this project is an alternative to.

## Try it

From the command line, with [Rust](https://rustup.rs) installed:

```sh
cargo install --git https://github.com/officewright/officewright officewright-cli
officewright docx-to-pdf letter.docx letter.pdf
```

From Rust, with the crate `officewright` of this repository as a git dependency:

```rust
use officewright::doc::{Document, RenderOptions};

let report = Document::open("letter.docx")?.save_pdf_path("letter.pdf", &RenderOptions::new())?;
for note in report.entries() {
    println!("{note}");
}
```

From C, with the library that `scripts/install-capi.sh PREFIX` builds:

```c
OwDocDocument *doc = NULL;
OwRenderOptions *options = NULL;
ow_doc_document_open_path("letter.docx", &doc);
ow_render_options_new(&options);
OwStatus status = ow_doc_document_save_pdf_path(doc, "letter.pdf", options, NULL);
```

From Python, or any other language that can call a C library, with nothing else to build:

```python
import ctypes
ow = ctypes.CDLL("PREFIX/lib/libofficewright.so")
doc, options = ctypes.c_void_p(), ctypes.c_void_p()
ow.ow_doc_document_open_path(b"letter.docx", ctypes.byref(doc))
ow.ow_render_options_new(ctypes.byref(options))
status = ow.ow_doc_document_save_pdf_path(doc, b"letter.pdf", options, None)  # 0: done
```

[docs/docx-to-pdf.md](docs/docx-to-pdf.md) has the whole C program, with its errors and the
report, and the options for fonts.

## What it does

| | Does | Partly | Not yet |
|---|---|---|---|
| **Files** | DOCX, DOCM, DOTX, DOTM | tracked changes, shown as accepted | DOC, RTF, files with a password; XLSX, PPTX |
| **Text** | embedded, given and installed fonts, substitutes for missing ones, kerning and ligatures, Word's line breaks, underline, highlight, links | Chinese and Japanese text, without the document grid | right-to-left and vertical text, hyphenation, phonetic guides, effects such as shadow and outline, check boxes of legacy forms |
| **Paragraphs** | spacing, indents, tabs, lists, borders, shading, keeping lines and paragraphs together | borders of three lines or of two unequal ones | drop caps and frames |
| **Pages** | sections, headers, footers, page numbers, columns, footnotes, endnotes | columns that share a page with another section, footnotes in columns | mirrored margins, page borders, line numbers, text centred on the page's height |
| **Tables** | column widths fitted as Word does, merged cells, borders, shading, tables in tables, rows cut across pages, repeated header rows | floating tables, rows that a merged cell ties together, tables in tables across pages, borders of three lines or of two unequal ones | spacing between cells, right-to-left tables, vertical text in cells |
| **Pictures and shapes** | PNG, JPEG, EMF and WMF, cropped, in the line or floating with text around them; text boxes; lines | EMF and WMF that are turned or have bitmaps or gradients inside | floating pictures and text boxes in table cells, other shapes, groups of shapes, charts, SmartArt, WordArt, equations |

The report that each conversion gives names every font that was substituted and most of what
is drawn otherwise than in Word. [The full list](docs/docx-to-pdf.md#not-laid-out-yet) says
what is drawn instead, and what the report does not name.

Every change to the library is compared with Word's own pages of more than 400 documents,
most of them written to show one rule of Word each. 26 are business documents of public
authorities; 19 of these have as many pages as in Word, the same text in the same order, and
at least 95 % of the lines as Word breaks them.

It also writes PDF files from plain text; see [docs/text-to-pdf.md](docs/text-to-pdf.md).

## The C library

Each [release](https://github.com/officewright/officewright/releases) publishes
`officewright-<version>-<target>.tar.gz` (`.zip` on Windows) for Linux (x86_64 and aarch64
glibc, x86_64 musl), Windows (x86_64, aarch64) and macOS (x86_64, aarch64), with
`include/officewright.h`, the shared and static library and
`lib/pkgconfig/officewright.pc`, which works wherever the archive is unpacked. The Linux
libraries need glibc 2.28 or newer; the musl libraries need musl and libgcc at run time
(`apk add libgcc` on Alpine), also when linked statically.

The library of 0.1.0 writes PDF files from plain text only. For DOCX build it from source:
`scripts/install-capi.sh /path/to/officewright` installs the same files into that folder, which
must be new or empty. The script needs [cargo-c](https://github.com/lu-zero/cargo-c).

```sh
export PKG_CONFIG_PATH=/path/to/officewright/lib/pkgconfig
cc letter.c $(pkg-config --cflags --libs officewright) -o letter
```

To run the program, put `/path/to/officewright/lib` on the library path (`LD_LIBRARY_PATH` on
Linux) or link the static library.

Every function that writes a file also has an in-memory variant
(`ow_pdf_document_save_bytes`), and any language with a C FFI can load the shared
library; `tests/ffi-python` does it with Python's `ctypes`.

## Roadmap

1. DOCX to PDF, compared with Word: in progress, in the main branch.
2. XLSX and PPTX, read and written; PDF, read, with its text.
3. Packages for .NET, Python, Node, Java, Go and WebAssembly.

The older formats DOC, XLS and PPT, and RTF, have no place in this order yet.

[CHANGELOG.md](CHANGELOG.md) lists what each release has.

## Clean room

Officewright is written only from public specifications (ECMA-376, ISO 32000,
Microsoft Open Specifications) and the observable behaviour of the original
applications. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Officewright is source-available under the [Business Source License 1.1](LICENSE):

- Anyone may read, change and redistribute the code, and use it to develop, test and
  evaluate software.
- Production use is free for individuals acting for non-commercial purposes,
  non-profits, accredited educational institutions and organizations that, together
  with their affiliates, have less than USD 1M in annual revenue, as long as they do
  not offer Officewright or its functionality to others as a document library, SDK,
  API, command-line tool or hosted service, and the product that uses it credits
  Officewright.
- Everyone else needs a [commercial license](COMMERCIAL.md).
- Each version becomes available under the Apache License 2.0 four years after its
  first public release.

The exact terms are the Additional Use Grant in [LICENSE](LICENSE).

The Helvetica metrics are derived from Adobe's Core 14 AFM files, which have their own
terms; see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Contributions are accepted under the [Contributor License Agreement](CLA.md); see
[CONTRIBUTING.md](CONTRIBUTING.md).
