# Third-party notices

Officewright is licensed under the Business Source License 1.1 (see [LICENSE](LICENSE)).
The files listed here are not: they keep their own terms, stay in this repository and are
left out of the published crates.

## Adobe Core 14 AFM files

Copyright (c) 1985, 1987, 1989, 1990, 1997 Adobe Systems Incorporated. All Rights
Reserved.

- Files: `crates/officewright-pdf/data/afm/Helvetica.afm` and
  `crates/officewright-pdf/data/afm/MustRead.html`, byte for byte as in Adobe's
  `Core14_AFMs.tar`, formerly published at
  `http://partners.adobe.com/public/developer/en/pdf/Core14_AFMs.tar`.
- Retrieved from the Internet Archive:
  <https://web.archive.org/web/20120324112255id_/http://partners.adobe.com/public/developer/en/pdf/Core14_AFMs.tar>
  (archive SHA-256 `fb0736bab04daf130998f5e5b09c61307fd0e48c778bff1a24bf23591a56467a`).
- Derived work: the table of Helvetica advance widths in
  `crates/officewright-pdf/src/helvetica.rs` is derived from `Helvetica.afm` (the
  widths of the 218 glyphs of WinAnsiEncoding, indexed by code). That table is compiled
  into the `officewright-pdf` crate and the `officewright` native library; the AFM
  files are not. `crates/officewright-pdf/tests/helvetica_afm.rs` checks the table
  against the AFM file.

Adobe's terms, from `MustRead.html`:

> This file and the 14 PostScript(R) AFM files it accompanies may be used, copied, and distributed for any purpose and without charge, with or without modification, provided that all copyright notices are retained; that the AFM files are not distributed without this file; that all modifications to this file or any of the AFM files are prominently noted in the modified file(s); and that this paragraph is not modified. Adobe Systems has no responsibility or obligation to support the use of the AFM files.

## Adobe Symbol encoding to Unicode

Copyright (c) 1991-2011 Unicode, Inc. All Rights reserved.

- File: `crates/officewright-layout/data/symbol.txt`, "Adobe Symbol Encoding to Unicode",
  table version 1.0 of 2011 July 12, byte for byte as published at
  <https://unicode.org/Public/MAPPINGS/VENDORS/ADOBE/symbol.txt>
  (SHA-256 `deb78ca840a429311939b9d165890873f71fb23ef223ceeb144a6c6d641a7e52`).
- Derived work: the table of Symbol codes in `crates/officewright-layout/src/symbol.rs`
  (each code of the Symbol font with its Unicode character; of two, the Greek letter,
  else the first; codes mapped only to the Corporate Use Subarea are left out), with the
  notice below attached. That table is compiled into the `officewright-layout` crate and
  the `officewright` native library; the file is not.
  `crates/officewright-layout/tests/symbol_table.rs` checks the table against the file.

Unicode's terms, from the file:

> This file is provided as-is by Unicode, Inc. (The Unicode Consortium). No claims are made as to fitness for any particular purpose. No warranties of any kind are expressed or implied. The recipient agrees to determine applicability of information provided. If this file has been provided on magnetic media by Unicode, Inc., the sole remedy for any claim will be exchange of defective media within 90 days of receipt.
>
> Unicode, Inc. hereby grants the right to freely use the information supplied in this file in the creation of products supporting the Unicode Standard, and to make copies of this file in any form for internal or external distribution as long as this notice remains attached.

## Documents of the European Union

© European Union. Licensed under the Creative Commons Attribution 4.0
International licence (CC BY 4.0, <https://creativecommons.org/licenses/by/4.0/>), as
the European Commission's legal notice (<https://commission.europa.eu/legal-notice_en>)
states for the content it owns: "Unless otherwise indicated (e.g. in individual copyright
notices), content owned by the EU on this website is licensed under the Creative Commons
Attribution 4.0 International (CC BY 4.0) licence. This means that reuse is allowed,
provided appropriate credit is given and changes are indicated."

Test documents in `tests/corpus/business/`, outside every crate and never published:

- `form-ec-state-aid-notification-de.docx`, `form-ec-state-aid-notification-bg.docx` and
  `form-ec-state-aid-notification-el.docx`: the Part I general information form for
  notifying State aid, in German, Bulgarian and Greek. Source: European Commission,
  Directorate-General for Competition,
  <https://competition-policy.ec.europa.eu/state-aid/legislation/forms-notifications-and-reporting_en>
  (archive `forms_notifications_and_reporting_part_I.zip`).
- `contract-ec-data-processing-clauses-de.docx`,
  `contract-ec-data-processing-clauses-bg.docx` and
  `contract-ec-data-processing-clauses-el.docx`: the annex with the standard contractual
  clauses between controllers and processors (Commission Implementing Decision (EU)
  2021/915), in German, Bulgarian and Greek. Source: European Commission,
  <https://commission.europa.eu/publications/standard-contractual-clauses-controllers-and-processors-eueea_en>
  (archive `strandard_contractual_clauses_eu-eea.zip`).

Changes: the document properties' custom fields, the custom XML parts and the attached
template are removed, and every picture (the EU emblem among them, which the legal notice
excludes from the licence) is replaced by a grey placeholder of the same size.
`tests/corpus/SOURCES.md` gives each file's URL, download date, original SHA-256 and its
changes; `scripts/import-public-docs.py` makes them.

Derived from these documents, under the same licence and credit: the copies Microsoft Word
saved of the three State aid forms (`tests/corpus/resaved/business/form-ec-state-aid-notification-de.docx`,
`-bg.docx` and `-el.docx`) and their reference renders
(`tests/corpus/reference/business/form-ec-state-aid-notification-de/`, `-bg/` and `-el/`:
every page as a grey image, the position of every line and word, and the formatting Word
computes). Changes: Word saved each document again, and its PDF of it was rasterized and
measured by `scripts/corpus-import.py`.

## Test fonts

Fonts in `tests/fonts/` and `tests/fonts-word/`, at the repository root and so outside
every crate. None of the library's crates or their tests read those of `tests/fonts-word/`:
the corpus runner (`tools/corpus-runner`, run by `scripts/check.sh`) lays documents out with
them, `scripts/make-symbol-font.py` and `tests/corpus-tools/test_symbol_font.py` read the
symbol font and the face it is made from, `scripts/make-dmap-font.py` and
`tests/corpus-tools/test_dmap_font.py` the DMAP font and that face, and
`scripts/make-subscript-fonts.py` and `tests/corpus-tools/test_subscript_fonts.py` the
subscript fonts and that face.
Those of `tests/fonts/` are read by the corpus runner and by
`crates/officewright-font/tests/third_party_fonts.rs`,
`crates/officewright-font/tests/metric_compatible.rs`,
`crates/officewright-pdf/tests/embedded_fonts.rs`,
`crates/officewright-layout/tests/shaping.rs` and
`crates/officewright-cli/tests/fonts.rs`, which their crates exclude from their
packages, by the C ABI tests in `tests/c` and `tests/ffi-python`, and by the PDF output
checks in `tests/pdf-output` and `tests/corpus-tools/poppler/test_font_embedding.py`;
they seed the fuzz targets in `fuzz/`. `tests/corpus-tools/test_test_fonts.py` checks
that every file in both folders is listed below with its SHA-256, and that every file
listed is there; `scripts/check-test-fonts.sh`, run at night, that each is byte for byte
the file of the source given for it, or for the symbol font, the DMAP font and the
subscript fonts what `scripts/make-symbol-font.py`, `scripts/make-dmap-font.py` and
`scripts/make-subscript-fonts.py` write from that source. The
tests embed the fonts, reduced to some of their glyphs, in PDF files they write to
temporary directories; those files are not committed or published. Each font but the
symbol font, Officewright Test Symbol, the DMAP font, Officewright Test DMAP, and the
subscript fonts, Officewright Test Descent and Officewright Test Subscript, is unmodified,
and each sits next to the license file it was distributed with, byte for byte; those four
are modified versions of Noto Sans, described in its section.

### Liberation Sans, Serif and Mono

- Files:
  `tests/fonts/liberation/LiberationSans-Regular.ttf`
  (SHA-256 `76d04c18ea243f426b7de1f3ad208e927008f961dc5945e5aad352d0dfde8ee8`),
  `tests/fonts/liberation/LiberationSans-Bold.ttf`
  (SHA-256 `788abee4c806d660e8aee46689dd8540cd4bb98da03dcc9d171ce3efd99a9173`),
  `tests/fonts/liberation/LiberationSans-Italic.ttf`
  (SHA-256 `e5bae5c4cde31f22142753855f4f8fb86da6ff39955ed3c0a11248b0d16948b0`),
  `tests/fonts/liberation/LiberationSans-BoldItalic.ttf`
  (SHA-256 `698da70fc191cc5f33ad4d6d3fe830fe4624b898ea2e3169955928b7c491f1ee`),
  `tests/fonts/liberation/LiberationSerif-Regular.ttf`
  (SHA-256 `058ea80864aef09a23f45cbec2bb5400bc3dfbdea01c3f10538a21fcb497fb74`),
  `tests/fonts/liberation/LiberationSerif-Bold.ttf`
  (SHA-256 `d754ba427cfe0bca54ae052384baa8f842da5bd6550ad4da024ac441e7a7d5ce`),
  `tests/fonts/liberation/LiberationSerif-Italic.ttf`
  (SHA-256 `0e3dea9f8d613e006ccfa62201f33e265d19167bd0907725c3e145368b04fc2e`),
  `tests/fonts/liberation/LiberationSerif-BoldItalic.ttf`
  (SHA-256 `f17db8af71e24d2066b587546021d4f0b296be389512b658dec3c09affeb11a7`),
  `tests/fonts/liberation/LiberationMono-Regular.ttf`
  (SHA-256 `f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1`),
  `tests/fonts/liberation/LiberationMono-Bold.ttf`
  (SHA-256 `bd62a0672d0b9b6710b01df434c80ad54fa5f0835207eb7b17b7a761463067bb`),
  `tests/fonts/liberation/LiberationMono-Italic.ttf`
  (SHA-256 `605c01c711b44480a7508d349dfbf3264e81fa43d69e61cfa7d10b86e764c4d1`),
  `tests/fonts/liberation/LiberationMono-BoldItalic.ttf`
  (SHA-256 `79451f3c09fe25116098853b7a2ca6e2436220ccc11af022979adbcf195be130`) and
  `tests/fonts/liberation/LICENSE`
  (SHA-256 `93fed46019c38bbe566b479d22148e2e8a1e85ada614accb0211c37b2c61c19b`), from
  `liberation-fonts-ttf-2.1.5.tar.gz` of the Liberation Fonts 2.1.5 release:
  <https://github.com/liberationfonts/liberation-fonts/files/7261482/liberation-fonts-ttf-2.1.5.tar.gz>
  (archive SHA-256 `7191c669bf38899f73a2094ed00f7b800553364f90e2637010a69c0e268f25d0`).
- License: SIL Open Font License 1.1. Digitized data copyright (c) 2010 Google
  Corporation with Reserved Font Arimo, Tinos and Cousine; copyright (c) 2012 Red Hat,
  Inc. with Reserved Font Name Liberation.
- Why: hinted TrueType fonts with composite glyphs and Cyrillic, metric-compatible
  with Arial, Times New Roman and Courier New; `metric_compatible.rs` measures them
  against Word's rendering of those fonts. The bold, italic and bold italic styles are
  there because documents of the corpus use them: Word lays those out with the installed
  families, and the corpus runner's layout should use the same faces, not synthesized
  ones.
- Copy in a document: `tests/corpus/word-rules/E-embedded-font.docx` embeds
  `LiberationMono-Regular.ttf` as its part `word/fonts/font1.odttf`, obfuscated with the
  document's font key (ECMA-376 Part 1, §17.8.1); de-obfuscated, it is that file byte for
  byte. Word's re-saved copy of the document in `tests/corpus/resaved/` may embed it too.

### Carlito

- Files:
  `tests/fonts/carlito/Carlito-Regular.ttf`
  (SHA-256 `f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595`),
  `tests/fonts/carlito/Carlito-Bold.ttf`
  (SHA-256 `bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db`),
  `tests/fonts/carlito/Carlito-Italic.ttf`
  (SHA-256 `0b019225e58d702bfedcbd35c21696769f8ee115cb6343f84c2f240312450d1c`),
  `tests/fonts/carlito/Carlito-BoldItalic.ttf`
  (SHA-256 `b32928186c119599e03ca6a1ffc680fdcb7fac95772f4b95d989cf6cd3861517`) and
  `tests/fonts/carlito/OFL.txt`
  (SHA-256 `58402f82a7c332a700294988fe7554fbb0a63a8d27ccc1ee3bbc640311990a00`), the files
  `fonts/ttf/Carlito-Regular.ttf`, `Carlito-Bold.ttf`, `Carlito-Italic.ttf`,
  `Carlito-BoldItalic.ttf` and `OFL.txt` of <https://github.com/googlefonts/carlito> at
  commit `3a810cab78ebd6e2e4eed42af9e8453c4f9b850a` (Carlito 1.104).
- License: SIL Open Font License 1.1. Copyright 2013 The Carlito Project Authors, with
  Reserved Font Name "Carlito".
- Why: metric-compatible with Calibri; `metric_compatible.rs` measures it against
  Word's rendering of Calibri. Its bold, italic and bold italic styles are there for the
  documents of the corpus that use them, as for Liberation.

### Gelasio

- Files:
  `tests/fonts/gelasio/Gelasio-Regular.ttf`
  (SHA-256 `48c797fbe0e07c48a18cb962e7bdfa23f19618327dddf54093265328dc9eb39d`),
  `tests/fonts/gelasio/Gelasio-Bold.ttf`
  (SHA-256 `e0ef3addf1acf35f5c6aef2be00d0a2c01363bf70a5950e16650976051a0c462`),
  `tests/fonts/gelasio/Gelasio-Italic.ttf`
  (SHA-256 `1d8bda4ff258bb8251eae4f7d7500c8d97d084136192bb264bc2305168765d1b`),
  `tests/fonts/gelasio/Gelasio-BoldItalic.ttf`
  (SHA-256 `aa87e21b46aef3dcb50a68dc6e1946f0c0a9819d067e4be6a98a6daa8f5b3c16`) and
  `tests/fonts/gelasio/OFL.txt`
  (SHA-256 `b393cb01867c919b44381512120dc3e4c954c7b47e2035c405f3a324799a4d29`), the files
  `fonts/ttf/Gelasio-Regular.ttf`, `Gelasio-Bold.ttf`, `Gelasio-Italic.ttf`,
  `Gelasio-BoldItalic.ttf` and `OFL.txt` of <https://github.com/SorkinType/Gelasio> at
  commit `7ab20e7e5c42791e603b9ee3201a0b49849cfdb2` (Gelasio 1.008).
- License: SIL Open Font License 1.1. Copyright 2022 The Gelasio Project Authors, without
  a Reserved Font Name.
- Why: the advance widths of Georgia; `metric_compatible.rs` measures it against Word's
  rendering of Georgia, whose line height the library gives it. Its bold, italic and bold
  italic styles are there for the documents of the corpus that use them, as for
  Liberation.

### Noto Sans

- Files: `tests/fonts/noto/NotoSans-Regular.otf`
  (SHA-256 `bfb44de2c2031c391ff856943fe8f105ebb5d725cb9a04d493d211d5bbd5c21b`) and
  `tests/fonts/noto/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`), the files
  `fonts/NotoSans/unhinted/otf/NotoSans-Regular.otf` and `fonts/LICENSE` of
  <https://github.com/notofonts/notofonts.github.io> at commit
  `28b15b4b43b7bed62b5cf6e6b0b5ff5846270535`.
- Files of the TrueType build: `tests/fonts-word/noto-truetype/NotoSans-Regular.ttf`
  (SHA-256 `f3961a9cde016d41a4879aecda1474d3a36d6bf54fa0e4643de029cc2248b0e8`),
  `tests/fonts-word/noto-truetype/NotoSans-Bold.ttf`
  (SHA-256 `87cb2d84472a7d66da659ee47b6cdb9552326e8c128245231f191b6ac72529d9`),
  `tests/fonts-word/noto-truetype/NotoSans-BoldItalic.ttf`
  (SHA-256 `3d367743f371f28671d2764e911a53d7c20ec9b6aa8791d059e7090389fc52a5`) and
  `tests/fonts-word/noto-truetype/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`), the files
  `fonts/NotoSans/unhinted/ttf/NotoSans-Regular.ttf`, `NotoSans-Bold.ttf`,
  `NotoSans-BoldItalic.ttf` and `fonts/LICENSE` of the same repository at the same commit.
- License: SIL Open Font License 1.1. Copyright 2022 The Noto Project Authors.
- Why: the CFF build is an OpenType font with CFF outlines. The TrueType build holds the
  three faces Word had installed when it rendered the references of
  `E-line-fonts-truetype`, `E-smallcaps-12`, `-14`, `-15` and `E-italic-missing`. Word
  lays the two builds out with different line heights, so the corpus runner lays those
  references out with this build: `scripts/check.sh` gives it this folder before
  `tests/fonts`. It lies outside `tests/fonts`, so the tests of the crates, some of which
  need a family without a Bold face, do not see it. There is no Italic face because Word had
  none, and it slanted the Regular.
- Files of the symbol font, a modified version of the TrueType Regular face:
  `tests/fonts-word/test-symbol/OfficewrightTestSymbol-Regular.ttf`
  (SHA-256 `ff6f75a32bbef05db3e4f9ad389427b90eb8c7d08d63257a6f56d277b7bb2fdf`), written by
  `scripts/make-symbol-font.py` from `tests/fonts-word/noto-truetype/NotoSans-Regular.ttf`,
  and `tests/fonts-word/test-symbol/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`), the file
  `fonts/LICENSE` of the same repository at the same commit. Changes: the character map
  is a Windows symbol one (platform 3, encoding 0) that maps U+F020 to U+F0FF to the glyphs
  Noto Sans maps U+0020 to U+00FF to, and no other character; the family is named
  Officewright Test Symbol, and the names keep Noto Sans's copyright, version, trademark,
  designer and license notices; the OS/2 table gives the symbol character set, the Private
  Use Area, the first and last codes of the map, and vendor NONE. Every other table is
  Noto Sans's, byte for byte, but for the head table's checksum of the whole font
  (checkSumAdjustment). It is distributed under the SIL Open Font License 1.1, as
  the license requires of a modified version.
- Why the symbol font: Word draws text in a symbol font through the font's symbol
  character map, and no font of `tests/fonts` has one. Word renders the reference of
  `E-symbol-font` with this font installed for the user, and the corpus runner of
  `scripts/check.sh` lays that document out with this folder. `make-symbol-font.py` writes
  the same bytes on every machine: `tests/corpus-tools/test_symbol_font.py` checks the
  committed font against it, and `scripts/check-test-fonts.sh` against what it writes from
  upstream's `NotoSans-Regular.ttf`.
- Files of the DMAP font, a modified version of the TrueType Regular face:
  `tests/fonts-word/test-dmap/OfficewrightTestDMAP-Regular.ttf`
  (SHA-256 `385a77763ad84030e434ce7b84e039d21378c52f897cf14099ee68713b422175`), written by
  `scripts/make-dmap-font.py` from `tests/fonts-word/noto-truetype/NotoSans-Regular.ttf`,
  and `tests/fonts-word/test-dmap/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`), the file
  `fonts/LICENSE` of the same repository at the same commit. Changes: a DMAP table
  (ISO/IEC 14496-22:2026, the layout of cmap) with one subtable, Windows Unicode (3, 1) of
  format 4, that maps U+0041 to the glyph Noto Sans maps U+0042 to, U+0042 to that of
  U+0041, and U+E000, which Noto Sans does not map, to that of U+005A; the family is named
  Officewright Test DMAP, and the names keep Noto Sans's copyright, version, trademark,
  designer and license notices; the OS/2 table names vendor NONE; the digital signature
  (DSIG) is left out. Every other table is Noto Sans's, byte for byte, its cmap included, but
  for the head table's checksum of the whole font (checkSumAdjustment). It is distributed
  under the SIL Open Font License 1.1, as the license requires of a modified version.
- Why the DMAP font: a reader that knows DMAP looks a character up in it before cmap, and no
  font of `tests/fonts` has one, so only a font whose DMAP and cmap disagree shows whether
  Word reads it (#458). Word renders the reference of `E-dmap-font` with this font installed
  for the user, and the corpus runner of `scripts/check.sh` lays that document out with
  this folder. `make-dmap-font.py` writes the same bytes on every machine:
  `tests/corpus-tools/test_dmap_font.py` checks the committed font against it, and
  `scripts/check-test-fonts.sh` against what it writes from upstream's `NotoSans-Regular.ttf`.
- Files of the subscript fonts, two modified versions of the TrueType Regular face:
  `tests/fonts-word/test-descent/OfficewrightTestDescent-Regular.ttf`
  (SHA-256 `b62914d1dfb260e8fe93de2535f0ab32d986a2aaed9389c8161602b1c746a869`) and
  `tests/fonts-word/test-subscript/OfficewrightTestSubscript-Regular.ttf`
  (SHA-256 `d78eb77211f1d8f5e109ef226d6bcde15a019a0c87c23621e9faf1ff41320f5b`), both written
  by `scripts/make-subscript-fonts.py` from
  `tests/fonts-word/noto-truetype/NotoSans-Regular.ttf`, and
  `tests/fonts-word/test-descent/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`) and
  `tests/fonts-word/test-subscript/LICENSE`
  (SHA-256 `f2095b08bed08b23a6fe26112fcd679a2bee3f002eef077eb05d215ed1051bd8`), the file
  `fonts/LICENSE` of the same repository at the same commit. Changes: in the first, the
  descent is 300 units (0.3 em) deeper in the hhea table's descender (-293 to -593) and in
  the OS/2 table's sTypoDescender (-293 to -593) and usWinDescent (395 to 695), and the
  family is named Officewright Test Descent; in the second, the OS/2 table's
  ySubscriptYOffset is 300 units (0.3 em) instead of 75, and the family is named Officewright
  Test Subscript. In both, the names keep Noto Sans's copyright, version, trademark,
  designer and license notices, and the OS/2 table names vendor NONE. Every other table is
  Noto Sans's, byte for byte, and so are the rest of the hhea and OS/2 tables, but for the
  head table's checksum of the whole font (checkSumAdjustment). They are distributed under
  the SIL Open Font License 1.1, as the license requires of a modified version.
- Why the subscript fonts: Word's drops of subscripts in Calibri and Liberation Sans fit the
  layout's rule, which reads the font's descent, as well as a fixed fraction of the size,
  and Noto Sans's own subscript offset predicts a third drop (#586). A font that differs from
  Noto Sans only in its descent, and one that differs only in its subscript offset, show
  which of them Word follows. Word renders the reference of `E-subscript-drop-derived` with
  both fonts installed for the user, and the corpus runner of `scripts/check.sh` lays that
  document out with these folders. `make-subscript-fonts.py` writes the same bytes on every
  machine: `tests/corpus-tools/test_subscript_fonts.py` checks the committed fonts against
  it, and `scripts/check-test-fonts.sh` against what it writes from upstream's
  `NotoSans-Regular.ttf`.

### Libre Barcode 128

- Files: `tests/fonts-word/libre-barcode-128/LibreBarcode128-Regular.ttf`
  (SHA-256 `bece6b8695cf29f04ce1c706f0f508a65545f3b6240a03cef302b70f846630a7`) and
  `tests/fonts-word/libre-barcode-128/OFL.txt`
  (SHA-256 `a4b7ccd1bda3269afba7d6d9293a7161e699d2f4f1f280dd8a8535c569388de9`), the files
  `ofl/librebarcode128/LibreBarcode128-Regular.ttf` and `ofl/librebarcode128/OFL.txt` of
  <https://github.com/google/fonts> at commit `8ace0e6bb7f4c2f06b74319c20d2f3fa9d33735b`.
- License: SIL Open Font License 1.1. Copyright 2017-2019 The Libre Barcode Project
  Authors (https://github.com/graphicore/librebarcode).
- Why: receipts and invoices draw Code 128 barcodes with a barcode font. Word renders the
  reference of `E-barcode-font` with this font installed for the user, and the corpus runner
  of `scripts/check.sh` lays that document out with this folder.

## Apache POI test documents

Copyright 2003-2026 The Apache Software Foundation. Licensed under the Apache License,
Version 2.0.

- Files: the 16 Word documents in `tests/corpus/poi/`, each listed with its SHA-256 in
  `tests/corpus/SOURCES.md`, byte for byte as in Apache POI's `test-data/document` at
  commit `f3688f45b0de8934fb32736ba14efc5bbca4a580`
  (<https://github.com/apache/poi/tree/f3688f45b0de8934fb32736ba14efc5bbca4a580/test-data/document>).
- Next to them, unmodified from POI's `legal/` at that commit: `tests/corpus/poi/LICENSE`
  (SHA-256 `6e7c918e5a49f677c1b85a9eb2d035cd85c217fc42af6b4a336964a434001a9c`), the
  Apache License 2.0 with the notes on the parts of POI under other licenses, and
  `tests/corpus/poi/NOTICE`
  (SHA-256 `a89ff8b670bcacd3e98ebee64979e0569181c7942e9ad795f4222b25e5637a61`).
- They are test input of `tools/corpus-runner` (run by `scripts/check.sh`) and seed the
  `docx_open` fuzz target; they sit outside every crate and are never published.

## QR Code generator library (Project Nayuki)

- Source: `python/qrcodegen.py` of <https://github.com/nayuki/QR-Code-generator> at commit
  `777682a64202fdb837b50e351b25b7ddb27852c4`.
- License: MIT License. Copyright (c) Project Nayuki. The library's copyright and permission
  notice is reproduced in full above `qr_version1_m` in `scripts/make-rule-docs.py`.
- What is taken: `qr_version1_m` in `scripts/make-rule-docs.py`, the QR encoder of the rule
  documents' barcode pictures, is written after the library: the terminator and the padding
  to whole bytes, the Reed-Solomon remainder, the finder patterns with their separators, the
  setting of function modules, the computation of the format bits and their placement, and
  the zigzag placement of the codewords follow the library's. No file of the library is committed. The script is a
  development tool that writes `tests/corpus/word-rules/`; it is part of no crate and is
  never published.
